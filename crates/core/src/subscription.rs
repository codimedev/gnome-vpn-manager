//! Subscription parsing: base64 envelope + server links.
//!
//! Supported link formats:
//! - `vless://uuid@host:port?params#name`
//! - `trojan://password@host:port?params#name`
//! - `ss://base64(method:password)@host:port#name` (SIP002) and
//!   `ss://base64(method:password@host:port)#name`
//! - `vmess://base64(json)`

use std::collections::HashMap;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use percent_encoding::percent_decode_str;

use crate::server::{stable_id, Protocol, Server};

/// A link parsed far enough to generate an Xray outbound.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedLink {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// vless/vmess: uuid; trojan: password; shadowsocks: `method:password`.
    pub userinfo: String,
    pub params: HashMap<String, String>,
    pub name: Option<String>,
}

/// Unwraps a base64-encoded subscription body.
///
/// Plain-text bodies (or anything that does not decode into text containing
/// `://`) are returned unchanged.
pub fn decode_payload(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return trimmed.to_string();
    }

    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 8 {
        return trimmed.to_string();
    }

    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(compact.as_bytes()) {
            if let Ok(text) = String::from_utf8(bytes) {
                if text.contains("://") {
                    return text.trim().to_string();
                }
            }
        }
    }

    trimmed.to_string()
}

/// Parses a whole subscription body.
pub fn parse_servers(input: &str) -> Vec<Server> {
    decode_payload(input)
        .lines()
        .filter_map(parse_server)
        .collect()
}

fn parse_server(line: &str) -> Option<Server> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let link = parse_link(line)?;
    Some(Server {
        id: stable_id(line),
        name: link
            .name
            .clone()
            .unwrap_or_else(|| format!("{}:{}", link.host, link.port)),
        country: None,
        protocol: link.protocol,
        host: link.host.clone(),
        port: link.port,
        raw: line.to_string(),
    })
}

/// Parses a single link into the parameters needed for a config.
pub fn parse_link(raw: &str) -> Option<ParsedLink> {
    let line = raw.trim();
    let (scheme, rest) = line.split_once("://")?;
    let protocol = Protocol::from_scheme(scheme)?;
    let (rest, name) = split_fragment(rest);

    if protocol == Protocol::Vmess {
        return parse_vmess_link(rest, name);
    }

    let (authority, query) = match rest.split_once('?') {
        Some((authority, query)) => (authority, Some(query)),
        None => (rest, None),
    };
    let params = parse_query(query);

    // Legacy shadowsocks: ss://base64(method:password@host:port)
    if authority.find('@').is_none() {
        if protocol == Protocol::Shadowsocks {
            let decoded =
                decode_any_base64(authority).and_then(|bytes| String::from_utf8(bytes).ok())?;
            let (userinfo, hostport) = decoded.rsplit_once('@')?;
            let (host, port) = parse_host_port(hostport)?;
            return Some(ParsedLink {
                protocol,
                host,
                port,
                userinfo: userinfo.to_string(),
                params,
                name,
            });
        }
        return None;
    }

    let (userinfo_raw, hostport) = authority.rsplit_once('@')?;
    if userinfo_raw.is_empty() {
        return None;
    }

    let userinfo = if protocol == Protocol::Shadowsocks {
        decode_any_base64(userinfo_raw)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_else(|| percent_decode(userinfo_raw))
    } else {
        percent_decode(userinfo_raw)
    };

    let (host, port) = parse_host_port(hostport)?;

    Some(ParsedLink {
        protocol,
        host,
        port,
        userinfo,
        params,
        name,
    })
}

fn parse_vmess_link(rest: &str, name: Option<String>) -> Option<ParsedLink> {
    let payload = rest.split('?').next().unwrap_or(rest);
    let bytes = decode_any_base64(payload)?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;

    let host = json.get("add")?.as_str()?.to_string();
    let port = match json.get("port")? {
        serde_json::Value::Number(number) => number.as_u64()? as u16,
        serde_json::Value::String(text) => text.parse().ok()?,
        _ => return None,
    };
    // Older fixtures/subscriptions sometimes omit the id; keep the server
    // listed and let config validation reject it later.
    let id = json
        .get("id")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();

    let mut params = HashMap::new();
    for key in [
        "net", "tls", "host", "path", "sni", "aid", "scy", "alpn", "fp", "type",
    ] {
        let Some(value) = json.get(key) else { continue };
        let text = match value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Number(number) => number.to_string(),
            _ => continue,
        };
        if !text.is_empty() {
            params.insert(key.to_string(), text);
        }
    }

    let name = json
        .get("ps")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(name);

    Some(ParsedLink {
        protocol: Protocol::Vmess,
        host,
        port,
        userinfo: id,
        params,
        name,
    })
}

/// Splits `...?query#fragment` into the remainder and the decoded name.
fn split_fragment(rest: &str) -> (&str, Option<String>) {
    match rest.split_once('#') {
        Some((head, fragment)) => {
            let name = percent_decode(fragment).trim().to_string();
            (head, Some(name).filter(|name| !name.is_empty()))
        }
        None => (rest, None),
    }
}

fn parse_query(query: Option<&str>) -> HashMap<String, String> {
    let mut params = HashMap::new();
    let Some(query) = query else {
        return params;
    };

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(key), percent_decode(value));
    }
    params
}

fn percent_decode(value: &str) -> String {
    percent_decode_str(value).decode_utf8_lossy().to_string()
}

fn parse_host_port(authority: &str) -> Option<(String, u16)> {
    let authority = authority.trim_end_matches('/');

    // IPv6 literal: [::1]:443
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = tail.strip_prefix(':')?.trim_end_matches('/').parse().ok()?;
        return Some((format!("[{host}]"), port));
    }

    let (host, port) = authority.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    let port = port.trim_end_matches('/').parse().ok()?;
    Some((host.to_string(), port))
}

fn decode_any_base64(value: &str) -> Option<Vec<u8>> {
    let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(compact.as_bytes()) {
            return Some(bytes);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    const PLAIN: &str = "vless://uuid@example.com:443?type=tcp#Tokyo\n\
                         vmess://eyJhZGQiOiJleGFtcGxlLmNvbSIsInBvcnQiOjgwODAsInBzIjoiT3NsbyJ9\n\
                         trojan://pass@example.org:8443#Berlin%20DE\n\
                         ss://YWVzLTI1Ni1nY206cGFzcw==@example.net:8388#Oslo\n";

    #[test]
    fn parses_all_protocols() {
        let servers = parse_servers(PLAIN);
        assert_eq!(servers.len(), 4);

        assert_eq!(servers[0].protocol, Protocol::Vless);
        assert_eq!(servers[0].host, "example.com");
        assert_eq!(servers[0].port, 443);
        assert_eq!(servers[0].name, "Tokyo");

        assert_eq!(servers[1].protocol, Protocol::Vmess);
        assert_eq!(servers[1].host, "example.com");
        assert_eq!(servers[1].port, 8080);
        assert_eq!(servers[1].name, "Oslo");

        assert_eq!(servers[2].protocol, Protocol::Trojan);
        assert_eq!(servers[2].name, "Berlin DE");
        assert_eq!(servers[2].port, 8443);

        assert_eq!(servers[3].protocol, Protocol::Shadowsocks);
        assert_eq!(servers[3].host, "example.net");
        assert_eq!(servers[3].port, 8388);
    }

    #[test]
    fn ids_are_stable_and_unique() {
        let servers = parse_servers(PLAIN);
        let again = parse_servers(PLAIN);
        assert_eq!(servers, again);
        let ids: std::collections::HashSet<_> = servers.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids.len(), servers.len());
    }

    #[test]
    fn decodes_base64_envelope() {
        let encoded = STANDARD.encode(PLAIN.as_bytes());
        assert_eq!(parse_servers(&encoded).len(), 4);
    }

    #[test]
    fn decodes_base64_with_line_breaks() {
        let encoded = STANDARD.encode(PLAIN.as_bytes());
        let wrapped: String = encoded
            .as_bytes()
            .chunks(40)
            .map(|c| format!("{}\n", std::str::from_utf8(c).unwrap()))
            .collect();
        assert_eq!(parse_servers(&wrapped).len(), 4);
    }

    #[test]
    fn ipv6_and_missing_fragment() {
        let servers = parse_servers("vless://u@[2001:db8::1]:443?type=tcp");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].host, "[2001:db8::1]");
        assert_eq!(servers[0].port, 443);
        assert_eq!(servers[0].name, "[2001:db8::1]:443");
    }

    #[test]
    fn ignores_unknown_and_broken_lines() {
        let body = "\n# comment\nhttp://example.com\nhysteria2://x@example.com:443\n\
                    vless://no-port@example.com\nvless://a@b:1\n";
        let servers = parse_servers(body);
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].host, "b");
    }

    #[test]
    fn garbage_is_not_decoded() {
        assert!(parse_servers("not a subscription").is_empty());
    }

    #[test]
    fn vless_params_are_parsed() {
        let link = parse_link(
            "vless://11111111-2222-3333-4444-555555555555@example.com:443?type=ws&security=tls&path=%2Fws&host=cdn.example.com&sni=cdn.example.com#Node%201",
        )
        .expect("link");

        assert_eq!(link.protocol, Protocol::Vless);
        assert_eq!(link.userinfo, "11111111-2222-3333-4444-555555555555");
        assert_eq!(link.params.get("type").map(String::as_str), Some("ws"));
        assert_eq!(link.params.get("security").map(String::as_str), Some("tls"));
        assert_eq!(link.params.get("path").map(String::as_str), Some("/ws"));
        assert_eq!(link.name.as_deref(), Some("Node 1"));
    }

    #[test]
    fn vless_reality_params() {
        let link = parse_link(
            "vless://uuid@example.com:443?security=reality&sni=www.example.com&fp=chrome&pbk=PUBKEY&sid=abcd&flow=xtls-rprx-vision#R",
        )
        .expect("link");
        assert_eq!(
            link.params.get("security").map(String::as_str),
            Some("reality")
        );
        assert_eq!(link.params.get("pbk").map(String::as_str), Some("PUBKEY"));
        assert_eq!(
            link.params.get("flow").map(String::as_str),
            Some("xtls-rprx-vision")
        );
    }

    #[test]
    fn shadowsocks_userinfo_is_base64() {
        let link = parse_link("ss://YWVzLTI1Ni1nY206cGFzcw==@example.net:8388#Oslo").expect("link");
        assert_eq!(link.userinfo, "aes-256-gcm:pass");
    }

    #[test]
    fn shadowsocks_legacy_form() {
        let encoded = STANDARD.encode("chacha20-ietf-poly1305:secret@example.net:8388");
        let link = parse_link(&format!("ss://{encoded}#Legacy")).expect("link");
        assert_eq!(link.host, "example.net");
        assert_eq!(link.port, 8388);
        assert_eq!(link.userinfo, "chacha20-ietf-poly1305:secret");
    }

    #[test]
    fn vmess_params_are_mapped() {
        let json = serde_json::json!({
            "v": "2", "ps": "Fast", "add": "example.com", "port": "443",
            "id": "11111111-2222-3333-4444-555555555555", "aid": "0",
            "net": "ws", "type": "none", "host": "cdn.example.com",
            "path": "/ws", "tls": "tls", "sni": "cdn.example.com"
        });
        let encoded = STANDARD.encode(serde_json::to_vec(&json).unwrap());
        let link = parse_link(&format!("vmess://{encoded}")).expect("link");

        assert_eq!(link.protocol, Protocol::Vmess);
        assert_eq!(link.userinfo, "11111111-2222-3333-4444-555555555555");
        assert_eq!(link.params.get("net").map(String::as_str), Some("ws"));
        assert_eq!(link.params.get("tls").map(String::as_str), Some("tls"));
        assert_eq!(link.params.get("aid").map(String::as_str), Some("0"));
        assert_eq!(link.name.as_deref(), Some("Fast"));
    }
}
