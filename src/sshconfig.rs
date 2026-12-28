use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Host {
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: Option<u16>,
    pub identity: Option<String>,
}

impl Host {
    pub fn endpoint(&self) -> String {
        let user = if self.user.is_empty() { "?".to_string() } else { self.user.clone() };
        let host = if self.hostname.is_empty() { "?".to_string() } else { self.hostname.clone() };
        format!("{}@{}", user, host)
    }
}

fn usable_alias(alias: &str) -> bool {
    !alias.is_empty() && !alias.contains('*') && !alias.contains('?') && !alias.starts_with('!')
}

pub fn valid_alias(alias: &str) -> bool {
    usable_alias(alias)
        && !alias.starts_with('-')
        && !alias.contains(char::is_whitespace)
        && !alias.contains(char::is_control)
        && !alias.contains(['#', '"', '\'', '\\', '/', '='])
}

pub fn parse(text: &str) -> Vec<Host> {
    let mut hosts: Vec<Host> = Vec::new();
    let mut current: Option<Host> = None;

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();

        if lower.starts_with("host ") || lower.starts_with("host\t") {
            if let Some(h) = current.take() {
                if usable_alias(&h.alias) {
                    hosts.push(h);
                }
            }
            let rest = trimmed[4..].trim();
            let first = rest.split_whitespace().next().unwrap_or("").to_string();
            current = Some(Host {
                alias: first,
                ..Default::default()
            });
            continue;
        }

        if let Some(h) = current.as_mut() {
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let key = parts.next().unwrap_or("").to_ascii_lowercase();
            let value = parts.next().unwrap_or("").trim().to_string();
            match key.as_str() {
                "hostname" => h.hostname = value,
                "user" => h.user = value,
                "port" => h.port = value.parse().ok(),
                "identityfile" => {
                    // OpenSSH permits multiple identities. A later ordinary
                    // identity must not silently turn off the unlock prompt.
                    let value = value.trim_matches('"');
                    if h.identity.is_none() || crate::quantum::protected(value) {
                        h.identity = Some(value.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(h) = current {
        if usable_alias(&h.alias) {
            hosts.push(h);
        }
    }
    hosts
}

pub fn load(path: &Path) -> Vec<Host> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => Vec::new(),
    }
}

struct Lines {
    lines: Vec<String>,
    crlf: bool,
}

fn read_lines(path: &Path) -> Result<Lines, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let crlf = text.contains("\r\n");
    Ok(Lines {
        lines: text
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect(),
        crlf,
    })
}

fn write_lines(path: &Path, lines: &Lines) -> Result<(), String> {
    let sep = if lines.crlf { "\r\n" } else { "\n" };
    let mut out = lines.lines.join(sep);
    out.push_str(sep);
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

fn is_host_line(line: &str, alias: &str) -> bool {
    let t = line.trim();
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("host ") || lower.starts_with("host\t")) {
        return false;
    }
    let rest = t[4..].trim();
    rest.split_whitespace().any(|a| a == alias)
}

pub fn remove_host(path: &Path, alias: &str) -> Result<(), String> {
    let mut lines = read_lines(path)?;
    let mut idx = None;
    for (i, line) in lines.lines.iter().enumerate() {
        if is_host_line(line, alias) {
            idx = Some(i);
            break;
        }
    }
    let Some(start) = idx else {
        return Err(format!("alias '{}' not found", alias));
    };

    let mut end = start + 1;
    while end < lines.lines.len() {
        let line = &lines.lines[end];
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if !is_indented || line.trim().is_empty() {
            break;
        }
        end += 1;
    }

    // also drop one blank separator line left in front of the removed block
    let mut start = start;
    if start > 0 && lines.lines[start - 1].trim().is_empty() {
        start -= 1;
    }
    lines.lines.drain(start..end);
    write_lines(path, &lines)
}

pub fn rename_host(path: &Path, old: &str, new: &str) -> Result<(), String> {
    let mut lines = read_lines(path)?;
    if !valid_alias(new) {
        return Err("invalid alias".into());
    }
    if !old.eq_ignore_ascii_case(new)
        && load(path).iter().any(|h| h.alias.eq_ignore_ascii_case(new))
    {
        return Err(format!("alias '{new}' already exists"));
    }
    let mut changed = false;
    for line in lines.lines.iter_mut() {
        if is_host_line(line, old) {
            let indent_len = line.len() - line.trim_start().len();
            let indent: String = line.chars().take(indent_len).collect();
            *line = format!("{}Host {}", indent, new);
            changed = true;
        }
    }
    if !changed {
        return Err(format!("alias '{}' not found", old));
    }
    write_lines(path, &lines)
}

pub fn add_host(
    path: &Path,
    alias: &str,
    hostname: &str,
    user: &str,
    identity: Option<&str>,
    port: Option<u16>,
) -> Result<(), String> {
    use std::io::Write;
    let mut block = String::new();
    block.push('\n');
    block.push_str(&format!("Host {}\n", alias));
    block.push_str(&format!("    HostName {}\n", hostname));
    block.push_str(&format!("    User {}\n", user));
    if let Some(p) = port {
        block.push_str(&format!("    Port {}\n", p));
    }
    if let Some(id) = identity {
        block.push_str(&format!("    IdentityFile {}\n", id));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(block.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Derive a short alias from a hostname, the way the PowerShell version did.
pub fn alias_for(hostname: &str) -> String {
    let parts: Vec<&str> = hostname.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
        return parts[3].to_string();
    }
    parts.first().unwrap_or(&hostname).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Host lion\n    HostName 164.5.250.41\n    User lion\n    IdentityFile ~/.ssh/id_ed25519_konrad\n\nHost 193\n\tHostName 195.211.98.193\n\tUser root\n\nHost *\n    ServerAliveInterval 30\n";

    #[test]
    fn parses_hosts_and_skips_wildcards() {
        let hosts = parse(SAMPLE);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "lion");
        assert_eq!(hosts[0].hostname, "164.5.250.41");
        assert_eq!(hosts[0].user, "lion");
        assert_eq!(hosts[1].alias, "193");
        assert_eq!(hosts[1].user, "root");
    }

    #[test]
    fn derives_alias() {
        assert_eq!(alias_for("195.211.98.193"), "193");
        assert_eq!(alias_for("lefine.pro"), "lefine");
    }
}
