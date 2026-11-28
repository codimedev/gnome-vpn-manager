//! Client for the unprivileged helper service.

use zbus::proxy;

#[proxy(
    interface = "org.freedesktop.NetworkManager.v2ray.Helper",
    default_service = "org.freedesktop.NetworkManager.v2ray.Helper",
    default_path = "/org/freedesktop/NetworkManager/v2ray/Helper"
)]
pub trait Helper {
    fn get_servers(&self, subscription_id: &str) -> zbus::Result<String>;
    fn refresh(&self, subscription_id: &str, url: &str) -> zbus::Result<String>;
    fn probe(&self, subscription_id: &str) -> zbus::Result<String>;
    fn get_status(&self) -> zbus::Result<String>;
    fn ensure_geoip(&self) -> zbus::Result<String>;
}
