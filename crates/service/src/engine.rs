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

use nm_v2ray_core::{ParsedLink, TunOptions};

/// Per-connection runtime directory. Kept directly under /run (root-owned) so
/// the engine, which runs without CAP_DAC_OVERRIDE, can traverse it.
pub const RUNTIME_PREFIX: &str = "nm-v2ray-";
pub const DEFAULT_ENGINE: &str = "/usr/bin/xray";

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine binary does not exist: {0}")]
    MissingEngine(String),
    #[error("cannot prepare the runtime directory")]
    RuntimeDir,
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
    ) -> Result<Self, EngineError> {
        if !Path::new(engine_path).is_file() {
            return Err(EngineError::MissingEngine(engine_path.to_string()));
        }

        let safe_id = sanitize(connection_id);
        let prefix = format!("{RUNTIME_PREFIX}{}", &safe_id[..safe_id.len().min(12)]);
        let dir = Path::new("/run").join(format!("{RUNTIME_PREFIX}{safe_id}"));
        prepare_dir(&dir)?;

        let config = nm_v2ray_core::xray_config(link, tun).map_err(|_| EngineError::Config)?;
        let config_path = dir.join("config.json");
        let data = serde_json::to_vec_pretty(&config).map_err(|_| EngineError::Config)?;
        fs::write(&config_path, data).map_err(|_| EngineError::Config)?;
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600))
            .map_err(|_| EngineError::Config)?;

        // Fail fast with a clear message instead of a silent unit failure.
        let test = Command::new(engine_path)
            .args(["run", "-test", "-config"])
            .arg(&config_path)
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
        let status = Command::new("systemd-run")
            .arg(format!("--unit={unit}"))
            .arg("--collect")
            .arg("--quiet")
            .arg("--property=CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE")
            .arg("--property=AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE")
            .arg("--property=NoNewPrivileges=yes")
            .arg("--property=PrivateTmp=yes")
            .arg("--property=ProtectSystem=full")
            .arg("--property=ProtectHome=yes")
            .arg("--property=RestrictAddressFamilies=AF_INET AF_INET6 AF_NETLINK AF_UNIX")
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
