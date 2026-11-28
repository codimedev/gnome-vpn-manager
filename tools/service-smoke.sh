#!/usr/bin/env bash
# End-to-end plugin test on a private D-Bus bus (no root, no NetworkManager):
# helper + plugin + local HTTP subscription. Verifies --bus-name ownership,
# NeedSecrets, Connect, the helper round-trip (refresh + probe + selection),
# state transitions and clean shutdown.
set -euo pipefail

# Keep logs greppable.
export NO_COLOR=1

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
service_bin=${1:-"$project_dir/target/debug/nm-v2ray-service"}
helper_bin=${2:-"$project_dir/target/debug/nm-v2ray-helper"}

work=$(mktemp -d)
state="$work/state"
serve="$work/serve"
mkdir -p "$state" "$serve"

bus_name=org.freedesktop.NetworkManager.v2ray.Connection_test
helper_name=org.freedesktop.NetworkManager.v2ray.Helper
object_path=/org/freedesktop/NetworkManager/VPN/Plugin
interface=org.freedesktop.NetworkManager.VPN.Plugin

http_port=18081
cat >"$serve/sub.txt" <<'EOF'
vless://uuid@127.0.0.1:18081?type=tcp#Local%20Fast
trojan://pass@127.0.0.1:1#Closed%20Port
EOF
subscription_url="http://127.0.0.1:$http_port/sub.txt"

service_pid=
bus_pid=
http_pid=
helper_pid=
monitor_pid=
cleanup() {
    for pid in "$monitor_pid" "$service_pid" "$helper_pid" "$http_pid" "$bus_pid"; do
        [[ -n $pid ]] && kill "$pid" 2>/dev/null || true
    done
    rm -rf "$work"
}
trap cleanup EXIT

python3 -m http.server "$http_port" --bind 127.0.0.1 --directory "$serve" >/dev/null 2>&1 &
http_pid=$!

mapfile -t bus < <(dbus-daemon --session --fork --print-address=1 --print-pid=1)
address=${bus[0]}
bus_pid=${bus[1]}
export DBUS_SYSTEM_BUS_ADDRESS="$address"

NM_V2RAY_STATE_DIR="$state" "$helper_bin" 2>"$work/helper.log" &
helper_pid=$!

"$service_bin" --bus-name "$bus_name" 2>"$work/service.log" &
service_pid=$!

for _ in $(seq 1 50); do
    gdbus introspect --address "$address" --dest "$bus_name" \
        --object-path "$object_path" >/dev/null 2>&1 && break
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

introspect=$(gdbus introspect --address "$address" --dest "$bus_name" \
    --object-path "$object_path" 2>&1)
check "owns --bus-name '$bus_name'" "grep -q Connect <<<'$introspect'"

gdbus monitor --address "$address" --dest "$bus_name" >"$work/monitor.log" 2>&1 &
monitor_pid=$!
sleep 0.3

gdbus_call() {
    gdbus call --address "$address" --dest "$bus_name" --object-path "$object_path" \
        --method "$interface.$1" "${@:2}"
}

# 1. No interactive secrets: the profile carries everything.
secrets=$(gdbus_call NeedSecrets \
    "{'vpn': {'service-type': <'org.freedesktop.NetworkManager.v2ray'>, 'data': <{'mode': 'smart'}>, 'secrets': <@a{ss} {}>}}")
check "NeedSecrets returns no setting name" "[[ \$secrets == \"('',)\" ]]"

# 2. A profile without the URL fails fast with LOGIN_FAILED.
gdbus_call Connect \
    "{'vpn': {'service-type': <'org.freedesktop.NetworkManager.v2ray'>, 'data': <{'mode': 'smart'}>, 'secrets': <@a{ss} {}>}}" >/dev/null
sleep 0.4
check "Failure(LOGIN_FAILED) without subscription URL" \
    "grep -q 'Failure (uint32 0' '$work/monitor.log'"

# 3. Full profile: helper refreshes, probes and the plugin selects a server.
gdbus_call ConnectInteractive \
    "{'vpn': {'service-type': <'org.freedesktop.NetworkManager.v2ray'>, 'data': <{'mode': 'smart', 'preferred-server': ''}>, 'secrets': <{'subscription-url': '$subscription_url'}>}}" \
    "{}" >/dev/null

for _ in $(seq 1 100); do
    grep -q "smart connect selected a server" "$work/service.log" && break
    sleep 0.1
done

check "helper refreshed the subscription" "grep -q 'subscription refreshed' '$work/service.log'"
check "plugin selected a server (Smart Connect)" \
    "grep -q 'smart connect selected a server' '$work/service.log'"
check "selected the reachable server" \
    "grep -q 'server=Local Fast' '$work/service.log'"
check "StateChanged(STARTING)" "grep -q 'StateChanged (uint32 3' '$work/monitor.log'"
check "Failure(CONNECT_FAILED)" "grep -q 'Failure (uint32 1' '$work/monitor.log'"
check "StateChanged(STOPPED)" "grep -q 'StateChanged (uint32 6' '$work/monitor.log'"

# 4. Secret hygiene: the subscription URL must never reach the log.
check "subscription URL is not logged" \
    "! grep -q '127.0.0.1:$http_port/sub.txt' '$work/service.log' '$work/helper.log'"

# 5. Disconnect returns and the process exits.
gdbus_call Disconnect >/dev/null
sleep 0.8
check "plugin exits after Disconnect" "! kill -0 $service_pid 2>/dev/null"

if ((fail)); then
    echo "--- service log ---"
    cat "$work/service.log"
    echo "--- helper log ---"
    cat "$work/helper.log"
    echo "--- monitor log ---"
    cat "$work/monitor.log"
    exit 1
fi

echo "--- all checks passed"
