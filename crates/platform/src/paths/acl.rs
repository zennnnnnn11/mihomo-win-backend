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
            DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID,
        },
        Storage::FileSystem::{
            DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES,
            FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
        },
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    },
    core::Owned,
};

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Ancestor,
    Directory(Option<&'a str>),
    Binary,
    Candidate(&'a str),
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
    if !matches!(scope, Scope::Ancestor) {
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
        _ => trusted(&owner),
    };
    if !valid_owner || dacl.is_null() {
        return Err(Error::Denied("owner or missing DACL"));
    }
    // SAFETY: GetSecurityInfo returned a non-null ACL inside the live descriptor.
    let count = unsafe { (*dacl).AceCount };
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
        if !allowed(&scope, &sid, mask) {
            return Err(Error::Denied("untrusted write access"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
