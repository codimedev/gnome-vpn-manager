//! Subscription download.

use std::time::Duration;

/// Refuse obviously oversized bodies.
const MAX_BODY: usize = 4 * 1024 * 1024;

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
