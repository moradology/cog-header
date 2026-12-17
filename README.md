# `cog-header`

A sans-IO parser for Classic TIFF, BigTIFF, and Cloud Optimized GeoTIFF (COG) headers. Give it header bytes; it returns a `CogIndex` with image layout, overviews, masks, GeoKeys, GCPs, RPCs, and the exact byte range of every tile. It never performs I/O and never decodes pixels.

```rust
use cog_header::{TiffError, parse_cog};

fn inspect(bytes: &[u8]) -> Result<(), TiffError> {
    let cog = parse_cog(bytes)?;
    let ifd = cog.full_res();
    println!("{} ({})", cog.variant(), ifd.layout().compression());
    if let Some(t) = ifd.transform() {
        println!("origin -> {:?}", t.to_crs(0.0, 0.0));
    }
    if let Some(range) = ifd.tile(0, 0, 0)?.byte_range() {
        println!("tile (0,0): {range}");
    }
    Ok(())
}
```

## Installation

```sh
cargo add cog-header
```

Or add this to your `Cargo.toml`:

```toml
[dependencies]
cog-header = "0.4"
```

## Test fixtures

Enable `test-util` in your `[dev-dependencies]` to build synthetic TIFFs with
`cog_header::test_util::GeoTiffBuilder`. It adds no dependencies and is off by default.
Supply stored tile or strip bytes directly. Empty blocks represent sparse data.

```toml
[dev-dependencies]
cog-header = { version = "0.4", features = ["test-util"] }
```

```rust
# #[cfg(feature = "test-util")] {
use cog_header::{parse_cog, test_util::GeoTiffBuilder};

let bytes = GeoTiffBuilder::new(16, 16)
    .tiled(16, 16)
    .geo_projected(3857, 100., 200., 5.)
    .pixels_bytes(vec![42; 256])
    .build();
assert_eq!(parse_cog(&bytes).unwrap().epsg(), Some(3857));
# }
```

## Remote files

Fetch a prefix, then let `open_with` request the remaining ranges in batches.
Return one buffer per range in request order, shortening reads only at EOF.

```rust,no_run
use cog_header::{CogIndex, TiffError};
# async fn fetch(range: std::ops::Range<u64>) -> Result<Vec<u8>, TiffError> { todo!() }
# async fn fetch_batch(ranges: Vec<std::ops::Range<u64>>) -> Result<Vec<Vec<u8>>, TiffError> { todo!() }
# async fn open() -> Result<(), TiffError> {
let prefix = fetch(0..32 * 1024).await?;
let cog = CogIndex::open_with(&prefix, fetch_batch).await?;
# Ok(())
# }
```

## Why it exists

`tiff` expects `Read + Seek` over a whole file, and `async-tiff` fetches IFDs sequentially through its own reader. `cog-header` does no I/O:

- **Single-round batched metadata parsing:** `HeaderBuffer::parse` returns `Parse::Incomplete(ranges)` (every range knowable so far, none already resident), so IFD chains, GeoKeys, and tile tables are fetched in a few batched rounds. `open_with` / `open_blocking` drive that loop, bounded by `ParseLimits::max_rounds`. You keep the HTTP client, cache, and decoder.
- **Unified strips and tiles:** one `tile(tx, ty, band)` API addresses both, with exact `ByteRange`s. Iterate `ifd.tiles()` for each stored block’s `tx`, `ty`, `plane`, and `bytes` (`None` for sparse blocks).
- **Owned tile tables** — `ifd.tile_table().summary()` gives data bounds and density in constant time. Use `ifd.into_full_parts().tile_table.into_arrays()` to take the offsets and byte counts without copying. The same methods work on masks.
- **Typed sparse tiles:** `TileLocation::Sparse` distinguishes absent tiles from data, instead of zero-length ranges.
- **Georeferencing built in:** pixel↔CRS transforms, GCP fits, and RPC00B (tag 50844 and `.RPB` sidecars), plus GeoKeys, GDAL metadata, and `gtg` grids.

For remote files, insert the first 16–128 KiB into a `HeaderBuffer`, fetch whatever ranges `parse` asks for, insert them with `insert_range`, and parse again until it returns `Parse::Complete(index)`.

To avoid a separate round trip for the entry count, the parser requests up to 1 KiB at a new IFD. Use `HeaderBuffer::with_file_len(len)` to clamp requests for exact reads. Otherwise return the available bytes when a request extends past EOF. A short response signals EOF. Missing required bytes still produce `TiffError::Truncated` during insertion or the next parse.

```rust
use cog_header::{ByteRange, CogIndex, HeaderBuffer, Parse, ParseLimits, TiffError};

fn open(fetch: impl Fn(ByteRange) -> Vec<u8>) -> Result<CogIndex, TiffError> {
    let limits = ParseLimits::default().with_max_ifds(128);
    let mut buf = HeaderBuffer::with_limits(None, limits);
    let initial = ByteRange::from_start_end(0, 16 * 1024).unwrap();
    buf.insert(0, fetch(initial))?;
    loop {
        match buf.parse()? {
            Parse::Complete(index) => return Ok(index),
            Parse::Incomplete(ranges) => {
                for r in ranges {
                    // Keep the original range so insert_range knows which bytes are optional.
                    buf.insert_range(r, fetch(r))?;
                }
            }
        }
    }
}
```

`ParseLimits` (IFD count, metadata byte budget, and per-tag caps) applies to `parse_cog_with_limits`, `HeaderBuffer::with_limits`, and `parse_grids` alike; `parse_cog` uses the defaults. Errors are a `#[non_exhaustive]` `TiffError` with a coarse `kind()` (`Incomplete`, `Corrupt`, `Unsupported`, `LimitExceeded`, `OutOfBounds`). Unknown compression and photometric codes are reported (`Compression::Other`, `Photometric::Other`) rather than rejected: the decoder decides.

## What this is not

**Header and metadata parser only.** No pixel codecs, no predictor math (see [`deltiff`](https://github.com/moradology/deltiff)), and no GeoTIFF writer. If you want to decode local TIFF images end to end, use `tiff`.

## Releasing and fuzzing

Maintainer runbooks (release verification, fuzzing) are in [RELEASING.md](RELEASING.md).

## License

[MIT](LICENSE)
