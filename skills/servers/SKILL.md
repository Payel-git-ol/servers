---
name: servers
description: Use the servers CLI to find SSH aliases, run remote commands, deploy a project from .csd.toml or .csd.nix, transfer files, or manage remote agent sessions and local mirrors.
---

<!-- Managed by Payel-git-ol/servers -->
# Working with `servers`

Use the installed `servers` CLI for SSH and file transfers. Leave the CLI
installed as provided. Use the host alias the user requested to avoid the
interactive picker. `servers help` lists the available commands.

## Hosts

```sh
servers config               # active SSH config (default ~/.ssh/config)
servers list                 # aliases, users and addresses from that config
```

- Do not edit SSH configuration, keys or secrets by hand. Use `servers add`,
  `servers remove <alias>`, `servers rename <old> <new>` or `servers edit` only
  when the user asks for a host change.
- If the alias you need is not listed, stop and ask the user. Never invent a
  host address or credentials.
- Protected hosts may ask for a one-time secret when a command starts. Do not
  save, log or repeat that secret.

## Run commands on a server

```sh
servers <alias> "<command>"  # run one command over SSH and return its output
servers <alias>              # interactive shell (only when the user will type)
```

Prefer `servers <alias> "<command>"` for checks and automation. The command
runs in the remote user's home directory. `servers test` checks connectivity to
every configured host.

## Deploy this project

Deploy only when the user requests it. Find the nearest `*.csd.toml` or
`*.csd.nix` from the current directory up to the Git root. Outside Git, check
only the current directory. Read the config and any scripts it names first.
`servers init` creates a starter `deploy.csd.toml` for a new project.

`path` selects an existing remote directory (relative paths start at home).
`commands` can name a single local Bash or Nix file, or list remote commands,
local scripts and inline Nix expressions. Nix evaluates locally. Local scripts
must stay inside the config directory. The CLI streams steps to the host
without uploading the checkout.

```sh
servers <alias> deploy       # deploy directly to the requested host
servers deploy               # interactive host picker (avoid in automation)
```

A failed step stops deployment. Report the failure before trying again.
Keep server names, addresses, passwords and keys out of the project config.

## Transfer files

```sh
servers <alias> send <local-path> [in <remote-dest>]   # upload
servers <alias> get <remote-path> [in <local-dest>]    # download
```

Without `in <dest>`, uploads go to the remote home directory and downloads land
in the current local directory.

## Agents on the server

Agents run in the server's own environment. With `tmux` or `screen` they
survive a dropped connection. Running the same command reattaches.

```sh
servers agents                              # configured agent names
servers <alias> <agent> [path]              # run/attach in <path> on the server
servers <alias> <agent> [path] --detach     # start detached
servers <alias> sessions                    # agents still running there
servers <alias> <agent> --mirror [path]     # local agent on a synced copy
servers <alias> sync|push|pull [path]       # mirror sync controls
servers ws                                  # local mirror workspaces
```

Use `--detach` when you start an agent from automation. Agent names come from
`~/.servers/config.toml`. The agent binary must
already be installed on the server, or use `--mirror` for a local copy. In
`--mirror` mode the workspace is kept under `~/.servers/ws/<alias>/<path>` and
synced both ways while the agent runs. Ask before forcing a push or pull
because it can overwrite changes on the other side.
