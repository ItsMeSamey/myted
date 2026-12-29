#!/bin/sh
# Network integration test. Keep downloads separate from the user's parsers.
set -eu
cd "$(dirname "$0")/.."
mkdir -p .tmp
export XDG_DATA_HOME="$(mktemp -d "$PWD/.tmp/grammar.XXXXXX")"
trap 'rm -rf "$XDG_DATA_HOME"' EXIT
export XDG_STATE_HOME="$XDG_DATA_HOME/state" TMPDIR="$XDG_DATA_HOME"
dir="$XDG_DATA_HOME/myted/grammars"
cargo build --release --offline --locked --no-default-features --bin myted
target/release/myted grammars json
sha256sum "$dir/json.so" "$dir/json.scm" > "$XDG_DATA_HOME/before"
if CC=false target/release/myted grammars json 2>"$XDG_DATA_HOME/error"; then exit 1; fi
grep -q 'exit status' "$XDG_DATA_HOME/error"
sha256sum -c "$XDG_DATA_HOME/before"
cargo test --offline syntax::tests
