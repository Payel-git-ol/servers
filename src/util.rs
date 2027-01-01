use crossterm::tty::IsTty;
use std::io::{self, Write};
use std::path::PathBuf;
use zeroize::Zeroizing;

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Everything this tool keeps for itself lives here.
pub fn servers_dir() -> PathBuf {
    home().join(".servers")
}

pub fn default_ssh_config_path() -> PathBuf {
    home().join(".ssh").join("config")
}

fn servers_config_path() -> PathBuf {
    servers_dir().join("config.toml")
}

/// Explicitly configured SSH config path, from `SERVERS_SSH_CONFIG` or
/// `~/.servers/config.toml` (`[ssh] config = "..."` or `ssh_config = "..."`).
pub fn configured_ssh_config() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("SERVERS_SSH_CONFIG").filter(|v| !v.is_empty()) {
        return Some(expand_path(&value.to_string_lossy()));
    }
    let text = std::fs::read_to_string(servers_config_path()).ok()?;
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    let value = doc
        .get("ssh")
        .and_then(|item| item.get("config"))
        .and_then(|item| item.as_str())
        .or_else(|| doc.get("ssh_config").and_then(|item| item.as_str()))?;
    if value.trim().is_empty() {
        None
    } else {
        Some(expand_path(value))
    }
}

pub fn ssh_config_path() -> PathBuf {
    configured_ssh_config().unwrap_or_else(default_ssh_config_path)
}

/// Only pass `-F` when the configured path differs from OpenSSH's default.
pub fn custom_ssh_config_path() -> Option<PathBuf> {
    configured_ssh_config().filter(|path| path != &default_ssh_config_path())
}

pub fn apply_ssh_config(cmd: &mut std::process::Command) {
    if let Some(path) = custom_ssh_config_path() {
        cmd.arg("-F").arg(path);
    }
}

pub fn ssh_config_label() -> String {
    match custom_ssh_config_path() {
        Some(path) => path.display().to_string(),
        None => "~/.ssh/config".to_string(),
    }
}

/// Persist (or clear with `None`) the SSH config path in `~/.servers/config.toml`.
pub fn set_ssh_config_path(path: Option<&std::path::Path>) -> Result<PathBuf, String> {
    let file = servers_config_path();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = if text.trim().is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        text.parse()
            .map_err(|e| format!("{}: {e}", file.display()))?
    };
    match path {
        Some(path) => {
            let ssh = doc
                .entry("ssh")
                .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("{}: [ssh] is not a table", file.display()))?;
            ssh["config"] = toml_edit::value(path.to_string_lossy().as_ref());
            doc.remove("ssh_config");
        }
        None => {
            if let Some(table) = doc.get_mut("ssh").and_then(|item| item.as_table_mut()) {
                table.remove("config");
                if table.is_empty() {
                    doc.remove("ssh");
                }
            }
            doc.remove("ssh_config");
        }
    }
    std::fs::write(&file, doc.to_string()).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn clock() -> String {
    let s = now_secs() % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

pub fn is_tty() -> bool {
    io::stdout().is_tty()
}

pub fn color_enabled() -> bool {
    std::env::var_os("NO_COLOR").is_none() && is_tty()
}

fn paint(code: &str, s: &str) -> String {
    if color_enabled() {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}

pub fn ok(s: &str) -> String {
    paint("32", s)
}
pub fn err(s: &str) -> String {
    paint("31", s)
}
pub fn warn(s: &str) -> String {
    paint("33", s)
}
pub fn info(s: &str) -> String {
    paint("36", s)
}
pub fn dim(s: &str) -> String {
    paint("90", s)
}
pub fn bold(s: &str) -> String {
    paint("1", s)
}

/// Quote a string for a POSIX shell.
pub fn sh_quote(s: &str) -> String {
    if s.is_empty() {
        "''".to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut name = String::new();
        let mut closed = false;
        while let Some(n) = chars.next() {
            if n == '%' {
                closed = true;
                break;
            }
            name.push(n);
        }
        match (closed, std::env::var(&name)) {
            (true, Ok(v)) => out.push_str(&v),
            (true, Err(_)) => {
                out.push('%');
                out.push_str(&name);
                out.push('%');
            }
            (false, _) => {
                out.push('%');
                out.push_str(&name);
            }
        }
    }
    out
}

/// Expand `~`, `~/x` and `%VARS%` in a user supplied path.
pub fn expand_path(input: &str) -> PathBuf {
    let s = input.trim();
    if s == "~" {
        return home();
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        return home().join(rest);
    }
    PathBuf::from(expand_env(s))
}

pub fn ask(prompt: &str) -> Result<String, String> {
    print!("{}", prompt);
    let _ = io::stdout().flush();
    let mut s = String::new();
    io::stdin()
        .read_line(&mut s)
        .map_err(|e| format!("stdin: {e}"))?;
    Ok(s.trim().to_string())
}

/// Read a password without echo. Falls back to a normal line when stdin is not a terminal.
pub fn read_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use crossterm::terminal;

    print!("{}", prompt);
    let _ = io::stdout().flush();

    let mut pass = Zeroizing::new(String::with_capacity(64));
    if !io::stdin().is_tty() {
        io::stdin()
            .read_line(&mut pass)
            .map_err(|e| format!("stdin: {e}"))?;
        let len = pass.trim_end_matches(['\r', '\n']).len();
        pass.truncate(len);
        return Ok(pass);
    }

    terminal::enable_raw_mode().map_err(|e| format!("terminal: {e}"))?;
    let res = loop {
        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                if k.modifiers.contains(KeyModifiers::CONTROL) {
                    if let KeyCode::Char('c') = k.code {
                        break Err("cancelled".to_string());
                    }
                }
                match k.code {
                    KeyCode::Enter => break Ok(()),
                    KeyCode::Esc => break Err("cancelled".to_string()),
                    KeyCode::Backspace => {
                        if pass.pop().is_some() {
                            print!("\u{8} \u{8}");
                            let _ = io::stdout().flush();
                        }
                    }
                    KeyCode::Char(c) => {
                        pass.push(c);
                        print!("*");
                        let _ = io::stdout().flush();
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(e) => break Err(format!("terminal: {e}")),
        }
    };
    let _ = terminal::disable_raw_mode();
    println!();
    res.map(|_| pass)
}

/// Create ~/.ssh/lefine if needed and return the public key path.
pub fn ensure_key() -> Result<PathBuf, String> {
    let dir = home().join(".ssh");
    let key = dir.join("lefine");
    let pubkey = dir.join("lefine.pub");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;

    if !key.exists() {
        println!("{}", info("generating ssh key ~/.ssh/lefine ..."));
        let st = std::process::Command::new("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-q", "-f"])
            .arg(&key)
            .status()
            .map_err(|e| format!("ssh-keygen: {e}"))?;
        if !st.success() {
            return Err("ssh-keygen failed".to_string());
        }
    }
    if !pubkey.exists() {
        let out = std::process::Command::new("ssh-keygen")
            .args(["-y", "-f"])
            .arg(&key)
            .output()
            .map_err(|e| format!("ssh-keygen: {e}"))?;
        std::fs::write(&pubkey, out.stdout).map_err(|e| format!("{}: {e}", pubkey.display()))?;
    }
    Ok(pubkey)
}

/// Locate an executable on PATH, honouring PATHEXT on Windows.
pub fn which(name: &str) -> Option<PathBuf> {
    let candidates: Vec<String> = if cfg!(windows) {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let mut v = Vec::new();
        for e in exts.split(';').filter(|e| !e.is_empty()) {
            v.push(format!("{}{}", name, e.to_ascii_lowercase()));
            v.push(format!("{}{}", name, e.to_ascii_uppercase()));
        }
        v.push(name.to_string());
        v
    } else {
        vec![name.to_string()]
    };

    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for cand in &candidates {
            let p = dir.join(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}
