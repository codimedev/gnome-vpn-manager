//! `nm-v2ray-helper` — unprivileged system-bus service.
//!
//! Owns subscription downloads, parsing, the server cache and latency probing,
//! so that both the privileged plugin process and the GTK editor share one
//! implementation.

mod fetch;
mod service;
mod store;

use std::sync::Arc;

use zbus::Connection;

use crate::service::Helper;
use crate::store::Store;

/// State directory. `NM_V2RAY_STATE_DIR` is used by tests and local runs.
const DEFAULT_STATE_DIR: &str = nm_v2ray_nm::STATE_DIR;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::env::var_os("NO_COLOR").is_none())
        .init();

    if let Err(error) = run().await {
        tracing::error!("fatal: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let state_dir =
        std::env::var("NM_V2RAY_STATE_DIR").unwrap_or_else(|_| DEFAULT_STATE_DIR.to_string());

    let store = Arc::new(Store::new(&state_dir));
    tracing::info!("state directory: {}", store.dir().display());

    let connection = Connection::system().await?;
    connection
        .object_server()
        .at(nm_v2ray_nm::HELPER_PATH, Helper::new(store))
        .await?;
    connection.request_name(nm_v2ray_nm::HELPER_SERVICE).await?;

    tracing::info!("{} ready on the system bus", nm_v2ray_nm::HELPER_SERVICE);

    std::future::pending::<()>().await;
    Ok(())
}
