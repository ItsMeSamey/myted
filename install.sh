#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --release --locked
bin_dir="${MYTED_BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -d "$bin_dir" "$data_dir/applications" "$data_dir/icons/hicolor/scalable/apps"
install -m 755 target/release/myted "$bin_dir/myted"
install -m 755 myted-grammars "$bin_dir/myted-grammars"
install -m 644 packaging/myted.svg "$data_dir/icons/hicolor/scalable/apps/myted.svg"
# Absolute executable path also works when the desktop session lacks ~/.local/bin in PATH.
python3 - "$bin_dir/myted" "$data_dir/applications/myted.desktop" <<'PY'
import pathlib,sys
exe=str(pathlib.Path(sys.argv[1]).absolute())
escaped=exe.replace('\\','\\\\').replace('"','\\"').replace('$','\\$').replace('`','\\`').replace('%','%%')
text=pathlib.Path('packaging/myted.desktop').read_text().replace('Exec=myted %F','Exec="'+escaped+'" %F')
pathlib.Path(sys.argv[2]).write_text(text)
PY
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "$data_dir/applications/myted.desktop"; fi
if command -v update-desktop-database >/dev/null; then update-desktop-database "$data_dir/applications"; fi
printf 'Installed MyTed: %s\n' "$bin_dir/myted"
