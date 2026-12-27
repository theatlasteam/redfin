#!/bin/sh
# Cactus: busybox unshare -m sh run.sh <read-only GSI mount> <probe binary>
set -eu
gsi=$1
probe=$2
test -r /vendor_fw/firmware/rgx.fw
test -x "$gsi/system/apex/com.android.runtime.debug/bin/linker64"
test -x "$probe"
# First open must see the kernel firmware search path, including in chroot.
(exec 7<>/dev/dri/renderD128)
r=$(busybox mktemp -d /tmp/egl.XXXXXX)
mkdir -p "$r/apex/com.android.runtime" "$r/tmp" "$r/data" "$r/etc"
for d in dev proc sys vendor vendor_fw system; do
  src=/$d
  case $d in vendor) src=/vendor_fw;; system) src=$gsi/system;; esac
  mkdir -p "$r/$d"
  busybox mount --bind "$src" "$r/$d"
done
busybox mount --bind "$gsi/system/apex/com.android.runtime.debug" "$r/apex/com.android.runtime"
# No Android property service: select the board HAL inside this namespace only.
busybox mount --bind /vendor_fw/lib64/hw/gralloc.mt6765.so "$r/vendor/lib64/hw/gralloc.default.so"
cp "$probe" "$r/egl"
export LD_LIBRARY_PATH=/vendor/lib64/egl:/vendor/lib64:/system/lib64/vndk-sp-29:/system/lib64/vndk-29:/system/lib64:/apex/com.android.runtime/lib64/bionic
exec busybox chroot "$r" /egl
