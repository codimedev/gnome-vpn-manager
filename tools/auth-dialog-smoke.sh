#!/usr/bin/env bash
# Checks the auth-dialog contract used by gnome-shell's VPNRequestHandler:
# consume the keyfile from stdin, exit 0 with no output (CONFIRMED, no secrets).
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${1:-"$project_dir/target/debug/nm-v2ray-auth-dialog"}

cargo build --manifest-path "$project_dir/Cargo.toml" -p nm-v2ray-auth-dialog >/dev/null

fail=0
check() {
    if eval "$2"; then
        echo "ok   $1"
    else
        echo "FAIL $1"
        fail=1
    fi
}

protocol='DATA_KEY=mode
DATA_VAL=smart

SECRET_KEY=subscription-url
SECRET_VAL=

DONE

'

# Old-style session: the connection keyfile, then DONE.
output=$(printf '%s' "$protocol" | "$bin")
status=$?
check "exits 0 after DONE" "[[ $status -eq 0 ]]"
check "writes no secrets" "[[ -z \"\$output\" ]]"

# EOF without DONE must not hang or fail.
output=$(printf 'DATA_KEY=mode\nDATA_VAL=smart\n' | timeout 5 "$bin")
status=$?
check "exits 0 on early EOF" "[[ $status -eq 0 ]]"

# Unknown arguments (gnome-shell passes -u/-n/-s/-i/-r) are ignored.
output=$(printf '%s' "$protocol" | timeout 5 "$bin" -u uuid -n name -s org.freedesktop.NetworkManager.v2ray -i -r)
status=$?
check "ignores gnome-shell arguments" "[[ $status -eq 0 && -z \"\$output\" ]]"

((fail == 0)) || exit 1
echo "--- all checks passed"
