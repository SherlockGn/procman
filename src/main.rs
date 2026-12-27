mod api;
mod cli;
mod db;
mod manager;
mod ports;
mod static_site;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use crate::api::{AppState, ShutdownTx};
use crate::manager::Manager;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = if args.first().map(String::as_str) == Some("daemon") {
        run_daemon()
    } else {
        cli::run(&args)
    };
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// Run the HTTP server in the foreground. Normally started hidden by the CLI
/// (`procman <command>` auto-spawns it); `procman daemon` runs it explicitly.
fn run_daemon() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let data_dir = data_dir()?;
        std::fs::create_dir_all(&data_dir)?;

        let db_path = data_dir.join("procman.db");
        let conn = db::open(&db_path)?;
        let mgr = Manager::new(conn, data_dir.clone())?;
        mgr.spawn_stats_sampler();

        let addr: SocketAddr = std::env::var("PROCMAN_ADDR")
            .unwrap_or_else(|_| "0.0.0.0:8787".to_string())
            .parse()
            .unwrap_or_else(|_| "0.0.0.0:8787".parse().unwrap());

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let shutdown: ShutdownTx = Arc::new(Mutex::new(Some(tx)));
        let state = AppState { mgr, shutdown };
        let app = api::router(state);

        let listener = tokio::net::TcpListener::bind(addr).await?;
        let port = addr.port();
        println!("ProcMan is running at http://{addr}");
        println!("Data directory: {}", data_dir.display());
        for line in lan_addresses() {
            println!("  LAN: http://{line}:{port}");
        }

        // `/api/shutdown` sends the signal. Give the HTTP reply a moment to
        // flush, then exit hard: a connected `logs -f` SSE stream would keep
        // a graceful shutdown waiting forever.
        tokio::spawn(async move {
            let _ = rx.await;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            println!("ProcMan daemon stopping");
            std::process::exit(0);
        });

        axum::serve(listener, app).await?;
        Ok(())
    })
}

/// Where the database and logs live. Override with `PROCMAN_DATA_DIR`.
pub(crate) fn data_dir() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("PROCMAN_DATA_DIR") {
        return Ok(PathBuf::from(p));
    }
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("APPDATA"))
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    Ok(PathBuf::from(base).join("procman"))
}

/// Non-loopback IPv4 addresses of this machine, for the startup banner.
fn lan_addresses() -> Vec<String> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    interfaces
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => {
                let ip = v4.ip;
                if ip.is_loopback() || ip.is_link_local() {
                    None
                } else {
                    Some(ip.to_string())
                }
            }
            _ => None,
        })
        .collect()
}
