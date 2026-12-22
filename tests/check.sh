#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo test --offline
cargo build --release --offline
export QT_QPA_PLATFORM=offscreen
# Keep the offscreen platform independent of desktop integration plugins.
unset QT_QPA_PLATFORMTHEME
mkdir -p .tmp
export XDG_STATE_HOME="$(mktemp -d "$PWD/.tmp/test.XXXXXX")"
pid=
cleanup() { if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi; rm -rf "$XDG_STATE_HOME"; }
trap cleanup EXIT
bin=target/release/myted
MYTED_SMOKE=1 "$bin"
MYTED_SEARCH_SMOKE=1 "$bin"
MYTED_SYNTAX_SMOKE=1 "$bin"
XDG_DATA_HOME="$XDG_STATE_HOME/empty" MYTED_SYNTAX_SMOKE=1 "$bin"
MYTED_VIEWPORT_SYNTAX_SMOKE=1 "$bin"
MYTED_MANY_LINES_SMOKE=1 "$bin"
MYTED_HISTORY_SMOKE=1 "$bin"
MYTED_ARCHIVE_SMOKE=1 "$bin"
mkdir -p "$XDG_STATE_HOME/large-isolated"
XDG_STATE_HOME="$XDG_STATE_HOME/large-isolated" MYTED_LARGE_SMOKE=1 "$bin"
MYTED_MAPPED_EDIT_SMOKE=1 "$bin"
MYTED_PAGE_HISTORY_SMOKE=1 "$bin"
MYTED_SPARSE_EDIT_SMOKE=1 "$bin"
MYTED_LAYOUT_SMOKE=1 "$bin"
MYTED_INTERACTION_SMOKE=1 "$bin"
MYTED_DIALOG_SCREENSHOT="$XDG_STATE_HOME/dialog.png" "$bin"
MYTED_CRASH_FIXTURE=1 "$bin" & pid=$!
for i in $(seq 1 100); do [ -s "$XDG_STATE_HOME/myted/session.patch" ] && break; sleep .1; done
kill -KILL "$pid"; wait "$pid" 2>/dev/null || :; pid=
MYTED_RECOVERY_CHECK=1 "$bin"
printf 'IPC fixture\n' > "$XDG_STATE_HOME/file.txt"
"$bin" & pid=$!
for i in $(seq 1 100); do [ -S "$XDG_STATE_HOME/myted/instance.sock" ] && break; sleep .1; done
"$bin" "$XDG_STATE_HOME/file.txt"
for i in $(seq 1 100); do grep -q 'IPC fixture' "$XDG_STATE_HOME/myted/session.json" 2>/dev/null && break; sleep .1; done
grep -q 'IPC fixture' "$XDG_STATE_HOME/myted/session.json"
echo 'All integration checks passed'
