# AGENTS.md

Guidance for AI agents and human contributors working on this repository.

## Language policy

**Everything committed to this repository is written in English.** This is a hard
rule, not a preference:

- user-visible UI strings (GTK4/libadwaita labels, subtitles, tooltips, dialogs);
- documentation: `README.md`, this file, comments in
  `PKGBUILD`, `install.sh` and the scripts under `tools/`;
- code comments and doc comments;
- log messages, error messages and test names;
- commit messages.

Russian (or any other language) is acceptable only in live conversation with the
maintainer. It must never end up in a file, a commit, a log line or a UI string.
When a new string or document is needed, write it in English from the start — do
not add a Russian placeholder to be translated later.

UI wording follows GNOME HIG: sentence case, no trailing punctuation in titles,
imperative verbs for actions ("Choose a server", "Refresh").

## What this project is

A NetworkManager VPN plugin for V2Ray/Xray, written in Rust with a small C shim
for the GTK editor ABI. It integrates with GNOME Settings and Quick Settings; no
custom GNOME Shell extension exists.

## Layout

```
crates/core/        pure logic: selection, parsing, Xray config (no I/O)
crates/nm/          NetworkManager constants and profile keys
crates/probe/       TCP latency measurement (SO_BINDTODEVICE support)
crates/service/     nm-v2ray-service: D-Bus VPN plugin + Xray engine lifecycle
crates/helper/      nm-v2ray-helper: subscriptions, cache, probing (systemd)
crates/approute/    nm-v2ray-approute: per-application cgroup/nftables worker
crates/editor/      GTK4 editor: shim/shim.c (GObject ABI) + src/lib.rs (UI)
crates/auth-dialog/ nm-v2ray-auth-dialog: replies to gnome-shell's secret agent
crates/ctl/         nm-v2rayctl: debugging CLI
data/               .name file, D-Bus policy, systemd unit, sysusers
tools/              smoke tests and ABI checks
```

## Commands

```bash
cargo build --release --locked
cargo test                       # unit tests for all crates
cargo clippy --all-targets       # must stay warning-free
cargo fmt --all --check

./tools/abi-check.sh             # editor cdylib ABI, no root
./tools/plugin-check.sh          # libnm plugin discovery path, no root
./tools/service-smoke.sh         # plugin + helper on a private bus, no root
./tools/helper-smoke.sh          # helper D-Bus contract, no root
./tools/auth-dialog-smoke.sh     # auth-dialog protocol
./tools/xray-config-check.sh     # generated configs through `xray -test`
```

`./install.sh` installs into `/usr` and restarts NetworkManager, so it needs
root and is not part of CI.

## Invariants — do not regress

- **Never log or persist the subscription URL or any secret.** The URL grants
  access to the servers. `vpn.data["subscription-url"]` is the only exception
  (profile storage, required by the current editor flow).
- **Keep tests green.** Every behaviour change comes with a unit test or a smoke
  test assertion when possible.
- **The editor is loaded by `gnome-control-center`.** Do not add a second event
  loop, do not call `gtk::init()`, and keep `gtk4/unsafe-assume-initialized`.
- **Apply is driven by the `changed` signal.** Any new interactive widget must
  either be connected in `shim.c` or call `nmv2ray_shim_emit_changed()`.
- **`.name` details matter:** `[libnm] plugin=` points to the `.so` in
  `/usr/lib/NetworkManager` (not in `VPN/`), and `[GNOME] auth-dialog=` must stay
  in that group.
- **`supports-safe-private-file-access=true` is required** for user-owned
  profiles; the service must therefore never open filesystem paths taken from the
  profile.
- **NetworkManager passes `--bus-name` per activation**; the service must claim
  exactly that name.
- **One transient unit per activation** with a unique name; stale units for the
  same connection are stopped before starting a new one.
- **Xray runs as root** because NetworkManager starts the plugin as root without
  `CAP_CHOWN`; keep the capability set minimal (`CAP_NET_ADMIN CAP_NET_RAW
  CAP_NET_BIND_SERVICE`).
- **Probes must bypass an active tunnel** (`SO_BINDTODEVICE` to the physical
  uplink), otherwise every server reads ~1 ms.
- **English only** in everything that is committed.
- **GeoIP data is fetched by the helper**, never by the root plugin process. The
  helper returns its directory over D-Bus; the service copies `geoip.dat` into
  `/run/nm-v2ray-<uuid>` and passes *that* directory to Xray as
  `XRAY_LOCATION_ASSET`, because the engine runs without `CAP_DAC_OVERRIDE` and
  cannot read the helper's 0700 state directory.
- **Per-application routing runs outside the plugin.** NetworkManager sets
  `ProtectControlGroups=yes`, so the plugin cannot create cgroups; the work runs
  in the transient `nm-v2ray-apps-<uuid>` unit, which has `Delegate=yes` and
  creates its cgroup below the unit (`...service/direct`) instead of in the
  root cgroup. Teardown order matters: nftables resolves the `socket cgroupv2`
  path to a numeric ID when the table is loaded, so the table must be deleted
  before the cgroup is removed.

## Development workflow

1. Change code, add tests, run `cargo test`, `cargo clippy --all-targets`,
   `cargo fmt --all`.
2. Run the relevant smoke tests; they do not need root.
3. `./install.sh` for a live check. NetworkManager restarts, so the connection
   blips.
4. After changing the editor, fully quit `gnome-control-center` and reopen it:
   it keeps the editor module mapped and does not reload it.
5. Debug with `journalctl -b --since "-5min" | grep -iE "v2ray|xray"` and
   `systemctl status 'nm-v2ray-*'`.
