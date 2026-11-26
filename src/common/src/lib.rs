use serde::{Deserialize, Serialize};

pub const BUS_NAME: &str = "io.github.gnomewireguard.Manager";
pub const OBJECT_PATH: &str = "/io/github/gnomewireguard/Manager";
pub const SETTINGS_APP: &str = "io.github.gnomewireguard.Settings";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub interface: Option<String>,
    pub backend: Backend,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    NetworkManager,
    WgQuick,
}
