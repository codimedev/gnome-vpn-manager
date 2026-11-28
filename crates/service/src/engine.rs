//! Xray engine lifecycle.
//!
//! The engine runs as the unprivileged `nm-v2ray` user with `CAP_NET_ADMIN`
//! (needed for the TUN device) inside a transient systemd unit, so teardown is
//! guaranteed and nothing survives a crash of the plugin.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nm_v2ray_core::{ParsedLink, RoutingOptions, TunOptions};

/// Per-connection runtime directory. Kept directly under /run (root-owned) so
/// the engine, which runs without CAP_DAC_OVERRIDE, can traverse it.
pub const RUNTIME_PREFIX: &str = "nm-v2ray-";
pub const DEFAULT_ENGINE: &str = "/usr/bin/xray";
/// Common system-wide location for Xray assets.
pub const ASSET_DIR: &str = "/usr/share/xray";

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine binary does not exist: {0}")]
    MissingEngine(String),
    #[error(
        "GeoIP routing needs geoip.dat in {0} (install the xray package or set XRAY_LOCATION_ASSET)"
    )]
    MissingGeoip(String),
    #[error("cannot prepare the runtime directory")]
    RuntimeDir,
    #[error("cannot copy the GeoIP database into the runtime directory")]
    Assets,
    #[error("cannot write the engine config")]
    Config,
    #[error("the engine rejected the generated config: {0}")]
    InvalidConfig(String),
    #[error("cannot start the engine: {0}")]
    Spawn(String),
    #[error("tun device {0} did not appear in time")]
    NoDevice(String),
}

pub struct Engine {
    unit: String,
    dir: PathBuf,
    pub device: String,
}

impl Engine {
    /// Validates the config, starts Xray and waits for the tun device.
    pub fn start(
        connection_id: &str,
        engine_path: &str,
        link: &ParsedLink,
        tun: &TunOptions,
        routing: &RoutingOptions,
        asset_dir: Option<&Path>,
    ) -> Result<Self, EngineError> {
        if !Path::new(engine_path).is_file() {
            return Err(EngineError::MissingEngine(engine_path.to_string()));
        }

        // Xray resolves `geoip:xx` tags through geoip.dat. Prefer the directory
        // prepared by the helper, then the package locations.
        let asset_source = asset_dir
            .map(Path::to_path_buf)
            .filter(|dir| dir.join("geoip.dat").is_file())
            .or_else(geoip_asset_dir);
        if !routing.is_empty() && asset_source.is_none() {
            return Err(EngineError::MissingGeoip(ASSET_DIR.to_string()));
        }

        let safe_id = sanitize(connection_id);
        let prefix = format!("{RUNTIME_PREFIX}{}", &safe_id[..safe_id.len().min(12)]);
        let dir = Path::new("/run").join(format!("{RUNTIME_PREFIX}{safe_id}"));
        prepare_dir(&dir)?;

        // The engine runs as root but without CAP_DAC_OVERRIDE, so it cannot
        // read the helper's 0700 state directory. Stage the database next to the
        // config instead of widening the sandbox or the helper's permissions.
        let asset_dir = if routing.is_empty() {
            None
        } else {
            match asset_source.as_deref() {
                Some(source) => Some(stage_geoip(source, &dir)?),
                None => None,
            }
        };

        let config = nm_v2ray_core::xray_config_with_routing(link, tun, routing)
            .map_err(|_| EngineError::Config)?;
        let config_path = dir.join("config.json");
        let data = serde_json::to_vec_pretty(&config).map_err(|_| EngineError::Config)?;
        fs::write(&config_path, data).map_err(|_| EngineError::Config)?;
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600))
            .map_err(|_| EngineError::Config)?;

        // Fail fast with a clear message instead of a silent unit failure.
        let mut test_command = Command::new(engine_path);
        test_command
            .args(["run", "-test", "-config"])
            .arg(&config_path);
        if let Some(asset_dir) = &asset_dir {
            test_command.env("XRAY_LOCATION_ASSET", asset_dir);
        }
        let test = test_command
            .output()
            .map_err(|error| EngineError::Spawn(error.to_string()))?;
        if !test.status.success() {
            let stderr = String::from_utf8_lossy(&test.stderr);
            let stdout = String::from_utf8_lossy(&test.stdout);
            let _ = fs::remove_dir_all(&dir);
            return Err(EngineError::InvalidConfig(
                format!("{stdout}{stderr}").trim().to_string(),
            ));
        }

        // A previous crash may leave units for this connection behind; they hold
        // the tun device and block the new one. systemd-run also refuses to reuse
        // an existing unit name, hence the timestamped name below.
        stop_units_with_prefix(&prefix);
        let unit = format!("{prefix}-{}", now_secs());

        // Xray keeps root only because NetworkManager does not grant the plugin
        // CAP_CHOWN, so the config cannot be handed over to another user. The
        // transient unit drops everything except what a TUN device needs.
        let mut unit_command = Command::new("systemd-run");
        unit_command
            .arg(format!("--unit={unit}"))
            .arg("--collect")
            .arg("--quiet")
            .arg("--property=CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE")
            .arg("--property=AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE")
            .arg("--property=NoNewPrivileges=yes")
            .arg("--property=PrivateTmp=yes")
            .arg("--property=ProtectSystem=full")
            .arg("--property=ProtectHome=yes")
            .arg("--property=RestrictAddressFamilies=AF_INET AF_INET6 AF_NETLINK AF_UNIX");
        if let Some(asset_dir) = &asset_dir {
            unit_command.arg(format!(
                "--setenv=XRAY_LOCATION_ASSET={}",
                asset_dir.display()
            ));
        }
        let status = unit_command
            .arg(engine_path)
            .arg("run")
            .arg("-config")
            .arg(&config_path)
            .stderr(Stdio::null())
            .status()
            .map_err(|error| EngineError::Spawn(error.to_string()))?;

        if !status.success() {
            let _ = fs::remove_dir_all(&dir);
            return Err(EngineError::Spawn(format!(
                "systemd-run exited with {status}"
            )));
        }

        let engine = Self {
            unit,
            dir,
            device: tun.name.clone(),
        };

        if !engine.wait_for_device(Duration::from_secs(10)) {
            let _ = Command::new("systemctl")
                .args(["stop", &engine.unit])
                .status();
            let _ = fs::remove_dir_all(&engine.dir);
            return Err(EngineError::NoDevice(tun.name.clone()));
        }

        Ok(engine)
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }

    pub fn stop(&self) {
        let _ = Command::new("systemctl")
            .args(["stop", self.unit.as_str()])
            .stderr(Stdio::null())
            .status();
        let _ = fs::remove_dir_all(&self.dir);
    }

    fn wait_for_device(&self, timeout: Duration) -> bool {
        let path = Path::new("/sys/class/net").join(&self.device);
        let started = Instant::now();
        let mut ticks: u32 = 0;

        while started.elapsed() < timeout {
            if path.exists() {
                return true;
            }
            ticks += 1;
            // Fail fast instead of waiting the whole timeout when the unit
            // already exited.
            if ticks % 10 == 0 && !self.is_active() {
                return path.exists();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn is_active(&self) -> bool {
        Command::new("systemctl")
            .args(["is-active", "--quiet", self.unit.as_str()])
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(true)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn sanitize(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Stops transient units of this connection (failed or orphaned ones too).
fn stop_units_with_prefix(prefix: &str) {
    let Ok(output) = Command::new("systemctl")
        .args([
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "nm-v2ray-*",
        ])
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };

    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let unit = line.split_whitespace().next().unwrap_or_default();
        if unit.starts_with(prefix) && unit != "nm-v2ray-helper.service" {
            let _ = Command::new("systemctl")
                .args(["stop", unit])
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn prepare_dir(dir: &Path) -> Result<(), EngineError> {
    fs::create_dir_all(dir).map_err(|_| EngineError::RuntimeDir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|_| EngineError::RuntimeDir)?;
    Ok(())
}

/// The helper validates the download, but the fallback paths are outside our
/// control, so check the shape again before handing the file to Xray.
const GEOIP_MIN_BYTES: u64 = 1024 * 1024;
const GEOIP_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Copies `geoip.dat` into the engine runtime directory.
///
/// The engine runs as root without `CAP_DAC_OVERRIDE`, so a helper-owned 0700
/// directory is unreadable for it. Staging the file avoids widening either the
/// engine's capability set or the helper's state directory permissions.
fn stage_geoip(source_dir: &Path, runtime: &Path) -> Result<PathBuf, EngineError> {
    let source = source_dir.join("geoip.dat");
    let metadata = fs::metadata(&source).map_err(|_| EngineError::Assets)?;
    if !metadata.is_file() || metadata.len() < GEOIP_MIN_BYTES || metadata.len() > GEOIP_MAX_BYTES {
        return Err(EngineError::Assets);
    }

    // GeoIPList is a protobuf message whose first field is `0x0a`.
    let mut magic = [0u8; 1];
    fs::File::open(&source)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic))
        .map_err(|_| EngineError::Assets)?;
    if magic[0] != 0x0a {
        return Err(EngineError::Assets);
    }

    let target = runtime.join("geoip.dat");
    fs::copy(&source, &target).map_err(|_| EngineError::Assets)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644))
        .map_err(|_| EngineError::Assets)?;
    Ok(runtime.to_path_buf())
}

/// Directory that contains `geoip.dat`. Honours `XRAY_LOCATION_ASSET` first so
/// a self-built Xray can point elsewhere, then the Arch package locations.
fn geoip_asset_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("XRAY_LOCATION_ASSET") {
        candidates.push(PathBuf::from(dir));
    }
    candidates.push(PathBuf::from(ASSET_DIR));
    candidates.push(PathBuf::from("/usr/local/share/xray"));
    candidates
        .into_iter()
        .find(|dir| dir.join("geoip.dat").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("nmv2ray-engine-{name}-{}", std::process::id()))
    }

    fn write_assets(base: &Path, data: &[u8]) -> (PathBuf, PathBuf) {
        let source = base.join("source");
        let runtime = base.join("runtime");
        fs::create_dir_all(&source).expect("source");
        fs::create_dir_all(&runtime).expect("runtime");
        fs::write(source.join("geoip.dat"), data).expect("geoip");
        (source, runtime)
    }

    #[test]
    fn stages_geoip_into_the_runtime_directory() {
        let base = temp_base("stage");
        let _ = fs::remove_dir_all(&base);
        let (source, runtime) = write_assets(&base, &[0x0a; 1024 * 1024]);

        let dir = stage_geoip(&source, &runtime).expect("stage");

        assert_eq!(dir, runtime);
        assert_eq!(
            fs::metadata(runtime.join("geoip.dat"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o644
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_implausible_geoip_files() {
        let base = temp_base("reject");
        let _ = fs::remove_dir_all(&base);
        let (source, runtime) = write_assets(&base, b"tiny");
        assert!(matches!(
            stage_geoip(&source, &runtime),
            Err(EngineError::Assets)
        ));

        fs::write(source.join("geoip.dat"), vec![0u8; 1024 * 1024]).expect("geoip");
        assert!(matches!(
            stage_geoip(&source, &runtime),
            Err(EngineError::Assets)
        ));

        let _ = fs::remove_dir_all(&base);
    }
}
