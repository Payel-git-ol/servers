//! Two-way sync between a server directory and its local mirror.
//!
//! The agent always works on a local filesystem, so a dropped connection never
//! stalls or kills it: transfers simply resume on the next pass. Change
//! detection uses a per-side snapshot of size and mtime, which is why a file
//! edited while offline is still detected on the other side.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf, MAIN_SEPARATOR_STR};
use std::process::Stdio;

use crate::session::Session;
use crate::tarx;
use crate::util;

const CHUNK: usize = 200;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub size: u64,
    pub mtime: f64,
    #[serde(default = "default_mode")]
    pub mode: u32,
}

fn default_mode() -> u32 {
    0o644
}

impl Meta {
    fn same(&self, other: &Meta) -> bool {
        self.size == other.size && (self.mtime - other.mtime).abs() < 1.0
    }
}

pub type Manifest = BTreeMap<String, Meta>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BaseEntry {
    pub local: Meta,
    pub remote: Meta,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub base: BTreeMap<String, BaseEntry>,
    #[serde(default)]
    pub remote_root: String,
    #[serde(default)]
    pub local_root: String,
    #[serde(default)]
    pub updated: u64,
}

#[derive(Clone)]
pub struct Ctx {
    pub session: Session,
    pub remote_root: String,
    pub local_root: PathBuf,
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Sync,
    Push,
    Pull,
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted_local: usize,
    pub deleted_remote: usize,
    pub conflicts: usize,
    pub files: usize,
}

impl Report {
    pub fn any(&self) -> bool {
        self.uploaded + self.downloaded + self.deleted_local + self.deleted_remote + self.conflicts > 0
    }

    pub fn summary(&self) -> String {
        format!(
            "up {} down {} removed {} conflicts {} ({} files)",
            self.uploaded, self.downloaded, self.deleted_local + self.deleted_remote, self.conflicts, self.files
        )
    }
}

#[derive(Debug, Default, Clone)]
pub struct Totals {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted_local: usize,
    pub deleted_remote: usize,
    pub conflicts: usize,
    pub passes: usize,
    pub errors: usize,
    pub last_error: Option<String>,
}

impl Totals {
    pub fn add(&mut self, report: &Report) {
        self.uploaded += report.uploaded;
        self.downloaded += report.downloaded;
        self.deleted_local += report.deleted_local;
        self.deleted_remote += report.deleted_remote;
        self.conflicts += report.conflicts;
        self.passes += 1;
    }

    pub fn total(&self) -> usize {
        self.uploaded + self.downloaded + self.deleted_local + self.deleted_remote + self.conflicts
    }

    pub fn summary(&self) -> String {
        format!(
            "{} up, {} down, {} removed, {} conflicts, {} passes, {} errors",
            self.uploaded,
            self.downloaded,
            self.deleted_local + self.deleted_remote,
            self.conflicts,
            self.passes,
            self.errors
        )
    }
}

/// `workspaces/pay3flow` -> `~/workspaces/pay3flow` (an absolute path stays as given).
pub fn remote_root(sub: &str) -> String {
    let s = sub.trim();
    if s.is_empty() {
        "~".to_string()
    } else if s.starts_with('/') || s.starts_with('~') {
        s.to_string()
    } else {
        format!("~/{}", s.trim_start_matches('/'))
    }
}

pub fn workspace_dir(alias: &str, sub: &str) -> PathBuf {
    let base = util::servers_dir().join("ws").join(alias);
    let s = sub.trim();
    if s.is_empty() {
        return base.join("_root");
    }
    let rel: String = s
        .trim_start_matches(['/', '\\', '~'])
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '/' || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        base.join("_root")
    } else {
        base.join(rel.replace('/', MAIN_SEPARATOR_STR))
    }
}

fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn state_file(alias: &str, remote: &str) -> PathBuf {
    let slug: String = remote
        .chars()
        .take(48)
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let slug = slug.trim_matches('_').to_string();
    let slug = if slug.is_empty() { "root".to_string() } else { slug };
    util::servers_dir()
        .join("state")
        .join(format!("{}__{}__{:08x}.json", alias, slug, fnv1a(remote)))
}

pub fn log_path(alias: &str) -> PathBuf {
    util::servers_dir().join("logs").join(format!("{}.log", alias))
}

fn load_state(ctx: &Ctx) -> State {
    let p = state_file(&ctx.session.alias, &ctx.remote_root);
    fs::read_to_string(&p)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(ctx: &Ctx, state: &State) -> Result<(), String> {
    let p = state_file(&ctx.session.alias, &ctx.remote_root);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = p.with_extension("tmp");
    let body = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    fs::write(&tmp, body).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn run_ssh(session: &Session, command: &str) -> Result<String, String> {
    let out = run_ssh_bytes(session, command)?;
    Ok(String::from_utf8_lossy(&out).to_string())
}

fn run_ssh_bytes(session: &Session, command: &str) -> Result<Vec<u8>, String> {
    let alias = session.alias.as_str();
    let out = session.command("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=15",
            alias,
            command,
        ])
        .output()
        .map_err(|e| format!("ssh: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            format!("ssh {} exited with {}", alias, out.status)
        } else {
            msg.to_string()
        });
    }
    Ok(out.stdout)
}

fn ensure_remote(ctx: &Ctx) -> Result<(), String> {
    run_ssh(
        &ctx.session,
        &format!("mkdir -p {}", util::sh_quote(&ctx.remote_root)),
    )
    .map(|_| ())
}

fn local_path(ctx: &Ctx, rel: &str) -> PathBuf {
    ctx.local_root.join(rel.replace('/', MAIN_SEPARATOR_STR))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn is_excluded(rel: &str, exclude: &[String], is_dir: bool) -> bool {
    if exclude.is_empty() {
        return false;
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    exclude.iter().any(|pat| {
        let pat = pat.trim_end_matches('/');
        if pat.is_empty() {
            return false;
        }
        glob_match(pat, name) || (is_dir && glob_match(pat, rel))
    })
}

pub fn local_manifest(root: &Path, exclude: &[String]) -> Result<Manifest, String> {
    let mut out = Manifest::new();
    walk(root, root, exclude, &mut out).map_err(|e| format!("{}: {e}", root.display()))?;
    Ok(out)
}

fn walk(root: &Path, dir: &Path, exclude: &[String], out: &mut Manifest) -> std::io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let md = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if md.file_type().is_symlink() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        if md.is_dir() {
            if is_excluded(&rel, exclude, true) {
                continue;
            }
            walk(root, &path, exclude, out)?;
        } else if md.is_file() {
            if is_excluded(&rel, exclude, false) {
                continue;
            }
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            out.insert(
                rel,
                Meta {
                    size: md.len(),
                    mtime,
                    mode: 0o644,
                },
            );
        }
    }
    Ok(())
}

pub fn remote_manifest(ctx: &Ctx) -> Result<Manifest, String> {
    let cmd = format!(
        "cd {} && find . -type f -printf '%s\\0%T@\\0%m\\0%p\\0'",
        util::sh_quote(&ctx.remote_root)
    );
    let raw = run_ssh_bytes(&ctx.session, &cmd)?;
    Ok(parse_find_output(&raw, &ctx.exclude))
}

/// Parse `find -printf '%s\0%T@\0%m\0%p\0'` output.
pub fn parse_find_output(raw: &[u8], exclude: &[String]) -> Manifest {
    let mut out = Manifest::new();
    let mut it = raw.split(|b| *b == 0);
    loop {
        let size = match it.next() {
            Some(s) if !s.is_empty() => s,
            _ => break,
        };
        let mtime = match it.next() {
            Some(s) => s,
            None => break,
        };
        let mode = match it.next() {
            Some(s) => s,
            None => break,
        };
        let path = match it.next() {
            Some(s) => s,
            None => break,
        };

        let size: u64 = String::from_utf8_lossy(size).trim().parse().unwrap_or(0);
        let mtime: f64 = String::from_utf8_lossy(mtime).trim().parse().unwrap_or(0.0);
        let mode: u32 = u32::from_str_radix(String::from_utf8_lossy(mode).trim(), 8).unwrap_or(0o644);

        let mut rel = String::from_utf8_lossy(path).to_string();
        if let Some(stripped) = rel.strip_prefix("./") {
            rel = stripped.to_string();
        }
        // Unlike walk(), find emits a flat list without directory entries.
        // Apply the same exclusions to each parent before mirroring the file.
        if is_excluded(&rel, exclude, false)
            || rel.match_indices('/').any(|(i, _)| is_excluded(&rel[..i], exclude, true))
        {
            continue;
        }
        out.insert(
            rel,
            Meta {
                size,
                mtime,
                mode,
            },
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Upload(String),
    Download(String),
    DeleteLocal(String),
    DeleteRemote(String),
    Conflict(String),
}

pub fn plan(local: &Manifest, remote: &Manifest, base: &BTreeMap<String, BaseEntry>) -> Vec<Op> {
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    keys.extend(local.keys());
    keys.extend(remote.keys());
    keys.extend(base.keys());

    let mut ops = Vec::new();
    for key in keys {
        let l = local.get(key);
        let r = remote.get(key);
        let b = base.get(key);

        let local_changed = match (l, b) {
            (Some(m), Some(e)) => !m.same(&e.local),
            (Some(_), None) => true,
            _ => false,
        };
        let remote_changed = match (r, b) {
            (Some(m), Some(e)) => !m.same(&e.remote),
            (Some(_), None) => true,
            _ => false,
        };

        match (l, r) {
            (Some(_), Some(_)) => {
                if local_changed && remote_changed {
                    ops.push(Op::Conflict(key.clone()));
                } else if local_changed {
                    ops.push(Op::Upload(key.clone()));
                } else if remote_changed {
                    ops.push(Op::Download(key.clone()));
                }
            }
            (Some(_), None) => {
                if b.is_none() || local_changed {
                    ops.push(Op::Upload(key.clone()));
                } else {
                    ops.push(Op::DeleteLocal(key.clone()));
                }
            }
            (None, Some(_)) => {
                if b.is_none() || remote_changed {
                    ops.push(Op::Download(key.clone()));
                } else {
                    ops.push(Op::DeleteRemote(key.clone()));
                }
            }
            (None, None) => {}
        }
    }
    ops
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}

/// Both sides changed: treat equal content as already synced.
fn same_content(
    ctx: &Ctx,
    paths: &[String],
    local: &Manifest,
    remote: &Manifest,
) -> Result<HashSet<String>, String> {
    let mut same = HashSet::new();
    let mut candidates: Vec<String> = Vec::new();
    for p in paths {
        if let (Some(l), Some(r)) = (local.get(p), remote.get(p)) {
            if l.size == r.size {
                candidates.push(p.clone());
            }
        }
    }
    if candidates.is_empty() {
        return Ok(same);
    }

    let mut remote_hashes: HashMap<String, String> = HashMap::new();
    for chunk in candidates.chunks(64) {
        let mut cmd = format!("cd {} && sha256sum --", util::sh_quote(&ctx.remote_root));
        for p in chunk {
            cmd.push(' ');
            cmd.push_str(&util::sh_quote(p));
        }
        let out = run_ssh(&ctx.session, &cmd)?;
        for line in out.lines() {
            if let Some((hash, path)) = line.split_once("  ") {
                remote_hashes.insert(path.trim().to_string(), hash.trim().to_string());
            }
        }
    }

    for p in candidates {
        let Some(remote_hash) = remote_hashes.get(&p) else {
            continue;
        };
        if let Ok(local_hash) = sha256_file(&local_path(ctx, &p)) {
            if &local_hash == remote_hash {
                same.insert(p);
            }
        }
    }
    Ok(same)
}

fn download_chunk(ctx: &Ctx, paths: &[String]) -> Result<(), String> {
    let cmd = format!(
        "cd {} && tar --format=posix -cf - --null -T -",
        util::sh_quote(&ctx.remote_root)
    );
    let mut child = ctx.session.command("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=15",
            &ctx.session.alias,
            &cmd,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;

    {
        let mut stdin = child.stdin.take().ok_or("ssh stdin unavailable")?;
        let mut list = Vec::with_capacity(paths.len() * 32);
        for p in paths {
            list.extend_from_slice(p.as_bytes());
            list.push(0);
        }
        stdin
            .write_all(&list)
            .map_err(|e| format!("ssh stdin: {e}"))?;
    }

    let mut stdout = child.stdout.take().ok_or("ssh stdout unavailable")?;
    let extracted = tarx::extract(&mut stdout, &ctx.local_root).map_err(|e| format!("extract: {e}"));

    let out = child.wait_with_output().map_err(|e| format!("ssh: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() {
            "download failed".to_string()
        } else {
            msg
        });
    }
    extracted?;
    Ok(())
}

fn upload_chunk(ctx: &Ctx, paths: &[String], modes: &HashMap<&str, u32>) -> Result<(), String> {
    let root = util::sh_quote(&ctx.remote_root);
    let cmd = format!("mkdir -p {} && tar -xf - -C {}", root, root);
    let mut child = ctx.session.command("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=15",
            &ctx.session.alias,
            &cmd,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;

    let mut stdin = child.stdin.take().ok_or("ssh stdin unavailable")?;
    let written = {
        let mut archive = BufWriter::new(&mut stdin);
        let mut result: Result<(), String> = Ok(());
        for p in paths {
            let full = local_path(ctx, p);
            let md = match fs::metadata(&full) {
                Ok(m) => m,
                Err(e) => {
                    result = Err(format!("{}: {e}", p));
                    break;
                }
            };
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mode = modes.get(p.as_str()).copied().unwrap_or(0o644);
            let mut file = match fs::File::open(&full) {
                Ok(f) => f,
                Err(e) => {
                    result = Err(format!("{}: {e}", p));
                    break;
                }
            };
            if let Err(e) = tarx::append_file(&mut archive, p, &mut file, md.len(), mtime, mode) {
                result = Err(format!("{}: {e}", p));
                break;
            }
        }
        if result.is_ok() {
            if let Err(e) = tarx::finish(&mut archive) {
                result = Err(e.to_string());
            }
        }
        if result.is_ok() {
            if let Err(e) = archive.flush() {
                result = Err(e.to_string());
            }
        }
        result
    };
    drop(stdin);

    let out = child.wait_with_output().map_err(|e| format!("ssh: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() {
            "upload failed".to_string()
        } else {
            msg
        });
    }
    written
}

fn remote_delete(ctx: &Ctx, paths: &[String]) -> Result<(), String> {
    for chunk in paths.chunks(80) {
        let mut cmd = format!("cd {} && rm -f --", util::sh_quote(&ctx.remote_root));
        for p in chunk {
            cmd.push(' ');
            cmd.push_str(&util::sh_quote(p));
        }
        run_ssh(&ctx.session, &cmd)?;
    }
    Ok(())
}

fn remote_backup(ctx: &Ctx, paths: &[String], suffix: &str) -> Result<(), String> {
    for chunk in paths.chunks(40) {
        let mut cmd = format!("cd {}", util::sh_quote(&ctx.remote_root));
        for p in chunk {
            let copy = format!("{}.remote-{}", p, suffix);
            cmd.push_str(&format!(
                " && cp -p -- {} {}",
                util::sh_quote(p),
                util::sh_quote(&copy)
            ));
        }
        run_ssh(&ctx.session, &cmd)?;
    }
    Ok(())
}

fn apply(ctx: &Ctx, ops: &[Op], local: &Manifest, remote: &Manifest) -> Result<Report, String> {
    let mut report = Report::default();
    let mut uploads: Vec<String> = Vec::new();
    let mut downloads: Vec<String> = Vec::new();
    let mut del_local: Vec<String> = Vec::new();
    let mut del_remote: Vec<String> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();

    for op in ops {
        match op {
            Op::Upload(p) => uploads.push(p.clone()),
            Op::Download(p) => downloads.push(p.clone()),
            Op::DeleteLocal(p) => del_local.push(p.clone()),
            Op::DeleteRemote(p) => del_remote.push(p.clone()),
            Op::Conflict(p) => conflicts.push(p.clone()),
        }
    }

    if !conflicts.is_empty() {
        let identical = same_content(ctx, &conflicts, local, remote)?;
        let mut winners = Vec::new();
        for p in conflicts {
            if identical.contains(&p) {
                continue;
            }
            winners.push(p.clone());
            uploads.push(p);
        }
        if !winners.is_empty() {
            let suffix = util::now_secs().to_string();
            remote_backup(ctx, &winners, &suffix)?;
            report.conflicts = winners.len();
        }
    }

    for chunk in downloads.chunks(CHUNK) {
        download_chunk(ctx, chunk)?;
        report.downloaded += chunk.len();
    }

    let modes: HashMap<&str, u32> = remote.iter().map(|(k, m)| (k.as_str(), m.mode)).collect();
    for chunk in uploads.chunks(CHUNK) {
        upload_chunk(ctx, chunk, &modes)?;
        report.uploaded += chunk.len();
    }

    for chunk in del_remote.chunks(CHUNK) {
        remote_delete(ctx, chunk)?;
        report.deleted_remote += chunk.len();
    }

    for p in del_local {
        if fs::remove_file(local_path(ctx, &p)).is_ok() {
            report.deleted_local += 1;
        }
    }

    Ok(report)
}

pub fn cycle(ctx: &Ctx) -> Result<Report, String> {
    cycle_with(ctx, Mode::Sync)
}

pub fn cycle_with(ctx: &Ctx, mode: Mode) -> Result<Report, String> {
    fs::create_dir_all(&ctx.local_root)
        .map_err(|e| format!("{}: {e}", ctx.local_root.display()))?;
    ensure_remote(ctx)?;

    let mut state = load_state(ctx);
    if state.remote_root != ctx.remote_root {
        state.base.clear();
    }
    state.remote_root = ctx.remote_root.clone();
    state.local_root = ctx.local_root.to_string_lossy().to_string();

    let local = local_manifest(&ctx.local_root, &ctx.exclude)?;
    let remote = remote_manifest(ctx)?;

    let ops = match mode {
        Mode::Sync => plan(&local, &remote, &state.base),
        Mode::Push => local.keys().map(|k| Op::Upload(k.clone())).collect(),
        Mode::Pull => remote.keys().map(|k| Op::Download(k.clone())).collect(),
    };

    let report = apply(ctx, &ops, &local, &remote)?;

    // Snapshot both sides again: whatever matched after the transfer is the new
    // common state, and anything still apart is retried next pass.
    let local_after = local_manifest(&ctx.local_root, &ctx.exclude)?;
    let remote_after = remote_manifest(ctx)?;
    let mut base = BTreeMap::new();
    for (path, lmeta) in local_after.iter() {
        if let Some(rmeta) = remote_after.get(path) {
            base.insert(
                path.clone(),
                BaseEntry {
                    local: *lmeta,
                    remote: *rmeta,
                },
            );
        }
    }
    state.base = base;
    state.updated = util::now_secs();
    save_state(ctx, &state)?;

    Ok(Report {
        files: local_after.len(),
        ..report
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(size: u64, mtime: f64) -> Meta {
        Meta {
            size,
            mtime,
            mode: 0o644,
        }
    }

    fn manifest(entries: &[(&str, u64, f64)]) -> Manifest {
        entries
            .iter()
            .map(|(p, s, m)| (p.to_string(), meta(*s, *m)))
            .collect()
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.pyc", "a.pyc"));
        assert!(glob_match("node_modules", "node_modules"));
        assert!(!glob_match("node_modules", "node_modules_x"));
        assert!(glob_match("*", "anything"));
    }

    #[test]
    fn remote_paths() {
        assert_eq!(remote_root(""), "~");
        assert_eq!(remote_root("workspaces/pay3flow"), "~/workspaces/pay3flow");
        assert_eq!(remote_root("/var/www"), "/var/www");
    }

    #[test]
    fn fresh_local_file_is_uploaded() {
        let local = manifest(&[("a", 1, 10.0)]);
        let remote = Manifest::new();
        let base = BTreeMap::new();
        assert_eq!(plan(&local, &remote, &base), vec![Op::Upload("a".into())]);
    }

    #[test]
    fn fresh_remote_file_is_downloaded() {
        let local = Manifest::new();
        let remote = manifest(&[("a", 1, 10.0)]);
        let base = BTreeMap::new();
        assert_eq!(
            plan(&local, &remote, &base),
            vec![Op::Download("a".into())]
        );
    }

    #[test]
    fn unchanged_files_are_left_alone() {
        let local = manifest(&[("a", 1, 10.0)]);
        let remote = manifest(&[("a", 1, 10.5)]);
        let mut base = BTreeMap::new();
        base.insert(
            "a".to_string(),
            BaseEntry {
                local: meta(1, 10.0),
                remote: meta(1, 10.5),
            },
        );
        assert!(plan(&local, &remote, &base).is_empty());
    }

    #[test]
    fn local_edit_uploads_and_remote_edit_downloads() {
        let local = manifest(&[("a", 2, 11.0)]);
        let remote = manifest(&[("a", 1, 10.0)]);
        let mut base = BTreeMap::new();
        base.insert(
            "a".to_string(),
            BaseEntry {
                local: meta(1, 10.0),
                remote: meta(1, 10.0),
            },
        );
        assert_eq!(plan(&local, &remote, &base), vec![Op::Upload("a".into())]);

        let local = manifest(&[("a", 1, 10.0)]);
        let remote = manifest(&[("a", 3, 12.0)]);
        assert_eq!(
            plan(&local, &remote, &base),
            vec![Op::Download("a".into())]
        );
    }

    #[test]
    fn both_sides_changed_is_a_conflict() {
        let local = manifest(&[("a", 2, 11.0)]);
        let remote = manifest(&[("a", 3, 12.0)]);
        let mut base = BTreeMap::new();
        base.insert(
            "a".to_string(),
            BaseEntry {
                local: meta(1, 10.0),
                remote: meta(1, 10.0),
            },
        );
        assert_eq!(
            plan(&local, &remote, &base),
            vec![Op::Conflict("a".into())]
        );
    }

    // The remote listing format is exercised against a real GNU find.
    #[test]
    fn parses_real_find_output() {
        let probe = std::process::Command::new("find").arg("--version").output();
        let is_gnu = matches!(&probe, Ok(o) if String::from_utf8_lossy(&o.stdout).contains("GNU findutils"));
        if !is_gnu {
            return;
        }

        let dir = std::env::temp_dir().join(format!("servers-find-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub dir")).unwrap();
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::write(dir.join("a b.txt"), b"12345").unwrap();
        fs::write(dir.join("sub dir").join("файл.txt"), b"xy").unwrap();
        fs::write(dir.join("node_modules").join("skip.js"), b"x").unwrap();

        let out = std::process::Command::new("find")
            .args([".", "-type", "f", "-printf", "%s\\0%T@\\0%m\\0%p\\0"])
            .current_dir(&dir)
            .output()
            .unwrap();
        let exclude = vec!["node_modules".to_string()];
        let manifest = parse_find_output(&out.stdout, &exclude);

        assert_eq!(manifest.len(), 2);
        assert_eq!(manifest.get("a b.txt").unwrap().size, 5);
        assert_eq!(manifest.get("sub dir/файл.txt").unwrap().size, 2);
        assert!(manifest.get("a b.txt").unwrap().mtime > 1_600_000_000.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletions_propagate_only_when_the_other_side_is_untouched() {
        let local = Manifest::new();
        let remote = manifest(&[("a", 1, 10.0)]);
        let mut base = BTreeMap::new();
        base.insert(
            "a".to_string(),
            BaseEntry {
                local: meta(1, 10.0),
                remote: meta(1, 10.0),
            },
        );
        assert_eq!(
            plan(&local, &remote, &base),
            vec![Op::DeleteRemote("a".into())]
        );

        // remote edited the file, local deleted it: keep the server copy
        let remote = manifest(&[("a", 9, 20.0)]);
        assert_eq!(
            plan(&local, &remote, &base),
            vec![Op::Download("a".into())]
        );
    }
}
