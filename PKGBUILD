# Maintainer: foliokey user
pkgname=foliokey
pkgver=0.2.0
pkgrel=1
pkgdesc='Keyboard-first PDF reader with vim-like navigation, marks, bookmarks and highlights'
arch=('x86_64')
url='https://github.com/no-vici/foliokey'
license=('Apache-2.0')
depends=('sqlite' 'harfbuzz' 'zlib' 'gcc-libs' 'glibc')
optdepends=('cups: printing via Ctrl+p')
makedepends=('rust' 'cargo' 'pkgconf' 'cmake' 'make')
source=("$pkgname-$pkgver.tar.gz")
sha256sums=('SKIP')

build() {
  cd "$srcdir/$pkgname-$pkgver"

  # Keep cargo artifacts inside the build directory and avoid touching the host cache.
  export CARGO_HOME="$srcdir/cargo-home"
  export CARGO_TARGET_DIR="$srcdir/target"
  # makepkg injects CFLAGS/CXXFLAGS (notably -g) that bloat/perturb the MuPDF
  # objects bundled into mupdf-sys and can break lld archive resolution.
  # Let cc/crates use their own defaults for this Rust build.
  unset CFLAGS CXXFLAGS LDFLAGS
  # Keep absolute build paths out of the binary (no $srcdir warning at check()).
  export RUSTFLAGS="--remap-path-prefix=$srcdir/="
  cargo build --release --locked
}

package() {
  cd "$srcdir/$pkgname-$pkgver"
  install -Dm755 "$srcdir/target/release/$pkgname" "$pkgdir/usr/bin/$pkgname"
  install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 docs/foliokey-tutorial.pdf "$pkgdir/usr/share/doc/$pkgname/foliokey-tutorial.pdf"
  install -Dm644 config/keys.config "$pkgdir/usr/share/$pkgname/keys.config"
  install -Dm644 config/prefs.config "$pkgdir/usr/share/$pkgname/prefs.config"
  install -Dm644 foliokey.desktop "$pkgdir/usr/share/applications/foliokey.desktop"
  install -Dm644 assets/foliokey.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/foliokey.svg"
}
