//! One unlock per CLI operation, including multi-step and background syncs.
use crate::{quantum, sshconfig::Host};
use ssh_key::{LineEnding, PrivateKey};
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
                    Identity::new(&key).map_err(|e| format!("SSH identity: {e}"))?,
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
        crate::util::apply_ssh_config(&mut cmd);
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
                "ForwardAgent=no",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "PubkeyAuthentication=yes",
                "-o",
                "PreferredAuthentications=publickey",
            ]);
            #[cfg(any(not(target_os = "linux"), feature = "portable"))]
            identity.askpass(&mut cmd);
        }
        cmd
    }
}

struct Identity {
    path: PathBuf,
    #[cfg(all(target_os = "linux", not(feature = "portable")))]
    _file: std::fs::File,
    #[cfg(any(not(target_os = "linux"), feature = "portable"))]
    portable: PortableKey,
}

impl Identity {
    #[cfg(all(target_os = "linux", not(feature = "portable")))]
    fn new(key: &PrivateKey) -> Result<Self, Box<dyn std::error::Error>> {
        use rustix::fs::{fchmod, memfd_create, MemfdFlags, Mode};
        use std::os::fd::AsRawFd;
        // OpenSSH reopens -i by name and closes inherited descriptors. Keep
        // this anonymous memory file open in the parent until SSH finishes.
        let fd = memfd_create("servers", MemfdFlags::CLOEXEC)?;
        fchmod(&fd, Mode::RUSR | Mode::WUSR)?;
        let mut file = std::fs::File::from(fd);
        key.write_openssh(&mut file, LineEnding::LF)?;
        let path = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
        Ok(Self {
            path: path.into(),
            _file: file,
        })
    }
}

// Outside Linux, give OpenSSH an encrypted temporary key so even a hard
// termination cannot leave a usable private key on disk.
#[cfg(any(not(target_os = "linux"), feature = "portable"))]
mod portable {
    use super::*;
    use zeroize::Zeroizing;

    const FILE_NAME: &str = "SERVERS_TEMP_KEY_NAME";
    const PASSPHRASE: &str = "SERVERS_TEMP_PASSPHRASE";

    pub(super) struct PortableKey {
        _file: tempfile::NamedTempFile,
        helper: PathBuf,
        passphrase: Zeroizing<String>,
    }

    impl Identity {
        pub(super) fn new(key: &PrivateKey) -> Result<Self, Box<dyn std::error::Error>> {
            let passphrase = quantum::random_secret()?;
            let encrypted = key.encrypt_with_cipher(
                &mut getrandom::SysRng,
                ssh_key::Cipher::Aes256Gcm,
                passphrase.as_bytes(),
            )?;
            let mut file = tempfile::Builder::new()
                .prefix("servers-")
                .tempfile_in(crate::util::home().join(".ssh"))?;
            encrypted.write_openssh(&mut file, LineEnding::LF)?;
            Ok(Self {
                path: file.path().into(),
                portable: PortableKey {
                    _file: file,
                    helper: std::env::current_exe()?,
                    passphrase,
                },
            })
        }

        pub(super) fn askpass(&self, cmd: &mut Command) {
            // This throwaway password only unlocks the temporary copy. Never
            // pass the user's ML-KEM secret to OpenSSH or the helper.
            cmd.env("SSH_ASKPASS", &self.portable.helper)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env(FILE_NAME, self.path.file_name().unwrap())
                .env(PASSPHRASE, self.portable.passphrase.as_str())
                .args(["-o", "BatchMode=no", "-o", "NumberOfPasswordPrompts=1"]);
        }
    }

    pub fn answer_askpass(args: &[String]) -> bool {
        let Ok(passphrase) = std::env::var(PASSPHRASE) else {
            return false;
        };
        // Never answer a host key challenge or a server's password prompt.
        if let ([prompt], Ok(name)) = (args, std::env::var(FILE_NAME)) {
            if prompt.starts_with("Enter passphrase for key ") && prompt.contains(&name) {
                println!("{passphrase}");
                return true;
            }
        }
        std::process::exit(1)
    }
}

#[cfg(any(not(target_os = "linux"), feature = "portable"))]
pub use portable::answer_askpass;
#[cfg(any(not(target_os = "linux"), feature = "portable"))]
use portable::PortableKey;
