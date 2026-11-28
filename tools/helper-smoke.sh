#!/usr/bin/env bash
# Helper smoke test: private D-Bus bus, temp state dir, local HTTP server.
# Covers Refresh -> GetServers -> Probe -> GetStatus and the "no URL on disk"
# invariant.
set -euo pipefail

# Keep logs greppable.
export NO_COLOR=1

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${1:-"$project_dir/target/debug/nm-v2ray-helper"}
work=$(mktemp -d)
state="$work/state"
serve="$work/serve"
mkdir -p "$state" "$serve"

sub_id=testsub
port=18080

cat >"$serve/sub.txt" <<'EOF'
vless://uuid@127.0.0.1:18080?type=tcp#Local%20Reachable
trojan://pass@127.0.0.1:1#Closed%20Port
ss://YWVzLTI1Ni1nY206cGFzcw==@127.0.0.1:2#Also%20Closed
EOF

# A stand-in for geoip.dat: the helper only checks the protobuf magic byte and
# a plausible size, so the smoke test does not need the real 17 MB download.
python3 - "$serve/geoip.dat" <<'PY'
import sys
with open(sys.argv[1], "wb") as f:
    f.write(b"\x0a" + b"\x00" * (1024 * 1024))
PY

service_pid=
bus_pid=
http_pid=
cleanup() {
    [[ -n $service_pid ]] && kill "$service_pid" 2>/dev/null || true
    [[ -n $bus_pid ]] && kill "$bus_pid" 2>/dev/null || true
    [[ -n $http_pid ]] && kill "$http_pid" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

python3 -m http.server "$port" --bind 127.0.0.1 --directory "$serve" >/dev/null 2>&1 &
http_pid=$!

mapfile -t bus < <(dbus-daemon --session --fork --print-address=1 --print-pid=1)
address=${bus[0]}
bus_pid=${bus[1]}
export DBUS_SYSTEM_BUS_ADDRESS="$address"

NM_V2RAY_STATE_DIR="$state" NM_V2RAY_GEOIP_URL="http://127.0.0.1:$port/geoip.dat" \
    "$bin" 2>"$work/helper.log" &
service_pid=$!

name=org.freedesktop.NetworkManager.v2ray.Helper
path=/org/freedesktop/NetworkManager/v2ray/Helper
iface=org.freedesktop.NetworkManager.v2ray.Helper

for _ in $(seq 1 50); do
    gdbus introspect --address "$address" --dest "$name" --object-path "$path" >/dev/null 2>&1 && break
    sleep 0.1
done

fail=0
check() {
    if eval "$2"; then
        echo "ok   $1"
    else
        echo "FAIL $1"
        fail=1
    fi
}

call() {
    python3 "$project_dir/tools/dbus-call.py" "$address" "$name" "$path" "$iface" "$@"
}

url="http://127.0.0.1:$port/sub.txt"

refresh=$(call Refresh "$sub_id" "$url")
count=$(python3 -c "import json,sys; print(json.load(sys.stdin)['count'])" <<<"$refresh")
check "Refresh downloads and parses ($count servers)" "[[ $count == 3 ]]"

servers=$(call GetServers "$sub_id")
names=$(python3 -c "import json,sys; print('|'.join(s['name'] for s in json.load(sys.stdin)['servers']))" <<<"$servers")
if [[ $names == "Local Reachable|Closed Port|Also Closed" ]]; then
    echo "ok   GetServers returns names ($names)"
else
    echo "FAIL GetServers names (got: $names)"
    fail=1
fi

probe=$(call Probe "$sub_id")
reachable=$(python3 -c "import json,sys; print(sum(1 for e in json.load(sys.stdin) if e['latency_ms'] is not None))" <<<"$probe")
check "Probe measures the reachable endpoint ($reachable reachable)" "[[ $reachable -ge 1 ]]"
unreachable=$(python3 -c "import json,sys; print(sum(1 for e in json.load(sys.stdin) if e['latency_ms'] is None))" <<<"$probe")
check "Probe marks closed ports unreachable ($unreachable)" "[[ $unreachable -eq 2 ]]"

status=$(call GetStatus)
subs=$(python3 -c "import json,sys; print(len(json.load(sys.stdin)['subscriptions']))" <<<"$status")
check "GetStatus lists cached subscriptions ($subs)" "[[ $subs -eq 1 ]]"

geoip=$(call EnsureGeoip)
geoip_ok=$(python3 -c "import json,sys; print(json.load(sys.stdin)['ok'])" <<<"$geoip")
check "EnsureGeoip downloads geoip.dat" "[[ $geoip_ok == True ]]"
check "geoip.dat is cached" "[[ -f $state/geo/geoip.dat ]]"
geoip_mode=$(stat -c %a "$state/geo/geoip.dat")
check "geoip.dat is 0600 (got $geoip_mode)" "[[ $geoip_mode == 600 ]]"

# A fresh cache must be used without touching the network.
rm -f "$serve/geoip.dat"
geoip_cached=$(call EnsureGeoip)
geoip_cached_ok=$(python3 -c "import json,sys; print(json.load(sys.stdin)['ok'])" <<<"$geoip_cached")
check "EnsureGeoip reuses the cached database" "[[ $geoip_cached_ok == True ]]"

cache_file="$state/$sub_id.json"
check "cache file exists" "[[ -f $cache_file ]]"
check "cache does not contain the subscription URL" "! grep -q 'http' '$cache_file'"
mode=$(stat -c %a "$cache_file")
check "cache file is 0600 (got $mode)" "[[ $mode == 600 ]]"

bad=$(call Refresh "$sub_id" "http://127.0.0.1:$port/missing.txt")
ok=$(python3 -c "import json,sys; print(json.load(sys.stdin)['ok'])" <<<"$bad")
check "Refresh reports failure for HTTP 404" "[[ $ok == False ]]"

if ((fail)); then
    echo "--- helper log ---"
    cat "$work/helper.log"
    exit 1
fi

echo "--- all checks passed"
