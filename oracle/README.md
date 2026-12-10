# Differential oracle (issue #4)

`./oracle/run.sh` builds fixtures and compares `cog-header`'s 0.1 API against references.
CI runs it in `.github/workflows/oracle.yml`. `cargo test` alone needs no Python or network:
`tests/oracle.rs` skips unless `COG_ORACLE_DIR` is set.

## Pinned references

| Reference | Version | Used for |
|---|---|---|
| GDAL GTiff (rasterio wheel `1.5.2`, bundles GDAL 3.12.2 and its libtiff) | `GEOREF_SOURCES=INTERNAL` | transforms (incl. PixelIsPoint, rotation, overviews), nodata, bands, scale/offset/description, masks, overview count; libtiff raw `BLOCK_OFFSET_*`/`BLOCK_SIZE_*` tags |
| tifffile `2026.11.26` | | independent IFD traversal: byte order, Classic/BigTIFF, size, block layout, compression, strip/tile offsets and byte counts |
| numpy `2.5.5`, Python 3.12 | | fixture data |

GDAL and tifffile are cross-checked against each other while generating; any disagreement
aborts, so a bad oracle cannot pass silently.

## Matrix

Classic and BigTIFF × both byte orders; tiled, chunky and planar strips with a short final
strip; sparse blocks (offset/count 0); PixelIsPoint; rotated transforms (`ModelTransformation`);
internal mask + overviews; GDAL COG with deflate overviews; nested GTG `SubIFDs` (depth 2,
several top-level grids) via `parse_grids`, comparing parentage/order separately from overview
order; tifffile pyramids whose SubIFD children are reduced-resolution and so skipped.

Mismatches are reported per fixture and field: `name: field: oracle=… cog-header=…`.

## Intentional non-comparisons

`cog-header` reports the `GDAL_NODATA` tag as written; GDAL drops a value not representable in
the band dtype (e.g. `-9999` on `uint16`), so fixtures use representable values.
