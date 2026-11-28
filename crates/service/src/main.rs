//! `nm-v2ray-service` — the NetworkManager VPN plugin process.
//!
//! NetworkManager spawns this binary from `nm-v2ray-service.name` and waits for
//! it to own the bus name given by `--bus-name` (with
//! `supports-multiple-connections=true` the name is suffixed per activation).
//! The plugin then implements `org.freedesktop.NetworkManager.VPN.Plugin`.

mod activation;
mod direct;
mod engine;
mod helper;
mod plugin;
mod profile;

use std::sync::Arc;

use zbus::Connection;

use crate::plugin::{Ctx, VpnPlugin, STATE_INIT};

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
    let bus_name = bus_name_from_args();
    let connection = Connection::system().await?;
    let ctx = Arc::new(Ctx::new(connection.clone()));

    connection
        .object_server()
        .at(nm_v2ray_nm::VPN_PLUGIN_PATH, VpnPlugin::new(ctx.clone()))
        .await?;
    connection.request_name(bus_name.as_str()).await?;

    tracing::info!("{bus_name} ready on the system bus");
    ctx.emit_state(STATE_INIT).await;

    std::future::pending::<()>().await;
    Ok(())
}

/// NetworkManager passes `--bus-name <name>`; without it fall back to the
/// service name from the `.name` file.
fn bus_name_from_args() -> String {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--bus-name" {
            if let Some(name) = args.next() {
                return name;
            }
        } else if let Some(name) = arg.strip_prefix("--bus-name=") {
            return name.to_string();
        }
    }
    nm_v2ray_nm::VPN_SERVICE.to_string()
}
