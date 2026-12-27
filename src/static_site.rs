//! A tiny static file server.
//!
//! Used for the "static site" kind: ProcMan serves the files of a folder
//! itself, so no extra runtime (node, python, …) has to be installed.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::Response;
use axum::Router;

/// Build a router that serves the files under `root`.
pub fn router(root: PathBuf) -> Router {
    Router::new().fallback(move |uri: Uri| {
        let root = root.clone();
        async move { serve(root, uri).await }
    })
}

/// Resolve a request path inside `root` and return the response.
async fn serve(root: PathBuf, uri: Uri) -> Response {
    let decoded = percent_decode(uri.path());
    let trimmed = decoded.trim_start_matches('/');
    let trimmed = trimmed.trim_end_matches('/');

    if trimmed.is_empty() {
        return serve_file(&root, &root.join("index.html"), true).await;
    }

    // Reject anything that tries to climb out of the served folder.
    let mut target = root.clone();
    let mut segments = 0usize;
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return not_found();
        }
        target.push(segment);
        segments += 1;
    }
    if segments == 0 {
        return serve_file(&root, &root.join("index.html"), true).await;
    }

    if target.is_dir() {
        let index = target.join("index.html");
        if index.is_file() {
            return serve_file(&root, &index, true).await;
        }
        return dir_listing(&root, &target).await;
    }

    if target.is_file() {
        return serve_file(&root, &target, false).await;
    }

    // Single page apps: unknown routes without a file extension fall back to
    // the entry page.
    let last = trimmed.rsplit('/').next().unwrap_or_default();
    if Path::new(last).extension().is_none() {
        let index = root.join("index.html");
        if index.is_file() {
            return serve_file(&root, &index, true).await;
        }
    }

    not_found()
}

/// Send a file, guessing its content type from the name.
async fn serve_file(root: &Path, file: &Path, is_index: bool) -> Response {
    // Never serve anything outside of the root folder.
    let Ok(canonical_root) = root.canonicalize() else {
        return not_found();
    };
    let Ok(canonical_file) = file.canonicalize() else {
        return not_found();
    };
    if !canonical_file.starts_with(&canonical_root) {
        return not_found();
    }

    let Ok(bytes) = tokio::fs::read(&canonical_file).await else {
        return not_found();
    };

    let mime = mime_guess::from_path(&canonical_file)
        .first_or_octet_stream()
        .to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, if is_index { "no-cache" } else { "public, max-age=60" })
        .body(Body::from(bytes))
        .unwrap()
}

/// A minimal listing of a folder that has no index page.
async fn dir_listing(root: &Path, dir: &Path) -> Response {
    let mut entries: Vec<(String, bool)> = Vec::new();
    if let Ok(mut read) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(e)) = read.next_entry().await {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let is_dir = e.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
            entries.push((name, is_dir));
        }
    }
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let title = dir
        .strip_prefix(root)
        .unwrap_or(dir)
        .to_string_lossy()
        .to_string();
    let mut html = String::new();
    html.push_str("<!doctype html><html><head><meta charset=\"utf-8\">");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    html.push_str(&format!("<title>{title}</title>"));
    html.push_str(
        "<style>body{font-family:system-ui,sans-serif;background:#0d1117;color:#e6edf3;padding:20px;\
         }a{color:#2f81f7;text-decoration:none;display:block;padding:6px 0}\
         a:hover{text-decoration:underline}h1{font-size:16px;color:#7d8590;font-weight:600}</style>",
    );
    html.push_str("</head><body>");
    html.push_str(&format!("<h1>{title}</h1>"));
    html.push_str("<a href=\"../\">../</a>");
    for (name, is_dir) in entries {
        let label = if is_dir {
            format!("{name}/")
        } else {
            name.clone()
        };
        html.push_str(&format!("<a href=\"{name}\">{label}</a>"));
    }
    html.push_str("</body></html>");

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(html))
        .unwrap()
}

fn not_found() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from("not found"))
        .unwrap()
}

/// Decode `%XX` escapes in a request path.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                    }
                    None => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
