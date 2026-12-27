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
if [ -n "${3:-}" ]; then
  mkdir -p "$r/usr" "$r/lib" "$r/hy"
  for d in usr etc; do busybox mount --bind "/$d" "$r/$d"; done
  busybox mount --bind /usr/lib "$r/lib"
  busybox mount --bind "$3" "$r/hy"
  export HYBRIS_LD_LIBRARY_PATH=/hy:$LD_LIBRARY_PATH
  export HYBRIS_ANDROID_SDK_VERSION=29 HYBRIS_LINKER_DIR=/hy LD_LIBRARY_PATH=/hy
fi
if [ -n "${4:-}" ]; then
  mkdir -p "$r/w" "$r/run" "$r/var" "$r/data/redfin"
  busybox mount --bind "$4" "$r/w"
  for d in apps gst; do
    if [ -d "/data/redfin/$d" ]; then
      mkdir -p "$r/data/redfin/$d"
      busybox mount --bind "/data/redfin/$d" "$r/data/redfin/$d"
    fi
  done
  if [ -z "${REDFIN_OFFSCREEN:-}" ]; then
    for d in cache webkit-data; do
      mkdir -p "$r/data/redfin/$d" "/data/redfin/$d"
      busybox mount --bind "/data/redfin/$d" "$r/data/redfin/$d"
    done
  fi
  unset LIBGL_ALWAYS_SOFTWARE
  # CPU/Skia over wl_shm is the reliable default. Keep the experimental Android
  # EGL/DMA-BUF bridge and pool opt-in via REDFIN_WPE_ION=1.
  if [ "${REDFIN_WPE_ION:-}" = 1 ]; then
    export LD_LIBRARY_PATH="/w:/hy${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  fi
  export HOME=/tmp
  export GST_PLUGIN_PATH=/data/redfin/gst REDFIN_KEYBOARD=/data/redfin/apps/keyboard/input.js
fi
exec busybox chroot "$r" /egl
