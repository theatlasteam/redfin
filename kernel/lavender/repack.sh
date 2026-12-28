#!/usr/bin/env bash
# Add /init.redfin (real Redfin init) to a Redfin boot.img ramdisk and repack.
# usage: repack2.sh <boot.img> <init.bin> <out.img>
set -euo pipefail
boot="$1"; initbin="$2"; out="$3"
work="$(mktemp -d /tmp/repack.XXXXXX)"

python3 - "$boot" "$work" <<'EOF'
import struct, sys
d = open(sys.argv[1], "rb").read()
work = sys.argv[2]
ksz = struct.unpack_from("<I", d, 8)[0]
rsz = struct.unpack_from("<I", d, 16)[0]
page = struct.unpack_from("<I", d, 36)[0]
off = page + ((ksz + page - 1) // page) * page
open(work + "/kernel.bin", "wb").write(d[page:page + ksz])
open(work + "/ramdisk.gz", "wb").write(d[off:off + rsz])
open(work + "/header.bin", "wb").write(d[:page])
open(work + "/meta.txt", "w").write(f"{page}\n{len(d)}\n")
EOF

mkdir -p "$work/rd"
gzip -dc "$work/ramdisk.gz" > "$work/rd.cpio"
( cd "$work/rd" && cpio -idmu --no-absolute-filenames < "$work/rd.cpio" )

cp "$initbin" "$work/rd/init.redfin"
chmod 0755 "$work/rd/init.redfin"

( cd "$work/rd" && find . -mindepth 1 | sed 's|^\./||' | cpio -o -H newc --owner=+0:+0 2>/dev/null ) | gzip -9 -n > "$work/ramdisk-new.gz"

python3 - "$work" "$out" <<'EOF'
import struct, sys
work, out = sys.argv[1], sys.argv[2]
page = int(open(work + "/meta.txt").read().splitlines()[0])
hdr = bytearray(open(work + "/header.bin", "rb").read())
kernel = open(work + "/kernel.bin", "rb").read()
ramdisk = open(work + "/ramdisk-new.gz", "rb").read()
struct.pack_into("<I", hdr, 16, len(ramdisk))
def pad(b):
    return b + b"\0" * ((page - len(b) % page) % page)
open(out, "wb").write(bytes(hdr) + pad(kernel) + pad(ramdisk))
print(f"kernel={len(kernel)} ramdisk={len(ramdisk)} out={page + len(pad(kernel)) + len(pad(ramdisk))}")
EOF

echo "--- ramdisk contents:"
( cd "$work/rd" && ls -la )
rm -rf "$work"
