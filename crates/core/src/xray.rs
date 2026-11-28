//! Xray config generation.
//!
//! The plugin runs Xray with a TUN inbound and a single proxy outbound built
//! from the selected server link. Everything here is pure and unit-tested; the
//! real binary is only used to validate the JSON (`xray run -test`).

use serde_json::{json, Value};

use crate::server::Protocol;
use crate::subscription::ParsedLink;

/// Addresses that never belong in the tunnel: loopback, private and link-local
/// ranges. Written as CIDRs so the LAN rule does not depend on `geoip.dat`.
const PRIVATE_RANGES: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

/// Split tunnelling: traffic that must leave through the `direct` outbound.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoutingOptions {
    /// GeoIP country codes (lowercase, e.g. `ru`) routed outside the proxy.
    /// Empty means everything goes through the tunnel.
    pub direct_countries: Vec<String>,
}

impl RoutingOptions {
    /// Parses a comma-separated list of country codes. Entries that are not
    /// 2–8 ASCII alphanumeric characters are dropped, duplicates are removed.
    pub fn parse(value: &str) -> Self {
        let mut direct_countries: Vec<String> = Vec::new();
        for item in value.split(',') {
            let Some(code) = normalize_country(item) else {
                continue;
            };
            if !direct_countries.contains(&code) {
                direct_countries.push(code);
            }
        }
        Self { direct_countries }
    }

    pub fn is_empty(&self) -> bool {
        self.direct_countries.is_empty()
    }
}

/// Normalises one GeoIP country code: trims, lowercases and accepts an
/// optional `geoip:` prefix for convenience.
fn normalize_country(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let value = value.strip_prefix("geoip:").unwrap_or(&value);
    if (2..=8).contains(&value.len()) && value.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(value.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunOptions {
    /// Interface name created by Xray.
    pub name: String,
    pub mtu: u32,
    /// Address assigned to the interface, CIDR notation.
    pub address: String,
    /// Routes Xray installs itself, CIDR list.
    pub routes: Vec<String>,
    /// DNS servers handed to the tun stack.
    pub dns: Vec<String>,
}

impl Default for TunOptions {
    fn default() -> Self {
        Self {
            name: "nmv2ray0".to_string(),
            mtu: 1500,
            address: "198.18.0.1/15".to_string(),
            routes: vec!["0.0.0.0/0".to_string()],
            dns: vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()],
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("shadowsocks link has no method:password userinfo")]
    ShadowSocksUserInfo,
}

/// Builds the full Xray configuration without split tunnelling.
pub fn config(link: &ParsedLink, tun: &TunOptions) -> Result<Value, ConfigError> {
    config_with_routing(link, tun, &RoutingOptions::default())
}

/// Builds the full Xray configuration with split-tunnel routing.
///
/// Loopback, private and link-local destinations always use the `direct`
/// outbound; the configured GeoIP countries are added on top of that.
///
/// The TUN inbound deliberately has no `sniffing` block: `destOverride` replaces
/// the destination IP with the sniffed domain, and with `domainStrategy: "AsIs"`
/// an `ip` rule then never matches — every connection would silently go through
/// the proxy, defeating the whole split tunnel. Routing here is IP-only.
pub fn config_with_routing(
    link: &ParsedLink,
    tun: &TunOptions,
    routing: &RoutingOptions,
) -> Result<Value, ConfigError> {
    Ok(json!({
        "log": {
            "loglevel": "warning",
            "access": "none"
        },
        "inbounds": [{
            "tag": "tun-in",
            "protocol": "tun",
            "settings": {
                "name": tun.name,
                "mtu": tun.mtu,
                "gateway": [tun.address],
                "dns": tun.dns,
                "autoSystemRoutingTable": tun.routes,
                "autoOutboundsInterface": "auto"
            }
        }],
        "outbounds": [
            outbound(link)?,
            {
                "protocol": "freedom",
                "tag": "direct"
            }
        ],
        "routing": {
            "domainStrategy": "AsIs",
            "rules": routing_rules(routing)
        }
    }))
}

/// Builds the routing rules. The LAN rule always comes first so local services
/// keep working; one rule per GeoIP country follows.
fn routing_rules(routing: &RoutingOptions) -> Vec<Value> {
    let mut rules = vec![json!({
        "type": "field",
        "ip": PRIVATE_RANGES,
        "outboundTag": "direct"
    })];

    for country in &routing.direct_countries {
        rules.push(json!({
            "type": "field",
            "ip": [format!("geoip:{country}")],
            "outboundTag": "direct"
        }));
    }

    rules
}

/// Builds the proxy outbound for a parsed link.
pub fn outbound(link: &ParsedLink) -> Result<Value, ConfigError> {
    let stream = stream_settings(link);

    let value = match link.protocol {
        Protocol::Vless => {
            let mut user = json!({
                "id": link.userinfo,
                "encryption": link.params.get("encryption").cloned().unwrap_or_else(|| "none".into()),
            });
            if let Some(flow) = link.params.get("flow") {
                user["flow"] = json!(flow);
            }
            json!({
                "protocol": "vless",
                "tag": "proxy",
                "settings": {
                    "vnext": [{
                        "address": link.host,
                        "port": link.port,
                        "users": [user]
                    }]
                },
                "streamSettings": stream
            })
        }
        Protocol::Vmess => {
            let alter_id: u32 = link
                .params
                .get("aid")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            json!({
                "protocol": "vmess",
                "tag": "proxy",
                "settings": {
                    "vnext": [{
                        "address": link.host,
                        "port": link.port,
                        "users": [{
                            "id": link.userinfo,
                            "alterId": alter_id,
                            "security": link.params.get("scy").cloned().unwrap_or_else(|| "auto".into())
                        }]
                    }]
                },
                "streamSettings": stream
            })
        }
        Protocol::Trojan => json!({
            "protocol": "trojan",
            "tag": "proxy",
            "settings": {
                "servers": [{
                    "address": link.host,
                    "port": link.port,
                    "password": link.userinfo
                }]
            },
            "streamSettings": stream
        }),
        Protocol::Shadowsocks => {
            let Some((method, password)) = link.userinfo.split_once(':') else {
                return Err(ConfigError::ShadowSocksUserInfo);
            };
            json!({
                "protocol": "shadowsocks",
                "tag": "proxy",
                "settings": {
                    "servers": [{
                        "address": link.host,
                        "port": link.port,
                        "method": method,
                        "password": password
                    }]
                },
                "streamSettings": stream
            })
        }
    };

    Ok(value)
}

fn stream_settings(link: &ParsedLink) -> Value {
    let params = &link.params;

    // `net` is the transport for vmess JSON, `type` is the network for
    // vless/trojan links (vmess `type` is the header type, not the transport).
    let network = params
        .get("net")
        .or_else(|| params.get("type"))
        .map(String::as_str)
        .unwrap_or("tcp");
    let network = match network {
        "none" | "" => "tcp",
        other => other,
    };

    let mut security = match params.get("security") {
        Some(value) if value != "none" => value.clone(),
        _ => match params.get("tls").map(String::as_str) {
            Some("tls") => "tls".to_string(),
            _ => "none".to_string(),
        },
    };
    // Trojan always speaks TLS unless the link says otherwise.
    if link.protocol == Protocol::Trojan && security == "none" {
        security = "tls".to_string();
    }

    let server_name = params
        .get("sni")
        .or_else(|| params.get("host"))
        .cloned()
        .unwrap_or_else(|| link.host.clone());

    let mut stream = json!({ "network": network });

    if security != "none" {
        stream["security"] = json!(security);
    }

    match security.as_str() {
        "tls" => {
            let mut tls = json!({ "serverName": server_name });
            if matches!(
                params.get("allowInsecure").map(String::as_str),
                Some("1" | "true")
            ) {
                tls["allowInsecure"] = json!(true);
            }
            if let Some(alpn) = params.get("alpn") {
                let list: Vec<&str> = alpn
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect();
                if !list.is_empty() {
                    tls["alpn"] = json!(list);
                }
            }
            if let Some(fingerprint) = params.get("fp") {
                tls["fingerprint"] = json!(fingerprint);
            }
            stream["tlsSettings"] = tls;
        }
        "reality" => {
            let mut reality = json!({ "serverName": server_name });
            for (key, target) in [
                ("fp", "fingerprint"),
                ("pbk", "publicKey"),
                ("sid", "shortId"),
                ("spx", "spiderX"),
            ] {
                if let Some(value) = params.get(key) {
                    reality[target] = json!(value);
                }
            }
            stream["realitySettings"] = reality;
        }
        _ => {}
    }

    match network {
        "ws" => {
            let mut ws = json!({
                "path": params.get("path").cloned().unwrap_or_else(|| "/".into())
            });
            if let Some(host) = params.get("host") {
                ws["headers"] = json!({ "Host": host });
            }
            stream["wsSettings"] = ws;
        }
        "grpc" => {
            let service_name = params
                .get("serviceName")
                .or_else(|| params.get("path"))
                .cloned()
                .unwrap_or_default();
            stream["grpcSettings"] = json!({ "serviceName": service_name });
        }
        "http" => {
            let mut http = json!({});
            if let Some(path) = params.get("path") {
                http["path"] = json!(path);
            }
            if let Some(host) = params.get("host") {
                http["host"] = json!([host]);
            }
            stream["httpSettings"] = http;
        }
        _ => {}
    }

    stream
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::parse_link;

    fn tun() -> TunOptions {
        TunOptions::default()
    }

    #[test]
    fn vless_ws_tls() {
        let link = parse_link(
            "vless://uuid-1@example.com:443?type=ws&security=tls&path=%2Fws&host=cdn.example.com&sni=cdn.example.com#N",
        )
        .expect("link");
        let config = config(&link, &tun()).expect("config");

        assert_eq!(config["inbounds"][0]["protocol"], "tun");
        assert_eq!(config["inbounds"][0]["settings"]["name"], "nmv2ray0");

        let out = &config["outbounds"][0];
        assert_eq!(out["protocol"], "vless");
        assert_eq!(out["settings"]["vnext"][0]["address"], "example.com");
        assert_eq!(out["settings"]["vnext"][0]["port"], 443);
        assert_eq!(out["settings"]["vnext"][0]["users"][0]["id"], "uuid-1");
        assert_eq!(
            out["settings"]["vnext"][0]["users"][0]["encryption"],
            "none"
        );
        assert_eq!(out["streamSettings"]["network"], "ws");
        assert_eq!(out["streamSettings"]["security"], "tls");
        assert_eq!(out["streamSettings"]["wsSettings"]["path"], "/ws");
        assert_eq!(
            out["streamSettings"]["wsSettings"]["headers"]["Host"],
            "cdn.example.com"
        );
        assert_eq!(
            out["streamSettings"]["tlsSettings"]["serverName"],
            "cdn.example.com"
        );
    }

    #[test]
    fn vless_reality_with_flow() {
        let link = parse_link(
            "vless://uuid@example.com:443?security=reality&sni=www.example.com&fp=chrome&pbk=PUB&sid=ab&flow=xtls-rprx-vision#R",
        )
        .expect("link");
        let out = outbound(&link).expect("outbound");

        assert_eq!(out["streamSettings"]["security"], "reality");
        assert_eq!(
            out["streamSettings"]["realitySettings"]["serverName"],
            "www.example.com"
        );
        assert_eq!(out["streamSettings"]["realitySettings"]["publicKey"], "PUB");
        assert_eq!(out["streamSettings"]["realitySettings"]["shortId"], "ab");
        assert_eq!(
            out["streamSettings"]["realitySettings"]["fingerprint"],
            "chrome"
        );
        assert_eq!(
            out["settings"]["vnext"][0]["users"][0]["flow"],
            "xtls-rprx-vision"
        );
    }

    #[test]
    fn vmess_ws_tls() {
        let encoded = {
            use base64::engine::general_purpose::STANDARD;
            use base64::Engine as _;
            let json = serde_json::json!({
                "v": "2", "ps": "V", "add": "example.com", "port": "443",
                "id": "uuid", "aid": "0", "net": "ws", "type": "none",
                "host": "cdn.example.com", "path": "/ws", "tls": "tls",
                "sni": "cdn.example.com"
            });
            STANDARD.encode(serde_json::to_vec(&json).unwrap())
        };
        let link = parse_link(&format!("vmess://{encoded}")).expect("link");
        let out = outbound(&link).expect("outbound");

        assert_eq!(out["protocol"], "vmess");
        assert_eq!(out["settings"]["vnext"][0]["users"][0]["id"], "uuid");
        assert_eq!(out["settings"]["vnext"][0]["users"][0]["alterId"], 0);
        assert_eq!(out["streamSettings"]["network"], "ws");
        assert_eq!(out["streamSettings"]["security"], "tls");
    }

    #[test]
    fn trojan_defaults_to_tls() {
        let link = parse_link("trojan://secret@example.org:8443?sni=example.org#T").expect("link");
        let out = outbound(&link).expect("outbound");

        assert_eq!(out["protocol"], "trojan");
        assert_eq!(out["settings"]["servers"][0]["password"], "secret");
        assert_eq!(out["streamSettings"]["security"], "tls");
        assert_eq!(
            out["streamSettings"]["tlsSettings"]["serverName"],
            "example.org"
        );
    }

    #[test]
    fn shadowsocks_method_and_password() {
        let link = parse_link("ss://YWVzLTI1Ni1nY206cGFzcw==@example.net:8388#S").expect("link");
        let out = outbound(&link).expect("outbound");

        assert_eq!(out["protocol"], "shadowsocks");
        assert_eq!(out["settings"]["servers"][0]["method"], "aes-256-gcm");
        assert_eq!(out["settings"]["servers"][0]["password"], "pass");
    }

    #[test]
    fn shadowsocks_without_password_fails() {
        let mut link = parse_link("ss://YWVzLTI1Ni1nY206cGFzcw==@example.net:8388").expect("link");
        link.userinfo = "aes-256-gcm".to_string();
        assert_eq!(outbound(&link), Err(ConfigError::ShadowSocksUserInfo));
    }

    #[test]
    fn tun_options_are_written() {
        let link = parse_link("vless://u@example.com:443#N").expect("link");
        let tun = TunOptions {
            name: "tun9".into(),
            mtu: 1400,
            address: "10.0.0.1/30".into(),
            routes: vec!["0.0.0.0/0".into(), "::/0".into()],
            dns: vec!["9.9.9.9".into()],
        };
        let config = config(&link, &tun).expect("config");
        let settings = &config["inbounds"][0]["settings"];

        assert_eq!(settings["name"], "tun9");
        assert_eq!(settings["mtu"], 1400);
        assert_eq!(settings["gateway"][0], "10.0.0.1/30");
        assert_eq!(settings["autoSystemRoutingTable"][1], "::/0");
        assert_eq!(settings["dns"][0], "9.9.9.9");
    }

    #[test]
    fn direct_outbound_is_present() {
        let link = parse_link("vless://u@example.com:443#N").expect("link");
        let config = config(&link, &tun()).expect("config");
        assert_eq!(config["outbounds"][1]["protocol"], "freedom");
    }

    #[test]
    fn private_ranges_bypass_the_proxy() {
        let link = parse_link("vless://u@example.com:443#N").expect("link");
        let config = config(&link, &tun()).expect("config");
        let rules = config["routing"]["rules"].as_array().expect("rules");

        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["outboundTag"], "direct");
        let ranges = rules[0]["ip"].as_array().expect("ranges");
        assert!(ranges.iter().any(|value| value == "192.168.0.0/16"));
        assert!(ranges.iter().any(|value| value == "10.0.0.0/8"));
    }

    #[test]
    fn geoip_country_gets_its_own_rule() {
        let link = parse_link("vless://u@example.com:443#N").expect("link");
        let routing = RoutingOptions::parse("ru, CN");
        let config = config_with_routing(&link, &tun(), &routing).expect("config");
        let rules = config["routing"]["rules"].as_array().expect("rules");

        assert_eq!(rules.len(), 3);
        assert_eq!(rules[1]["ip"][0], "geoip:ru");
        assert_eq!(rules[2]["ip"][0], "geoip:cn");
        assert_eq!(rules[1]["outboundTag"], "direct");
        assert_eq!(rules[2]["outboundTag"], "direct");
    }

    #[test]
    fn tun_inbound_does_not_sniff() {
        let link = parse_link("vless://u@example.com:443#N").expect("link");
        let routing = RoutingOptions::parse("ru");
        let config = config_with_routing(&link, &tun(), &routing).expect("config");

        // `destOverride` would replace the destination IP with a domain, and an
        // `ip` rule never matches a domain under `domainStrategy: "AsIs"`.
        assert!(config["inbounds"][0].get("sniffing").is_none());
        assert_eq!(config["routing"]["rules"][1]["ip"][0], "geoip:ru");
    }

    #[test]
    fn routing_parse_normalizes_and_deduplicates() {
        let routing = RoutingOptions::parse(" RU , geoip:cn,ru, ,toolongcode");
        assert_eq!(
            routing.direct_countries,
            vec!["ru".to_string(), "cn".to_string()]
        );
    }

    #[test]
    fn routing_parse_drops_invalid_entries() {
        assert!(RoutingOptions::parse("").is_empty());
        assert!(RoutingOptions::parse("r").is_empty());
        assert!(RoutingOptions::parse("r u").is_empty());
        assert!(RoutingOptions::parse("ру").is_empty());
        assert!(RoutingOptions::parse("a/b").is_empty());
    }
}
