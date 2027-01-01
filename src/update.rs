//! `servers update [<version>]` — install a release and its bundled agent skill.
use crate::util;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;

const REPO: &str = "Payel-git-ol/servers";

fn asset_name() -> Result<&'static str, String> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Ok("servers.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok("servers-linux-x86_64")
    } else {
        Err(format!(
            "no prebuilt release for {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }
}

fn release_url(tag: Option<&str>, asset: &str) -> String {
    match tag {
        Some(tag) => format!("https://github.com/{REPO}/releases/download/{tag}/{asset}"),
        None => format!("https://github.com/{REPO}/releases/latest/download/{asset}"),
    }
}

fn normalize_tag(version: Option<&str>) -> Result<Option<String>, String> {
    match version.map(str::trim) {
        None | Some("") | Some("latest") => Ok(None),
        Some(v) if v.starts_with('-') => Err(format!("invalid version '{}'", v)),
        Some(v) if v.starts_with('v') => Ok(Some(v.to_string())),
        Some(v) => Ok(Some(format!("v{v}"))),
    }
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    let status = if util::which("curl").is_some() {
        let mut cmd = Command::new("curl");
        cmd.args(["-fsSL", "--retry", "3", "-o"])
            .arg(dest)
            .arg(url);
        cmd.status().map_err(|e| format!("curl: {e}"))?
    } else if util::which("wget").is_some() {
        let mut cmd = Command::new("wget");
        cmd.args(["-q", "-O"])
            .arg(dest)
            .arg(url);
        cmd.status().map_err(|e| format!("wget: {e}"))?
    } else {
        return Err("curl or wget is required to update".into());
    };
    if !status.success() {
        return Err(format!("download failed: {url}"));
    }
    Ok(())
}

fn expected_checksum(sums: &str, asset: &str) -> Option<String> {
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let name = name.trim_start_matches('*');
        if name == asset && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

fn replace_executable(staged: &Path, exe: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{}: {e}", staged.display()))?;
        fs::rename(staged, exe).map_err(|e| format!("{}: {e}", exe.display()))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let name = exe
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "servers.exe".to_string());
        let old = exe.with_file_name(format!("{}.old-{}", name, std::process::id()));
        fs::rename(exe, &old).map_err(|e| format!("cannot move running executable: {e}"))?;
        if let Err(e) = fs::rename(staged, exe) {
            let _ = fs::rename(&old, exe);
            return Err(format!("cannot replace {}: {e}", exe.display()));
        }
        if fs::remove_file(&old).is_err() {
            // The old image is still mapped by this process; remove it shortly
            // after the update command exits.
            let _ = Command::new("cmd")
                .args(["/C", "ping", "-n", "3", "127.0.0.1", ">nul", "&", "del", "/f", "/q"])
                .arg(&old)
                .spawn();
        }
        Ok(())
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let version = match args {
        [] => None,
        [version] => Some(version.as_str()),
        _ => return Err("usage: servers update [<version>]".into()),
    };
    let asset = asset_name()?;
    let tag = normalize_tag(version)?;
    let exe = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
    let tmp = tempfile::tempdir().map_err(|e| format!("temp dir: {e}"))?;
    let bin = tmp.path().join(asset);
    let sums = tmp.path().join("SHA256SUMS");

    let target = tag.as_deref().unwrap_or("latest");
    println!(
        "{} {} (current v{})",
        util::info("updating servers to"),
        target,
        env!("CARGO_PKG_VERSION")
    );
    download(&release_url(tag.as_deref(), asset), &bin)?;
    download(&release_url(tag.as_deref(), "SHA256SUMS"), &sums)?;

    let sum_text = fs::read_to_string(&sums).map_err(|e| format!("SHA256SUMS: {e}"))?;
    let expected = expected_checksum(&sum_text, asset)
        .ok_or_else(|| format!("no checksum for {asset} in SHA256SUMS"))?;
    let bytes = fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return Err(format!(
            "checksum mismatch for {asset} (expected {expected}, got {actual})"
        ));
    }

    install_verified(&exe, &bytes)?;
    println!("{} updated servers to {}", util::ok("ok:"), target);
    Ok(())
}

fn install_verified(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    // Stage the verified bytes on the same filesystem as the executable.
    let mut staged = tempfile::NamedTempFile::new_in(exe.parent().unwrap())
        .map_err(|e| format!("staging {}: {e}", exe.display()))?;
    staged
        .write_all(bytes)
        .map_err(|e| format!("staging update: {e}"))?;
    replace_executable(&staged.into_temp_path(), exe)?;

    // This process still contains the previous release's skill. Run the new
    // executable by absolute path, even if another servers is first on PATH.
    let retry = "servers updated but skill installation failed. Retry with `servers agents --install-skill`";
    let status = Command::new(exe)
        .args(["agents", "--install-skill"])
        .status()
        .map_err(|e| format!("{retry}: {e}"))?;
    if !status.success() {
        return Err(format!("{retry} ({status})"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn new_release_installs_its_own_skill_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("servers");
        fs::write(&exe, "old executable").unwrap();
        let release = br#"#!/bin/sh
set -eu
test "$*" = "agents --install-skill"
echo "new skill" > "$0.skill"
"#;
        install_verified(&exe, release).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), release);
        assert_eq!(
            fs::read_to_string(exe.with_extension("skill")).unwrap(),
            "new skill\n"
        );
        let error = install_verified(&exe, b"#!/bin/sh\nexit 1\n").unwrap_err();
        assert!(error.contains("servers agents --install-skill"));
    }

    #[test]
    fn checks_release_sums_and_versions() {
        let asset = "servers-linux-x86_64";
        let hash = "A".repeat(64);
        let sums = format!("{hash}  install.sh\n{hash} *{asset}\n");
        assert_eq!(expected_checksum(&sums, asset), Some(hash.to_ascii_lowercase()));
        assert_eq!(expected_checksum(&sums, "servers.exe"), None);
        assert_eq!(normalize_tag(None).unwrap(), None);
        assert_eq!(normalize_tag(Some("latest")).unwrap(), None);
        assert_eq!(normalize_tag(Some("0.9.0")).unwrap().as_deref(), Some("v0.9.0"));
        assert_eq!(normalize_tag(Some("v0.9.0")).unwrap().as_deref(), Some("v0.9.0"));
        assert!(normalize_tag(Some("--bad")).is_err());
    }
}
