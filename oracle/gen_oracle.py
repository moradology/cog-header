#!/usr/bin/env python3
"""Differential oracle fixture generator for cog-header (issue #4).

Builds small TIFF/COG fixtures, then asks two independent references what they contain:

* GDAL GTiff (via the rasterio wheel, which bundles GDAL + libtiff) with
  GEOREF_SOURCES=INTERNAL: transforms, nodata, bands, scale/offset, masks, overviews, and
  libtiff's raw strip/tile offset + byte-count tags (`BLOCK_OFFSET_x_y` / `BLOCK_SIZE_x_y`).
* tifffile: an independent IFD traversal (byte order, variant, every IFD's size, block layout,
  compression, offsets and byte counts, SubIFD tree).

Where both references see the same thing they are cross-checked here; any disagreement between
them aborts the run (the oracle itself is then suspect). The result is one `<name>.tif` and
one `<name>.expect` (`key<TAB>value` lines) per fixture, consumed by `tests/oracle.rs`.

Run (pinned versions live in oracle/run.sh):  gen_oracle.py OUT_DIR
"""

import os
import struct
import sys

os.environ["GEOREF_SOURCES"] = "INTERNAL"
os.environ["GDAL_TIFF_INTERNAL_MASK"] = "YES"

import numpy as np  # noqa: E402
import rasterio  # noqa: E402
import rasterio.shutil  # noqa: E402
import rasterio.windows  # noqa: E402
import tifffile  # noqa: E402
from rasterio.crs import CRS  # noqa: E402
from rasterio.enums import Resampling  # noqa: E402
from rasterio.transform import Affine  # noqa: E402

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
RNG = np.random.default_rng(1234)

SAMPLE = {
    "uint8": "uint8", "int8": "int8", "uint16": "uint16", "int16": "int16",
    "uint32": "uint32", "int32": "int32", "float32": "float32", "float64": "float64",
}


# --------------------------------------------------------------------------------------
# Raw TIFF writer: full control of byte order, Classic/BigTIFF, tiling, sparse blocks and
# nested SubIFDs (what GDAL/tifffile will not emit).
# --------------------------------------------------------------------------------------
T_ASCII, T_SHORT, T_LONG, T_DOUBLE, T_LONG8 = 2, 3, 4, 12, 16
TSIZE = {T_ASCII: 1, T_SHORT: 2, T_LONG: 4, T_DOUBLE: 8, T_LONG8: 8}
TCODE = {T_ASCII: "s", T_SHORT: "H", T_LONG: "I", T_DOUBLE: "d", T_LONG8: "Q"}


class Raw:
    def __init__(self, big, bo):
        self.big, self.bo = big, bo  # bo: '<' or '>'
        self.buf = bytearray(b"II" if bo == "<" else b"MM")
        if big:
            self.buf += struct.pack(bo + "HHH", 43, 8, 0) + b"\0" * 8
        else:
            self.buf += struct.pack(bo + "H", 42) + b"\0" * 4

    def alloc(self, data):
        if len(self.buf) % 2:
            self.buf += b"\0"
        off = len(self.buf)
        self.buf += data
        return off

    def pack(self, ty, vals):
        if ty == T_ASCII:
            return vals.encode() + b"\0"
        return struct.pack(self.bo + TCODE[ty] * len(vals), *vals)

    def write_ifd(self, entries):
        """entries: list of (tag, type, values). Returns (ifd_offset, next_ptr_pos)."""
        limit = 8 if self.big else 4
        rows = []
        for tag, ty, vals in sorted(entries, key=lambda e: e[0]):
            raw = self.pack(ty, vals)
            count = len(raw) if ty == T_ASCII else len(vals)
            if len(raw) <= limit:
                payload = raw.ljust(limit, b"\0")
            else:
                off = self.alloc(raw)
                payload = struct.pack(self.bo + ("Q" if self.big else "I"), off)
            rows.append((tag, ty, count, payload))
        if self.big:
            body = struct.pack(self.bo + "Q", len(rows))
            for tag, ty, count, payload in rows:
                body += struct.pack(self.bo + "HHQ", tag, ty, count) + payload
            nxt = len(body)
            body += b"\0" * 8
        else:
            body = struct.pack(self.bo + "H", len(rows))
            for tag, ty, count, payload in rows:
                body += struct.pack(self.bo + "HHI", tag, ty, count) + payload
            nxt = len(body)
            body += b"\0" * 4
        off = self.alloc(body)
        return off, off + nxt

    def patch(self, pos, value):
        self.buf[pos:pos + (8 if self.big else 4)] = struct.pack(
            self.bo + ("Q" if self.big else "I"), value
        )

    def image(self, w, h, tile, geo, sparse=(), children=(), extra=(), nodata=None):
        """Write one 8-bit grayscale tiled image (+ SubIFD children first). Returns
        (ifd_offset, next_ptr_pos, info) where info describes it for the oracle."""
        tw = th = tile
        across, down = -(-w // tw), -(-h // th)
        offs, cnts = [], []
        for i in range(across * down):
            if i in sparse:
                offs.append(0)
                cnts.append(0)
            else:
                data = bytes([(i * 7 + 1) & 0xFF]) * (tw * th)
                offs.append(self.alloc(data))
                cnts.append(len(data))
        sub_infos, sub_offs = [], []
        for ch in children:
            o, _, inf = self.image(**ch)
            sub_offs.append(o)
            sub_infos.append(inf)
        ty = T_LONG8 if self.big else T_LONG
        e = [
            (256, T_LONG, [w]), (257, T_LONG, [h]), (258, T_SHORT, [8]),
            (259, T_SHORT, [1]), (262, T_SHORT, [1]), (277, T_SHORT, [1]),
            (322, T_LONG, [tw]), (323, T_LONG, [th]),
            (324, ty, offs), (325, ty, cnts), (339, T_SHORT, [1]),
        ]
        if sub_offs:
            e.append((330, ty, sub_offs))
        e += list(extra)
        e += geo.entries()
        if nodata is not None:
            e.append((42113, T_ASCII, nodata))
        ifd, nxt = self.write_ifd(e)
        info = dict(w=w, h=h, tile=tile, offs=offs, cnts=cnts, geo=geo, children=sub_infos,
                    ifd=ifd)
        return ifd, nxt, info

    def finish(self, path, tops):
        """tops: list of (ifd_offset, next_ptr_pos); chains them and sets the first IFD."""
        for (_, nxt), (nxt_off, _) in zip(tops, tops[1:]):
            self.patch(nxt, nxt_off)
        self.patch(8 if self.big else 4, tops[0][0])
        with open(path, "wb") as f:
            f.write(self.buf)


class Geo:
    def __init__(self, epsg=4326, geographic=True, point=False, scale=(0.5, 0.5),
                 tie=(10.0, 50.0), matrix=None):
        self.epsg, self.geographic, self.point = epsg, geographic, point
        self.scale, self.tie, self.matrix = scale, tie, matrix

    def entries(self):
        keys = [
            (1024, 0, 1, 2 if self.geographic else 1),
            (1025, 0, 1, 2 if self.point else 1),
            ((2048 if self.geographic else 3072), 0, 1, self.epsg),
        ]
        kd = [1, 1, 0, len(keys)] + [v for k in keys for v in k]
        out = [(34735, T_SHORT, kd)]
        if self.matrix is not None:
            out.append((34264, T_DOUBLE, list(self.matrix)))
        else:
            out.append((33550, T_DOUBLE, [self.scale[0], self.scale[1], 0.0]))
            out.append((33922, T_DOUBLE, [0.0, 0.0, 0.0, self.tie[0], self.tie[1], 0.0]))
        return out

    def gdal(self, w, h):
        """Expected GDAL geotransform (corner convention) for this definition."""
        if self.matrix is not None:
            m = self.matrix
            gt = [m[3], m[0], m[1], m[7], m[4], m[5]]
        else:
            gt = [self.tie[0], self.scale[0], 0.0, self.tie[1], 0.0, -self.scale[1]]
        if self.point:  # PixelIsPoint: GDAL moves the origin back half a pixel
            gt[0] -= gt[1] / 2 + gt[2] / 2
            gt[3] -= gt[4] / 2 + gt[5] / 2
        return gt


# --------------------------------------------------------------------------------------
# Oracle readers
# --------------------------------------------------------------------------------------
def fmt(v):
    if isinstance(v, float):
        return repr(v)
    return str(v)


def tifffile_levels(path):
    """Top-level IFD facts from tifffile: [(w, h, bw, bh, planar, compression, offs, cnts, subtype)]"""
    out = []
    with tifffile.TiffFile(path) as tf:
        info = dict(bo={"<": "little", ">": "big"}[tf.byteorder], big=tf.is_bigtiff,
                    keys=tf.geotiff_metadata or {})
        for p in tf.pages:
            tags = p.tags
            subtype = tags["NewSubfileType"].value if "NewSubfileType" in tags else 0
            if p.is_tiled:
                bw, bh, chunking = p.tilewidth, p.tilelength, "tiles"
            else:
                bw, bh, chunking = p.imagewidth, min(p.rowsperstrip, p.imagelength), "strips"
            out.append(dict(
                w=p.imagewidth, h=p.imagelength, bw=bw, bh=bh, chunking=chunking,
                planar=1 if p.planarconfig == 1 else 2, comp=int(p.compression),
                spp=p.samplesperpixel, offs=list(p.dataoffsets), cnts=list(p.databytecounts),
                subtype=int(subtype), ifd=p.offset,
            ))
    return out, info


def emit_blocks(e, prefix, lvl):
    across = -(-lvl["w"] // lvl["bw"])
    down = -(-lvl["h"] // lvl["bh"])
    per_plane = across * down
    for band in range(lvl["spp"] if lvl["planar"] == 2 else 1):
        for ty in range(down):
            for tx in range(across):
                i = band * per_plane + ty * across + tx
                o, c = lvl["offs"][i], lvl["cnts"][i]
                v = "sparse" if c == 0 else f"{o} {c}"
                e[f"{prefix}.tile.{tx}.{ty}.{band}"] = v


def expect_from_gdal(path):
    """Everything GDAL (with libtiff block tags) + tifffile say about a COG-style file."""
    e = {}
    levels, info = tifffile_levels(path)
    e["variant"] = "big" if info["big"] else "classic"
    e["byte_order"] = info["bo"]
    # Compare raw keys separately from GDAL's inferred EPSG code. A projected
    # CRS can also carry a geographic base, and absent keys must stay absent.
    for key in ("GTModelTypeGeoKey", "GTRasterTypeGeoKey",
                "GeographicTypeGeoKey", "ProjectedCSTypeGeoKey"):
        value = info["keys"].get(key)
        e[key] = str(int(value)) if value is not None else "none"
    full = next(l for l in levels if not l["subtype"] & 4)
    # every non-mask top-level page after the full-res one, in file order
    ovs = [l for l in levels if l is not full and not l["subtype"] & 4]
    e["levels"] = 1 + len(ovs)
    # GDAL can group mask IFDs after the image overviews. Match by pixel dimensions.
    masks = {}
    for page in levels:
        if page["subtype"] & 4:
            size = (page["w"], page["h"])
            assert size not in masks, f"{path}: duplicate mask for {size}"
            masks[size] = page
    with rasterio.Env(GEOREF_SOURCES="INTERNAL"), rasterio.open(path) as ds:
        assert (ds.width, ds.height) == (full["w"], full["h"]), "GDAL/tifffile disagree on size"
        assert ds.overviews(1) == [
            round(full["w"] / o["w"]) for o in ovs
        ] or not ovs, f"overview factors {ds.overviews(1)}"
        gt = ds.transform.to_gdal()
        has_geo = ds.crs is not None or ds.transform != Affine.identity()
        e["georef"] = "affine" if has_geo else "none"
        if has_geo:
            for i, l in enumerate([full] + ovs):
                sx, sy = full["w"] / l["w"], full["h"] / l["h"]
                t = [gt[0], gt[1] * sx, gt[2] * sy, gt[3], gt[4] * sx, gt[5] * sy]
                e[f"level.{i}.transform"] = " ".join(fmt(x) for x in t)
        e["epsg"] = str(ds.crs.to_epsg()) if ds.crs and ds.crs.to_epsg() else "none"
        nd = ds.nodata
        e["nodata"] = "none" if nd is None else fmt(float(nd))
        e["bands"] = str(ds.count)
        for b in range(ds.count):
            e[f"band.{b}.scale"] = fmt(float(ds.scales[b]))
            e[f"band.{b}.offset"] = fmt(float(ds.offsets[b]))
            e[f"band.{b}.description"] = ds.descriptions[b] or ""
        e["dtype"] = ds.dtypes[0]
        # libtiff's own raw tags for the full-resolution image
        bw, bh = ds.block_shapes[0][1], ds.block_shapes[0][0]
        if (ds.width, ds.height) in masks:
            assert any(f == rasterio.enums.MaskFlags.per_dataset for f in ds.mask_flag_enums[0])
        across, down = -(-ds.width // bw), -(-ds.height // bh)
        for band in range(full["spp"] if full["planar"] == 2 else 1):
            for ty in range(down):
                for tx in range(across):
                    off = ds.get_tag_item(f"BLOCK_OFFSET_{tx}_{ty}", "TIFF", bidx=band + 1)
                    cnt = ds.get_tag_item(f"BLOCK_SIZE_{tx}_{ty}", "TIFF", bidx=band + 1)
                    i = band * across * down + ty * across + tx
                    g = "sparse" if off is None else f"{off} {cnt}"
                    t = "sparse" if full["cnts"][i] == 0 else f"{full['offs'][i]} {full['cnts'][i]}"
                    assert g == t, f"libtiff vs tifffile block ({tx},{ty},{band}): {g} != {t}"
    for i, l in enumerate([full] + ovs):
        p = f"level.{i}"
        e[f"{p}.size"] = f"{l['w']} {l['h']}"
        e[f"{p}.block"] = f"{l['bw']} {l['bh']}"
        e[f"{p}.chunking"] = l["chunking"]
        e[f"{p}.planar"] = "chunky" if l["planar"] == 1 else "planar"
        e[f"{p}.compression"] = str(l["comp"])
        emit_blocks(e, p, l)
        mask = masks.pop((l["w"], l["h"]), None)
        mp = f"{p}.mask"
        e[mp] = "yes" if mask is not None else "no"
        if mask is not None:
            e[f"{mp}.size"] = f"{mask['w']} {mask['h']}"
            e[f"{mp}.block"] = f"{mask['bw']} {mask['bh']}"
            e[f"{mp}.chunking"] = mask["chunking"]
            emit_blocks(e, mp, mask)
    assert not masks, f"{path}: unmatched mask sizes {list(masks)}"
    return e


def write_expect(name, e, mode="cog"):
    with open(os.path.join(OUT, name + ".expect"), "w") as f:
        f.write(f"mode\t{mode}\n")
        for k, v in e.items():
            f.write(f"{k}\t{v}\n")


# --------------------------------------------------------------------------------------
# Fixtures
# --------------------------------------------------------------------------------------
def gdal_fixture(name, shape, dtype, transform, crs, nodata=None, tags=None,
                 bands_meta=None, mask=False, overviews=(), **profile):
    path = os.path.join(OUT, name + ".tif")
    count, h, w = shape
    data = RNG.integers(1, 200, size=shape).astype(dtype)
    prof = dict(driver="GTiff", width=w, height=h, count=count, dtype=dtype,
                transform=transform, crs=crs, nodata=nodata)
    prof.update(profile)
    with rasterio.Env(GEOREF_SOURCES="INTERNAL"):
        with rasterio.open(path, "w", **prof) as dst:
            if profile.get("sparse_ok"):
                dst.write(data[:, : prof.get("blockysize", 16), : prof.get("blockxsize", 16)],
                          window=rasterio.windows.Window(0, 0, prof.get("blockxsize", 16),
                                                         prof.get("blockysize", 16)))
            else:
                dst.write(data)
            if tags:
                dst.update_tags(**tags)
            if bands_meta is not None:
                assert len(bands_meta) == count
                dst.scales = [m["scale"] for m in bands_meta]
                dst.offsets = [m["offset"] for m in bands_meta]
                for i, m in enumerate(bands_meta, 1):
                    dst.set_band_description(i, m["description"])
            if mask:
                m = np.full((h, w), 255, dtype="uint8")
                m[: h // 2, : w // 2] = 0
                dst.write_mask(m)
            if overviews:
                dst.build_overviews(list(overviews), Resampling.nearest)
    e = expect_from_gdal(path)
    if mask:
        for i in range(1 + len(overviews)):
            assert e[f"level.{i}.mask"] == "yes", f"{name}: missing internal mask at level {i}"
    write_expect(name, e)


def cog_fixture(name, shape, dtype, transform, crs, nodata, **opts):
    src = os.path.join(OUT, name + ".src.tif")
    count, h, w = shape
    data = RNG.integers(1, 200, size=shape).astype(dtype)
    with rasterio.Env(GEOREF_SOURCES="INTERNAL"):
        with rasterio.open(src, "w", driver="GTiff", width=w, height=h, count=count, dtype=dtype,
                           transform=transform, crs=crs, nodata=nodata) as dst:
            dst.write(data)
        path = os.path.join(OUT, name + ".tif")
        rasterio.shutil.copy(src, path, driver="COG", **opts)
    os.remove(src)
    write_expect(name, expect_from_gdal(path))


def tifffile_fixture(name, bo, big, geo, shape=(40, 70), tile=(16, 16)):
    path = os.path.join(OUT, name + ".tif")
    h, w = shape
    kd = [1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 2 if geo.point else 1, 2048, 0, 1, geo.epsg]
    extra = [
        (34735, "H", len(kd), kd, True),
        (33550, "d", 3, [geo.scale[0], geo.scale[1], 0.0], True),
        (33922, "d", 6, [0.0, 0.0, 0.0, geo.tie[0], geo.tie[1], 0.0], True),
        (42113, "s", 0, "65535", True),
    ]
    data = RNG.integers(1, 200, size=shape).astype("uint16")
    tifffile.imwrite(path, data, byteorder=bo, bigtiff=big, tile=tile, extratags=extra,
                     compression="zlib", photometric="minisblack", metadata=None)
    write_expect(name, expect_from_gdal(path))


def raw_fixture(name, big, bo, geo, w, h, tile, sparse=(), nodata="0", children=None,
                multi_top=0, mode="cog"):
    """Hand-built file. `children`/`multi_top` produce nested SubIFD GTG layouts."""
    path = os.path.join(OUT, name + ".tif")
    r = Raw(big, bo)
    spec = dict(w=w, h=h, tile=tile, geo=geo, sparse=sparse, nodata=nodata)
    tops = []
    infos = []
    for t in range(1 + multi_top):
        s = dict(spec)
        if children and t == 0:
            s["children"] = children
        ifd, nxt, info = r.image(**s)
        tops.append((ifd, nxt))
        infos.append(info)
    r.finish(path, tops)
    return path, infos


def verify_with_tifffile(path, infos, big):
    """The writer's own ground truth must match an independent reader's traversal."""
    levels, _ = tifffile_levels(path)
    assert len(levels) >= len(infos)
    for l, i in zip(levels, infos):
        assert (l["w"], l["h"]) == (i["w"], i["h"]), "tifffile disagrees with the raw writer"
        assert l["offs"] == i["offs"] and l["cnts"] == i["cnts"], "tifffile block tags differ"


def raw_cog_fixture(name, big, bo, geo, w, h, tile, sparse=(), overview_ws=()):
    """A raw classic/big file with true overviews (reduced-resolution chained IFDs)."""
    path = os.path.join(OUT, name + ".tif")
    r = Raw(big, bo)
    tops, infos = [], []
    ifd, nxt, info = r.image(w=w, h=h, tile=tile, geo=geo, sparse=sparse, nodata="0")
    tops.append((ifd, nxt))
    infos.append(info)
    for ow in overview_ws:
        oh = max(1, round(h * ow / w))
        ifd, nxt, info = r.image(w=ow, h=oh, tile=tile, geo=Geo(), nodata=None,
                                 extra=[(254, T_LONG, [1])])
        tops.append((ifd, nxt))
        infos.append(info)
    r.finish(path, tops)
    verify_with_tifffile(path, infos, big)
    write_expect(name, expect_from_gdal(path))


def grids_expect(name, path, infos):
    """GTG layout: DFS order, parentage from construction; transform/size from the writer and
    cross-checked against tifffile's own reading of every top-level IFD."""
    e = {}
    levels, info = tifffile_levels(path)
    e["variant"] = "big" if info["big"] else "classic"
    e["byte_order"] = info["bo"]
    order = []

    def walk(node, parent):
        me = len(order)
        order.append((node, parent))
        for ch in node["children"]:
            walk(ch, me)

    for top in infos:
        walk(top, None)
    e["grids"] = str(len(order))
    for n, (node, parent) in enumerate(order):
        p = f"grid.{n}"
        e[f"{p}.parent"] = "none" if parent is None else str(parent)
        e[f"{p}.size"] = f"{node['w']} {node['h']}"
        e[f"{p}.block"] = f"{node['tile']} {node['tile']}"
        gt = node["geo"].gdal(node["w"], node["h"])
        e[f"{p}.transform"] = " ".join(fmt(x) for x in gt)
        e[f"{p}.epsg"] = str(node["geo"].epsg)
        across = -(-node["w"] // node["tile"])
        for i, (o, c) in enumerate(zip(node["offs"], node["cnts"])):
            e[f"{p}.tile.{i % across}.{i // across}.0"] = "sparse" if c == 0 else f"{o} {c}"
    # tifffile sees the top-level chain: those must be exactly the parentless grids
    tops = [i for i, (_, par) in enumerate(order) if par is None]
    assert len(levels) == len(tops), "tifffile top-level IFD count != writer's"
    for lvl, gi in zip(levels, tops):
        node = order[gi][0]
        assert (lvl["w"], lvl["h"]) == (node["w"], node["h"])
        assert lvl["offs"] == node["offs"] and lvl["cnts"] == node["cnts"]
    write_expect(name, e, mode="grids")


def main():
    t = Affine(0.5, 0, 500000.0, 0, -0.5, 4500000.0)
    utm = CRS.from_epsg(32633)
    ll = CRS.from_epsg(4326)

    # --- GDAL-written -------------------------------------------------------------------
    cog_fixture("gdal_cog_deflate_overviews", (3, 200, 150), "uint8", t, utm, 0,
                blocksize=64, compress="deflate", overview_resampling="nearest")
    gdal_fixture("gdal_mixed_calibration", (3, 16, 16), "int16", t, utm,
                 bands_meta=[dict(description="negative", scale=-2.0, offset=8.0),
                             dict(description="constant", scale=0.0, offset=5.0),
                             dict(description="fractional", scale=0.01, offset=-500.0)])
    gdal_fixture("gdal_rotated_point", (1, 16, 16), "uint8",
                 Affine(0.4, 0.1, 500000.0, 0.2, -0.3, 4500000.0), utm,
                 tags=dict(AREA_OR_POINT="Point"))
    gdal_fixture("gdal_zero_scale", (1, 16, 16), "uint8", t, utm,
                 bands_meta=[dict(description="constant", scale=0.0, offset=5.0)])
    gdal_fixture("gdal_ordinary_tags", (2, 16, 16), "uint8", t, utm,
                 tags=dict(SCALE="4.5", OFFSET="20"))
    gdal_fixture("gdal_bigtiff_lzw_scaled", (1, 70, 90), "uint16",
                 Affine(0.001, 0, 10.0, 0, -0.001, 20.0), ll, nodata=65535,
                 bands_meta=[dict(description="elevation", scale=0.1, offset=-5.0)],
                 tiled=True, blockxsize=32, blockysize=32, compress="lzw", BIGTIFF="YES")
    gdal_fixture("gdal_planar_short_last_strip", (2, 50, 40), "float32", t, utm,
                 nodata=float("nan"), blockysize=7, interleave="band", tiled=False)
    gdal_fixture("gdal_chunky_strips_short_last", (3, 33, 20), "uint8", t, utm,
                 blockysize=8, interleave="pixel", tiled=False, compress="deflate")
    gdal_fixture("gdal_sparse_tiles", (1, 64, 64), "uint8", t, utm, nodata=0,
                 tiled=True, blockxsize=16, blockysize=16, sparse_ok=True)
    gdal_fixture("gdal_pixel_is_point", (1, 32, 32), "uint8",
                 Affine(0.25, 0, 100.0, 0, -0.25, 200.0), ll, tags=dict(AREA_OR_POINT="Point"),
                 tiled=True, blockxsize=16, blockysize=16)
    gdal_fixture("gdal_rotated", (1, 32, 48), "uint8",
                 Affine(0.4, 0.1, 500000.0, 0.1, -0.4, 4500000.0), utm,
                 tiled=True, blockxsize=16, blockysize=16)
    gdal_fixture("gdal_internal_mask_overviews", (1, 64, 64), "uint8", t, utm, mask=True,
                 overviews=(2, 4), tiled=True, blockxsize=16, blockysize=16)

    # --- tifffile-written: big-endian x classic/big ---------------------------------------
    for bo, bon in (("<", "le"), (">", "be")):
        for big, vn in ((False, "classic"), (True, "bigtiff")):
            tifffile_fixture(f"tifffile_{bon}_{vn}", bo, big, Geo(scale=(0.25, 0.25),
                                                                 tie=(-120.0, 40.0)))

    # --- raw: both byte orders x both variants, sparse blocks, point, matrix ---------------
    for bo, bon in (("<", "le"), (">", "be")):
        for big, vn in ((False, "classic"), (True, "bigtiff")):
            raw_cog_fixture(f"raw_{bon}_{vn}_sparse_overviews", big, bo,
                            Geo(scale=(0.125, 0.125), tie=(5.0, 6.0)), 64, 40, 16,
                            sparse=(1, 5), overview_ws=(32, 16))
            raw_cog_fixture(f"raw_{bon}_{vn}_point", big, bo,
                            Geo(point=True, scale=(2.0, 2.0), tie=(100.0, 200.0)), 33, 17, 16)
            raw_cog_fixture(f"raw_{bon}_{vn}_matrix", big, bo,
                            Geo(epsg=32633, geographic=False,
                                matrix=[0.4, 0.1, 0, 500000.0, 0.1, -0.4, 0, 4500000.0,
                                        0, 0, 0, 0, 0, 0, 0, 1]), 48, 32, 16)

    # --- nested GTG SubIFDs ----------------------------------------------------------------
    for bo, bon in (("<", "le"), (">", "be")):
        for big, vn in ((False, "classic"), (True, "bigtiff")):
            g = lambda tie: Geo(scale=(1.0, 1.0), tie=tie)  # noqa: E731
            leaf = dict(w=16, h=16, tile=16, geo=g((3.0, 4.0)), nodata=None)
            mid = dict(w=32, h=32, tile=16, geo=g((1.0, 2.0)), nodata=None,
                       children=[leaf, dict(leaf, geo=g((7.0, 8.0)), sparse=(0,))])
            top = dict(children=[mid, dict(w=16, h=32, tile=16, geo=g((9.0, 9.0)), nodata=None)])
            path, infos = raw_fixture(f"gtg_nested_{bon}_{vn}", big, bo, g((0.0, 0.0)),
                                      64, 64, 16, children=top["children"], multi_top=1)
            verify_with_tifffile(path, infos, big)
            grids_expect(f"gtg_nested_{bon}_{vn}", path, infos)

    # tifffile-written SubIFD pyramids are reduced-resolution children: parse_grids skips them
    # (NewSubfileType & 1), so the expected grid list is the top-level pages only.
    path = os.path.join(OUT, "tifffile_subifd_pyramid.tif")
    data = RNG.integers(1, 200, size=(64, 64)).astype("uint8")
    with tifffile.TiffWriter(path) as tw:
        tw.write(data, tile=(16, 16), subifds=2, metadata=None)
        tw.write(data[::2, ::2], tile=(16, 16), subfiletype=1, metadata=None)
        tw.write(data[::4, ::4], tile=(16, 16), subfiletype=1, metadata=None)
    levels, info = tifffile_levels(path)
    e = dict(variant="big" if info["big"] else "classic", byte_order=info["bo"],
             grids="1")
    e["grid.0.parent"] = "none"
    e["grid.0.size"] = "64 64"
    write_expect("tifffile_subifd_pyramid", e, mode="grids_partial")


main()
print("oracle fixtures written to", OUT)
