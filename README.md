# `cog-header`

**Zero-unsafe, sans-IO parser for Classic TIFF, BigTIFF, and Cloud Optimized GeoTIFF (COG) headers.** Reads IFDs, overviews, internal masks, GeoKeys, GCPs, GDAL metadata XML, PROJ GeoTIFF grids (`gtg`), and RPC00B (tag 50844 and `.RPB` sidecars), and tells you the exact byte range of every tile. Extracted from [cogzilla](https://github.com/moradology/cogzilla).

Dependencies are `thiserror` and `libm` (float math, used only without `std`). `unsafe_code` is forbidden. `no_std + alloc` with the default `std` feature disabled; builds for `wasm32-unknown-unknown`; MSRV 1.88. Not yet published to crates.io.

## Why it exists

`image-rs/tiff` expects `Read + Seek` over a whole file. Opening a remote COG over HTTP/S3 should take one speculative 16–128 KiB Range GET. `parse_cog_sparse` and `parse_cog_sparse_batch` return `TiffError::NeedRange` (or a batch of missing ranges) instead of doing I/O, so you keep control of the HTTP client, caching, and decoder.

## Example

```rust
use cog_header::{TileLocation, TiffError, parse_cog};

fn inspect(header_and_ifds: &[u8]) -> Result<(), TiffError> {
    let index = parse_cog(header_and_ifds)?;
    let ifd = index.full_res();
    println!("{}x{} {:?}, EPSG {:?}", ifd.width, ifd.height, ifd.sample_type, index.epsg());

    if let TileLocation::Data { offset, len } = ifd.tile(0, 0, 0)? {
        println!("fetch bytes {offset}..{}", offset + u64::from(len));
    }
    Ok(())
}
```

For remote files, fetch the first 16–128 KiB, pass it to `parse_cog_sparse` (or `parse_cog_sparse_batch`), fetch any requested ranges, and re-run until it returns `Ok(CogIndex)`.

## What this is not

**Header and metadata parser only.** No pixel codecs, no predictor math (see `tiff-predictor`), and no GeoTIFF writer. If you want to decode local TIFF images end to end, use `tiff`.

## License

[MIT](LICENSE)

## Fuzzing

`fuzz/` is a standalone `cargo-fuzz` crate (not published) with two targets:

- `grid_ifd_graph`: `parse_grid_ifds_with_limits` under small `GridLimits`; checks grid count and aggregate retained metadata stay within one budget.
- `sparse_equivalence`: drives `parse_cog_sparse_batch` from an in-memory file and checks range sanity, per-round progress, and tile-location equivalence with `parse_cog`.

```sh
python3 fuzz/gen_seeds.py   # regenerate seeds (Classic/BigTIFF, II/MM, nested SubIFDs)
cargo +nightly fuzz run grid_ifd_graph fuzz/corpus/grid_ifd_graph fuzz/seeds/grid_ifd_graph
```
