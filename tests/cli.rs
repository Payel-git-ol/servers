//! Run the real CLI in a private home with local stand-ins for SSH and SCP.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["ssh", "scp", "sshpass"] {
        let path = bin.join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
printf '%s %s\n' "${0##*/}" "$*" >> "$HOME/calls"
case "${0##*/}" in
    sshpass)
        test "$1 $2" = "-d 0"
        IFS= read -r password
        test "$password" = ' initial password '
        exit 0 ;;
esac
if [ "$1" = -G ]; then
    printf 'hostname example.test\nport 2222\n'
elif [ "$1" = -i ]; then
    # Require OpenSSH to read this exact key and record only its public half.
    if [ -n "${SERVERS_TEMP_KEY_NAME:-}" ]; then
        # The portable file itself must be encrypted. Adapt ssh-keygen's
        # generic prompt to the key-specific prompt sent by ssh.
        if ssh-keygen -y -P '' -f "$2" >/dev/null 2>&1; then exit 1; fi
        if "$SSH_ASKPASS" "Password:" >/dev/null; then exit 1; fi
        export HELPER="$SSH_ASKPASS" KEY="$2"
        SSH_ASKPASS="$HOME/bin/askpass" ssh-keygen -y -f "$2" > "$HOME/public"
    else
        ssh-keygen -y -P '' -f "$2" > "$HOME/public"
    fi
    printf '%s\n' "$2" > "$HOME/identity"
    case "$*" in *"command -v tmux"*) echo tmux ;; esac
fi
case "$*" in *"reject.test"*) exit 1 ;; esac
for last do :; done
case "$last" in "sh -ec "*) exec sh -c "$last" ;; esac
"#,
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let askpass = bin.join("askpass");
    fs::write(
        &askpass,
        r#"#!/bin/sh
exec "$HELPER" "Enter passphrase for key '$KEY': "
"#,
    )
    .unwrap();
    fs::set_permissions(askpass, fs::Permissions::from_mode(0o700)).unwrap();
    home
}

fn run(home: &Path, args: &[&str], input: &str, success: bool) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_servers"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("USERPROFILE")
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(home.join("bin"))
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )
            .unwrap(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn protected_add_and_all_connection_paths_use_the_installed_key() {
    let dir = fixture();
    let home = dir.path();
    fs::write(
        home.join("ssh config"),
        "Host prod\n  HostName example.test\n  Port 2222\n",
    )
    .unwrap();
    let output = run(
        home,
        &["add", "--hashed=quantum"],
        "me@prod\n~/ssh config\n",
        true,
    );
    let secret = output.split_once("Post-quantum key: ").unwrap().1.trim();
    assert!(!secret.is_empty());
    assert!(!home.join(".ssh/lefine").exists());
    let config = fs::read_to_string(home.join(".ssh/config")).unwrap();
    assert!(config.contains("HostName example.test\n    User me\n    Port 2222"));
    assert!(config.contains("IdentityFile ~/.servers/keys/"));
    assert!(!config.contains(secret));
    let encrypted = fs::read_dir(home.join(".servers/keys"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::metadata(&encrypted).unwrap().permissions().mode() & 0o077,
        0
    );
    let data = fs::read(&encrypted).unwrap();
    assert!(!data.windows(secret.len()).any(|w| w == secret.as_bytes()));

    let calls = home.join("calls");
    let install = fs::read_to_string(&calls).unwrap();
    assert!(install.contains("ssh -F ") && install.contains("ssh config -n"));
    assert!(!install.contains(secret) && !install.contains("PRIVATE KEY"));
    run(home, &["rename", "prod", "work"], "", true);
    run(home, &["list"], "", true);
    run(home, &["work", "ws"], "", true);
    run(
        home,
        &["add", "--hashed=quantum"],
        "test@work.test\n",
        false,
    );
    fs::write(
        home.join(".ssh/config"),
        format!("{config}    IdentityFile another_key\n").replace("Host prod", "Host work"),
    )
    .unwrap();
    run(home, &["work"], "wrong\n", false);
    run(home, &["work", "sessions"], "", false);
    assert_eq!(fs::read_to_string(&calls).unwrap(), install);

    for args in [
        &["work"][..],
        &["work", "uptime"],
        &[],
        &["uptime"],
        &["work", "send", "ssh config"],
        &["get", "file"],
        &["work", "sessions"],
        &["work", "opencode", "--detach"],
        &["test"],
        &["work", "sync"],
        &["work", "pull"],
        &["work", "push"],
    ] {
        fs::write(&calls, "").unwrap();
        let menu = if matches!(args.first(), Some(&"work" | &"test")) {
            ""
        } else {
            "1\n"
        };
        let output = run(home, args, &format!("{menu}{secret}\n"), true);
        assert_eq!(output.matches("Post-quantum key:").count(), 1, "{args:?}");
        assert!(!output.contains(secret));
        let log = fs::read_to_string(&calls).unwrap();
        assert!(!log.is_empty() && !log.contains(secret));
        assert!(log.lines().all(|line| line.contains(" -i ")
            && line.contains("IdentityAgent=none")
            && line.contains("ControlPath=none")));
        let public = fs::read_to_string(home.join("public")).unwrap();
        assert!(!public.is_empty() && install.contains(public.trim()));
        let path = fs::read_to_string(home.join("identity")).unwrap();
        assert!(!Path::new(path.trim()).exists());
    }

    fs::write(&calls, "").unwrap();
    fs::write(&encrypted, &data[..10]).unwrap();
    run(home, &["work"], secret, false);
    fs::remove_file(encrypted).unwrap();
    run(home, &["work", "get", "x"], secret, false);
    assert_eq!(fs::read_to_string(calls).unwrap(), "");
}

#[test]
fn ordinary_add_still_supports_password_and_private_key_installation() {
    let dir = fixture();
    let home = dir.path();
    run(home, &["add"], "user@one.test\n initial password \n", true);
    run(home, &["add"], "user@two.test\n~/.ssh/lefine\n", true);
    run(home, &["one"], "", true);
    let log = fs::read_to_string(home.join("calls")).unwrap();
    assert!(!log.contains(" initial password "));
    assert!(log.contains("sshpass -d 0 ssh"));
    assert!(log.contains("ssh -o IdentitiesOnly=yes -i "));
    assert!(log.ends_with("ssh one\n"));
}

#[test]
fn invalid_flags_and_failed_installation_never_activate_an_alias() {
    let dir = fixture();
    let home = dir.path();
    run(home, &["add", "--hashed=unknown"], "", false);
    assert!(!home.join("calls").exists());
    // Use a valid key file for the rejected install.
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(home.join("bootstrap"))
        .status()
        .unwrap();
    assert!(status.success());
    let output = run(
        home,
        &["add", "--hashed=quantum"],
        "user@reject.test\nbootstrap\n",
        false,
    );
    assert!(!output.contains("Post-quantum key:"));
    assert!(!home.join(".ssh/config").exists());
    assert_eq!(fs::read_dir(home.join(".servers/keys")).unwrap().count(), 0);
}

#[test]
fn protected_password_setup_never_reuses_the_plain_identity() {
    let dir = fixture();
    let home = dir.path();
    let cred = " initial password \n";
    run(home, &["add"], &format!("me@dev.example\n{cred}"), true);
    let legacy = fs::read(home.join(".ssh/lefine")).unwrap();
    let public = fs::read_to_string(home.join(".ssh/lefine.pub")).unwrap();
    fs::write(home.join("calls"), "").unwrap();

    let out = run(
        home,
        &["add", "--hashed=quantum"],
        &format!("me@prod.example\n{cred}"),
        true,
    );
    let secret = out.split_once("Post-quantum key: ").unwrap().1.trim();
    let log = fs::read_to_string(home.join("calls")).unwrap();
    assert!(log.contains("sshpass -d 0 ssh") && log.contains("ssh-ed25519 "));
    assert!(!log.contains(public.split_whitespace().nth(1).unwrap()));
    assert!(!log.contains(secret) && !log.contains(cred.trim()));
    assert_eq!(legacy, fs::read(home.join(".ssh/lefine")).unwrap());
    run(home, &["prod"], secret, true);
    let actual = fs::read_to_string(home.join("public")).unwrap();
    assert!(!actual.is_empty() && log.contains(actual.trim()));
}

#[test]
fn deploy_uses_the_selected_alias_and_runs_the_project_commands_in_order() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(
        home.join(".ssh/config"),
        "Host 193\n  HostName first.test\n  User root\nHost lion\n  HostName second.test\n  User lion\n",
    )
    .unwrap();
    let path = "site's $(touch unexpected)";
    let remote = home.join(path);
    fs::create_dir(&remote).unwrap();
    let config = home.join("release.csd.toml");
    fs::write(
        &config,
        format!(
            r#"path = "{path}"
commands = [
    "version=deployed",
    'echo "$version" > result',
    "cat result",
]
"#
        ),
    )
    .unwrap();

    let output = run(home, &["193", "deploy"], "", true);
    assert!(output.contains("deploy to 193..."));
    assert!(output.contains("deployed\n"));
    assert_eq!(
        fs::read_to_string(remote.join("result")).unwrap(),
        "deployed\n"
    );
    assert!(!home.join("unexpected").exists());
    let output = run(home, &["deploy"], "2\n", true);
    assert!(output.contains("deploy to which server?"));
    assert!(output.contains("lion@second.test"));
    assert!(output.contains("deploy to lion..."));
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.contains("ssh 193 ") && calls.contains("ssh lion "));
    run(home, &["deploy"], "\n", true);
    assert_eq!(fs::read_to_string(home.join("calls")).unwrap(), calls);

    for (path, commands) in [
        ("~/missing", r#""touch unwanted""#),
        ("~", r#""false", "touch unwanted""#),
        ("~", r#""false && true", "touch unwanted""#),
    ] {
        fs::write(&config, format!("path = '{path}'\ncommands = [{commands}]")).unwrap();
        run(home, &["193", "deploy"], "", false);
        assert!(!home.join("unwanted").exists());
    }
}

#[test]
fn deploy_requires_one_valid_config_before_contacting_ssh() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".git")).unwrap();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    fs::write(home.join("other.toml"), "").unwrap();
    run(home, &["demo", "deploy"], "", false);
    let config = home.join("deploy-config.csd.toml");
    for data in [
        "invalid toml",
        "commands = ['true']",
        "path = '~'",
        "path = '  '\ncommands = ['true']",
        "path = '~'\ncommands = []",
        "path = '~'\ncommands = [' ']",
        "path = '~'\ncommands = ['true']\nserver = 'other'",
    ] {
        fs::write(&config, data).unwrap();
        run(home, &["demo", "deploy"], "", false);
    }
    fs::write(&config, "path = '/'\ncommands = ['true']").unwrap();
    run(home, &["demo", "deploy", "extra"], "", false);
    fs::copy(&config, home.join("another.csd.toml")).unwrap();
    run(home, &["deploy"], "1\n", false);
    assert!(!home.join("calls").exists());
}
