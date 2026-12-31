use crate::Result;
use mihomo_contract::config::ConfigName;
use mihomo_platform::paths::{self, ProtectedDirectory};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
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

    pub(super) fn rules(&self) -> PathBuf {
        self.data.join("assets").join("rules")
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

    // Optional fonts belong to the user. Never adopt binaries or follow a
    // redirected font directory, even under a trusted Program Files parent.
    pub(super) fn check_reusable_app(&self) -> Result<()> {
        if !present(&self.app)? {
            return Ok(());
        }
        let app = ProtectedDirectory::pin(&self.app)?;
        for entry in fs::read_dir(app.path())? {
            let entry = entry?;
            if entry.file_name() != "fonts" {
                return Err("unexpected application files".into());
            }
            ProtectedDirectory::pin(&entry.path())?;
        }
        Ok(())
    }

    pub(super) fn require_fresh(&self, registered: bool) -> Result<()> {
        if registered || present(&self.data)? {
            return Err("installation location or service already owned".into());
        }
        self.check_reusable_app()
    }

    fn managed<'a>(&self, owner: &'a str) -> impl Iterator<Item = (PathBuf, Option<&'a str>)> {
        self.directories()
            .into_iter()
            .map(|path| (path, None))
            .chain([(self.data.join("inbox"), Some(owner))])
    }

    pub(super) fn check_existing(&self, owner: &str) -> Result<()> {
        for path in [
            &self.app,
            &self.app.join("fonts"),
            &self.app.join("licenses"),
        ] {
            if present(path)? {
                ProtectedDirectory::pin(path)?;
            }
        }
        for (path, grant) in self.managed(owner) {
            if present(&path)? {
                paths::verify_managed(&path, grant)?;
            }
        }
        // MSI creates this child under the managed assets DACL. Check any
        // existing directory before MSI writes files during maintenance.
        if present(&self.rules())? {
            ProtectedDirectory::pin(&self.rules())?;
        }
        Ok(())
    }

    // An upgrade rollback can return to a release with no rule seeds.
    // Leave restored payloads and any unexpected files to their owner.
    pub(super) fn remove_empty_rules(&self) -> Result<()> {
        let path = self.rules();
        if present(&path)? {
            let rules = ProtectedDirectory::pin(&path)?;
            if fs::read_dir(rules.path())?.next().transpose()?.is_none() {
                drop(rules);
                remove_dir(&path)?;
            }
        }
        Ok(())
    }

    pub(super) fn create(&self, owner: &str, fresh: bool) -> Result<()> {
        let _parent = ProtectedDirectory::pin(self.app.parent().ok_or("application path")?)?;
        if !present(&self.app)? {
            fs::create_dir(&self.app)?;
        }
        let _app = ProtectedDirectory::pin(&self.app)?;
        if fresh {
            self.check_reusable_app()?;
        }
        for (path, grant) in self.managed(owner) {
            if !fresh && present(&path)? {
                paths::verify_managed(&path, grant)?;
            } else {
                paths::create_managed(&path, grant)?;
            }
        }
        Ok(())
    }

    pub(super) fn check(&self, owner: &str) -> Result<()> {
        ProtectedDirectory::pin(&self.app)?;
        for (path, grant) in self.managed(owner) {
            paths::verify_managed(&path, grant)?;
        }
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
            remove_dir(&inbox)?;
        }
        for path in self.directories() {
            if !present(&path)? {
                continue;
            }
            paths::verify_managed(&path, None)?;
            let dir = ProtectedDirectory::pin(&path)?;
            if path == self.data.join("assets") {
                self.remove_empty_rules()?;
            } else if path == self.private() {
                for leaf in ["policy.json", "core-pin.json", "installation.json"] {
                    unlink(&dir, leaf)?;
                }
            } else if path == self.data.join("runtime") {
                unlink(&dir, "supervisor.lock")?;
                let live = path.join("live");
                if present(&live)? {
                    // Only the service can populate this generated home.
                    ProtectedDirectory::pin(&live)?;
                    retry_removal(|| fs::remove_dir_all(&live))?;
                }
            }
            drop(dir);
            remove_dir(&path)?;
        }
        if present(&self.app)? {
            ProtectedDirectory::pin(&self.app)?;
            if present(&self.app.join("fonts"))? {
                return Ok(());
            }
            match remove_dir(&self.app) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

// Explorer and antivirus filters can briefly hold a handle after MSI removes
// the last file. Only retry contention, for at most 3.15 s of total backoff.
fn retry_removal(mut remove: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for delay in [50, 100, 200, 400, 800, 1600] {
        match remove() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 145)) => {
                std::thread::sleep(Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    remove()
}

pub(super) fn remove_dir(path: &Path) -> io::Result<()> {
    retry_removal(|| fs::remove_dir(path))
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
