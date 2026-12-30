use super::{Directory, Error, FOLDERID_LocalAppData, Result, acl, known_folder, local_components};
use crate::native::{bytes, security_descriptor, wide};
use std::{fs, io, path::Path};
use windows::{
    Win32::{
        Foundation::HANDLE, Security::SECURITY_ATTRIBUTES, Storage::FileSystem::CreateDirectoryW,
    },
    core::PCWSTR,
};

fn sddl(inbox: Option<&str>) -> Result<String> {
    let acl = "O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
    if let Some(sid) = inbox {
        crate::pipe::validate_user_sid(sid)?;
        // SDDL "WD" means WRITE_DAC. FILE_ADD_FILE is the directory bit 2.
        return Ok(format!("{acl}(A;;0x00000002;;;{sid})"));
    }
    Ok(acl.into())
}

/// Create a single leaf, without any interval of inherited write access.
///
/// # Errors
/// Rejects existing names, unsafe parents and unexpected resulting ACLs.
pub fn create_managed(path: &Path, inbox: Option<&str>) -> Result<()> {
    local_components(path)?;
    let parent = path.parent().ok_or(Error::Invalid("managed directory"))?;
    let _parent = Directory::pin(parent, Some(acl::Scope::Ancestor))?;
    let name = wide(path)?;
    let descriptor = security_descriptor(&sddl(inbox)?)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: bytes::<SECURITY_ATTRIBUTES>()?,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: The terminated name, attributes and self-relative descriptor
    // all stay live through this synchronous, create-new-only call.
    unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&raw const attributes))? };
    verify_managed(path, inbox)
}

/// # Errors
/// Requires a fixed disk, an unaliased leaf, SYSTEM ownership and exact protected grants.
pub fn verify_managed(path: &Path, inbox: Option<&str>) -> Result<()> {
    if let Some(owner) = inbox {
        crate::pipe::validate_user_sid(owner)?;
    }
    let dir = Directory::pin(path, Some(acl::Scope::Managed(inbox)))?;
    if dir.canonical.file_name() != path.file_name() {
        return Err(Error::Denied("managed directory alias"));
    }
    Ok(())
}

fn owned_leaf(name: &str, profiles: bool) -> bool {
    if profiles {
        matches!(name, "index.json" | "profiles.lock")
            || name
                .strip_suffix(".yaml")
                .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    } else {
        matches!(
            name,
            "backend-state.json"
                | "subscriptions.json"
                | "subscriptions.lock"
                | "ui-prefs.json"
                | "backend.lock"
                | "lifecycle.lock"
        )
    }
}

// Only called under impersonation. Keep every ancestor pinned, but user
// directories do not have service ACLs. Never descend into arbitrary subtrees.
fn purge(path: &Path, profiles: bool) -> Result<()> {
    let dir = match Directory::pin(path, None) {
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let mut files = Vec::new();
    for item in fs::read_dir(path)? {
        let name = item?.file_name();
        if !profiles && name == "profiles" {
            continue;
        }
        if !name.to_str().is_some_and(|s| owned_leaf(s, profiles)) {
            return Err(Error::Conflict(
                "unrecognized user data or pending proxy recovery",
            ));
        }
        drop(dir.open(&name)?);
        files.push(path.join(name));
    }
    if !profiles {
        purge(&path.join("profiles"), true)?;
    }
    for file in files {
        fs::remove_file(file)?;
    }
    drop(dir);
    fs::remove_dir(path)?;
    Ok(())
}

pub(crate) fn verify_proxy_recovered(token: HANDLE) -> Result<()> {
    let local = known_folder(&FOLDERID_LocalAppData, Some(token))?;
    if local.join(r"Mihomo\proxy-journal.json").try_exists()? {
        return Err(Error::Conflict("recover system proxy before uninstall"));
    }
    Ok(())
}

pub(crate) fn purge_local_data(token: HANDLE) -> Result<()> {
    let local = known_folder(&FOLDERID_LocalAppData, Some(token))?;
    purge(&local.join("Mihomo"), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_inbox_grants_non_inheriting_file_creation() {
        let base = "O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
        assert_eq!(sddl(None).unwrap(), base);
        let owner = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            sddl(Some(owner)).unwrap(),
            format!("{base}(A;;0x00000002;;;{owner})")
        );
        assert!(sddl(Some("S-1-5-18)(A;;GA;;;WD")).is_err());
    }

    #[test]
    fn purge_recognizes_only_desktop_state_and_content_addressed_profiles() {
        assert!(owned_leaf("ui-prefs.json", false));
        assert!(owned_leaf("subscriptions.lock", false));
        assert!(owned_leaf(&format!("{}.yaml", "ab".repeat(32)), true));
        assert!(!owned_leaf("proxy-journal.json", false));
        assert!(!owned_leaf("notes.yaml", true));
        assert!(!owned_leaf("backend-state.json", true));
    }
}
