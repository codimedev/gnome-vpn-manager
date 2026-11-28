//! NetworkManager constants and profile keys shared by all components.
//!
//! Nothing here talks to D-Bus yet; the service and helper crates will use
//! `zbus` against these names.

/// Well-known short name of the plugin, used in file names and D-Bus paths.
pub const PLUGIN_NAME: &str = "v2ray";

/// D-Bus service name of the VPN plugin (also referenced from the `.name` file).
pub const VPN_SERVICE: &str = "org.freedesktop.NetworkManager.v2ray";

/// D-Bus service name of the unprivileged helper.
pub const HELPER_SERVICE: &str = "org.freedesktop.NetworkManager.v2ray.Helper";
pub const HELPER_PATH: &str = "/org/freedesktop/NetworkManager/v2ray/Helper";
pub const HELPER_INTERFACE: &str = "org.freedesktop.NetworkManager.v2ray.Helper";

/// Standard NetworkManager VPN plugin interface.
pub const VPN_PLUGIN_INTERFACE: &str = "org.freedesktop.NetworkManager.VPN.Plugin";
pub const VPN_PLUGIN_PATH: &str = "/org/freedesktop/NetworkManager/VPN/Plugin";

/// System paths used by the package.
pub const VPN_PLUGIN_DIR: &str = "/usr/lib/NetworkManager/VPN";
pub const STATE_DIR: &str = "/var/lib/nm-v2ray";
pub const RUNTIME_DIR: &str = "/run/nm-v2ray";
pub const HELPER_USER: &str = "nm-v2ray";

/// Keys stored in `vpn.data` of a connection profile.
pub mod keys {
    pub const MODE: &str = "mode";
    pub const SUBSCRIPTION_ID: &str = "subscription-id";
    pub const PREFERRED_SERVER: &str = "preferred-server";
    pub const K_FACTOR: &str = "k-factor";
    pub const SUBSCRIPTION_URL: &str = "subscription-url";
    pub const ENGINE_PATH: &str = "engine-path";
    /// `"true"` when traffic to [`GEOIP_COUNTRY`] must bypass the tunnel.
    pub const GEOIP_BYPASS: &str = "geoip-bypass";
    /// Comma-separated GeoIP country codes for Xray (`geoip:<code>`), e.g.
    /// `ru,kz`.
    pub const GEOIP_COUNTRY: &str = "geoip-country";
    /// Comma-separated executable names whose traffic bypasses the tunnel,
    /// e.g. `firefox,telegram-desktop`.
    pub const DIRECT_APPS: &str = "direct-apps";
}

/// Keys stored in `vpn.secrets` (never in `vpn.data`, never logged).
pub mod secrets {
    pub const SUBSCRIPTION_URL: &str = "subscription-url";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Smart,
    Manual,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Manual => "manual",
        }
    }

    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("manual") => Self::Manual,
            _ => Self::Smart,
        }
    }
}

/// Parses a boolean stored in `vpn.data`. NetworkManager only stores strings,
/// so both editors and the service must agree on the accepted spellings.
pub fn parse_bool(value: Option<&str>) -> bool {
    matches!(
        value.map(|value| value.trim().to_ascii_lowercase()),
        Some(value) if value == "true" || value == "1" || value == "yes"
    )
}
