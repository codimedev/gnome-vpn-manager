//! Pure logic of the V2Ray NetworkManager plugin.
//!
//! This crate deliberately has no I/O, no async runtime and no NetworkManager
//! dependency, so it can be tested without root, network access or a session bus.

pub mod median;
pub mod selection;
pub mod server;
pub mod subscription;
pub mod xray;

pub use median::median;
pub use selection::{select, Probe, Reason, SelectError, Selection, DEFAULT_K};
pub use server::{stable_id, Protocol, Server};
pub use subscription::{decode_payload, parse_link, parse_servers, ParsedLink};
pub use xray::{
    config as xray_config, config_with_routing as xray_config_with_routing,
    outbound as xray_outbound, ConfigError, RoutingOptions, TunOptions,
};
