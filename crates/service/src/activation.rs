//! Activation task: subscription → probe → selection → Xray → NetworkManager.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;

use nm_v2ray_core::{parse_link, select, Probe, RoutingOptions, Server, TunOptions};
use serde::Deserialize;
use zbus::zvariant::Variant;

use crate::direct::DirectApps;
use crate::engine::{Engine, DEFAULT_ENGINE};
use crate::helper::HelperProxy;
use crate::plugin::{Ctx, FAILURE_CONNECT_FAILED, STATE_STARTED, STATE_STARTING, STATE_STOPPED};
use crate::profile::VpnProfile;

#[derive(Deserialize)]
struct CachedSubscription {
    servers: Vec<Server>,
}

#[derive(Deserialize)]
struct RefreshResponse {
    ok: bool,
    count: usize,
    error: Option<String>,
}

#[derive(Deserialize)]
struct ProbeEntry {
    id: String,
    latency_ms: Option<u32>,
}

#[derive(Deserialize)]
struct GeoipStatus {
    ok: bool,
    dir: String,
    error: Option<String>,
}

struct Ip4Plan {
    address: u32,
    prefix: u8,
    gateway: u32,
    dns: Vec<u32>,
}

pub async fn run(ctx: Arc<Ctx>, profile: VpnProfile) {
    ctx.emit_state(STATE_STARTING).await;

    let Some(url) = profile.subscription_url.clone() else {
        fail(&ctx, "internal: missing subscription URL").await;
        return;
    };

    let subscription_id = profile
        .subscription_id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| nm_v2ray_core::stable_id(&url));

    let proxy = match HelperProxy::new(ctx.connection()).await {
        Ok(proxy) => proxy,
        Err(error) => {
            tracing::error!("cannot reach the helper service: {error}");
            fail(&ctx, "subscription helper is not available").await;
            return;
        }
    };

    let servers = match load_servers(&proxy, &subscription_id, &url).await {
        Ok(servers) if !servers.is_empty() => servers,
        Ok(_) => {
            fail(&ctx, "the subscription contains no supported servers").await;
            return;
        }
        Err(error) => {
            fail(&ctx, &error).await;
            return;
        }
    };

    tracing::info!(
        servers = servers.len(),
        subscription = %subscription_id,
        "subscription ready"
    );

    let (server, latency_ms) = match choose(&proxy, &profile, &servers, &subscription_id).await {
        Ok(choice) => choice,
        Err(error) => {
            fail(&ctx, &error).await;
            return;
        }
    };

    let (routing, asset_dir) = routing_for_connect(&proxy, &profile).await;

    start_engine(
        &ctx,
        &profile,
        &server,
        latency_ms,
        &subscription_id,
        &routing,
        asset_dir,
    )
    .await;
}

async fn choose(
    proxy: &HelperProxy<'_>,
    profile: &VpnProfile,
    servers: &[Server],
    subscription_id: &str,
) -> Result<(Server, u32), String> {
    if profile.mode == nm_v2ray_nm::Mode::Manual {
        if let Some(preferred) = profile.preferred_server.as_deref() {
            if let Some(server) = servers.iter().find(|server| server.id == preferred) {
                tracing::info!(server = %server.name, "manual mode: using the selected server");
                return Ok((server.clone(), 0));
            }
            tracing::warn!(
                "manual mode: preferred server {preferred} is not in the subscription, falling back to Smart Connect"
            );
        }
    }

    let probes = probe(proxy, subscription_id).await?;

    let selection = select(
        profile.preferred_server.as_deref(),
        &probes,
        profile.k_factor,
    )
    .map_err(|error| format!("no reachable servers: {error}"))?;

    let server = servers
        .iter()
        .find(|server| server.id == selection.id)
        .cloned()
        .ok_or_else(|| "the selected server is missing from the subscription".to_string())?;

    tracing::info!(
        server = %server.name,
        latency_ms = selection.latency_ms,
        reason = selection.reason.as_str(),
        reachable = probes.iter().filter(|probe| probe.is_available()).count(),
        "smart connect selected a server"
    );

    Ok((server, selection.latency_ms))
}

async fn start_engine(
    ctx: &Ctx,
    profile: &VpnProfile,
    server: &Server,
    latency_ms: u32,
    subscription_id: &str,
    routing: &RoutingOptions,
    asset_dir: Option<PathBuf>,
) {
    let Some(link) = parse_link(&server.raw) else {
        fail(ctx, "cannot parse the selected server link").await;
        return;
    };

    let tun = TunOptions::default();
    let engine_path = profile
        .engine_path
        .clone()
        .unwrap_or_else(|| DEFAULT_ENGINE.to_string());
    let connection_id = profile
        .connection_uuid
        .clone()
        .filter(|uuid| !uuid.is_empty())
        .unwrap_or_else(|| subscription_id.to_string());

    let started = {
        let link = link.clone();
        let tun = tun.clone();
        let routing = routing.clone();
        let engine_path = engine_path.clone();
        let engine_connection_id = connection_id.clone();
        tokio::task::spawn_blocking(move || {
            Engine::start(
                &engine_connection_id,
                &engine_path,
                &link,
                &tun,
                &routing,
                asset_dir.as_deref(),
            )
        })
        .await
    };

    match started {
        Ok(Ok(engine)) => {
            let device = tun.name.clone();
            let unit = engine.unit().to_string();
            ctx.set_engine(engine);

            if let Some(direct) = start_direct_apps(&connection_id, &profile.direct_apps).await {
                ctx.set_direct(direct);
            }

            let plan = ip4_plan(&tun);

            let mut config: HashMap<&str, Variant<'_>> = HashMap::new();
            config.insert("tundev", Variant::from(device.clone()));
            config.insert("has-ip4", Variant::from(true));
            config.insert("has-ip6", Variant::from(false));
            config.insert("mtu", Variant::from(tun.mtu));
            // NetworkManager rejects the whole config without an external
            // gateway in the generic Config dict.
            if let Some(plan) = &plan {
                config.insert("gateway", Variant::from(plan.gateway));
            }
            ctx.emit_config(config).await;

            if let Some(plan) = plan {
                let mut ip4: HashMap<&str, Variant<'_>> = HashMap::new();
                ip4.insert("address", Variant::from(plan.address));
                ip4.insert("prefix", Variant::from(u32::from(plan.prefix)));
                ip4.insert("gateway", Variant::from(plan.gateway));
                ip4.insert("never-default", Variant::from(true));
                ip4.insert("dns", Variant::from(plan.dns));
                ctx.emit_ip4_config(ip4).await;
            }

            ctx.emit_state(STATE_STARTED).await;
            tracing::info!(
                server = %server.name,
                device = %device,
                latency_ms,
                engine = %engine_path,
                unit = %unit,
                "connected"
            );
        }
        Ok(Err(error)) => {
            tracing::error!("cannot start the Xray engine: {error}");
            fail(ctx, "cannot start the Xray engine").await;
        }
        Err(error) => {
            tracing::error!("engine task failed: {error}");
            fail(ctx, "cannot start the Xray engine").await;
        }
    }
}

/// Enables per-application bypass. A failure must not take the VPN down: the
/// user keeps the tunnel and the journal explains why.
async fn start_direct_apps(connection_id: &str, apps: &[String]) -> Option<DirectApps> {
    if apps.is_empty() {
        return None;
    }

    let count = apps.len();
    let connection_id = connection_id.to_string();
    let apps = apps.to_vec();
    match tokio::task::spawn_blocking(move || DirectApps::start(&connection_id, &apps)).await {
        Ok(Ok(direct)) => {
            tracing::info!(
                applications = count,
                unit = direct.unit(),
                "per-application split tunnelling enabled"
            );
            Some(direct)
        }
        Ok(Err(error)) => {
            tracing::warn!("cannot enable per-application split tunnelling: {error}");
            None
        }
        Err(error) => {
            tracing::warn!("per-application split tunnelling task failed: {error}");
            None
        }
    }
}

/// Split tunnelling from the profile: only a country explicitly enabled in the
/// editor turns into GeoIP routing rules.
fn routing_for(profile: &VpnProfile) -> RoutingOptions {
    if !profile.geoip_bypass {
        return RoutingOptions::default();
    }
    RoutingOptions::parse(profile.geoip_country.as_deref().unwrap_or_default())
}

/// Asks the helper for a usable `geoip.dat`.
///
/// When the database cannot be provided the connection still comes up, but with
/// LAN bypass only: a missing download must not block the VPN.
async fn routing_for_connect(
    proxy: &HelperProxy<'_>,
    profile: &VpnProfile,
) -> (RoutingOptions, Option<PathBuf>) {
    let routing = routing_for(profile);
    if routing.is_empty() {
        return (routing, None);
    }

    match geoip_dir(proxy).await {
        Some(dir) => (routing, Some(dir)),
        None => {
            tracing::warn!("geoip.dat is unavailable; the country bypass is disabled");
            (RoutingOptions::default(), None)
        }
    }
}

async fn geoip_dir(proxy: &HelperProxy<'_>) -> Option<PathBuf> {
    let raw = match proxy.ensure_geoip().await {
        Ok(raw) => raw,
        Err(error) => {
            tracing::warn!("cannot reach the subscription helper for geoip.dat: {error}");
            return None;
        }
    };

    let status: GeoipStatus = match serde_json::from_str(&raw) {
        Ok(status) => status,
        Err(_) => {
            tracing::warn!("invalid helper response for geoip.dat");
            return None;
        }
    };

    if !status.ok {
        tracing::warn!(
            "the helper cannot provide geoip.dat: {}",
            status.error.unwrap_or_else(|| "unknown error".to_string())
        );
        return None;
    }

    Some(PathBuf::from(status.dir))
}

fn ip4_plan(tun: &TunOptions) -> Option<Ip4Plan> {
    let (gateway, prefix) = tun.address.split_once('/')?;
    let gateway: Ipv4Addr = gateway.parse().ok()?;
    let prefix: u8 = prefix.parse().ok()?;

    // NetworkManager wants a distinct address on the tun subnet; Xray owns the
    // gateway address itself.
    let address = Ipv4Addr::from(u32::from(gateway).wrapping_add(1));

    let dns = tun
        .dns
        .iter()
        .filter_map(|server| server.parse::<Ipv4Addr>().ok())
        .map(addr_u32)
        .collect();

    Some(Ip4Plan {
        address: addr_u32(address),
        prefix,
        gateway: addr_u32(gateway),
        dns,
    })
}

/// The plugin API uses network byte order for IPv4 addresses.
fn addr_u32(address: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(address.octets())
}

async fn load_servers(
    proxy: &HelperProxy<'_>,
    subscription_id: &str,
    url: &str,
) -> Result<Vec<Server>, String> {
    if let Some(servers) = cached_servers(proxy, subscription_id).await? {
        return Ok(servers);
    }

    tracing::info!("subscription cache is empty, refreshing");
    let response = proxy
        .refresh(subscription_id, url)
        .await
        .map_err(|error| format!("subscription helper is not available: {error}"))?;

    let response: RefreshResponse =
        serde_json::from_str(&response).map_err(|_| "invalid helper response".to_string())?;

    if !response.ok {
        return Err(format!(
            "subscription refresh failed: {}",
            response
                .error
                .unwrap_or_else(|| "unknown error".to_string())
        ));
    }
    tracing::info!(count = response.count, "subscription refreshed");

    cached_servers(proxy, subscription_id)
        .await?
        .ok_or_else(|| "subscription cache is empty after refresh".to_string())
}

async fn cached_servers(
    proxy: &HelperProxy<'_>,
    subscription_id: &str,
) -> Result<Option<Vec<Server>>, String> {
    let raw = proxy
        .get_servers(subscription_id)
        .await
        .map_err(|error| format!("subscription helper is not available: {error}"))?;

    if raw == "null" {
        return Ok(None);
    }

    let cached: CachedSubscription =
        serde_json::from_str(&raw).map_err(|_| "invalid helper response".to_string())?;
    Ok(Some(cached.servers))
}

async fn probe(proxy: &HelperProxy<'_>, subscription_id: &str) -> Result<Vec<Probe>, String> {
    let raw = proxy
        .probe(subscription_id)
        .await
        .map_err(|error| format!("probing failed: {error}"))?;

    let entries: Vec<ProbeEntry> =
        serde_json::from_str(&raw).map_err(|_| "invalid probe response".to_string())?;

    Ok(entries
        .into_iter()
        .map(|entry| Probe {
            id: entry.id,
            latency_ms: entry.latency_ms,
        })
        .collect())
}

async fn fail(ctx: &Ctx, message: &str) {
    tracing::error!("{message}");
    ctx.emit_failure(FAILURE_CONNECT_FAILED).await;
    ctx.emit_state(STATE_STOPPED).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(geoip_bypass: bool, geoip_country: Option<&str>) -> VpnProfile {
        VpnProfile {
            mode: nm_v2ray_nm::Mode::Smart,
            subscription_id: None,
            preferred_server: None,
            k_factor: 1.0,
            connection_uuid: None,
            engine_path: None,
            geoip_bypass,
            geoip_country: geoip_country.map(str::to_string),
            direct_apps: Vec::new(),
            subscription_url: None,
        }
    }

    #[test]
    fn routing_needs_the_switch_and_a_country() {
        assert!(routing_for(&profile(false, Some("ru"))).is_empty());
        assert!(routing_for(&profile(true, None)).is_empty());

        let routing = routing_for(&profile(true, Some("ru")));
        assert_eq!(routing.direct_countries, vec!["ru".to_string()]);
    }

    #[test]
    fn ip4_plan_uses_tun_subnet() {
        let plan = ip4_plan(&TunOptions::default()).expect("plan");
        assert_eq!(plan.prefix, 15);
        assert_eq!(plan.gateway, addr_u32(Ipv4Addr::new(198, 18, 0, 1)));
        assert_eq!(plan.address, addr_u32(Ipv4Addr::new(198, 18, 0, 2)));
        assert_eq!(
            plan.dns,
            vec![
                addr_u32(Ipv4Addr::new(1, 1, 1, 1)),
                addr_u32(Ipv4Addr::new(8, 8, 8, 8))
            ]
        );
    }

    #[test]
    fn ip4_address_is_network_byte_order() {
        // 1.2.3.4 must be laid out as the four bytes in memory.
        assert_eq!(
            addr_u32(Ipv4Addr::new(1, 2, 3, 4)).to_ne_bytes(),
            [1, 2, 3, 4]
        );
    }
}
