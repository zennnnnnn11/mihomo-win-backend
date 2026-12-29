use crate::Result;
use mihomo_contract::config::ConfigName;
use mihomo_platform::{
    firewall::Firewall,
    paths::{self, ProtectedDirectory},
};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};
use windows_service::{
    service::{Service, ServiceAccess, ServiceStartType, ServiceType},
    service_manager::{ServiceManager, ServiceManagerAccess},
};

const SERVICE: &str = "MihomoWinService";

pub(super) struct Layout {
    pub(super) app: PathBuf,
    pub(super) data: PathBuf,
}

impl Layout {
    pub(super) fn resolve() -> Result<Self> {
        Ok(Self {
            app: paths::program_files()?.join("Mihomo"),
            data: paths::program_data()?.join("Mihomo"),
        })
    }

    pub(super) fn private(&self) -> PathBuf {
        self.data.join("private")
    }

    pub(super) fn core(&self) -> PathBuf {
        self.app.join("core")
    }

    pub(super) fn command(&self) -> Result<String> {
        let exe = self.app.join("mihomo-service.exe");
        let policy = self.private().join("policy.json");
        Ok(format!(
            r#""{}" run-service --policy "{}""#,
            exe.to_str().ok_or("service path")?,
            policy.to_str().ok_or("policy path")?
        ))
    }

    pub(super) fn service(&self, access: ServiceAccess) -> Result<Option<Service>> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        let service = match manager.open_service(
            SERVICE,
            access | ServiceAccess::QUERY_CONFIG | ServiceAccess::QUERY_STATUS,
        ) {
            Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => {
                return Ok(None);
            }
            other => other?,
        };
        let config = service.query_config()?;
        if config.service_type != ServiceType::OWN_PROCESS
            || config.start_type != ServiceStartType::AutoStart
            || config.account_name.as_deref() != Some(OsStr::new("LocalSystem"))
            || config.executable_path.as_os_str() != OsStr::new(&self.command()?)
        {
            return Err("conflicting service registration".into());
        }
        Ok(Some(service))
    }

    fn directories(&self) -> [PathBuf; 4] {
        [
            self.core(),
            self.private(),
            self.data.join("assets"),
            self.data.join("runtime"),
        ]
    }

    pub(super) fn require_fresh(&self, registered: bool) -> Result<()> {
        if registered || present(&self.app)? || present(&self.data)? {
            return Err("installation location or service already owned".into());
        }
        Ok(())
    }

    pub(super) fn create(&self, owner: &str) -> Result<()> {
        // The desktop and CLI inherit Program Files read/execute permissions.
        let _parent = ProtectedDirectory::pin(self.app.parent().ok_or("application path")?)?;
        fs::create_dir(&self.app)?;
        let _app = ProtectedDirectory::pin(&self.app)?;
        for path in self.directories() {
            paths::create_managed(&path, None)?;
        }
        paths::create_managed(&self.data.join("inbox"), Some(owner))?;
        Ok(())
    }

    pub(super) fn check(&self, owner: &str) -> Result<()> {
        ProtectedDirectory::pin(&self.app)?;
        for path in self.directories() {
            paths::verify_managed(&path, None)?;
        }
        paths::verify_managed(&self.data.join("inbox"), Some(owner))?;
        Ok(())
    }

    pub(super) fn remove_firewall(&self) -> Result<()> {
        let core = ProtectedDirectory::pin(&self.core())?;
        Firewall::open(&core)?.remove()?;
        Ok(())
    }

    // MSI has already removed the packaged files. Never recursively delete an
    // install root, a user-writable inbox, or a directory discovered by name.
    pub(super) fn clean(&self, owner: &str) -> Result<()> {
        if self.service(ServiceAccess::empty())?.is_some() {
            return Err("service still registered".into());
        }
        let inbox = self.data.join("inbox");
        if present(&inbox)? {
            paths::verify_managed(&inbox, Some(owner))?;
            for entry in fs::read_dir(&inbox)? {
                let name = entry?.file_name().into_string().map_err(|_| "inbox name")?;
                let config = ConfigName::try_from(name)?;
                drop(paths::open_inbox(&inbox, owner, &config)?);
                fs::remove_file(inbox.join(config.as_str()))?;
            }
            fs::remove_dir(inbox)?;
        }
        for path in self.directories() {
            if !present(&path)? {
                continue;
            }
            paths::verify_managed(&path, None)?;
            let dir = ProtectedDirectory::pin(&path)?;
            if path == self.private() {
                for leaf in ["policy.json", "core-pin.json", "installation.json"] {
                    unlink(&dir, leaf)?;
                }
            } else if path == self.data.join("runtime") {
                unlink(&dir, "supervisor.lock")?;
                let live = path.join("live");
                if present(&live)? {
                    // Only the service can populate this generated home.
                    ProtectedDirectory::pin(&live)?;
                    fs::remove_dir_all(live)?;
                }
            }
            drop(dir);
            fs::remove_dir(path)?;
        }
        if present(&self.app)? {
            ProtectedDirectory::pin(&self.app)?;
            match fs::remove_dir(&self.app) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

pub(super) fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn unlink(dir: &ProtectedDirectory, leaf: &str) -> Result<()> {
    match dir.open_file(leaf) {
        Ok(file) => {
            drop(file);
            fs::remove_file(dir.path().join(leaf))?;
        }
        Err(mihomo_platform::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
