//! Manager for per-application split tunnelling.
//!
//! NetworkManager runs the VPN plugin with `ProtectControlGroups=yes`, so
//! `/sys/fs/cgroup` is read-only inside the plugin and it cannot create a
//! cgroup. The real work is therefore delegated to `nm-v2ray-approute`, started
//! as a transient systemd unit (the same pattern the engine uses); its
//! `ExecStopPost` performs the teardown.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const DEFAULT_APPROUTE: &str = "/usr/libexec/nm-v2ray-approute";
const UNIT_PREFIX: &str = "nm-v2ray-apps-";

#[derive(Debug, thiserror::Error)]
pub enum DirectError {
    #[error("no applications selected")]
    NoApps,
    #[error("application routing helper is missing: {0}")]
    MissingHelper(String),
    #[error("cannot start the application routing unit: {0}")]
    Spawn(String),
    #[error("the application routing unit failed: {0}")]
    Unit(String),
}

pub struct DirectApps {
    unit: String,
}

impl DirectApps {
    pub fn start(connection_id: &str, apps: &[String]) -> Result<Self, DirectError> {
        let apps = normalize(apps);
        if apps.is_empty() {
            return Err(DirectError::NoApps);
        }

        let helper =
            std::env::var("NM_V2RAY_APPROUTE").unwrap_or_else(|_| DEFAULT_APPROUTE.to_string());
        if !Path::new(&helper).is_file() {
            return Err(DirectError::MissingHelper(helper));
        }

        let unit = format!("{UNIT_PREFIX}{}", sanitize(connection_id));
        // A previous crash may have left the same unit running.
        let _ = Command::new("systemctl")
            .args(["stop", unit.as_str()])
            .stderr(Stdio::null())
            .status();

        let output = Command::new("systemd-run")
            .arg(format!("--unit={unit}"))
            .arg("--collect")
            .arg("--quiet")
            .arg("--property=CapabilityBoundingSet=CAP_NET_ADMIN")
            .arg("--property=AmbientCapabilities=CAP_NET_ADMIN")
            .arg("--property=Delegate=yes")
            .arg("--property=KillMode=process")
            .arg("--property=NoNewPrivileges=yes")
            .arg("--property=PrivateTmp=yes")
            .arg("--property=ProtectSystem=full")
            .arg("--property=ProtectHome=yes")
            .arg("--property=RestrictAddressFamilies=AF_INET AF_INET6 AF_NETLINK AF_UNIX")
            .arg(&helper)
            .arg("run")
            .arg("--apps")
            .arg(apps.join(","))
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| DirectError::Spawn(error.to_string()))?;

        if !output.status.success() {
            return Err(DirectError::Unit(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }

        // `systemd-run` returns as soon as the unit is started; give the worker
        // a moment to fail on setup (missing nft, no uplink, read-only /sys).
        if !wait_until_active(&unit) {
            let _ = Command::new("systemctl")
                .args(["stop", unit.as_str()])
                .stderr(Stdio::null())
                .status();
            return Err(DirectError::Unit(format!(
                "unit {unit} did not stay active; see journalctl -u {unit}"
            )));
        }

        Ok(Self { unit })
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }
}

impl Drop for DirectApps {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["stop", self.unit.as_str()])
            .stderr(Stdio::null())
            .status();
    }
}

fn wait_until_active(unit: &str) -> bool {
    let deadline = Instant::now() + Duration::from_millis(2000);
    loop {
        let active = Command::new("systemctl")
            .args(["is-active", "--quiet", unit])
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if active {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn normalize(apps: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for app in apps {
        let app = app.trim();
        if app.is_empty()
            || app.contains('/')
            || app.contains(',')
            || app.chars().any(|c| c.is_control())
            || result.iter().any(|existing| existing == app)
        {
            continue;
        }
        result.push(app.to_string());
    }
    result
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_app_names() {
        assert_eq!(
            normalize(&[
                "firefox".to_string(),
                " firefox ".to_string(),
                "/usr/bin/steam".to_string(),
                "a,b".to_string(),
                "telegram-desktop".to_string(),
            ]),
            vec!["firefox".to_string(), "telegram-desktop".to_string()]
        );
    }

    #[test]
    fn builds_a_safe_unit_name() {
        assert_eq!(
            sanitize("57cfc3cc-5174-41ab-a14e-f6d13c7bc80d"),
            "57cfc3cc-5174-41ab-a14e-f6d13c7bc80d"
        );
        assert_eq!(sanitize("../../etc"), "etc");
        assert_eq!(sanitize(""), "default");
    }
}
