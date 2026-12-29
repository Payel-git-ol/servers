use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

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
        let user = if self.user.is_empty() {
            "?"
        } else {
            &self.user
        };
        let host = if self.hostname.is_empty() {
            &self.alias
        } else {
            &self.hostname
        };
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

// OpenSSH accepts both "Key value" and "Key = value".
fn directive(line: &str) -> (&str, &str) {
    let line = line.trim();
    let Some((key, value)) = line.split_once([' ', '\t', '=']) else {
        return (line, "");
    };
    let value = value.trim_start();
    (key, value.strip_prefix('=').unwrap_or(value).trim_start())
}

fn aliases(value: &str) -> impl Iterator<Item = &str> {
    value.split_whitespace().take_while(|s| !s.starts_with('#'))
}

pub fn parse(text: &str) -> Vec<Host> {
    let mut hosts = Vec::new();
    let mut block = 0;
    for line in text.lines() {
        let (key, value) = directive(line);
        let key = key.to_ascii_lowercase();
        if key == "host" || key == "match" {
            block = hosts.len();
            if key == "host" {
                hosts.extend(
                    aliases(value)
                        .filter(|a| usable_alias(a))
                        .map(|alias| Host {
                            alias: alias.into(),
                            ..Default::default()
                        }),
                );
            }
            continue;
        }
        // Apply directives to every literal alias on the Host line.
        let value = value.split(" #").next().unwrap().trim().trim_matches('"');
        for h in &mut hosts[block..] {
            match key.as_str() {
                "hostname" => h.hostname = value.into(),
                "user" => h.user = value.into(),
                "port" => h.port = value.parse().ok(),
                "identityfile" => {
                    // A later ordinary identity must not turn off the unlock prompt.
                    if h.identity.is_none() || crate::quantum::protected(value) {
                        h.identity = Some(value.to_string());
                    }
                }
                _ => {}
            }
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

/// Stage the replacement next to the real config before contacting the server.
/// Dropping it on a failed install leaves the original login available.
pub struct IdentityUpdate {
    path: PathBuf,
    original: String,
    staged: NamedTempFile,
}

impl IdentityUpdate {
    pub fn prepare(path: &Path, alias: &str, identity: &str) -> Result<Self, String> {
        let error = |e| format!("{}: {e}", path.display());
        let path = fs::canonicalize(path).map_err(error)?;
        let original = fs::read_to_string(&path).map_err(error)?;
        let replacement = with_identity(&original, alias, identity)?;
        let mut staged = NamedTempFile::new_in(path.parent().unwrap()).map_err(error)?;
        staged.write_all(replacement.as_bytes()).map_err(error)?;
        staged.as_file().sync_all().map_err(error)?;
        Ok(Self {
            path,
            original,
            staged,
        })
    }

    pub fn commit(self) -> Result<(), String> {
        let current =
            fs::read_to_string(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        if current != self.original {
            return Err("SSH config changed during update, leaving it untouched".into());
        }
        self.staged
            .persist(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        Ok(())
    }
}

fn with_identity(text: &str, alias: &str, identity: &str) -> Result<String, String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut matches = lines.iter().enumerate().filter_map(|(i, line)| {
        let (key, value) = directive(line);
        (key.eq_ignore_ascii_case("host")
            && aliases(value).any(|name| name.eq_ignore_ascii_case(alias)))
        .then_some(i)
    });
    let start = matches
        .next()
        .ok_or_else(|| format!("alias '{alias}' not found"))?;
    if matches.next().is_some() {
        return Err(format!("multiple Host blocks for '{alias}'"));
    }
    let end = (start + 1..lines.len())
        .find(|&i| {
            let (key, _) = directive(lines[i]);
            key.eq_ignore_ascii_case("host") || key.eq_ignore_ascii_case("match")
        })
        .unwrap_or(lines.len());

    let sep = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = lines[..start].concat();
    let (_, names) = directive(lines[start]);
    let others: Vec<_> = aliases(names)
        .filter(|name| !name.eq_ignore_ascii_case(alias))
        .collect();
    if !others.is_empty() {
        out.push_str(&format!("Host {alias}{sep}"));
    } else {
        out.push_str(lines[start]);
        if !out.ends_with('\n') {
            out.push_str(sep);
        }
    }
    let mut replaced = false;
    for line in &lines[start + 1..end] {
        let (key, _) = directive(line);
        if key.eq_ignore_ascii_case("identityfile") {
            if !replaced {
                let indent = &line[..line.len() - line.trim_start().len()];
                out.push_str(&format!("{indent}IdentityFile {identity}{sep}"));
                replaced = true;
            }
        } else {
            out.push_str(line);
        }
    }
    if !out.ends_with('\n') {
        out.push_str(sep);
    }
    if !replaced {
        out.push_str(&format!("    IdentityFile {identity}{sep}"));
    }
    if !others.is_empty() {
        // Keep other aliases' options and exclude this host from shared patterns.
        let comment = names.find('#').map(|i| &names[i..]).unwrap_or("");
        out.push_str(format!("Host {} !{alias} {comment}", others.join(" ")).trim_end());
        out.push_str(sep);
        out.extend(lines[start + 1..end].iter().copied());
    }
    out.extend(lines[end..].iter().copied());
    Ok(out)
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
    let (key, value) = directive(line);
    key.eq_ignore_ascii_case("host") && aliases(value).any(|a| a == alias)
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
    fn an_update_isolates_a_shared_host_and_leaves_match_rules_untouched() {
        let original = "Host = demo other *-test # group\n  Port 2200\n  IdentityFile shared\nMatch all\n  IdentityFile global\n";
        let updated = with_identity(original, "demo", "new").unwrap();
        assert_eq!(
            updated,
            "Host demo\n  Port 2200\n  IdentityFile new\nHost other *-test !demo # group\n  Port 2200\n  IdentityFile shared\nMatch all\n  IdentityFile global\n"
        );
        let hosts = parse(&updated);
        assert_eq!(hosts[0].identity.as_deref(), Some("new"));
        assert_eq!(hosts[1].identity.as_deref(), Some("shared"));
        assert!(with_identity("Host demo\nHost Demo\n", "demo", "new").is_err());
    }

    #[test]
    fn a_secondary_alias_can_be_upgraded_without_changing_its_sibling() {
        let original = "Host first second\n IdentityFile shared\n User me";
        let hosts = parse(original);
        assert_eq!(hosts[1].endpoint(), "me@second");
        let updated = with_identity(original, "second", "new").unwrap();
        let hosts = parse(&updated);
        assert_eq!(hosts[0].endpoint(), "me@second");
        assert_eq!(hosts[0].identity.as_deref(), Some("new"));
        assert_eq!(hosts[1].endpoint(), "me@first");
        assert_eq!(hosts[1].identity.as_deref(), Some("shared"));
    }

    #[test]
    fn concurrent_edits_survive_an_identity_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        fs::write(&path, SAMPLE).unwrap();
        let update = IdentityUpdate::prepare(&path, "193", "new").unwrap();
        let edited = format!("{SAMPLE}\nHost added\n");
        fs::write(&path, &edited).unwrap();
        assert!(update.commit().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), edited);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn derives_alias() {
        assert_eq!(alias_for("195.211.98.193"), "193");
        assert_eq!(alias_for("lefine.pro"), "lefine");
    }
}
