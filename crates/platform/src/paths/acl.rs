//! Fail closed on unsupported ACE layouts. Deny ACEs never expand access.
use std::fs::File;

use crate::{
    Error, Result,
    native::{handle, sid_string},
};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, GENERIC_WRITE, HLOCAL},
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl,
            INHERIT_ONLY_ACE, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            PSID, SE_DACL_PROTECTED,
        },
        Storage::FileSystem::{
            DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS, FILE_DELETE_CHILD,
            FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
        },
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    },
    core::Owned,
};

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    VolumeRoot,
    Ancestor,
    Directory(Option<&'a str>),
    Managed(Option<&'a str>),
    Binary,
    Candidate(&'a str),
}

// CapabilitySids[0] from DeriveCapabilitySidsFromName("isolatedWin32-volumeRootMinimal").
// This is a single grant (W-025), never a trusted owner or a trusted SID family.
const VOLUME_ROOT_MINIMAL: &str = concat!(
    "S-1-15-3-65536-1888954469-739942743-1668119174-2468466756-",
    "4239452838-1296943325-355587736-700089176"
);

fn volume_root_grant(scope: Scope<'_>, header: ACE_HEADER, sid: &str, mask: u32) -> bool {
    matches!(scope, Scope::VolumeRoot)
        && u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE
        && u32::from(header.AceFlags) == (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE).0
        // Header + mask + SID header + ten DWORD subauthorities. No appended data.
        && header.AceSize == 8 + 8 + 10 * 4
        && mask == FILE_ALL_ACCESS.0
        && sid == VOLUME_ROOT_MINIMAL
}

fn trusted(sid: &str) -> bool {
    // LocalSystem, Administrators, TrustedInstaller.
    matches!(
        sid,
        "S-1-5-18"
            | "S-1-5-32-544"
            | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    )
}

fn allowed(scope: &Scope<'_>, sid: &str, mask: u32) -> bool {
    if trusted(sid) {
        return true;
    }
    let mut forbidden =
        GENERIC_ALL.0 | GENERIC_WRITE.0 | (DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD).0;
    // ProgramData allows sibling creation and writes to its own metadata (W-013).
    if !matches!(scope, Scope::Ancestor | Scope::VolumeRoot) {
        forbidden |= (FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA).0;
        match scope {
            // On a file these two creation bits mean write and append data.
            // Atomic replacement needs DELETE on the enrolled user's leaf.
            // The checked live handle denies both write and delete sharing.
            Scope::Candidate(owner) if *owner == sid => forbidden &= !DELETE.0,
            Scope::Directory(Some(owner)) if *owner == sid => forbidden |= FILE_ADD_SUBDIRECTORY.0,
            _ => forbidden |= (FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY).0,
        }
    }
    mask & forbidden == 0
}

pub(super) fn check(file: &File, scope: Scope<'_>) -> Result<()> {
    let mut owner = PSID::default();
    let mut dacl = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: All outputs are distinct and writable. File stays open for the query.
    unsafe {
        GetSecurityInfo(
            handle(file),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&raw mut owner),
            None,
            Some(&raw mut dacl),
            None,
            Some(&raw mut descriptor),
        )
    }
    .ok()?;
    // SAFETY: The returned descriptor owns both borrowed outputs and needs one LocalFree.
    let _storage = unsafe { Owned::new(HLOCAL(descriptor.0)) };
    // SAFETY: The SID belongs to the live descriptor.
    let owner = unsafe { sid_string(owner)? };
    let valid_owner = match scope {
        Scope::Candidate(expected) => owner == expected,
        Scope::Managed(_) => owner == "S-1-5-18",
        _ => trusted(&owner),
    };
    if !valid_owner || dacl.is_null() {
        return Err(Error::Denied("owner or missing DACL"));
    }
    // SAFETY: GetSecurityInfo returned a non-null ACL inside the live descriptor.
    let count = unsafe { (*dacl).AceCount };
    let mut grants = 0;
    if let Scope::Managed(inbox) = scope {
        let mut control = 0;
        let mut revision = 0;
        // SAFETY: The descriptor is still owned and both scalar outputs are live.
        unsafe { GetSecurityDescriptorControl(descriptor, &raw mut control, &raw mut revision)? };
        if control & SE_DACL_PROTECTED.0 == 0 || count != 2 + u16::from(inbox.is_some()) {
            return Err(Error::Denied("managed directory inheritance or ACE count"));
        }
    }
    for i in 0..u32::from(count) {
        let mut ptr = std::ptr::null_mut();
        // SAFETY: The index is bounded by AceCount. The ACL is held throughout iteration.
        unsafe { GetAce(dacl, i, &raw mut ptr)? };
        // SAFETY: Every successfully returned ACE begins with this fixed header.
        let header = unsafe { ptr.cast::<ACE_HEADER>().read_unaligned() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE.0 != 0
            || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
        {
            continue;
        }
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
            || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
        {
            return Err(Error::Denied("unsupported DACL entry"));
        }
        let ace = ptr.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: The checked allow ACE has a DWORD-aligned mask.
        let mask = unsafe { (*ace).Mask };
        // SAFETY: The SID starts inline in this system-validated allow ACE.
        let sid = unsafe { &raw mut (*ace).SidStart };
        // SAFETY: The security descriptor remains alive until after conversion.
        let sid = unsafe { sid_string(PSID(sid.cast()))? };
        if let Scope::Managed(inbox) = scope {
            grants |= managed_grant(&sid, inbox, header.AceFlags, mask);
        } else if !allowed(&scope, &sid, mask) && !volume_root_grant(scope, header, &sid, mask) {
            return Err(Error::Denied("untrusted write access"));
        }
    }
    if let Scope::Managed(inbox) = scope
        && grants != if inbox.is_some() { 7 } else { 3 }
    {
        return Err(Error::Denied("managed directory grants"));
    }
    Ok(())
}

// Require each expected grant exactly once, independent of ACE ordering.
fn managed_grant(sid: &str, inbox: Option<&str>, flags: u8, mask: u32) -> u8 {
    if u32::from(flags) == (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE).0
        && mask == FILE_ALL_ACCESS.0
    {
        match sid {
            "S-1-5-18" => 1,
            "S-1-5-32-544" => 2,
            _ => 0,
        }
    } else if flags == 0 && mask == FILE_ADD_FILE.0 && Some(sid) == inbox {
        4
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_grant_is_create_only_and_never_inherited() {
        let sid = "S-1-5-21-1-2-3-1001";
        assert_eq!(managed_grant(sid, Some(sid), 0, 2), 4);
        for mask in [WRITE_DAC.0, FILE_ADD_SUBDIRECTORY.0, FILE_ALL_ACCESS.0] {
            assert_eq!(managed_grant(sid, Some(sid), 0, mask), 0);
        }
        assert_eq!(managed_grant(sid, None, 0, 2), 0);
        assert_eq!(managed_grant(sid, Some(sid), 3, 2), 0);
    }

    const ROOT_ALLOW: ACE_HEADER = ACE_HEADER {
        AceType: 0,
        AceFlags: 0x03,
        AceSize: 56,
    };

    #[test]
    fn only_the_explicit_volume_root_capability_grant_is_exempt() {
        let header = ROOT_ALLOW;
        let sid = VOLUME_ROOT_MINIMAL;
        let full = 0x001F_01FF;
        assert!(!trusted(sid));
        assert!(volume_root_grant(Scope::VolumeRoot, header, sid, full));
        for scope in [
            Scope::Ancestor,
            Scope::Directory(None),
            Scope::Directory(Some(sid)),
            Scope::Binary,
            Scope::Candidate(sid),
        ] {
            assert!(!allowed(&scope, sid, full));
            assert!(!volume_root_grant(scope, header, sid, full));
        }
        for other in [
            "S-1-1-0",
            "S-1-15-3-1",
            "S-1-15-3-65536-4045685566-1323397456-4055816110-285687253-194181-4019357623-1925838800-191844675",
            "S-1-5-32-1888954469-739942743-1668119174-2468466756-4239452838-1296943325-355587736-700089176",
            &format!("{sid}-1"),
        ] {
            assert!(!allowed(&Scope::VolumeRoot, other, full));
            assert!(!volume_root_grant(Scope::VolumeRoot, header, other, full));
        }
    }

    #[test]
    fn volume_root_exception_requires_exact_flags_layout_and_access() {
        let accepts =
            |ace, mask| volume_root_grant(Scope::VolumeRoot, ace, VOLUME_ROOT_MINIMAL, mask);
        let full = FILE_ALL_ACCESS.0;
        for byte in 0..=u8::MAX {
            let flagged = ACE_HEADER {
                AceFlags: byte,
                ..ROOT_ALLOW
            };
            let typed = ACE_HEADER {
                AceType: byte,
                ..ROOT_ALLOW
            };
            assert_eq!(accepts(flagged, full), byte == 3);
            assert_eq!(accepts(typed, full), byte == 0);
        }
        for size in [0, 12, 52, 60] {
            let resized = ACE_HEADER {
                AceSize: size,
                ..ROOT_ALLOW
            };
            assert!(!accepts(resized, full));
        }
        for bit in 0..u32::BITS {
            let mask = full ^ (1 << bit);
            assert!(!allowed(&Scope::VolumeRoot, VOLUME_ROOT_MINIMAL, mask));
            assert!(!accepts(ROOT_ALLOW, mask));
        }
    }

    #[test]
    fn program_data_ancestor_allows_metadata_but_never_replacement() {
        let users = "S-1-5-32-545";
        let program_data =
            (FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES).0;
        assert!(allowed(&Scope::Ancestor, users, program_data));
        for right in [
            GENERIC_ALL.0,
            GENERIC_WRITE.0,
            DELETE.0,
            WRITE_DAC.0,
            WRITE_OWNER.0,
            FILE_DELETE_CHILD.0,
        ] {
            assert!(!allowed(&Scope::Ancestor, users, program_data | right));
        }
    }

    #[test]
    fn metadata_writes_are_rejected_below_the_ancestor() {
        let owner = "S-1-5-21-1";
        for scope in [
            Scope::Directory(None),
            Scope::Directory(Some(owner)),
            Scope::Binary,
            Scope::Candidate(owner),
        ] {
            for sid in [owner, "S-1-5-32-545"] {
                assert!(!allowed(&scope, sid, FILE_WRITE_EA.0));
                assert!(!allowed(&scope, sid, FILE_WRITE_ATTRIBUTES.0));
            }
        }
        assert!(allowed(&Scope::Candidate(owner), owner, FILE_ADD_FILE.0));
        assert!(allowed(&Scope::Candidate(owner), owner, DELETE.0));
        assert!(!allowed(&Scope::Candidate(owner), "S-1-1-0", DELETE.0));
        assert!(!allowed(&Scope::Directory(Some(owner)), owner, DELETE.0));
    }

    #[test]
    fn create_only_inbox_does_not_allow_replacement() {
        let user = "S-1-5-21-1";
        let inbox = Scope::Directory(Some(user));
        assert!(allowed(&inbox, user, FILE_ADD_FILE.0));
        assert!(!allowed(&inbox, user, FILE_DELETE_CHILD.0));
        assert!(!allowed(&inbox, user, GENERIC_WRITE.0));
        assert!(!allowed(&inbox, "S-1-1-0", FILE_ADD_FILE.0));
        assert!(!allowed(&Scope::Binary, user, FILE_ADD_FILE.0));
        assert!(allowed(&Scope::Ancestor, user, FILE_ADD_SUBDIRECTORY.0));
        assert!(!allowed(&Scope::Ancestor, user, WRITE_DAC.0));
    }
}
