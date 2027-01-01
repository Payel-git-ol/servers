//! The release carries the same skill for projects and personal installations.
use crate::util;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const PROJECT_FILE: &str = ".agents/skills/servers/SKILL.md";
pub const CONTENT: &str = include_str!("../skills/servers/SKILL.md");
const MARKER: &str = "<!-- Managed by Payel-git-ol/servers -->";

fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn skill_dirs(home: &Path) -> BTreeSet<PathBuf> {
    // The shared directory covers Freebuff/Codebuff and other Agent Skills
    // clients, even before their first run. Never execute an agent to detect it.
    let mut dirs = BTreeSet::from([home.join(".agents/skills")]);
    let config = absolute_env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let mut detect = |cmd: &str, root: PathBuf, override_dir: Option<PathBuf>| {
        if let Some(dir) = override_dir {
            dirs.insert(dir.join("skills"));
        } else if root.is_dir() || util::which(cmd).is_some() {
            dirs.insert(root.join("skills"));
        }
    };
    detect(
        "claude",
        home.join(".claude"),
        absolute_env("CLAUDE_CONFIG_DIR"),
    );
    detect("codex", home.join(".codex"), absolute_env("CODEX_HOME"));
    detect(
        "opencode",
        config.join("opencode"),
        absolute_env("OPENCODE_CONFIG_DIR"),
    );
    detect(
        "openclaw",
        home.join(".openclaw"),
        absolute_env("OPENCLAW_STATE_DIR"),
    );
    detect("hermes", home.join(".hermes"), absolute_env("HERMES_HOME"));
    // Native roots for clients with their own discovery rules and versions
    // that predate support for ~/.agents/skills.
    for (cmd, root) in [
        ("adal", ".adal"),
        ("aider-desk", ".aider-desk"),
        ("antigravity", ".gemini/config"),
        ("astrbot", ".astrbot/data"),
        ("bob", ".bob"),
        ("cline", ".cline"),
        ("codearts-agent", ".codeartsdoer"),
        ("codebuddy", ".codebuddy"),
        ("codemaker", ".codemaker"),
        ("cn", ".continue"),
        ("copilot", ".copilot"),
        ("cortex", ".snowflake/cortex"),
        ("cursor", ".cursor"),
        ("gemini", ".gemini"),
        ("inference-sh", ".inferencesh"),
        ("kiro-cli", ".kiro"),
        ("kode", ".kode"),
        ("lingma", ".lingma"),
        ("moxby", ".moxby"),
        ("neovate", ".neovate"),
        ("ona", ".ona"),
        ("roo", ".roo"),
        ("terramind", ".terramind"),
        ("tinycloud", ".tinycloud"),
        ("trae", ".trae"),
        ("trae-cn", ".trae-cn"),
        ("windsurf", ".codeium/windsurf"),
    ] {
        detect(cmd, home.join(root), None);
    }
    if config.join("agents").is_dir() {
        dirs.insert(config.join("agents/skills"));
    }
    if let Some(extra) = env::var_os("SERVERS_SKILL_DIRS") {
        dirs.extend(env::split_paths(&extra).filter(|p| p.is_absolute()));
    }
    dirs
}

fn install_in(skills: &Path) -> io::Result<()> {
    let dir = skills.join("servers");
    fs::create_dir_all(&dir)?;
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err(io::Error::other("expected a real skill directory"));
    }
    let path = dir.join("SKILL.md");
    let replace = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            let old = fs::read_to_string(&path)?;
            if old == CONTENT {
                return Ok(());
            }
            if !old.lines().any(|line| line == MARKER) {
                return Err(io::Error::other("refusing to overwrite an unrelated skill"));
            }
            true
        }
        Ok(_) => return Err(io::Error::other("expected a regular skill file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(CONTENT.as_bytes())?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

pub fn install() -> Result<(), String> {
    let home = util::home();
    if !home.is_absolute() {
        return Err("cannot install the servers skill without an absolute home directory".into());
    }
    let mut errors = Vec::new();
    for dir in skill_dirs(&home) {
        if let Err(e) = install_in(&dir) {
            errors.push(format!("{}: {e}", dir.join("servers/SKILL.md").display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// Manual installs, Nix and upgrades from old updaters have no post-install
/// hook. Use the shared copy to avoid scanning PATH on every invocation.
pub fn ensure_installed() {
    let path = util::home().join(PROJECT_FILE);
    if !path.is_absolute() {
        return;
    }
    if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == CONTENT.len() as u64)
        && fs::read_to_string(path).is_ok_and(|s| s == CONTENT)
    {
        return;
    }
    if let Err(e) = install() {
        eprintln!("{} servers skill: {e}", util::warn("!"));
    }
}
