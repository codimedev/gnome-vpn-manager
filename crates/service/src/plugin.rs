//! `org.freedesktop.NetworkManager.VPN.Plugin` implementation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tokio::task::JoinHandle;
use zbus::interface;
use zbus::zvariant::{OwnedVariant, Variant};

use nm_v2ray_nm as nm;

use crate::activation;
use crate::direct::DirectApps;
use crate::engine::Engine;
use crate::profile::{Settings, VpnProfile};

pub const STATE_INIT: u32 = 1;
pub const STATE_STARTING: u32 = 3;
pub const STATE_STARTED: u32 = 4;
pub const STATE_STOPPING: u32 = 5;
pub const STATE_STOPPED: u32 = 6;

pub const FAILURE_LOGIN_FAILED: u32 = 0;
pub const FAILURE_CONNECT_FAILED: u32 = 1;

/// Shared state between the D-Bus object and the activation task.
pub struct Ctx {
    connection: zbus::Connection,
    state: AtomicU32,
    engine: Mutex<Option<Engine>>,
    direct: Mutex<Option<DirectApps>>,
}

impl Ctx {
    pub fn new(connection: zbus::Connection) -> Self {
        Self {
            connection,
            state: AtomicU32::new(STATE_INIT),
            engine: Mutex::new(None),
            direct: Mutex::new(None),
        }
    }

    pub fn state(&self) -> u32 {
        self.state.load(Ordering::SeqCst)
    }

    pub fn connection(&self) -> &zbus::Connection {
        &self.connection
    }

    pub fn set_engine(&self, engine: Engine) {
        *self.engine.lock().unwrap() = Some(engine);
    }

    pub fn stop_engine(&self) {
        if let Some(engine) = self.engine.lock().unwrap().take() {
            engine.stop();
        }
    }

    /// Keeps the per-application routing alive for the lifetime of the session.
    pub fn set_direct(&self, direct: DirectApps) {
        *self.direct.lock().unwrap() = Some(direct);
    }

    /// Removes the nftables table, the policy rule and the direct cgroup.
    pub fn stop_direct(&self) {
        let direct = self.direct.lock().unwrap().take();
        drop(direct);
    }

    async fn emit_dict(&self, member: &str, dict: HashMap<&str, Variant<'_>>) {
        if let Err(error) = self
            .connection
            .emit_signal(
                None::<&str>,
                nm::VPN_PLUGIN_PATH,
                nm::VPN_PLUGIN_INTERFACE,
                member,
                &(dict,),
            )
            .await
        {
            tracing::warn!("failed to emit {member}: {error}");
        }
    }

    /// Generic connection config (`tundev`, `mtu`, ...).
    pub async fn emit_config(&self, config: HashMap<&str, Variant<'_>>) {
        self.emit_dict("Config", config).await;
    }

    /// IPv4 configuration for NetworkManager.
    pub async fn emit_ip4_config(&self, config: HashMap<&str, Variant<'_>>) {
        self.emit_dict("Ip4Config", config).await;
    }

    pub async fn emit_state(&self, state: u32) {
        self.state.store(state, Ordering::SeqCst);

        if let Err(error) = self
            .connection
            .emit_signal(
                None::<&str>,
                nm::VPN_PLUGIN_PATH,
                nm::VPN_PLUGIN_INTERFACE,
                "StateChanged",
                &(state,),
            )
            .await
        {
            tracing::warn!("failed to emit StateChanged: {error}");
        }

        // NetworkManager also watches the State property, and the generated
        // GDBus service in libnm emits PropertiesChanged automatically.
        let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
        changed.insert("State", Variant::from(state));
        if let Err(error) = self
            .connection
            .emit_signal(
                None::<&str>,
                nm::VPN_PLUGIN_PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(nm::VPN_PLUGIN_INTERFACE, changed, Vec::<&str>::new()),
            )
            .await
        {
            tracing::warn!("failed to emit PropertiesChanged: {error}");
        }
    }

    pub async fn emit_failure(&self, reason: u32) {
        if let Err(error) = self
            .connection
            .emit_signal(
                None::<&str>,
                nm::VPN_PLUGIN_PATH,
                nm::VPN_PLUGIN_INTERFACE,
                "Failure",
                &(reason,),
            )
            .await
        {
            tracing::warn!("failed to emit Failure: {error}");
        }
    }
}

pub struct VpnPlugin {
    ctx: Arc<Ctx>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl VpnPlugin {
    pub fn new(ctx: Arc<Ctx>) -> Self {
        Self {
            ctx,
            task: Mutex::new(None),
        }
    }

    async fn start(&self, settings: Settings) {
        self.ctx.stop_direct();
        self.ctx.stop_engine();
        let state = self.ctx.state();
        if state == STATE_STARTING || state == STATE_STARTED {
            tracing::warn!("Connect while already in state {state}, ignoring");
            return;
        }

        let profile = match VpnProfile::from_settings(&settings) {
            Ok(profile) => profile,
            Err(error) => {
                tracing::error!("invalid connection profile: {error}");
                self.ctx.emit_failure(FAILURE_LOGIN_FAILED).await;
                self.ctx.emit_state(STATE_STOPPED).await;
                return;
            }
        };

        if profile.subscription_url.is_none() {
            // Interactive prompting would require an `auth-dialog` binary that
            // gnome-shell speaks a private protocol with. For the MVP the URL is
            // entered in the GTK editor and stored in vpn.secrets, so fail fast
            // with an explanation instead of triggering a broken agent dialog.
            tracing::error!(
                "the profile has no subscription URL; open the profile editor and set one"
            );
            self.ctx.emit_failure(FAILURE_LOGIN_FAILED).await;
            self.ctx.emit_state(STATE_STOPPED).await;
            return;
        }

        tracing::info!(
            mode = profile.mode.as_str(),
            preferred = profile.preferred_server.as_deref().unwrap_or("-"),
            k_factor = profile.k_factor,
            "activation requested"
        );

        self.ctx.state.store(STATE_STARTING, Ordering::SeqCst);
        let ctx = Arc::clone(&self.ctx);
        let handle = tokio::spawn(async move {
            activation::run(ctx, profile).await;
        });
        if let Some(previous) = self.task.lock().unwrap().replace(handle) {
            previous.abort();
        }
    }

    fn abort_activation(&self) {
        if let Some(handle) = self.task.lock().unwrap().take() {
            handle.abort();
        }
    }
}

#[interface(name = "org.freedesktop.NetworkManager.VPN.Plugin")]
impl VpnPlugin {
    /// NetworkManager expects no return value here: progress is reported only
    /// through `StateChanged` / `Failure`.
    #[zbus(name = "Connect")]
    async fn connect(&self, connection: Settings) {
        self.start(connection).await;
    }

    #[zbus(name = "ConnectInteractive")]
    async fn connect_interactive(
        &self,
        connection: Settings,
        _details: HashMap<String, OwnedVariant>,
    ) {
        self.start(connection).await;
    }

    /// The plugin never asks NetworkManager for interactive secrets.
    ///
    /// Everything it needs comes from the profile (`vpn.data` and
    /// `vpn.secrets`), which the GTK editor fills in. Returning a setting name
    /// here would make gnome-shell look for an `auth-dialog` helper, and there
    /// is no generic dialog for VPN secrets.
    #[zbus(name = "NeedSecrets")]
    async fn need_secrets(&self, _settings: Settings) -> String {
        String::new()
    }

    #[zbus(name = "NewSecrets")]
    async fn new_secrets(&self, connection: Settings) {
        tracing::info!("NewSecrets received, resuming activation");
        self.start(connection).await;
    }

    #[zbus(name = "Disconnect")]
    async fn disconnect(&self) {
        self.abort_activation();
        self.ctx.stop_direct();
        self.ctx.stop_engine();
        let state = self.ctx.state();
        if state != STATE_STOPPED && state != STATE_INIT {
            tracing::info!("disconnecting from state {state}");
            self.ctx.emit_state(STATE_STOPPING).await;
            self.ctx.emit_state(STATE_STOPPED).await;
        }

        // NetworkManager spawns one plugin process per activation (each with its
        // own --bus-name), so after Disconnect there is nothing left to serve.
        // Exit instead of lingering as an orphan; the delay lets zbus flush the
        // method reply first.
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            std::process::exit(0);
        });
    }

    #[zbus(name = "SetConfig")]
    async fn set_config(&self, config: HashMap<String, OwnedVariant>) {
        tracing::debug!("SetConfig: {} entries", config.len());
    }

    #[zbus(name = "SetIp4Config")]
    async fn set_ip4_config(&self, config: HashMap<String, OwnedVariant>) {
        tracing::debug!("SetIp4Config: {} entries", config.len());
    }

    #[zbus(name = "SetIp6Config")]
    async fn set_ip6_config(&self, config: HashMap<String, OwnedVariant>) {
        tracing::debug!("SetIp6Config: {} entries", config.len());
    }

    #[zbus(name = "SetFailure")]
    async fn set_failure(&self, reason: String) {
        tracing::warn!("NetworkManager reported a failure: {reason}");
    }

    #[zbus(property, name = "State")]
    fn state(&self) -> u32 {
        self.ctx.state()
    }
}
