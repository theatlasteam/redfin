#!/bin/sh
# From the repo root: sh tools/lavender-gpu/stage.sh build/lavender-root
# Use the resulting tree as --rootfs-base for lavender only.
set -eu
out=${1:?destination rootfs}
base=build/rootfs-arm64
archive=build/lavender-prebuilt/mesa.tar.gz
release=27.0.0-devel-20261129-r2
mkdir -p build/lavender-prebuilt "$out"
if [ ! -e "$archive" ]; then
    curl -fL "https://github.com/lfdevs/mesa-for-android-container/releases/download/mesa-$release/mesa-for-android-container_${release}_debian_trixie_arm64.tar.gz" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
echo "1ac857cee1c491689f24b6cba77ac13cd255e26dc082e666e66b806c13192e44  $archive" | sha256sum -c -
cp -a "$base/." "$out/"
gpu=$out/usr/lib/redfin/freedreno
mkdir -p "$gpu"
lib=usr/lib/aarch64-linux-gnu
for so in libgallium-27.0.0-devel.so libEGL_mesa.so.0.0.0; do
    tar -xOf "$archive" "./$lib/$so" > "$gpu/$so"
done
ln -sf libEGL_mesa.so.0.0.0 "$gpu/libEGL_mesa.so.0"
# Give the private GLVND copy a distinct SONAME so libepoxy finds the
# Wayland bridge first. Both names have the same length.
python3 - "$base/$lib/libEGL.so.1" "$gpu/libRF1.so.1" <<'PY'
from pathlib import Path
import sys
data = Path(sys.argv[1]).read_bytes()
assert data.count(b'libEGL.so.1\0') == 1
Path(sys.argv[2]).write_bytes(data.replace(b'libEGL.so.1\0', b'libRF1.so.1\0'))
PY
aarch64-linux-gnu-gcc -shared -fPIC -O2 -Ibuild/headers-arm64/usr/include \
    tools/lavender-gpu/bridge.c -L"$base/$lib" -Wl,--no-as-needed "$gpu/libRF1.so.1" \
    -l:libGLESv2.so.2 -l:libwayland-client.so.0 -ldl -o "$gpu/libEGL.so.1"
aarch64-linux-gnu-gcc -O2 tools/lavender-gpu/probe.c -Ibuild/headers-arm64/usr/include \
    -L"$base/$lib" -Wl,-rpath-link,"$base/$lib" -l:libEGL.so.1 -l:libGLESv2.so.2 -l:libGLdispatch.so.0 -o "$gpu/probe"
install -m755 tools/lavender-gpu/runtime.sh "$gpu/runtime"
