#!/bin/bash
set -euo pipefail
if (( $# != 3 )); then echo 'Usage: run-focused-qt.sh exact-myted-qa private-etc-dir empty-owned-workdir' >&2; exit 2; fi
app=$(realpath "$1"); etc=$(realpath "$2"); work=$(realpath "$3")
test -x "$app"
grep -aFq 'MYTED_SEARCH_OWNERSHIP_SMOKE' "$app"
for f in passwd group nsswitch.conf machine-id; do test -f "$etc/$f"; done
[[ -d "$work" && "$(stat -c %u "$work")" == "$(id -u)" && "$(stat -c %a "$work")" == 700 && -z "$(ls -A "$work")" ]]
sha256sum "$app" > "$work/actual-app.sha256"
run(){
    local mode=$1 scale=$2 fixture="$work/${1}-${2}"
    mkdir -m700 "$fixture" "$fixture/home" "$fixture/runtime" "$fixture/config" "$fixture/cache" "$fixture/data" "$fixture/state" "$fixture/tmp"
    timeout --signal=TERM --kill-after=5s 120s bwrap --unshare-all --cap-drop ALL --die-with-parent --new-session --clearenv \
      --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --dir /etc \
      --ro-bind /etc/fonts /etc/fonts --ro-bind "$etc/passwd" /etc/passwd --ro-bind "$etc/group" /etc/group \
      --ro-bind "$etc/nsswitch.conf" /etc/nsswitch.conf --ro-bind "$etc/machine-id" /etc/machine-id \
      --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --dir /inputs \
      --ro-bind "$app" /inputs/myted --bind "$fixture" /fixture --chdir /fixture \
      --setenv PATH /usr/bin --setenv HOME /fixture/home --setenv TMPDIR /fixture/tmp --setenv LC_ALL C.UTF-8 \
      --setenv XDG_RUNTIME_DIR /fixture/runtime --setenv XDG_STATE_HOME /fixture/state --setenv XDG_CONFIG_HOME /fixture/config \
      --setenv XDG_CACHE_HOME /fixture/cache --setenv XDG_DATA_HOME /fixture/data \
      --setenv DBUS_SESSION_BUS_ADDRESS unix:path=/fixture/no-bus --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/fixture/no-system \
      --setenv QT_QPA_PLATFORM offscreen --setenv QT_STYLE_OVERRIDE breeze --setenv QT_SCALE_FACTOR "$scale" \
      --setenv "MYTED_$mode" 1 /inputs/myted > "$fixture/smoke.log" 2>&1
    printf '%s scale%s PASS\n' "$mode" "$scale"
}
run SEARCH_OWNERSHIP_SMOKE 1
run LARGE_SMOKE 1
run THEME_VISIBILITY_SMOKE 1
run MENU_NAVIGATION_SMOKE 1
run SLIM_STYLE_SMOKE 1
run SLIM_STYLE_SMOKE 2
run LAYOUT_EDGE_SMOKE 1
run LAYOUT_EDGE_SMOKE 2
sha256sum --strict -c "$work/actual-app.sha256"
