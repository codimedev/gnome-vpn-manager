# Maintainer: <your name> <you@example.com>
#
# AUR draft. Replace `url`/`source` with the real repository once it is
# published, then regenerate .SRCINFO with `makepkg --printsrcinfo > .SRCINFO`.
#
# Xray comes from the AUR (`xray` — source build, or `xray-bin`). Arch `extra`
# only has v2ray-core, which lacks REALITY/XTLS-Vision, so it is not used.
pkgname=networkmanager-v2ray
pkgver=0.1.0
pkgrel=1
pkgdesc="NetworkManager VPN plugin for V2Ray/Xray with subscriptions and Smart Connect"
arch=('x86_64' 'aarch64')
url="https://github.com/example/gnome-vpn-manager"
license=('MIT')
depends=('networkmanager' 'libnm' 'gtk4' 'libadwaita' 'xray' 'nftables')
makedepends=('cargo' 'rust')
source=("$pkgname-$pkgver.tar.gz::$url/archive/v$pkgver.tar.gz")
sha256sums=('SKIP')

build() {
    cd "$pkgname-$pkgver"

    # Always build with the distribution toolchain, never with rustup, so that
    # package builds in a clean chroot behave exactly like local ones.
    export PATH="/usr/bin:$PATH"
    unset RUSTUP_TOOLCHAIN CARGO_HOME RUSTUP_HOME

    cargo build --release --locked \
        -p nm-v2ray-service -p nm-v2ray-helper -p nm-v2ray-editor -p nm-v2ray-auth-dialog \
        -p nm-v2ray-approute
}

package() {
    cd "$pkgname-$pkgver"

    ./install.sh --no-build --no-restart --prefix /usr --destdir "$pkgdir"

    install -Dm644 "$srcdir/$pkgname-$pkgver/LICENSE" \
        "$pkgdir/usr/share/licenses/$pkgname/LICENSE" 2>/dev/null || true
}
