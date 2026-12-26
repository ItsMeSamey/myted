#!/bin/sh
set -eu
cd "$(dirname "$0")"
if [ -z "${SMALLTHINGZ_UI_ARCHIVE:-}" ]; then
    pin=$(python3 scripts/stage_ui.py --pin) || exit 1
    _ui_commit=${pin% *}
    _ui_sha256=${pin#* }
    archive="smallthingz-ui-$_ui_commit.tar.gz"
    if [ ! -f "$archive" ]; then
        tmp=$(mktemp "./$archive.XXXXXX")
        trap 'rm -f "$tmp"' EXIT
        curl -fLsS "https://codeload.github.com/SmallThingz/ui/tar.gz/$_ui_commit" -o "$tmp"
        printf '%s  %s\n' "$_ui_sha256" "$tmp" | sha256sum -c -
        mv "$tmp" "$archive"
        trap - EXIT
    fi
fi
cargo build --release --locked
bin_dir="${MYTED_BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -d "$bin_dir" "$data_dir/applications" "$data_dir/icons/hicolor/scalable/apps"
install -m 755 target/release/myted "$bin_dir/myted"
install -m 644 packaging/myted.svg "$data_dir/icons/hicolor/scalable/apps/myted.svg"
# Absolute executable path also works when the desktop session lacks ~/.local/bin in PATH.
target/release/myted --desktop-entry "$bin_dir/myted" "$data_dir/applications/myted.desktop"
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "$data_dir/applications/myted.desktop"; fi
if command -v update-desktop-database >/dev/null; then update-desktop-database "$data_dir/applications"; fi
printf 'Installed MyTed: %s\n' "$bin_dir/myted"
