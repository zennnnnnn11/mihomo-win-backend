//! User storage and handle-based validation of service-controlled paths.

mod acl;
mod managed;
mod relative;
pub use managed::{create_managed, verify_managed};
#[cfg(feature = "burn")]
pub(crate) use managed::{inspect_purge, journal_present};
pub(crate) use managed::{purge_local_data, verify_proxy_recovered};

use crate::{
    Error, Result,
    native::{handle, wide},
};
use mihomo_contract::{config::ConfigName, update::Sha256Digest};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, GetDriveTypeW,
            GetFileInformationByHandle, GetFileType, GetFinalPathNameByHandleW, READ_CONTROL,
            VOLUME_NAME_DOS,
        },
        System::{Com::CoTaskMemFree, WindowsProgramming::DRIVE_FIXED},
        UI::Shell::{
            FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFilesX64, KF_FLAG_DEFAULT,
            SHGetKnownFolderPath,
        },
    },
    core::{GUID, PCWSTR, PWSTR},
};

struct ShellPath(PWSTR);

impl Drop for ShellPath {
    fn drop(&mut self) {
        // SAFETY: Only SHGetKnownFolderPath results are stored here, each exactly once.
        unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
    }
}

fn known_folder(id: &GUID, token: Option<HANDLE>) -> Result<PathBuf> {
    folder_path(id, token, KF_FLAG_DEFAULT)
}

fn folder_path(
    id: &GUID,
    token: Option<HANDLE>,
    flags: windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG,
) -> Result<PathBuf> {
    // SAFETY: The GUID is valid for the call and the returned allocation is immediately owned.
    let path = ShellPath(unsafe { SHGetKnownFolderPath(id, flags, token)? });
    // SAFETY: The shell returns a terminated path, kept alive until after this copy.
    Ok(OsString::from_wide(unsafe { path.0.as_wide() }).into())
}

/// # Errors
/// Returns the shell lookup error for the current user's local data root.
pub fn local_app_data() -> Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData, None)
}

/// # Errors
/// Returns the shell lookup error for the machine data root.
pub fn program_data() -> Result<PathBuf> {
    known_folder(&FOLDERID_ProgramData, None)
}

/// # Errors
/// Fails if the system cannot resolve the native x64 Program Files directory.
pub fn program_files() -> Result<PathBuf> {
    known_folder(&FOLDERID_ProgramFilesX64, None)
}

/// User-session data only. A missing directory selects installed mode.
///
/// # Errors
/// Propagates errors other than absence so access failures never switch profiles.
pub fn portable_data(exe_dir: &Path) -> Result<Option<PathBuf>> {
    let path = exe_dir.join("data");
    match path.metadata() {
        Ok(meta) => Ok(meta.is_dir().then_some(path)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// # Errors
/// Fails if the executable directory or selected user data root cannot be resolved.
pub fn user_data() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or(Error::Invalid("executable directory"))?;
    match portable_data(dir)? {
        Some(path) => Ok(path),
        None => Ok(local_app_data()?.join("Mihomo")),
    }
}

fn local_components(path: &Path) -> Result<(PathBuf, Vec<&OsStr>)> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(Error::Invalid("drive path"));
    };
    if !matches!(prefix.kind(), Prefix::Disk(_)) || parts.next() != Some(Component::RootDir) {
        return Err(Error::Invalid("local drive root"));
    }
    let mut root = PathBuf::from(prefix.as_os_str());
    root.push(r"\");
    let mut names = Vec::new();
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(Error::Invalid("path component"));
        };
        let text = name.to_str().ok_or(Error::Invalid("path encoding"))?;
        if text.contains([':', '\0']) || text.ends_with([' ', '.']) {
            return Err(Error::Invalid("ambiguous path component"));
        }
        names.push(name);
    }
    if names.is_empty() {
        return Err(Error::Invalid("empty directory chain"));
    }
    Ok((root, names))
}

fn inspect(file: &File, directory: bool) -> Result<u32> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: File keeps the handle valid and info is writable.
    unsafe { GetFileInformationByHandle(handle(file), &raw mut info)? };
    // SAFETY: Borrowed disk candidate remains open for the call.
    let kind = unsafe { GetFileType(handle(file)) };
    if kind != FILE_TYPE_DISK {
        return Err(Error::Denied("not a disk handle"));
    }
    verify_file_info(&info, directory)
}

fn verify_file_info(info: &BY_HANDLE_FILE_INFORMATION, directory: bool) -> Result<u32> {
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE).0 != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(Error::Denied("unexpected file type or link count"));
    }
    Ok(info.dwVolumeSerialNumber)
}

fn final_path(file: &File) -> Result<PathBuf> {
    let mut buf = vec![0; 32768];
    // SAFETY: The handle is borrowed and the binding supplies the slice's actual capacity.
    let len =
        unsafe { GetFinalPathNameByHandleW(handle(file), &mut buf, VOLUME_NAME_DOS) } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if len >= buf.len() {
        return Err(Error::Invalid("final path length"));
    }
    Ok(OsString::from_wide(&buf[..len]).into())
}

// A fixed drive letter can still map to a subdirectory. VOLUME_NAME_DOS
// must resolve the opened handle to the same drive's actual root.
fn is_volume_root(requested: &Path, resolved: &Path) -> bool {
    let Some(root) = requested.to_str() else {
        return false;
    };
    matches!(root.as_bytes(), [drive, b':', b'\\'] if drive.is_ascii_alphabetic())
        && resolved
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
            .is_some_and(|path| path.eq_ignore_ascii_case(root))
}

struct Directory {
    path: PathBuf,
    canonical: PathBuf,
    volume: u32,
    chain: Vec<File>,
}

impl Directory {
    fn pin(path: &Path, scope: Option<acl::Scope<'_>>) -> Result<Self> {
        let (mut current, parts) = local_components(path)?;
        let root = wide(&current)?;
        // SAFETY: The local drive root is terminated and lives across the call.
        if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } != DRIVE_FIXED {
            return Err(Error::Denied("non-fixed volume"));
        }
        let mut chain = Vec::new();
        let mut canonical = PathBuf::new();
        let mut volume = 0;
        for i in 0..=parts.len() {
            if i > 0 {
                current.push(parts[i - 1]);
            }
            let dir = if scope.is_none() && i > 0 {
                relative::open(&chain[i - 1], parts[i - 1], relative::Access::Ancestor)?
                    .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
            } else {
                OpenOptions::new()
                    .access_mode((FILE_READ_ATTRIBUTES | READ_CONTROL).0)
                    .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
                    .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
                    .open(&current)?
            };
            let serial = inspect(&dir, true)?;
            let resolved = final_path(&dir)?;
            if i > 0 && (volume != serial || resolved.parent() != Some(&canonical)) {
                return Err(Error::Denied("directory outside pinned chain"));
            }
            if i == 0 && !is_volume_root(&current, &resolved) {
                return Err(Error::Denied("aliased volume root"));
            }
            if let Some(leaf) = scope {
                acl::check(
                    &dir,
                    if i == 0 {
                        acl::Scope::VolumeRoot
                    } else if i < parts.len() {
                        acl::Scope::Ancestor
                    } else {
                        leaf
                    },
                )?;
            }
            volume = serial;
            canonical = resolved;
            chain.push(dir);
        }
        Ok(Self {
            path: current,
            canonical,
            volume,
            chain,
        })
    }

    fn open(&self, leaf: &OsStr) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(self.path.join(leaf))?;
        if inspect(&file, false)? != self.volume || final_path(&file)? != self.canonical.join(leaf)
        {
            return Err(Error::Denied("file outside pinned directory or aliased"));
        }
        Ok(file)
    }
}

/// A directory whose chain cannot be renamed while held.
pub struct ProtectedDirectory(Directory);

impl ProtectedDirectory {
    /// # Errors
    /// Rejects untrusted owners, writable ACLs, aliases crossing directories and reparse points.
    pub fn pin(path: &Path) -> Result<Self> {
        Directory::pin(path, Some(acl::Scope::Directory(None))).map(Self)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// Compare normalized final handle paths, including equality. Both
    /// directory chains remain pinned throughout the caller's operation.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        other.0.canonical.starts_with(&self.0.canonical)
    }

    /// Open a protected regular file with the binary's ownership, link, ACL
    /// and sharing checks. The name must be a single literal leaf.
    ///
    /// # Errors
    /// Rejects ambiguous names, aliases, reparse points and untrusted files.
    pub fn open_file(&self, leaf: &str) -> Result<File> {
        if leaf.is_empty() || leaf.contains(['/', '\\', ':', '\0']) || leaf.ends_with(['.', ' ']) {
            return Err(Error::Invalid("protected file name"));
        }
        let file = self.0.open(OsStr::new(leaf))?;
        acl::check(&file, acl::Scope::Binary)?;
        Ok(file)
    }

    /// Check the service-controlled manifest pin on every launch, including preflight.
    ///
    /// # Errors
    /// Fails on unsafe files, I/O or digest mismatch.
    pub fn verify_binary(&self, expected: Sha256Digest) -> Result<VerifiedBinary<'_>> {
        Ok(VerifiedBinary {
            _file: self.verify_file("mihomo.exe", expected)?,
            directory: self,
        })
    }

    /// # Errors
    /// Rejects unsafe files or a digest mismatch and retains the checked handle.
    pub fn verify_file(&self, leaf: &str, expected: Sha256Digest) -> Result<File> {
        let mut file = self.open_file(leaf)?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 16384];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        if digest.finalize()[..] != expected.0 {
            return Err(Error::Verification("binary SHA-256"));
        }
        Ok(file)
    }
}

/// Single-use launch authority. The file denies write/delete sharing until creation returns.
pub struct VerifiedBinary<'a> {
    _file: File,
    directory: &'a ProtectedDirectory,
}

impl VerifiedBinary<'_> {
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.directory.path().join("mihomo.exe")
    }
}

/// Read from the checked handle, never reopen the inbox name in the service.
///
/// # Errors
/// Requires an administrator-pinned inbox and a single-link file owned by the enrolled user.
pub fn open_inbox(directory: &Path, owner_sid: &str, name: &ConfigName) -> Result<File> {
    let pin = Directory::pin(directory, Some(acl::Scope::Directory(Some(owner_sid))))?;
    let file = pin.open(OsStr::new(name.as_str()))?;
    acl::check(&file, acl::Scope::Candidate(owner_sid))?;
    Ok(file)
}

/// Publish a per-user candidate in the provisioned create-only directory.
/// Elevated tokens can otherwise create files owned by Administrators. The
/// enrolled user needs DELETE on the leaf for subsequent atomic replacement.
///
/// # Errors
/// Propagates creation, owner/DACL, sync and atomic rename failures.
pub fn publish_inbox(directory: &Path, name: &ConfigName, data: &[u8]) -> Result<()> {
    use std::{io::Write, os::windows::io::FromRawHandle};
    use windows::Win32::{
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::{
            CREATE_NEW, CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
            FILE_SHARE_NONE,
        },
    };
    let owner = crate::pipe::current_user_sid()?;
    let descriptor = crate::native::security_descriptor(&format!(
        "O:{owner}D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRSD;;;{owner})"
    ))?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: crate::native::bytes::<SECURITY_ATTRIBUTES>()?,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    let mut tmp = tempfile::Builder::new().make_in(directory, |path| {
        let name = wide(path).map_err(io::Error::other)?;
        // SAFETY: CREATE_NEW binds the live descriptor at creation. The name
        // is terminated and neither buffer is retained after the call.
        let raw = unsafe {
            CreateFileW(
                windows::core::PCWSTR(name.as_ptr()),
                (FILE_GENERIC_WRITE | DELETE).0,
                FILE_SHARE_NONE,
                Some(&raw const attributes),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(io::Error::from)?;
        // SAFETY: A successful create returns one exclusively owned file handle.
        Ok(unsafe { File::from_raw_handle(raw.0) })
    })?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    rename_candidate(tmp.as_file(), name)?;
    tmp.disable_cleanup(true);
    Ok(())
}

fn rename_candidate(file: &File, name: &ConfigName) -> Result<()> {
    use windows::{
        Wdk::Storage::FileSystem::{
            FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
        },
        Win32::System::IO::IO_STATUS_BLOCK,
    };

    // FILE_RENAME_INFORMATION with room for a 64-byte ASCII stem and ".yaml".
    #[repr(C)]
    struct Rename {
        replace: u32,
        root: HANDLE,
        length: u32,
        leaf: [u16; 69],
    }
    const _: () = assert!(
        std::mem::offset_of!(Rename, leaf)
            == std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName)
    );
    let mut info = Rename {
        replace: 1,
        root: HANDLE::default(),
        length: u32::try_from(name.as_str().len())? * 2,
        leaf: [0; 69],
    };
    if name.as_str().len() > info.leaf.len() {
        return Err(Error::Invalid("candidate name"));
    }
    for (unit, byte) in info.leaf.iter_mut().zip(name.as_str().bytes()) {
        *unit = u16::from(byte);
    }
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The synchronous DELETE handle, aligned input and writable status
    // live through completion. A null root and a bare ConfigName rename in place
    // without reopening the create-only directory with SYNCHRONIZE (W-020).
    unsafe {
        NtSetInformationFile(
            handle(file),
            &raw mut status,
            (&raw const info).cast(),
            crate::native::bytes::<Rename>()?,
            FileRenameInformation,
        )
    }
    .ok()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparse_points_are_never_plain_directories_or_files() {
        for directory in [false, true] {
            let mut info = BY_HANDLE_FILE_INFORMATION {
                dwFileAttributes: if directory {
                    FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    0
                },
                nNumberOfLinks: 1,
                ..Default::default()
            };
            assert!(verify_file_info(&info, directory).is_ok());
            info.dwFileAttributes |= FILE_ATTRIBUTE_REPARSE_POINT.0;
            assert!(verify_file_info(&info, directory).is_err());
        }
    }

    #[test]
    fn publish_replaces_the_same_leaf_without_leaving_temporaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let leaf = format!("{}.yaml", "a".repeat(64));
        let name = leaf.parse().unwrap();
        for contents in ["first", "second"] {
            publish_inbox(dir.path(), &name, contents.as_bytes())?;
            assert_eq!(std::fs::read_to_string(dir.path().join(&leaf))?, contents);
            assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn portable_requires_a_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        assert_eq!(portable_data(dir)?, None);
        std::fs::write(dir.join("data"), [])?;
        assert_eq!(portable_data(dir)?, None);
        std::fs::remove_file(dir.join("data"))?;
        std::fs::create_dir(dir.join("data"))?;
        assert_eq!(portable_data(dir)?, Some(dir.join("data")));
        Ok(())
    }

    #[test]
    fn service_paths_are_local_and_unambiguous() {
        for path in [
            r"C:",
            r"\foo",
            r"C:\",
            r"\\host\share\app",
            r"\\?\C:\app",
            r"C:\abc\..\app",
            r"C:\dir:file",
            r"C:\app.",
            r"C:\app ",
        ] {
            assert!(local_components(Path::new(path)).is_err(), "{path}");
        }
        assert!(local_components(Path::new(r"C:\Program Files\Mihomo")).is_ok());
    }

    #[test]
    fn volume_root_requires_the_matching_resolved_local_root() {
        assert!(is_volume_root(Path::new(r"d:\"), Path::new(r"\\?\D:\")));
        for (requested, resolved) in [
            (r"C:\", r"\\?\C:\ProgramData"),
            (r"C:\", r"\\?\D:\"),
            (r"C:\", r"\\?\UNC\host\share\"),
            (r"C:\", r"\\?\C:"),
            (r"C:\", r"C:\"),
            (r"C:\folder", r"\\?\C:\folder"),
            (r"C:", r"\\?\C:"),
            (r"\\host\share\", r"\\?\UNC\host\share\"),
        ] {
            assert!(!is_volume_root(Path::new(requested), Path::new(resolved)));
        }
    }
}
