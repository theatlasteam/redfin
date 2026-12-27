"""Expand Android 10 RELR for the Oreo libhybris linker, on private ELF copies only.

This is specific to the Cactus AArch64 GSI and vendor libraries. It preserves
Android packed APS2 relocations and adds a separate standard RELA table.
"""

from pathlib import Path
from struct import unpack_from as read, pack_into, pack
import sys

root, vendor, out = map(Path, sys.argv[1:])
if not out.is_dir() or any(out.iterdir()):
    raise ValueError("Use an empty output directory")
inputs = []
for path in Path("tools/cactus-egl/libraries.txt").read_text().splitlines():
    f = root / path[1:]
    if f.is_symlink():
        f = root / f"system/apex/com.android.runtime.debug/lib64/bionic/{f.name}"
    inputs.append(f)
inputs.extend(
    vendor / name
    for name in Path("tools/cactus-egl/hybris-vendor.txt").read_text().splitlines()
)
for f in inputs:
    if (
        f.read_bytes()[:6] != b"\x7fELF\x02\x01"
        or read("<H", f.read_bytes(), 18)[0] != 183
    ):
        raise ValueError(f)
    b = bytearray(f.read_bytes())
    ph = read("<Q", b, 32)[0]
    n = read("<H", b, 56)[0]
    p = {i: read("<II6Q", b, i) for i in range(ph, ph + 56 * n, 56)}
    loads = [v for v in p.values() if v[0] == 1]
    dyn = next(v for v in p.values() if v[0] == 2)
    tags = {read("<Q", b, i)[0]: i + 8 for i in range(dyn[2], dyn[2] + dyn[5], 16)}
    if 0x6FFFE000 not in tags:
        continue

    def val(tag):
        return read("<Q", b, tags[tag])[0]

    def offset(a):
        return next(v[2] + a - v[3] for v in loads if v[3] <= a < v[3] + v[5])

    if 7 in tags:
        raise ValueError(f"{f}: existing RELA table")
    addr = offset(val(0x6FFFE000))
    rel = []
    for i in range(addr, addr + val(0x6FFFE001), 8):
        word = read("<Q", b, i)[0]
        if word & 1:
            rel.extend(base + 8 * j for j in range(63) if word & (2 << j))
            base += 504
        else:
            rel.append(word)
            base = word + 8
    data = b"".join(pack("<QQQ", a, 1027, read("<Q", b, offset(a))[0]) for a in rel)
    # Reuse the NOTE header slot for an aligned read-only LOAD, leaving original bytes intact.
    note = next(i for i, v in p.items() if v[0] == 4)
    va = (max(v[3] + v[6] for v in loads) + 4095) & ~4095
    b.extend(bytes(-len(b) % 4096))
    pack_into("<II6Q", b, note, 1, 4, len(b), va, va, len(data), len(data), 4096)
    for tag, k, v in [
        (0x6FFFE000, 7, va),
        (0x6FFFE001, 8, len(data)),
        (0x6FFFE003, 9, 24),
    ]:
        pack_into("<QQ", b, tags[tag] - 8, k, v)
    (out / f.name).write_bytes(b + data)
