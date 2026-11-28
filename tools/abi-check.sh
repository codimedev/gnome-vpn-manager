#!/usr/bin/env bash
# Builds and runs the editor plugin ABI smoke test.
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
lib=${1:-"$project_dir/target/debug/libnm_v2ray_editor.so"}
out=${2:-"$project_dir/target/abi-check"}

cargo build --manifest-path "$project_dir/Cargo.toml" -p nm-v2ray-editor

# shellcheck disable=SC2046
cc -o "$out" "$project_dir/tools/abi-check.c" $(pkg-config --cflags --libs libnm gtk4) -ldl

exec "$out" "$lib"
