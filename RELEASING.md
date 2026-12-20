# Releasing

## Migration to 0.6

- Read a band's `role="colorinterp"` value from `Band::color_interp` (or `color_interp()`). It is no longer stored as a `COLORINTERP` entry in `Band::metadata`.
- Treat `COLORINTERP` entries in `Band::metadata` as ordinary metadata. GDAL does not use them to set the color interpretation.
- Expect items with roles other than `scale`, `offset`, `unittype`, `description` and `colorinterp` (for example `role="unit"`) in `Band::metadata`, as GDAL reports them.
- Band roles on items in the `IMAGE_STRUCTURE` domain are ignored unless the item is named `OVERVIEW_RESAMPLING` or `INTERLEAVE`, as in GDAL.
- `RpcCoeffs` is now `pure_proj_sensor::RpcCoeffs`, re-exported at the same path with the same fields. Remove field-by-field copies between the two types.
- `GcpPoly` converts into `pure_proj_sensor::GcpPoly` with `From` and `AsRef`.

## Migration to 0.4

- Handle errors from `insert` and `insert_range` with `?`. Both accept slices and owned vectors.
- Build limits with `ParseLimits::default().with_max_ifds(n)` and pass them by value. Configure `HeaderBuffer::with_limits(file_len, limits)` once, then call `parse()`, `parse_with(fetch)`, or `parse_blocking(fetch)`.
- Iterate `Tile` records and read `tile.bytes` for the optional range. Indexed lookups still return `TileLocation`.
- Use `&Band` for borrowed metadata and `index.into_parts().bands` for ownership. Use `into_parts()` for individual fields or `into_levels()` for all image levels.
- Use `Nodata::parse(raw).and_then(|n| n.as_f64())` for numeric nodata.

## Dependency history

Since 0.2, `Affine2D` and `GeoKeys` are re-exported from `pure-proj-core`; since 0.6, `RpcCoeffs` is re-exported from `pure-proj-sensor`. The earlier private repository requirement is obsolete. Both `pure-proj-core` and `pure-proj-sensor` now use registry dependencies.

## Fuzzing

`fuzz/` is a standalone `cargo-fuzz` crate (not published) with two targets:

- `grid_ifd_graph`: `parse_grids` under small `ParseLimits`; checks grid count and aggregate retained metadata stay within one budget.
- `sparse_equivalence`: drives a `HeaderBuffer` from an in-memory file and checks that requested ranges are sorted, disjoint and never already resident, that every round makes progress, and that the result equals `parse_cog`'s.

```sh
python3 fuzz/gen_seeds.py   # regenerate seeds (Classic/BigTIFF, II/MM, nested SubIFDs)
mkdir -p fuzz/corpus/grid_ifd_graph
cargo +nightly fuzz run grid_ifd_graph fuzz/corpus/grid_ifd_graph fuzz/seeds/grid_ifd_graph
```

## Release verification

Run the [oracle workflow](https://github.com/moradology/cog-header/actions/workflows/oracle.yml)
manually on the candidate revision before tagging. Require a successful
**Verify release candidate** job on that same commit and its `v*` tag before
publishing. The job requires the independent comparison to pass and runs
`cargo publish --dry-run`. It does not publish.

Keep reference versions pinned and inputs reproducible. When updating a
reference, review fixture differences and document any tolerance or intentional
deviation alongside the comparison.
