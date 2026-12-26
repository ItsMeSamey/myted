# Maintainer: ItsMeSamey
pkgname=itsmesamey.myted
# The old unnamespaced package owns the same executable paths.
conflicts=('myted')
pkgver=0.1.0
pkgrel=39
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
    # Headless private fixtures must not load the host GTK platform theme.
    unset QT_QPA_PLATFORMTHEME GTK_THEME
    ${CXX:-c++} -std=c++17 -fPIC -no-pie tests/icon_theme.cpp -o "$srcdir/icon-theme-test" $(pkg-config --cflags --libs Qt6Widgets)
    QT_QPA_PLATFORM=offscreen "$srcdir/icon-theme-test"
    CARGO_TARGET_DIR="$srcdir/target" cargo test --frozen
    local state
    state=$(mktemp -d "$srcdir/test.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_LIVE_HIGHLIGHT_SMOKE=1 "$srcdir/target/release/myted"
    local metadata_state
    metadata_state=$(mktemp -d "$srcdir/metadata.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_METADATA_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_LITERAL_PERF=1 "$srcdir/target/release/myted"
    rm -rf "$metadata_state"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_ROOT_SEED_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_UNDO_SPLICE_VISUAL=1 "$srcdir/target/release/myted"
    local recovery_state
    recovery_state=$(mktemp -d "$srcdir/recovery-write.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$recovery_state" XDG_DATA_HOME="$recovery_state/data" TMPDIR="$recovery_state" MYTED_RECOVERY_WRITE_PERF=1 MYTED_RECOVERY_WRITE_SMALL=1 "$srcdir/target/release/myted"
    rm -rf "$recovery_state"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_PERF_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_GRAPH_TOPOLOGY_PERF=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_PIXEL_SCROLL_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_PAGED_SHIFT_WHEEL_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_MULTICURSOR_PROJECTION_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_LAUNCHER_ASSET_SMOKE="$startdir/packaging/myted.svg" "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze XDG_STATE_HOME="$state" MYTED_THEME_VISIBILITY_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze XDG_STATE_HOME="$state" MYTED_MENU_NAVIGATION_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SECONDARY_DIALOG_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_LONG_LINE_HIGHLIGHT_SMOKE=1 "$srcdir/target/release/myted"
    local scale
    for scale in 1 1.25 2; do
        QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze QT_SCALE_FACTOR="$scale" XDG_STATE_HOME="$state" MYTED_SLIM_STYLE_SMOKE=1 "$srcdir/target/release/myted"
        local layout_state
        layout_state=$(mktemp -d "$srcdir/layout-edge.XXXXXX")
        QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze QT_SCALE_FACTOR="$scale" XDG_STATE_HOME="$layout_state" MYTED_LAYOUT_EDGE_SMOKE=1 "$srcdir/target/release/myted"
        rm -rf "$layout_state"
    done
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SEARCH_COUNT_COALESCING=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_END_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_LINES=30000 MYTED_SCROLL_SMOKE=1 "$srcdir/target/release/myted"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" TMPDIR="$state" MYTED_FILE_SMOKE=1 "$srcdir/target/release/myted"
    local drop_state
    drop_state=$(mktemp -d "$srcdir/file-drop.XXXXXX")
    mkdir -m700 "$drop_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$drop_state" TMPDIR="$drop_state" XDG_RUNTIME_DIR="$drop_state/runtime" XDG_STATE_HOME="$drop_state/state" \
        XDG_CONFIG_HOME="$drop_state/config" XDG_CACHE_HOME="$drop_state/cache" XDG_DATA_HOME="$drop_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$drop_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$drop_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_FILE_DROP_COPY_SMOKE=1 "$srcdir/target/release/myted"
    local delete_state
    delete_state=$(mktemp -d "$srcdir/physical-delete.XXXXXX")
    mkdir -m700 "$delete_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$delete_state" TMPDIR="$delete_state" XDG_RUNTIME_DIR="$delete_state/runtime" XDG_STATE_HOME="$delete_state/state" \
        XDG_CONFIG_HOME="$delete_state/config" XDG_CACHE_HOME="$delete_state/cache" XDG_DATA_HOME="$delete_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$delete_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$delete_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_PHYSICAL_DELETE_SMOKE=1 "$srcdir/target/release/myted"
    rm -rf "$delete_state"
    rm -rf "$drop_state"
    local tab_state
    tab_state=$(mktemp -d "$srcdir/tab-life.XXXXXX")
    mkdir -m700 "$tab_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$tab_state" TMPDIR="$tab_state" XDG_RUNTIME_DIR="$tab_state/runtime" XDG_STATE_HOME="$tab_state/state" \
        XDG_CONFIG_HOME="$tab_state/config" XDG_CACHE_HOME="$tab_state/cache" XDG_DATA_HOME="$tab_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$tab_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$tab_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_TAB_LIFETIME_SMOKE=1 "$srcdir/target/release/myted"
    rm -rf "$tab_state" "$state"
}

package() {
    cd "$startdir"
    install -Dm755 "$srcdir/target/release/myted" "$pkgdir/usr/bin/myted"
    install -Dm644 packaging/myted.desktop "$pkgdir/usr/share/applications/myted.desktop"
    install -Dm644 packaging/myted.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/myted.svg"
    ln -s myted.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/myted-editor.svg"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
    bash tests/launcher_alias.sh "$pkgdir"
}
