//! Use the initial credential just to install a public key.
use crate::{quantum, sshconfig, util};
use sshconfig::Host;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

enum Login<'a> {
    Password(&'a str),
    Identity(PathBuf),
    Config(PathBuf),
}

impl<'a> Login<'a> {
    fn detect(input: &'a str) -> Result<Self, String> {
        if input.is_empty() {
            return Err("expected a password or path".into());
        }
        let path = util::expand_path(input);
        if !path.is_file() {
            return Ok(Self::Password(input));
        }

        // Let OpenSSH parse the file. We only need to distinguish -i from -F.
        let mut header = [0; 64];
        let n = fs::File::open(&path)
            .and_then(|mut f| f.read(&mut header))
            .map_err(|e| format!("cannot read SSH file: {e}"))?;
        if header[..n].starts_with(b"-----BEGIN ") {
            Ok(Self::Identity(path))
        } else {
            Ok(Self::Config(path))
        }
    }

    fn endpoint(&self, address: &str, hostname: &str) -> Result<(String, Option<u16>), String> {
        let Self::Config(path) = self else {
            return Ok((hostname.into(), None));
        };
        // A config can name another host and/or port. Resolve them without
        // making a connection, so the new alias works without the original file.
        let out = Command::new("ssh")
            .args(["-G", "-F"])
            .arg(path)
            .arg(address)
            .output()
            .map_err(|e| format!("ssh -G: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "ssh -G: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let config = String::from_utf8_lossy(&out.stdout);
        let value = |key| config.lines().find_map(|line| line.strip_prefix(key));
        let host = value("hostname ").ok_or("SSH config has no hostname")?;
        let port = value("port ")
            .and_then(|p| p.parse().ok())
            .ok_or("invalid SSH port")?;
        Ok((host.to_string(), Some(port)))
    }

    fn install(&self, address: &str, public_key: &str) -> Result<(), String> {
        let remote = format!(
            "umask 077 && mkdir -p ~/.ssh && printf '%s\\n' {} >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys",
            util::sh_quote(public_key.trim())
        );
        let mut cmd = match self {
            Self::Password(_) => {
                let mut cmd = Command::new("sshpass");
                // Keep the password out of the process list and environment.
                cmd.args(["-d", "0", "ssh", "-o", "PreferredAuthentications=password"])
                    .stdin(Stdio::piped());
                cmd
            }
            Self::Identity(path) => {
                let mut cmd = Command::new("ssh");
                cmd.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(path);
                cmd
            }
            Self::Config(path) => {
                let mut cmd = Command::new("ssh");
                cmd.arg("-F").arg(path);
                cmd
            }
        };
        println!(
            "{}",
            util::info(&format!("installing key on {} ...", address))
        );
        let mut child = cmd
            .args([
                "-n",
                "-o",
                "StrictHostKeyChecking=accept-new",
                "-o",
                "ConnectTimeout=10",
                address,
                &remote,
            ])
            .spawn()
            .map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
        let sent = if let Self::Password(password) = self {
            writeln!(child.stdin.take().unwrap(), "{password}")
        } else {
            Ok(())
        };
        let status = child.wait().map_err(|e| format!("ssh: {e}"))?;
        if !status.success() || sent.is_err() {
            return Err("could not install the key on the server".into());
        }
        Ok(())
    }
}

pub fn server(config: &Path, hosts: &[Host], args: &[String]) -> Result<(), String> {
    let protected = match args {
        [] => false,
        [arg] if arg == "--hashed=quantum" => true,
        _ => return Err("usage: servers add [--hashed=quantum]".into()),
    };
    let address = util::ask("server (user@host): ")?;
    let (user, hostname) = address.split_once('@').ok_or("expected user@host")?;
    if user.is_empty() || address.starts_with('-') || address.contains(char::is_whitespace) {
        return Err("invalid user@host".into());
    }
    let alias = sshconfig::alias_for(hostname);
    if !sshconfig::valid_alias(&alias)
        || !sshconfig::valid_alias(hostname)
        || hostname.contains('@')
    {
        return Err("invalid hostname".into());
    }
    if hosts.iter().any(|h| h.alias.eq_ignore_ascii_case(&alias)) {
        return Err(format!("alias '{alias}' already exists (rename it first)"));
    }
    let input = util::read_password("password or path to SSH config/private key (used once): ")?;
    let login = Login::detect(&input)?;
    let (hostname, port) = login.endpoint(&address, hostname)?;
    if protected {
        let dir = config.parent().ok_or("missing SSH directory")?;
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let key = quantum::generate(&format!("{user}@{hostname}"))?;
        login.install(&address, &key.public)?;
        sshconfig::add_host(config, &alias, &hostname, user, Some(&key.identity), port)?;
        let path = key
            .file
            .keep()
            .map_err(|e| format!("cannot keep encrypted identity: {e}"))?;
        println!(
            "{} added '{}' to ~/.ssh/config — try: servers {}",
            util::ok("ok:"),
            alias,
            alias
        );
        println!(
            "ML-KEM-1024 + AES-256-GCM encrypted key: {}",
            path.display()
        );
        println!("Keep this secret off the server. It will only be shown once.");
        // Don't send a secret to a redirected stdout during an interactive add.
        use std::io::IsTerminal;
        if !std::io::stdout().is_terminal() && std::io::stderr().is_terminal() {
            eprintln!("Post-quantum key: {}", *key.secret);
        } else {
            println!("Post-quantum key: {}", *key.secret);
        }
        return Ok(());
    }
    let pubkey = util::ensure_key()?;
    let key_body = fs::read_to_string(&pubkey).map_err(|e| format!("{}: {e}", pubkey.display()))?;
    login.install(&address, &key_body)?;
    sshconfig::add_host(config, &alias, &hostname, user, Some("~/.ssh/lefine"), port)?;
    println!(
        "{} added '{}' to ~/.ssh/config — try: ssh {}",
        util::ok("ok:"),
        alias,
        alias
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_non_file_is_still_a_password_verbatim() {
        assert!(matches!(
            Login::detect(" abc/xyz! ").unwrap(),
            Login::Password(" abc/xyz! ")
        ));
    }

    #[test]
    fn detects_config_and_identity_files_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("with spaces");
        let input = path.to_str().unwrap();
        fs::write(&path, "Host test\n  Port 2222\n").unwrap();
        assert!(matches!(Login::detect(input).unwrap(), Login::Config(p) if p == path));
        fs::write(&path, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        assert!(matches!(Login::detect(input).unwrap(), Login::Identity(p) if p == path));
    }
}
