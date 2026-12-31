# Maintainer: ItsMeSamey
pkgname=itsmesamey.myted
# The old unnamespaced package owns the same executable paths.
conflicts=('myted')
pkgver=0.1.0
pkgrel=70
pkgdesc='Compact native text editor with branching history and large-file support'
arch=('x86_64')
url='https://github.com/ItsMeSamey/myted'
license=('MIT AND Apache-2.0')
options=('!debug' '!lto')
depends=('qt6-base>=6.9' 'qt6-svg' 'glibc' 'libgcc' 'libstdc++' 'pcre2' 'zlib')
makedepends=('rust' 'gcc' 'pkgconf' 'patch')
if [[ "${MY_LOCAL_PACKAGE:-0}" == 1 && -n "${MY_LOCAL_NOTICE_DIR:-}" ]]; then
  makedepends+=('python')
fi
optdepends=('curl: download optional syntax grammars'
            'tar: extract optional syntax grammars'
            'gcc: compile optional Tree-sitter grammars'
            'noto-fonts: default editor font'
            'noto-fonts-emoji: emoji rendering')
# Build from the checked-out source tree containing this PKGBUILD.
_ui_commit=818b2bcb8ce1611f28eacf8d31eca6d04978295f
_ui_sha256=dfe354468fac091f32c8c10d0125bd12c6b15f884bba52ed9fd8c60765fdb4ba
_ui_helper_sha256=93556d3a89a62181fccd0538689b7476e2ce450c859044e4d68773caae5af295
_ui_selection_sha256=1d27001caa748eefda16b0db116b99d622b5d13ae57d689ae091bff6c901ba1b
_ui_archive="smallthingz-ui-$_ui_commit.tar.gz"
_ui_helper="smallthingz-stage-$_ui_helper_sha256.py"
_ui_test_commit=ec5d50325444e23d9eb52d34c9ccfaafd7ac7aff
_ui_test_helper_sha256=fd59f8dd41bef8663a5374bb7d9f16d8f3169a7678e420b4d28442bdc065e509
_ui_test_helper="smallthingz-native-test-env-$_ui_test_helper_sha256.py"
noextract=("$_ui_archive" "$_ui_helper" "$_ui_test_helper")
makedepends+=(python)
source+=("$_ui_archive::https://codeload.github.com/SmallThingz/ui/tar.gz/$_ui_commit"
         "$_ui_helper::https://raw.githubusercontent.com/SmallThingz/ui/$_ui_commit/scripts/stage_ui.py"
         "$_ui_test_helper::https://raw.githubusercontent.com/SmallThingz/ui/$_ui_test_commit/scripts/native_test_env.py")
sha256sums+=("$_ui_sha256" "$_ui_helper_sha256" "$_ui_test_helper_sha256")

prepare() {
    cd "$startdir"
    local pin
    pin=$(python3 -I -B scripts/stage_ui.py --pin) || return 1
    [[ $pin == "$_ui_commit $_ui_sha256" ]] || { echo "ui.lock differs from PKGBUILD" >&2; return 1; }
    pin=$(python3 -I -B scripts/stage_ui.py --stage-pin) || return 1
    [[ $pin == "$_ui_helper_sha256 $_ui_selection_sha256" ]] || { echo "ui.stage.lock differs from PKGBUILD" >&2; return 1; }
    pin=$(python3 -I -B scripts/run_native_test_env.py --pin) || return 1
    [[ $pin == "$_ui_test_commit $_ui_test_helper_sha256" ]] || { echo "ui.test.lock differs from PKGBUILD" >&2; return 1; }
    cargo fetch --locked --target x86_64-unknown-linux-gnu
}

build() {
    cd "$startdir"
    export SMALLTHINGZ_UI_ARCHIVE="$srcdir/$_ui_archive"
    export SMALLTHINGZ_UI_HELPER="$srcdir/$_ui_helper"
    # Reuse an explicitly chosen Cargo target in build, check and package.
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$srcdir/target}" cargo build --release --frozen --no-default-features --bin myted
}

check() {
    cd "$startdir"
    local cargo_target="${CARGO_TARGET_DIR:-$srcdir/target}"
    export SMALLTHINGZ_UI_ARCHIVE="$srcdir/$_ui_archive"
    export SMALLTHINGZ_UI_HELPER="$srcdir/$_ui_helper"
    local ui
    ui=$(python3 -I -B scripts/stage_ui.py) || return 1
    # Headless private fixtures must not load the host GTK platform theme.
    unset QT_QPA_PLATFORMTHEME GTK_THEME
    ${CXX:-c++} -std=c++17 -fPIC -no-pie -I"$ui/qt/include" "$ui/native/applications/myted/tests/icon_theme.cpp" -o "$srcdir/icon-theme-test" $(pkg-config --cflags --libs Qt6Widgets)
    QT_QPA_PLATFORM=offscreen "$srcdir/icon-theme-test" || return 1
    QT_QPA_PLATFORM=offscreen "$srcdir/icon-theme-test" --system-palette || return 1
    ${CXX:-c++} -std=c++17 -fPIC -no-pie -I"$ui/qt/include" tests/desktop_ui_initializer.cpp -o "$srcdir/desktop-ui-initializer-test" $(pkg-config --cflags --libs Qt6Widgets) || return 1
    local density
    for density in 1 2; do
        QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=Fusion QT_SCALE_FACTOR="$density" "$srcdir/desktop-ui-initializer-test" || return 1
    done
    CARGO_TARGET_DIR="$cargo_target" cargo test --frozen
    # The ordinary release binary must never contain fixture hooks. Build
    # only the distinct QA target with debug assertions, reusing release
    # dependency artifacts; never install that target.
    CARGO_TARGET_DIR="$cargo_target" cargo rustc --release --frozen --no-default-features --features qa-fixtures --bin myted-qa -- -Cdebug-assertions=yes
    local qa="$cargo_target/release/myted-qa"
    bash tests/release_fixture_separation.sh "$cargo_target/release/myted" "$qa"
    local state
    state=$(mktemp -d "$srcdir/test.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SMOKE=1 "$qa"
    # The live Rust fixture requires comment colors, absent in the basic lexer.
    # Use the locked dependency's data without relying on personal grammars.
    local syntax_home="$state/syntax-data"
    cargo metadata --format-version=1 --frozen --filter-platform x86_64-unknown-linux-gnu |
        python3 -I -c '
import hashlib, json, sys
from pathlib import Path
manifest, = (Path(p["manifest_path"]) for p in json.load(sys.stdin)["packages"]
             if p["name"] == "syntect" and p["version"] == "5.3.0")
data = (manifest.parent / "assets/default_newlines.packdump").read_bytes()
if hashlib.sha256(data).hexdigest() != "d740b20c12e40b678b9f1012401e1969aaa5cd55f1ab329ffeb94d746b06a5c0":
    raise SystemExit("Unexpected Syntect fixture digest")
dest = Path(sys.argv[1]) / "myted/grammars/syntax.packdump"
dest.parent.mkdir(parents=True, exist_ok=True)
dest.write_bytes(data)
' "$syntax_home" || return 1
    env -u MYTED_LIVE_HIGHLIGHT_BASELINE QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" XDG_DATA_HOME="$syntax_home" MYTED_LIVE_HIGHLIGHT_SMOKE=1 "$qa"
    local metadata_state
    metadata_state=$(mktemp -d "$srcdir/metadata.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_METADATA_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$metadata_state" MYTED_LITERAL_PERF=1 "$qa"
    rm -rf "$metadata_state"
    local save_all_state
    save_all_state=$(mktemp -d "$srcdir/save-all.XXXXXX")
    mkdir -m700 "$save_all_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$save_all_state" TMPDIR="$save_all_state" XDG_RUNTIME_DIR="$save_all_state/runtime" \
        XDG_STATE_HOME="$save_all_state/state" XDG_CONFIG_HOME="$save_all_state/config" XDG_CACHE_HOME="$save_all_state/cache" XDG_DATA_HOME="$save_all_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$save_all_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$save_all_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_SAVE_ALL_SMOKE=1 "$qa" || return 1
    rm -rf "$save_all_state"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_ROOT_SEED_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_UNDO_SPLICE_VISUAL=1 "$qa"
    local recovery_state
    recovery_state=$(mktemp -d "$srcdir/recovery-write.XXXXXX")
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$recovery_state" XDG_DATA_HOME="$recovery_state/data" TMPDIR="$recovery_state" MYTED_RECOVERY_WRITE_PERF=1 MYTED_RECOVERY_WRITE_SMALL=1 "$qa"
    rm -rf "$recovery_state"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_HISTORY_PERF_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_GRAPH_TOPOLOGY_PERF=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_PIXEL_SCROLL_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_PAGED_SHIFT_WHEEL_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_MULTICURSOR_PROJECTION_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_LAUNCHER_ASSET_SMOKE="$ui/native/applications/myted/resources/myted.svg" "$qa"
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=Fusion XDG_STATE_HOME="$state" MYTED_THEME_REGIONS_SMOKE=1 "$qa" || return 1
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze XDG_STATE_HOME="$state" MYTED_THEME_VISIBILITY_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze XDG_STATE_HOME="$state" MYTED_MENU_NAVIGATION_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SECONDARY_DIALOG_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_LONG_LINE_HIGHLIGHT_SMOKE=1 "$qa"
    local scale
    for scale in 1 1.25 2; do
        QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze QT_SCALE_FACTOR="$scale" XDG_STATE_HOME="$state" MYTED_SLIM_STYLE_SMOKE=1 "$qa"
        local layout_state
        layout_state=$(mktemp -d "$srcdir/layout-edge.XXXXXX")
        QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=breeze QT_SCALE_FACTOR="$scale" XDG_STATE_HOME="$layout_state" MYTED_LAYOUT_EDGE_SMOKE=1 "$qa"
        rm -rf "$layout_state"
    done
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SEARCH_COUNT_COALESCING=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_END_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" MYTED_SCROLL_LINES=30000 MYTED_SCROLL_SMOKE=1 "$qa"
    QT_QPA_PLATFORM=offscreen XDG_STATE_HOME="$state" TMPDIR="$state" MYTED_FILE_SMOKE=1 "$qa"
    local drop_state
    drop_state=$(mktemp -d "$srcdir/file-drop.XXXXXX")
    mkdir -m700 "$drop_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$drop_state" TMPDIR="$drop_state" XDG_RUNTIME_DIR="$drop_state/runtime" XDG_STATE_HOME="$drop_state/state" \
        XDG_CONFIG_HOME="$drop_state/config" XDG_CACHE_HOME="$drop_state/cache" XDG_DATA_HOME="$drop_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$drop_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$drop_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_FILE_DROP_COPY_SMOKE=1 "$qa"
    local delete_state
    delete_state=$(mktemp -d "$srcdir/physical-delete.XXXXXX")
    mkdir -m700 "$delete_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$delete_state" TMPDIR="$delete_state" XDG_RUNTIME_DIR="$delete_state/runtime" XDG_STATE_HOME="$delete_state/state" \
        XDG_CONFIG_HOME="$delete_state/config" XDG_CACHE_HOME="$delete_state/cache" XDG_DATA_HOME="$delete_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$delete_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$delete_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_PHYSICAL_DELETE_SMOKE=1 "$qa"
    rm -rf "$delete_state"
    local word_drag_state
    word_drag_state=$(mktemp -d "$srcdir/word-drag.XXXXXX")
    mkdir -m700 "$word_drag_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$word_drag_state" TMPDIR="$word_drag_state" XDG_RUNTIME_DIR="$word_drag_state/runtime" \
        XDG_STATE_HOME="$word_drag_state/state" XDG_CONFIG_HOME="$word_drag_state/config" XDG_CACHE_HOME="$word_drag_state/cache" XDG_DATA_HOME="$word_drag_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$word_drag_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$word_drag_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_WORD_DRAG_SMOKE=1 "$qa" || return 1
    rm -rf "$word_drag_state"
    rm -rf "$drop_state"
    local tab_state
    tab_state=$(mktemp -d "$srcdir/tab-life.XXXXXX")
    mkdir -m700 "$tab_state/runtime"
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$tab_state" TMPDIR="$tab_state" XDG_RUNTIME_DIR="$tab_state/runtime" XDG_STATE_HOME="$tab_state/state" \
        XDG_CONFIG_HOME="$tab_state/config" XDG_CACHE_HOME="$tab_state/cache" XDG_DATA_HOME="$tab_state/data" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$tab_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$tab_state/no-system" \
        QT_QPA_PLATFORM=offscreen MYTED_TAB_LIFETIME_SMOKE=1 "$qa"
    rm -rf "$tab_state" "$state"
}

package() {
    cd "$startdir"
    local cargo_target="${CARGO_TARGET_DIR:-$srcdir/target}"
    install -Dm755 "$cargo_target/release/myted" "$pkgdir/usr/bin/myted"
    bash tests/release_fixture_separation.sh "$pkgdir/usr/bin/myted"
    install -Dm644 packaging/myted.desktop "$pkgdir/usr/share/applications/myted.desktop"
    if [[ "${MY_LOCAL_PACKAGE:-0}" != 1 ]]; then
        install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
    fi
    local ui
    ui=$(python3 -I -B scripts/stage_ui.py --archive "$srcdir/$_ui_archive" --helper "$srcdir/$_ui_helper") || return 1
    install -Dm644 "$ui/native/applications/myted/resources/myted.svg" "$pkgdir/usr/share/icons/hicolor/scalable/apps/myted.svg"
    ln -s myted.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/myted-editor.svg"
    install -Dm644 "$ui/LICENSE.txt" "$pkgdir/usr/share/licenses/$pkgname/SmallThingz-Apache-2.0.txt"
    install -Dm644 "$ui/native/applications/myted/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/MyTed-MIT.txt"
    install -Dm644 "$ui/qt/include/smallthingz/LICENSE-myted" "$pkgdir/usr/share/licenses/$pkgname/Qt-MyTed-MIT.txt"
    install -Dm644 "$ui/qt/licenses/MyVid-MIT.txt" "$pkgdir/usr/share/licenses/$pkgname/Qt-MyVid-MIT.txt"
    bash tests/launcher_alias.sh "$pkgdir"
    if [[ "${MY_LOCAL_PACKAGE:-0}" == 1 && -n "${MY_LOCAL_NOTICE_DIR:-}" ]]; then
        python3 packaging/local_notice_store.py \
            --stage-root "$pkgdir" --notice-root "$pkgdir/usr/share/licenses/$pkgname" \
            --external "$MY_LOCAL_NOTICE_DIR" --package "$pkgname" \
            --exclude-root "$srcdir" --exclude-root "$HOME/.tmp" --exclude-root "$PWD/.tmp" || return 1
    fi
}
