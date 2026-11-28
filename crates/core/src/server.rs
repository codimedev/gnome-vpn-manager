//! A single VPN server from a subscription.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Vmess,
    Vless,
    Trojan,
    Shadowsocks,
}

impl Protocol {
    pub fn from_scheme(scheme: &str) -> Option<Self> {
        match scheme.to_ascii_lowercase().as_str() {
            "vmess" => Some(Self::Vmess),
            "vless" => Some(Self::Vless),
            "trojan" => Some(Self::Trojan),
            "ss" => Some(Self::Shadowsocks),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vmess => "vmess",
            Self::Vless => "vless",
            Self::Trojan => "trojan",
            Self::Shadowsocks => "shadowsocks",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// Stable identifier: derived from the original link, so it survives
    /// subscription refreshes as long as the server entry does not change.
    pub id: String,
    /// Display name from the link fragment or the vmess `ps` field.
    pub name: String,
    /// Country, when the subscription provides it. Currently always `None`.
    pub country: Option<String>,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// Original link, kept verbatim for the Xray config generator.
    pub raw: String,
}

impl Server {
    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Stable 64-bit FNV-1a hash, rendered as hex.
pub fn stable_id(value: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_id_is_deterministic_and_short() {
        let id = stable_id("vless://a@b:1");
        assert_eq!(id, stable_id("vless://a@b:1"));
        assert_ne!(id, stable_id("vless://a@b:2"));
        assert_eq!(id.len(), 16);
    }
}
