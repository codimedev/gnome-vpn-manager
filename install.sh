#!/usr/bin/env bash
# Installs / removes the NetworkManager V2Ray plugin.
#
# Development loop:
#   ./install.sh                 # build, install, restart NetworkManager
#   ./install.sh --no-restart    # after touching the service or helper only
#
# Packaging:
#   ./install.sh --no-build --prefix /usr --destdir "$pkgdir"
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

prefix=/usr
destdir=
do_build=1
do_restart=1
action=install
purge=0

usage() {
    cat <<'EOF'
usage: ./install.sh [options]

  --no-build        use the existing target/release binaries
  --no-restart      do not restart NetworkManager
  --prefix DIR      installation prefix (default: /usr)
  --destdir DIR     staging root for packaging (implies --no-restart)
  --uninstall       remove installed files
  --purge           with --uninstall: also delete profiles using this plugin
  -h, --help        show this help
EOF
}

while (($#)); do
    case $1 in
        --no-build) do_build=0 ;;
        --no-restart) do_restart=0 ;;
        --prefix)
            prefix=${2:?--prefix requires a value}
            shift
            ;;
        --destdir)
            destdir=${2:?--destdir requires a value}
            do_restart=0
            shift
            ;;
        --uninstall) action=uninstall ;;
        --purge) purge=1 ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

vpn_dir="$prefix/lib/NetworkManager/VPN"
nmlib_dir="$prefix/lib/NetworkManager"
libexec_dir="$prefix/libexec"
dbus_dir="$prefix/share/dbus-1/system.d"
systemd_dir="$prefix/lib/systemd/system"
sysusers_dir="$prefix/lib/sysusers.d"

# Installed layout. libnm resolves a bare `plugin=` name relative to
# /usr/lib/NetworkManager, so the editor module lives next to the VPN dir.
service_bin="$libexec_dir/nm-v2ray-service"
helper_bin="$libexec_dir/nm-v2ray-helper"
auth_dialog_bin="$libexec_dir/nm-v2ray-auth-dialog"
approute_bin="$libexec_dir/nm-v2ray-approute"
plugin_name_file="$vpn_dir/nm-v2ray-service.name"
editor_lib="$nmlib_dir/libnm-vpn-plugin-v2ray-editor.so"
dbus_policy="$dbus_dir/org.freedesktop.NetworkManager.v2ray.conf"
helper_unit="$systemd_dir/nm-v2ray-helper.service"
sysusers_file="$sysusers_dir/nm-v2ray.conf"

service_type=org.freedesktop.NetworkManager.v2ray

as_root() {
    if [[ -n $destdir || $EUID -eq 0 ]]; then
        "$@"
    else
        sudo -- "$@"
    fi
}

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "missing required command: $1" >&2
        exit 1
    fi
}

build() {
    need_cmd cargo
    cargo build --release --locked --manifest-path "$project_dir/Cargo.toml" \
        -p nm-v2ray-service -p nm-v2ray-helper -p nm-v2ray-editor -p nm-v2ray-auth-dialog \
        -p nm-v2ray-approute
}

do_install() {
    local src="$project_dir/target/release"

    for file in "$src/nm-v2ray-service" "$src/nm-v2ray-helper" "$src/nm-v2ray-auth-dialog" \
        "$src/nm-v2ray-approute" \
        "$src/libnm_v2ray_editor.so" "$project_dir/data/nm-v2ray-service.name" \
        "$project_dir/data/dbus/org.freedesktop.NetworkManager.v2ray.conf" \
        "$project_dir/data/systemd/nm-v2ray-helper.service" \
        "$project_dir/data/sysusers.d/nm-v2ray.conf"; do
        [[ -f $file ]] || {
            echo "missing build artifact: $file (run without --no-build)" >&2
            exit 1
        }
    done

    as_root install -d "$destdir$libexec_dir" "$destdir$vpn_dir" "$destdir$nmlib_dir" \
        "$destdir$dbus_dir" "$destdir$systemd_dir" "$destdir$sysusers_dir"

    as_root install -m755 "$src/nm-v2ray-service" "$destdir$service_bin"
    as_root install -m755 "$src/nm-v2ray-helper" "$destdir$helper_bin"
    as_root install -m755 "$src/nm-v2ray-auth-dialog" "$destdir$auth_dialog_bin"
    as_root install -m755 "$src/nm-v2ray-approute" "$destdir$approute_bin"
    as_root install -m644 "$project_dir/data/nm-v2ray-service.name" "$destdir$plugin_name_file"
    as_root install -m755 "$src/libnm_v2ray_editor.so" "$destdir$editor_lib"
    as_root install -m644 "$project_dir/data/dbus/org.freedesktop.NetworkManager.v2ray.conf" \
        "$destdir$dbus_policy"
    as_root install -m644 "$project_dir/data/systemd/nm-v2ray-helper.service" \
        "$destdir$helper_unit"
    as_root install -m644 "$project_dir/data/sysusers.d/nm-v2ray.conf" \
        "$destdir$sysusers_file"

    echo "installed:"
    printf '  %s\n' "$service_bin" "$helper_bin" "$auth_dialog_bin" "$plugin_name_file" \
        "$editor_lib" "$dbus_policy" "$helper_unit" "$sysusers_file"
}

purge_profiles() {
    command -v nmcli >/dev/null 2>&1 || return 0
    local uuid svc
    while IFS= read -r uuid; do
        [[ -n $uuid ]] || continue
        svc=$(nmcli -g vpn.service-type connection show "$uuid" 2>/dev/null || true)
        if [[ $svc == "$service_type" ]]; then
            echo "deleting profile $uuid"
            as_root nmcli connection delete uuid "$uuid"
        fi
    done < <(nmcli -t -f UUID connection show 2>/dev/null || true)
}

do_uninstall() {
    if [[ -z $destdir ]] && command -v systemctl >/dev/null 2>&1; then
        as_root systemctl disable --now nm-v2ray-helper.service 2>/dev/null || true
    fi
    as_root rm -f "$destdir$service_bin" "$destdir$helper_bin" "$destdir$auth_dialog_bin" \
        "$destdir$approute_bin" "$destdir$plugin_name_file" "$destdir$editor_lib" \
        "$destdir$dbus_policy" "$destdir$helper_unit" "$destdir$sysusers_file"
    echo "removed plugin files"

    if ((purge)); then
        purge_profiles
    elif command -v nmcli >/dev/null 2>&1; then
        echo "note: existing V2Ray profiles are kept; use --purge to delete them"
    fi
}

restart_networkmanager() {
    ((do_restart)) || return 0
    [[ -z $destdir ]] || return 0
    command -v systemctl >/dev/null 2>&1 || return 0
    # Create the nm-v2ray user BEFORE the bus reloads the policy: dbus-broker
    # resolves policy user names when it parses the file and silently drops a
    # block for an unknown user.
    if command -v systemd-sysusers >/dev/null 2>&1; then
        as_root systemd-sysusers >/dev/null 2>&1 || true
    fi
    # Touch forces dbus-broker to re-read the policy now that the user exists.
    as_root touch "$destdir$dbus_policy" 2>/dev/null || true

    if command -v gdbus >/dev/null 2>&1; then
        gdbus call --system --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.ReloadConfig >/dev/null 2>&1 ||
            echo "note: could not reload the system bus policy; reboot or restart the bus daemon"
    fi

    as_root systemctl daemon-reload
    as_root systemctl reset-failed nm-v2ray-helper.service 2>/dev/null || true
    as_root systemctl enable nm-v2ray-helper.service 2>/dev/null || true
    as_root systemctl restart nm-v2ray-helper.service 2>/dev/null || true

    # Old runtime layout (owned by nm-v2ray) is no longer used.
    [[ -z $destdir ]] && as_root rm -rf /run/nm-v2ray 2>/dev/null || true

    # Orphaned Xray units hold the tun device; stop them before restarting.
    while read -r unit; do
        [[ -n $unit && $unit != nm-v2ray-helper.service ]] || continue
        as_root systemctl stop "$unit" 2>/dev/null || true
    done < <(systemctl list-units --all --plain --no-legend 'nm-v2ray-*' 2>/dev/null |
        awk '{print $1}')

    # A failed activation can leave a plugin process behind; kill stale ones
    # before NetworkManager starts new ones.
    as_root pkill -f '^/usr/libexec/nm-v2ray-service' 2>/dev/null || true

    if systemctl is-active --quiet NetworkManager 2>/dev/null; then
        echo "restarting NetworkManager (active connections will blip)"
        as_root systemctl restart NetworkManager
    fi

    if ! systemctl is-active --quiet nm-v2ray-helper.service 2>/dev/null; then
        echo "warning: nm-v2ray-helper is not running; check: journalctl -u nm-v2ray-helper -n 30" >&2
    fi
}

if ((do_build)); then
    build
fi

case $action in
    install)
        do_install
        restart_networkmanager
        echo
        echo "note: gnome-control-center keeps the editor module in memory;"
        echo "      fully quit Settings (close all its windows) before reopening a VPN profile"
        if ! command -v xray >/dev/null 2>&1; then
            echo "warning: xray is not installed; connecting will fail until 'xray' (AUR) is installed" >&2
        fi
        if ! command -v nft >/dev/null 2>&1; then
            echo "warning: nftables is not installed; per-application routing will be unavailable" >&2
        fi
        echo "open GNOME Settings -> Network -> VPN and add a 'V2Ray / Xray' connection"
        ;;
    uninstall)
        do_uninstall
        restart_networkmanager
        ;;
esac
