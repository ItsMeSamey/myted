# Maintainer: ItsMeSamey
pkgname=itsmesamey.myted
# The old unnamespaced package owns the same executable paths.
conflicts=('myted')
pkgver=0.1.0
pkgrel=11
pkgdesc='Compact native text editor with branching history and large-file support'
arch=('x86_64')
url='https://github.com/ItsMeSamey/myted'
license=('MIT')
options=('!debug' '!lto')
depends=('qt6-base>=6.9' 'glibc' 'libgcc' 'libstdc++' 'pcre2')
makedepends=('rust' 'gcc' 'pkgconf')
optdepends=('curl: download optional syntax grammars'
            'tar: extract optional syntax grammars'
            'gcc: compile optional Tree-sitter grammars'
            'noto-fonts: default editor font'
            'noto-fonts-emoji: emoji rendering')
# Build from the checked-out source tree containing this PKGBUILD.
source=()
sha256sums=()

prepare() {
    cd "$startdir"
    cargo fetch --locked --target x86_64-unknown-linux-gnu
}

build() {
    cd "$startdir"
    CARGO_TARGET_DIR="$srcdir/target" cargo build --release --frozen
}

check() {
    cd "$startdir"
    CARGO_TARGET_DIR="$srcdir/target" cargo test --frozen
    local state
    state=$(mktemp -d "$srcdir/test.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SMOKE=1 "$srcdir/target/release/myted"
    local metadata_state
    metadata_state=$(mktemp -d "$srcdir/metadata.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_METADATA_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_LITERAL_PERF=1 "$srcdir/target/release/myted"
    rm -rf "$metadata_state"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_UNDO_SPLICE_VISUAL=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_PERF_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_END_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_LINES=30000 MYTED_SCROLL_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" TMPDIR="$state" MYTED_FILE_SMOKE=1 "$srcdir/target/release/myted"
    rm -rf "$state"
}

package() {
    cd "$startdir"
    install -Dm755 "$srcdir/target/release/myted" "$pkgdir/usr/bin/myted"
    install -Dm644 packaging/myted.desktop "$pkgdir/usr/share/applications/myted.desktop"
    install -Dm644 packaging/myted.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/myted.svg"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
