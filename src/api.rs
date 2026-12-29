use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::db::{NewProc, UpdateProc};
use crate::manager::Manager;

#[derive(RustEmbed)]
#[folder = "web/dist"]
struct Assets;

/// Fires once when the daemon has been asked to shut down.
pub type ShutdownTx = Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>;

#[derive(Clone)]
pub struct AppState {
    pub mgr: Manager,
    pub shutdown: ShutdownTx,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/processes", get(list_processes).post(create_process))
        .route(
            "/api/processes/{id}",
            get(get_process).put(update_process).delete(delete_process),
        )
        .route("/api/processes/{id}/start", post(start_process))
        .route("/api/processes/{id}/stop", post(stop_process))
        .route("/api/processes/{id}/restart", post(restart_process))
        .route(
            "/api/processes/{id}/logs",
            get(get_logs).delete(clear_logs),
        )
        .route("/api/processes/{id}/logs/stream", get(stream_logs))
        .route("/api/fs", get(browse_fs))
        .route("/api/status", get(status))
        .route("/api/shutdown", post(shutdown))
        .fallback(static_handler)
        .with_state(state)
}

// ---- helpers -------------------------------------------------------------

fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (
        code,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

fn ok_json<T: Serialize>(value: T) -> Response {
    Json(value).into_response()
}

// ---- handlers ------------------------------------------------------------

async fn status(State(st): State<AppState>) -> Response {
    let (cpu, memory_bytes) = st.mgr.daemon_stats();
    ok_json(serde_json::json!({
        "ok": true,
        "pid": std::process::id(),
        "data_dir": st.mgr.data_dir().to_string_lossy(),
        "cpu": cpu,
        "memory_bytes": memory_bytes,
    }))
}

/// Stop every running managed process, then tell the daemon to exit.
async fn shutdown(State(st): State<AppState>) -> Response {
    if let Ok(list) = st.mgr.list() {
        for p in list {
            if p.state == "running" {
                let _ = st.mgr.stop(&p.id);
            }
        }
    }
    let tx = st.shutdown.lock().unwrap().take();
    if let Some(tx) = tx {
        let _ = tx.send(());
    }
    ok_json(serde_json::json!({ "ok": true }))
}

async fn list_processes(State(st): State<AppState>) -> Response {
    match st.mgr.list() {
        Ok(list) => ok_json(list),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn get_process(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    match st.mgr.get_config(&id) {
        Ok(Some(cfg)) => ok_json(st.mgr.view(cfg)),
        Ok(None) => err(StatusCode::NOT_FOUND, "process not found"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn create_process(State(st): State<AppState>, Json(body): Json<NewProc>) -> Response {
    match st.mgr.create(body) {
        Ok(cfg) => {
            let view = st.mgr.view(cfg);
            (StatusCode::CREATED, Json(view)).into_response()
        }
        Err(e) => err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn update_process(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(body): Json<UpdateProc>,
) -> Response {
    match st.mgr.update(&id, body) {
        Ok(cfg) => {
            let view = st.mgr.view(cfg);
            ok_json(view)
        }
        Err(e) => err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn delete_process(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    match st.mgr.delete(&id) {
        Ok(()) => ok_json(serde_json::json!({ "deleted": id })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn start_process(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    match st.mgr.start(&id) {
        Ok(()) => ok_json(serde_json::json!({ "started": id })),
        Err(e) => err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn stop_process(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    match st.mgr.stop(&id) {
        Ok(()) => ok_json(serde_json::json!({ "stopped": id })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn restart_process(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    match st.mgr.restart(&id) {
        Ok(()) => ok_json(serde_json::json!({ "restarted": id })),
        Err(e) => err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(default = "default_lines")]
    lines: usize,
}

fn default_lines() -> usize {
    500
}

async fn get_logs(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
    Query(q): Query<LogQuery>,
) -> Response {
    ok_json(serde_json::json!({
        "id": id,
        "lines": st.mgr.tail_log(&id, q.lines.clamp(1, 10_000)),
    }))
}

async fn clear_logs(State(st): State<AppState>, AxPath(id): AxPath<String>) -> Response {
    st.mgr.clear_log(&id);
    ok_json(serde_json::json!({ "cleared": id }))
}

/// Server-sent events: tail the log file, pushing new lines as they appear.
#[derive(Deserialize)]
struct StreamQuery {
    /// When true the stream starts at the current end of the file.
    /// Accepts `1`/`true`.
    #[serde(default)]
    tail: String,
}

impl StreamQuery {
    fn tail(&self) -> bool {
        matches!(self.tail.trim(), "1" | "true" | "yes")
    }
}

async fn stream_logs(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
    Query(q): Query<StreamQuery>,
) -> Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>> {
    let path = st.mgr.log_path(&id);
    let tail = q.tail();

    let stream = async_stream::stream! {
        let mut offset: u64 = 0;
        let mut first = true;
        loop {
            if let Ok(mut file) = tokio::fs::File::open(&path).await {
                let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
                if first && tail {
                    offset = len;
                }
                first = false;
                if len < offset {
                    // Log was rotated or truncated: start over.
                    offset = 0;
                }
                if len > offset {
                    if file.seek(std::io::SeekFrom::Start(offset)).await.is_ok() {
                        let mut buf = Vec::new();
                        if file.read_to_end(&mut buf).await.is_ok() {
                            offset += buf.len() as u64;
                            let text = String::from_utf8_lossy(&buf).to_string();
                            for line in text.split_inclusive('\n') {
                                let line = line.trim_end_matches(['\r', '\n']);
                                if line.is_empty() { continue; }
                                yield Ok(Event::default().data(line.to_string()));
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
    };

    Sse::new(stream).keep_alive(KeepAlive::default())
}

// ---- filesystem browser --------------------------------------------------

#[derive(Serialize)]
struct FsEntry {
    name: String,
    path: String,
    is_dir: bool,
}

#[derive(Serialize)]
struct FsListing {
    path: String,
    parent: Option<String>,
    dirs: Vec<FsEntry>,
    files: Vec<FsEntry>,
}

#[derive(Deserialize)]
struct FsQuery {
    #[serde(default)]
    path: String,
}

#[cfg(windows)]
fn drive_roots() -> Vec<FsEntry> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        if Path::new(&root).exists() {
            out.push(FsEntry {
                name: format!("{}:", letter as char),
                path: root,
                is_dir: true,
            });
        }
    }
    out
}

#[cfg(not(windows))]
fn drive_roots() -> Vec<FsEntry> {
    vec![FsEntry {
        name: "/".into(),
        path: "/".into(),
        is_dir: true,
    }]
}

async fn browse_fs(Query(q): Query<FsQuery>) -> Response {
    let raw = q.path.trim().to_string();
    if raw.is_empty() {
        return ok_json(FsListing {
            path: String::new(),
            parent: None,
            dirs: drive_roots(),
            files: Vec::new(),
        });
    }

    let path = PathBuf::from(&raw);
    if !path.is_dir() {
        return err(StatusCode::BAD_REQUEST, "not a directory");
    }

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&path) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let is_dir = e.path().is_dir();
            if is_dir {
                dirs.push(FsEntry {
                    name,
                    path: e.path().to_string_lossy().to_string(),
                    is_dir: true,
                });
            } else {
                let lower = name.to_lowercase();
                if lower.ends_with(".exe")
                    || lower.ends_with(".bat")
                    || lower.ends_with(".cmd")
                    || lower.ends_with(".com")
                {
                    files.push(FsEntry {
                        name,
                        path: e.path().to_string_lossy().to_string(),
                        is_dir: false,
                    });
                }
            }
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|p| !p.is_empty());

    ok_json(FsListing {
        path: path.to_string_lossy().to_string(),
        parent,
        dirs,
        files,
    })
}

// ---- static assets -------------------------------------------------------

async fn static_handler(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };

    let asset = Assets::get(path).or_else(|| {
        // SPA fallback: unknown routes without a file extension serve the app.
        if Path::new(path).extension().is_none() {
            Assets::get("index.html")
        } else {
            None
        }
    });

    match asset {
        Some(file) => {
            let mime = mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from(file.data.into_owned()))
                .unwrap()
        }
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}
