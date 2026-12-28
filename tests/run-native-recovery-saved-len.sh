#!/bin/bash
# The exact existing MyWM Desktop harness from MyFM is reused; no live UI.
set -euo pipefail
p=$(cd -- "$(dirname -- "$0")" && pwd)
if (( $# != 7 ));then
    echo "Usage: $0 empty-owned-dir exact-myted exact-mywm weston-prefix private-etc-prefix myfm-tests old|fixed" >&2
    exit 2
fi
work=$(realpath "$1");app=$(realpath "$2");wm=$(realpath "$3");weston=$(realpath "$4");etc=$(realpath "$5");myfmtests=$(realpath "$6");mode=$7
[[ "$mode" == old || "$mode" == fixed ]]
for bin in "$app" "$wm" "$weston/bin/weston";do test -x "$bin";done
for f in passwd group nsswitch.conf machine-id;do test -f "$etc/$f";done
[[ -d "$work" && $(stat -c %a "$work") == 700 && $(stat -c %u "$work") == "$(id -u)" && -z $(ls -A "$work") ]]
# Existing runner and dependency are always read-only in the namespace.
test "$(sha256sum "$myfmtests/native_myfm_dnd.py" | cut -d' ' -f1)" = 673f5844c4c247dd0244c85f7554366f9e251ea167985035c1df34a52459cca9
test "$(sha256sum "$myfmtests/private_document_portal.py" | cut -d' ' -f1)" = 0e92cf04da858b74234bd614010b81bde13c2f407c0570bcb8b8a48b8161f93f
bwrap --unshare-all --cap-drop ALL --die-with-parent --new-session --clearenv --ro-bind /usr /usr \
 --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --dir /etc \
 --ro-bind /etc/fonts /etc/fonts --ro-bind "$etc/passwd" /etc/passwd --ro-bind "$etc/group" /etc/group \
 --ro-bind "$etc/nsswitch.conf" /etc/nsswitch.conf --ro-bind "$etc/machine-id" /etc/machine-id \
 --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --dir /source --dir /inputs \
 --ro-bind "$myfmtests" /source/myfm-tests --ro-bind "$p/native_recovery_saved_len.py" /source/test.py \
 --ro-bind "$app" /inputs/myted --ro-bind "$wm" /inputs/mywm --ro-bind "$weston" /weston \
 --bind "$work" /fixture --chdir /fixture --setenv PATH /usr/bin --setenv HOME /fixture --setenv LC_ALL C.UTF-8 \
 /usr/bin/python3 -B /source/test.py --root /fixture --myted /inputs/myted --wm /inputs/mywm --weston /weston --mode "$mode" \
 --parent-pid "$(readlink /proc/self/ns/pid)" --parent-mnt "$(readlink /proc/self/ns/mnt)" --parent-net "$(readlink /proc/self/ns/net)"
