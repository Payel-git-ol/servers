//! Use the initial credential just to install a public key.
use crate::{quantum, sshconfig, util};
use sshconfig::Host;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(PartialEq)]
struct Endpoint {
    hostname: String,
    user: String,
    port: u16,
}

// Ask OpenSSH to apply the full config (including any defaults and Includes)
// without connecting to the server.
fn resolve(address: &str, config: Option<&Path>) -> Result<Endpoint, String> {
    let mut cmd = Command::new("ssh");
    cmd.arg("-G");
    if let Some(path) = config {
        cmd.arg("-F").arg(path);
    } else {
        util::apply_ssh_config(&mut cmd);
    }
    let out = cmd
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
    Ok(Endpoint {
        hostname: value("hostname ")
            .ok_or("SSH config has no hostname")?
            .into(),
        user: value("user ").ok_or("SSH config has no user")?.into(),
        port: value("port ")
            .and_then(|p| p.parse().ok())
            .ok_or("invalid SSH port")?,
    })
}

enum Secret {
    Password(zeroize::Zeroizing<String>),
    Identity(PathBuf),
    Config(PathBuf),
}

// Let OpenSSH parse the file. We only need to distinguish -i from -F.
fn classify_file(path: PathBuf) -> Result<Secret, String> {
    let mut header = [0; 64];
    let n = fs::File::open(&path)
        .and_then(|mut f| f.read(&mut header))
        .map_err(|e| format!("cannot read SSH file: {e}"))?;
    if header[..n].starts_with(b"-----BEGIN ") {
        Ok(Secret::Identity(path))
    } else {
        Ok(Secret::Config(path))
    }
}

/// Ask whether the one-time secret is a file or a password. A file path is
/// shown while typing; only the password is masked.
/// Returns `None` when `allow_current` is set and the user presses Enter.
fn ask_secret(allow_current: bool) -> Result<Option<Secret>, String> {
    let prompt = if allow_current {
        "Select the type of secret for this SSH server: config or password (enter C/P, Enter for current SSH login): "
    } else {
        "Select the type of secret for this SSH server: config or password (enter C/P): "
    };
    loop {
        let choice = util::ask(prompt)?.to_ascii_lowercase();
        if allow_current && choice.is_empty() {
            return Ok(None);
        }
        match choice.as_str() {
            "c" | "config" => {
                let input = util::ask("path to SSH config or private key (used once): ")?;
                if input.is_empty() {
                    return Err("expected a path to an SSH config or private key".into());
                }
                let path = util::expand_path(&input);
                if !path.is_file() {
                    return Err(format!("file not found: {}", path.display()));
                }
                return Ok(Some(classify_file(path)?));
            }
            "p" | "password" => {
                let password = util::read_password("password (used once): ")?;
                if password.is_empty() {
                    return Err("expected a password".into());
                }
                return Ok(Some(Secret::Password(password)));
            }
            "" => return Err("expected C (config) or P (password)".into()),
            _ => println!(
                "{}",
                util::err("enter C for config or P for password")
            ),
        }
    }
}

enum Login<'a> {
    Configured,
    Password(&'a str),
    Identity(PathBuf),
    Config(PathBuf),
}

impl Secret {
    fn login(&self) -> Login<'_> {
        match self {
            Self::Password(password) => Login::Password(password),
            Self::Identity(path) => Login::Identity(path.clone()),
            Self::Config(path) => Login::Config(path.clone()),
        }
    }
}

impl<'a> Login<'a> {

    fn install(&self, address: &str, public_key: &str) -> Result<(), String> {
        let remote = format!(
            "umask 077 && mkdir -p ~/.ssh && printf '%s\\n' {} >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys",
            util::sh_quote(public_key.trim())
        );
        let use_sshpass = matches!(self, Self::Password(_)) && util::which("sshpass").is_some();
        let mut cmd = match self {
            Self::Configured => {
                let mut cmd = Command::new("ssh");
                util::apply_ssh_config(&mut cmd);
                cmd
            }
            Self::Password(_) if use_sshpass => {
                let mut cmd = Command::new("sshpass");
                // Keep the password out of the process list and environment.
                cmd.args(["-d", "0", "ssh", "-o", "PreferredAuthentications=password"])
                    .stdin(Stdio::piped());
                util::apply_ssh_config(&mut cmd);
                cmd
            }
            Self::Password(password) => {
                // No sshpass: let OpenSSH ask this same binary for the password
                // through SSH_ASKPASS. The helper answers only password prompts.
                let helper = std::env::current_exe()
                    .map_err(|e| format!("current executable: {e}"))?;
                let mut cmd = Command::new("ssh");
                cmd.env("SSH_ASKPASS", helper)
                    .env("SSH_ASKPASS_REQUIRE", "force")
                    .env("SERVERS_ADD_PASSWORD", &**password)
                    .args([
                        "-o",
                        "PreferredAuthentications=password",
                        "-o",
                        "BatchMode=no",
                        "-o",
                        "NumberOfPasswordPrompts=1",
                    ])
                    .stdin(Stdio::null());
                util::apply_ssh_config(&mut cmd);
                cmd
            }
            Self::Identity(path) => {
                let mut cmd = Command::new("ssh");
                cmd.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(path);
                util::apply_ssh_config(&mut cmd);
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
        let sent = if let (Self::Password(password), true) = (self, use_sshpass) {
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

const ADD_PASSWORD: &str = "SERVERS_ADD_PASSWORD";

/// Run instead of the CLI when OpenSSH calls this binary as `SSH_ASKPASS`.
/// Only answers password prompts for a password-based `servers add`.
pub fn answer_askpass(args: &[String]) -> bool {
    let Ok(password) = std::env::var(ADD_PASSWORD) else {
        return false;
    };
    if let [prompt] = args {
        let lower = prompt.to_ascii_lowercase();
        if lower.ends_with("password: ") || lower.ends_with("password:") {
            println!("{password}");
            return true;
        }
    }
    std::process::exit(1)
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
    let input = ask_secret(false)?.ok_or("expected C (config) or P (password)")?;
    let login = input.login();
    let (hostname, port) = match &login {
        Login::Config(path) => {
            let endpoint = resolve(&address, Some(path))?;
            (endpoint.hostname, Some(endpoint.port))
        }
        _ => (hostname.to_string(), None),
    };
    if protected {
        let dir = config.parent().ok_or("missing SSH directory")?;
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let key = quantum::generate(&format!("{user}@{hostname}"))?;
        login.install(&address, &key.public)?;
        sshconfig::add_host(config, &alias, &hostname, user, Some(&key.identity), port)?;
        return finish_protected(
            key,
            &format!(
                "added '{alias}' to {} — try: servers {alias}",
                util::ssh_config_label()
            ),
        );
    }
    let pubkey = util::ensure_key()?;
    let key_body = fs::read_to_string(&pubkey).map_err(|e| format!("{}: {e}", pubkey.display()))?;
    login.install(&address, &key_body)?;
    sshconfig::add_host(config, &alias, &hostname, user, Some("~/.ssh/lefine"), port)?;
    println!(
        "{} added '{}' to {} — try: ssh {}",
        util::ok("ok:"),
        alias,
        util::ssh_config_label(),
        alias
    );
    Ok(())
}

pub fn update(config: &Path, host: &Host, args: &[String]) -> Result<(), String> {
    if !matches!(args, [flag] if flag == "--hashed=quantum") {
        return Err("usage: servers <alias> update --hashed=quantum".into());
    }
    let alias = &host.alias;
    if !sshconfig::valid_alias(alias) {
        return Err("invalid alias".into());
    }
    if host.identity.as_deref().is_some_and(quantum::protected) {
        return Err(format!("'{alias}' already has a protected identity"));
    }

    let key = quantum::generate(&host.endpoint())?;
    let update = sshconfig::IdentityUpdate::prepare(config, alias, &key.identity)?;
    let input = ask_secret(true)?;
    let login = match &input {
        Some(secret) => secret.login(),
        None => Login::Configured,
    };
    // -F replaces the normal config. Do not switch the alias to a key
    // installed on a different host, port or account.
    if let Login::Config(path) = &login {
        if resolve(alias, None)? != resolve(alias, Some(path))? {
            return Err(format!(
                "SSH config resolves '{alias}' to a different destination"
            ));
        }
    }
    login.install(alias, &key.public)?;
    update.commit()?;
    finish_protected(
        key,
        &format!(
            "updated '{alias}' in {} — try: servers {alias}",
            util::ssh_config_label()
        ),
    )
}

fn finish_protected(key: quantum::NewKey, message: &str) -> Result<(), String> {
    let path = key
        .file
        .keep()
        .map_err(|e| format!("cannot keep encrypted identity: {e}"))?;
    println!("{} {message}", util::ok("ok:"));
    println!(
        "ML-KEM-1024 + AES-256-GCM encrypted key: {}",
        path.display()
    );
    println!("Keep this secret off the server. It will only be shown once.");
    // Don't send a secret to a redirected stdout during interactive setup.
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() && std::io::stderr().is_terminal() {
        eprintln!("Post-quantum key: {}", *key.secret);
    } else {
        println!("Post-quantum key: {}", *key.secret);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_config_and_identity_files_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("with spaces");
        fs::write(&path, "Host test\n  Port 2222\n").unwrap();
        assert!(matches!(classify_file(path.clone()).unwrap(), Secret::Config(p) if p == path));
        fs::write(&path, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        assert!(matches!(classify_file(path.clone()).unwrap(), Secret::Identity(p) if p == path));
    }

    #[test]
    fn a_password_keeps_its_whitespace_verbatim() {
        let secret = Secret::Password(" abc/xyz! ".to_string().into());
        assert!(matches!(secret.login(), Login::Password(" abc/xyz! ")));
    }
}
