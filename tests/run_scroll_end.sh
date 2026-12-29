#!/bin/sh
# Run only the already-built synthetic scroll-end fixture, privately.
set -eu
bin=$(realpath -- "${1:?provide built MyTed QA executable}")
grep -aFq 'MYTED_SCROLL_END_SMOKE' "$bin"
cd "$(dirname "$0")/.."
pin=$(python3 -I -B scripts/run_native_test_env.py --pin)
digest=${pin#* }
helper=${SMALLTHINGZ_UI_TEST_HELPER:-"$PWD/smallthingz-native-test-env-$digest.py"}
helper=$(realpath -- "$helper")
mkdir -p target
tmp=$(mktemp -d "$PWD/target/scroll-end.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
# The helper is not a sandbox; keep independent namespace and timeout
# controls, and mount only the approved runtime sources read-only.
timeout --kill-after=5s 90s bwrap --unshare-all --die-with-parent --new-session \
  --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/bin /sbin --symlink usr/lib /lib --symlink usr/lib /lib64 \
  --dev /dev --proc /proc --dir /etc --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/fonts /etc/fonts \
  --ro-bind "$bin" /product/myted --ro-bind "$helper" /inputs/native_test_env.py \
  --ro-bind "$PWD/scripts/run_native_test_env.py" /approved/scripts/run_native_test_env.py \
  --ro-bind "$PWD/scripts/stage_ui_bootstrap.py" /approved/scripts/stage_ui_bootstrap.py \
  --ro-bind "$PWD/ui.test.lock" /approved/ui.test.lock --bind "$tmp" /private \
  --chdir /private --clearenv --setenv PATH /usr/bin --setenv SMALLTHINGZ_UI_TEST_HELPER /inputs/native_test_env.py \
  /usr/bin/python3 -I -B /approved/scripts/run_native_test_env.py --root /private \
  --profile offscreen --flag MYTED_SCROLL_END_SMOKE -- /product/myted
