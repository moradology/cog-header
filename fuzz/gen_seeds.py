#!/usr/bin/env python3
"""Regenerate fuzz seeds in fuzz/seeds/<target>/: Classic and BigTIFF, both byte orders,
plus nested SubIFDs (a GTG-style tree) and a shared GDAL_METADATA payload.

Run from anywhere: python3 fuzz/gen_seeds.py
"""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
SHORT, LONG, ASCII, LONG8, IFD, IFD8 = 3, 4, 2, 16, 13, 18
SCALAR = {SHORT: "H", LONG: "I", IFD: "I", LONG8: "Q", IFD8: "Q"}


class Tiff:
    def __init__(self, bo, big):
        self.e = "<" if bo == "II" else ">"
        self.big = big
        self.buf = bytearray(bo.encode())
        if big:
            self.buf += struct.pack(self.e + "HHHQ", 43, 8, 0, 0)
        else:
            self.buf += struct.pack(self.e + "HI", 42, 0)

    def put(self, data):
        off = len(self.buf)
        self.buf += data
        if len(self.buf) % 2:
            self.buf += b"\0"
        return off

    def ifd(self, entries):
        """entries: (tag, type, count, value-or-offset). Returns (offset, next-pointer pos)."""
        e = self.e
        off = len(self.buf)
        field = 8 if self.big else 4
        self.buf += struct.pack(e + ("Q" if self.big else "H"), len(entries))
        for tag, ty, count, val in sorted(entries):
            if count == 1 and ty in SCALAR:
                # Inline scalar, left-justified in the value field.
                raw = struct.pack(e + SCALAR[ty], val).ljust(field, b"\0")
            else:
                raw = struct.pack(e + ("Q" if self.big else "I"), val)
            self.buf += struct.pack(e + ("HHQ" if self.big else "HHI"), tag, ty, count) + raw
        nxt = len(self.buf)
        self.buf += struct.pack(e + ("Q" if self.big else "I"), 0)
        return off, nxt

    def set_ptr(self, pos, val):
        fmt = self.e + ("Q" if self.big else "I")
        struct.pack_into(fmt, self.buf, pos, val)

    def set_first(self, val):
        self.set_ptr(8 if self.big else 4, val)


def image_entries(t, w, h, tile, data_off, extra=()):
    across, down = -(-w // tile), -(-h // tile)
    n = across * down
    tile_bytes = tile * tile
    offs = t.put(struct.pack(t.e + "I" * n, *[data_off] * n)) if n > 1 else data_off
    counts = t.put(struct.pack(t.e + "I" * n, *[tile_bytes] * n)) if n > 1 else tile_bytes
    return [
        (256, SHORT, 1, w),
        (257, SHORT, 1, h),
        (258, SHORT, 1, 8),
        (259, SHORT, 1, 1),
        (262, SHORT, 1, 1),
        (322, SHORT, 1, tile),
        (323, SHORT, 1, tile),
        (324, LONG, n, offs),
        (325, LONG, n, counts),
        *extra,
    ]


def simple(bo, big, overviews=True):
    t = Tiff(bo, big)
    data = t.put(b"\0" * 256)
    meta = b'<GDALMetadata><Item name="SCALE" sample="0">2</Item></GDALMetadata>\0'
    meta_off = t.put(meta)
    full, nxt = t.ifd(image_entries(t, 32, 32, 16, data, [(42112, ASCII, len(meta), meta_off)]))
    t.set_first(full)
    if overviews:
        ov, _ = t.ifd(image_entries(t, 16, 16, 16, data, [(254, LONG, 1, 1)]))
        t.set_ptr(nxt, ov)
    return bytes(t.buf)


def nested(bo, big):
    """Grid A (SubIFDs -> B, C; B SubIFDs -> D), then chained sibling E."""
    t = Tiff(bo, big)
    data = t.put(b"\0" * 256)
    sub_ty = IFD8 if big else IFD
    fmt = "Q" if big else "I"

    d, _ = t.ifd(image_entries(t, 16, 16, 16, data))
    b, _ = t.ifd(image_entries(t, 16, 16, 16, data, [(330, sub_ty, 1, d)]))
    c, _ = t.ifd(image_entries(t, 16, 16, 16, data))
    bc = t.put(struct.pack(t.e + fmt * 2, b, c))
    a, a_next = t.ifd(image_entries(t, 32, 32, 16, data, [(330, sub_ty, 2, bc)]))
    e, _ = t.ifd(image_entries(t, 16, 16, 16, data))
    t.set_ptr(a_next, e)
    t.set_first(a)
    return bytes(t.buf)


# Fixed-size control prefix the fuzz targets strip (by hand, not via Arbitrary) before the TIFF.
PREFIX_LEN = {"grid_ifd_graph": 3, "sparse_equivalence": 17}


def write(target, name, prefix, body):
    assert len(prefix) == PREFIX_LEN[target], f"{target}: prefix is {len(prefix)} bytes"
    assert body[:2] in (b"II", b"MM"), "seed body must start with the TIFF byte-order mark"
    d = os.path.join(HERE, "seeds", target)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, name), "wb") as f:
        f.write(prefix + body)


def main():
    for bo in ("II", "MM"):
        for big in (False, True):
            kind = f"{'bigtiff' if big else 'classic'}_{bo.lower()}"
            for name, body in ((f"{kind}_cog", simple(bo, big)), (f"{kind}_subifds", nested(bo, big))):
                # grid_ifd_graph: max_grid_ifds (u8), budget (u16), then the file.
                write("grid_ifd_graph", name, bytes([16]) + struct.pack("<H", 4096), body)
                # sparse_equivalence: n_ranges (u8), 4 x (start u16, len u16), then the file.
                ranges = struct.pack("<8H", 0, 16, 0, 0, 0, 0, 0, 0)
                write("sparse_equivalence", name, bytes([1]) + ranges, body)
                write("sparse_equivalence", name + "_cold", bytes([0]) + ranges, body)


if __name__ == "__main__":
    main()
