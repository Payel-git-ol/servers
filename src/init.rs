//! `servers init` - starter deployment config and an agent skill for a project.
use crate::{skill, util};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub const DEPLOY_FILE: &str = "deploy.csd.toml";
pub const AGENTS_FILE: &str = "AGENTS_SERVERS.md";

pub const DEPLOY_TEMPLATE: &str = r#"# Deployment configuration for `servers deploy` and `servers <alias> deploy`.
#
# path: working directory on the server, relative to the remote user's home.
#       Use "~" or "~/..." for home, or an absolute path.
# commands: one local deployment file (Bash or Nix), or a list of steps.
#           A list may contain remote shell commands, local script paths
#           and inline Nix expressions.

path = "workspaces/app"

# Run the script in the remote checkout, even if a local deploy.sh exists.
commands = [
    "git pull --ff-only",
    "bash ./deploy.sh",
]
"#;

/// Only roll back entries we created, including any new skill directories.
fn init_in(dir: &Path) -> Result<(), String> {
    let link = format!("[servers skill]({})\n", skill::PROJECT_FILE);
    let files = [
        (DEPLOY_FILE, DEPLOY_TEMPLATE),
        (AGENTS_FILE, link.as_str()),
        (skill::PROJECT_FILE, skill::CONTENT),
    ];
    for (name, _) in files {
        let path = dir.join(name);
        if fs::symlink_metadata(&path).is_ok() {
            return Err(format!(
                "{} already exists (nothing written)",
                path.display()
            ));
        }
    }

    let mut created_dirs = Vec::new();
    let mut created_files = Vec::new();
    let result = (|| {
        // A symlink in a checkout must not redirect writes outside the project.
        let mut parent = dir.to_owned();
        for part in Path::new(skill::PROJECT_FILE).parent().unwrap() {
            parent.push(part);
            match fs::create_dir(&parent) {
                Ok(()) => created_dirs.push(parent.clone()),
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&parent).is_ok_and(|m| m.is_dir()) => {}
                Err(e) => return Err(format!("{}: {e}", parent.display())),
            }
        }
        for (name, content) in files {
            let path = dir.join(name);
            let mut file =
                fs::File::create_new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            created_files.push(path);
            file.write_all(content.as_bytes())
                .map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        for file in created_files {
            let _ = fs::remove_file(file);
        }
        for dir in created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        return Err(e);
    }
    for (name, _) in files {
        println!("{} created {name}", util::ok("ok:"));
    }
    println!(
        "{}",
        util::dim("edit deploy.csd.toml, then run `servers deploy` or `servers <alias> deploy`")
    );
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: servers init".into());
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    init_in(&cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_writes_project_files_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        init_in(dir.path()).unwrap();
        let deploy = dir.path().join(DEPLOY_FILE);
        let agents = dir.path().join(AGENTS_FILE);
        assert_eq!(fs::read_to_string(&deploy).unwrap(), DEPLOY_TEMPLATE);
        assert_eq!(
            fs::read_to_string(dir.path().join(skill::PROJECT_FILE)).unwrap(),
            skill::CONTENT
        );

        let parsed: toml::Value = toml::from_str(DEPLOY_TEMPLATE).unwrap();
        assert_eq!(parsed["path"].as_str(), Some("workspaces/app"));
        assert!(parsed["commands"].as_array().is_some_and(|c| !c.is_empty()));

        fs::write(&deploy, "custom").unwrap();
        let error = init_in(dir.path()).unwrap_err();
        assert!(error.contains("already exists"));
        assert_eq!(fs::read_to_string(&deploy).unwrap(), "custom");
        assert!(fs::symlink_metadata(&agents).is_ok());
    }

    #[test]
    fn init_writes_nothing_when_one_file_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        for existing in [AGENTS_FILE, skill::PROJECT_FILE] {
            let path = dir.path().join(existing);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "mine").unwrap();
            assert!(init_in(dir.path()).is_err());
            assert!(!dir.path().join(DEPLOY_FILE).exists());
            assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
            fs::remove_file(path).unwrap();
            assert!(!dir.path().join(AGENTS_FILE).exists());
            assert!(!dir.path().join(skill::PROJECT_FILE).exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn init_rejects_a_symlink_to_an_external_skills_directory() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".agents")).unwrap();
        assert!(init_in(dir.path()).is_err());
        assert!(!dir.path().join(DEPLOY_FILE).exists());
        assert!(!dir.path().join(AGENTS_FILE).exists());
        assert!(!outside.path().join("skills").exists());
    }
}
