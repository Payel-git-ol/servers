//! `servers init` - starter deployment config and an agent guide for a project.
use crate::util;
use std::fs;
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

pub const AGENTS_TEMPLATE: &str = r#"# Working with `servers`

This project uses the `servers` CLI to reach hosts from `~/.ssh/config` and to
deploy this project. `servers` is already installed on this machine; do not
install, update or replace it.

Call `servers` instead of `ssh`/`scp` directly. Use an explicit host alias so
commands stay non-interactive. `servers help` prints all commands.

## Hosts

```sh
servers list                 # aliases, users and addresses from ~/.ssh/config
```

- Do not edit `~/.ssh/config`, keys or secrets by hand. Use `servers add`,
  `servers remove <alias>`, `servers rename <old> <new>` or `servers edit` only
  when the user asks for a host change.
- If the alias you need is not listed, stop and ask the user. Never invent a
  host address or credentials.
- Protected hosts may ask for a one-time secret when a command starts. Do not
  save, log or repeat that secret.

## Run commands on a server

```sh
servers <alias> "<command>"  # run one command over SSH and return its output
servers <alias>              # interactive shell (only when the user will type)
```

Prefer `servers <alias> "<command>"` for checks and automation. The command
runs in the remote user's home directory. `servers test` checks connectivity to
every configured host.

## Deploy this project

`deploy.csd.toml` in this directory describes the deployment: `path` is the
remote working directory (relative to home) and `commands` is either one local
Bash/Nix file or a list of remote commands, local script files and inline Nix
expressions.

```sh
servers <alias> deploy       # deploy to a specific host; no menu
servers deploy               # interactive host picker (avoid in automation)
```

Before deploying, read `deploy.csd.toml` and every local script it names.
A failed step stops the deployment and returns a non-zero status. Local files
must stay inside this directory. Do not put server names, addresses, passwords
or keys in `deploy.csd.toml`.

## Transfer files

```sh
servers <alias> send <local-path> [in <remote-dest>]   # upload
servers <alias> get <remote-path> [in <local-dest>]    # download
```

Without `in <dest>`, uploads go to the remote home directory and downloads land
in the current local directory.

## Agents on the server

Agents run on the server in the server's own environment, inside `tmux`/`screen`,
so they survive a dropped connection. Running the same command reattaches.

```sh
servers agents                              # configured agent names
servers <alias> <agent> [path]              # run/attach in <path> on the server
servers <alias> <agent> [path] --detach     # start detached
servers <alias> sessions                    # agents still running there
servers <alias> <agent> --mirror [path]     # local agent on a synced copy
servers <alias> sync|push|pull [path]       # mirror sync controls
servers ws                                  # local mirror workspaces
```

Use `--detach` when you start an agent from automation. Agent names come from
`~/.servers/config.toml`; `servers agents` lists them. The agent binary must
already be installed on the server, or use `--mirror` for a local copy. In
`--mirror` mode the workspace is kept under `~/.servers/ws/<alias>/<path>` and
synced both ways while the agent runs.
"#;

/// Write both starter files into `dir` without overwriting anything.
fn init_in(dir: &Path) -> Result<(), String> {
    let deploy = dir.join(DEPLOY_FILE);
    let agents = dir.join(AGENTS_FILE);
    for path in [&deploy, &agents] {
        if fs::symlink_metadata(path).is_ok() {
            return Err(format!(
                "{} already exists (nothing written)",
                path.display()
            ));
        }
    }
    fs::write(&deploy, DEPLOY_TEMPLATE).map_err(|e| format!("{}: {e}", deploy.display()))?;
    if let Err(e) = fs::write(&agents, AGENTS_TEMPLATE) {
        let _ = fs::remove_file(&deploy);
        return Err(format!("{}: {e}", agents.display()));
    }
    println!("{} created {}", util::ok("ok:"), DEPLOY_FILE);
    println!("{} created {}", util::ok("ok:"), AGENTS_FILE);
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
    fn init_writes_both_files_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        init_in(dir.path()).unwrap();
        let deploy = dir.path().join(DEPLOY_FILE);
        let agents = dir.path().join(AGENTS_FILE);
        assert_eq!(fs::read_to_string(&deploy).unwrap(), DEPLOY_TEMPLATE);
        assert_eq!(fs::read_to_string(&agents).unwrap(), AGENTS_TEMPLATE);

        let parsed: toml::Value = toml::from_str(DEPLOY_TEMPLATE).unwrap();
        assert_eq!(parsed["path"].as_str(), Some("workspaces/app"));
        assert!(parsed["commands"].as_array().is_some_and(|c| !c.is_empty()));
        assert!(AGENTS_TEMPLATE.contains("servers <alias> deploy"));
        assert!(!AGENTS_TEMPLATE.to_lowercase().contains("install.sh"));
        assert!(!AGENTS_TEMPLATE.contains("install.ps1"));

        fs::write(&deploy, "custom").unwrap();
        let error = init_in(dir.path()).unwrap_err();
        assert!(error.contains("already exists"));
        assert_eq!(fs::read_to_string(&deploy).unwrap(), "custom");
        assert!(fs::symlink_metadata(&agents).is_ok());
    }

    #[test]
    fn init_writes_nothing_when_one_file_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(AGENTS_FILE), "mine").unwrap();
        assert!(init_in(dir.path()).is_err());
        assert!(!dir.path().join(DEPLOY_FILE).exists());
        assert_eq!(
            fs::read_to_string(dir.path().join(AGENTS_FILE)).unwrap(),
            "mine"
        );
    }
}
