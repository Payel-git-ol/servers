use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCfg {
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl AgentCfg {
    fn named(cmd: &str) -> AgentCfg {
        AgentCfg {
            cmd: cmd.to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    fn raw(&self, name: &str) -> String {
        let cmd = self.cmd.trim();
        if cmd.is_empty() {
            name.to_string()
        } else {
            cmd.to_string()
        }
    }

    /// Just the executable, as the remote shell should look it up.
    pub fn program(&self, name: &str) -> String {
        let cmd = self.raw(name);
        cmd.split_whitespace()
            .next()
            .unwrap_or(cmd.as_str())
            .to_string()
    }

    /// A command line that a POSIX shell on the server can run.
    pub fn command_line(&self, name: &str) -> String {
        let mut line = self.raw(name);
        for arg in self.args.iter() {
            line.push(' ');
            line.push_str(&util::sh_quote(arg));
        }
        line
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncCfg {
    #[serde(default = "default_interval")]
    pub interval: u64,
    #[serde(default = "default_exclude")]
    pub exclude: Vec<String>,
}

fn default_interval() -> u64 {
    5
}

fn default_exclude() -> Vec<String> {
    [
        "node_modules",
        ".venv",
        "__pycache__",
        "target",
        ".next",
        "dist",
        ".cache",
        "*.pyc",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

impl Default for SyncCfg {
    fn default() -> Self {
        SyncCfg {
            interval: default_interval(),
            exclude: default_exclude(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub agents: BTreeMap<String, AgentCfg>,
    #[serde(default)]
    pub sync: SyncCfg,
}

pub fn path() -> PathBuf {
    util::servers_dir().join("config.toml")
}

pub fn defaults() -> Config {
    let mut agents = BTreeMap::new();
    for name in ["opencode", "freebuff", "claude", "codex"] {
        agents.insert(name.to_string(), AgentCfg::named(name));
    }
    Config {
        agents,
        sync: SyncCfg::default(),
    }
}

const TEMPLATE: &str = r#"# servers — local configuration
#
# An agent runs as an ordinary local process, inside a local mirror of a server
# directory. `servers <host> <agent> [path]` pulls that directory down, starts
# the agent in it, and keeps syncing both ways while the agent runs.
#
# Add anything you have installed:
#
#   [agents.myname]
#   cmd  = "my-agent"        # a name on PATH, or a full path
#   args = ["--flag"]        # optional, passed on every launch
#   env  = { KEY = "value" } # optional, extra environment

[sync]
# seconds between sync passes while an agent is open
interval = 5
# never synced (globs allowed)
exclude = ["node_modules", ".venv", "__pycache__", "target", ".next", "dist", ".cache", "*.pyc"]

[agents.opencode]
cmd = "opencode"

[agents.freebuff]
cmd = "freebuff"

[agents.claude]
cmd = "claude"

[agents.codex]
cmd = "codex"
"#;

pub fn write_default() -> Result<PathBuf, String> {
    let p = path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if !p.exists() {
        std::fs::write(&p, TEMPLATE).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(p)
}

pub fn load() -> Config {
    let p = path();
    if !p.exists() {
        let _ = write_default();
        return defaults();
    }
    match std::fs::read_to_string(&p) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                if cfg.agents.is_empty() {
                    cfg.agents = defaults().agents;
                }
                if cfg.sync.interval == 0 {
                    cfg.sync.interval = default_interval();
                }
                cfg
            }
            Err(e) => {
                eprintln!("{} {}: {}", util::warn("!"), p.display(), e);
                defaults()
            }
        },
        Err(e) => {
            eprintln!("{} {}: {}", util::warn("!"), p.display(), e);
            defaults()
        }
    }
}

fn resolve_program(name: &str, cfg: &AgentCfg) -> Result<PathBuf, String> {
    let cmd = if cfg.cmd.trim().is_empty() {
        name
    } else {
        cfg.cmd.trim()
    };
    if cmd.contains('/') || cmd.contains('\\') || cmd.contains(':') {
        let p = util::expand_path(cmd);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("agent binary not found: {}", p.display()));
    }
    util::which(cmd).ok_or_else(|| format!("'{}' is not installed or not on PATH", cmd))
}

fn finish(mut cmd: Command, cfg: &AgentCfg, cwd: &Path) -> Result<Child, String> {
    cmd.current_dir(cwd);
    for (k, v) in cfg.env.iter() {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::inherit());
    cmd.stdout(std::process::Stdio::inherit());
    cmd.stderr(std::process::Stdio::inherit());
    cmd.spawn().map_err(|e| format!("cannot start agent: {e}"))
}

/// Start an agent in `cwd`, on PATH or by full path.
pub fn spawn(name: &str, cfg: &AgentCfg, cwd: &Path) -> Result<Child, String> {
    let program = resolve_program(name, cfg)?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let ext = program
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "cmd" || ext == "bat" {
            // cmd.exe strips one outer pair of quotes from the /C string, so the
            // whole line is wrapped once more to keep a spaced path intact.
            let mut inner = format!("\"{}\"", program.display());
            for a in cfg.args.iter() {
                inner.push_str(&format!(" \"{}\"", a.replace('"', "\\\"")));
            }
            let mut cmd = Command::new("cmd");
            cmd.raw_arg(format!("/C \"{}\"", inner));
            return finish(cmd, cfg, cwd);
        }
    }

    let mut cmd = Command::new(&program);
    cmd.args(&cfg.args);
    finish(cmd, cfg, cwd)
}
