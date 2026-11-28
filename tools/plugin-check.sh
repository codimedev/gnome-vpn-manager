#!/usr/bin/env bash
# Recreates the installed file layout in a temp dir and runs the plugin
# discovery check against it (no root required).
#
# Installed layout (see install.sh):
#   /usr/lib/NetworkManager/VPN/nm-v2ray-service.name
#   /usr/lib/NetworkManager/libnm-vpn-plugin-v2ray-editor.so
#
# libnm resolves a bare `plugin=` name relative to its compile-time libdir, so
# the staged copy uses an absolute path for the test itself.
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
stage=${1:-"$project_dir/target/vpn-stage"}
check_bin="$project_dir/target/plugin-check"
profile=${PROFILE:-debug}

cargo build --manifest-path "$project_dir/Cargo.toml" -p nm-v2ray-editor --profile "$profile"

rm -rf "$stage"
mkdir -p "$stage"
install -m755 "$project_dir/target/$profile/libnm_v2ray_editor.so" \
    "$stage/libnm-vpn-plugin-v2ray-editor.so"
sed "s|^plugin=.*|plugin=$stage/libnm-vpn-plugin-v2ray-editor.so|" \
    "$project_dir/data/nm-v2ray-service.name" > "$stage/nm-v2ray-service.name"

# shellcheck disable=SC2046
cc -o "$check_bin" "$project_dir/tools/plugin-check.c" $(pkg-config --cflags --libs libnm gtk4)

exec "$check_bin" "$stage/nm-v2ray-service.name"
