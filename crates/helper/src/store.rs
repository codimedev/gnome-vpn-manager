//! On-disk cache of parsed subscriptions.
//!
//! The subscription URL is a secret and is never written here: only the parsed
//! server list and the fetch timestamp.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nm_v2ray_core::{stable_id, Server};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    /// Unix timestamp of the last successful fetch.
    pub fetched_at: u64,
    pub servers: Vec<Server>,
}

impl Subscription {
    pub fn new(id: &str, servers: Vec<Server>) -> Self {
        Self {
            id: id.to_string(),
            fetched_at: now(),
            servers,
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Unique-enough suffix for temporary files written by concurrent tasks.
fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Subscription ids may come from a profile, so never use them as raw file
    /// names.
    fn safe_name(id: &str) -> String {
        let safe: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(64)
            .collect();
        if safe.is_empty() {
            stable_id(id)
        } else {
            safe
        }
    }

    fn file_for(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", Self::safe_name(id)))
    }

    /// Last latency probe results; kept outside the subscription cache so the
    /// editor can show real numbers while the tunnel is up.
    pub fn probe_file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("probe-{}.json", Self::safe_name(id)))
    }

    /// Directory handed to Xray as `XRAY_LOCATION_ASSET`.
    pub fn geoip_dir(&self) -> PathBuf {
        self.dir.join("geo")
    }

    pub fn geoip_file(&self) -> PathBuf {
        self.geoip_dir().join("geoip.dat")
    }

    /// Age of the cached GeoIP database in seconds, if it exists.
    pub fn geoip_age(&self) -> Option<u64> {
        let modified = fs::metadata(self.geoip_file()).ok()?.modified().ok()?;
        modified.elapsed().ok().map(|age| age.as_secs())
    }

    /// Stores `geoip.dat` atomically, so Xray never sees a partial file.
    pub fn save_geoip(&self, data: &[u8]) -> std::io::Result<()> {
        let dir = self.geoip_dir();
        fs::create_dir_all(&dir)?;

        let tmp = dir.join(format!("geoip.dat.{}.{}.tmp", std::process::id(), nonce()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options.open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, self.geoip_file())?;
        Ok(())
    }

    pub fn load_json<T: serde::de::DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let data = fs::read(path).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn save_json<T: Serialize>(&self, path: &Path, value: &T) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;

        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(value)
            .map_err(|error| std::io::Error::other(error.to_string()))?;

        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options.open(&tmp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load(&self, id: &str) -> Option<Subscription> {
        self.load_json(&self.file_for(id))
    }

    pub fn save(&self, subscription: &Subscription) -> std::io::Result<()> {
        self.save_json(&self.file_for(&subscription.id), subscription)
    }

    pub fn list(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "json" {
                    return None;
                }
                let data = fs::read(&path).ok()?;
                let subscription: Subscription = serde_json::from_slice(&data).ok()?;
                Some(subscription.id)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nm_v2ray_core::Protocol;

    fn server(id: &str) -> Server {
        Server {
            id: id.to_string(),
            name: format!("server {id}"),
            country: None,
            protocol: Protocol::Vless,
            host: "example.com".into(),
            port: 443,
            raw: format!("vless://uuid@example.com:443#{id}"),
        }
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("nmv2ray-store-{}", stable_id("test")));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);

        let subscription = Subscription::new("sub-1", vec![server("a"), server("b")]);
        store.save(&subscription).expect("save");

        assert_eq!(store.load("sub-1"), Some(subscription));
        assert_eq!(store.list(), vec!["sub-1".to_string()]);
        assert_eq!(store.load("missing"), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn does_not_store_the_url() {
        let dir = std::env::temp_dir().join(format!("nmv2ray-store-url-{}", stable_id("url")));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);

        store
            .save(&Subscription::new("sub", vec![server("a")]))
            .expect("save");

        let data = fs::read_to_string(store.file_for("sub")).expect("read");
        assert!(!data.contains("http://"));
        assert!(!data.contains("https://"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_cache_is_separate_from_the_subscription() {
        let dir = std::env::temp_dir().join(format!("nmv2ray-probe-{}", stable_id("probe")));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);

        let path = store.probe_file("sub-1");
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "probe-sub-1.json"
        );

        store
            .save_json(&path, &serde_json::json!({"measured_at": 1, "results": []}))
            .expect("save");
        let loaded: serde_json::Value = store.load_json(&path).expect("load");
        assert_eq!(loaded["measured_at"], 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stores_geoip_atomically() {
        let dir = std::env::temp_dir().join(format!("nmv2ray-geoip-{}", stable_id("geoip")));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);

        assert_eq!(store.geoip_age(), None);
        store.save_geoip(b"\x0a\x01x").expect("save");
        assert_eq!(
            fs::read(store.geoip_file()).expect("read"),
            b"\x0a\x01x".to_vec()
        );
        assert!(store.geoip_age().is_some());
        assert_eq!(store.geoip_dir(), dir.join("geo"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_ids() {
        let store = Store::new("/tmp/whatever");
        let path = store.file_for("../../etc/passwd");
        assert_eq!(path.parent().unwrap(), Path::new("/tmp/whatever"));
        assert!(!path.to_string_lossy().contains(".."));
    }
}
