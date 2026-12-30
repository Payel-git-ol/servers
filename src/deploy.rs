//! Project-local deployment instructions. The target always comes from the CLI.
use crate::{session::Session, sshconfig::Host, util};
use serde::{de::DeserializeOwned, Deserialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    path: String,
    commands: Commands,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Commands {
    File(String),
    List(Vec<Step>),
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Step {
    Shell(String),
    File { file: String },
    Nix { nix: String },
}

struct Deployment {
    script: String,
    stream: bool,
}

fn discover(start: &Path) -> Result<PathBuf, String> {
    // Outside a checkout only the current directory is known to be trusted.
    let root = start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(start);
    for dir in start.ancestors() {
        let error = |e| format!("{}: {e}", dir.display());
        let mut found = None;
        for entry in fs::read_dir(dir).map_err(error)? {
            let entry = entry.map_err(error)?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if (name.ends_with(b".csd.toml") || name.ends_with(b".csd.nix"))
                && entry.file_type().map_err(error)?.is_file()
            {
                if found.is_some() {
                    return Err(format!(
                        "multiple deployment files (*.csd.toml or *.csd.nix) in {}",
                        dir.display()
                    ));
                }
                found = Some(entry.path());
            }
        }
        if let Some(file) = found {
            return Ok(file);
        }
        if dir == root {
            break;
        }
    }
    Err("no *.csd.toml or *.csd.nix deployment file found in this project".into())
}

enum Nix<'a> {
    File(&'a Path),
    Expression(&'a str),
}

// Evaluate data locally, without passing project text through a local shell.
fn evaluate<T: DeserializeOwned>(dir: &Path, source: Nix) -> Result<T, String> {
    let mut cmd = Command::new("nix-instantiate");
    cmd.current_dir(dir).env("NIX_PATH", "").args([
        "--eval",
        "--strict",
        "--json",
        "--restrict-eval",
        "-I",
        ".",
        "--option",
        "allow-import-from-derivation",
        "false",
    ]);
    match source {
        Nix::File(path) => cmd.arg("--").arg(path),
        Nix::Expression(expr) => cmd.args(["--expr", "--", expr]),
    };
    let out = cmd
        .output()
        .map_err(|e| format!("local nix-instantiate: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "nix-instantiate: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid Nix result: {e}"))
}

fn validate(value: &str, name: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.contains('\0') {
        return Err(format!("expected a non-empty {name} without NUL bytes"));
    }
    Ok(())
}

enum Language {
    Bash,
    Nix,
}

fn language(path: &Path) -> Option<Language> {
    match path.extension()?.to_str()? {
        "sh" | "bash" => Some(Language::Bash),
        "nix" => Some(Language::Nix),
        _ => None,
    }
}

fn read_script(dir: &Path, file: &str) -> Result<String, String> {
    validate(file, "file path")?;
    let path = dir.join(file).canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(dir) || !path.is_file() {
        return Err("expected a regular file inside the config directory".into());
    }
    match language(Path::new(file)) {
        Some(Language::Bash) => fs::read_to_string(path).map_err(|e| e.to_string()),
        Some(Language::Nix) => evaluate(dir, Nix::File(&path)),
        None => Err("expected a .sh, .bash or .nix file".into()),
    }
}

impl Step {
    fn resolve(self, dir: &Path) -> Self {
        // Match the entire string. Keep remote-only commands like ./deploy.sh
        // working, but send even broken local symlinks through file validation.
        let Self::Shell(command) = self else {
            return self;
        };
        let path = Path::new(&command);
        if path.is_relative()
            && language(path).is_some()
            && dir.join(path).symlink_metadata().is_ok()
        {
            Self::File { file: command }
        } else {
            Self::Shell(command)
        }
    }

    fn render(self, dir: &Path) -> Result<String, String> {
        let body = match self {
            Step::Shell(command) => {
                validate(&command, "command")?;
                return Ok(command);
            }
            Step::File { file } => read_script(dir, &file).map_err(|e| format!("{file}: {e}"))?,
            Step::Nix { nix } => {
                validate(&nix, "Nix expression")?;
                evaluate(dir, Nix::Expression(&nix))?
            }
        };
        validate(&body, "Bash script")?;
        // Keep the script literal and separate from stdin, even for commands
        // which read input. A file can itself contain a here-document.
        let body = body.replace("\r\n", "\n");
        let mut end = "SERVERS_BASH".to_string();
        while body.lines().any(|line| line == end) {
            end.push('_');
        }
        Ok(format!("bash -e /dev/fd/3 3<<'{end}'\n{body}\n{end}"))
    }
}

impl Deployment {
    fn load(file: &Path) -> Result<Self, String> {
        let dir = file
            .parent()
            .unwrap()
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let is_nix = file.extension().is_some_and(|ext| ext == "nix");
        let config: Config = if is_nix {
            evaluate(&dir, Nix::File(file))?
        } else {
            let text = fs::read_to_string(file).map_err(|e| e.to_string())?;
            toml::from_str(&text).map_err(|e| e.to_string())?
        };
        validate(&config.path, "path")?;
        // A single path explicitly names the deployment file. Only lists
        // also accept remote shell commands for compatibility.
        let commands = match config.commands {
            Commands::File(file) => vec![Step::File { file }],
            Commands::List(steps) => steps,
        };
        if commands.is_empty() {
            return Err("expected a script path or a non-empty list of commands".into());
        }
        // Expand home on the remote. Keep quotes, spaces and shell
        // metacharacters in the path literal.
        let remote = match config.path.as_str() {
            "~" => r#""$HOME""#.to_string(),
            path if path.starts_with('/') => util::sh_quote(path),
            path => format!(
                r#""$HOME"/{}"#,
                util::sh_quote(path.strip_prefix("~/").unwrap_or(path))
            ),
        };
        let mut stream = is_nix;
        let mut script = format!("cd {remote}\n");
        for (i, step) in commands.into_iter().enumerate() {
            // sh -e alone allows the next step after a failed "build && test".
            if i > 0 {
                script.push_str("\n[ \"$?\" -eq 0 ] || exit 1\n");
            }
            let step = step.resolve(&dir);
            stream |= !matches!(step, Step::Shell(_));
            script.push_str(
                &step
                    .render(&dir)
                    .map_err(|e| format!("commands[{i}]: {e}"))?,
            );
        }
        Ok(Self { script, stream })
    }

    fn execute(&self, session: &Session) -> std::io::Result<std::process::ExitStatus> {
        let mut ssh = session.command("ssh");
        if !self.stream {
            // Preserve stdin for existing interactive shell commands.
            return ssh
                .arg(&session.alias)
                .arg(format!("sh -ec {}", util::sh_quote(&self.script)))
                .status();
        }
        // Background logins can discard the script and report success. Probe
        // option support locally, without overriding the user's IgnoreUnknown
        // or processing their SSH config twice.
        let foreground = ["-oStdinNull=no", "-oForkAfterAuthentication=no"];
        if Command::new("ssh")
            .args(["-G", "-F", "none", "-T"])
            .args(foreground)
            .arg(&session.alias)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success()
        {
            ssh.args(foreground);
        }
        // File contents can exceed argv limits. Parse the complete group before
        // running anything and prevent steps from consuming the script as input.
        let mut child = ssh
            .args(["-T", &session.alias, "sh -es"])
            .stdin(Stdio::piped())
            .spawn()?;
        let sent = writeln!(
            child.stdin.take().unwrap(),
            "{{\n{}\n}} </dev/null",
            self.script
        );
        let status = child.wait()?;
        sent?;
        Ok(status)
    }
}

pub fn run(host: &Host) -> Result<(), String> {
    if host.alias.starts_with('-') {
        return Err("invalid SSH alias".into());
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let file = discover(&cwd)?;
    let deployment = Deployment::load(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    println!("{}", util::info(&format!("deploy to {}...", host.alias)));
    println!("{}", util::dim(&format!("config: {}", file.display())));
    let session = Session::open(host)?;
    let status = deployment
        .execute(&session)
        .map_err(|e| format!("ssh: {e}"))?;
    if !status.success() {
        return Err(format!("deploy to {} failed with {status}", host.alias));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_stops_at_the_git_root_and_prefers_the_nearest_config() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let sub = root.join("app");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.path().join("outside.csd.toml"), "").unwrap();
        assert!(discover(&sub).is_err());
        fs::write(root.join(".git"), "gitdir: elsewhere").unwrap();
        fs::create_dir(sub.join("directory.csd.toml")).unwrap();
        assert!(discover(&sub).is_err());
        let project = root.join("project.csd.toml");
        fs::write(&project, "").unwrap();
        assert_eq!(discover(&sub).unwrap(), project);
        let local = sub.join("local.csd.nix");
        fs::write(&local, "").unwrap();
        assert_eq!(discover(&sub).unwrap(), local);
    }
}
