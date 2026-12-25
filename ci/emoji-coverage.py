"""Report whether a font covers a list of codepoints, by parsing its cmap.

No font library is installed here, so the two tables that matter are read directly: the ordinary
cmap subtables for single codepoints, and the format 14 Unicode Variation Sequences subtable for
"this character, in emoji presentation" (U+2764 followed by U+FE0F), which is how a heart with a
variation selector is resolved.
"""

import struct
import sys

SINGLES = {
    "thumbs up U+1F44D": 0x1F44D,
    "laughing U+1F602": 0x1F602,
    "party U+1F389": 0x1F389,
    "sad U+1F622": 0x1F622,
    "thinking U+1F914": 0x1F914,
}

# The pairs that are only complete with a variation selector.
SEQUENCES = {
    "heart U+2764 U+FE0F": (0x2764, 0xFE0F),
}


def read_tables(data):
    tag = data[:4]
    if tag not in (b"\x00\x01\x00\x00", b"true", b"OTTO"):
        raise SystemExit(f"not a font file: first bytes are {tag!r}")
    num_tables = struct.unpack(">H", data[4:6])[0]
    tables = {}
    for i in range(num_tables):
        off = 12 + i * 16
        name, _checksum, offset, length = struct.unpack(">4sIII", data[off:off + 16])
        tables[name.decode("latin-1")] = (offset, length)
    return tables


def parse_cmap(data, offset):
    covered = set()
    default_uvs = {}
    non_default_uvs = {}
    _version, num = struct.unpack(">HH", data[offset:offset + 4])
    for i in range(num):
        rec = offset + 4 + i * 8
        _platform, _encoding, sub_off = struct.unpack(">HHI", data[rec:rec + 8])
        sub = offset + sub_off
        fmt = struct.unpack(">H", data[sub:sub + 2])[0]
        if fmt == 4:
            seg_x2 = struct.unpack(">H", data[sub + 6:sub + 8])[0]
            segs = seg_x2 // 2
            ends = struct.unpack(">" + "H" * segs, data[sub + 14:sub + 14 + seg_x2])
            starts_off = sub + 14 + seg_x2 + 2
            starts = struct.unpack(">" + "H" * segs, data[starts_off:starts_off + seg_x2])
            for start, end in zip(starts, ends):
                if start == 0xFFFF:
                    continue
                covered.update(range(start, end + 1))
        elif fmt == 12:
            ngroups = struct.unpack(">I", data[sub + 12:sub + 16])[0]
            for g in range(ngroups):
                goff = sub + 16 + g * 12
                start, end, _gid = struct.unpack(">III", data[goff:goff + 12])
                covered.update(range(start, end + 1))
        elif fmt == 14:
            nrec = struct.unpack(">I", data[sub + 6:sub + 10])[0]
            for r in range(nrec):
                roff = sub + 10 + r * 11
                selector = int.from_bytes(data[roff:roff + 3], "big")
                default_off = struct.unpack(">I", data[roff + 3:roff + 7])[0]
                non_default_off = struct.unpack(">I", data[roff + 7:roff + 11])[0]
                if default_off:
                    base = sub + default_off
                    count = struct.unpack(">I", data[base:base + 4])[0]
                    values = set()
                    for k in range(count):
                        off = base + 4 + k * 4
                        start = int.from_bytes(data[off:off + 3], "big")
                        extra = data[off + 3]
                        values.update(range(start, start + extra + 1))
                    default_uvs[selector] = values
                if non_default_off:
                    base = sub + non_default_off
                    count = struct.unpack(">I", data[base:base + 4])[0]
                    values = set()
                    for k in range(count):
                        off = base + 4 + k * 5
                        values.add(int.from_bytes(data[off:off + 3], "big"))
                    non_default_uvs[selector] = values
    return covered, default_uvs, non_default_uvs


def main(path):
    data = open(path, "rb").read()
    tables = read_tables(data)
    if "cmap" not in tables:
        raise SystemExit("no cmap table")
    covered, default_uvs, non_default_uvs = parse_cmap(data, tables["cmap"][0])
    print(f"{path}: {len(covered)} single codepoints in cmap")
    missing = 0
    for name, cp in SINGLES.items():
        ok = cp in covered
        missing += 0 if ok else 1
        print(f"  {name}: {'glyph' if ok else 'MISSING'}")
    for name, (base, selector) in SEQUENCES.items():
        # Either the variation-sequence table names this pair, or the selector is absent and the
        # font has only the text presentation.
        has_uvs = bool(default_uvs.get(selector)) or bool(non_default_uvs.get(selector))
        listed = base in default_uvs.get(selector, set()) or base in non_default_uvs.get(selector, set())
        if has_uvs:
            ok = listed
            where = "variation sequence" if listed else "absent from the UVS table"
        else:
            ok = base in covered
            where = "base glyph, no UVS table in this font"
        missing += 0 if ok else 1
        print(f"  {name}: {'covered' if ok else 'MISSING'} ({where})")
    print("missing:", missing)


if __name__ == "__main__":
    main(sys.argv[1])
