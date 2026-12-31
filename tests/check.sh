#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export QT_QPA_PLATFORM=offscreen
mkdir -p .tmp
export XDG_STATE_HOME="$(mktemp -d "$PWD/.tmp/test.XXXXXX")"
pid=
cleanup() { if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi; rm -rf "$XDG_STATE_HOME"; }
trap cleanup EXIT
export TMPDIR="$XDG_STATE_HOME"
cargo test --offline --locked
cargo build --release --offline --locked --no-default-features --bin myted
cargo rustc --release --offline --locked --no-default-features --features qa-fixtures --bin myted-qa -- -Cdebug-assertions=yes
product=${CARGO_TARGET_DIR:-target}/release/myted
bin=${CARGO_TARGET_DIR:-target}/release/myted-qa
bash tests/release_fixture_separation.sh "$product" "$bin"
MYTED_SMOKE=1 "$bin"
MYTED_SEARCH_SMOKE=1 "$bin"
MYTED_SYNTAX_SMOKE=1 "$bin"
XDG_DATA_HOME="$XDG_STATE_HOME/empty" MYTED_SYNTAX_SMOKE=1 "$bin"
MYTED_VIEWPORT_SYNTAX_SMOKE=1 "$bin"
MYTED_MANY_LINES_SMOKE=1 "$bin"
tests/run_scroll_end.sh "$bin"
XDG_STATE_HOME="$XDG_STATE_HOME/drag" MYTED_SCROLL_SMOKE=1 "$bin"
MYTED_HISTORY_SMOKE=1 "$bin"
MYTED_UNDO_SPLICE_VISUAL=1 "$bin"
mkdir -p "$XDG_STATE_HOME/recovery-write-small"
XDG_STATE_HOME="$XDG_STATE_HOME/recovery-write-small" MYTED_RECOVERY_WRITE_PERF=1 MYTED_RECOVERY_WRITE_SMALL=1 "$bin"
MYTED_ARCHIVE_SMOKE=1 "$bin"
MYTED_FILE_SMOKE=1 "$bin"
XDG_STATE_HOME="$XDG_STATE_HOME/async-files" MYTED_ASYNC_FILES_SMOKE=1 "$bin"
XDG_STATE_HOME="$XDG_STATE_HOME/async-recovery" MYTED_ASYNC_RECOVERY_SMOKE=1 "$bin"
MYTED_FILE_DROP_COPY_SMOKE=1 "$bin"
MYTED_PHYSICAL_DELETE_SMOKE=1 "$bin"
mkdir -p "$XDG_STATE_HOME/large-isolated"
XDG_STATE_HOME="$XDG_STATE_HOME/large-isolated" MYTED_LARGE_SMOKE=1 "$bin"
XDG_STATE_HOME="$XDG_STATE_HOME/dense-isolated" MYTED_DENSE_PAGE_SMOKE=1 "$bin"
MYTED_MAPPED_EDIT_SMOKE=1 "$bin"
MYTED_PAGE_HISTORY_SMOKE=1 "$bin"
MYTED_SPARSE_EDIT_SMOKE=1 "$bin"
MYTED_LAYOUT_SMOKE=1 "$bin"
MYTED_INTERACTION_SMOKE=1 "$bin"
tab_state="$XDG_STATE_HOME/tab-life"
mkdir -m700 -p "$tab_state/runtime"
env -u DISPLAY -u WAYLAND_DISPLAY HOME="$tab_state" TMPDIR="$tab_state" XDG_RUNTIME_DIR="$tab_state/runtime" XDG_STATE_HOME="$tab_state/state" \
    XDG_CONFIG_HOME="$tab_state/config" XDG_CACHE_HOME="$tab_state/cache" XDG_DATA_HOME="$tab_state/data" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=$tab_state/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$tab_state/no-system" \
    MYTED_TAB_LIFETIME_SMOKE=1 "$bin"
MYTED_DIALOG_SCREENSHOT="$XDG_STATE_HOME/dialog.png" "$bin"
# Start with a separate checkpoint so no prior test can satisfy the patch check.
mkdir -p "$XDG_STATE_HOME/recovery"
XDG_STATE_HOME="$XDG_STATE_HOME/recovery" MYTED_CRASH_FIXTURE=1 "$bin" & pid=$!
for i in $(seq 1 100); do [ -s "$XDG_STATE_HOME/recovery/myted/session.patch" ] && break; sleep .1; done
[ -s "$XDG_STATE_HOME/recovery/myted/session.patch" ]
kill -KILL "$pid"; wait "$pid" 2>/dev/null || :; pid=
XDG_STATE_HOME="$XDG_STATE_HOME/recovery" MYTED_RECOVERY_CHECK=1 "$bin"
printf 'IPC fixture\n' > "$XDG_STATE_HOME/file.txt"
"$product" & pid=$!
for i in $(seq 1 100); do [ -S "$XDG_STATE_HOME/myted/instance.sock" ] && break; sleep .1; done
"$product" "$XDG_STATE_HOME/file.txt"
for i in $(seq 1 100); do grep -q 'IPC fixture' "$XDG_STATE_HOME/myted/session.json" 2>/dev/null && break; sleep .1; done
grep -q 'IPC fixture' "$XDG_STATE_HOME/myted/session.json"
echo 'All integration checks passed'
