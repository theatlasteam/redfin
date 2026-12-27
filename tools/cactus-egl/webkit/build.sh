#!/bin/sh
set -eu
lib=build/rootfs-base-arm64/usr/lib/aarch64-linux-gnu
inc=build/headers-arm64/usr/include
hy=build/hybris-overlay-arm64/usr/lib/aarch64-linux-gnu
out=build/cactus-egl
work=$(mktemp -d "$out/webkit.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/w"
aarch64-linux-gnu-gcc -O2 -I$inc/wpe-fdo-1.0 -I$inc/wpe-1.0 tools/cactus-egl/webkit/page.c -L$lib -Wl,--allow-shlib-undefined -l:libWPEWebKit-2.0.so.1 -l:libWPEBackend-fdo-1.0.so.1 -l:libwpe-1.0.so.1 -l:libglib-2.0.so.0 -l:libgobject-2.0.so.0 -o $work/w/page
nm -D --defined-only $lib/libEGL.so.1 $lib/libGLESv2.so.2 | awk '$3 ~ /^(egl|gl)[A-Z]/ && $3 !~ /^eglGet(Display|PlatformDisplay|ProcAddress)$/&& $3 !~ /^eglQueryString$/&& $3 !~ /^eglSwapBuffers/&& $3 != "glFlush" {print "EXPORT("$3")"}' >$work/symbols.inc
aarch64-linux-gnu-gcc -O2 -fPIC -shared -I$work tools/cactus-egl/webkit/bridge.c $hy/libhybris-common.so.1 -o $work/w/libEGL.so.1
ln -sf libEGL.so.1 $work/w/libGLESv2.so.2
aarch64-linux-gnu-gcc -shared -fPIC -O2 -I$inc/wpe-fdo-1.0 -I$inc/wpe-1.0 tools/cactus-egl/webkit/pool.c -L$lib -Wl,--allow-shlib-undefined -l:libWPEBackend-fdo-1.0.so.1 -o $work/w/pool.so
cp tools/cactus-egl/run.sh "$work/w/"
cp target/aarch64-unknown-linux-gnu/release/redfin-runtime "$work/w/ui"
tar czf "$out/wpe.tgz" -C "$work" w
