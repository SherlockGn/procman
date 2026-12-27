use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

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
    pub exe_path: String,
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
    pub exe_path: String,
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
    pub exe_path: Option<String>,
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
             exe_path     TEXT NOT NULL,
             args         TEXT NOT NULL DEFAULT '[]',
             envs         TEXT NOT NULL DEFAULT '[]',
             cwd          TEXT,
             auto_restart INTEGER NOT NULL DEFAULT 0,
             created_at   TEXT NOT NULL
         );",
    )
    .context("init schema")?;
    // Migrate databases created before the `port` column existed.
    let has_port = {
        let mut stmt = conn.prepare("PRAGMA table_info(processes)")?;
        let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let found = cols.filter_map(|c| c.ok()).any(|c| c == "port");
        found
    };
    if !has_port {
        conn.execute("ALTER TABLE processes ADD COLUMN port INTEGER", [])
            .context("add port column")?;
    }
    Ok(conn)
}

fn decode_vec<T: for<'de> Deserialize<'de>>(raw: &str) -> Vec<T> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn row_to_config(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProcConfig> {
    let args: String = row.get(4)?;
    let envs: String = row.get(5)?;
    let port: Option<i64> = row.get(3)?;
    Ok(ProcConfig {
        id: row.get(0)?,
        name: row.get(1)?,
        exe_path: row.get(2)?,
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
        "SELECT id, name, exe_path, port, args, envs, cwd, auto_restart, created_at
         FROM processes ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map([], row_to_config)?;
    rows.collect()
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<ProcConfig>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, exe_path, port, args, envs, cwd, auto_restart, created_at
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
        "INSERT INTO processes (id, name, exe_path, port, args, envs, cwd, auto_restart, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            cfg.id,
            cfg.name,
            cfg.exe_path,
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
         SET name = ?2, exe_path = ?3, port = ?4, args = ?5, envs = ?6, cwd = ?7, auto_restart = ?8
         WHERE id = ?1",
        params![
            cfg.id,
            cfg.name,
            cfg.exe_path,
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
