pkgname=xdg-desktop-portal-kfile-rs
pkgver=0.1.0
pkgrel=1
pkgdesc="Rust D-Bus FileChooser portal using KDE KFileWidget for Hyprland"
arch=('x86_64' 'aarch64')
license=('MIT')
depends=('kio' 'kio-fuse' 'qt6-base' 'xdg-desktop-portal')
makedepends=('cmake' 'gcc')
provides=('xdg-desktop-portal-impl')
options=('!debug')

build() {
    cd "${startdir}"
    cargo build --release --locked 2>/dev/null || cargo build --release
    cmake -S "${startdir}" -B "${srcdir}/cpp-build" -DCMAKE_INSTALL_PREFIX=/usr
    cmake --build "${srcdir}/cpp-build" --parallel
}

package() {
    cd "${startdir}"
    install -Dm755 "target/release/xdg-desktop-portal-kfile" \
        "${pkgdir}/usr/bin/xdg-desktop-portal-kfile"
    DESTDIR="${pkgdir}" cmake --install "${srcdir}/cpp-build"
    install -Dm644 "kfile.portal" \
        "${pkgdir}/usr/share/xdg-desktop-portal/portals/kfile.portal"
    install -Dm644 "org.freedesktop.impl.portal.desktop.kfile.service" \
        "${pkgdir}/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.kfile.service"
}
