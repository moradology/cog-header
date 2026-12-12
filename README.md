# `cog-header`

**Zero-unsafe, sans-IO parser for Classic TIFF, BigTIFF, and Cloud Optimized GeoTIFF (COG) headers.** Reads IFDs, overviews, internal masks, GeoKeys, GCPs, GDAL metadata XML, PROJ GeoTIFF grids (`gtg`), and RPC00B (tag 50844 and `.RPB` sidecars), and tells you the exact byte range of every tile. Extracted from [cogzilla](https://github.com/moradology/cogzilla).

Dependencies are `pure-proj-core`, `pure-proj-sensor` (requires read access to the private pure-proj repository until published), `thiserror` and `libm` (float math, used only without `std`). `unsafe_code` is forbidden. `no_std + alloc` with the default `std` feature disabled; builds for `wasm32-unknown-unknown`; MSRV 1.88. Not yet published to crates.io.

In 0.2, `cog_header::Affine2D` and `cog_header::GeoKeys` are re-exports
from `pure-proj-core`. The affine uses the same normalized determinant
threshold as before. Consumers depending on both packages can now pass
their shared types directly when using the same revision.

## Why it exists

`image-rs/tiff` expects `Read + Seek` over a whole file. Opening a remote COG over HTTP/S3 should take one speculative 16–128 KiB Range GET. `HeaderBuffer::parse` returns `Parse::Incomplete(ranges)` (every range knowable from the bytes so far, none of them already resident) instead of doing I/O, so you keep control of the HTTP client, caching, and decoder.

## Example

```rust
use cog_header::{TileLocation, TiffError, parse_cog};

fn inspect(header_and_ifds: &[u8]) -> Result<(), TiffError> {
    let index = parse_cog(header_and_ifds)?;
    let ifd = index.full_res();
    let (width, height) = ifd.size();
    println!("{width}x{height} {}, EPSG {:?}", ifd.layout().sample_type(), index.epsg());

    for level in index.levels() {
        if let TileLocation::Data(range) = level.tile(0, 0, 0)? {
            println!("{:?}: fetch bytes {}..{}", level.size(), range.start(), range.end());
        }
    }
    Ok(())
}
```

For remote files, insert the first 16–128 KiB into a `HeaderBuffer`, fetch whatever ranges `parse` asks for, insert them with `insert_range` (which rejects short reads past EOF with `TiffError::Truncated` instead of retrying forever), and parse again until it returns `Parse::Complete(index)`:

```rust
use cog_header::{ByteRange, CogIndex, HeaderBuffer, Parse, ParseLimits, TiffError};

fn open(fetch: impl Fn(ByteRange) -> Vec<u8>) -> Result<CogIndex, TiffError> {
    let mut buf = HeaderBuffer::new();
    let initial = ByteRange::from_start_end(0, 16 * 1024).unwrap();
    buf.insert_owned(0, fetch(initial));
    loop {
        match buf.parse(&ParseLimits::default())? {
            Parse::Complete(index) => return Ok(index),
            Parse::Incomplete(ranges) => {
                for r in ranges {
                    // Rejects short follow-up fetches (past EOF) with `TiffError::Truncated`.
                    buf.insert_range(r, &fetch(r))?;
                }
            }
        }
    }
}
```

`ParseLimits` (IFD count, metadata byte budget, and per-tag caps) applies to `parse_cog_with_limits`, `HeaderBuffer::parse`, and `parse_grids` alike; `parse_cog` uses the defaults. Errors are a `#[non_exhaustive]` `TiffError` with a coarse `kind()` (`Incomplete`, `Corrupt`, `Unsupported`, `LimitExceeded`, `OutOfBounds`). Unknown compression and photometric codes are reported (`Compression::Other`, `Photometric::Other`) rather than rejected: the decoder decides.

## What this is not

**Header and metadata parser only.** No pixel codecs, no predictor math (see `tiff-predictor`), and no GeoTIFF writer. If you want to decode local TIFF images end to end, use `tiff`.

## License

[MIT](LICENSE)

## Fuzzing

`fuzz/` is a standalone `cargo-fuzz` crate (not published) with two targets:

- `grid_ifd_graph`: `parse_grids` under small `ParseLimits`; checks grid count and aggregate retained metadata stay within one budget.
- `sparse_equivalence`: drives a `HeaderBuffer` from an in-memory file and checks that requested ranges are sorted, disjoint and never already resident, that every round makes progress, and that the result equals `parse_cog`'s.

```sh
python3 fuzz/gen_seeds.py   # regenerate seeds (Classic/BigTIFF, II/MM, nested SubIFDs)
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
