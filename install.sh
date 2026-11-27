#!/bin/sh
set -eu

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
build_dir=${VPN_MANAGER_BUILD_DIR:-"$project_dir/build/install"}

require_command() {
    if ! command -v "$1" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$1" >&2
        exit 1
    fi
}

for command_name in cargo meson ninja pkg-config; do
    require_command "$command_name"
done

if ! pkg-config --exists gtk4 libadwaita-1; then
    printf 'Install the GTK4 and Libadwaita development packages, then rerun this script.\n' >&2
    exit 1
fi

run_as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    else
        sudo -- "$@"
    fi
}

if [ -z "${DESTDIR:-}" ]; then
    require_command systemctl
    if [ "$(id -u)" -ne 0 ]; then
        require_command sudo
    fi
fi

set -- --prefix=/usr -Ddaemon=true -Dsettings=true -Dextension=true
if [ -f "$build_dir/meson-private/coredata.dat" ]; then
    set -- --reconfigure "$@"
fi
meson setup "$@" "$build_dir" "$project_dir"
meson compile -C "$build_dir"

if [ -n "${DESTDIR:-}" ]; then
    meson install -C "$build_dir" --no-rebuild --destdir "$DESTDIR"
else
    run_as_root "$(command -v meson)" install -C "$build_dir" --no-rebuild
    run_as_root systemctl daemon-reload
    printf '%s\n' 'Installed. Sign back in to GNOME and enable WireGuard Manager in the Extensions app.'
fi
