use super::{
    Directory, Error, FOLDERID_LocalAppData, Result, acl, final_path, folder_path, inspect,
    local_components,
    relative::{self, Access},
};
use crate::native::{bytes, security_descriptor, wide};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Path, PathBuf},
};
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

#[derive(Debug, PartialEq, Eq)]
enum PurgeEntry {
    ManagedFile,
    ProfilesDirectory,
    RecoveryJournal,
    Preserve,
}

fn classify(name: &OsStr, profiles: bool) -> PurgeEntry {
    use PurgeEntry::{ManagedFile, Preserve, ProfilesDirectory, RecoveryJournal};
    let Some(name) = name.to_str() else {
        return Preserve;
    };
    if profiles {
        if matches!(name, "index.json" | "profiles.lock")
            || name
                .strip_suffix(".yaml")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            ManagedFile
        } else {
            Preserve
        }
    } else {
        match name {
            "backend-state.json"
            | "subscriptions.json"
            | "subscriptions.pending"
            | "subscriptions.lock"
            | "ui-prefs.json"
            | "backend.lock"
            | "lifecycle.lock" => ManagedFile,
            "profiles" => ProfilesDirectory,
            s if s.eq_ignore_ascii_case("proxy-journal.json") => RecoveryJournal,
            _ => Preserve,
        }
    }
}

fn data_path(token: Option<HANDLE>) -> Result<PathBuf> {
    use windows::Win32::UI::Shell::KF_FLAG_DONT_VERIFY;
    Ok(folder_path(&FOLDERID_LocalAppData, token, KF_FLAG_DONT_VERIFY)?.join("Mihomo"))
}

struct Root {
    _parent: Directory,
    dir: File,
}

fn child(parent: &File, name: &OsStr, access: Access) -> Result<Option<File>> {
    let Some(file) = relative::open(parent, name, access)? else {
        return Ok(None);
    };
    if inspect(
        &file,
        access == Access::Directory || access == Access::Ancestor,
    )? != inspect(parent, true)?
        || final_path(&file)? != final_path(parent)?.join(name)
    {
        return Err(Error::Denied("aliased user data"));
    }
    Ok(Some(file))
}

fn root(path: &Path, access: Access) -> Result<Option<Root>> {
    let parent = path.parent().ok_or(Error::Invalid("user data root"))?;
    let parent = match Directory::pin(parent, None) {
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let base = parent
        .chain
        .last()
        .ok_or(Error::Invalid("user data parent"))?;
    Ok(child(base, OsStr::new("Mihomo"), access)?.map(|dir| Root {
        _parent: parent,
        dir,
    }))
}

fn journal(dir: &File) -> Result<bool> {
    // Even a dangling link or a directory under this name is a blocker.
    Ok(child(dir, OsStr::new("proxy-journal.json"), Access::Probe)?.is_some())
}

#[cfg(feature = "burn")]
pub(crate) fn journal_present() -> Result<bool> {
    match root(&data_path(None)?, Access::Ancestor)? {
        Some(root) => journal(&root.dir),
        None => Ok(false),
    }
}

fn check_journal(dir: &File) -> Result<()> {
    if journal(dir)? {
        return Err(Error::Conflict("recover system proxy before uninstall"));
    }
    Ok(())
}

#[derive(Default)]
struct PurgePlan {
    files: Vec<File>,
    profiles: Option<File>,
}

impl PurgePlan {
    fn scan(&mut self, dir: &File, profiles: bool, locked: bool) -> Result<()> {
        relative::names(dir, |name| {
            match classify(name, profiles) {
                PurgeEntry::Preserve => {}
                PurgeEntry::RecoveryJournal => {
                    return Err(Error::Conflict("recover system proxy before uninstall"));
                }
                PurgeEntry::ProfilesDirectory => {
                    if let Some(folder) = child(dir, name, Access::Directory)? {
                        self.scan(&folder, true, locked)?;
                        self.profiles = Some(folder);
                    }
                }
                PurgeEntry::ManagedFile => {
                    if !(locked && name == "backend.lock")
                        && let Some(file) = child(dir, name, Access::Leaf)?
                    {
                        self.files.push(file);
                    }
                }
            }
            Ok(())
        })
    }
}

fn purge(path: &Path, apply: bool) -> Result<()> {
    let Some(root) = root(path, Access::Directory)? else {
        return Ok(());
    };
    check_journal(&root.dir)?;
    // Deny write sharing against every backend.lock writer, including waiting
    // writers. Never create the lock in the preflight or deferred checks.
    let lock = if apply {
        child(&root.dir, OsStr::new("backend.lock"), Access::Lock)?
    } else {
        None
    };
    let mut plan = PurgePlan::default();
    plan.scan(&root.dir, false, apply)?;
    check_journal(&root.dir)?;
    if let Some(lock) = lock {
        for file in plan.files {
            relative::remove(file, false)?;
        }
        if let Some(folder) = plan.profiles {
            relative::remove(folder, true)?;
        }
        check_journal(&root.dir)?;
        relative::remove(lock, false)?;
        relative::remove(root.dir, true)?;
    }
    Ok(())
}

#[cfg(feature = "burn")]
pub(crate) fn inspect_purge() -> Result<()> {
    purge(&data_path(None)?, false)
}

pub(crate) fn verify_proxy_recovered(token: HANDLE) -> Result<()> {
    purge(&data_path(Some(token))?, false)
}

pub(crate) fn purge_local_data(token: HANDLE) -> Result<()> {
    purge(&data_path(Some(token))?, true)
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
    fn exact_names() {
        for (name, profiles, wanted) in [
            ("ui-prefs.json", false, PurgeEntry::ManagedFile),
            ("subscriptions.pending", false, PurgeEntry::ManagedFile),
            ("profiles", false, PurgeEntry::ProfilesDirectory),
            ("PROXY-JOURNAL.JSON", false, PurgeEntry::RecoveryJournal),
            ("notes.yaml", true, PurgeEntry::Preserve),
            ("backend-state.json", true, PurgeEntry::Preserve),
            ("profiles", true, PurgeEntry::Preserve),
        ] {
            assert_eq!(classify(OsStr::new(name), profiles), wanted);
        }
    }

    #[test]
    fn purge_only_owned_leaves_and_empty_directories() -> Result<()> {
        use std::fs;
        for extras in [false, true] {
            let tmp = tempfile::tempdir()?;
            let data = tmp.path().join("Mihomo");
            let profiles = data.join("profiles");
            fs::create_dir_all(&profiles)?;
            for name in [
                "subscriptions.pending",
                "backend.lock",
                "backend-state.json",
                "ui-prefs.json",
            ] {
                fs::write(data.join(name), "managed")?;
            }
            let yaml = profiles.join(format!("{}.yaml", "ab".repeat(32)));
            fs::write(&yaml, "profile")?;
            fs::write(profiles.join("index.json"), "index")?;
            if extras {
                fs::create_dir(data.join("personal"))?;
                fs::write(data.join("personal/ui-prefs.json"), "keep")?;
                fs::write(profiles.join("my.yaml"), "keep")?;
                fs::write(data.join("notes"), "keep")?;
            }
            purge(&data, false)?;
            assert!(yaml.exists());
            purge(&data, true)?;
            purge(&data, true)?;
            assert_eq!(data.exists(), extras);
            assert_eq!(profiles.exists(), extras);
            assert!(!yaml.exists() && !data.join("subscriptions.pending").exists());
            assert!(!data.join("backend.lock").exists());
            if extras {
                for name in ["personal/ui-prefs.json", "profiles/my.yaml", "notes"] {
                    assert_eq!(fs::read(data.join(name))?, b"keep");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn locked_backend_or_managed_file_blocks_purge() -> Result<()> {
        use std::{fs, os::windows::fs::OpenOptionsExt};
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("Mihomo");
        fs::create_dir(&data)?;
        for name in ["backend.lock", "subscriptions.pending"] {
            let path = data.join(name);
            fs::write(&path, "busy")?;
            let guard = File::options().read(true).share_mode(0).open(&path)?;
            assert!(purge(&data, false).is_err());
            assert!(purge(&data, true).is_err());
            drop(guard);
            assert_eq!(fs::read(path)?, b"busy");
        }
        purge(&data, true)?;
        assert!(!data.exists());
        Ok(())
    }

    #[test]
    fn unsafe_entries_block_before_deletion() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("Mihomo");
        fs::create_dir(&data)?;
        let prefs = data.join("ui-prefs.json");
        fs::write(&prefs, "keep")?;
        let reserved = data.join("proxy-journal.json");
        fs::write(&reserved, "pending")?;
        assert!(purge(&data, true).is_err());
        fs::remove_file(&reserved)?;
        fs::create_dir(&reserved)?;
        assert!(purge(&data, true).is_err());
        fs::remove_dir(&reserved)?;
        fs::hard_link(&prefs, tmp.path().join("outside"))?;
        assert!(purge(&data, true).is_err());
        fs::remove_file(tmp.path().join("outside"))?;
        fs::write(data.join("profiles"), "wrong type")?;
        assert!(purge(&data, true).is_err());
        assert_eq!(fs::read(prefs)?, b"keep");
        Ok(())
    }
}
