use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

use crate::db::{self, EnvVar, ProcConfig, ProcKind};

/// Logical state of a managed process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Stopped,
    Running,
    Exited,
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Stopped => "stopped",
            State::Running => "running",
            State::Exited => "exited",
            State::Failed => "failed",
        }
    }
}

/// Live runtime information about a managed process.
#[derive(Debug)]
pub struct Runtime {
    pub state: State,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub child: Option<Child>,
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime {
            state: State::Stopped,
            pid: None,
            exit_code: None,
            error: None,
            started_at: None,
            child: None,
        }
    }
}

/// Serialised view of a process, config + runtime merged.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProcView {
    pub id: String,
    pub name: String,
    /// "exe" for a spawned program, "static" for a folder served by ProcMan.
    pub kind: String,
    pub exe_path: String,
    /// The folder served by a static site.
    pub root: Option<String>,
    pub port: Option<u16>,
    pub args: Vec<String>,
    pub envs: Vec<EnvVar>,
    pub cwd: Option<String>,
    pub auto_restart: bool,
    pub created_at: String,
    pub state: &'static str,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub uptime_secs: Option<i64>,
    /// Recent CPU usage in percent (can exceed 100 on multi-core machines).
    pub cpu: Option<f32>,
    /// Recent resident memory usage in bytes.
    pub memory_bytes: Option<u64>,
    /// TCP ports currently being listened on by the process or its children.
    pub ports: Vec<u16>,
}

/// A static site served by ProcMan itself.
struct StaticServer {
    /// Stops the server when the process is stopped.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Latest resource sample for a running process, keyed by pid.
#[derive(Debug, Clone)]
pub struct ProcStats {
    pub cpu: f32,
    pub memory_bytes: u64,
    pub ports: Vec<u16>,
}

struct Inner {
    db: Mutex<rusqlite::Connection>,
    runtime: Mutex<HashMap<String, Runtime>>,
    static_servers: Mutex<HashMap<String, StaticServer>>,
    logs_dir: PathBuf,
    restart_guard: Mutex<HashMap<String, (std::time::Instant, u32)>>,
    stats: Mutex<HashMap<u32, ProcStats>>,
}

/// Shared manager state: persistent config + live runtime.
/// Cheap to clone; clones share the same database and runtime tables.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

/// Windows creation flags: run in the background, in its own process group,
/// with no console window attached.
#[cfg(windows)]
const CREATE_FLAGS: u32 = 0x0000_0200 | 0x0800_0000; // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW

/// Maximum size of a single log file before it is rotated.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

static LOG_SEQ: AtomicU64 = AtomicU64::new(0);

impl Manager {
    pub fn new(db: rusqlite::Connection, data_dir: PathBuf) -> Result<Self> {
        let logs_dir = data_dir.join("logs");
        std::fs::create_dir_all(&logs_dir)?;
        Ok(Manager {
            inner: Arc::new(Inner {
                db: Mutex::new(db),
                runtime: Mutex::new(HashMap::new()),
                static_servers: Mutex::new(HashMap::new()),
                logs_dir,
                restart_guard: Mutex::new(HashMap::new()),
                stats: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// Start the background thread that samples CPU and memory for all
    /// running managed processes once per second.
    pub fn spawn_stats_sampler(&self) {
        let mgr = self.clone();
        std::thread::spawn(move || {
            use sysinfo::{Pid, ProcessesToUpdate, System};
            let Ok(mut sys) = System::new() else {
                return;
            };
            loop {
                let mut pids: Vec<u32> = {
                    let rt = mgr.inner.runtime.lock().unwrap();
                    rt.values()
                        .filter(|r| r.state == State::Running)
                        .filter_map(|r| r.pid)
                        .collect()
                };
                // Also sample the daemon itself so its own CPU and memory can
                // be shown next to the managed processes.
                let self_pid = std::process::id();
                if !pids.contains(&self_pid) {
                    pids.push(self_pid);
                }
                let sys_pids: Vec<Pid> = pids.iter().map(|p| Pid::from_u32(*p)).collect();
                if !sys_pids.is_empty() {
                    sys.refresh_processes(ProcessesToUpdate::Some(&sys_pids), true);
                }
                let ports = crate::ports::listening_ports(&pids);
                let mut map = HashMap::new();
                for pid in &pids {
                    if let Some(proc_) = sys.process(Pid::from_u32(*pid)) {
                        map.insert(
                            *pid,
                            ProcStats {
                                cpu: proc_.cpu_usage(),
                                memory_bytes: proc_.memory(),
                                ports: ports.get(pid).cloned().unwrap_or_default(),
                            },
                        );
                    }
                }
                *mgr.inner.stats.lock().unwrap() = map;
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
    }

    pub fn data_dir(&self) -> PathBuf {
        self.inner.logs_dir.parent().unwrap().to_path_buf()
    }

    /// Latest CPU and memory sample of the daemon process itself.
    pub fn daemon_stats(&self) -> (Option<f32>, Option<u64>) {
        let pid = std::process::id();
        let stats = self.inner.stats.lock().unwrap();
        match stats.get(&pid) {
            Some(s) => (Some(s.cpu), Some(s.memory_bytes)),
            None => (None, None),
        }
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.inner.logs_dir.join(format!("{id}.log"))
    }

    // ---- config CRUD -------------------------------------------------

    pub fn list(&self) -> Result<Vec<ProcView>> {
        let configs = {
            let conn = self.inner.db.lock().unwrap();
            db::list(&conn)?
        };
        // Never hold the db lock while taking the runtime lock.
        Ok(configs.into_iter().map(|c| self.view(c)).collect())
    }

    pub fn get_config(&self, id: &str) -> Result<Option<ProcConfig>> {
        let conn = self.inner.db.lock().unwrap();
        Ok(db::get(&conn, id)?)
    }

    pub fn create(&self, new: db::NewProc) -> Result<ProcConfig> {
        let kind = new.kind;
        let root = new
            .root
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        let exe_path = new.exe_path.trim().to_string();
        let name = if new.name.trim().is_empty() {
            match kind {
                ProcKind::Static => root.as_deref().map(folder_name).unwrap_or_default(),
                ProcKind::Exe => derive_name(&exe_path),
            }
        } else {
            new.name.trim().to_string()
        };
        let cfg = ProcConfig {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            kind,
            exe_path,
            root,
            port: new.port.filter(|&p| p != 0),
            args: new.args.into_iter().filter(|a| !a.is_empty()).collect(),
            envs: new
                .envs
                .into_iter()
                .filter(|e| !e.key.trim().is_empty())
                .collect(),
            cwd: new.cwd.filter(|c| !c.trim().is_empty()),
            auto_restart: new.auto_restart,
            created_at: Utc::now().to_rfc3339(),
        };
        match cfg.kind {
            ProcKind::Static => {
                if cfg.root.is_none() {
                    return Err(anyhow!("a folder is required for a static site"));
                }
                if cfg.port.is_none() {
                    return Err(anyhow!("a port is required for a static site"));
                }
            }
            ProcKind::Exe => {
                if cfg.exe_path.is_empty() {
                    return Err(anyhow!("executable path is required"));
                }
            }
        }
        let conn = self.inner.db.lock().unwrap();
        db::insert(&conn, &cfg)?;
        Ok(cfg)
    }

    pub fn update(&self, id: &str, upd: db::UpdateProc) -> Result<ProcConfig> {
        let conn = self.inner.db.lock().unwrap();
        let mut cfg = db::get(&conn, id)?.ok_or_else(|| anyhow!("process not found"))?;
        if let Some(v) = upd.name {
            if !v.trim().is_empty() {
                cfg.name = v.trim().to_string();
            }
        }
        if let Some(v) = upd.kind {
            cfg.kind = v;
        }
        if let Some(v) = upd.exe_path {
            if !v.trim().is_empty() {
                cfg.exe_path = v.trim().to_string();
            }
        }
        if let Some(v) = upd.root {
            cfg.root = v.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        }
        if let Some(v) = upd.port {
            cfg.port = v.filter(|&p| p != 0);
        }
        if let Some(v) = upd.args {
            cfg.args = v.into_iter().filter(|a| !a.is_empty()).collect();
        }
        if let Some(v) = upd.envs {
            cfg.envs = v.into_iter().filter(|e| !e.key.trim().is_empty()).collect();
        }
        if let Some(v) = upd.cwd {
            cfg.cwd = v.filter(|c| !c.trim().is_empty());
        }
        if let Some(v) = upd.auto_restart {
            cfg.auto_restart = v;
        }
        db::update(&conn, &cfg)?;
        Ok(cfg)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.stop(id)?;
        {
            let conn = self.inner.db.lock().unwrap();
            db::delete(&conn, id)?;
        }
        let _ = std::fs::remove_file(self.log_path(id));
        Ok(())
    }

    // ---- lifecycle ---------------------------------------------------

    pub fn start(&self, id: &str) -> Result<()> {
        let cfg = self
            .get_config(id)?
            .ok_or_else(|| anyhow!("process not found"))?;

        {
            let rt = self.inner.runtime.lock().unwrap();
            if let Some(r) = rt.get(id) {
                if r.state == State::Running {
                    return Err(anyhow!("process is already running"));
                }
            }
        }

        if cfg.kind == ProcKind::Static {
            return self.start_static(id, &cfg);
        }

        let exe = PathBuf::from(&cfg.exe_path);
        if !exe.exists() {
            self.set_failed(id, format!("executable not found: {}", cfg.exe_path));
            return Err(anyhow!("executable not found: {}", cfg.exe_path));
        }

        let mut cmd = Command::new(&exe);
        cmd.args(&cfg.args);
        for e in &cfg.envs {
            cmd.env(&e.key, &e.value);
        }
        if let Some(cwd) = &cfg.cwd {
            if Path::new(cwd).is_dir() {
                cmd.current_dir(cwd);
            }
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_FLAGS);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.set_failed(id, format!("failed to spawn: {e}"));
                return Err(anyhow!("failed to spawn {}: {e}", cfg.exe_path));
            }
        };

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        {
            let mut rt = self.inner.runtime.lock().unwrap();
            let entry = rt.entry(id.to_string()).or_default();
            entry.state = State::Running;
            entry.pid = Some(pid);
            entry.exit_code = None;
            entry.error = None;
            entry.started_at = Some(Utc::now());
            entry.child = Some(child);
        }

        let log_path = self.log_path(id);
        if let Some(out) = stdout {
            spawn_reader(out, log_path.clone(), "stdout");
        }
        if let Some(err) = stderr {
            spawn_reader(err, log_path, "stderr");
        }

        self.watch_exit(id);
        Ok(())
    }

    /// Serve a folder of static files from ProcMan itself.
    fn start_static(&self, id: &str, cfg: &ProcConfig) -> Result<()> {
        let root = cfg
            .root
            .clone()
            .ok_or_else(|| anyhow!("a folder is required for a static site"))?;
        let dir = PathBuf::from(&root);
        if !dir.is_dir() {
            let msg = format!("folder not found: {root}");
            self.set_failed(id, msg.clone());
            return Err(anyhow!(msg));
        }
        let port = cfg
            .port
            .ok_or_else(|| anyhow!("a port is required for a static site"))?;

        // Bind before reporting success so a busy port is an error right away.
        let listener = match std::net::TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => l,
            Err(e) => {
                let msg = format!("failed to bind port {port}: {e}");
                self.set_failed(id, msg.clone());
                return Err(anyhow!(msg));
            }
        };
        let _ = listener.set_nonblocking(true);

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let app = crate::static_site::router(dir);
        let log_path = self.log_path(id);
        let thread = std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    append_line(&log_path, &format!("failed to start runtime: {e}\n"));
                    return;
                }
            };
            rt.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(l) => l,
                    Err(e) => {
                        append_line(&log_path, &format!("failed to use listener: {e}\n"));
                        return;
                    }
                };
                let server = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = stop_rx.await;
                    });
                let _ = server.await;
            });
        });

        self.inner
            .static_servers
            .lock()
            .unwrap()
            .insert(id.to_string(), StaticServer {
                stop: Some(stop_tx),
                thread: Some(thread),
            });

        {
            let mut rt = self.inner.runtime.lock().unwrap();
            let entry = rt.entry(id.to_string()).or_default();
            entry.state = State::Running;
            entry.pid = None;
            entry.exit_code = None;
            entry.error = None;
            entry.started_at = Some(Utc::now());
            entry.child = None;
        }
        Ok(())
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        // A static site is served inside this process, so it has to be
        // shut down separately from the spawned children.
        let server = {
            let mut servers = self.inner.static_servers.lock().unwrap();
            servers.remove(id)
        };
        if let Some(mut server) = server {
            if let Some(tx) = server.stop.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = server.thread.take() {
                let _ = handle.join();
            }
        }

        let child = {
            let mut rt = self.inner.runtime.lock().unwrap();
            rt.entry(id.to_string()).or_default().child.take()
        };

        if let Some(mut c) = child {
            let pid = c.id();
            kill_tree(pid);
            let _ = c.wait();
        }

        let mut rt = self.inner.runtime.lock().unwrap();
        let entry = rt.entry(id.to_string()).or_default();
        entry.state = State::Stopped;
        entry.pid = None;
        entry.child = None;
        entry.started_at = None;
        entry.error = None;
        entry.exit_code = None;
        Ok(())
    }

    pub fn restart(&self, id: &str) -> Result<()> {
        self.stop(id)?;
        std::thread::sleep(std::time::Duration::from_millis(200));
        self.start(id)
    }

    /// Spawn a thread that waits for the process to exit and updates its state.
    fn watch_exit(&self, id: &str) {
        let mgr = self.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let exit = {
                    let mut rt = mgr.inner.runtime.lock().unwrap();
                    let Some(entry) = rt.get_mut(&id) else { return };
                    let Some(child) = entry.child.as_mut() else { return };
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            entry.state = State::Exited;
                            entry.exit_code = status.code();
                            entry.pid = None;
                            entry.child = None;
                            entry.started_at = None;
                            Some(true)
                        }
                        Ok(None) => None,
                        Err(_) => Some(false),
                    }
                };
                let Some(restart) = exit else { continue };
                if !restart {
                    return;
                }
                // Release the runtime lock before touching the database.
                let auto = mgr
                    .get_config(&id)
                    .ok()
                    .flatten()
                    .map(|c| c.auto_restart)
                    .unwrap_or(false);
                if auto && mgr.allow_restart(&id) {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    let _ = mgr.restart(&id);
                }
                return;
            }
        });
    }

    /// Throttle automatic restarts: at most 5 within a 10 second window.
    fn allow_restart(&self, id: &str) -> bool {
        let mut guard = self.inner.restart_guard.lock().unwrap();
        let now = std::time::Instant::now();
        let entry = guard.entry(id.to_string()).or_insert((now, 0));
        let (t, count) = *entry;
        if now.duration_since(t) > std::time::Duration::from_secs(10) {
            *entry = (now, 1);
            true
        } else if count < 5 {
            entry.1 = count + 1;
            true
        } else {
            false
        }
    }

    fn set_failed(&self, id: &str, msg: String) {
        let mut rt = self.inner.runtime.lock().unwrap();
        let entry = rt.entry(id.to_string()).or_default();
        entry.state = State::Failed;
        entry.error = Some(msg);
        entry.pid = None;
    }

    // ---- views -------------------------------------------------------

    pub fn view(&self, cfg: ProcConfig) -> ProcView {
        let rt = self.inner.runtime.lock().unwrap();
        let r = rt.get(&cfg.id);
        let (state, pid, exit_code, error, started_at) = match r {
            Some(r) => (
                r.state,
                r.pid,
                r.exit_code,
                r.error.clone(),
                r.started_at,
            ),
            None => (State::Stopped, None, None, None, None),
        };
        let uptime = started_at.map(|s| (Utc::now() - s).num_seconds());
        let stats = if state == State::Running {
            pid.and_then(|p| self.inner.stats.lock().unwrap().get(&p).cloned())
        } else {
            None
        };
        // A static site runs inside this process, so there is no child pid to
        // inspect: the port comes from the configuration instead.
        let ports = if cfg.kind == ProcKind::Static {
            if state == State::Running {
                cfg.port.into_iter().collect()
            } else {
                Vec::new()
            }
        } else {
            stats.as_ref().map(|s| s.ports.clone()).unwrap_or_default()
        };
        ProcView {
            id: cfg.id,
            name: cfg.name,
            kind: cfg.kind.as_str().to_string(),
            exe_path: cfg.exe_path,
            root: cfg.root,
            port: cfg.port,
            args: cfg.args,
            envs: cfg.envs,
            cwd: cfg.cwd,
            auto_restart: cfg.auto_restart,
            created_at: cfg.created_at,
            state: state.as_str(),
            pid,
            exit_code,
            error,
            started_at: started_at.map(|s| s.to_rfc3339()),
            uptime_secs: uptime,
            cpu: stats.as_ref().map(|s| s.cpu),
            memory_bytes: stats.as_ref().map(|s| s.memory_bytes),
            ports,
        }
    }

    /// Read the last `n` lines of a process log.
    pub fn tail_log(&self, id: &str, n: usize) -> Vec<String> {
        let path = self.log_path(id);
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let lines: Vec<&str> = content.lines().collect();
        let start = lines.len().saturating_sub(n);
        lines[start..].iter().map(|s| s.to_string()).collect()
    }

    pub fn clear_log(&self, id: &str) {
        let _ = std::fs::write(self.log_path(id), "");
    }
}

fn derive_name(exe: &str) -> String {
    Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| exe.to_string())
}

/// Name of a folder, used as the default name of a static site.
fn folder_name(dir: &str) -> String {
    Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.to_string())
}

/// Spawn a thread that copies a child stream into the log file.
fn spawn_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    log_path: PathBuf,
    stream: &'static str,
) {
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines() {
            let Ok(line) = line else { break };
            let seq = LOG_SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f");
            let entry = format!("[{ts}] [{stream}#{seq}] {line}\n");
            append_line(&log_path, &entry);
        }
    });
}

fn append_line(path: &Path, text: &str) {
    use std::io::Write;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(text.as_bytes());
    }
}

/// Kill a process and all of its children.
#[cfg(windows)]
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(windows))]
fn kill_tree(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
