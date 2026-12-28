//! One unlock per CLI operation, including multi-step and background syncs.
use crate::{quantum, sshconfig::Host};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

#[derive(Clone)]
pub struct Session {
    pub alias: String,
    identity: Option<Arc<Identity>>,
}

impl Session {
    pub fn open(host: &Host) -> Result<Self, String> {
        let identity = match host.identity.as_deref() {
            Some(path) if quantum::protected(path) => {
                let key = quantum::unlock(host, path)?;
                Some(Arc::new(
                    Identity::new(key.as_bytes()).map_err(|e| format!("SSH identity: {e}"))?,
                ))
            }
            _ => None,
        };
        Ok(Self {
            alias: host.alias.clone(),
            identity,
        })
    }

    pub fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        if let Some(identity) = &self.identity {
            // Never cache this key, use an existing master, or leave a reusable
            // control socket behind when the protected operation ends.
            cmd.arg("-i").arg(&identity.path).args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "AddKeysToAgent=no",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "PreferredAuthentications=publickey",
            ]);
        }
        cmd
    }
}

struct Identity {
    path: PathBuf,
    #[cfg(target_os = "linux")]
    _file: std::fs::File,
    #[cfg(not(target_os = "linux"))]
    _file: tempfile::NamedTempFile,
}

impl Identity {
    #[cfg(target_os = "linux")]
    fn new(key: &[u8]) -> std::io::Result<Self> {
        use rustix::fs::{fchmod, memfd_create, MemfdFlags, Mode};
        use std::os::fd::AsRawFd;
        // OpenSSH reopens -i by name and closes inherited descriptors. Keep
        // this anonymous memory file open in the parent until SSH finishes.
        let fd = memfd_create("servers", MemfdFlags::CLOEXEC)?;
        fchmod(&fd, Mode::RUSR | Mode::WUSR)?;
        let mut file = std::fs::File::from(fd);
        file.write_all(key)?;
        let path = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
        Ok(Self {
            path: path.into(),
            _file: file,
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn new(key: &[u8]) -> std::io::Result<Self> {
        // Use the user's SSH directory (inherited private ACL on Windows,
        // 0600 on Unix). NamedTempFile unlinks on both success and error.
        let mut file = tempfile::NamedTempFile::new_in(crate::util::home().join(".ssh"))?;
        file.write_all(key)?;
        Ok(Self {
            path: file.path().into(),
            _file: file,
        })
    }
}
