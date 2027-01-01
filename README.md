# servers

A tiny Rust CLI for the hosts you already have in `~/.ssh/config` — and for
**running an AI agent in the server's own environment** without a terminal
session that dies when the network blinks.

- one executable, no runtime
- uses OpenSSH and your existing `~/.ssh/config` aliases
- optional [encrypted SSH keys](#protect-a-key-with-ml-kem) with a separate secret for each host
- the agent runs **on the server** — on the server's files, with the server's
  tools, nothing copied to your machine
- it lives inside `tmux`/`screen` there, so a dropped tunnel only detaches the
  view: run the same command again and you are back in the same session

```bash
servers                        # pick a server and connect
servers lion                   # connect
servers lion "docker ps"       # run one command there
servers init                   # create a deployment config and project skill
servers deploy                 # pick a host for *.csd.toml or *.csd.nix
servers lion deploy            # deploy directly to lion
servers lion opencode          # opencode in ~ on lion
servers lion opencode "workspaces/pay3flow"
```

---

## Install

### Nix (x86-64 and ARM64 Linux, Apple silicon macOS)

From the repository checkout, install into your user profile or run once:

```sh
nix profile add .#servers
nix run . -- --help
```

The package builds from `Cargo.lock` and includes OpenSSH as a runtime dependency.

### Windows (PowerShell)

The installer downloads `servers.exe`, verifies its SHA-256 checksum, places it
in `%LOCALAPPDATA%\Programs\servers\servers.exe`, and adds that directory to
your **user** `PATH`:

```powershell
irm https://github.com/Payel-git-ol/servers/releases/latest/download/install.ps1 | iex
```

Or download `install.ps1` and run it with options:

```powershell
.\install.ps1 -Version v0.10.0 -InstallDir "$env:LOCALAPPDATA\Programs\servers"
```

If your PowerShell profile defines its own `servers` wrapper, remove it so the
executable takes over:

```powershell
notepad $PROFILE
```

### Linux / WSL

```sh
curl -fsSL https://github.com/Payel-git-ol/servers/releases/latest/download/install.sh | sh
```

The installer downloads `servers-linux-x86_64`, verifies `SHA256SUMS`, installs
it as `~/.local/bin/servers`, and adds that directory to your shell profile
(`~/.bashrc`, `~/.profile`, `~/.zshrc`, or the fish config). Override
`INSTALL_DIR` or `VERSION` if needed:

```sh
curl -fsSL https://github.com/Payel-git-ol/servers/releases/latest/download/install.sh \
  | INSTALL_DIR="$HOME/bin" VERSION=v0.10.0 sh
```

### Update

On x86-64 Linux and Windows, `servers` can install a verified release and its
[agent skill](#agent-skill).

```sh
servers update             # install the latest release
servers update 0.10.0       # or a specific version (v0.10.0 also works)
```

The command downloads the binary and `SHA256SUMS` from GitHub, checks the
checksum, and replaces the current executable. The new executable then installs
its own skill. An invalid checksum leaves both unchanged. The updater needs
`curl` or `wget` on `PATH`. For Nix installations, upgrade through Nix.

### Agent skill

The [servers skill](skills/servers/SKILL.md) teaches coding agents to use your
SSH aliases, run commands, deploy a project and transfer files. Both installers
and every `servers update` refresh it for the current user, without starting any
agents or contacting your servers.

- `~/.agents/skills/servers/SKILL.md` is the shared copy for agents such as
  Freebuff, Codex and OpenCode.
- The CLI also looks for agent configuration directories and commands on
  `PATH`. For example, it writes `skills/servers/SKILL.md` under `~/.claude`,
  `~/.codex`, `~/.config/opencode`, `~/.cursor` and `~/.gemini` when detected.
  It respects absolute paths in `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
  `OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME`.
- For other agents, set `SERVERS_SKILL_DIRS` to additional absolute skills
  directories, separated like `PATH` (`:` on Unix or `;` on Windows).

Run `servers agents --install-skill` to refresh the copies offline, for example
after adding an agent. For manual downloads, Nix and upgrades from v0.9.0,
the first ordinary command (such as `servers help`) also installs a missing or
outdated shared skill. `servers init` only writes to the project.

Updates replace managed global copies and leave project files alone. If a
different skill already owns the same name, the CLI reports its path and
continues with other agents. Move the conflicting skill before retrying.

### Manual download

Release assets: `servers.exe` (Windows) and `servers-linux-x86_64` (Linux).
Put the binary on `PATH` yourself if you prefer not to run an installer.

### Build from source

Rust 1.89+:

```bash
cargo build --release --bin servers
# -> target/release/servers.exe (Windows) or target/release/servers (Linux)
```

The release profile is tuned for a small, self-contained binary: `opt-level = "z"`,
LTO, one codegen unit, `panic = "abort"`, symbols stripped. Tests are
`#[cfg(test)]`, so they are never compiled into the release binary
(`cargo build --release` does not even build test targets).

Runtime requirements:

- `ssh` and `scp` on your machine (Windows 10+ ships OpenSSH)
- [deployments](#deploy-a-project) that use Nix need `nix-instantiate` on your
  machine. Bash script steps need `bash` and `/dev/fd` on the server
- `sshpass` is optional for a password-based setup. Without it, OpenSSH asks
  `servers` for the password through `SSH_ASKPASS` (needs
  `SSH_ASKPASS_REQUIRE=force`, available in Windows OpenSSH and OpenSSH 8.4+)
- `tmux` or `screen` on the server for agent sessions (everything else works
  without them; the tool says so when a session cannot be made durable)

The **agent itself must be installed on the server** — that is the point: it runs
there, in that environment, with that filesystem.

---

## servers vs plain ssh, side by side

`servers` is not a replacement for ssh — it runs it. The gain is everything you
type *around* the connection: addresses, users, ports, keys, password prompts,
file paths, and a durable place for an agent to live.

### 1. An address you can actually remember

```console
# plain ssh: the whole address, every single time
$ ssh root@195.211.98.193
$ ssh root@185.105.88.174 "docker ps"
$ scp ./report.pdf root@195.211.98.193:/var/www/app/
```

```console
# servers: set the host up once ...
$ servers add
server (user@host): root@195.211.98.193
Select the type of secret for this SSH server: config or password (enter C/P): P
password (used once): ****
installing key on root@195.211.98.193 ...
ok: added '193' to ~/.ssh/config — try: ssh 193

# ... then type two or three characters instead of an IP
$ servers 193
root@195.211.98.193:~#

$ servers 193 "docker ps"
$ servers 193 send ./report.pdf in /var/www/app
```

The alias is the last octet of the address (`195.211.98.193` -> `193`); a
hostname gives its first label (`lefine.pro` -> `lefine`). Anything else:
`servers rename 193 prod-db`. Because a normal `Host` block is written to
`~/.ssh/config`, `ssh 193` and `ssh prod-db` work exactly the same way — same
file, same ssh, fewer keystrokes.

Forgot the alias? `servers` with no arguments lists every host and lets you type
`193` or any part of the IP to filter, arrows and enter to connect. Or:

```console
$ servers list
configured servers:
-------------------
  lefine             root@185.105.88.174
  193                root@195.211.98.193
  lion               lion@164.5.250.41
```

#### Reconnecting after a dropped login

If OpenSSH exits with code 255 (for example, after a connection reset),
`servers 193` and the host picker reconnect to the same alias after 1, 2 and
4 seconds, up to three retries per invocation. Press **Ctrl+C** during the
delay to stop. OpenSSH can also return 255 for login or configuration
errors. Its messages stay visible, and `SERVERS_TRACE=1` shows the exit
status of each attempt.

A reconnect opens a fresh shell. Use `tmux` or `screen` on the server to
keep work running across disconnects. Protected aliases unlock once.
Logging out normally ends the session. Explicit commands such as
`servers 193 "docker ps"`, transfers and deployments are never replayed.

### 2. Password: type it once, not every time

```console
# plain ssh, when no key is set up yet
$ ssh root@195.211.98.193
root@195.211.98.193's password: ********
# ... and again tomorrow, and again after every dropped connection
```

```console
# servers: `servers add` installs your public key once ...
$ servers add
server (user@host): root@195.211.98.193
Select the type of secret for this SSH server: config or password (enter C/P): P
password (used once): ********
installing key on root@195.211.98.193 ...
ok: added '193' to ~/.ssh/config — try: ssh 193

# ... so today and every day after:
$ servers 193
root@195.211.98.193:~#            # no password prompt
```

Already have ordinary aliases? `servers` runs plain ssh, so every
`IdentityFile`, `ssh-agent` key, `ProxyJump` and `Match` rule in your config is
used as-is. The password typed during `servers add` is never stored: it is used
for a single `ssh` call that appends your public key, nothing else.

#### Use a file instead of a password

Both add modes accept an **existing file** as the one-time secret. At the
`Select the type of secret` prompt, enter `C` for an SSH config or private key,
or `P` for a password. A file path is shown while you type; only the password
is masked. Enter a trusted OpenSSH configuration file (used with `ssh -F`) or a
private key (used with `ssh -i`). Relative paths, `~/` and spaces work without
shell quotes. For a config file, enter `user@alias` to select one of its hosts.
OpenSSH resolves the hostname and port for the new entry. Other settings in
that file apply to installation only. Keep any required proxy rules in your
normal `~/.ssh/config`. A missing file or an empty answer is an error.

#### Protect a key with ML-KEM

Run setup from a trusted terminal without recording its output.

```console
$ servers add --hashed=quantum
server (user@host): deploy@prod.example.org
Select the type of secret for this SSH server: config or password (enter C/P): P
password (used once): ************
installing key on deploy@prod.example.org ...
ok: added 'prod' to ~/.ssh/config — try: servers prod
ML-KEM-1024 + AES-256-GCM encrypted key: /home/me/.servers/keys/key-….pq
Keep this secret off the server. It will only be shown once.
Post-quantum key: <generated secret>

$ servers prod
prod — Post-quantum key: ************
```

Keep the generated secret separately, off the machine that holds the
encrypted file. You need **both** to connect. If you lose either, use a
separate recovery login to install a new key. Each protected add creates
a new Ed25519 key and installs only its public half. It leaves existing
keys and login methods in place. After testing the new login, revoke old
or exposed credentials on the destination, including any key used for setup.
Adding a protected key alone cannot undo a compromise.

The `ml-kem` crate encapsulates a fresh AES key with ML-KEM-1024. The
generated 256-bit secret reconstructs the decapsulation key. AES-256-GCM
authenticates the SSH private seed and the `user@hostname` it belongs to.
You can rename the alias. Changing the user or hostname requires new setup.
`servers remove` removes the alias only. The encrypted file stays in
`~/.servers/keys`.

Use `servers <alias>` for protected entries. Plain `ssh` cannot unlock the
encrypted file. Shells, commands, transfers, agents and sync prompt once per
invocation. `servers test` prompts for each protected host. An incorrect
secret or damaged file stops that connection before OpenSSH starts.

This protects **key storage**. OpenSSH still negotiates the transport and
authenticates with Ed25519. A machine compromised while you type the secret
or use the key could capture either. On Linux the unlocked identity is in
an anonymous memory file accessed via `/proc`. Other systems (or a Linux
build with `--features portable`) use an encrypted temporary OpenSSH key in
`~/.ssh`. The SSH child receives a separate random password for this copy in
its environment and uses `SSH_ASKPASS` to read it. This requires OpenSSH
with `SSH_ASKPASS_REQUIRE=force` support. The temporary file is removed when
the command returns. Protected operations disable agent use, forwarding
and connection sharing.

#### Protect an existing alias

Use the same protection for a host you added earlier or listed directly in
`~/.ssh/config`. Keep a recovery login available and use a trusted terminal.

```console
$ servers 193 update --hashed=quantum
Select the type of secret for this SSH server: config or password (enter C/P, Enter for current SSH login):
installing key on 193 ...
ok: updated '193' in ~/.ssh/config — try: servers 193
ML-KEM-1024 + AES-256-GCM encrypted key: /home/me/.servers/keys/key-….pq
Keep this secret off the server. It will only be shown once.
Post-quantum key: <generated secret>
```

Press Enter to use the current SSH login, including a configured key, agent
or OpenSSH password prompt. Enter `P` for a one-time password (requires
`sshpass`), or `C` for a private key path or trusted SSH config, as during
setup. An alternate config must resolve the alias to the same user, hostname
and port.

The CLI installs a fresh public key, then replaces the alias's `IdentityFile`
entries with one encrypted identity. It keeps the other SSH settings and
leaves the old config in place if installation fails. Repeating the update
on an already protected host is an error. The password and setup files are
never copied into the encrypted identity. **Save the new secret separately**
and test `servers 193 uptime`. Other hosts may share the old key, so the CLI
leaves key files and existing server logins alone. Revoke obsolete access on
the server after testing.

### 3. Moving files

```console
# plain ssh / scp: full address, full remote path, and every ssh flag
$ scp ./report.pdf root@195.211.98.193:/var/www/app/
$ scp root@195.211.98.193:/var/log/nginx/error.log .
$ scp -P 2222 -i ~/.ssh/other_key ./db.sql deploy@10.0.0.7:/srv/
```

```console
# servers
$ servers 193 send ./report.pdf in /var/www/app
uploading 'report.pdf' to 193:/var/www/app
done: 193:/var/www/app/report.pdf

$ servers 193 get /var/log/nginx/error.log
downloading '/var/log/nginx/error.log' from 193 ...
done: C:\Users\pasaz\Projects

$ servers 193 get /var/log/nginx/error.log in D:\cases   # straight into a folder
```

Don't feel like typing the host either? Leave it out and pick from the menu:

```console
$ servers send ./screenshot.png
upload to which server?
type to filter · arrows to move · enter to select
> 193                root@195.211.98.193
  lion               lion@164.5.250.41
```

`in <dest>` is optional: uploads land in `~/`, downloads in the current folder.
Port, key and proxy come from the host's own `Host` block, so nothing extra to
pass.

This is also how a file you just saved gets to an agent that is running on the
server: `servers lion send ./photo.png in workspaces/pay3flow/uploads` and the
agent sees it immediately, in place, because it is working on that directory.

### 4. Housekeeping and health

```console
# plain ssh: edit the config by hand, loop over hosts yourself
$ vim ~/.ssh/config
$ for h in $(grep -i '^host ' ~/.ssh/config | awk '{print $2}'); do
>   ssh -o ConnectTimeout=5 -o BatchMode=yes $h true && echo "$h up" || echo "$h down"
> done
```

```console
# servers
$ servers rename 193 prod-db        # ok: '193' -> 'prod-db'
$ servers remove savva              # ok: removed 'savva'
$ servers edit                      # opens that same ~/.ssh/config
$ servers test
testing servers...
  lefine             online
  dorian             offline
  193                online
```

### 5. An agent that lives on the server

```console
$ servers lion opencode "workspaces/pay3flow"
agent: opencode on lion (running on the server)
dir:     ~/workspaces/pay3flow
session: servers-opencode-4eaf228a
if the connection drops, run the same command again — the session is still there
```

`ssh lion` + `tmux new -A -s …` by hand can do the same thing — but it is four
typing mistakes long: remembering the address, the directory, that tmux is
needed at all, and the session name. `servers` derives all of it: the alias from
your config, the directory from the argument, the session name from agent + path
so that **the same command reattaches to the same session**.

### At a glance

| Task | plain ssh | servers |
| --- | --- | --- |
| Connect | `ssh root@195.211.98.193` | `servers 193` |
| First-time setup | edit config, `ssh-copy-id`, type the password | `servers add` (one password prompt, key installed) |
| Pick a host you forgot | `grep -i '^host ' ~/.ssh/config` | `servers` (filter menu) / `servers list` |
| Upload | `scp ./a.png root@195.211.98.193:/var/www/` | `servers 193 send ./a.png in /var/www` |
| Download | `scp root@195.211.98.193:/var/log/x.log .` | `servers 193 get /var/log/x.log` |
| One command | `ssh root@195.211.98.193 "docker ps"` | `servers 193 "docker ps"` |
| Project deployment | `ssh`, `cd`, run the deployment steps | `servers deploy` or `servers 193 deploy` |
| Rename / remove host | hand-edit the file | `servers rename`, `servers remove` |
| Are hosts up? | hand-written loop | `servers test` |
| Agent on server files, survives drops | `ssh`, `cd`, `tmux new -A -s …`, remember the name | `servers 193 opencode "path"` |
| Anything exotic | `ssh -o …` | `servers 193` opens the same real ssh |

---

## Deploy a project

### Start with `servers init`

Run `servers init` in a project directory. It creates three files.

- `deploy.csd.toml` - a starter deployment config with `path = "workspaces/app"`
  and `commands` that pull the remote checkout and run `bash ./deploy.sh`.
  Edit both for your project.
- `.agents/skills/servers/SKILL.md` contains the bundled [agent skill](#agent-skill).
- `AGENTS_SERVERS.md` contains only a relative link to that file. Commit both
  files to share the instructions with teammates.

If any of the three files already exists, `servers init` fails without
overwriting it or creating the others.

```console
$ servers init
ok: created deploy.csd.toml
ok: created AGENTS_SERVERS.md
ok: created .agents/skills/servers/SKILL.md
edit deploy.csd.toml, then run `servers deploy` or `servers <alias> deploy`
```

### Deployment config

Put a file ending in `.csd.toml` in your project. Set `path` to the working
directory on the server and `commands` to the path of **one local deployment
file**. Choose either Bash or Nix.

**[Bash example](examples/deploy-files/bash)** — put `deploy.sh` next to
`release.csd.toml`. This works without Nix.

```toml
path = "workspaces/app"
commands = "deploy.sh"
```

**[Nix example](examples/deploy-files/nix)** — use `deploy.nix` as the only
deployment file. Nix evaluates it locally to produce a Bash script.

```toml
path = "workspaces/app"
commands = "deploy.nix"
```

Each example independently checks the server's existing
`~/workspaces/app/dist/index.html`, publishes it to `public/index.html`
and verifies the copy. The script runs on the server without a separate
upload or executable bit. If the file is missing, `servers` exits before
opening SSH.

Choose the destination at the terminal. The project file contains no server
name or credentials.

```console
$ servers deploy
deploy to which server?
type to filter · arrows to move · enter to select
> 193                root@195.211.98.193
  lion               lion@164.5.250.41

$ servers 193 deploy
deploy to 193...
```

The search starts in the current directory. Inside a Git checkout it walks
up to the checkout root and uses the nearest directory with a `*.csd.toml`
or [`*.csd.nix`](#write-the-whole-config-in-nix) file.
Outside Git, run from the directory containing the file. Missing, ambiguous
or invalid configs stop deployment before SSH starts.

**Review the config and referenced files before deploying a project.**
Commands run in one remote `sh -e` session under the selected account.
The directory must already exist. Relative paths and `~/` start in the
remote user's home. Absolute paths work too. A failed directory change
or step stops the deployment and returns an error. Output streams to the
terminal. A protected alias prompts once for its secret.

Local paths such as `"scripts/deploy.bash"` are relative to the config,
even when you run `servers deploy` from a subdirectory. Use a UTF-8
`.sh`, `.bash` or `.nix` file inside the config directory or a subdirectory.

### Optional command list

You can also use `commands = ["deploy.sh"]` or `commands = ["deploy.nix"]`.
For multiple steps, list file paths, remote shell commands and inline Nix
expressions in the order they should run.

```toml
path = "workspaces/app"
commands = [
    "echo 'Starting deployment'",
    "deploy.nix",
    { nix = 'let site = "public"; in "test -s ${site}/index.html"' },
]
```

In a list, a whole string matching a local script path selects that file.
Otherwise the string runs as a remote shell command. Use
`{ file = "deploy.sh" }` to fail before SSH if a required script is
missing. To run the server's copy, use
[a command like `"bash ./deploy.sh"`](examples/deploy-config.csd.toml).

Here is [deploy.nix](examples/deploy-files/nix/deploy.nix) from the Nix example.

```nix
let
  site = "public";
in ''
  test -s dist/index.html
  mkdir -p ${site}
  cp dist/index.html ${site}/index.html
  test -s ${site}/index.html
  echo "Published ${site}/index.html"
''
```

### Write the whole config in Nix

A [`release.csd.nix`](examples/deploy-nix/release.csd.nix) file evaluates
to an attribute set with the same `path` and `commands` fields. For example,
the following deploys a page using only remote shell commands.

```nix
let
  site = "public";
in {
  path = "workspaces/app";
  commands = [
    "test -s dist/index.html"
    "mkdir -p ${site}"
    "cp dist/index.html ${site}/index.html"
    "echo 'Published ${site}/index.html'"
  ];
}
```

Nix runs **locally before SSH** with `nix-instantiate` in restricted
evaluation mode. Imports can use files under the config directory.
Generating the commands requires no Nix installation on the server.
To build a derivation on a server that has Nix and a checkout, include a
remote command such as `"nix-build ./default.nix"`.

A deployment using Nix or local files streams the steps over SSH, so
steps run non-interactively. Each Bash script runs in a separate
`bash -e` process and inherits exported variables and the current remote
directory. Use `servers send` for other files.

---

## Agents: they run on the server

```bash
servers lion opencode                        # ~ on lion
servers lion opencode "workspaces/pay3flow"  # ~/workspaces/pay3flow on lion
servers lion freebuff "/var/www/app"         # absolute path also works
servers lion opencode "workspaces/app" --detach   # start it in the background
servers lion sessions                        # what is still running there
```

What happens, in order:

1. one `ssh` round trip checks three things: the directory exists, the agent
   binary is installed **on the server**, and a multiplexer is available
   (`tmux`, else `screen`)
2. the agent is started there, in that directory, inside a session named after
   the agent and the path (`servers-opencode-4eaf228a`)
3. your terminal is attached to that session

Nothing is copied, mounted or mirrored: the agent reads and writes the server's
own files, uses the server's toolchain, docker, database and so on. When the
connection drops, ssh exits but the session keeps running — the next
`servers lion opencode "workspaces/pay3flow"` attaches to the very same session,
with the agent's state, history and half-finished edits intact. `--detach` does
the same without attaching, for scripts and cron.

If the agent is not installed on the server, the tool says exactly that instead
of pretending:

```console
$ servers lion opencode
error: 'opencode' is not installed on lion
  install it on the server, then run this again
  (or add --mirror to run a local agent on a synced copy instead)
```

### `--mirror`: the other mode

Some hosts have no agent installed and no way to install one. For those,
`servers <alias> <agent> --mirror [path]` keeps a two-way synced copy of the
directory under `~/.servers/ws/<alias>/<path>`, runs the agent **locally** on it
and pushes the changes back. It works, but it is a copy: large trees take a while
to pull first, and files are duplicated on your disk. Use it deliberately, not by
accident.

Mirror rules (only in `--mirror` mode):

- regular files only; symlinks are skipped (as `find -type f` does)
- change detection uses size + mtime per side, so an edit made while offline is
  still detected on the other side
- conflicts resolve in favour of the local copy and the server version is kept
  next to it as `name.remote-<timestamp>`
- deletions propagate only when the other side did not change the file
- `servers lion sync|push|pull [path]` run a merge pass, force upload, force
  download
- `exclude` keeps heavy folders out (`node_modules`, `target`, `.venv`, …)

---

## SSH compatibility

`servers` reads `~/.ssh/config` to list aliases and identify protected keys.
Ordinary aliases use your existing OpenSSH setup.

- every option in your config is honoured — `HostName`, `User`, `Port`,
  `IdentityFile`, `ProxyJump`, `ProxyCommand`, `Include`, `Match`, `LocalForward`,
  `ServerAliveInterval`, `ControlMaster`, …
- `~/.ssh/config` remains the single source of truth; nothing is duplicated into
  another format and nothing is written anywhere else
- `servers add` appends a normal `Host` block, exactly what you would have typed
- host keys, `known_hosts`, agent forwarding and `ssh-agent` behave identically to
  typing `ssh lion` yourself
- anything `servers` cannot express is still one command away: `servers lion`
  opens a real interactive shell

### A config file somewhere else

If the hosts are in an SSH config outside `~/.ssh/config` (for example after
copying the utility to a server with its own layout), point `servers` at it:

```console
$ servers config /etc/servers/ssh/config
ok: SSH config path set to /etc/servers/ssh/config
ssh and scp commands started by servers will use this file

$ servers config                # show the active config path
ssh config: /etc/servers/ssh/config (custom)

$ servers config --reset        # go back to ~/.ssh/config
```

`servers list`, `add`, `remove`, `rename`, `edit`, `deploy`, transfers, agent
sessions and `test` all use the selected file, and every `ssh`/`scp` call gets
the matching `-F <path>` option. `servers add` appends the new `Host` block to
that file. The choice is saved in `~/.servers/config.toml` under `[ssh]`.
Set `SERVERS_SSH_CONFIG=/path/to/config` to override it for one shell (this
takes precedence over the saved path).

### Passwords and private keys

- **Private keys**: point a host at any key with `IdentityFile`, or rely on
  `ssh-agent` — `servers` passes the host straight to ssh. The `~/.ssh/lefine`
  key is generated and reused by `servers add`.
- **Passwords**: `servers add` asks once (no echo, never stored), appends your
  public key to `~/.ssh/authorized_keys`, and from then on you connect with the
  key. Password login itself still works in a plain `servers lion` session,
  because that is ssh asking, not `servers`.
- **Multiple keys / accounts**: one `Host` block per account, each with its own
  `User` and `IdentityFile`; the menu shows `user@host` so you can tell them
  apart.

---

## Configuration — `~/.servers/config.toml`

Created on first run. It describes the agents you have and, for `--mirror` mode,
how syncing behaves.

```toml
[ssh]
# optional: SSH config used instead of ~/.ssh/config (set with `servers config <path>`)
config = "/path/to/ssh_config"

[sync]
interval = 5   # seconds between sync passes (--mirror mode only)
exclude  = ["node_modules", ".venv", "__pycache__", "target", ".next", "dist", ".cache", "*.pyc"]

[agents.opencode]
cmd = "opencode"

[agents.freebuff]
cmd = "freebuff"

[agents.claude]
cmd  = "claude"
args = ["--model", "opus"]
```

`cmd` is the command line the **server** runs (the tool checks it with
`command -v` there before starting anything), `args` are appended and quoted for
the remote shell. The same names are used for `--mirror` locally, where `cmd` is
resolved from your own `PATH`.

`servers agents` shows every configured agent and whether it is installed
locally.

The CLI keeps its own state under `~/.servers`. The [agent skill](#agent-skill)
goes into each agent's discovery directory.

```
~/.servers/
├── config.toml            agents (+ mirror settings)
├── keys/key-*.pq          encrypted identities for protected hosts
├── ws/<host>/<path>/      mirrors, only if you used --mirror
├── state/<host>__<path>__<hash>.json   mirror snapshots
└── logs/<host>.log        what a mirror pass did, and why it failed
```

---

## Commands

```text
servers                                  pick a server and connect
servers list                             list configured servers
servers add                              install a key using a password or SSH file
servers add --hashed=quantum             install a new key protected with ML-KEM and AES
servers <alias> update --hashed=quantum  protect an existing login with a new key
servers config <path>                    use another SSH config file (--reset restores default)
servers update [<version>]               install a release and its agent skill (default: latest)
servers remove <alias>                   drop it from the configured SSH config
servers rename <old> <new>               rename an alias
servers edit                             open the SSH config in your editor
servers test                             check every server

servers <alias>                          connect and retry dropped SSH logins
servers <alias> "<cmd>"                  run a command there
servers init                             create deploy.csd.toml, AGENTS_SERVERS.md and the project skill
servers deploy                           deploy the project (pick a server)
servers <alias> deploy                   deploy from *.csd.toml or *.csd.nix on this server
servers send <path> [in <dest>]          upload (pick a server)
servers <alias> send <path> [in <dest>]  upload
servers get <path> [in <dest>]           download (pick a server)
servers <alias> get <path> [in <dest>]   download

servers <alias> <agent> [path]           run an agent in <path> on the server
servers <alias> <agent> [path] --detach  start it without attaching
servers <alias> <agent> --mirror [path]  run it locally on a synced copy
servers <alias> sessions                 agents still running there
servers <alias> sync|push|pull [path]    mirror mode: sync / force a direction
servers agents                           list configured agents
servers agents --install-skill           refresh the skill for local AI agents
servers ws                               list local mirrors
servers help                             this list
```

A single word after the alias is treated as an agent if it is configured,
otherwise as a command to run over ssh — so `servers lion ls` still means
`ssh lion ls`.

---

## Notes and limits

- the agent must exist on the server; `servers` never installs anything there
- `--mirror` copies files to `~/.servers/ws` — skip it if the tree is large or
  you do not want a local duplicate
- without `tmux`/`screen` on the server an agent session still runs, but it ends
  with the connection; the tool warns before that happens
- `servers add` uses `sshpass` for a password-based install when it is on
  `PATH`; otherwise it uses OpenSSH `SSH_ASKPASS`
- mirror mode is files only: directory permissions are created as needed, uploads
  reuse the server file's mode when it already exists, otherwise `0644`; hardlinks,
  device files and special files are ignored
- the menu needs a terminal; when stdin is not a TTY, `servers` falls back to a
  numbered prompt, and agent commands refuse politely unless `--detach` is given
