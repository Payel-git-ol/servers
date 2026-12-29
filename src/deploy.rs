//! Project-local deployment instructions. The target always comes from the CLI.
use crate::{session::Session, sshconfig::Host, util};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    path: String,
    commands: Vec<String>,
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
            if entry.file_name().as_encoded_bytes().ends_with(b".csd.toml")
                && entry.file_type().map_err(error)?.is_file()
            {
                if found.is_some() {
                    return Err(format!("multiple *.csd.toml files in {}", dir.display()));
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
    Err("no *.csd.toml deployment file found in this project".into())
}

impl Config {
    fn load(file: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let config: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let invalid = |value: &str| value.trim().is_empty() || value.contains('\0');
        if invalid(&config.path) {
            return Err(format!("{}: expected a non-empty path", file.display()));
        }
        if config.commands.is_empty() || config.commands.iter().any(|s| invalid(s)) {
            return Err(format!(
                "{}: expected a non-empty list of commands",
                file.display()
            ));
        }
        Ok(config)
    }

    fn command(&self) -> String {
        // Only commands are shell code. Expand home on the remote, keeping
        // quotes, spaces and shell metacharacters in the path literal.
        let dir = match self.path.as_str() {
            "~" => r#""$HOME""#.to_string(),
            path if path.starts_with('/') => util::sh_quote(path),
            path => format!(
                r#""$HOME"/{}"#,
                util::sh_quote(path.strip_prefix("~/").unwrap_or(path))
            ),
        };
        // sh -e alone allows the next step after a failed "build && test".
        let steps = self.commands.join("\n[ \"$?\" -eq 0 ] || exit 1\n");
        let script = format!("cd {dir}\n{steps}");
        format!("sh -ec {}", util::sh_quote(&script))
    }
}

pub fn run(host: &Host) -> Result<(), String> {
    if host.alias.starts_with('-') {
        return Err("invalid SSH alias".into());
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let file = discover(&cwd)?;
    let config = Config::load(&file)?;
    println!("{}", util::info(&format!("deploy to {}...", host.alias)));
    println!("{}", util::dim(&format!("config: {}", file.display())));
    let session = Session::open(host)?;
    let status = session
        .command("ssh")
        .arg(&host.alias)
        .arg(config.command())
        .status()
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
        let local = sub.join("local.csd.toml");
        fs::write(&local, "").unwrap();
        assert_eq!(discover(&sub).unwrap(), local);
    }
}
