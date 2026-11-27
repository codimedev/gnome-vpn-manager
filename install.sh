#!/bin/sh
set -eu

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
build_dir=${VPN_MANAGER_BUILD_DIR:-"$project_dir/build/install"}

if ! command -v cargo >/dev/null 2>&1; then
    cargo_bin=${CARGO_HOME:-"${HOME:-}/.cargo"}/bin
    if [ -x "$cargo_bin/cargo" ]; then
        export PATH="$cargo_bin:$PATH"
    fi
fi

require_command() {
    if ! command -v "$1" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$1" >&2
        exit 1
    fi
}

run_as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    else
        sudo -- "$@"
    fi
}

install_arch_dependencies() {
    set --
    if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
        set -- "$@" rust
    fi
    command -v cc >/dev/null 2>&1 || set -- "$@" gcc
    command -v meson >/dev/null 2>&1 || set -- "$@" meson
    command -v ninja >/dev/null 2>&1 || set -- "$@" ninja
    command -v pkg-config >/dev/null 2>&1 || set -- "$@" pkgconf
    pkg-config --exists gtk4 2>/dev/null || set -- "$@" gtk4
    pkg-config --exists libadwaita-1 2>/dev/null || set -- "$@" libadwaita

    if [ "$#" -eq 0 ]; then
        return
    fi
    if [ ! -t 0 ]; then
        printf 'Install the missing build dependencies with: sudo pacman -S --needed %s\n' "$*" >&2
        exit 1
    fi
    printf 'Missing build dependencies will be offered by pacman: %s\n' "$*"
    run_as_root pacman -S --needed "$@"
}

if [ -z "${DESTDIR:-}" ]; then
    require_command systemctl
    if [ "$(id -u)" -ne 0 ]; then
        require_command sudo
    fi
    if command -v pacman >/dev/null 2>&1; then
        install_arch_dependencies
    fi
fi

for command_name in cargo rustc cc meson ninja pkg-config; do
    require_command "$command_name"
done
cargo --version >/dev/null
rustc --version >/dev/null

if ! pkg-config --exists gtk4 libadwaita-1; then
    printf 'Install the GTK4 and Libadwaita development packages, then rerun this script.\n' >&2
    exit 1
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
