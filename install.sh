#!/bin/sh
set -eu
cd "$(dirname "$0")"
fetch_verified() {
    checksum=$1
    dest=$2
    url=$3
    if [ ! -f "$dest" ]; then
        tmp=$(mktemp "./$dest.XXXXXX")
        trap 'rm -f "$tmp"' EXIT
        curl -fLsS "$url" -o "$tmp"
        printf '%s  %s\n' "$checksum" "$tmp" | sha256sum -c -
        mv "$tmp" "$dest"
        trap - EXIT
    fi
}
pin=$(python3 -I -B scripts/stage_ui.py --pin) || exit 1
_ui_commit=${pin% *}
_ui_sha256=${pin#* }
if [ -z "${SMALLTHINGZ_UI_ARCHIVE:-}" ]; then
    fetch_verified "$_ui_sha256" "smallthingz-ui-$_ui_commit.tar.gz" \
        "https://codeload.github.com/SmallThingz/ui/tar.gz/$_ui_commit"
fi
stage_pin=$(python3 -I -B scripts/stage_ui.py --stage-pin) || exit 1
_ui_helper_sha256=${stage_pin% *}
if [ -z "${SMALLTHINGZ_UI_HELPER:-}" ]; then
    fetch_verified "$_ui_helper_sha256" "smallthingz-stage-$_ui_helper_sha256.py" \
        "https://raw.githubusercontent.com/SmallThingz/ui/$_ui_commit/scripts/stage_ui.py"
fi
ui=$(python3 -I -B scripts/stage_ui.py) || exit 1
cargo build --release --locked --no-default-features --bin myted
bash tests/release_fixture_separation.sh target/release/myted
bin_dir="${MYTED_BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -d "$bin_dir" "$data_dir/applications" "$data_dir/icons/hicolor/scalable/apps"
install -C -m 755 target/release/myted "$bin_dir/myted"
install -C -m 644 "$ui/native/applications/myted/resources/myted.svg" "$data_dir/icons/hicolor/scalable/apps/myted.svg"
alias_path="$data_dir/icons/hicolor/scalable/apps/myted-editor.svg"
if [ "$(readlink "$alias_path" || :)" != myted.svg ]; then
    ln -sfnT myted.svg "$alias_path"
fi
# Absolute executable path also works when the desktop session lacks ~/.local/bin in PATH.
desktop="$data_dir/applications/myted.desktop"
target/release/myted --desktop-entry "$bin_dir/myted" "$desktop"
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "$desktop"; fi
cache="$data_dir/applications/mimeinfo.cache"
if command -v update-desktop-database >/dev/null; then
    if ! [ "$cache" -nt "$desktop" ] || ! grep -Fq 'myted.desktop;' "$cache"; then
        update-desktop-database "$data_dir/applications"
    fi
fi
printf 'Installed MyTed: %s\n' "$bin_dir/myted"
