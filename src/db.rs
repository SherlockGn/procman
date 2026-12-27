use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// What kind of thing a managed entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProcKind {
    /// An external executable that is spawned and watched.
    #[default]
    Exe,
    /// A folder of static files that ProcMan serves itself.
    Static,
}

impl ProcKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProcKind::Exe => "exe",
            ProcKind::Static => "static",
        }
    }
}

/// One environment variable override for a managed process.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnvVar {
    pub key: String,
    pub value: String,
}

/// Persisted configuration of a managed process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcConfig {
    pub id: String,
    pub name: String,
    pub kind: ProcKind,
    /// The executable to spawn. Empty for static sites.
    pub exe_path: String,
    /// The folder to serve. Only used by static sites.
    #[serde(default)]
    pub root: Option<String>,
    /// Display-only port; used to link the process name to http://host:port.
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub envs: Vec<EnvVar>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub auto_restart: bool,
    pub created_at: String,
}

/// What the user sends when creating a process.
#[derive(Debug, Clone, Deserialize)]
pub struct NewProc {
    pub name: String,
    #[serde(default)]
    pub kind: ProcKind,
    pub exe_path: String,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub envs: Vec<EnvVar>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub auto_restart: bool,
}

/// Distinguish "field missing" (keep current value) from an explicit `null`
/// (clear the value) for `Option<Option<T>>` fields.
fn double_option<'de, T, D>(de: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(de).map(Some)
}

/// What the user sends when updating a process. All fields are optional
/// so a partial update keeps the stored values.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProc {
    pub name: Option<String>,
    pub kind: Option<ProcKind>,
    pub exe_path: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub root: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub port: Option<Option<u16>>,
    pub args: Option<Vec<String>>,
    pub envs: Option<Vec<EnvVar>>,
    #[serde(default, deserialize_with = "double_option")]
    pub cwd: Option<Option<String>>,
    pub auto_restart: Option<bool>,
}

pub fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path).context("open sqlite database")?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS processes (
             id           TEXT PRIMARY KEY,
             name         TEXT NOT NULL,
             kind         TEXT NOT NULL DEFAULT 'exe',
             exe_path     TEXT NOT NULL,
             root         TEXT,
             args         TEXT NOT NULL DEFAULT '[]',
             envs         TEXT NOT NULL DEFAULT '[]',
             cwd          TEXT,
             auto_restart INTEGER NOT NULL DEFAULT 0,
             created_at   TEXT NOT NULL
         );",
    )
    .context("init schema")?;
    // Migrate databases created before these columns existed.
    let columns = {
        let mut stmt = conn.prepare("PRAGMA table_info(processes)")?;
        let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
        cols.filter_map(|c| c.ok()).collect::<Vec<String>>()
    };
    if !columns.iter().any(|c| c == "port") {
        conn.execute("ALTER TABLE processes ADD COLUMN port INTEGER", [])
            .context("add port column")?;
    }
    if !columns.iter().any(|c| c == "kind") {
        conn.execute(
            "ALTER TABLE processes ADD COLUMN kind TEXT NOT NULL DEFAULT 'exe'",
            [],
        )
        .context("add kind column")?;
    }
    if !columns.iter().any(|c| c == "root") {
        conn.execute("ALTER TABLE processes ADD COLUMN root TEXT", [])
            .context("add root column")?;
    }
    Ok(conn)
}

fn decode_vec<T: for<'de> Deserialize<'de>>(raw: &str) -> Vec<T> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn decode_kind(raw: &str) -> ProcKind {
    match raw {
        "static" => ProcKind::Static,
        _ => ProcKind::Exe,
    }
}

fn row_to_config(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProcConfig> {
    let args: String = row.get(4)?;
    let envs: String = row.get(5)?;
    let port: Option<i64> = row.get(3)?;
    let kind: String = row.get(9)?;
    Ok(ProcConfig {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: decode_kind(&kind),
        exe_path: row.get(2)?,
        root: row.get(10)?,
        port: port.and_then(|p| u16::try_from(p).ok()),
        args: decode_vec(&args),
        envs: decode_vec(&envs),
        cwd: row.get(6)?,
        auto_restart: row.get(7)?,
        created_at: row.get(8)?,
    })
}

pub fn list(conn: &Connection) -> rusqlite::Result<Vec<ProcConfig>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, exe_path, port, args, envs, cwd, auto_restart, created_at, kind, root
         FROM processes ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map([], row_to_config)?;
    rows.collect()
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<ProcConfig>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, exe_path, port, args, envs, cwd, auto_restart, created_at, kind, root
         FROM processes WHERE id = ?1",
    )?;
    let mut rows = stmt.query_map(params![id], row_to_config)?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

pub fn insert(conn: &Connection, cfg: &ProcConfig) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO processes (id, name, kind, exe_path, root, port, args, envs, cwd, auto_restart, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            cfg.id,
            cfg.name,
            cfg.kind.as_str(),
            cfg.exe_path,
            cfg.root,
            cfg.port.map(i64::from),
            serde_json::to_string(&cfg.args).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&cfg.envs).unwrap_or_else(|_| "[]".into()),
            cfg.cwd,
            cfg.auto_restart as i64,
            cfg.created_at,
        ],
    )?;
    Ok(())
}

pub fn update(conn: &Connection, cfg: &ProcConfig) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE processes
         SET name = ?2, kind = ?3, exe_path = ?4, root = ?5, port = ?6, args = ?7, envs = ?8,
             cwd = ?9, auto_restart = ?10
         WHERE id = ?1",
        params![
            cfg.id,
            cfg.name,
            cfg.kind.as_str(),
            cfg.exe_path,
            cfg.root,
            cfg.port.map(i64::from),
            serde_json::to_string(&cfg.args).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&cfg.envs).unwrap_or_else(|_| "[]".into()),
            cfg.cwd,
            cfg.auto_restart as i64,
        ],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM processes WHERE id = ?1", params![id])
}
