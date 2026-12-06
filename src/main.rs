mod agents;
mod menu;
mod sshconfig;
mod sync;
mod tarx;
mod util;
mod xfer;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use util::{dim, err, info, ok, warn};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("{} {}", err("error:"), e);
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let config = util::ssh_config_path();
    let hosts = sshconfig::load(&config);
    let aliases: Vec<&str> = hosts.iter().map(|h| h.alias.as_str()).collect();

    let Some(first) = args.first() else {
        return menu_connect(&hosts);
    };
    let rest = &args[1..];

    match first.as_str() {
        "help" | "-h" | "--help" => {
            help();
            Ok(())
        }
        "list" | "ls" => {
            list_hosts(&hosts);
            Ok(())
        }
        "add" => add_server(&config),
        "remove" | "rm" => {
            let alias = rest.first().ok_or("usage: servers remove <alias>")?;
            sshconfig::remove_host(&config, alias)?;
            println!("{} removed '{}'", ok("ok:"), alias);
            Ok(())
        }
        "rename" => {
            let old = rest.first().ok_or("usage: servers rename <old> <new>")?;
            let new = rest.get(1).ok_or("usage: servers rename <old> <new>")?;
            sshconfig::rename_host(&config, old, new)?;
            println!("{} '{}' -> '{}'", ok("ok:"), old, new);
            Ok(())
        }
        "edit" => {
            edit_config(&config);
            Ok(())
        }
        "test" => {
            test_servers(&hosts);
            Ok(())
        }
        "agents" => {
            list_agents();
            Ok(())
        }
        "ws" | "workspaces" => {
            list_workspaces(None);
            Ok(())
        }
        "send" | "upload" => {
            let path = rest.first().ok_or("usage: servers send <path> [in <dest>]")?;
            let dest = parse_dest(rest, 1);
            pick_and_transfer(&hosts, path, dest.as_deref(), true)
        }
        "get" | "download" => {
            let path = rest.first().ok_or("usage: servers get <path> [in <dest>]")?;
            let dest = parse_dest(rest, 1);
            pick_and_transfer(&hosts, path, dest.as_deref(), false)
        }
        other if aliases.contains(&other) => alias_command(other, rest),
        other if args.len() == 1 => menu_run(&hosts, other),
        other => Err(format!(
            "unknown server or command: '{}' (try `servers help`)",
            other
        )),
    }
}

fn alias_command(alias: &str, rest: &[String]) -> Result<(), String> {
    match rest.first().map(|s| s.as_str()) {
        None => ssh_connect(alias),
        Some("send") | Some("upload") => {
            let path = rest.get(1).ok_or("usage: servers <alias> send <path> [in <dest>]")?;
            let dest = parse_dest(rest, 2);
            xfer::send(alias, &util::expand_path(path), dest.as_deref())
        }
        Some("get") | Some("download") => {
            let path = rest.get(1).ok_or("usage: servers <alias> get <path> [in <dest>]")?;
            let dest = parse_dest(rest, 2);
            xfer::get(alias, path, dest.as_deref())
        }
        Some("sync") => sync_command(alias, rest.get(1), sync::Mode::Sync),
        Some("push") => sync_command(alias, rest.get(1), sync::Mode::Push),
        Some("pull") => sync_command(alias, rest.get(1), sync::Mode::Pull),
        Some("ws") | Some("workspaces") => {
            list_workspaces(Some(alias));
            Ok(())
        }
                Some("agents") => {
            list_agents();
            Ok(())
        }
        Some("sessions") => list_sessions(alias),
        Some(agent) => {
            let cfg = agents::load();
            if cfg.agents.contains_key(agent) {
                open_agent(alias, agent, cfg, &rest[1..])
            } else if rest.len() == 1 {
                ssh_run(alias, agent)
            } else {
                Err(format!(
                    "unknown agent '{}' for {} (run `servers agents`)",
                    agent, alias
                ))
            }
        }
    }
}

fn parse_dest(rest: &[String], from: usize) -> Option<String> {
    match rest.get(from).map(|s| s.as_str()) {
        Some("in") => rest.get(from + 1).cloned(),
        Some(v) => Some(v.to_string()),
        None => None,
    }
}

fn ssh_connect(alias: &str) -> Result<(), String> {
    println!("{}", info(&format!("connecting to {} ...", alias)));
    let status = Command::new("ssh")
        .arg(alias)
        .status()
        .map_err(|e| format!("ssh: {e}"))?;
    if !status.success() {
        return Err(format!("ssh {} exited with {}", alias, status));
    }
    Ok(())
}

fn ssh_run(alias: &str, command: &str) -> Result<(), String> {
    println!("{}", info(&format!("{}: {}", alias, command)));
    let status = Command::new("ssh")
        .arg("-t")
        .arg(alias)
        .arg(command)
        .status()
        .map_err(|e| format!("ssh: {e}"))?;
    if !status.success() {
        return Err(format!("ssh {} exited with {}", alias, status));
    }
    Ok(())
}

fn menu_connect(hosts: &[sshconfig::Host]) -> Result<(), String> {
    if hosts.is_empty() {
        return Err("no hosts in ~/.ssh/config (try `servers add`)".to_string());
    }
    let items = host_items(hosts);
    match menu::pick(&items, "servers — select a server") {
        Some(i) => ssh_connect(&hosts[i].alias),
        None => Ok(()),
    }
}

fn menu_run(hosts: &[sshconfig::Host], command: &str) -> Result<(), String> {
    if hosts.is_empty() {
        return Err("no hosts in ~/.ssh/config (try `servers add`)".to_string());
    }
    let items = host_items(hosts);
    match menu::pick(&items, &format!("run '{}' on which server?", command)) {
        Some(i) => ssh_run(&hosts[i].alias, command),
        None => Ok(()),
    }
}

fn host_items(hosts: &[sshconfig::Host]) -> Vec<(String, String)> {
    hosts
        .iter()
        .map(|h| {
            let mut sub = h.endpoint();
            if let Some(p) = h.port {
                sub.push_str(&format!(" :{}", p));
            }
            (h.alias.clone(), sub)
        })
        .collect()
}

fn pick_and_transfer(
    hosts: &[sshconfig::Host],
    path: &str,
    dest: Option<&str>,
    upload: bool,
) -> Result<(), String> {
    if hosts.is_empty() {
        return Err("no hosts in ~/.ssh/config (try `servers add`)".to_string());
    }
    let items = host_items(hosts);
    let title = if upload {
        "upload to which server?"
    } else {
        "download from which server?"
    };
    match menu::pick(&items, title) {
        Some(i) => {
            if upload {
                xfer::send(&hosts[i].alias, &util::expand_path(path), dest)
            } else {
                xfer::get(&hosts[i].alias, path, dest)
            }
        }
        None => Ok(()),
    }
}

fn list_hosts(hosts: &[sshconfig::Host]) {
    if hosts.is_empty() {
        println!("{}", dim("no hosts in ~/.ssh/config — try `servers add`"));
        return;
    }
    println!("{}", info("configured servers:"));
    println!("{}", dim("-------------------"));
    for h in hosts {
        println!("  {:<18} {}", h.alias, h.endpoint());
    }
}

fn test_servers(hosts: &[sshconfig::Host]) {
    if hosts.is_empty() {
        println!("{}", dim("no hosts in ~/.ssh/config"));
        return;
    }
    let mut handles = Vec::new();
    for host in hosts {
        let alias = host.alias.clone();
        handles.push(std::thread::spawn(move || {
            let result = Command::new("ssh")
                .args([
                    "-o",
                    "ConnectTimeout=5",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    &alias,
                    "echo ok",
                ])
                .output();
            let up = matches!(result, Ok(o) if o.status.success());
            (alias, up)
        }));
    }
    println!("{}", info("testing servers..."));
    for handle in handles {
        if let Ok((alias, up)) = handle.join() {
            let state = if up { ok("online") } else { err("offline") };
            println!("  {:<18} {}", alias, state);
        }
    }
}

fn edit_config(config: &Path) {
    if !config.exists() {
        let _ = fs::create_dir_all(config.parent().unwrap_or(Path::new(".")));
        let _ = fs::write(config, "");
    }
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        });
    let _ = Command::new(editor).arg(config).status();
}

fn add_server(config: &Path) -> Result<(), String> {
    let address = util::ask("server (user@host): ")?;
    let (user, hostname) = address
        .split_once('@')
        .ok_or("invalid format, expected user@host")?;
    if user.is_empty() || hostname.is_empty() {
        return Err("invalid format, expected user@host".to_string());
    }
    let password = util::read_password("password (used once, to install your key): ")?;
    let pubkey = util::ensure_key()?;
    let key_body = fs::read_to_string(&pubkey).map_err(|e| format!("{}: {e}", pubkey.display()))?;
    let key_body = key_body.trim();

    let remote_cmd = format!(
        "mkdir -p ~/.ssh && printf '%s\\n' {} >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys",
        util::sh_quote(key_body)
    );

    println!("{}", info(&format!("installing key on {} ...", address)));
    let status = Command::new("sshpass")
        .args([
            "-p",
            &password,
            "ssh",
            "-o",
            "PreferredAuthentications=password",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "ConnectTimeout=10",
            &address,
            &remote_cmd,
        ])
        .status()
        .map_err(|e| format!("sshpass: {e} (is sshpass installed?)"))?;
    if !status.success() {
        return Err("could not install the key on the server".to_string());
    }

    let alias = sshconfig::alias_for(hostname);
    sshconfig::add_host(
        config,
        &alias,
        hostname,
        user,
        Some("~/.ssh/lefine"),
        None,
    )?;
    println!("{} added '{}' to ~/.ssh/config — try: ssh {}", ok("ok:"), alias, alias);
    Ok(())
}

fn list_agents() {
    let cfg = agents::load();
    println!("{}", info("configured agents:"));
    for (name, agent) in cfg.agents.iter() {
        let cmd = if agent.cmd.is_empty() { name.as_str() } else { agent.cmd.as_str() };
        let found = util::which(cmd).is_some();
        let state = if found { ok("installed") } else { warn("not found") };
        println!("  {:<14} {}  {}", name, cmd, state);
    }
    println!();
    println!("{}", dim(&format!("config: {}", agents::path().display())));
    println!(
        "{}",
        dim("open one with: servers <host> <agent> [path]")
    );
}

fn list_workspaces(alias: Option<&str>) {
    let dir = util::servers_dir().join("state");
    let mut rows: Vec<(String, String, String, usize, u64)> = Vec::new();

    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(state) = serde_json::from_str::<sync::State>(&text) else {
                continue;
            };
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let host = stem.split("__").next().unwrap_or("").to_string();
            if let Some(a) = alias {
                if a != host {
                    continue;
                }
            }
            rows.push((
                host,
                state.remote_root,
                state.local_root,
                state.base.len(),
                state.updated,
            ));
        }
    }

    if rows.is_empty() {
        println!(
            "{}",
            dim("no workspaces yet — run `servers <host> <agent> [path]`")
        );
        return;
    }

    rows.sort();
    for (host, remote, local, files, updated) in rows {
        println!(
            "{:<12} {}  {}  {} files, synced {}",
            host,
            remote,
            dim(&local),
            files,
            ago(updated)
        );
    }
}

fn ago(then: u64) -> String {
    let now = util::now_secs();
    if then == 0 || now < then {
        return "never".to_string();
    }
    let d = now - then;
    if d < 60 {
        format!("{}s ago", d)
    } else if d < 3600 {
        format!("{}m ago", d / 60)
    } else if d < 86_400 {
        format!("{}h ago", d / 3600)
    } else {
        format!("{}d ago", d / 86_400)
    }
}

fn sync_command(alias: &str, sub: Option<&String>, mode: sync::Mode) -> Result<(), String> {
    let cfg = agents::load();
    let sub = sub.map(|s| s.as_str()).unwrap_or("");
    let ctx = sync::Ctx {
        alias: alias.to_string(),
        remote_root: sync::remote_root(sub),
        local_root: sync::workspace_dir(alias, sub),
        exclude: cfg.sync.exclude.clone(),
    };
    println!(
        "{} {} {}",
        info("sync"),
        ctx.remote_root,
        dim(&ctx.local_root.display().to_string())
    );
    let report = sync::cycle_with(&ctx, mode)?;
    println!("{} {}", ok("done:"), report.summary());
    Ok(())
}

fn open_agent(alias: &str, agent: &str, cfg: agents::Config, rest: &[String]) -> Result<(), String> {
    let mut mirror = false;
    let mut detach = false;
    let mut sub = String::new();
    for arg in rest {
        match arg.as_str() {
            "--mirror" | "--copy" => mirror = true,
            "--detach" | "-d" => detach = true,
            other if other.starts_with("--") => return Err(format!("unknown option '{}'", other)),
            other => {
                if sub.is_empty() {
                    sub = other.to_string();
                }
            }
        }
    }

    let agent_cfg = cfg
        .agents
        .get(agent)
        .cloned()
        .ok_or_else(|| format!("unknown agent '{}'", agent))?;

    if mirror {
        return open_agent_mirror(alias, agent, cfg, &agent_cfg, &sub);
    }

    run_on_server(alias, agent, &agent_cfg, &sub, detach)
}

fn short_hash(text: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn session_name(agent: &str, root: &str) -> String {
    let clean: String = agent
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("servers-{}-{:08x}", clean, short_hash(root))
}

/// Start the agent inside the server's own environment; only the launch is local.
fn run_on_server(
    alias: &str,
    agent: &str,
    cfg: &agents::AgentCfg,
    sub: &str,
    detach: bool,
) -> Result<(), String> {
    if !detach && !util::is_tty() {
        return Err(
            "this needs an interactive terminal (or add --detach to start it in the background)"
                .to_string(),
        );
    }

    let root = sync::remote_root(sub);
    let program = cfg.program(agent);
    let command = cfg.command_line(agent);
    let session = session_name(agent, &root);

    let probe = format!(
        "if [ ! -d {root} ]; then echo NODIR; \
         elif ! command -v {prog} >/dev/null 2>&1; then echo NOAGENT; \
         elif command -v tmux >/dev/null 2>&1; then echo tmux; \
         elif command -v screen >/dev/null 2>&1; then echo screen; \
         else echo none; fi",
        root = util::sh_quote(&root),
        prog = util::sh_quote(&program),
    );
    let answer = sync::run_ssh(alias, &probe)?.trim().to_string();

    match answer.as_str() {
        "NODIR" => {
            return Err(format!(
                "{} does not exist on {} — create it first, or use another path",
                root, alias
            ))
        }
        "NOAGENT" => {
            return Err(format!(
                "'{}' is not installed on {}\n  install it on the server, then run this again\n  (or add --mirror to run a local agent on a synced copy instead)",
                program, alias
            ))
        }
        _ => {}
    }

    println!(
        "{} {} on {} {}",
        info("agent:"),
        util::bold(agent),
        util::bold(alias),
        dim("(running on the server)")
    );
    println!("{} {}", info("dir:    "), root);
    println!("{} {}", info("session:"), session);
    println!(
        "{}",
        dim("if the connection drops, run the same command again — the session is still there")
    );
    println!();

    let remote = match (answer.as_str(), detach) {
        ("tmux", false) => format!(
            "cd {root} && exec tmux new-session -A -s {session} {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&session),
            cmd = util::sh_quote(&command)
        ),
        ("tmux", true) => format!(
            "cd {root} && tmux new-session -d -A -s {session} {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&session),
            cmd = util::sh_quote(&command)
        ),
        ("screen", false) => format!(
            "cd {root} && exec screen -D -R {session} sh -c {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&session),
            cmd = util::sh_quote(&command)
        ),
        ("screen", true) => format!(
            "cd {root} && screen -dmS {session} sh -c {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&session),
            cmd = util::sh_quote(&command)
        ),
        (_, true) => {
            return Err(format!(
                "--detach needs tmux or screen on {} — neither is installed there",
                alias
            ))
        }
        _ => {
            println!(
                "{}",
                warn("! no tmux or screen there: the agent ends together with the connection")
            );
            println!();
            format!("cd {} && exec {}", util::sh_quote(&root), command)
        }
    };

    let mut ssh = Command::new("ssh");
    if !detach {
        ssh.arg("-t");
    }
    let status = ssh
        .args([
            "-o",
            "ServerAliveInterval=20",
            "-o",
            "ServerAliveCountMax=3",
            alias,
            &remote,
        ])
        .status()
        .map_err(|e| format!("ssh: {e}"))?;
    if !status.success() {
        return Err(format!("ssh session ended with {}", status));
    }
    if detach {
        println!(
            "{} started in the background — attach again with: servers {} {} {}",
            ok("ok:"),
            alias,
            agent,
            sub
        );
    }
    Ok(())
}

fn list_sessions(alias: &str) -> Result<(), String> {
    let probe = "if command -v tmux >/dev/null 2>&1; then \
                   tmux ls 2>/dev/null || echo 'no sessions'; \
                 elif command -v screen >/dev/null 2>&1; then \
                   screen -ls 2>/dev/null; \
                 else echo 'neither tmux nor screen is installed on the server'; fi";
    let out = sync::run_ssh(alias, probe)?;
    print!("{}", out);
    Ok(())
}

fn open_agent_mirror(
    alias: &str,
    agent: &str,
    cfg: agents::Config,
    agent_cfg: &agents::AgentCfg,
    sub: &str,
) -> Result<(), String> {
    let ctx = sync::Ctx {
        alias: alias.to_string(),
        remote_root: sync::remote_root(sub),
        local_root: sync::workspace_dir(alias, sub),
        exclude: cfg.sync.exclude.clone(),
    };

    println!("{} {} on {}", info("agent:"), util::bold(agent), util::bold(alias));
    println!("{} {}", info("remote:"), ctx.remote_root);
    println!("{} {}", info("local: "), ctx.local_root.display());

    fs::create_dir_all(&ctx.local_root)
        .map_err(|e| format!("{}: {e}", ctx.local_root.display()))?;

    match sync::cycle(&ctx) {
        Ok(report) => {
            if report.any() {
                println!("{} {}", ok("synced:"), report.summary());
            } else {
                println!("{}", dim(&format!("up to date ({} files)", report.files)));
            }
        }
        Err(e) => {
            let empty = fs::read_dir(&ctx.local_root)
                .map(|mut d| d.next().is_none())
                .unwrap_or(true);
            if empty {
                return Err(format!(
                    "cannot reach {} and the local workspace is empty: {}",
                    alias, e
                ));
            }
            eprintln!("{} first sync failed: {}", warn("!"), e);
            eprintln!("{} starting with the local copy, will retry in the background", warn("!"));
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let totals = Arc::new(Mutex::new(sync::Totals::default()));
    let log_file = sync::log_path(alias);
    let interval = cfg.sync.interval.max(1);

    let supervisor = {
        let stop = stop.clone();
        let totals = totals.clone();
        let ctx = ctx.clone();
        let log_file = log_file.clone();
        std::thread::spawn(move || loop {
            let mut ticks = 0u64;
            while ticks < interval * 4 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
                ticks += 1;
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match sync::cycle(&ctx) {
                Ok(report) => {
                    if report.any() {
                        if let Ok(mut t) = totals.lock() {
                            t.add(&report);
                        }
                        log_line(&log_file, &format!("sync {}", report.summary()));
                    }
                }
                Err(e) => {
                    if let Ok(mut t) = totals.lock() {
                        t.errors += 1;
                        t.last_error = Some(e.clone());
                    }
                    log_line(&log_file, &format!("error {}", e));
                }
            }
        })
    };

    println!("{}", dim(&format!(
        "changes are synced every {}s; a dropped connection only pauses syncing, the agent keeps running",
        interval
    )));
    println!();

    let mut child = agents::spawn(agent, agent_cfg, &ctx.local_root)?;
    let status = child.wait().map_err(|e| format!("agent: {e}"))?;

    stop.store(true, Ordering::Relaxed);
    let _ = supervisor.join();

    println!();
    println!("{} agent exited ({}) — syncing changes back ...", info("->"), status);

    let mut failure: Option<String> = None;
    for attempt in 0..4 {
        match sync::cycle(&ctx) {
            Ok(report) => {
                if let Ok(mut t) = totals.lock() {
                    t.add(&report);
                }
                if report.any() {
                    println!("{} {}", ok("synced:"), report.summary());
                }
                failure = None;
                break;
            }
            Err(e) => {
                failure = Some(e);
                if attempt < 3 {
                    let left = 3 - attempt;
                    eprintln!(
                        "{} sync failed, retrying ({}) ... {}",
                        warn("!"),
                        left,
                        failure.as_deref().unwrap_or("")
                    );
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    }

    if let Ok(t) = totals.lock() {
        if t.total() > 0 || t.errors > 0 {
            println!("{} {}", info("session:"), t.summary());
        }
    }

    match failure {
        Some(e) => {
            eprintln!("{} last sync did not finish: {}", warn("!"), e);
            eprintln!(
                "{} your work is safe locally at {}",
                warn("!"),
                ctx.local_root.display()
            );
            eprintln!(
                "{} when the connection is back: servers {} sync {}",
                warn("!"),
                alias,
                sub
            );
            if log_file.exists() {
                eprintln!("{} log: {}", dim("!").as_str(), dim(&log_file.display().to_string()));
            }
            Err("final sync incomplete".to_string())
        }
        None => {
            println!("{} workspace kept at {}", ok("done:"), ctx.local_root.display());
            Ok(())
        }
    }
}

fn log_line(path: &PathBuf, message: &str) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{} {}", util::clock(), message);
    }
}

fn help() {
    println!(
        "{}",
        util::bold("servers — ssh hosts, and local AI agents working inside a server directory")
    );
    println!();
    println!("{}", info("ssh"));
    println!("  servers                              pick a server and connect");
    println!("  servers list                         list configured servers");
    println!("  servers add                          add a server (installs your key)");
    println!("  servers remove <alias>               drop it from ~/.ssh/config");
    println!("  servers rename <old> <new>           rename an alias");
    println!("  servers edit                         open ~/.ssh/config in your editor");
    println!("  servers test                         check every server");
    println!("  servers <alias>                      connect");
    println!("  servers <alias> \"<cmd>\"              run a command there");
    println!("  servers send <path> [in <dest>]      upload a file (pick a server)");
    println!("  servers <alias> send <path> [in <dest>]");
    println!("  servers get <path> [in <dest>]       download a file (pick a server)");
    println!("  servers <alias> get <path> [in <dest>]");
    println!();
    println!("{}", info("agents"));
    println!("  servers <alias> <agent> [path]       run an agent in <path> on the server");
    println!("  servers <alias> sessions             agents still running on the server");
    println!("                                       (--mirror: run a local agent on a synced copy)");
    println!("  servers <alias> sync [path]          sync the workspace now");
    println!("  servers <alias> push [path]          force upload the local copy");
    println!("  servers <alias> pull [path]          force download the server copy");
    println!("  servers agents                       list configured agents");
    println!("  servers ws                           list local workspaces");
    println!();
    println!("{}", info("examples"));
    println!("  servers lion opencode");
    println!("  servers lion opencode \"workspaces/pay3flow\"");
    println!("  servers lion freebuff");
    println!();
    println!(
        "{}",
        dim("The agent runs on the server, in the server's own environment: nothing is copied locally.")
    );
    println!(
        "{}",
        dim("It lives in tmux, so a dropped connection only detaches — run the same command to reattach.")
    );
    println!(
        "{}",
        dim(&format!("Agents and sync settings: {}", agents::path().display()))
    );
}
