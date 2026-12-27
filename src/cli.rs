//! Command line interface for ProcMan.
//!
//! Every command talks to the background daemon over HTTP on loopback.
//! If the daemon is not running, it is started hidden (no console window)
//! on demand. `procman daemon` runs it in the foreground instead.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

const DEFAULT_ADDR: &str = "0.0.0.0:8787";

pub fn run(args: &[String]) -> Result<()> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return cmd_up();
    };
    match cmd {
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("procman {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "list" | "ls" | "ps" | "status" => cmd_list(),
        "start" => cmd_start(&args[1..]),
        "serve" => cmd_serve(&args[1..]),
        "stop" => cmd_lifecycle("stop", &args[1..]),
        "restart" => cmd_lifecycle("restart", &args[1..]),
        "delete" | "rm" | "del" => cmd_delete(&args[1..]),
        "logs" | "log" => cmd_logs(&args[1..]),
        "kill" | "shutdown" => cmd_kill(),
        other => bail!("unknown command '{other}' (try 'procman help')"),
    }
}

fn print_help() {
    println!(
        "\
procman {} - process manager

USAGE:
    procman                       ensure the daemon is running and show status
    procman list                  list managed processes (aliases: ls, ps, status)
    procman start <id|name>       start a managed process
    procman start <exe> [options] add a new process and start it
        --name <name>             display name (default: exe file stem)
        --cwd <dir>               working directory
        --port <port>             display-only port; the process name links to http://host:port
        --arg <value>             argument (repeatable)
        --env <KEY=VALUE>         environment variable (repeatable)
        --auto-restart            restart automatically when it exits
        -- <args...>              everything after -- is passed as arguments
    procman stop <id|name>        stop a process
    procman serve <folder> --port <port> [--name <name>]
                                  serve a folder of static files on its own port
    procman restart <id|name>     restart a process
    procman delete <id|name>      remove a process (aliases: rm, del)
    procman logs <id|name> [-f] [-n N]
                                  show the last N log lines (default 50);
                                  -f keeps following new output
    procman kill                  stop all processes and stop the daemon
    procman daemon                run the daemon in the foreground (debugging)
    procman version               print version

<id|name> is a process id, a unique id prefix (4+ hex chars) or its name.
The daemon listens on PROCMAN_ADDR (default 0.0.0.0:8787); its data lives in
PROCMAN_DATA_DIR (default %LOCALAPPDATA%\\procman). Web UI: http://127.0.0.1:8787",
        env!("CARGO_PKG_VERSION")
    );
}

// ---- daemon lifecycle ----------------------------------------------------

fn listen_addr() -> String {
    std::env::var("PROCMAN_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string())
}

fn connect_addr() -> SocketAddr {
    let raw = listen_addr();
    let Ok(sa) = raw.parse::<SocketAddr>() else {
        return SocketAddr::from(([127, 0, 0, 1], 8787));
    };
    if sa.ip().is_unspecified() {
        match sa {
            SocketAddr::V4(v4) => SocketAddr::from(([127, 0, 0, 1], v4.port())),
            SocketAddr::V6(v6) => {
                SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), v6.port())
            }
        }
    } else {
        sa
    }
}

fn daemon_status() -> Option<Value> {
    let resp = http("GET", "/api/status", None).ok()?;
    if resp.ok() {
        Some(resp.json())
    } else {
        None
    }
}

fn daemon_log_path() -> Option<std::path::PathBuf> {
    crate::data_dir().ok().map(|d| d.join("daemon.log"))
}

/// Start the daemon hidden in the background, without attaching a console.
#[cfg(windows)]
fn spawn_daemon() -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let exe = std::env::current_exe().context("locating procman executable")?;
    let dir = crate::data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let log_path = dir.join("daemon.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening {}", log_path.display()))?;
    let log_err = log.try_clone()?;
    Command::new(&exe)
        .arg("daemon")
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .with_context(|| format!("spawning {}", exe.display()))?;
    Ok(())
}

#[cfg(not(windows))]
fn spawn_daemon() -> Result<()> {
    let exe = std::env::current_exe().context("locating procman executable")?;
    let dir = crate::data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let log_path = dir.join("daemon.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let log_err = log.try_clone()?;
    Command::new(&exe)
        .arg("daemon")
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()?;
    Ok(())
}

/// Make sure the daemon is reachable, launching it hidden if needed.
fn ensure_daemon() -> Result<Value> {
    if let Some(st) = daemon_status() {
        return Ok(st);
    }
    spawn_daemon()?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(st) = daemon_status() {
            return Ok(st);
        }
        if start.elapsed() > Duration::from_secs(10) {
            let log = daemon_log_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            bail!("procman daemon did not become ready within 10s (see {log})");
        }
    }
}

// ---- tiny HTTP/1.1 client ------------------------------------------------

struct Resp {
    status: u16,
    body: String,
}

impl Resp {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    fn error_message(&self) -> String {
        let v = self.json();
        if let Some(msg) = v.get("error").and_then(Value::as_str) {
            return msg.to_string();
        }
        let text = self.body.trim();
        if text.is_empty() {
            format!("HTTP {}", self.status)
        } else {
            format!("HTTP {}: {text}", self.status)
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = find(data, b"\r\n") else { break };
        let line = String::from_utf8_lossy(&data[..pos]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| anyhow!("bad chunk size in response: {line:?}"))?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        let n = size.min(data.len());
        out.extend_from_slice(&data[..n]);
        data = &data[n..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

fn parse_response(raw: &[u8]) -> Result<Resp> {
    let sep = find(raw, b"\r\n\r\n").ok_or_else(|| anyhow!("malformed HTTP response"))?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("bad status line: {status_line}"))?;
    let chunked = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = if chunked {
        decode_chunked(&raw[sep + 4..])?
    } else {
        raw[sep + 4..].to_vec()
    };
    Ok(Resp {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn http(method: &str, path: &str, body: Option<&Value>) -> Result<Resp> {
    let addr = connect_addr();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
        .with_context(|| format!("cannot connect to procman daemon at {addr}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");
    req.push_str(&payload);
    stream.write_all(req.as_bytes())?;
    stream.flush()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    parse_response(&raw)
}

fn api(method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
    let resp = http(method, path, body)?;
    if !resp.ok() {
        bail!("{}", resp.error_message());
    }
    Ok(resp.json())
}

// ---- helpers -------------------------------------------------------------

fn fetch_procs() -> Result<Vec<Value>> {
    let list = api("GET", "/api/processes", None)?;
    Ok(list.as_array().cloned().unwrap_or_default())
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

fn proc_name(procs: &[Value], id: &str) -> String {
    procs
        .iter()
        .find(|p| p["id"].as_str() == Some(id))
        .and_then(|p| p["name"].as_str())
        .unwrap_or(id)
        .to_string()
}

fn is_uuid_prefix(q: &str) -> bool {
    q.len() >= 4 && q.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Resolve `query` to a full process id. `Ok(None)` means nothing matched.
fn resolve_opt(procs: &[Value], query: &str) -> Result<Option<String>> {
    if query.is_empty() {
        return Ok(None);
    }
    if let Some(p) = procs
        .iter()
        .find(|p| p["id"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(query)))
    {
        return Ok(p["id"].as_str().map(str::to_string));
    }
    let q = query.to_ascii_lowercase();
    if is_uuid_prefix(&q) {
        let matches: Vec<&Value> = procs
            .iter()
            .filter(|p| {
                p["id"]
                    .as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().starts_with(&q))
            })
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0]["id"].as_str().map(str::to_string));
        }
        if matches.len() > 1 {
            let names: Vec<String> = matches
                .iter()
                .map(|p| {
                    format!(
                        "{} ({})",
                        p["name"].as_str().unwrap_or("?"),
                        short(p["id"].as_str().unwrap_or(""))
                    )
                })
                .collect();
            bail!("id prefix '{query}' is ambiguous: {}", names.join(", "));
        }
    }
    let matches: Vec<&Value> = procs
        .iter()
        .filter(|p| {
            p["name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(query))
        })
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches[0]["id"].as_str().map(str::to_string)),
        _ => bail!("multiple processes are named '{query}'; use the id instead"),
    }
}

fn resolve(procs: &[Value], query: &str) -> Result<String> {
    resolve_opt(procs, query)?.ok_or_else(|| anyhow!("no process matches '{query}'"))
}

fn fmt_uptime(secs: i64) -> String {
    if secs < 0 {
        return "-".to_string();
    }
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else if secs < 86400 {
        format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d{}h", secs / 86400, (secs % 86400) / 3600)
    }
}

fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1}GB", b / GB)
    } else if b >= MB {
        format!("{:.1}MB", b / MB)
    } else {
        format!("{:.0}KB", b / KB)
    }
}

fn web_url() -> String {
    format!("http://{}", connect_addr())
}

// ---- commands ------------------------------------------------------------

fn cmd_up() -> Result<()> {
    let st = ensure_daemon()?;
    let pid = st["pid"]
        .as_u64()
        .map(|p| p.to_string())
        .unwrap_or_else(|| "?".to_string());
    println!("ProcMan daemon is running (pid {pid})");
    println!("  Web UI:   {}", web_url());
    println!(
        "  Data dir: {}",
        st["data_dir"].as_str().unwrap_or("?")
    );
    Ok(())
}

fn cmd_list() -> Result<()> {
    let st = ensure_daemon()?;
    let procs = fetch_procs()?;
    let pid = st["pid"]
        .as_u64()
        .map(|p| p.to_string())
        .unwrap_or_else(|| "?".to_string());
    if procs.is_empty() {
        println!("no processes managed (daemon pid {pid})");
        return Ok(());
    }
    let headers = [
        "ID", "NAME", "TYPE", "STATE", "PID", "PORT", "UPTIME", "CPU", "MEM", "AUTO", "PATH",
    ];
    let rows: Vec<[String; 11]> = procs
        .iter()
        .map(|p| {
            let id = p["id"].as_str().unwrap_or("");
            let state = p["state"].as_str().unwrap_or("?");
            let running = state == "running";
            let uptime = if running {
                p["uptime_secs"]
                    .as_i64()
                    .map(fmt_uptime)
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            let cpu = if running {
                p["cpu"]
                    .as_f64()
                    .map(|v| format!("{v:.1}%"))
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            let mem = if running {
                p["memory_bytes"]
                    .as_u64()
                    .map(fmt_bytes)
                    .unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            [
                short(id).to_string(),
                p["name"].as_str().unwrap_or("").to_string(),
                if p["kind"].as_str() == Some("static") {
                    "static".to_string()
                } else {
                    "exe".to_string()
                },
                state.to_string(),
                p["pid"]
                    .as_u64()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                p["ports"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_u64)
                            .map(|v| v.to_string())
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .filter(|s| !s.is_empty())
                    .or_else(|| p["port"].as_u64().map(|v| v.to_string()))
                    .unwrap_or_else(|| "-".to_string()),
                uptime,
                cpu,
                mem,
                if p["auto_restart"].as_bool().unwrap_or(false) {
                    "yes".to_string()
                } else {
                    "no".to_string()
                },
                if p["kind"].as_str() == Some("static") {
                    p["root"].as_str().unwrap_or("").to_string()
                } else {
                    p["exe_path"].as_str().unwrap_or("").to_string()
                },
            ]
        })
        .collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let print_row = |cells: &[String]| {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{:<w$}  ", cell, w = widths[i]));
            }
        }
        println!("{}", line.trim_end());
    };
    print_row(&headers.iter().map(|h| h.to_string()).collect::<Vec<_>>());
    for row in &rows {
        print_row(row);
    }
    println!();
    println!(
        "daemon pid {pid} · {} · {}",
        web_url(),
        st["data_dir"].as_str().unwrap_or("?")
    );
    Ok(())
}

struct StartOpts {
    target: String,
    name: Option<String>,
    cwd: Option<String>,
    port: Option<u16>,
    args: Vec<String>,
    envs: Vec<Value>,
    auto_restart: bool,
    has_create_opts: bool,
}

fn take_value(rest: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    rest.get(*i)
        .cloned()
        .ok_or_else(|| anyhow!("{flag} requires a value"))
}

fn parse_start_opts(rest: &[String]) -> Result<StartOpts> {
    let mut target: Option<String> = None;
    let mut name = None;
    let mut cwd = None;
    let mut port = None;
    let mut args = Vec::new();
    let mut envs = Vec::new();
    let mut auto_restart = false;
    let mut has_create_opts = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "--name" => {
                name = Some(take_value(rest, &mut i, a)?);
                has_create_opts = true;
            }
            "--cwd" => {
                cwd = Some(take_value(rest, &mut i, a)?);
                has_create_opts = true;
            }
            "--port" => {
                let v = take_value(rest, &mut i, a)?;
                let p: u16 = v.parse().context("invalid port number")?;
                if p == 0 {
                    bail!("port must be between 1 and 65535");
                }
                port = Some(p);
                has_create_opts = true;
            }
            "--arg" => {
                args.push(take_value(rest, &mut i, a)?);
                has_create_opts = true;
            }
            "--env" => {
                let kv = take_value(rest, &mut i, a)?;
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| anyhow!("--env expects KEY=VALUE, got '{kv}'"))?;
                if k.is_empty() {
                    bail!("--env expects KEY=VALUE, got '{kv}'");
                }
                envs.push(json!({ "key": k, "value": v }));
                has_create_opts = true;
            }
            "--auto-restart" | "--restart" => {
                auto_restart = true;
                has_create_opts = true;
            }
            "--" => {
                if target.is_none() {
                    bail!("missing executable path before '--'");
                }
                args.extend(rest[i + 1..].iter().cloned());
                if i + 1 < rest.len() {
                    has_create_opts = true;
                }
                break;
            }
            other if other.starts_with('-') => bail!("unknown option '{other}'"),
            other => {
                if target.is_some() {
                    bail!("unexpected argument '{other}'");
                }
                target = Some(other.to_string());
            }
        }
        i += 1;
    }
    let target = target.ok_or_else(|| anyhow!("missing executable path"))?;
    Ok(StartOpts {
        target,
        name,
        cwd,
        port,
        args,
        envs,
        auto_restart,
        has_create_opts,
    })
}

fn cmd_start(rest: &[String]) -> Result<()> {
    if rest.is_empty() {
        bail!(
            "usage: procman start <id|name> | procman start <exe> [--name N] [--cwd D] [--arg V]... [--env K=V]... [--auto-restart] [-- <args>...]"
        );
    }
    let opts = parse_start_opts(rest)?;
    ensure_daemon()?;
    let procs = fetch_procs()?;

    if let Some(id) = resolve_opt(&procs, &opts.target)? {
        if opts.has_create_opts {
            bail!(
                "'{}' is an existing process ({}); options can only be used when adding a new one",
                opts.target,
                short(&id)
            );
        }
        api("POST", &format!("/api/processes/{id}/start"), None)?;
        let name = proc_name(&procs, &id);
        let pid = api("GET", &format!("/api/processes/{id}"), None)
            .ok()
            .and_then(|p| p["pid"].as_u64())
            .map(|p| format!(" pid {p}"))
            .unwrap_or_default();
        println!("started {name} ({}){pid}", short(&id));
        return Ok(());
    }

    // Not an existing process: add it from the executable path.
    let abs = std::path::absolute(&opts.target)
        .with_context(|| format!("resolving path '{}'", opts.target))?;
    let exe_path = abs.to_string_lossy().into_owned();
    let cwd = match &opts.cwd {
        Some(d) => Some(
            std::path::absolute(d)
                .with_context(|| format!("resolving path '{d}'"))?
                .to_string_lossy()
                .into_owned(),
        ),
        None => None,
    };
    let body = json!({
        "name": opts.name.clone().unwrap_or_default(),
        "exe_path": exe_path,
        "port": opts.port,
        "args": opts.args,
        "envs": opts.envs,
        "cwd": cwd,
        "auto_restart": opts.auto_restart,
    });
    let created = api("POST", "/api/processes", Some(&body))?;
    let id = created["id"].as_str().unwrap_or_default().to_string();
    let name = created["name"].as_str().unwrap_or_default().to_string();
    match api("POST", &format!("/api/processes/{id}/start"), None) {
        Ok(_) => {
            let pid = api("GET", &format!("/api/processes/{id}"), None)
                .ok()
                .and_then(|p| p["pid"].as_u64())
                .map(|p| format!(" pid {p}"))
                .unwrap_or_default();
            println!("started {name} ({}){pid}", short(&id));
            Ok(())
        }
        Err(e) => {
            // Don't leave a half-added process behind if it can't start.
            let _ = http("DELETE", &format!("/api/processes/{id}"), None);
            bail!("failed to start '{name}': {e}");
        }
    }
}

fn cmd_serve(rest: &[String]) -> Result<()> {
    let mut dir: Option<String> = None;
    let mut name: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "--name" => name = Some(take_value(rest, &mut i, a)?),
            "--port" => {
                let v = take_value(rest, &mut i, a)?;
                let p: u16 = v.parse().context("invalid port number")?;
                if p == 0 {
                    bail!("port must be between 1 and 65535");
                }
                port = Some(p);
            }
            other if other.starts_with('-') => bail!("unknown option '{other}'"),
            other => {
                if dir.is_some() {
                    bail!("unexpected argument '{other}'");
                }
                dir = Some(other.to_string());
            }
        }
        i += 1;
    }
    let Some(dir) = dir else {
        bail!("usage: procman serve <folder> --port <port> [--name <name>]");
    };
    let Some(port) = port else {
        bail!("a port is required: procman serve <folder> --port <port>");
    };
    ensure_daemon()?;
    let root = std::path::absolute(&dir).with_context(|| format!("resolving path '{dir}'"))?;
    if !root.is_dir() {
        bail!("not a folder: {}", root.display());
    }
    let body = json!({
        "name": name.unwrap_or_default(),
        "kind": "static",
        "exe_path": "",
        "root": root.to_string_lossy(),
        "port": port,
        "args": [],
        "envs": [],
        "cwd": null,
        "auto_restart": false,
    });
    let created = api("POST", "/api/processes", Some(&body))?;
    let id = created["id"].as_str().unwrap_or_default().to_string();
    let site = created["name"].as_str().unwrap_or_default().to_string();
    match api("POST", &format!("/api/processes/{id}/start"), None) {
        Ok(_) => {
            println!("serving {site} ({}) at http://localhost:{port}/", short(&id));
            Ok(())
        }
        Err(e) => {
            // Don't leave a half-added site behind if it can't start.
            let _ = http("DELETE", &format!("/api/processes/{id}"), None);
            bail!("failed to serve '{}': {e}", root.display());
        }
    }
}

fn cmd_lifecycle(action: &str, rest: &[String]) -> Result<()> {
    let Some(query) = rest.first() else {
        bail!("usage: procman {action} <id|name>");
    };
    ensure_daemon()?;
    let procs = fetch_procs()?;
    let id = resolve(&procs, query)?;
    let name = proc_name(&procs, &id);
    api("POST", &format!("/api/processes/{id}/{action}"), None)?;
    if action == "restart" {
        let pid = api("GET", &format!("/api/processes/{id}"), None)
            .ok()
            .and_then(|p| p["pid"].as_u64())
            .map(|p| format!(" pid {p}"))
            .unwrap_or_default();
        println!("restarted {name} ({}){pid}", short(&id));
    } else {
        println!("stopped {name} ({})", short(&id));
    }
    Ok(())
}

fn cmd_delete(rest: &[String]) -> Result<()> {
    let Some(query) = rest.first() else {
        bail!("usage: procman delete <id|name>");
    };
    ensure_daemon()?;
    let procs = fetch_procs()?;
    let id = resolve(&procs, query)?;
    let name = proc_name(&procs, &id);
    api("DELETE", &format!("/api/processes/{id}"), None)?;
    println!("deleted {name} ({})", short(&id));
    Ok(())
}

fn cmd_logs(rest: &[String]) -> Result<()> {
    let mut query: Option<&str> = None;
    let mut follow = false;
    let mut lines: usize = 50;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "-f" | "--follow" => follow = true,
            "-n" | "--lines" => {
                let v = take_value(rest, &mut i, a)?;
                lines = v.parse().context("invalid line count")?;
            }
            other if other.starts_with("--lines=") => {
                lines = other["--lines=".len()..]
                    .parse()
                    .context("invalid line count")?;
            }
            other if other.starts_with('-') && other.len() > 1 => {
                bail!("unknown option '{other}'")
            }
            other => {
                if query.is_some() {
                    bail!("unexpected argument '{other}'");
                }
                query = Some(other);
            }
        }
        i += 1;
    }
    let Some(query) = query else {
        bail!("usage: procman logs <id|name> [-f] [-n N]");
    };
    ensure_daemon()?;
    let procs = fetch_procs()?;
    let id = resolve(&procs, query)?;
    let resp = http(
        "GET",
        &format!("/api/processes/{id}/logs?lines={lines}"),
        None,
    )?;
    if !resp.ok() {
        bail!("{}", resp.error_message());
    }
    if let Some(arr) = resp.json().get("lines").and_then(Value::as_array) {
        let mut out = std::io::stdout().lock();
        for line in arr {
            if let Some(s) = line.as_str() {
                let _ = writeln!(out, "{s}");
            }
        }
        let _ = out.flush();
    }
    if follow {
        follow_logs(&id)?;
    }
    Ok(())
}

/// Reader that decodes HTTP/1.1 chunked transfer encoding.
struct Chunked<R: BufRead> {
    inner: R,
    remaining: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        while self.remaining == 0 {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                self.done = true;
                return Ok(0);
            }
            let size_str = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_str, 16).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("bad chunk size: {line:?}"),
                )
            })?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.remaining = size;
        }
        let want = buf.len().min(self.remaining);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            self.done = true;
            return Ok(0);
        }
        self.remaining -= n;
        if self.remaining == 0 {
            let mut crlf = String::new();
            let _ = self.inner.read_line(&mut crlf)?;
        }
        Ok(n)
    }
}

/// Follow the daemon's SSE log stream until the connection closes (Ctrl+C
/// stops the CLI, or the daemon is stopped).
fn follow_logs(id: &str) -> Result<()> {
    let addr = connect_addr();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
        .with_context(|| format!("cannot connect to procman daemon at {addr}"))?;
    let req = format!(
        "GET /api/processes/{id}/logs/stream?tail=1 HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);

    let mut ok = false;
    let mut chunked = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("daemon closed the connection");
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if t.starts_with("HTTP/") {
            ok = t.contains(" 200");
        } else if let Some((k, v)) = t.split_once(':') {
            if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    if !ok {
        bail!("log stream request failed");
    }

    let mut body: BufReader<Box<dyn Read>> = if chunked {
        BufReader::new(Box::new(Chunked {
            inner: reader,
            remaining: 0,
            done: false,
        }))
    } else {
        BufReader::new(Box::new(reader))
    };

    let stdout = std::io::stdout();
    loop {
        let mut line = String::new();
        if body.read_line(&mut line)? == 0 {
            break;
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if let Some(data) = t.strip_prefix("data:") {
            let data = data.strip_prefix(' ').unwrap_or(data);
            let mut out = stdout.lock();
            let _ = writeln!(out, "{data}");
            let _ = out.flush();
        }
        // Lines starting with ':' are keep-alive comments; anything else is
        // ignored.
    }
    Ok(())
}

fn cmd_kill() -> Result<()> {
    let Some(st) = daemon_status() else {
        println!("procman daemon is not running");
        return Ok(());
    };
    let pid = st["pid"]
        .as_u64()
        .map(|p| format!(" (pid {p})"))
        .unwrap_or_default();
    let resp = http("POST", "/api/shutdown", None)?;
    if !resp.ok() {
        bail!("{}", resp.error_message());
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
        if daemon_status().is_none() {
            println!("stopped procman daemon{pid}");
            return Ok(());
        }
    }
    bail!("procman daemon{pid} did not stop within 10s");
}
