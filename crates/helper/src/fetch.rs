//! Subscription download.

use std::time::Duration;

/// Refuse obviously oversized bodies.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// `geoip.dat` is about 17 MB today; leave room to grow.
const MAX_GEOIP_BODY: usize = 64 * 1024 * 1024;
/// A GeoIP database smaller than this is certainly wrong (an HTML error page,
/// a redirect stub, a truncated download).
const MIN_GEOIP_BODY: usize = 1024 * 1024;
/// Default source: the community GeoIP database used by most V2Ray clients.
pub const DEFAULT_GEOIP_URL: &str =
    "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/geoip.dat";

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid subscription URL")]
    InvalidUrl,
    #[error("subscription download failed")]
    Network,
    #[error("subscription is too large")]
    TooLarge,
    #[error("subscription is empty")]
    Empty,
}

pub fn fetch(url: &str) -> Result<String, FetchError> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(FetchError::InvalidUrl);
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("nm-v2ray/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    // Never include the URL in the error: it is a secret.
    let mut response = agent.get(url).call().map_err(|_| FetchError::Network)?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY as u64)
        .read_to_string()
        .map_err(|_| FetchError::Network)?;

    if body.len() >= MAX_BODY {
        return Err(FetchError::TooLarge);
    }
    if body.trim().is_empty() {
        return Err(FetchError::Empty);
    }
    Ok(body)
}
#[derive(Debug, thiserror::Error)]
pub enum GeoipError {
    #[error("invalid GeoIP URL")]
    InvalidUrl,
    #[error("GeoIP download failed")]
    Network,
    #[error("GeoIP data is too large")]
    TooLarge,
    #[error("GeoIP data looks invalid")]
    Invalid,
}

/// Downloads `geoip.dat` for Xray's `geoip:` routing rules.
pub fn fetch_geoip(url: &str) -> Result<Vec<u8>, GeoipError> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(GeoipError::InvalidUrl);
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(concat!("nm-v2ray/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    let mut response = agent.get(url).call().map_err(|_| GeoipError::Network)?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_GEOIP_BODY as u64)
        .read_to_vec()
        .map_err(|_| GeoipError::Network)?;

    if body.len() >= MAX_GEOIP_BODY {
        return Err(GeoipError::TooLarge);
    }
    // GeoIPList is a protobuf message whose first field is `0x0a`; anything else
    // is an error page or a partial download.
    if body.len() < MIN_GEOIP_BODY || body.first() != Some(&0x0a) {
        return Err(GeoipError::Invalid);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geoip_rejects_non_http_urls() {
        assert!(matches!(
            fetch_geoip("file:///etc/passwd"),
            Err(GeoipError::InvalidUrl)
        ));
        assert!(matches!(fetch_geoip("  "), Err(GeoipError::InvalidUrl)));
    }
}
