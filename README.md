# cog-header

Zero-unsafe, sans-IO parser for **Classic TIFF / BigTIFF / Cloud Optimized GeoTIFF** headers.
It reads IFDs, GeoKeys, GCPs, GDAL metadata XML and RPC00B (tag 50844 and `.RPB` sidecars), and
tells you exactly which byte ranges hold each tile. It does no I/O and has no codecs, so you
choose the HTTP client and the decoder. WASM-ready (`wasm32-unknown-unknown`).

- `#![forbid(unsafe_code)]`, one dependency (`thiserror`)
- `parse_cog` for contiguous buffers
- `parse_cog_sparse` / `parse_cog_sparse_batch` for speculative Range GETs: the parser returns
  `NeedRange` (or a batch of ranges) instead of reading, so metadata costs one round trip per
  round instead of one per tag array
- Hostile-input caps on IFD entry counts and tag array sizes

## Quickstart

```rust
use cog_header::{parse_cog, TileLocation, TiffError};

fn inspect(header_and_ifds: &[u8]) -> Result<(), TiffError> {
    let index = parse_cog(header_and_ifds)?;
    let ifd = index.full_res();
    println!("{}x{} {:?}, EPSG {:?}", ifd.width, ifd.height, ifd.sample_type, index.epsg());

    // Where do the bytes for tile (0, 0), band 0 live?
    if let TileLocation::Data { offset, len } = ifd.tile(0, 0, 0)? {
        println!("fetch bytes {offset}..{}", offset + u64::from(len)); // Range GET, then decode
    }
    Ok(())
}
```

For remote files, fetch the first ~16 KiB, call `parse_cog_sparse`, and while it returns
`TiffError::NeedRange { offset, end }` fetch that range and call it again. Use
`parse_cog_sparse_batch` to collect several missing ranges per round trip.

## Scope

In: header/IFD parsing, overviews, internal masks, `CogIndex::epsg`, `GeoKeys`, `fit_gcps`,
`rpc::parse_rpc_tag_50844`, `rpc::parse_rpc_rpb`, GDAL `scale`/`offset`/nodata/band metadata.
Out: pixel decoding and writing GeoTIFFs.

## License

MIT
