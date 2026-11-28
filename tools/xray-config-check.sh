#!/usr/bin/env bash
# Validates generated Xray configs against the real binary.
# Skips (successfully) when xray is not installed, so it is safe in CI.
set -euo pipefail
export NO_COLOR=1

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$project_dir"

cargo build -p nm-v2ray-ctl >/dev/null

if ! command -v xray >/dev/null 2>&1; then
    echo "skip: xray is not installed (install 'xray' or 'xray-bin' to validate configs)"
    exit 0
fi

vmess_link() {
    python3 - <<'PY'
import base64, json
payload = {"v": "2", "ps": "VM", "add": "example.com", "port": "443",
           "id": "11111111-2222-3333-4444-555555555555", "aid": "0",
           "net": "ws", "type": "none", "host": "cdn.example.com",
           "path": "/ws", "tls": "tls", "sni": "cdn.example.com"}
print("vmess://" + base64.b64encode(json.dumps(payload).encode()).decode() + "#VMESS-WS-TLS")
PY
}

# Xray validates the REALITY public key format, so the fixture needs a real
# 32-byte base64url key instead of a placeholder.
reality_key=$(python3 -c "import base64,os; print(base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip('='))")

links=(
    "vless://11111111-2222-3333-4444-555555555555@example.com:443?type=tcp&security=tls&sni=example.com#VLESS-TCP-TLS"
    "vless://11111111-2222-3333-4444-555555555555@example.com:443?type=ws&security=tls&path=%2Fws&host=cdn.example.com&sni=cdn.example.com#VLESS-WS-TLS"
    "vless://11111111-2222-3333-4444-555555555555@example.com:443?security=reality&sni=www.example.com&fp=chrome&pbk=$reality_key&sid=ab12&flow=xtls-rprx-vision#VLESS-REALITY"
    "trojan://secret@example.org:8443?sni=example.org#TROJAN"
    "ss://YWVzLTI1Ni1nY206cGFzcw==@example.net:8388#SS"
    "$(vmess_link)"
)

fail=0
for link in "${links[@]}"; do
    label=${link##*#}
    if ./target/debug/nm-v2rayctl config --test "$link" >/dev/null 2>"$project_dir/target/xray-test.err"; then
        echo "ok   $label"
    else
        echo "FAIL $label"
        cat "$project_dir/target/xray-test.err"
        fail=1
    fi
done

((fail == 0)) || exit 1

# Split tunnelling references `geoip:xx`, which Xray loads from geoip.dat.
geoip_asset=${XRAY_LOCATION_ASSET:-}
for dir in /usr/share/xray /usr/local/share/xray /var/lib/nm-v2ray/geo; do
    if [[ -z $geoip_asset && -f "$dir/geoip.dat" ]]; then
        geoip_asset=$dir
    fi
done

if [[ -n $geoip_asset ]]; then
    geoip_link="vless://11111111-2222-3333-4444-555555555555@example.com:443?type=tcp&security=tls&sni=example.com#VLESS-GEOIP"
    if XRAY_LOCATION_ASSET=$geoip_asset ./target/debug/nm-v2rayctl config --test --geoip ru "$geoip_link" \
        >/dev/null 2>"$project_dir/target/xray-test.err"; then
        echo "ok   VLESS-GEOIP"
    else
        echo "FAIL VLESS-GEOIP"
        cat "$project_dir/target/xray-test.err"
        exit 1
    fi
else
    echo "skip: geoip.dat not found, split tunnelling not validated"
fi

echo "--- xray accepted every config"
