mod add;
mod agents;
mod deploy;
mod init;
mod menu;
mod quantum;
mod session;
mod skill;
mod sshconfig;
mod sync;
mod tarx;
mod update;
mod util;
mod xfer;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use session::Session;
use util::{dim, err, info, ok, warn};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(any(not(target_os = "linux"), feature = "portable"))]
    if session::answer_askpass(&args) {
        return;
    }
    if add::answer_askpass(&args) {
        return;
    }
    if let Err(e) = run(&args) {
        eprintln!("{} {}", err("error:"), e);
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    if args == ["agents", "--install-skill"] {
        skill::install()?;
        println!("{} installed the servers skill", ok("ok:"));
        return Ok(());
    }
    // Keep project creation local and never change skills before verifying an update.
    if !matches!(args.first().map(String::as_str), Some("init" | "update")) {
        skill::ensure_installed();
    }
    let config = util::ssh_config_path();
    let hosts = sshconfig::load(&config);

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
        "add" => add::server(&config, &hosts, rest),
        "init" => init::run(rest),
        "deploy" => {
            if !rest.is_empty() {
                return Err("usage: servers [<alias>] deploy".into());
            }
            match pick_host(&hosts, "deploy to which server?")? {
                Some(host) => deploy::run(host),
                None => Ok(()),
            }
        }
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
        "config" | "ssh-config" => config_command(rest),
        "update" => update::run(rest),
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
        other => match hosts.iter().find(|h| h.alias == other) {
            Some(host) => alias_command(host, rest),
            None if args.len() == 1 => menu_run(&hosts, other),
            None => Err(format!(
                "unknown server or command: '{}' (try `servers help`)",
                other
            )),
        },
    }
}

fn alias_command(host: &sshconfig::Host, rest: &[String]) -> Result<(), String> {
    let alias = &host.alias;
    let action = rest.first().map(String::as_str);
    match action {
        Some("update") => return add::update(&util::ssh_config_path(), host, &rest[1..]),
        Some("deploy") => {
            if rest.len() != 1 {
                return Err("usage: servers [<alias>] deploy".into());
            }
            return deploy::run(host);
        }
        Some("ws" | "workspaces") => {
            list_workspaces(Some(alias));
            return Ok(());
        }
        Some("agents") => {
            list_agents();
            return Ok(());
        }
        _ => {}
    }

    let session = Session::open(host)?;
    match action {
        None => ssh_connect(&session),
        Some("send") | Some("upload") => {
            let path = rest.get(1).ok_or("usage: servers <alias> send <path> [in <dest>]")?;
            let dest = parse_dest(rest, 2);
            xfer::send(&session, &util::expand_path(path), dest.as_deref())
        }
        Some("get") | Some("download") => {
            let path = rest.get(1).ok_or("usage: servers <alias> get <path> [in <dest>]")?;
            let dest = parse_dest(rest, 2);
            xfer::get(&session, path, dest.as_deref())
        }
        Some("sync") => sync_command(&session, rest.get(1), sync::Mode::Sync),
        Some("push") => sync_command(&session, rest.get(1), sync::Mode::Push),
        Some("pull") => sync_command(&session, rest.get(1), sync::Mode::Pull),
        Some("sessions") => list_sessions(&session),
        Some(agent) => {
            let cfg = agents::load();
            if cfg.agents.contains_key(agent) {
                open_agent(&session, agent, cfg, &rest[1..])
            } else if rest.len() == 1 {
                ssh_run(&session, agent)
            } else {
                Err(format!(
                    "unknown agent '{}' for {} (run `servers agents`)",
                    agent, alias
                ))
            }
        }
    }
}

fn config_command(rest: &[String]) -> Result<(), String> {
    match rest {
        [] => {
            let path = util::ssh_config_path();
            let kind = if util::custom_ssh_config_path().is_some() {
                "custom"
            } else {
                "default"
            };
            println!("{} {} ({})", info("ssh config:"), path.display(), kind);
            if std::env::var_os("SERVERS_SSH_CONFIG").is_some_and(|v| !v.is_empty()) {
                println!(
                    "{}",
                    dim("SERVERS_SSH_CONFIG overrides the saved path")
                );
            }
            Ok(())
        }
        [flag] if flag == "--reset" || flag == "default" => {
            util::set_ssh_config_path(None)?;
            println!(
                "{} SSH config path reset to {}",
                ok("ok:"),
                util::default_ssh_config_path().display()
            );
            Ok(())
        }
        [input] if !input.starts_with("--") => {
            let expanded = util::expand_path(input);
            let path = if expanded.is_absolute() {
                expanded
            } else {
                std::env::current_dir()
                    .map_err(|e| format!("cwd: {e}"))?
                    .join(expanded)
            };
            if !path.is_file() {
                return Err(format!("file not found: {}", path.display()));
            }
            util::set_ssh_config_path(Some(&path))?;
            println!(
                "{} SSH config path set to {}",
                ok("ok:"),
                path.display()
            );
            println!(
                "{}",
                dim("ssh and scp commands started by servers will use this file")
            );
            Ok(())
        }
        _ => Err("usage: servers config [<path>|--reset]".into()),
    }
}

fn parse_dest(rest: &[String], from: usize) -> Option<String> {
    match rest.get(from).map(|s| s.as_str()) {
        Some("in") => rest.get(from + 1).cloned(),
        Some(v) => Some(v.to_string()),
        None => None,
    }
}

fn ssh_connect(session: &Session) -> Result<(), String> {
    // Only retry logins. Replaying a remote command could run it twice.
    // OpenSSH also uses 255 for persistent errors, so bound the retries.
    const DELAYS: [u64; 3] = [1, 2, 4];
    let alias = session.alias.as_str();
    println!("{}", info(&format!("connecting to {} ...", alias)));
    let mut ssh = session.command("ssh");
    ssh.arg(alias);
    let trace = std::env::var("SERVERS_TRACE").as_deref() == Ok("1");
    let mut retries = 0;
    loop {
        let status = ssh.status().map_err(|e| format!("ssh: {e}"))?;
        if trace {
            eprintln!(
                "trace: ssh {alias} attempt {} ended with {status}",
                retries + 1
            );
        }
        if status.success() {
            return Ok(());
        }
        if status.code() != Some(255) || retries == DELAYS.len() {
            return Err(format!("ssh {alias} exited with {status}"));
        }
        let delay = DELAYS[retries];
        retries += 1;
        eprintln!(
            "{} ssh {alias} exited with 255, reconnecting in {delay}s ({retries}/{}, Ctrl+C to stop)",
            warn("!"),
            DELAYS.len()
        );
        std::thread::sleep(Duration::from_secs(delay));
    }
}

fn ssh_run(session: &Session, command: &str) -> Result<(), String> {
    let alias = session.alias.as_str();
    println!("{}", info(&format!("{}: {}", alias, command)));
    let status = session.command("ssh")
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

fn pick_host<'a>(
    hosts: &'a [sshconfig::Host],
    title: &str,
) -> Result<Option<&'a sshconfig::Host>, String> {
    if hosts.is_empty() {
        return Err(format!(
            "no hosts in {} (try `servers add`)",
            util::ssh_config_label()
        ));
    }
    Ok(menu::pick(&host_items(hosts), title).map(|i| &hosts[i]))
}

fn menu_connect(hosts: &[sshconfig::Host]) -> Result<(), String> {
    match pick_host(hosts, "servers — select a server")? {
        Some(host) => ssh_connect(&Session::open(host)?),
        None => Ok(()),
    }
}

fn menu_run(hosts: &[sshconfig::Host], command: &str) -> Result<(), String> {
    match pick_host(hosts, &format!("run '{}' on which server?", command))? {
        Some(host) => ssh_run(&Session::open(host)?, command),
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
    let title = if upload {
        "upload to which server?"
    } else {
        "download from which server?"
    };
    match pick_host(hosts, title)? {
        Some(host) => {
            let session = Session::open(host)?;
            if upload {
                xfer::send(&session, &util::expand_path(path), dest)
            } else {
                xfer::get(&session, path, dest)
            }
        }
        None => Ok(()),
    }
}

fn list_hosts(hosts: &[sshconfig::Host]) {
    if hosts.is_empty() {
        println!(
            "{}",
            dim(&format!(
                "no hosts in {} — try `servers add`",
                util::ssh_config_label()
            ))
        );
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
        println!(
            "{}",
            dim(&format!("no hosts in {}", util::ssh_config_label()))
        );
        return;
    }
    let mut handles = Vec::new();
    for host in hosts {
        // Read protected credentials on the main thread, never in competing workers.
        let session = match Session::open(host) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("  {:<18} {} ({})", host.alias, err("locked"), e);
                continue;
            }
        };
        let alias = host.alias.clone();
        handles.push(std::thread::spawn(move || {
            let result = session.command("ssh")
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

fn sync_command(session: &Session, sub: Option<&String>, mode: sync::Mode) -> Result<(), String> {
    let alias = session.alias.as_str();
    let cfg = agents::load();
    let sub = sub.map(|s| s.as_str()).unwrap_or("");
    let ctx = sync::Ctx {
        session: session.clone(),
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

fn open_agent(session: &Session, agent: &str, cfg: agents::Config, rest: &[String]) -> Result<(), String> {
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
        return open_agent_mirror(session, agent, cfg, &agent_cfg, &sub);
    }

    run_on_server(session, agent, &agent_cfg, &sub, detach)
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
    session: &Session,
    agent: &str,
    cfg: &agents::AgentCfg,
    sub: &str,
    detach: bool,
) -> Result<(), String> {
    let alias = session.alias.as_str();
    if !detach && !util::is_tty() {
        return Err(
            "this needs an interactive terminal (or add --detach to start it in the background)"
                .to_string(),
        );
    }

    let root = sync::remote_root(sub);
    let program = cfg.program(agent);
    let command = cfg.command_line(agent);
    let name = session_name(agent, &root);

    let probe = format!(
        "if [ ! -d {root} ]; then echo NODIR; \
         elif ! command -v {prog} >/dev/null 2>&1; then echo NOAGENT; \
         elif command -v tmux >/dev/null 2>&1; then echo tmux; \
         elif command -v screen >/dev/null 2>&1; then echo screen; \
         else echo none; fi",
        root = util::sh_quote(&root),
        prog = util::sh_quote(&program),
    );
    let answer = sync::run_ssh(session, &probe)?.trim().to_string();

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
    println!("{} {}", info("session:"), name);
    println!(
        "{}",
        dim("if the connection drops, run the same command again — the session is still there")
    );
    println!();

    let remote = match (answer.as_str(), detach) {
        ("tmux", false) => format!(
            "cd {root} && exec tmux new-session -A -s {session} {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&name),
            cmd = util::sh_quote(&command)
        ),
        ("tmux", true) => format!(
            "cd {root} && tmux new-session -d -A -s {session} {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&name),
            cmd = util::sh_quote(&command)
        ),
        ("screen", false) => format!(
            "cd {root} && exec screen -D -R {session} sh -c {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&name),
            cmd = util::sh_quote(&command)
        ),
        ("screen", true) => format!(
            "cd {root} && screen -dmS {session} sh -c {cmd}",
            root = util::sh_quote(&root),
            session = util::sh_quote(&name),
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

    let mut ssh = session.command("ssh");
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

fn list_sessions(session: &Session) -> Result<(), String> {
    let probe = "if command -v tmux >/dev/null 2>&1; then \
                   tmux ls 2>/dev/null || echo 'no sessions'; \
                 elif command -v screen >/dev/null 2>&1; then \
                   screen -ls 2>/dev/null; \
                 else echo 'neither tmux nor screen is installed on the server'; fi";
    let out = sync::run_ssh(session, probe)?;
    print!("{}", out);
    Ok(())
}

fn open_agent_mirror(
    session: &Session,
    agent: &str,
    cfg: agents::Config,
    agent_cfg: &agents::AgentCfg,
    sub: &str,
) -> Result<(), String> {
    let alias = session.alias.as_str();
    let ctx = sync::Ctx {
        session: session.clone(),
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
    println!("  servers add                          install a key with a password or SSH config/key path");
    println!("  servers add --hashed=quantum         protect a new SSH key with ML-KEM and AES-256-GCM");
    println!("  servers config <path>                use another SSH config file (--reset restores default)");
    println!("  servers update [<version>]           install a release and its agent skill (default: latest)");
    println!("  servers <alias> update --hashed=quantum  protect an existing server with a new key");
    println!("  servers remove <alias>               drop it from ~/.ssh/config");
    println!("  servers rename <old> <new>           rename an alias");
    println!("  servers edit                         open ~/.ssh/config in your editor");
    println!("  servers test                         check every server");
    println!("  servers <alias>                      connect and retry dropped SSH logins");
    println!("  servers <alias> \"<cmd>\"              run a command there");
    println!("  servers init                         create deploy.csd.toml, AGENTS_SERVERS.md and the project skill");
    println!("  servers deploy                       pick a server for *.csd.toml or *.csd.nix");
    println!("  servers <alias> deploy               run the project's deployment commands there");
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
    println!("  servers agents --install-skill       refresh the skill for local AI agents");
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
