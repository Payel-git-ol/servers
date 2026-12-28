//! Minimal tar (ustar + pax) writer and reader.
//!
//! Sync streams files to and from a server over `ssh`. The only archiver we can
//! rely on is the one on the server, so the packing and unpacking happens here
//! and the local machine needs nothing but `ssh`.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const BLOCK: usize = 512;

fn oct(field: &mut [u8], value: u64) {
    let width = field.len();
    let s = format!("{:o}", value);
    if s.len() >= width {
        let tail = &s[s.len() - (width - 1)..];
        field[..width - 1].copy_from_slice(tail.as_bytes());
    } else {
        let pad = width - 1 - s.len();
        for b in field[..pad].iter_mut() {
            *b = b'0';
        }
        field[pad..width - 1].copy_from_slice(s.as_bytes());
    }
    field[width - 1] = 0;
}

fn parse_oct(field: &[u8]) -> u64 {
    if field.first().map(|b| b & 0x80 != 0).unwrap_or(false) {
        let mut v: u64 = 0;
        for b in field.iter() {
            v = (v << 8) | (b & 0x7f) as u64;
        }
        return v;
    }
    let text: String = field
        .iter()
        .take_while(|b| **b != 0 && **b != b' ')
        .map(|b| *b as char)
        .collect();
    u64::from_str_radix(text.trim(), 8).unwrap_or(0)
}

fn pad_len(size: u64) -> u64 {
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

fn put_header(
    out: &mut impl Write,
    name: &str,
    prefix: &str,
    size: u64,
    mtime: u64,
    mode: u32,
    typeflag: u8,
) -> io::Result<()> {
    let mut h = [0u8; BLOCK];
    let name_bytes = name.as_bytes();
    let name_len = name_bytes.len().min(100);
    h[..name_len].copy_from_slice(&name_bytes[..name_len]);
    oct(&mut h[100..108], mode as u64);
    oct(&mut h[108..116], 0);
    oct(&mut h[116..124], 0);
    oct(&mut h[124..136], size);
    oct(&mut h[136..148], mtime);
    h[156] = typeflag;
    h[257..265].copy_from_slice(b"ustar\x0000");
    h[265..269].copy_from_slice(b"root");
    h[297..301].copy_from_slice(b"root");
    let prefix_bytes = prefix.as_bytes();
    let prefix_len = prefix_bytes.len().min(155);
    if prefix_len > 0 {
        h[345..345 + prefix_len].copy_from_slice(&prefix_bytes[..prefix_len]);
    }

    for b in h[148..156].iter_mut() {
        *b = b' ';
    }
    let sum: u64 = h.iter().map(|b| *b as u64).sum();
    let chk = format!("{:06o}", sum & 0o777777);
    h[148..154].copy_from_slice(chk.as_bytes());
    h[154] = 0;
    h[155] = b' ';
    out.write_all(&h)
}

fn pad(out: &mut impl Write, size: u64) -> io::Result<()> {
    let rem = pad_len(size) as usize;
    if rem > 0 {
        out.write_all(&[0u8; BLOCK][..rem])?;
    }
    Ok(())
}

/// Split a path into the ustar name/prefix pair, or None when it cannot fit.
fn split_name(path: &str) -> Option<(String, String)> {
    if path.len() <= 100 {
        return Some((path.to_string(), String::new()));
    }
    let bytes = path.as_bytes();
    for i in (0..bytes.len()).rev() {
        if bytes[i] == b'/' {
            let (p, n) = (&path[..i], &path[i + 1..]);
            if !n.is_empty() && n.len() <= 100 && p.len() <= 155 {
                return Some((n.to_string(), p.to_string()));
            }
        }
    }
    None
}

fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {}={}\n", key, value);
    let mut len = body.len() + 1;
    loop {
        let s = format!("{}{}", len, body);
        if s.len() == len {
            return s;
        }
        len = s.len();
    }
}

/// Append one regular file to the archive.
pub fn append_file(
    out: &mut impl Write,
    path: &str,
    file: &mut File,
    size: u64,
    mtime: u64,
    mode: u32,
) -> io::Result<()> {
    match split_name(path) {
        Some((name, prefix)) => put_header(out, &name, &prefix, size, mtime, mode, b'0')?,
        None => {
            let body = pax_record("path", path).into_bytes();
            put_header(out, "PaxHeaders/p", "", body.len() as u64, mtime, 0o644, b'x')?;
            out.write_all(&body)?;
            pad(out, body.len() as u64)?;
            let short: String = path.chars().take(100).collect();
            put_header(out, &short, "", size, mtime, mode, b'0')?;
        }
    }

    let mut buf = vec![0u8; 64 * 1024];
    let mut left = size;
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        left -= n as u64;
    }
    pad(out, size)
}

/// Terminate an archive with the two empty blocks tar expects.
pub fn finish(out: &mut impl Write) -> io::Result<()> {
    out.write_all(&[0u8; BLOCK * 2])
}

fn read_full(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = input.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn skip_bytes(input: &mut impl Read, mut left: u64) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = input.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated tar member",
            ));
        }
        left -= n as u64;
    }
    Ok(())
}

fn field_str(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_string()
}

fn parse_pax(body: &[u8], path: &mut Option<String>, size: &mut Option<u64>) {
    let mut rest = body;
    while !rest.is_empty() {
        let space = match rest.iter().position(|b| *b == b' ') {
            Some(i) => i,
            None => break,
        };
        let len: usize = match std::str::from_utf8(&rest[..space])
            .ok()
            .and_then(|s| s.parse().ok())
        {
            Some(v) => v,
            None => break,
        };
        if len == 0 || len > rest.len() {
            break;
        }
        let record = &rest[space + 1..len];
        let text = String::from_utf8_lossy(record);
        let text = text.trim_end_matches('\n');
        if let Some((k, v)) = text.split_once('=') {
            match k {
                "path" => *path = Some(v.to_string()),
                "size" => *size = v.parse().ok(),
                _ => {}
            }
        }
        rest = &rest[len..];
    }
}

fn safe_join(dest: &Path, rel: &str) -> io::Result<PathBuf> {
    let mut out = dest.to_path_buf();
    for comp in rel.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive entry escapes the target directory",
            ));
        }
        if cfg!(windows) && comp.contains(':') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive entry has an invalid path",
            ));
        }
        out.push(comp);
    }
    if out == dest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty archive entry",
        ));
    }
    Ok(out)
}

/// Extract an archive stream into `dest`, returning the number of files written.
pub fn extract<R: Read>(input: &mut R, dest: &Path) -> io::Result<u64> {
    fs::create_dir_all(dest)?;
    let mut files = 0u64;
    let mut pending_path: Option<String> = None;
    let mut pending_size: Option<u64> = None;

    loop {
        let mut h = [0u8; BLOCK];
        let n = read_full(input, &mut h)?;
        if n == 0 {
            break;
        }
        if n < BLOCK {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated tar header",
            ));
        }
        if h.iter().all(|b| *b == 0) {
            break;
        }

        let typeflag = h[156];
        let mut size = parse_oct(&h[124..136]);
        let name = field_str(&h[0..100]);
        let prefix = field_str(&h[345..500]);
        let mut full = if prefix.is_empty() {
            name
        } else {
            format!("{}/{}", prefix, name)
        };

        match typeflag {
            b'x' | b'X' | b'g' => {
                let mut body = vec![0u8; size as usize];
                read_full(input, &mut body)?;
                skip_bytes(input, pad_len(size))?;
                if typeflag != b'g' {
                    parse_pax(&body, &mut pending_path, &mut pending_size);
                }
                continue;
            }
            b'L' => {
                let mut body = vec![0u8; size as usize];
                read_full(input, &mut body)?;
                let end = body.iter().position(|b| *b == 0).unwrap_or(body.len());
                pending_path = Some(String::from_utf8_lossy(&body[..end]).to_string());
                skip_bytes(input, pad_len(size))?;
                continue;
            }
            b'K' => {
                skip_bytes(input, size)?;
                skip_bytes(input, pad_len(size))?;
                continue;
            }
            _ => {}
        }

        if let Some(p) = pending_path.take() {
            full = p;
        }
        size = pending_size.take().unwrap_or(size);
        // GNU tar includes the root directory itself when archiving ".".
        // It already exists. Keep safe_join strict for all other entries.
        if typeflag == b'5' && size == 0 && matches!(full.as_str(), "." | "./") {
            continue;
        }
        let target = safe_join(dest, &full)?;

        match typeflag {
            b'0' | 0 => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut file = File::create(&target)?;
                let mut left = size;
                let mut buf = vec![0u8; 64 * 1024];
                while left > 0 {
                    let want = left.min(buf.len() as u64) as usize;
                    let n = input.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated file in archive",
                        ));
                    }
                    file.write_all(&buf[..n])?;
                    left -= n as u64;
                }
                skip_bytes(input, pad_len(size))?;
                files += 1;
            }
            b'5' => {
                fs::create_dir_all(&target)?;
            }
            _ => {
                skip_bytes(input, size)?;
                skip_bytes(input, pad_len(size))?;
            }
        }
    }

    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::process::Command;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("servers-tarx-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn our_archive(tag: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let root = tmpdir(&format!("src-{tag}"));
        let mut out = Vec::new();
        for (path, data) in files {
            let full = root.join(path.replace('/', &std::path::MAIN_SEPARATOR.to_string()));
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, data).unwrap();
            let mut f = File::open(&full).unwrap();
            append_file(&mut out, path, &mut f, data.len() as u64, 1_700_000_000, 0o644).unwrap();
        }
        finish(&mut out).unwrap();
        let _ = fs::remove_dir_all(&root);
        out
    }

    #[test]
    fn roundtrip_through_our_reader() {
        let files: Vec<(&str, &[u8])> = vec![
            ("a.txt", b"hello"),
            ("dir with space/файл.txt", "привет".as_bytes()),
            ("empty.bin", b""),
        ];
        let archive = our_archive("rt", &files);
        let dest = tmpdir("dest");
        let n = extract(&mut Cursor::new(archive), &dest).unwrap();
        assert_eq!(n, 3);
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"hello");
        assert_eq!(
            fs::read(dest.join("dir with space").join("файл.txt")).unwrap(),
            "привет".as_bytes()
        );
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn long_path_uses_pax() {
        let long = format!("{}/file.txt", "d".repeat(240));
        let archive = our_archive("pax", &[(&long, b"deep")]);
        let dest = tmpdir("pax");
        extract(&mut Cursor::new(archive), &dest).unwrap();
        assert_eq!(fs::read(dest.join(&long)).unwrap(), b"deep");
        let _ = fs::remove_dir_all(&dest);
    }

    // Uses the system GNU tar, when there is one, to prove the two sides agree.
    #[test]
    fn compatible_with_gnu_tar() {
        let probe = Command::new("tar").arg("--version").output();
        let is_gnu = matches!(&probe, Ok(o) if String::from_utf8_lossy(&o.stdout).contains("GNU tar"));
        if !is_gnu {
            return;
        }

        let long_name = format!("{}/deep.txt", "n".repeat(120));
        let files: Vec<(&str, &[u8])> = vec![
            ("x.txt", b"one"),
            ("sub/ имя.txt", b"two"),
            (long_name.as_str(), b"three"),
        ];
        let archive = our_archive("gnu", &files);
        let dest = tmpdir("gnu-reads");
        let ok = Command::new("tar")
            .arg("-xf")
            .arg("-")
            .arg("-C")
            .arg(&dest)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                c.stdin.take().unwrap().write_all(&archive)?;
                c.wait()
            })
            .unwrap();
        assert!(ok.success());
        assert_eq!(fs::read(dest.join("x.txt")).unwrap(), b"one");

        // and the other direction: GNU tar writes, we read
        let src = tmpdir("gnu-writes");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("nested").join("y.txt"), b"from-gnu").unwrap();
        let out = Command::new("tar")
            .arg("--format=posix")
            .arg("-cf")
            .arg("-")
            .arg("-C")
            .arg(&src)
            .arg(".")
            .output()
            .unwrap();
        assert!(out.status.success());
        let dest2 = tmpdir("ours-reads");
        extract(&mut Cursor::new(out.stdout), &dest2).unwrap();
        assert_eq!(fs::read(dest2.join("nested").join("y.txt")).unwrap(), b"from-gnu");

        let _ = fs::remove_dir_all(&dest);
        let _ = fs::remove_dir_all(&dest2);
        let _ = fs::remove_dir_all(&src);
    }
}
