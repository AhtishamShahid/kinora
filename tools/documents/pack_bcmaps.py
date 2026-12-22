"""Packs pdf.js' Adobe CMaps (packed .bcmap files) into one LZMA blob.

Usage: python3 tools/documents/pack_bcmaps.py <pdfjs cmaps dir> crates/presenton-server/src/documents/data/bcmaps.lzma

Uncompressed layout: u16 BE count, then per CMap (sorted by name) u8 name
length, name, u32 BE data length; then the .bcmap bytes in the same order.
"""
import lzma
import pathlib
import struct
import sys

src = pathlib.Path(sys.argv[1])
files = sorted(src.glob("*.bcmap"), key=lambda p: p.stem.encode())
index = bytearray(struct.pack(">H", len(files)))
body = bytearray()
for f in files:
    name = f.stem.encode()
    data = f.read_bytes()
    index += bytes([len(name)]) + name + struct.pack(">I", len(data))
    body += data
raw = bytes(index + body)
filters = [{"id": lzma.FILTER_LZMA1, "preset": 9 | lzma.PRESET_EXTREME, "dict_size": 1 << 21}]
out = lzma.compress(raw, format=lzma.FORMAT_ALONE, filters=filters)
pathlib.Path(sys.argv[2]).write_bytes(out)
print(f"{len(files)} cmaps, {len(raw)} bytes raw, {len(out)} bytes packed", file=sys.stderr)
