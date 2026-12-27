#!/bin/sh
# Build the standalone glibc test with the same GSI as the installed Bionic worker.
set -eu
src=tools/cactus-egl
base=build/cactus-egl
hy=build/hybris-overlay-arm64/usr/lib/aarch64-linux-gnu
image=build/hybris-cache/gsi-extract/var/lib/lxc/android/android-rootfs.img
vendor=${1:?Pass a private directory with copies of the listed vendor libraries}
work=$(mktemp -d "$base/hybris.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/hy"
tar xzf "$base/worker.tgz" -C "$work" system
python3 "$src/expand-relr.py" "$work" "$vendor" "$work/hy"
cp -L "$hy/libhybris-common.so.1" "$hy/libhybris/linker/o.so" "$work/hy/"
/usr/sbin/debugfs -R "dump /system/lib64/ld-android.so $work/hy/ld-android.so" "$image"
test -s "$work/hy/ld-android.so"
aarch64-linux-gnu-gcc -O2 -DREDFIN_PRESENT -DREDFIN_HYBRIS -c "$src/probe.c" -o "$work/probe.o"
rustc -O --edition 2024 --target aarch64-unknown-linux-gnu -C linker=aarch64-linux-gnu-gcc \
  -C link-arg="$work/probe.o" -C link-arg="$work/hy/libhybris-common.so.1" \
  -C link-arg=-Wl,--allow-shlib-undefined "$src/hybris.rs" -o "$work/hy/test"
cp "$src/run.sh" "$work/hy/"
tar czf "$base/hybris-test.tgz" -C "$work" hy
