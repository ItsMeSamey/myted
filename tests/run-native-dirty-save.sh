#!/bin/bash
set -euo pipefail
q=$(cd -- "$(dirname -- "$0")" && pwd)
if (( $# != 9 ));then
    echo "Usage: $0 empty-owned-dir exact-myted exact-mywm weston-prefix private-etc-prefix myfm-tests old|fixed normal|mapped mywm-sha256" >&2
    exit 2
fi
work=$(realpath "$1");app=$(realpath "$2");wm=$(realpath "$3");w=$(realpath "$4");e=$(realpath "$5");f=$(realpath "$6");mode=$7;kind=$8;wmsha=$9
[[ "$mode" == old || "$mode" == fixed ]]; [[ "$kind" == normal || "$kind" == mapped ]]
[[ -d "$work" && -z $(ls -A "$work") && $(stat -c %a "$work") == 700 && $(stat -c %u "$work") == "$(id -u)" ]]
for bin in "$app" "$wm" "$w/bin/weston";do test -x "$bin";done
for etc_file in passwd group nsswitch.conf machine-id;do test -f "$e/$etc_file";done
[ "$(sha256sum "$w/bin/weston" | cut -d' ' -f1)" = ee07c1a47c7e10fbb4d35ed1b64e0d4882feddb0f292271a026b376675b13331 ]
[ "$(sha256sum "$wm"|cut -d' ' -f1)" = "$wmsha" ]
[ "$(sha256sum "$f/native_myfm_dnd.py"|cut -d' ' -f1)" = 401fefa84391d34095534d1513d4518611e3ed5fc0c2e53e8a5571818eb63423 ]
[ "$(sha256sum "$f/private_document_portal.py"|cut -d' ' -f1)" = 0e92cf04da858b74234bd614010b81bde13c2f407c0570bcb8b8a48b8161f93f ]
[ "$(sha256sum "$f/qa_bundle.py"|cut -d' ' -f1)" = 64de64216798449af293d64b2770b3533b3837cc6fd8a2b006b7b8c17be7e52d ]
[[ "$mode" != old || "$(sha256sum "$app"|cut -d' ' -f1)" = 3fc11d79ae5bd984fd3764c600c577ca224e5043f664a6990db41b7a0568bade ]]
timeout --signal=TERM --kill-after=5s 70s bwrap --unshare-all --cap-drop ALL --die-with-parent --new-session --clearenv --ro-bind /usr /usr \
 --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --dir /etc \
 --ro-bind /etc/fonts /etc/fonts --ro-bind "$e/passwd" /etc/passwd --ro-bind "$e/group" /etc/group \
 --ro-bind "$e/nsswitch.conf" /etc/nsswitch.conf --ro-bind "$e/machine-id" /etc/machine-id \
 --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --dir /source --dir /inputs \
 --ro-bind "$f" /source/myfm-tests --ro-bind "$q/native_dirty_save.py" /source/test.py \
 --ro-bind "$app" /inputs/myted --ro-bind "$wm" /inputs/mywm --ro-bind "$w" /weston \
 --bind "$work" /fixture --chdir /fixture --setenv PATH /usr/bin --setenv HOME /fixture --setenv LC_ALL C.UTF-8 \
 /usr/bin/python3 -B /source/test.py --root /fixture --myted /inputs/myted --wm /inputs/mywm --weston /weston --mode "$mode" --kind "$kind" \
 --parent-pid "$(readlink /proc/self/ns/pid)" --parent-mnt "$(readlink /proc/self/ns/mnt)" --parent-net "$(readlink /proc/self/ns/net)"
