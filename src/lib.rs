//! Zero-unsafe, sans-IO, codec-free Classic TIFF / BigTIFF / Cloud Optimized GeoTIFF (COG)
//! header and IFD parser.
//!
//! This crate never performs I/O and never decodes pixels. It turns header bytes into a
//! [`CogIndex`] (dimensions, sample type, tile byte ranges, pixel ↔ CRS transforms, GeoKeys,
//! GCPs, RPC00B, GDAL metadata) so that *you* decide how to fetch tiles and which codec decodes
//! them. It builds for `wasm32-unknown-unknown`.
//!
//! | Operation | Where |
//! |---|---|
//! | Parse a contiguous prefix | [`parse_cog`], [`parse_cog_with_limits`] |
//! | Parse incrementally from Range GETs | [`HeaderBuffer`], [`Parse`] |
//! | Parse every grid of a PROJ GTG file | [`parse_grids`], [`Grid`] |
//! | Resource limits | [`ParseLimits`] |
//! | Levels, tiles and their bytes | [`CogIndex::levels`], [`Ifd::tile`], [`Ifd::tiles`], [`Tile`], [`TileLocation`] |
//! | Pixel ↔ CRS | [`Ifd::transform`], [`PixelTransform`], [`GeorefSource`] |
//! | CRS / EPSG | [`CogIndex::epsg`], [`GeoKeys`] |
//! | Nodata, scale/offset, color interpretation, band metadata | [`CogIndex::nodata`], [`CogIndex::band`], [`Band`] |
//! | GCPs | [`fit_gcps`], [`GcpFit`], [`GcpPoly`] |
//! | RPC00B (tag 50844, GDAL `RPC` domain, `.RPB`) | [`CogIndex::rpc`], [`Rpc`] |
//! | Tag and field-type IDs | [`tags`] |
//!
//! # Example
//!
//! ```
//! use cog_header::{TileLocation, TiffError, parse_cog};
//!
//! // Minimal 2x2 uncompressed little-endian TIFF, one strip.
//! fn tiny_tiff() -> Vec<u8> {
//!     let entries: [(u16, u16, u32, u32); 8] = [
//!         (256, 3, 1, 2),   // ImageWidth
//!         (257, 3, 1, 2),   // ImageLength
//!         (258, 3, 1, 8),   // BitsPerSample
//!         (259, 3, 1, 1),   // Compression: none
//!         (262, 3, 1, 1),   // MinIsBlack
//!         (273, 4, 1, 110), // StripOffsets
//!         (278, 3, 1, 2),   // RowsPerStrip
//!         (279, 4, 1, 4),   // StripByteCounts
//!     ];
//!     let mut b = b"II*\0".to_vec();
//!     b.extend_from_slice(&8u32.to_le_bytes());
//!     b.extend_from_slice(&(entries.len() as u16).to_le_bytes());
//!     for (tag, ty, count, val) in entries {
//!         b.extend_from_slice(&tag.to_le_bytes());
//!         b.extend_from_slice(&ty.to_le_bytes());
//!         b.extend_from_slice(&count.to_le_bytes());
//!         b.extend_from_slice(&val.to_le_bytes());
//!     }
//!     b.extend_from_slice(&0u32.to_le_bytes());
//!     b.resize(114, 0);
//!     b
//! }
//!
//! let bytes = tiny_tiff();
//! let index = parse_cog(&bytes)?;
//! let ifd = index.full_res();
//! assert_eq!(ifd.size(), (2, 2));
//! let TileLocation::Data(range) = ifd.tile(0, 0, 0)? else {
//!     unreachable!("the strip has bytes");
//! };
//! assert_eq!((range.start(), range.len()), (110, 4));
//! # Ok::<(), TiffError>(())
//! ```
//!
//! # Cargo features
//!
//! - `test-util`: synthetic GeoTIFF fixtures for downstream tests.
//!
//! - `std` (default): implements `std::error::Error` for [`TiffError`] (via `thiserror/std`)
//!   and uses `std` float intrinsics. Without it the crate is `no_std + alloc`
//!   (`core::error::Error` is still implemented) and float math comes from `libm`.

#![no_std]
#![allow(clippy::needless_range_loop)]
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

#[macro_use]
extern crate alloc;
#[cfg(any(feature = "std", test))]
extern crate std;

/// `alloc` items that `std`'s prelude would otherwise provide.
mod prelude {
    #[allow(unused_imports)]
    pub(crate) use alloc::{
        borrow::ToOwned,
        boxed::Box,
        string::{String, ToString},
        vec::Vec,
    };
}

mod buffer;
mod error;
#[cfg(test)]
#[allow(dead_code)]
mod fixture;
#[cfg(test)]
#[allow(dead_code)]
mod fixture_gtg;
mod gdal_meta;
mod geo;
mod index;
mod math;
mod parser;
mod rpc;
pub mod tags;
#[cfg(any(test, feature = "test-util"))]
pub mod test_util;
mod types;

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub use buffer::{HeaderBuffer, Parse, ParseLimits};
pub use error::{ErrorKind, TiffError, Unsupported};
pub use geo::{
    Affine2D, GcpFit, GcpPoly, GeoKeys, PixelTransform, PolyOrder, Rpc, RpcCoeffs, fit_gcps,
};
pub use index::{Band, CogIndex, CogIndexParts, GeorefSource, Nodata, NodataValue, RpcState};
pub use parser::gtg::{Grid, parse_grids};
pub use parser::{parse_cog, parse_cog_with_limits};
pub use types::{
    BlockLayout, ByteOrder, ByteRange, Chunking, Compression, Ifd, IfdParts, MaskBlockLayout,
    MaskIfd, MaskIfdParts, Photometric, PlanarConfig, Predictor, SampleType, TiffVariant, Tile,
    TileLocation, TileTable, TileTableSummary, YCbCrParams,
};
