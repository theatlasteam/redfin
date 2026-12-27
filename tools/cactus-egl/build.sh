#!/bin/sh
# Run from the workspace root. Use the same Android runtime as the device probe.
set -eu
image=${1:-build/hybris-cache/gsi-extract/var/lib/lxc/android/android-rootfs.img}
out=build/cactus-egl
mkdir -p "$out"
for lib in libc libdl; do
  /usr/sbin/debugfs -R "dump /system/apex/com.android.runtime.debug/lib64/bionic/$lib.so $out/$lib.so" "$image"
done
aarch64-linux-gnu-gcc -nostdlib -fPIE -pie -fno-stack-protector \
  -Wl,--dynamic-linker=/apex/com.android.runtime/bin/linker64 -Wl,--allow-shlib-undefined \
  -o "$out/egl" tools/cactus-egl/probe.c -L"$out" -ldl -lc
aarch64-linux-gnu-gcc -nostdlib -fPIE -pie -fno-stack-protector -DREDFIN_PRESENT \
  -Wl,--dynamic-linker=/apex/com.android.runtime/bin/linker64 -Wl,--allow-shlib-undefined \
  -o "$out/present" tools/cactus-egl/probe.c -L"$out" -ldl -lc

# Package just the runtime libraries used on Cactus, never the whole GSI.
root=$(mktemp -d "$out/worker.XXXXXX")
apex=/system/apex/com.android.runtime.debug
extract() {
  mkdir -p "$root$(dirname "$1")"
  /usr/sbin/debugfs -R "dump $1 $root$1" "$image"
  test -s "$root$1"
}
extract "$apex/bin/linker64"
chmod 755 "$root$apex/bin/linker64"
while read -r path; do
  case $path in
    /system/lib64/libc.so|/system/lib64/libdl.so|/system/lib64/libm.so)
      extract "$apex/lib64/bionic/${path##*/}"
      mkdir -p "$root/system/lib64"
      ln -s "/apex/com.android.runtime/lib64/bionic/${path##*/}" "$root$path";;
    /system/lib64/*) extract "$path";;
    *) exit 1;;
  esac
done <tools/cactus-egl/libraries.txt
ln -s /vendor "$root/system/vendor"
cp "$out/present" tools/cactus-egl/run.sh "$root/"
tar czf "$out/worker.tgz" -C "$root" system present run.sh
rm -rf "$root"
