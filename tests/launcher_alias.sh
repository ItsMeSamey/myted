#!/usr/bin/env bash
# Validate the packaged launcher token and alias without starting the editor.
set -euo pipefail
root=${1:?package root}
desktop="$root/usr/share/applications/myted.desktop"
icons="$root/usr/share/icons/hicolor/scalable/apps"
# Old catalog caches only (Name, desktop path, Icon). Retain the application
# identity and command, but make the changed token force a catalog reload.
test "$(sed -n 's/^Name=//p' "$desktop")" = MyTed
test "$(sed -n 's/^Exec=//p' "$desktop")" = 'myted %F'
test "$(sed -n 's/^StartupWMClass=//p' "$desktop")" = MyTed
test "$(sed -n 's/^Icon=//p' "$desktop")" = myted-editor
test -f "$icons/myted.svg"
test "$(readlink "$icons/myted-editor.svg")" = myted.svg
test -f "$icons/myted-editor.svg"
cmp -s "$icons/myted.svg" "$icons/myted-editor.svg"
