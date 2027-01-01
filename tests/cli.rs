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
    case "$*" in *"mismatch"*) echo 'hostname elsewhere.test' ;; esac
    printf 'hostname example.test\nport 2222\nuser me\n'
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
case "$last" in "sh -ec "*|"sh -es") exec sh -c "$last" ;; esac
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
    run_from(home, home, args, input, success)
}

fn run_from(home: &Path, cwd: &Path, args: &[&str], input: &str, success: bool) -> String {
    let out = run_cli(home, cwd, args, input);
    assert_eq!(
        out.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn isolated(binary: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.env("HOME", home).env_remove("USERPROFILE");
    for var in [
        "XDG_CONFIG_HOME",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "OPENCODE_CONFIG_DIR",
        "OPENCLAW_STATE_DIR",
        "HERMES_HOME",
        "SERVERS_SKILL_DIRS",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn run_cli(home: &Path, cwd: &Path, args: &[&str], input: &str) -> std::process::Output {
    let mut child = isolated(Path::new(env!("CARGO_BIN_EXE_servers")), home)
        .args(args)
        .current_dir(cwd)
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
    child.wait_with_output().unwrap()
}

#[test]
fn reconnects_to_the_same_host_after_an_ssh_reset() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host other\nHost 116\n").unwrap();
    fs::write(
        home.join("bin/ssh"),
        r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
if [ ! -f "$HOME/dropped" ]; then
    touch "$HOME/dropped"
    echo 'client_loop: send disconnect: Connection reset' >&2
    exit 255
fi
"#,
    )
    .unwrap();

    for (args, input) in [(&["116"][..], ""), (&[], "2\n")] {
        fs::write(home.join("calls"), "").unwrap();
        let out = run_cli(home, home, args, input);
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{err}");
        assert!(err.contains("Connection reset") && err.contains("reconnecting"));
        assert!(!err.contains("error:"));
        assert_eq!(
            fs::read_to_string(home.join("calls")).unwrap(),
            "116\n116\n"
        );
        fs::remove_file(home.join("dropped")).unwrap();
    }

    // A remote command could already have run when the connection broke.
    fs::write(home.join("calls"), "").unwrap();
    run(home, &["116", "uptime"], "", false);
    assert_eq!(
        fs::read_to_string(home.join("calls")).unwrap(),
        "-t 116 uptime\n"
    );
}

#[test]
fn login_retries_are_bounded_and_only_for_ssh_exit_255() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    let calls = home.join("calls");
    for (code, attempts) in [(0, 1), (42, 1), (255, 4)] {
        fs::write(&calls, "").unwrap();
        fs::write(
            home.join("bin/ssh"),
            format!(
                r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
# Fail the test promptly if the CLI ever retries indefinitely.
if [ "$(wc -l < "$HOME/calls")" -gt {attempts} ]; then exit 0; fi
exit {code}
"#
            ),
        )
        .unwrap();
        let out = run_cli(home, home, &["demo"], "");
        assert_eq!(out.status.success(), code == 0);
        assert_eq!(
            fs::read_to_string(&calls).unwrap(),
            "demo\n".repeat(attempts)
        );
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(err.matches("reconnecting").count(), attempts - 1);
        if code != 0 {
            assert!(err.contains("error: ssh demo exited") && err.contains(&code.to_string()));
        }
    }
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
        "me@prod\nC\n~/ssh config\n",
        true,
    );
    assert!(output.contains(
        "Select the type of secret for this SSH server: config or password (enter C/P): "
    ));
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
            && line.contains("PubkeyAuthentication=yes")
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
    let out = run(
        home,
        &["add"],
        "user@one.test\nx\nP\n initial password \n",
        true,
    );
    assert!(out.contains("enter C for config or P for password"));
    assert!(out.contains("password (used once): "));
    let out = run(home, &["add"], "user@two.test\nC\n~/.ssh/lefine\n", true);
    assert!(out.contains("path to SSH config or private key (used once): "));
    run(home, &["one"], "", true);
    let log = fs::read_to_string(home.join("calls")).unwrap();
    assert!(!log.contains(" initial password "));
    assert!(log.contains("sshpass -d 0 ssh"));
    assert!(log.contains("ssh -o IdentitiesOnly=yes -i "));
    assert!(log.ends_with("ssh one\n"));

    // A missing file is an error, not a password.
    let missing = run(home, &["add"], "user@three.test\nC\n/no/such/file\n", false);
    assert!(!missing.contains("installing key"));
    let bad = run(home, &["add"], "user@four.test\n\n", false);
    assert!(!bad.contains("installing key"));
}

#[test]
fn password_add_uses_askpass_when_sshpass_is_missing() {
    let dir = fixture();
    let home = dir.path();
    fs::remove_file(home.join("bin/sshpass")).unwrap();
    run(
        home,
        &["add"],
        "user@five.test\nP\n initial password \n",
        true,
    );
    let log = fs::read_to_string(home.join("calls")).unwrap();
    assert!(log.contains("ssh -o PreferredAuthentications=password"));
    assert!(!log.contains("sshpass"));
    let config = fs::read_to_string(home.join(".ssh/config")).unwrap();
    assert!(config.contains("HostName five.test"));

    // The same binary acts as SSH_ASKPASS: password prompts only.
    let helper = env!("CARGO_BIN_EXE_servers");
    let ok = Command::new(helper)
        .arg("root@example.test's password: ")
        .env("SERVERS_ADD_PASSWORD", "s3cret pass")
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert_eq!(
        String::from_utf8(ok.stdout).unwrap().trim_end(),
        "s3cret pass"
    );
    let hostkey = Command::new(helper)
        .arg("Are you sure you want to continue connecting (yes/no/[fingerprint])? ")
        .env("SERVERS_ADD_PASSWORD", "s3cret pass")
        .output()
        .unwrap();
    assert!(!hostkey.status.success());
    assert!(hostkey.stdout.is_empty());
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
        "user@reject.test\nC\nbootstrap\n",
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
    run(home, &["add"], &format!("me@dev.example\nP\n{cred}"), true);
    let legacy = fs::read(home.join(".ssh/lefine")).unwrap();
    let public = fs::read_to_string(home.join(".ssh/lefine.pub")).unwrap();
    fs::write(home.join("calls"), "").unwrap();

    let out = run(
        home,
        &["add", "--hashed=quantum"],
        &format!("me@prod.example\nP\n{cred}"),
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
fn init_creates_project_files_and_does_not_overwrite_them() {
    let dir = fixture();
    let home = dir.path();
    let out = run(home, &["init"], "", true);
    assert!(out.contains("created deploy.csd.toml"));
    assert!(out.contains("created AGENTS_SERVERS.md"));
    let path = ".agents/skills/servers/SKILL.md";
    assert!(out.contains(&format!("created {path}")));
    let deploy = fs::read_to_string(home.join("deploy.csd.toml")).unwrap();
    assert!(deploy.contains("path = \"workspaces/app\""));
    assert!(deploy.contains("bash ./deploy.sh"));
    let agents = fs::read_to_string(home.join("AGENTS_SERVERS.md")).unwrap();
    assert_eq!(agents.trim(), format!("[servers skill]({path})"));
    let skill = fs::read_to_string(home.join(path)).unwrap();
    assert!(skill.starts_with("---\nname: servers\ndescription: "));
    assert!(skill.contains("servers list"));
    assert!(skill.contains("servers <alias> deploy"));
    assert!(skill.contains("servers <alias> send"));
    assert!(!skill.contains("install.ps1") && !skill.contains("install.sh"));

    fs::write(home.join("deploy.csd.toml"), "mine\n").unwrap();
    run(home, &["init"], "", false);
    assert_eq!(
        fs::read_to_string(home.join("deploy.csd.toml")).unwrap(),
        "mine\n"
    );
    run(home, &["init", "extra"], "", false);
    assert!(!home.join("calls").exists());
}

#[test]
fn installs_and_refreshes_the_skill_for_multiple_local_agents() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".claude")).unwrap();
    fs::create_dir(home.join(".codex")).unwrap();
    fs::create_dir_all(home.join(".config/opencode")).unwrap();
    let install = || {
        let out = isolated(Path::new(env!("CARGO_BIN_EXE_servers")), home)
            .args(["agents", "--install-skill"])
            .env("PATH", home.join("bin"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    install();
    let shared = home.join(".agents/skills/servers/SKILL.md");
    let skill = fs::read_to_string(&shared).unwrap();
    assert_eq!(skill, include_str!("../skills/servers/SKILL.md"));
    for root in [".agents", ".claude", ".codex", ".config/opencode"] {
        let path = home.join(root).join("skills/servers/SKILL.md");
        assert_eq!(fs::read_to_string(&path).unwrap(), skill);
        fs::write(path, skill.replace("servers list", "old command")).unwrap();
    }
    assert!(!home.join(".cursor").exists());
    fs::write(home.join("bin/cursor"), "#!/bin/sh\n: > \"$HOME/calls\"\n").unwrap();
    fs::set_permissions(home.join("bin/cursor"), fs::Permissions::from_mode(0o700)).unwrap();
    install();
    for root in [
        ".agents",
        ".claude",
        ".codex",
        ".config/opencode",
        ".cursor",
    ] {
        let path = home.join(root).join("skills/servers/SKILL.md");
        assert_eq!(fs::read_to_string(path).unwrap(), skill);
    }
    assert!(!home.join("calls").exists());
}

#[test]
fn first_use_installs_the_skill_in_custom_agent_directories() {
    let dir = fixture();
    let home = dir.path();
    let out = isolated(Path::new(env!("CARGO_BIN_EXE_servers")), home)
        .arg("--help")
        .env("CLAUDE_CONFIG_DIR", home.join("my claude"))
        .env("CODEX_HOME", home.join("my codex"))
        .env("OPENCODE_CONFIG_DIR", home.join("my opencode"))
        .env("SERVERS_SKILL_DIRS", home.join("custom/skills"))
        .output()
        .unwrap();
    assert!(out.status.success());
    for root in [".agents", "my claude", "my codex", "my opencode", "custom"] {
        assert_eq!(
            fs::read_to_string(home.join(root).join("skills/servers/SKILL.md")).unwrap(),
            include_str!("../skills/servers/SKILL.md")
        );
    }
    assert!(!home.join(".claude").exists());
    assert!(!home.join(".codex").exists());
}

#[test]
fn skill_conflicts_are_reported_without_clobbering_or_skipping_other_agents() {
    let dir = fixture();
    let home = dir.path();
    let existing = home.join(".agents/skills/servers/SKILL.md");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(&existing, "my skill").unwrap();
    fs::create_dir_all(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(home, home.join(".claude/skills/servers")).unwrap();
    fs::create_dir(home.join(".codex")).unwrap();
    let out = run_cli(home, home, &["agents", "--install-skill"], "");
    assert!(!out.status.success());
    let errors = String::from_utf8(out.stderr).unwrap();
    assert!(errors.contains(".agents/skills/servers") && errors.contains(".claude/skills/servers"));
    assert_eq!(fs::read_to_string(existing).unwrap(), "my skill");
    assert!(!home.join("SKILL.md").exists());
    assert!(home.join(".codex/skills/servers/SKILL.md").is_file());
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
fn deploy_streams_local_bash_files_from_the_config_directory() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    let repo = home.join("project");
    let sub = repo.join("src");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    fs::create_dir(home.join("site")).unwrap();
    fs::write(
        repo.join("release.csd.toml"),
        r#"path = "site"
commands = [
    "export version=42",
    { file = "build's $(touch unexpected).bash" },
    "./publish.sh",
    "cat result",
]"#,
    )
    .unwrap();
    // No executable bit or remote copy. Exceed the usual single-argument limit.
    let build = repo.join("build's $(touch unexpected).bash");
    fs::write(
        &build,
        format!(
            "# {}\ncat >/dev/null\nitems=(release \"$version\")\necho \"${{items[*]}}\" > result",
            "x".repeat(140_000)
        ),
    )
    .unwrap();
    fs::write(
        repo.join("publish.sh"),
        "cat >> result <<'SERVERS_BASH'\r\npublished\r\nSERVERS_BASH\r\n",
    )
    .unwrap();
    let out = run_from(home, &sub, &["demo", "deploy"], "", true);
    assert!(out.contains("release 42\npublished\n"));
    assert!(!home.join("site/unexpected").exists());
    assert!(!sub.join("unexpected").exists());
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    let sessions: Vec<_> = calls
        .lines()
        .filter(|s| !s.starts_with("ssh -G "))
        .collect();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].ends_with(" demo sh -es"));
    assert!(sessions[0].contains("-oStdinNull=no"));
    assert!(sessions[0].contains("-oForkAfterAuthentication=no"));

    fs::write(build, "false\ntouch unexpected\n").unwrap();
    fs::remove_file(home.join("site/result")).unwrap();
    run_from(home, &sub, &["demo", "deploy"], "", false);
    assert!(!home.join("site/unexpected").exists());
    assert!(!home.join("site/result").exists());
}

// These fixtures use a single quoted string valid as both Nix and JSON.
fn mock_nix_string_files(home: &Path) {
    let nix = home.join("bin/nix-instantiate");
    fs::write(&nix, "#!/bin/sh\nfor last do :; done\ncat \"$last\"\n").unwrap();
    fs::set_permissions(nix, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn deploy_runs_either_bash_or_nix_as_the_only_script() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    fs::create_dir(home.join("site")).unwrap();
    let config = home.join("release.csd.toml");
    for (ext, body) in [("sh", "echo only-sh"), ("nix", r#""echo only-nix""#)] {
        let file = format!("deploy.{ext}");
        if ext == "nix" {
            mock_nix_string_files(home);
        }
        fs::write(home.join(&file), body).unwrap();
        for commands in [format!("'{file}'"), format!("['{file}']")] {
            fs::write(&config, format!("path = 'site'\ncommands = {commands}")).unwrap();
            let out = run(home, &["demo", "deploy"], "", true);
            assert!(out.contains(&format!("only-{ext}\n")));
        }
        fs::remove_file(home.join(file)).unwrap();
    }
}

#[test]
fn deploy_accepts_a_toml_list_of_script_paths_and_preserves_remote_commands() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    let repo = home.join("project");
    let scripts = repo.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    let site = home.join("site");
    fs::create_dir(&site).unwrap();
    let config = repo.join("release.csd.toml");
    fs::write(
        &config,
        r#"path = "site"
commands = ["scripts/check.sh", "./scripts/publish page.nix", "verify.bash"]"#,
    )
    .unwrap();
    fs::write(scripts.join("check.sh"), "echo checked > result").unwrap();
    fs::write(
        scripts.join("publish page.nix"),
        r#""echo published >> result""#,
    )
    .unwrap();
    fs::write(repo.join("verify.bash"), "[[ -s result ]]\ncat result").unwrap();
    mock_nix_string_files(home);

    let out = run_from(home, &scripts, &["demo", "deploy"], "", true);
    assert!(out.contains("checked\npublished\n"));

    // A command with arguments and a remote-only path still run on the server.
    let remote = site.join("deploy.sh");
    fs::write(&remote, "#!/bin/sh\necho remote\n").unwrap();
    fs::set_permissions(&remote, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        &config,
        "path = 'site'\ncommands = ['bash ./deploy.sh', './deploy.sh']",
    )
    .unwrap();
    let out = run_from(home, &scripts, &["demo", "deploy"], "", true);
    assert!(out.contains("remote\nremote\n"));

    // A local match takes precedence only for the standalone path.
    fs::write(repo.join("deploy.sh"), "echo local").unwrap();
    let out = run_from(home, &scripts, &["demo", "deploy"], "", true);
    assert!(out.contains("remote\nlocal\n"));
}

#[test]
fn deploy_evaluates_nix_configs_files_and_inline_expressions() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    let repo = home.join("project");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(home.join("site")).unwrap();
    fs::write(repo.join("release.csd.nix"), "{}").unwrap();
    fs::write(repo.join("build step.nix"), "\"echo build\"").unwrap();
    let nix = home.join("bin/nix-instantiate");
    fs::write(
        &nix,
        r##"#!/bin/sh
set -eu
test "$PWD" = "$HOME/project"
for last do :; done
case "$last" in
    *release.csd.nix)
        echo '{"path":"site","commands":["echo start > result",{"file":"build step.nix"},{"nix":"expr"},"cat result"]}' ;;
    *"build step.nix") echo '"echo build >> result"' ;;
    expr) echo '"echo inline >> result"' ;;
    bad) echo 'bad expression' >&2; exit 1 ;;
    *) echo '{}' ;;
esac
"##,
    )
    .unwrap();
    fs::set_permissions(nix, fs::Permissions::from_mode(0o700)).unwrap();
    let out = run_from(home, &repo, &["deploy"], "1\n", true);
    assert!(out.contains("start\nbuild\ninline\n"));
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    let config = repo.join("release.csd.toml");
    fs::write(&config, "path = '~'\ncommands = ['true']").unwrap();
    run_from(home, &repo, &["demo", "deploy"], "", false); // ambiguous
    fs::remove_file(repo.join("release.csd.nix")).unwrap();
    for expr in ["bad", "wrong-type"] {
        fs::write(
            &config,
            format!("path = '~'\ncommands = ['true', {{nix = '{expr}'}}]"),
        )
        .unwrap();
        run_from(home, &repo, &["demo", "deploy"], "", false);
    }
    assert_eq!(fs::read_to_string(home.join("calls")).unwrap(), calls);
}

#[test]
fn deploy_requires_one_valid_config_before_contacting_ssh() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".git")).unwrap();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host demo\n").unwrap();
    fs::write(home.join("other.toml"), "").unwrap();
    fs::write(home.join("empty.sh"), " \n").unwrap();
    fs::write(home.join("invalid.sh"), b"echo ok\0").unwrap();
    fs::write(home.join("valid.sh"), "true").unwrap();
    fs::write(home.join("unknown.txt"), "true").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("outside.sh"), "true").unwrap();
    std::os::unix::fs::symlink(outside.path().join("outside.sh"), home.join("link.sh")).unwrap();
    std::os::unix::fs::symlink("missing.sh", home.join("broken.sh")).unwrap();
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
        "path = '~'\ncommands = 'missing.sh'",
        "path = '~'\ncommands = 'missing.nix'",
        "path = '~'\ncommands = 'echo not-a-file'",
        "path = '~'\ncommands = [{file = 'missing.sh'}]",
        "path = '~'\ncommands = [{file = 'empty.sh'}]",
        "path = '~'\ncommands = [{file = 'invalid.sh'}]",
        "path = '~'\ncommands = [{file = 'unknown.txt'}]",
        "path = '~'\ncommands = [{file = 'link.sh'}]",
        "path = '~'\ncommands = ['empty.sh']",
        "path = '~'\ncommands = ['./link.sh']",
        "path = '~'\ncommands = ['broken.sh']",
        "path = '~'\ncommands = [{file = 'valid.sh', nix = 'bad'}]",
        "path = '~'\ncommands = [{file = 'valid.sh', server = 'other'}]",
        "path = '~'\ncommands = [{nix = ' '}]",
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

#[test]
fn update_upgrades_an_ordinary_add_and_deploy_unlocks_once() {
    let dir = fixture();
    let home = dir.path();
    run(home, &["add"], "me@dev.test\nP\n initial password \n", true);
    let legacy = fs::read(home.join(".ssh/lefine")).unwrap();
    fs::write(home.join("calls"), "").unwrap();
    let output = run(home, &["dev", "update", "--hashed=quantum"], "\n", true);
    let secret = output.split_once("Post-quantum key: ").unwrap().1.trim();
    let config = fs::read_to_string(home.join(".ssh/config")).unwrap();
    assert_eq!(config.matches("Host dev").count(), 1);
    assert!(config.contains("IdentityFile ~/.servers/keys/"));
    assert!(!config.contains("lefine") && !config.contains(secret));
    assert_eq!(legacy, fs::read(home.join(".ssh/lefine")).unwrap());
    let install = fs::read_to_string(home.join("calls")).unwrap();
    assert!(install.contains(" dev ") && install.contains("authorized_keys"));
    assert!(!install.contains(secret));
    fs::write(
        home.join("deploy-config.csd.toml"),
        "path = '~'\ncommands = ['echo ok']",
    )
    .unwrap();
    run(home, &["dev", "update", "--hashed=quantum"], "\n", false);
    run(home, &["dev", "deploy"], "bad\n", false);
    assert_eq!(fs::read_to_string(home.join("calls")).unwrap(), install);
    let out = run(home, &["deploy"], &format!("1\n{secret}\n"), true);
    assert_eq!(out.matches("Post-quantum key:").count(), 1);
    assert!(out.contains("ok\n"));
    let public = fs::read_to_string(home.join("public")).unwrap();
    assert!(install.contains(public.trim()));
    assert_eq!(
        fs::read_to_string(home.join(".ssh/config")).unwrap(),
        config
    );
}

#[test]
fn update_preserves_manual_ssh_settings_and_rolls_back_failed_setup() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    let path = home.join(".ssh/config");
    let before = "Host other\r\n    IdentityFile shared\r\nHost 193\r\nHostName demo.test\r\n  User tester\r\n  Port 2222\r\n  ProxyJump bridge\r\n";
    let after = "Match host other\r\n  IdentityFile matched\r\nHost reject.test\r\n  User me\r\n";
    let config = format!("{before}  IdentityFile shared\r\n\r\n  IdentityFile=extra\r\n{after}");
    fs::write(&path, &config).unwrap();
    run(home, &["193", "update", "--hashed=other"], "", false);
    assert!(!home.join("calls").exists());
    let out = run(
        home,
        &["reject.test", "update", "--hashed=quantum"],
        "\n",
        false,
    );
    assert!(!out.contains("Post-quantum key:"));
    assert_eq!(fs::read_to_string(&path).unwrap(), config);
    assert_eq!(fs::read_dir(home.join(".servers/keys")).unwrap().count(), 0);

    let output = run(
        home,
        &["193", "update", "--hashed=quantum"],
        "P\n initial password \n",
        true,
    );
    let secret = output.split_once("Post-quantum key: ").unwrap().1.trim();
    let updated = fs::read_to_string(&path).unwrap();
    assert!(updated.starts_with(before) && updated.ends_with(after));
    assert_eq!(updated.matches("IdentityFile").count(), 3);
    assert!(updated.contains("IdentityFile ~/.servers/keys/"));
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.contains("sshpass -d 0 ssh") && calls.contains(" 193 "));
    assert!(!calls.contains("initial password") && !updated.contains("initial password"));
    run(home, &["193", "uptime"], secret, true);
}

#[test]
fn custom_ssh_config_path_is_persisted_and_passed_to_ssh_and_scp() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join("configs")).unwrap();
    let custom = home.join("configs/prod ssh config");
    fs::write(
        &custom,
        "Host remote\n  HostName remote.test\n  User me\n",
    )
    .unwrap();

    let path = custom.to_string_lossy().to_string();
    let output = run(home, &["config", &path], "", true);
    assert!(output.contains("SSH config path set to"));
    let saved = fs::read_to_string(home.join(".servers/config.toml")).unwrap();
    assert!(saved.contains("[ssh]") && saved.contains(&path));

    let output = run(home, &["config"], "", true);
    assert!(output.contains("custom") && output.contains(&path));
    let output = run(home, &["list"], "", true);
    assert!(output.contains("remote") && output.contains("me@remote.test"));

    run(home, &["remote"], "", true);
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.contains(&format!("ssh -F {} remote", custom.display())));

    fs::write(home.join("report.txt"), "x").unwrap();
    fs::write(home.join("calls"), "").unwrap();
    run(home, &["remote", "send", "report.txt"], "", true);
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(calls.contains(&format!("scp -F {}", custom.display())));

    fs::write(home.join("calls"), "").unwrap();
    run(
        home,
        &["add"],
        "user@added.test\nP\n initial password \n",
        true,
    );
    let added = fs::read_to_string(&custom).unwrap();
    assert!(added.contains("Host added") && added.contains("HostName added.test"));
    assert!(!home.join(".ssh/config").exists());
    let install = fs::read_to_string(home.join("calls")).unwrap();
    assert!(install.contains(&format!("-F {}", custom.display())));

    run(home, &["config", "/no/such/ssh_config"], "", false);
    let output = run(home, &["config", "--reset"], "", true);
    assert!(output.contains("reset"));
    let saved = fs::read_to_string(home.join(".servers/config.toml")).unwrap();
    assert!(!saved.contains("[ssh]"));
    let output = run(home, &["list"], "", true);
    assert!(output.contains("no hosts in ~/.ssh/config"));
    run(home, &["config", "--unknown"], "", false);
}

#[test]
fn installer_refreshes_skills_with_the_installed_binary() {
    let dir = fixture();
    let home = dir.path();
    // Exercise the Linux installer with the locally built binary on any Unix.
    let uname = home.join("bin/uname");
    fs::write(
        &uname,
        "#!/bin/sh\ncase $1 in -s) echo Linux;; -m) echo x86_64;; esac\n",
    )
    .unwrap();
    fs::set_permissions(uname, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(home.join(".claude")).unwrap();
    let install = || {
        let out = isolated(Path::new("sh"), home)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh"))
            .env("SHELL", "/bin/bash")
            .env("INSTALL_DIR", home.join("installed bin"))
            .env("BINARY_PATH", env!("CARGO_BIN_EXE_servers"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    home.join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let skill = include_str!("../skills/servers/SKILL.md");
    let file = home.join(".claude/skills/servers/SKILL.md");
    install();
    assert_eq!(fs::read_to_string(&file).unwrap(), skill);
    fs::write(&file, skill.replace("servers list", "old command")).unwrap();
    install();
    assert_eq!(fs::read_to_string(file).unwrap(), skill);
}

#[test]
fn update_command_downloads_verifies_and_replaces_the_binary() {
    use sha2::{Digest, Sha256};

    let dir = fixture();
    let home = dir.path();
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        let out = run_cli(home, home, &["update"], "");
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("no prebuilt release"));
        assert!(!home.join(".agents").exists());
        return;
    }
    let release = home.join("release");
    fs::create_dir(&release).unwrap();
    let curl = home.join("bin/curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
out=""
url=""
while [ $# -gt 0 ]; do
    case "$1" in
        -o) out="$2"; shift 2 ;;
        --retry) shift 2 ;;
        -*) shift ;;
        *) url="$1"; shift ;;
    esac
done
printf '%s\n' "$url" >> "$HOME/urls"
cp "$HOME/release/${url##*/}" "$out"
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();

    let installed = home.join("installed/servers");
    fs::create_dir(installed.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_servers"), &installed).unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();

    let write_release = |bytes: &[u8], good_sum: bool| {
        fs::write(release.join("servers-linux-x86_64"), bytes).unwrap();
        let digest = Sha256::digest(bytes);
        let sum: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
        let sum = if good_sum { sum } else { "0".repeat(64) };
        fs::write(
            release.join("SHA256SUMS"),
            format!(
                "{}  install.sh\n{}  servers-linux-x86_64\n",
                "1".repeat(64),
                sum
            ),
        )
        .unwrap();
    };
    let update = |args: &[&str]| {
        isolated(&installed, home)
            .args(args)
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(home.join("bin"))
                        .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                )
                .unwrap(),
            )
            .output()
            .unwrap()
    };

    let first = b"#!/bin/sh\nset -eu\ntest \"$*\" = 'agents --install-skill'\necho updated > \"$HOME/ran-new-release\"\n".as_slice();
    write_release(first, true);
    let out = update(&["update"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&installed).unwrap(), first);
    assert!(home.join("ran-new-release").is_file());
    let urls = fs::read_to_string(home.join("urls")).unwrap();
    assert!(urls.contains("/releases/latest/download/servers-linux-x86_64"));
    assert!(urls.contains("/releases/latest/download/SHA256SUMS"));

    // Restore the real CLI so the next update can run; the installed file was
    // replaced by the fixture above.
    let restore = || {
        fs::copy(env!("CARGO_BIN_EXE_servers"), &installed).unwrap();
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();
    };
    restore();
    let second = fs::read(&installed).unwrap();
    write_release(&second, true);
    let skill = include_str!("../skills/servers/SKILL.md");
    let file = home.join(".claude/skills/servers/SKILL.md");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, skill.replace("servers list", "old command")).unwrap();
    fs::write(home.join("urls"), "").unwrap();
    let out = update(&["update", "0.9.0"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&installed).unwrap(), second);
    assert_eq!(fs::read_to_string(&file).unwrap(), skill);
    assert_eq!(
        fs::read_to_string(home.join(".agents/skills/servers/SKILL.md")).unwrap(),
        skill
    );
    let urls = fs::read_to_string(home.join("urls")).unwrap();
    assert!(urls.contains("/releases/download/v0.9.0/servers-linux-x86_64"));
    assert!(urls.contains("/releases/download/v0.9.0/SHA256SUMS"));

    let original = fs::read(&installed).unwrap();
    fs::remove_file(home.join("ran-new-release")).unwrap();
    fs::remove_file(home.join(".agents/skills/servers/SKILL.md")).unwrap();
    write_release(first, false);
    let out = update(&["update"]);
    assert!(!out.status.success());
    assert_eq!(fs::read(&installed).unwrap(), original);
    assert!(!home.join("ran-new-release").exists());
    assert!(!home.join(".agents/skills/servers/SKILL.md").exists());
    assert!(!update(&["update", "1", "extra"]).status.success());
}

#[test]
fn update_accepts_an_alternate_login_file_only_for_the_same_destination() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    let path = home.join(".ssh/config");
    let config = "Host demo\n  User me\n  HostName example.test\n  Port 2222";
    fs::write(&path, config).unwrap();
    fs::write(
        home.join("mismatch"),
        "Host demo\n  HostName elsewhere.test\n",
    )
    .unwrap();
    fs::write(home.join("login file"), config).unwrap();
    let args = &["demo", "update", "--hashed=quantum"];
    run(home, args, "C\nmismatch\n", false);
    assert_eq!(fs::read_to_string(&path).unwrap(), config);
    let calls = fs::read_to_string(home.join("calls")).unwrap();
    assert!(!calls.contains("authorized_keys"));
    let output = run(home, args, "C\n~/login file\n", true);
    let secret = output.split_once("Post-quantum key: ").unwrap().1.trim();
    assert!(fs::read_to_string(home.join("calls"))
        .unwrap()
        .contains("login file -n"));
    let updated = fs::read_to_string(&path).unwrap();
    assert!(updated.starts_with(config));
    assert!(updated.contains("\n    IdentityFile ~/.servers/keys/"));
    run(home, &["demo"], secret, true);
}
