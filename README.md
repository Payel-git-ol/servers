# servers

A tiny Rust CLI for the servers you already have in `~/.ssh/config` — and for
**opening a local AI agent inside a directory on a remote server**, keeping that
work alive when the tunnel drops.

- one ~600 KB static executable, no runtime, no PowerShell
- **100% compatible with plain ssh**: it reads your existing `~/.ssh/config`
  and every connection is literally `ssh <alias>`
- keys, passwords, ports, `ProxyJump`, `Include`, agent forwarding, everything
  else in your ssh setup keeps working, because ssh itself does the work
- agents (`opencode`, `freebuff`, `claude`, `codex`, …) run **on your machine**,
  in a two-way synced mirror of a server directory

```bash
servers                          # pick a server and connect
servers lion                     # connect
servers lion "docker ps"         # run one command there
servers lion opencode            # run opencode locally, on lion's home directory
servers lion opencode "workspaces/pay3flow"
```

---

## Install

Download `servers.exe` from the [releases page](../../releases) and put it
somewhere on `PATH`:

```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\bin" | Out-Null
Move-Item .\servers.exe "$env:USERPROFILE\bin\servers.exe"
```

If your PowerShell profile defines its own `servers` wrapper, remove it so the
executable takes over:

```powershell
notepad $PROFILE
```

Build from source instead (Rust 1.75+):

```bash
cargo build --release --bin servers
# -> target/release/servers.exe
```

The release profile is tuned for a small, self-contained binary: `opt-level = "z"`,
LTO, one codegen unit, `panic = "abort"`, symbols stripped. Tests live in
`#[cfg(test)]` blocks, so they are **never compiled into the release binary**
(`cargo build --release` does not even build test targets).

Requirements at runtime: `ssh` and `scp` on `PATH` (Windows 10+ ships OpenSSH).
`sshpass` is only needed for `servers add`.

---

## servers vs plain ssh, side by side

`servers` is not a replacement for ssh — it runs it. The gain is everything you
type *around* the connection: addresses, users, ports, keys, password prompts and
file paths.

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
password (used once, to install your key): ****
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
password (used once, to install your key): ********
installing key on root@195.211.98.193 ...
ok: added '193' to ~/.ssh/config — try: ssh 193

# ... so today and every day after:
$ servers 193
root@195.211.98.193:~#            # no password prompt
```

Already have keys? Nothing to do — `servers` runs plain ssh, so every
`IdentityFile`, `ssh-agent` key, `ProxyJump` and `Match` rule in your config is
used as-is. The password typed during `servers add` is never stored: it is used
for a single `ssh` call that appends your public key, nothing else.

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

Moving a whole tree is the one thing the one-shot `send`/`get` does not do: use
an agent workspace (`servers 193 opencode "var/www/app"` — everything under it
syncs both ways), or plain `scp -r`, which of course still works.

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

### 5. The part ssh cannot do at all

```console
$ servers 193 opencode "workspaces/pay3flow"
agent: opencode on 193
remote: ~/workspaces/pay3flow
local:  C:\Users\pasaz\.servers\ws\193\workspaces\pay3flow
synced: up 0 down 118 removed 0 conflicts 0 (118 files)
```

The agent runs as a local process in your terminal, on a two-way synced mirror of
`~/workspaces/pay3flow`. A dropped connection only pauses syncing: the agent
keeps running, files are already on your disk, and the work goes up when the link
returns. There is no ssh session to lose.

### At a glance

| Task | plain ssh | servers |
| --- | --- | --- |
| Connect | `ssh root@195.211.98.193` | `servers 193` |
| First-time setup | edit config, `ssh-copy-id`, type the password | `servers add` (one password prompt, key installed) |
| Pick a host you forgot | `grep -i '^host ' ~/.ssh/config` | `servers` (filter menu) / `servers list` |
| Upload | `scp ./a.png root@195.211.98.193:/var/www/` | `servers 193 send ./a.png in /var/www` |
| Download | `scp root@195.211.98.193:/var/log/x.log .` | `servers 193 get /var/log/x.log` |
| One command | `ssh root@195.211.98.193 "docker ps"` | `servers 193 "docker ps"` |
| Rename / remove host | hand-edit the file | `servers rename`, `servers remove` |
| Are hosts up? | hand-written loop | `servers test` |
| AI agent on server files | ssh in, lose it when the link blips | `servers 193 opencode "path"` |
| Anything exotic | `ssh -o …` | `servers 193` opens the same real ssh |

### 100% ssh compatibility

`servers` does not implement ssh. It parses `~/.ssh/config` **only to show you a
list**, and then runs the real `ssh` / `scp` binaries with your alias. Therefore:

- every option in your config is honoured — `HostName`, `User`, `Port`,
  `IdentityFile`, `ProxyJump`, `ProxyCommand`, `Include`, `Match`, `LocalForward`,
  `ServerAliveInterval`, `ControlMaster`, …
- `~/.ssh/config` remains the single source of truth; nothing is duplicated into
  another format and nothing is written anywhere else
- `servers add` appends a normal `Host` block, exactly what you would have typed
- host keys, `known_hosts`, agent forwarding and `ssh-agent` behave identically to
  typing `ssh lion` yourself
- anything `servers` cannot express is still one command away: `servers lion` opens
  a real interactive shell

### Passwords and private keys

- **Private keys**: point a host at any key with `IdentityFile`, or rely on
  `ssh-agent` — `servers` passes the host straight to ssh, so the usual rules
  apply. The `~/.ssh/lefine` key is generated and reused by `servers add`.
- **Passwords**: `servers add` asks for the password **once** (no echo, never
  stored, never written to disk), uses it to append your public key to
  `~/.ssh/authorized_keys`, and from then on you connect with the key. Password
  authentication itself still works in a plain `servers lion` session, because
  that is ssh asking, not `servers`.
- **Multiple keys / accounts**: keep one `Host` block per account, each with its
  own `User` and `IdentityFile` — the menu shows `user@host` so you can tell them
  apart. Nothing is shared or auto-guessed.

---

## Agents: a local agent on a server directory

```bash
servers lion opencode                        # ~ on lion
servers lion opencode "workspaces/pay3flow"  # ~/workspaces/pay3flow on lion
servers lion freebuff "/var/www/app"         # absolute path also works
```

What happens:

1. `servers` maps the server directory to a local mirror:
   `~/.servers/ws/<host>/<path>` (`_root` for a bare host).
2. A **pull** runs first, so the agent starts with the server's files.
3. The agent binary — installed on *your* machine, resolved from `PATH` — is
   started with the mirror as its working directory, with your terminal attached.
4. While it runs, a background supervisor syncs **both ways** every few seconds:
   the agent's edits, new files and deletions go up; anything changed on the
   server comes down.
5. On exit a final sync runs (with retries). If the link is still down, nothing is
   lost: the work stays in the mirror, and `servers lion sync <path>` pushes it
   when the network is back.

Why a mirror instead of a network filesystem? A mounted remote FS blocks every
`read()` the moment the connection stalls — the same failure you already know from
ssh. Here the agent only ever touches the local disk, so a dropped Wi-Fi link
pauses syncing instead of freezing or killing the session. Photos, PDFs and any
other file you drop into the chat/workspace are just files in the mirror, and they
reach the server on the next pass.

### Sync rules

- only regular files (symlinks are skipped, as `find -type f` does)
- unchanged files cost nothing; change detection uses size + mtime per side
- **conflicts** (both sides edited the same file between two passes) resolve in
  favour of the local copy — the agent's work is never discarded — and the server
  version is kept next to it as `name.remote-<timestamp>`
- deletions propagate only when the other side did not change the file in the
  meantime; otherwise the file is restored from the side that still has it
- `exclude` keeps heavy folders out (`node_modules`, `target`, `.venv`, …)
- `servers lion push` uploads the whole local copy, `servers lion pull`
  downloads the whole server copy, `servers lion sync` does the normal merge pass

### Configuration — `~/.servers/config.toml`

Created on first run.

```toml
[sync]
interval = 5   # seconds between sync passes while an agent is open
exclude  = ["node_modules", ".venv", "__pycache__", "target", ".next", "dist", ".cache", "*.pyc"]

[agents.opencode]
cmd = "opencode"

[agents.freebuff]
cmd = "freebuff"

# any local CLI agent works:
[agents.claude]
cmd  = "claude"
args = ["--model", "opus"]
env  = { FOO = "bar" }   # extra environment for the agent process
```

`servers agents` shows every configured agent and whether it is installed.

Local state lives entirely under `~/.servers`:

```
~/.servers/
├── config.toml            agents + sync settings
├── ws/<host>/<path>/      local mirrors (your files)
├── state/<host>__<path>__<hash>.json   sync snapshots
└── logs/<host>.log        what synced, and why a pass failed
```

---

## Commands

```text
servers                                  pick a server and connect
servers list                             list configured servers
servers add                              add a server (installs your key)
servers remove <alias>                   drop it from ~/.ssh/config
servers rename <old> <new>               rename an alias
servers edit                             open ~/.ssh/config in your editor
servers test                             check every server

servers <alias>                          connect
servers <alias> "<cmd>"                  run a command there
servers send <path> [in <dest>]          upload (pick a server)
servers <alias> send <path> [in <dest>]  upload
servers get <path> [in <dest>]           download (pick a server)
servers <alias> get <path> [in <dest>]   download

servers <alias> <agent> [path]           open a local agent on a server directory
servers <alias> sync [path]              sync now
servers <alias> push [path]              force upload the local copy
servers <alias> pull [path]              force download the server copy
servers agents                           list configured agents
servers ws                               list local workspaces and last sync
servers help                             this list
```

A single word after the alias is treated as an agent if it is configured,
otherwise as a command to run over ssh — so `servers lion ls` still means
`ssh lion ls`.

---

## Notes and limits

- `servers add` needs `sshpass` for the one-time key install (it is on PATH on
  this machine); everything afterwards needs nothing but ssh.
- files only: directories are created as needed, permissions on upload reuse the
  server file's mode when it already exists, otherwise `0644`
- hardlinks, device files and special files are ignored
- a file larger than the free space in `~/.servers/ws` will fail its download
- the menu needs a terminal; when stdin is not a TTY you get a numbered prompt
