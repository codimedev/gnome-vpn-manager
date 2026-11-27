# GNOME WireGuard Manager

Manage existing WireGuard connections from GNOME Quick Settings or a GTK settings window. The service discovers NetworkManager WireGuard profiles and configurations managed by the `wg-quick@.service` systemd unit.

The current version supports discovering, connecting, and disconnecting WireGuard profiles. Planned features include GeoIP, split tunneling, routing profiles, DNS policy, and a kill switch.

## Project layout

- `src/common/` holds Rust types shared by the service and the settings app.
- `src/daemon/` contains the Rust system service for connection management and Polkit authorization.
- `src/settings/` contains the Rust settings app built with GTK4 and Libadwaita.
- `src/extension/` contains the GNOME Shell extension written in GJS.
- `data/` contains system installation files.

## Build and install

To build the project, you'll need Rust, Cargo, a C compiler, Meson, Ninja, pkg-config, and the GTK4 and Libadwaita development packages. On Arch Linux, the installer offers to install missing build dependencies through pacman. On other distributions, install those packages before running the script. To run the app, you need systemd, the system D-Bus, Polkit, and either NetworkManager or WireGuard with `wg-quick`. The extension targets GNOME Shell 51.

From the repository root, run the installer. It builds the project with Meson, uses `sudo` to install the files under `/usr`, and reloads systemd.

```sh
./install.sh
```

To build and install manually, run the following commands.

```sh
cargo test --locked --workspace
meson setup build --prefix=/usr
meson compile -C build
sudo meson install -C build
sudo systemctl daemon-reload
```

D-Bus starts the service on demand. After signing back in to GNOME, enable `wireguard-manager@gnomewireguard.github.io` in the Extensions app. Open WireGuard Manager from the app launcher or run `vpn-manager-settings`.

To configure a daemon-only build, run `meson setup build-daemon --prefix=/usr -Dsettings=false -Dextension=false`. To test only the daemon, run `cargo test --locked -p vpn-manager-daemon`. To install the extension separately, configure Meson with `-Ddaemon=false -Dsettings=false`.

## Verify the installation

List the WireGuard profiles the service can see with the following read-only command.

```sh
busctl --system call io.github.gnomewireguard.Manager \
  /io/github/gnomewireguard/Manager io.github.gnomewireguard.Manager GetConnections
```

Select an existing profile in the settings window or Quick Settings. Polkit prompts for administrator authentication when you connect or disconnect. View the service log with `journalctl -u vpn-manager.service`.
