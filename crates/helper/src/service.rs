//! `org.freedesktop.NetworkManager.v2ray.Helper` implementation.
//!
//! The helper is unprivileged: it only downloads/parses subscriptions, keeps the
//! cache in its own state directory and measures latency. Complex payloads are
//! JSON strings, which keeps the D-Bus surface small and debuggable.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nm_v2ray_probe::{probe_all, ProbeConfig, Target};
use serde::{Deserialize, Serialize};
use zbus::interface;

use crate::fetch;
use crate::store::{now, Store, Subscription};

#[derive(Serialize)]
struct RefreshResponse {
    ok: bool,
    count: usize,
    fetched_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ProbeEntry {
    id: String,
    latency_ms: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ProbeCache {
    measured_at: u64,
    results: Vec<ProbeEntry>,
}

#[derive(Serialize)]
struct StatusResponse {
    state_dir: String,
    subscriptions: Vec<String>,
}

#[derive(Serialize)]
struct GeoipResponse {
    ok: bool,
    dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl GeoipResponse {
    fn ready(dir: &std::path::Path, updated_at: u64, error: Option<String>) -> Self {
        Self {
            ok: true,
            dir: dir.display().to_string(),
            updated_at: Some(updated_at),
            error,
        }
    }

    fn failure(dir: &std::path::Path, error: &str) -> Self {
        Self {
            ok: false,
            dir: dir.display().to_string(),
            updated_at: None,
            error: Some(error.to_string()),
        }
    }
}

/// GeoIP databases change rarely; a weekly refresh keeps countries accurate
/// without downloading 17 MB on every connection.
const GEOIP_MAX_AGE: u64 = 7 * 24 * 60 * 60;

/// Ensures `geoip.dat` exists and is fresh. Returns [`GeoipResponse`] as JSON.
fn ensure_geoip_blocking(store: &Store) -> GeoipResponse {
    let dir = store.geoip_dir();
    let file = store.geoip_file();

    if let Some(age) = store.geoip_age() {
        if age < GEOIP_MAX_AGE {
            return GeoipResponse::ready(&dir, now().saturating_sub(age), None);
        }
    }

    let url = std::env::var("NM_V2RAY_GEOIP_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| fetch::DEFAULT_GEOIP_URL.to_string());

    let error = match fetch::fetch_geoip(&url) {
        Ok(data) => match store.save_geoip(&data) {
            Ok(()) => {
                tracing::info!(bytes = data.len(), "geoip.dat updated");
                return GeoipResponse::ready(&dir, now(), None);
            }
            Err(error) => format!("cannot write geoip.dat: {error}"),
        },
        Err(error) => {
            tracing::warn!("cannot download geoip.dat: {error}");
            error.to_string()
        }
    };

    // A stale database is better than no split tunnelling at all.
    if file.is_file() {
        tracing::warn!("using the cached geoip.dat: {error}");
        return GeoipResponse::ready(
            &dir,
            now().saturating_sub(store.geoip_age().unwrap_or(0)),
            Some(error),
        );
    }

    GeoipResponse::failure(&dir, &error)
}

pub struct Helper {
    store: Arc<Store>,
    probe: ProbeConfig,
    probe_cache: Mutex<HashMap<String, ProbeCache>>,
}

impl Helper {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            probe: ProbeConfig {
                attempts: 3,
                timeout: Duration::from_secs(2),
                interface: None,
            },
            probe_cache: Mutex::new(HashMap::new()),
        }
    }

    fn cached_probe(&self, subscription_id: &str) -> Option<Vec<ProbeEntry>> {
        if let Some(cache) = self
            .probe_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(subscription_id).cloned())
        {
            return Some(cache.results);
        }

        let cache: ProbeCache = self
            .store
            .load_json(&self.store.probe_file(subscription_id))?;
        if let Ok(mut guard) = self.probe_cache.lock() {
            guard.insert(subscription_id.to_string(), cache.clone());
        }
        Some(cache.results)
    }

    fn store_probe(&self, subscription_id: &str, results: &[ProbeEntry]) {
        let cache = ProbeCache {
            measured_at: now(),
            results: results.to_vec(),
        };

        if let Ok(mut guard) = self.probe_cache.lock() {
            guard.insert(subscription_id.to_string(), cache.clone());
        }

        if self
            .store
            .save_json(&self.store.probe_file(subscription_id), &cache)
            .is_err()
        {
            tracing::warn!("cannot persist probe results");
        }
    }
}

/// Physical uplink: the default route that does not go through a tunnel.
///
/// Probes are bound to it with SO_BINDTODEVICE, otherwise the VPN default route
/// makes every connect complete locally in about a millisecond.
fn uplink_interface() -> Option<String> {
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    parse_uplink(&routes)
}

fn parse_uplink(routes: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;

    for line in routes.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 || fields[1] != "00000000" {
            continue;
        }

        let iface = fields[0];
        if iface == "lo"
            || iface.starts_with("nmv2ray")
            || iface.starts_with("tun")
            || iface.starts_with("tap")
        {
            continue;
        }

        let metric: u32 = fields[6].parse().unwrap_or(u32::MAX);
        if best
            .as_ref()
            .map(|(best, _)| metric < *best)
            .unwrap_or(true)
        {
            best = Some((metric, iface.to_string()));
        }
    }

    best.map(|(_, iface)| iface)
}

/// True when the plugin has a TUN interface up. All traffic then goes through
/// Xray, so a TCP connect is answered locally and measures nothing useful.
fn tun_is_up() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return false;
    };
    entries
        .filter_map(|entry| entry.ok())
        .any(|entry| entry.file_name().to_string_lossy().starts_with("nmv2ray"))
}

#[interface(name = "org.freedesktop.NetworkManager.v2ray.Helper")]
impl Helper {
    /// Returns the cached subscription as JSON, or `null`.
    async fn get_servers(&self, subscription_id: String) -> String {
        match self.store.load(&subscription_id) {
            Some(subscription) => serde_json::to_string(&subscription).unwrap_or_default(),
            None => "null".to_string(),
        }
    }

    /// Downloads, parses and caches a subscription.
    ///
    /// The URL is used only for this call: it is never stored or logged.
    async fn refresh(&self, subscription_id: String, url: String) -> String {
        let store = Arc::clone(&self.store);

        let result = tokio::task::spawn_blocking(move || {
            let body = fetch::fetch(&url).map_err(|error| error.to_string())?;
            let servers = nm_v2ray_core::parse_servers(&body);
            if servers.is_empty() {
                return Err("no supported servers found in the subscription".to_string());
            }
            let subscription = Subscription::new(&subscription_id, servers);
            store
                .save(&subscription)
                .map_err(|_| "cannot write the subscription cache".to_string())?;
            Ok(subscription)
        })
        .await;

        let response = match result {
            Ok(Ok(subscription)) => RefreshResponse {
                ok: true,
                count: subscription.servers.len(),
                fetched_at: subscription.fetched_at,
                error: None,
            },
            Ok(Err(error)) => RefreshResponse {
                ok: false,
                count: 0,
                fetched_at: now(),
                error: Some(error),
            },
            Err(_) => RefreshResponse {
                ok: false,
                count: 0,
                fetched_at: now(),
                error: Some("internal error".to_string()),
            },
        };

        serde_json::to_string(&response).unwrap_or_default()
    }

    /// Measures every cached server right now and returns the results as JSON.
    ///
    /// While the tunnel is up every connect is terminated locally by Xray, so
    /// fresh numbers would all read ~1 ms. In that case the last results from
    /// before the connection are returned instead.
    async fn probe(&self, subscription_id: String) -> String {
        let tunnel_up = tun_is_up();
        let mut config = self.probe.clone();

        if tunnel_up {
            match uplink_interface() {
                Some(interface) => {
                    tracing::debug!("tunnel is up, probing via {interface}");
                    config.interface = Some(interface);
                }
                None => {
                    tracing::warn!("tunnel is up and no uplink found; using cached results");
                    return match self.cached_probe(&subscription_id) {
                        Some(results) => serde_json::to_string(&results).unwrap_or_default(),
                        None => "[]".to_string(),
                    };
                }
            }
        }

        let Some(subscription) = self.store.load(&subscription_id) else {
            return "[]".to_string();
        };

        let targets: Vec<Target> = subscription
            .servers
            .iter()
            .map(|server| Target {
                id: server.id.clone(),
                host: server.host.clone(),
                port: server.port,
            })
            .collect();

        let config = self.probe.clone();
        let results = tokio::task::spawn_blocking(move || probe_all(&targets, 32, &config))
            .await
            .unwrap_or_default();

        let entries: Vec<ProbeEntry> = results
            .into_iter()
            .map(|result| ProbeEntry {
                id: result.id,
                latency_ms: result.latency_ms,
            })
            .collect();

        // If binding to the uplink failed (for example no CAP_NET_RAW), do not
        // overwrite real measurements with empty ones.
        if tunnel_up && entries.iter().all(|entry| entry.latency_ms.is_none()) {
            if let Some(cached) = self.cached_probe(&subscription_id) {
                return serde_json::to_string(&cached).unwrap_or_default();
            }
        }

        self.store_probe(&subscription_id, &entries);

        serde_json::to_string(&entries).unwrap_or_default()
    }

    async fn get_status(&self) -> String {
        let response = StatusResponse {
            state_dir: self.store.dir().display().to_string(),
            subscriptions: self.store.list(),
        };
        serde_json::to_string(&response).unwrap_or_default()
    }

    /// Makes `geoip.dat` available to Xray and returns the directory to pass as
    /// `XRAY_LOCATION_ASSET`.
    async fn ensure_geoip(&self) -> String {
        let store = Arc::clone(&self.store);
        let response = tokio::task::spawn_blocking(move || ensure_geoip_blocking(&store))
            .await
            .unwrap_or_else(|_| GeoipResponse::failure(std::path::Path::new(""), "internal error"));
        serde_json::to_string(&response).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_geoip_is_reused_without_downloading() {
        let dir = std::env::temp_dir().join(format!("nmv2ray-geoip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(&dir);
        store.save_geoip(b"\x0a fake").expect("save");

        let response = ensure_geoip_blocking(&store);

        assert!(response.ok);
        assert_eq!(response.dir, store.geoip_dir().display().to_string());
        assert!(response.updated_at.is_some());
        assert!(response.error.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uplink_ignores_the_tunnel_route() {
        // /proc/net/route layout: Iface Destination Gateway Flags RefCnt Use Metric Mask
        let routes = "Iface\tDestination\tGateway\t\tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                      nmv2ray0\t00000000\t00000000\t0001\t0\t0\t1\t00000000\t0\t0\t0\n\
                      wlp3s0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                      wlp3s0\t0000A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";

        assert_eq!(parse_uplink(routes).as_deref(), Some("wlp3s0"));
    }

    #[test]
    fn uplink_is_none_without_a_physical_default_route() {
        let routes = "Iface\tDestination\tGateway\t\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                      nmv2ray0\t00000000\t00000000\t0001\t0\t0\t1\t00000000\n";
        assert_eq!(parse_uplink(routes), None);
    }
}
