use crate::{session::Session, util};
use std::path::Path;

pub fn send(session: &Session, file: &Path, dest: Option<&str>) -> Result<(), String> {
    let alias = &session.alias;
    if !file.is_file() {
        return Err(format!("file not found: {}", file.display()));
    }
    let dest = dest.unwrap_or("~/");
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    println!(
        "{}",
        util::info(&format!("uploading '{}' to {}:{}", name, alias, dest))
    );
    let status = session.command("scp")
        .arg("-q")
        .arg(file)
        .arg(format!("{}:{}", alias, dest))
        .status()
        .map_err(|e| format!("scp: {e}"))?;
    if !status.success() {
        return Err("upload failed".to_string());
    }
    let remote = if dest.ends_with('/') {
        format!("{}:{}{}", alias, dest, name)
    } else {
        format!("{}:{}/{}", alias, dest, name)
    };
    println!("{} {}", util::ok("done:"), remote);
    Ok(())
}

pub fn get(session: &Session, remote: &str, dest: Option<&str>) -> Result<(), String> {
    let alias = &session.alias;
    let dest = match dest {
        Some(d) => util::expand_path(d),
        None => std::env::current_dir().map_err(|e| format!("cwd: {e}"))?,
    };
    if !dest.is_dir() {
        return Err(format!("folder not found: {}", dest.display()));
    }

    println!(
        "{}",
        util::info(&format!("downloading '{}' from {} ...", remote, alias))
    );
    let status = session.command("scp")
        .arg("-q")
        .arg(format!("{}:{}", alias, remote))
        .arg(&dest)
        .status()
        .map_err(|e| format!("scp: {e}"))?;
    if !status.success() {
        return Err("download failed".to_string());
    }
    println!("{} {}", util::ok("done:"), dest.display());
    Ok(())
}
