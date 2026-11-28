//! Parsing of an `NMConnection` settings dictionary (`a{sa{sv}}`).

use std::collections::HashMap;

use nm_v2ray_nm::{keys, secrets, Mode};
use zbus::zvariant::{OwnedVariant, Variant};

/// The `a{sa{sv}}` dictionary NetworkManager sends to the plugin.
pub type Settings = HashMap<String, HashMap<String, OwnedVariant>>;

#[derive(Debug, Clone, PartialEq)]
pub struct VpnProfile {
    pub mode: Mode,
    pub subscription_id: Option<String>,
    pub preferred_server: Option<String>,
    pub k_factor: f64,
    /// `connection.uuid`, used for the runtime directory and unit name.
    pub connection_uuid: Option<String>,
    /// Engine binary override from the profile.
    pub engine_path: Option<String>,
    /// Split tunnelling: route traffic to `geoip_country` outside the tunnel.
    pub geoip_bypass: bool,
    /// GeoIP country code for [`Self::geoip_bypass`], lowercase (`ru`, `cn`).
    pub geoip_country: Option<String>,
    /// Executable names whose traffic bypasses the tunnel.
    pub direct_apps: Vec<String>,
    /// Comes from `vpn.secrets`; never logged.
    pub subscription_url: Option<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProfileError {
    #[error("the connection has no 'vpn' setting")]
    MissingVpnSetting,
    #[error("the connection is for another service: {0}")]
    WrongServiceType(String),
}

impl VpnProfile {
    pub fn from_settings(settings: &Settings) -> Result<Self, ProfileError> {
        let vpn = settings.get("vpn").ok_or(ProfileError::MissingVpnSetting)?;

        // An empty service-type is tolerated: NetworkManager always sets it,
        // but a hand-built profile might not.
        if let Some(service) = vpn.get("service-type").and_then(value_as_string) {
            if !service.is_empty() && service != nm_v2ray_nm::VPN_SERVICE {
                return Err(ProfileError::WrongServiceType(service));
            }
        }

        let data = vpn.get("data").and_then(value_as_map).unwrap_or_default();
        let connection_uuid = settings
            .get("connection")
            .and_then(|connection| connection.get("uuid"))
            .and_then(value_as_string)
            .filter(|uuid| !uuid.is_empty());
        let secret_map = vpn
            .get("secrets")
            .and_then(value_as_map)
            .unwrap_or_default();

        Ok(Self {
            mode: Mode::parse(data.get(keys::MODE).map(String::as_str)),
            subscription_id: non_empty(data.get(keys::SUBSCRIPTION_ID)),
            preferred_server: non_empty(data.get(keys::PREFERRED_SERVER)),
            connection_uuid,
            engine_path: non_empty(data.get(keys::ENGINE_PATH)),
            geoip_bypass: nm_v2ray_nm::parse_bool(data.get(keys::GEOIP_BYPASS).map(String::as_str)),
            geoip_country: non_empty(data.get(keys::GEOIP_COUNTRY))
                .map(|value| value.to_ascii_lowercase()),
            direct_apps: split_list(data.get(keys::DIRECT_APPS)),
            k_factor: data
                .get(keys::K_FACTOR)
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|factor| *factor > 0.0)
                .unwrap_or(nm_v2ray_core::DEFAULT_K),
            subscription_url: non_empty(data.get(keys::SUBSCRIPTION_URL))
                .or_else(|| non_empty(secret_map.get(secrets::SUBSCRIPTION_URL)))
                .map(|url| url.trim().to_string())
                .filter(|url| !url.is_empty()),
        })
    }
}

fn non_empty(value: Option<&String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Parses a comma-separated list, keeping the order and dropping duplicates.
fn split_list(value: Option<&String>) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let Some(value) = value else {
        return items;
    };
    for item in value.split(',') {
        let item = item.trim();
        if !item.is_empty() && !items.iter().any(|existing| existing == item) {
            items.push(item.to_string());
        }
    }
    items
}

fn value_as_string(value: &OwnedVariant) -> Option<String> {
    value
        .downcast_ref::<&str>()
        .ok()
        .map(|value| value.to_string())
}

fn value_as_map(value: &OwnedVariant) -> Option<HashMap<String, String>> {
    let Variant::Dict(dict) = &**value else {
        return None;
    };

    let mut map = HashMap::new();
    for (key, item) in dict.iter() {
        let (Ok(key), Ok(item)) = (key.downcast_ref::<&str>(), item.downcast_ref::<&str>()) else {
            continue;
        };
        map.insert(key.to_string(), item.to_string());
    }
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owned_str(value: &str) -> OwnedVariant {
        OwnedVariant::try_from(zbus::zvariant::Variant::from(value)).expect("owned variant")
    }

    fn owned_map(value: HashMap<String, String>) -> OwnedVariant {
        OwnedVariant::from(value)
    }

    fn settings(data: &[(&str, &str)], secret_pairs: &[(&str, &str)], service: &str) -> Settings {
        let mut settings = settings_without_connection(data, secret_pairs, service);
        let mut connection = HashMap::new();
        connection.insert("uuid".to_string(), owned_str("uuid-1"));
        settings.insert("connection".to_string(), connection);
        settings
    }

    fn settings_without_connection(
        data: &[(&str, &str)],
        secret_pairs: &[(&str, &str)],
        service: &str,
    ) -> Settings {
        let data: HashMap<String, String> = data
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        let secret_pairs: HashMap<String, String> = secret_pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();

        let mut vpn = HashMap::new();
        vpn.insert("service-type".to_string(), owned_str(service));
        vpn.insert("data".to_string(), owned_map(data));
        vpn.insert("secrets".to_string(), owned_map(secret_pairs));

        let mut settings = HashMap::new();
        settings.insert("vpn".to_string(), vpn);
        settings
    }

    #[test]
    fn parses_smart_profile() {
        let profile = VpnProfile::from_settings(&settings(
            &[
                ("mode", "smart"),
                ("preferred-server", "tokyo"),
                ("k-factor", "1.5"),
            ],
            &[("subscription-url", " https://example.com/sub ")],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");

        assert_eq!(profile.mode, Mode::Smart);
        assert_eq!(profile.preferred_server.as_deref(), Some("tokyo"));
        assert_eq!(profile.k_factor, 1.5);
        assert_eq!(
            profile.subscription_url.as_deref(),
            Some("https://example.com/sub")
        );
    }

    #[test]
    fn subscription_url_from_data() {
        let profile = VpnProfile::from_settings(&settings(
            &[(keys::SUBSCRIPTION_URL, "https://example.com/data")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");
        assert_eq!(
            profile.subscription_url.as_deref(),
            Some("https://example.com/data")
        );
    }

    #[test]
    fn manual_mode_and_defaults() {
        let profile = VpnProfile::from_settings(&settings(
            &[("mode", "manual")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");

        assert_eq!(profile.mode, Mode::Manual);
        assert_eq!(profile.preferred_server, None);
        assert_eq!(profile.subscription_url, None);
        assert_eq!(profile.k_factor, nm_v2ray_core::DEFAULT_K);
    }

    #[test]
    fn rejects_missing_vpn_setting() {
        assert_eq!(
            VpnProfile::from_settings(&HashMap::new()),
            Err(ProfileError::MissingVpnSetting)
        );
    }

    #[test]
    fn rejects_foreign_service() {
        let error = VpnProfile::from_settings(&settings(
            &[],
            &[],
            "org.freedesktop.NetworkManager.openvpn",
        ))
        .expect_err("must reject");
        assert!(matches!(error, ProfileError::WrongServiceType(_)));
    }

    #[test]
    fn parses_geoip_bypass() {
        let profile = VpnProfile::from_settings(&settings(
            &[(keys::GEOIP_BYPASS, "true"), (keys::GEOIP_COUNTRY, " RU ")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");

        assert!(profile.geoip_bypass);
        assert_eq!(profile.geoip_country.as_deref(), Some("ru"));
    }

    #[test]
    fn geoip_is_off_without_the_flag() {
        let profile = VpnProfile::from_settings(&settings(
            &[(keys::GEOIP_BYPASS, "false"), (keys::GEOIP_COUNTRY, "ru")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");

        assert!(!profile.geoip_bypass);
        // The country is kept, so turning the switch back on does not lose it.
        assert_eq!(profile.geoip_country.as_deref(), Some("ru"));
    }

    #[test]
    fn parses_direct_apps() {
        let profile = VpnProfile::from_settings(&settings(
            &[(keys::DIRECT_APPS, " firefox, telegram-desktop,firefox ,,")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");

        assert_eq!(
            profile.direct_apps,
            vec!["firefox".to_string(), "telegram-desktop".to_string()]
        );
    }

    #[test]
    fn invalid_k_factor_falls_back() {
        let profile = VpnProfile::from_settings(&settings(
            &[("k-factor", "0")],
            &[],
            nm_v2ray_nm::VPN_SERVICE,
        ))
        .expect("profile");
        assert_eq!(profile.k_factor, nm_v2ray_core::DEFAULT_K);
    }
}
