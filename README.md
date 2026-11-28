# NetworkManager V2Ray plugin

A NetworkManager VPN plugin for V2Ray/Xray with subscriptions and a Smart
Connect mode. It integrates natively: Quick Settings, `Settings → Network → VPN`,
`Add VPN`, and a GTK4 profile editor. No custom GNOME Shell extension is
involved.

**Status: stage 4.** The editor, the NetworkManager plugin, the subscription
helper and the Xray engine with TUN are in place: activation downloads the
subscription, probes the servers, picks one according to Smart Connect,
generates the Xray config, brings the TUN device up and reports the IPv4
configuration back to NetworkManager. An installed `xray` binary is required
(AUR).

## What works

| Component | State |
|---|---|
| `nm-v2ray-service.name` + libnm plugin discovery | ✅ |
| D-Bus plugin: Connect/NeedSecrets/Disconnect, StateChanged, Failure | ✅ verified on a private bus |
| GTK4 editor (`cdylib` in Rust + C ABI shim) | ✅ opens, writes settings |
| Smart Connect selection (`P_pref <= K * P_min`) | ✅ unit tested |
| Subscription parser (protocols, base64 envelope) | ✅ |
| TCP latency probing (median, thread pool) | ✅ |
| `install.sh` / uninstall, `PKGBUILD` | ✅ |
| Helper: HTTP subscription, parsing, cache, probing, D-Bus | ✅ verified against a local HTTP server |
| Smart Connect selection from live measurements | ✅ logged as `smart connect selected a server` |
| Xray config generation (vless/vmess/trojan/ss) | ✅ unit tested |
| Split tunnelling: LAN direct + GeoIP country bypass | ✅ unit tested, geoip.dat from the helper |
| Per-application direct routing (cgroup v2 + nftables) | ✅ unit tested, needs `nftables` |
| Xray launch: transient unit, CAP_NET_ADMIN, TUN | ✅ implemented, needs `xray` |
| Ip4Config in NetworkManager, DNS from the profile | ✅ `Config`/`Ip4Config` signals |

Verified on Arch Linux: NetworkManager 1.58.1, GTK 4.24.2, libadwaita 1.10.0,
gnome-control-center 51.2.1, rustc 1.100.

## Layout

```
crates/
├── core/        # model, selection algorithm, subscription parsing (no I/O)
├── nm/          # NetworkManager constants and profile keys
├── probe/       # TCP latency measurements
├── service/     # nm-v2ray-service: NetworkManager D-Bus plugin + engine.rs
├── helper/      # nm-v2ray-helper: subscriptions, cache, probing (systemd)
├── approute/    # nm-v2ray-approute: per-application cgroup/nftables worker
├── editor/      # GTK4 editor: shim/shim.c (ABI) + src/lib.rs (UI)
├── auth-dialog/ # nm-v2ray-auth-dialog: fast reply to the secret agent
└── ctl/         # nm-v2rayctl: debugging CLI
data/            # plugin .name file, D-Bus policy, systemd unit, sysusers
tools/           # ABI/plugin/helper/service smoke tests
```

Installed paths:

```
/usr/lib/NetworkManager/VPN/nm-v2ray-service.name
/usr/lib/NetworkManager/libnm-vpn-plugin-v2ray-editor.so
/usr/libexec/nm-v2ray-service
/usr/libexec/nm-v2ray-helper
/usr/libexec/nm-v2ray-auth-dialog
/usr/libexec/nm-v2ray-approute
/usr/lib/systemd/system/nm-v2ray-helper.service
/usr/lib/sysusers.d/nm-v2ray.conf
/usr/share/dbus-1/system.d/org.freedesktop.NetworkManager.v2ray.conf
/var/lib/nm-v2ray/            # subscription cache, 0700, uid nm-v2ray
```

`libnm` looks for the editor module relative to `/usr/lib/NetworkManager`, so
the shared object lives next to the `VPN/` directory, not inside it.

## Commands

```bash
cargo test                       # selection, parsing, probing, profile parsing
cargo clippy --all-targets
./tools/abi-check.sh             # dlopen + factory + widget
./tools/plugin-check.sh          # full libnm path (same as gnome-control-center)
PROFILE=release ./tools/plugin-check.sh
./tools/service-smoke.sh         # plugin + helper on a private bus, no root
./tools/helper-smoke.sh          # helper alone: Refresh/GetServers/Probe/GetStatus
./tools/auth-dialog-smoke.sh     # auth-dialog protocol (stdin -> exit 0, no output)
./tools/xray-config-check.sh     # every generated config goes through `xray -test`

./install.sh                     # build + install + restart NetworkManager
./install.sh --no-restart        # when only the service/helper changed
./install.sh --uninstall --purge # remove the plugin and its profiles
```

After installation: `Settings → Network → VPN → + → V2Ray / Xray`.

## Debugging CLI

```bash
cargo run -p nm-v2ray-ctl -- select --preferred tokyo tokyo=40 fast=25
cargo run -p nm-v2ray-ctl -- select fast=25 slow=80
cargo run -p nm-v2ray-ctl -- probe 1.1.1.1:443 example.com:443
cargo run -p nm-v2ray-ctl -- config "vless://...#Node"
cargo run -p nm-v2ray-ctl -- config --test "vless://...#Node"   # + xray -test
cargo run -p nm-v2ray-ctl -- config --test --geoip ru "vless://...#Node"
```

## Editor internals

`gnome-control-center` calls `dlopen()` on the module and looks for the
`nm_vpn_editor_plugin_factory` symbol. The symbol is exported from Rust (a
symbol coming from a C static library linked into a `cdylib` can be hidden by
`-Wl,--exclude-libs,ALL`), while the `NMVpnEditorPlugin`/`NMVpnEditor` GObject
interfaces live in `shim/shim.c` (~300 lines). Widgets and logic are in Rust
(`gtk4` + `libadwaita`).

The `gtk4/unsafe-assume-initialized` feature is enabled on purpose: gtk4-rs
considers GTK uninitialized when `gtk_init()` was called by the host
application, which is exactly the situation for a plugin loaded into a running
`gnome-control-center`.

## The D-Bus plugin

After being spawned, `nm-v2ray-service` owns
`org.freedesktop.NetworkManager.v2ray` on the system bus and exports
`/org/freedesktop/NetworkManager/VPN/Plugin`.

- `--bus-name <name>` — NetworkManager starts the plugin with a unique name per
  activation (`...v2ray.Connection_3`), and the plugin must claim exactly that
  name. Without the argument the base service name is used.
- `Connect` / `ConnectInteractive` parse the profile (`vpn.data`,
  `vpn.secrets`) and spawn the activation task. They return nothing: progress is
  reported only through `StateChanged`/`Failure` (NetworkManager strictly checks
  the reply signature).
- `NeedSecrets` always returns an empty string. Interactive secret prompting
  would require an `auth-dialog` binary speaking gnome-shell's private protocol;
  that is a possible extension, not part of the MVP. If the URL is missing, the
  connection fails immediately with `LOGIN_FAILED` and a clear journal message.
- `Disconnect` cancels the activation task, `STOPPING` → `STOPPED`.
- Signals: `StateChanged` + `PropertiesChanged(State)`, `Failure`.
- The process exits after `Disconnect`: NetworkManager spawns one process per
  activation, so lingering would leave orphans.

The bus name requires a policy file: the base `system.conf` contains
`<deny own="*"/>`, so the package ships
`/usr/share/dbus-1/system.d/org.freedesktop.NetworkManager.v2ray.conf` with
`own` + `own_prefix` (activation-suffixed names).

`dbus-broker` does not understand `send_destination_prefix` and rejects the
whole file, so the policy only uses exact `send_destination`; root can send
calls to its own plugin anyway.

### auth-dialog

`nm-v2ray-auth-dialog` is declared in the `.name` file under `[GNOME]`
(`auth-dialog=...`) and shows no UI: it reads the connection keyfile from stdin
until `DONE` and exits with status 0, which means "no secrets, confirmed". This
breaks the 25-second secret-agent timeout that otherwise keeps the profile
editor spinning.

The key must be in `[GNOME]`: libnm reads only that group
(`nm_vpn_plugin_info_get_auth_dialog`).

### Where the subscription URL is stored

The URL currently lives in `vpn.data["subscription-url"]` (with `vpn.secrets`
as a fallback). Reason: when the VPN page opens, gcc asks for secrets via
`GetSecrets`, NetworkManager forwards the request to gnome-shell's secret agent,
and the agent looks for an `auth-dialog` for the plugin type. Without one the
request hangs for 25 seconds, the dialog shows an endless spinner, and the
following Apply can wipe the secret.

The price: the URL is visible in `nmcli connection show` to the profile owner.
The "proper" path is an `auth-dialog` with a real UI speaking `SET key value`,
after which the URL can move back to `vpn.secrets`.

## Subscription helper

`nm-v2ray-helper` is a separate systemd service running as the `nm-v2ray` user,
without root and with hardening (`ProtectSystem=strict`, `NoNewPrivileges`,
`RestrictAddressFamilies`, `SystemCallFilter`). It keeps the cache in
`/var/lib/nm-v2ray` (0700) and exposes over the system bus:

```
GetServers(sub_id)          -> JSON | "null"
Refresh(sub_id, url)        -> {"ok", "count", "fetched_at", "error"}
Probe(sub_id)               -> [{"id", "latency_ms"}]
GetStatus()                 -> {"state_dir", "subscriptions"}
EnsureGeoip()               -> {"ok", "dir", "updated_at", "error"}
```

The subscription URL is **never** stored or logged: the cache only contains the
parsed servers and the fetch timestamp.

`EnsureGeoip` keeps `geoip.dat` for Xray's `geoip:` routing rules. The Arch
`xray-bin` package ships the binary only, so the helper downloads the database
from Loyalsoldier's `v2ray-rules-dat` release (override with
`NM_V2RAY_GEOIP_URL`) into `/var/lib/nm-v2ray/geo` at most once a week. The
download is written atomically, validated for size and protobuf magic, and a
stale copy is used when the network is down. The plugin passes the returned
directory to Xray as `XRAY_LOCATION_ASSET`.

Latency measurements are cached separately (`probe-<id>.json`), because with the
tunnel up the default route goes through `nmv2ray0` and every TCP connect is
answered locally by the TUN stack — all servers would read ~1 ms.

To keep numbers real, the helper receives `CAP_NET_RAW` and, while the tunnel is
up, binds its measurement sockets to the physical interface
(`SO_BINDTODEVICE`), found in `/proc/net/route` as the default route that does
not go through `nmv2ray*`/`tun*`. If binding is unavailable, the last stored
measurements are returned instead of fake 1 ms values.

During activation the plugin does: `GetServers` → `Refresh` when the cache is
empty → `Probe` → `select()` from `core` → log the chosen server.

## Xray engine

The selected server is turned into an Xray config (`core::xray`):

- outbound per protocol: vless/vmess (vnext + users), trojan, shadowsocks;
- transport: tcp/ws/grpc/http, security: tls/reality, sni, path, host, fp, pbk,
  sid, flow;
- inbound: `tun` with `gateway`, `autoSystemRoutingTable: ["0.0.0.0/0"]`,
  `autoOutboundsInterface: auto` and DNS servers;
- routing: loopback/private/link-local CIDRs always use the `direct` outbound;
  the editor's "Bypass VPN for selected countries" switch adds a `geoip:<code>`
  rule for every selected country (stored in `vpn.data` as `geoip-bypass` and a
  comma-separated `geoip-country`).

GeoIP rules are resolved through `geoip.dat`. The helper prepares it (see above);
the service copies it into `/run/nm-v2ray-<uuid>` and passes that directory as
`XRAY_LOCATION_ASSET`. The copy matters: the engine runs as root with a reduced
capability set (no `CAP_DAC_OVERRIDE`), so it cannot read the helper's 0700 state
directory. When the database cannot be provided, the connection still comes up
with LAN bypass only and the journal warns that the country bypass is disabled. A
system-wide copy in `/usr/share/xray` or `/usr/local/share/xray` is used as a
fallback.

## Per-application routing

Xray's TUN inbound only sees IP packets and cannot route by process, so selected
applications are handled by the kernel. NetworkManager starts the plugin with
`ProtectControlGroups=yes`, which makes `/sys/fs/cgroup` read-only inside the
plugin, so the work runs in a transient unit (`nm-v2ray-apps-<uuid>`,
`nm-v2ray-approute`, spawned with `systemd-run`):

1. the unit is started with `Delegate=yes` and `KillMode=process`, and creates
   `/sys/fs/cgroup/system.slice/nm-v2ray-apps-<uuid>.service/direct`. The root
   cgroup is read-only and owned by systemd, so a top-level ad-hoc cgroup is not
   an option;
2. an nftables chain (`table ip nmv2ray_apps`, `type route hook output priority
   mangle`) matches that cgroup path and sets mark `0x6e6d`;
3. `ip rule add fwmark 0x6e6d/0xffff lookup 63100 pref 100` plus a default route
   in table 63100 through the physical uplink send marked packets around the
   tunnel;
4. a `postrouting` nat chain masquerades marked packets to the uplink address.
   This is required: `connect()` picks the source address before nftables marks
   the packet, so without NAT the packets leave through Wi-Fi with the tun
   address (`198.18.0.1`) and nothing answers them;
5. a thread scans `/proc` once a second and moves matching processes (and their
   children) into the cgroup. `cmdline`/`comm` are used because `exe` needs
   ptrace access to other users;
6. SIGTERM makes the worker delete the table, rule, route and cgroup before it
   exits; leftovers from a crash are cleaned on the next activation.

The list is picked in the editor from installed `.desktop` applications (GIO)
and stored in `vpn.data["direct-apps"]` as comma-separated executable names.
Flatpak/Snap entries are filtered out: their launcher hides the real executable.

Caveats:

- a socket keeps the cgroup it was created in, so connections that were already
  open stay in the tunnel until they are re-established (restarting the
  application is the reliable fix);
- nftables resolves cgroup paths to IDs when the ruleset is loaded, so the
  cgroup is created first and the table is deleted before the cgroup is removed;
- `nft` is required; when it is missing or the setup fails, the VPN still comes
  up and the journal explains that per-application routing is disabled.

Launch (`service::engine`):

1. the config is written to `/run/nm-v2ray-<uuid>/config.json` (0600, root);
2. `xray run -test -config ...` rejects an invalid config before launch;
3. `systemd-run --unit=nm-v2ray-<uuid>-<timestamp>` with
   `CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE`,
   `NoNewPrivileges`, `ProtectSystem=full`, `ProtectHome`, `PrivateTmp`.
   The engine stays root for a reason: NetworkManager spawns the VPN plugin as
   root but without `CAP_CHOWN`, so the config cannot be handed over to another
   user. The capability set is reduced to what a TUN device needs;
4. wait for `/sys/class/net/nmv2ray0` (up to 10 s), failing fast if the unit
   exits;
5. emit `Config` (`tundev`, `mtu`, `has-ip4`) and `Ip4Config`
   (`address`, `prefix`, `gateway`, `dns`, `never-default`), then
   `StateChanged(STARTED)`;
6. `Disconnect` stops the unit and removes the directory.

Known limitations to verify on a live network:

- IPv6 is not captured (`::/0` is not added to the routes) — an IPv6 leak is
  possible;
- there is no kill-switch: if Xray dies, traffic goes out directly;
- the actual `tun` inbound schema is validated against the installed Xray by
  `xray-config-check.sh`.

## Next

Stage 5 — live-network verification: DNS/IPv6 leaks, engine crash behaviour,
retries with other servers, `nm-connection-editor` support and AUR packaging.

## NetworkManager gotchas we already hit

- **`supports-safe-private-file-access=true` is mandatory.** GNOME Settings
  creates user-owned profiles (`connection.permissions`) and NetworkManager
  refuses to activate them unless the plugin declares this flag:
  `The 'v2ray' plugin doesn't support private connections.`
  The flag lets the root plugin process work with such a profile, hence the
  invariant: **the service must never open filesystem paths taken from the
  profile**. The plugin only reads the subscription URL and writes its own
  config under `/run`.
- **`[libnm] plugin=` and the `.so` location.** The editor module is resolved
  relative to `/usr/lib/NetworkManager`, not inside `VPN/`.
- **An NM restart is only needed when `.name` changes.** Service binary changes
  are picked up on the next connection.
- **The preferred server is a list, not a text field.** The "Preferred server"
  row opens a dialog with search; data comes from the helper (`GetServers`), the
  selected server's name is resolved as soon as the profile opens (cache only,
  no network), and opening the list runs `Probe` so latency appears left of the
  protocol.
- **Apply is enabled only by the `changed` signal.** `gnome-control-center`
  enables Apply when `NMVpnEditor` emits `changed`. The shim connects to the URL
  field (`changed`) and the Smart Connect and GeoIP switches
  (`notify::active`); Rust calls `nmv2ray_shim_emit_changed()` after a server or
  a country is picked in its dialog. Opening a dialog alone does not mark the
  profile as modified.
- **The editor is reloaded only together with gnome-control-center.** gcc keeps
  the `.so` mapped (`g_module_open`) and does not reload it when the dialog
  closes. After `install.sh` fully quit Settings (all windows) and reopen it,
  otherwise the old editor keeps running.

## License

MIT. See [LICENSE](LICENSE).
