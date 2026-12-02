# Maintainer: CachyOS Clipper contributors
pkgname=clip-save-git
pkgver=0.1.0.r0.gaa9bb24
pkgrel=1
pkgdesc='Linux instant replay clip saver using GPU Screen Recorder and PipeWire'
arch=('x86_64' 'aarch64')
url='https://github.com/infectedwarelol/clipping-software'
license=('unknown')
depends=('ffmpeg' 'gpu-screen-recorder' 'libnotify' 'pipewire' 'pipewire-pulse' 'xdg-utils')
makedepends=('git' 'cargo' 'rust')
provides=('clip-save')
conflicts=('clip-save')
source=("${pkgname}::git+${url}.git")
sha256sums=('SKIP')

pkgver() {
    cd "$srcdir/$pkgname"
    printf '0.1.0.r%s.g%s' "$(git rev-list --count HEAD)" "$(git rev-parse --short HEAD)"
}

prepare() {
    cd "$srcdir/$pkgname"
    cargo fetch --locked
}

build() {
    cd "$srcdir/$pkgname"
    cargo build --release --locked
}

package() {
    cd "$srcdir/$pkgname"
    install -Dm755 target/release/clip-save "$pkgdir/usr/bin/clip-save"
    install -Dm644 systemd/clipper.service "$pkgdir/usr/lib/systemd/user/clipper.service"
    install -Dm644 systemd/clipper-audio.service "$pkgdir/usr/lib/systemd/user/clipper-audio.service"
    install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
}
