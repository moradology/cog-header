//! Zero-unsafe, sans-IO, codec-free Classic TIFF / BigTIFF / Cloud Optimized GeoTIFF (COG)
//! header and IFD parser.
//!
//! This crate never performs I/O and never decodes pixels. It turns header bytes into
//! [`CogIndex`] / [`IfdMeta`] metadata (dimensions, sample type, tile byte ranges, geotransform,
//! GeoKeys, GCPs, RPC00B, GDAL metadata) so that *you* decide how to fetch tiles and which codec
//! decodes them. It builds for `wasm32-unknown-unknown`.
//!
//! | Operation | Where |
//! |---|---|
//! | Parse from a contiguous buffer | [`parse_cog`] |
//! | Parse from sparse Range GETs (one RTT per round) | [`parse_cog_sparse`], [`parse_cog_sparse_batch`] |
//! | Locate a tile's bytes | [`IfdMeta::tile`], [`TileLocation`] |
//! | CRS / EPSG | [`CogIndex::epsg`], [`GeoKeys`] |
//! | GCPs | [`fit_gcps`], [`GcpPoly`], [`GcpFit`] |
//! | RPC00B (tag 50844, `.RPB`) | [`rpc::parse_rpc_tag_50844`], [`rpc::parse_rpc_rpb`], [`RpcCoeffs`] |
//!
//! # Example
//!
//! ```
//! use cog_header::{parse_cog, TiffError};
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
//! assert_eq!((ifd.width, ifd.height), (2, 2));
//! # Ok::<(), TiffError>(())
//! ```

//!
//! # Cargo features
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

mod math;

#[cfg(test)]
#[allow(dead_code)]
mod fixture;
#[cfg(test)]
#[allow(dead_code)]
mod fixture_gtg;
mod gdal_meta;
pub mod geo;
/// TIFF / BigTIFF header and IFD parsing (contiguous and sparse), plus GTG multi-grid traversal.
pub mod parser;
pub mod rpc;
pub mod tags;
pub mod types;

pub use geo::{Affine2D, GcpFit, GcpPoly, GeoKeys, RpcCoeffs, fit_gcps};
pub use parser::gtg::{GridIfd, GridLimits, parse_grid_ifds, parse_grid_ifds_with_limits};
pub use parser::{
    SparseParseResult, parse_cog, parse_cog_sparse, parse_cog_sparse_batch, parse_gdal_nodata,
    read_nodata_tag, read_nodata_tag_at,
};
pub use types::{
    BlockLayout, ByteOrder, CogIndex, Compression, ErrorKind, Georef, IfdMeta, MaskBlockLayout,
    MaskIfdMeta, PlanarConfig, Predictor, SampleType, TiffError, TileLocation, YCbCrParams,
};
