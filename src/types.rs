//! Parsed metadata types ([`CogIndex`], [`IfdMeta`], ...), the [`TiffError`] taxonomy, and the
//! small layout vocabulary ([`SampleType`], [`Compression`], [`Predictor`], ...) they reference.

#[allow(unused_imports)]
use crate::prelude::*;

use core::ops::Range;

use thiserror::Error;

pub use crate::geo::{Affine2D, GcpPoly, GeoKeys, RpcCoeffs};

/// High-level cause classification of a [`TiffError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Query falls outside the dataset (e.g. tile coordinates out of range).
    OutOfBounds,
    /// Feature, compression, sample format, or operation is not supported.
    Unsupported,
    /// Input is structurally corrupt or truncated.
    Corrupt,
}

/// Half-open byte range `[offset, offset + len)`, or `None` if `offset + len` overflows `u64`.
#[inline]
const fn byte_range(offset: u64, len: u64) -> Option<Range<u64>> {
    match offset.checked_add(len) {
        Some(end) => Some(offset..end),
        None => None,
    }
}

/// Errors returned while parsing TIFF / BigTIFF / COG metadata or locating tiles.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TiffError {
    /// The contiguous buffer ends before the metadata does; retry with a longer prefix.
    #[error(
        "truncated or need more bytes: required offset {required} exceeds available {available}"
    )]
    NeedMoreBytes {
        /// Byte offset (exclusive end) the parser needed.
        required: u64,
        /// Bytes available in the contiguous buffer.
        available: u64,
    },
    /// A sparse parse needs this byte range fetched before it can continue.
    #[error("need byte range [{offset}..{end}) to parse TIFF metadata")]
    NeedRange {
        /// Inclusive start of the missing byte range.
        offset: u64,
        /// Exclusive end of the missing byte range.
        end: u64,
    },
    /// The first bytes are not a Classic TIFF or BigTIFF header.
    #[error("invalid TIFF header magic or byte order")]
    InvalidHeader,
    /// `SampleFormat` / `BitsPerSample` combination not supported.
    #[error(
        "unsupported sample format: this parser supports u1, u4, u8, i8, u12, u16, i16, u32, i32, u64, i64, f16, f32, f64, got format={format}, bits={bits}"
    )]
    UnsupportedSampleFormat {
        /// `SampleFormat` tag (339) value.
        format: u16,
        /// `BitsPerSample` tag (258) value.
        bits: u16,
    },
    /// `Compression` tag (259) value not recognized.
    #[error("unsupported compression code: {0}")]
    UnsupportedCompression(u16),
    /// `Predictor` tag (317) value not recognized.
    #[error("unsupported predictor code: {0}")]
    UnsupportedPredictor(u16),
    /// Predictor is not valid for the sample type.
    #[error(
        "unsupported TIFF predictor {predictor} ({predictor_name}) for sample type {sample_type}"
    )]
    UnsupportedPredictorForSampleType {
        /// `Predictor` tag (317) value.
        predictor: u16,
        /// Human-readable predictor name.
        predictor_name: &'static str,
        /// Human-readable sample type label.
        sample_type: &'static str,
    },
    /// `PhotometricInterpretation` not supported.
    #[error("unsupported photometric interpretation: {name} (code {code})")]
    UnsupportedPhotometric {
        /// `PhotometricInterpretation` tag (262) value.
        code: u16,
        /// Human-readable photometric name.
        name: &'static str,
    },
    /// Image is neither tiled nor stripped.
    #[error("TIFF is not tiled (missing TileWidth/TileLength/TileOffsets)")]
    NotTiled,
    /// No affine georeferencing tags were found.
    #[error("missing georeferencing tags (ModelPixelScale/Tiepoint or ModelTransformation)")]
    MissingGeoTransform,
    /// File is georeferenced only by this many GCPs, which is unsupported here.
    #[error(
        "file is georeferenced by {0} ground control points (GCPs), which is not supported yet"
    )]
    UnsupportedGcpGeoreferencing(usize),
    /// Structurally invalid or hostile input, or a resource limit was exceeded.
    #[error("corrupt TIFF structure: {0}")]
    Corrupt(&'static str),
    /// Tile coordinates or band are outside the IFD's tile grid.
    #[error(
        "tile coordinates out of range: tx={tx} (across={tiles_across}), ty={ty} (down={tiles_down}), band={band} (bands={bands})"
    )]
    TileOutOfRange {
        /// Requested tile column.
        tx: u32,
        /// Requested tile row.
        ty: u32,
        /// Requested 0-based band.
        band: u16,
        /// Tiles per row in the IFD.
        tiles_across: u32,
        /// Tiles per column in the IFD.
        tiles_down: u32,
        /// Samples per pixel in the IFD.
        bands: u16,
    },
}

impl TiffError {
    /// Classify this error into a high-level [`ErrorKind`] cause.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::UnsupportedSampleFormat { .. }
            | Self::UnsupportedCompression(_)
            | Self::UnsupportedPredictor(_)
            | Self::UnsupportedPredictorForSampleType { .. }
            | Self::UnsupportedPhotometric { .. }
            | Self::NotTiled
            | Self::MissingGeoTransform
            | Self::UnsupportedGcpGeoreferencing(_) => ErrorKind::Unsupported,
            Self::TileOutOfRange { .. } => ErrorKind::OutOfBounds,
            Self::NeedMoreBytes { .. }
            | Self::NeedRange { .. }
            | Self::InvalidHeader
            | Self::Corrupt(_) => ErrorKind::Corrupt,
        }
    }
}

/// Human-readable TIFF specification name for a `PhotometricInterpretation` (tag 262) code.
pub const fn photometric_name(code: u16) -> &'static str {
    match code {
        0 => "MinIsWhite",
        1 => "MinIsBlack",
        2 => "RGB",
        3 => "Palette",
        4 => "TransparencyMask",
        5 => "CMYK",
        6 => "YCbCr",
        8 => "CIELab",
        9 => "ICCLab",
        10 => "ITULab",
        32803 => "CFA",
        32844 => "LogL",
        32845 => "LogLuv",
        34892 => "LinearRaw",
        _ => "Unknown",
    }
}

/// Location of a tile within a TIFF/COG byte stream, returned by [`IfdMeta::tile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileLocation {
    /// Tile has stored compressed bytes at `[offset .. offset + len)`.
    Data {
        /// Absolute byte offset of the tile in the file.
        offset: u64,
        /// Stored (compressed) byte length.
        len: u32,
    },
    /// Tile coordinates are valid, but the tile is sparse (`byte_count == 0`, all nodata).
    Sparse,
}

impl TileLocation {
    /// Return the half-open byte range when `self` is [`Self::Data`] and `offset + len` does
    /// not overflow `u64`.
    #[inline]
    pub const fn byte_range(self) -> Option<Range<u64>> {
        match self {
            Self::Data { offset, len } => byte_range(offset, len as u64),
            Self::Sparse => None,
        }
    }
}

/// Pixel sample type stored in TIFF/COG rasters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleType {
    /// Boolean (1 byte per sample, 0 or 1).
    Bool,
    /// Unsigned 1-bit packed integer (TIFF `NBITS=1`, unpacked to `uint8` values `0`/`1`).
    Uint1,
    /// Unsigned 4-bit packed integer (TIFF `NBITS=4`, unpacked to `uint8` values `0..=15`).
    Uint4,
    /// Unsigned 8-bit integer (Sentinel-2 TCI, visual RGB, QA masks).
    Uint8,
    /// Signed 8-bit integer.
    Int8,
    /// Unsigned 12-bit packed integer (TIFF `NBITS=12`, unpacked to `uint16` values `0..=4095`).
    Uint12,
    /// Unsigned 16-bit integer (Landsat Collection 2, Sentinel-2 L2A).
    Uint16,
    /// Signed 16-bit integer (SRTM / Copernicus DEMs, MODIS).
    Int16,
    /// Unsigned 32-bit integer (classification / counts).
    Uint32,
    /// Signed 32-bit integer.
    Int32,
    /// Unsigned 64-bit integer.
    Uint64,
    /// Signed 64-bit integer.
    Int64,
    /// IEEE-754 16-bit half-precision float (GeoTIFF `NBITS=16` `SampleFormat=3`).
    Float16,
    /// IEEE-754 32-bit float (SAR RTC, DEMs, scientific COGs).
    Float32,
    /// IEEE-754 64-bit float (scientific / geodetic rasters).
    Float64,
    /// Complex signed 16-bit integer `(re: i16, im: i16)` (TIFF `SampleFormat=5`, 32 bpp).
    CInt16,
    /// Complex signed 32-bit integer `(re: i32, im: i32)` (TIFF `SampleFormat=5`, 64 bpp).
    CInt32,
    /// Complex IEEE-754 32-bit float `(re: f32, im: f32)` (TIFF `SampleFormat=6`, 64 bpp).
    CFloat32,
    /// Complex IEEE-754 64-bit float `(re: f64, im: f64)` (TIFF `SampleFormat=6`, 128 bpp).
    CFloat64,
}

impl SampleType {
    /// True for complex `(re, im)` sample types (`CInt16`, `CInt32`, `CFloat32`, `CFloat64`).
    #[inline(always)]
    pub const fn is_complex(self) -> bool {
        matches!(
            self,
            Self::CInt16 | Self::CInt32 | Self::CFloat32 | Self::CFloat64
        )
    }

    /// Byte width of a single scalar component (`2` for `CInt16`, `4` for `CInt32`/`CFloat32`,
    /// `8` for `CFloat64`, and equal to [`Self::bytes_per_sample`] for real types).
    #[inline(always)]
    pub const fn component_bytes(self) -> usize {
        match self {
            Self::CInt16 => 2,
            Self::CInt32 | Self::CFloat32 => 4,
            Self::CFloat64 => 8,
            _ => self.bytes_per_sample(),
        }
    }

    /// Storage width of one unpacked sample in bytes.
    #[inline(always)]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Bool | Self::Uint1 | Self::Uint4 | Self::Uint8 | Self::Int8 => 1,
            Self::Uint12 | Self::Uint16 | Self::Int16 | Self::Float16 => 2,
            Self::Uint32 | Self::Int32 | Self::Float32 | Self::CInt16 => 4,
            Self::Uint64 | Self::Int64 | Self::Float64 | Self::CInt32 | Self::CFloat32 => 8,
            Self::CFloat64 => 16,
        }
    }

    /// Packed byte width of one uncompressed scanline of `width` pixels × `bands_in_tile` samples.
    /// For sub-byte / packed types (`Uint1`, `Uint4`, `Uint12`), TIFF pads each row to a byte boundary.
    #[inline(always)]
    pub const fn row_bytes(self, width: usize, bands_in_tile: usize) -> Option<usize> {
        let Some(samples) = width.checked_mul(bands_in_tile) else {
            return None;
        };
        match self {
            Self::Uint1 => Some(samples.div_ceil(8)),
            Self::Uint4 => Some(samples.div_ceil(2)),
            Self::Uint12 => match samples.checked_mul(3) {
                Some(n) => Some(n.div_ceil(2)),
                None => None,
            },
            _ => samples.checked_mul(self.bytes_per_sample()),
        }
    }
}

/// TIFF byte order from the header (`II` little-endian, `MM` big-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteOrder {
    /// `II`: little-endian.
    Little,
    /// `MM`: big-endian.
    Big,
}

/// Raster block compression scheme (TIFF Tag 259).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Compression {
    /// Uncompressed (1).
    #[default]
    None,
    /// LZW (5).
    Lzw,
    /// JPEG (7).
    Jpeg,
    /// Deflate / zlib (8 or 32946).
    Deflate,
    /// PackBits (32773).
    PackBits,
    /// Zstandard (50000).
    Zstd,
    /// WebP (50001).
    Webp,
    /// JPEG XL (50002).
    Jxl,
    /// LERC (34887) without an additional codec.
    Lerc,
    /// LERC (34887) wrapped in Deflate.
    LercDeflate,
    /// LERC (34887) wrapped in Zstandard.
    LercZstd,
}

impl Compression {
    /// TIFF Tag 259 (`Compression`) numeric code.
    #[inline]
    pub const fn tiff_code(self) -> u16 {
        match self {
            Self::None => 1,
            Self::Lzw => 5,
            Self::Jpeg => 7,
            Self::Deflate => 8,
            Self::PackBits => 32773,
            Self::Lerc | Self::LercDeflate | Self::LercZstd => 34887,
            Self::Zstd => 50000,
            Self::Webp => 50001,
            Self::Jxl => 50002,
        }
    }
}

/// Mathematical predictor applied before compression / undone after decompression (TIFF Tag 317).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Predictor {
    /// No predictor (1).
    #[default]
    None,
    /// Horizontal integer differencing (2).
    HorizontalInt,
    /// Floating-point byte-shuffled differencing (3).
    FloatingPoint,
}

impl Predictor {
    /// TIFF Tag 317 (`Predictor`) numeric code (`1`, `2`, or `3`).
    #[inline]
    pub const fn tiff_code(self) -> u16 {
        match self {
            Self::None => 1,
            Self::HorizontalInt => 2,
            Self::FloatingPoint => 3,
        }
    }

    /// Human-readable name for this TIFF predictor.
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::HorizontalInt => "horizontal differencing",
            Self::FloatingPoint => "floating-point",
        }
    }

    /// Returns `true` if the decoder support `(self, sample_type)`.
    ///
    /// - `Predictor::None` (1) is valid for every sample type.
    /// - `Predictor::HorizontalInt` (2) is supported for byte-aligned integer, floating-point,
    ///   and complex sample types (8/16/32/64-bit), and NOT for sub-byte / packed 1-, 4-, or
    ///   12-bit samples (`Uint1`, `Uint4`, `Uint12`) or `Bool`.
    /// - `Predictor::FloatingPoint` (3) is supported ONLY for IEEE floating-point sample types
    ///   (`Float16`, `Float32`, `Float64`, `CFloat32`, `CFloat64`).
    #[inline]
    pub const fn is_supported_for(self, sample_type: SampleType) -> bool {
        match self {
            Self::None => true,
            Self::HorizontalInt => !matches!(
                sample_type,
                SampleType::Uint1 | SampleType::Uint4 | SampleType::Uint12 | SampleType::Bool
            ),
            Self::FloatingPoint => matches!(
                sample_type,
                SampleType::Float16
                    | SampleType::Float32
                    | SampleType::Float64
                    | SampleType::CFloat32
                    | SampleType::CFloat64
            ),
        }
    }
}

/// Descriptive TIFF sample type label including exact bit depth for diagnostic error messages.
#[inline]
pub const fn sample_type_label(sample_type: SampleType) -> &'static str {
    match sample_type {
        SampleType::Bool => "bool (1-bit boolean)",
        SampleType::Uint1 => "uint1 (1-bit unsigned integer)",
        SampleType::Uint4 => "uint4 (4-bit unsigned integer)",
        SampleType::Uint8 => "uint8 (8-bit unsigned integer)",
        SampleType::Int8 => "int8 (8-bit signed integer)",
        SampleType::Uint12 => "uint12 (12-bit unsigned integer)",
        SampleType::Uint16 => "uint16 (16-bit unsigned integer)",
        SampleType::Int16 => "int16 (16-bit signed integer)",
        SampleType::Uint32 => "uint32 (32-bit unsigned integer)",
        SampleType::Int32 => "int32 (32-bit signed integer)",
        SampleType::Uint64 => "uint64 (64-bit unsigned integer)",
        SampleType::Int64 => "int64 (64-bit signed integer)",
        SampleType::Float16 => "float16 (16-bit floating-point)",
        SampleType::Float32 => "float32 (32-bit floating-point)",
        SampleType::Float64 => "float64 (64-bit floating-point)",
        SampleType::CInt16 => "cint16 (complex 16-bit signed integer)",
        SampleType::CInt32 => "cint32 (complex 32-bit signed integer)",
        SampleType::CFloat32 => "cfloat32 (complex 32-bit floating-point)",
        SampleType::CFloat64 => "cfloat64 (complex 64-bit floating-point)",
    }
}

/// Sample storage order within a raster block (TIFF Tag 284).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanarConfig {
    /// Pixel-interleaved: `[b0, b1, b2, ...]` per pixel (TIFF value 1).
    Chunky,
    /// Band-separate: separate tile plane per band (TIFF value 2).
    Planar,
}

/// Optional YCbCr-to-RGB conversion parameters from TIFF tags 529 (`YCbCrCoefficients`) and 532
/// (`ReferenceBlackWhite`), stored as exact TIFF `RATIONAL` `(numerator, denominator)` pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YCbCrParams {
    /// `YCbCrCoefficients` (tag 529): `[LumaRed, LumaGreen, LumaBlue]`.
    /// Defaults to `[299/1000, 587/1000, 114/1000]` (ITU-R BT.601).
    pub coefficients: [(u32, u32); 3],
    /// `ReferenceBlackWhite` (tag 532):
    /// `[refBlackY, refWhiteY, refBlackCb, refWhiteCb, refBlackCr, refWhiteCr]`.
    /// Defaults to `[0/1, 255/1, 128/1, 255/1, 128/1, 255/1]` (8-bit full-range YCbCr).
    pub reference_black_white: [(u32, u32); 6],
}

impl YCbCrParams {
    /// TIFF 6.0 default `YCbCrCoefficients` (ITU-R BT.601: 0.299, 0.587, 0.114).
    pub const DEFAULT_COEFFICIENTS: [(u32, u32); 3] = [(299, 1000), (587, 1000), (114, 1000)];
    /// TIFF 6.0 default 8-bit YCbCr `ReferenceBlackWhite` (`[0, 255, 128, 255, 128, 255]`).
    pub const DEFAULT_REFERENCE_BLACK_WHITE: [(u32, u32); 6] =
        [(0, 1), (255, 1), (128, 1), (255, 1), (128, 1), (255, 1)];
}

impl Default for YCbCrParams {
    fn default() -> Self {
        Self {
            coefficients: Self::DEFAULT_COEFFICIENTS,
            reference_black_white: Self::DEFAULT_REFERENCE_BLACK_WHITE,
        }
    }
}

/// Self-contained block layout parameters read by `decode_tile` and its row-bounded
/// variants. Built once per IFD at parse time and borrowed with zero per-block copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLayout {
    /// Block width in pixels (image width for stripped layouts).
    pub tile_width: u32,
    /// Block height in pixels (`RowsPerStrip` for stripped layouts).
    pub tile_height: u32,
    /// Sample data type.
    pub sample_type: SampleType,
    /// Bands per pixel (`SamplesPerPixel`, tag 277).
    pub samples_per_pixel: u16,
    /// Chunky (interleaved) or planar band layout (tag 284).
    pub planar_config: PlanarConfig,
    /// Block compression (tag 259).
    pub compression: Compression,
    /// Predictor (tag 317).
    pub predictor: Predictor,
    /// File byte order.
    pub byte_order: ByteOrder,
    /// `PhotometricInterpretation` tag (262): 1=MinIsBlack, 2=RGB, 6=YCbCr, etc.
    pub photometric: u16,
    /// `ExtraSamples` tag (338): 1=AssociatedAlpha, 2=UnassociatedAlpha.
    pub extra_samples: Vec<u16>,
    /// Shared JPEG quantization/Huffman tables from tag 347 (`JPEGTables`).
    pub jpeg_tables: Option<Box<[u8]>>,
    /// True if this block comes from a strip-organized layout rather than tiled.
    pub is_stripped: bool,
    /// Optional non-default YCbCr conversion parameters from tags 529 (`YCbCrCoefficients`)
    /// and 532 (`ReferenceBlackWhite`) for non-JPEG YCbCr rasters.
    pub ycbcr: Option<YCbCrParams>,
}

/// Self-contained block layout parameters for an internal transparency mask block
/// (`NewSubfileType & 4 != 0`), borrowed by a mask-tile decoder (e.g. cogzilla's `decode_mask_tile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskBlockLayout {
    /// Block width in pixels (image width for stripped layouts).
    pub tile_width: u32,
    /// Block height in pixels (`RowsPerStrip` for stripped layouts).
    pub tile_height: u32,
    /// Bits per sample (tag 258).
    pub bits_per_sample: u16,
    /// Block compression (tag 259).
    pub compression: Compression,
    /// Predictor (tag 317).
    pub predictor: Predictor,
}

/// Compact metadata for an internal transparency mask IFD (`NewSubfileType & 4 != 0`),
/// e.g. GDAL's 1-bit or 8-bit `GDAL_TIFF_INTERNAL_MASK` paired with JPEG/YCbCr COGs.
#[derive(Debug, Clone)]
pub struct MaskIfdMeta {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Block width in pixels (image width for stripped layouts).
    pub tile_width: u32,
    /// Block height in pixels (`RowsPerStrip` for stripped layouts).
    pub tile_height: u32,
    /// Number of block columns.
    pub tiles_across: u32,
    /// Number of block rows (per plane).
    pub tiles_down: u32,
    /// Bits per sample (tag 258).
    pub bits_per_sample: u16,
    /// Block compression (tag 259).
    pub compression: Compression,
    /// Predictor (tag 317).
    pub predictor: Predictor,
    /// True if strip-organized rather than tiled.
    pub is_stripped: bool,
    /// Prebuilt codec layout borrowed by a mask-tile decoder with zero per-block copy.
    pub layout: MaskBlockLayout,
    /// Block byte offsets (`TileOffsets` / `StripOffsets`).
    pub tile_offsets: Box<[u64]>,
    /// Block byte counts (`TileByteCounts` / `StripByteCounts`); `0` means sparse.
    pub tile_byte_counts: Box<[u32]>,
}

impl MaskIfdMeta {
    /// Actual row count stored in mask block `mask_idx` (shorter for the final strip).
    #[inline(always)]
    pub fn block_height(&self, mask_idx: usize) -> u32 {
        if !self.is_stripped || self.tiles_across == 0 {
            return self.tile_height;
        }
        let ty = (mask_idx as u32) / self.tiles_across;
        let row_start = ty.saturating_mul(self.tile_height);
        self.height
            .saturating_sub(row_start)
            .min(self.tile_height)
            .max(1)
    }

    /// Return `(offset, len)` for a populated mask tile, or `None` when out of bounds or sparse.
    ///
    /// Prefer [`Self::tile_byte_range_checked`] for a half-open [`Range<u64>`].
    #[inline(always)]
    pub fn tile_byte_range(&self, tile_idx: usize) -> Option<(u64, u32)> {
        let count = *self.tile_byte_counts.get(tile_idx)?;
        if count == 0 {
            return None;
        }
        let offset = *self.tile_offsets.get(tile_idx)?;
        Some((offset, count))
    }

    /// Return the checked half-open [`Range<u64>`] for a populated mask tile,
    /// or `None` when out of bounds, sparse (`byte_count == 0`), or `offset + len` overflows `u64`.
    #[inline]
    pub fn tile_byte_range_checked(&self, tile_idx: usize) -> Option<Range<u64>> {
        let (offset, len) = self.tile_byte_range(tile_idx)?;
        byte_range(offset, u64::from(len))
    }
}

/// Compact metadata for a single IFD (full resolution or overview) of a COG.
#[derive(Debug, Clone)]
pub struct IfdMeta {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Block width in pixels (image width for stripped layouts).
    pub tile_width: u32,
    /// Block height in pixels (`RowsPerStrip` for stripped layouts).
    pub tile_height: u32,
    /// Number of block columns.
    pub tiles_across: u32,
    /// Number of block rows (per plane).
    pub tiles_down: u32,
    /// Sample data type.
    pub sample_type: SampleType,
    /// Bands per pixel (`SamplesPerPixel`, tag 277).
    pub samples_per_pixel: u16,
    /// Chunky (interleaved) or planar band layout (tag 284).
    pub planar_config: PlanarConfig,
    /// Block compression (tag 259).
    pub compression: Compression,
    /// Predictor (tag 317).
    pub predictor: Predictor,
    /// PhotometricInterpretation tag (262): 1=MinIsBlack, 2=RGB, 6=YCbCr, etc.
    pub photometric: u16,
    /// ExtraSamples tag (338): 1=AssociatedAlpha, 2=UnassociatedAlpha.
    pub extra_samples: Vec<u16>,
    /// Shared JPEG quantization/Huffman tables from tag 347 (`JPEGTables`) for abbreviated JPEG tiles.
    pub jpeg_tables: Option<Box<[u8]>>,
    /// Optional internal transparency mask IFD (`NewSubfileType & 4 != 0`) matching this IFD's dimensions.
    pub mask_ifd: Option<Box<MaskIfdMeta>>,
    /// True if this IFD is strip-organized (`StripOffsets`/`RowsPerStrip`) rather than tiled.
    pub is_stripped: bool,
    /// Prebuilt codec layout borrowed by a tile decoder with zero per-block copy.
    pub layout: BlockLayout,
    /// Pixel `(col, row)` to CRS `(x, y)` transform for this IFD.
    pub pixel_to_crs: Affine2D,
    /// Inverse of [`Self::pixel_to_crs`].
    pub crs_to_pixel: Affine2D,
    /// Optional order 2–3 polynomial warp for nonlinear GCP-georeferenced files.
    /// Always `None` on normal geotransform COGs and affine-exact GCP files (zero hot-path overhead).
    pub gcp_poly: Option<Box<GcpPoly>>,
    /// Flat array of tile byte offsets.
    /// For Chunky: length = `tiles_across * tiles_down`.
    /// For Planar: length = `samples_per_pixel * tiles_across * tiles_down`.
    pub tile_offsets: Box<[u64]>,
    /// Flat array of compressed tile byte counts. `0` indicates a sparse all-nodata tile.
    pub tile_byte_counts: Box<[u32]>,
}

impl IfdMeta {
    /// Total heap bytes retained by this IFD's variable-length metadata tables (`tile_offsets`,
    /// `tile_byte_counts`, `extra_samples`, `jpeg_tables`, and their retained copies in `layout`).
    #[inline]
    pub fn retained_meta_bytes(&self) -> usize {
        self.tile_offsets
            .len()
            .saturating_mul(core::mem::size_of::<u64>())
            .saturating_add(
                self.tile_byte_counts
                    .len()
                    .saturating_mul(core::mem::size_of::<u32>()),
            )
            .saturating_add(
                self.extra_samples
                    .len()
                    .saturating_mul(core::mem::size_of::<u16>()),
            )
            .saturating_add(
                self.layout
                    .extra_samples
                    .len()
                    .saturating_mul(core::mem::size_of::<u16>()),
            )
            .saturating_add(self.jpeg_tables.as_ref().map_or(0, |b| b.len()))
            .saturating_add(self.layout.jpeg_tables.as_ref().map_or(0, |b| b.len()))
    }

    /// Actual row count stored in block `tile_idx`.
    /// Tiled TIFFs always store `tile_height` rows per tile (padded on the bottom edge),
    /// whereas stripped TIFFs store `min(tile_height, height - strip_row * tile_height)`
    /// rows in the final strip of each plane.
    #[inline(always)]
    pub fn block_height(&self, tile_idx: u32) -> u32 {
        let tile_height = self.layout.tile_height;
        if !self.layout.is_stripped || self.tiles_across == 0 || self.tiles_down == 0 {
            return tile_height;
        }
        let per_plane = self.tiles_across * self.tiles_down;
        let xy = tile_idx % per_plane;
        let ty = xy / self.tiles_across;
        let y0 = ty.saturating_mul(tile_height);
        self.height.saturating_sub(y0).min(tile_height).max(1)
    }

    /// Tile linear index in `tile_offsets` / `tile_byte_counts`.
    /// For `Chunky`, `band` is ignored (all bands live in the same tile).
    /// For `Planar`, `band` is 0-based (`0..samples_per_pixel`).
    ///
    /// Coordinates are not bounds-checked. Arithmetic is checked: if the index overflows `usize`
    /// this returns `usize::MAX`, which never addresses a real tile, instead of wrapping onto an
    /// unrelated one. Prefer [`Self::checked_tile_index`] or [`Self::tile`].
    #[inline(always)]
    pub fn tile_index(&self, tx: u32, ty: u32, band: u16) -> usize {
        self.unchecked_bounds_tile_index(tx, ty, band)
            .unwrap_or(usize::MAX)
    }

    /// Locate the byte range of tile `(tx, ty, band)` in the TIFF stream.
    ///
    /// Distinguishes out-of-range coordinates (`Err(TiffError::TileOutOfRange { .. })`) from a
    /// valid sparse tile (`Ok(TileLocation::Sparse)`) and a populated tile
    /// (`Ok(TileLocation::Data { offset, len })`).
    ///
    /// For [`PlanarConfig::Chunky`], all bands live in the same tile, so any valid `band` in
    /// `0..samples_per_pixel` resolves to that tile. For [`PlanarConfig::Planar`], `band` selects
    /// the 0-based band plane.
    #[inline]
    pub fn tile(&self, tx: u32, ty: u32, band: u16) -> Result<TileLocation, TiffError> {
        let out_of_range = || TiffError::TileOutOfRange {
            tx,
            ty,
            band,
            tiles_across: self.tiles_across,
            tiles_down: self.tiles_down,
            bands: self.samples_per_pixel,
        };
        if tx >= self.tiles_across || ty >= self.tiles_down || band >= self.samples_per_pixel {
            return Err(out_of_range());
        }
        let idx = self
            .checked_tile_index(tx, ty, band)
            .ok_or_else(out_of_range)?;
        let count = *self.tile_byte_counts.get(idx).ok_or_else(out_of_range)?;
        let offset = *self.tile_offsets.get(idx).ok_or_else(out_of_range)?;
        if count == 0 {
            Ok(TileLocation::Sparse)
        } else {
            Ok(TileLocation::Data { offset, len: count })
        }
    }

    /// Checked linear tile index in `tile_offsets` / `tile_byte_counts`.
    ///
    /// Returns `None` when `tx`, `ty`, or `band` is outside the tile grid / band count, or when
    /// the index arithmetic would overflow `usize` (e.g. large planar grids on 32-bit targets).
    /// The returned index is not guaranteed to be in bounds of `tile_offsets` for hand-built
    /// [`IfdMeta`] values; use [`Self::tile`] for a fully validated lookup.
    #[inline]
    pub fn checked_tile_index(&self, tx: u32, ty: u32, band: u16) -> Option<usize> {
        if tx >= self.tiles_across || ty >= self.tiles_down || band >= self.samples_per_pixel {
            return None;
        }
        self.unchecked_bounds_tile_index(tx, ty, band)
    }

    /// Linear tile index with checked arithmetic but no coordinate bounds check.
    #[inline]
    fn unchecked_bounds_tile_index(&self, tx: u32, ty: u32, band: u16) -> Option<usize> {
        let tiles_across = usize::try_from(self.tiles_across).ok()?;
        let tiles_down = usize::try_from(self.tiles_down).ok()?;
        let tx = usize::try_from(tx).ok()?;
        let ty = usize::try_from(ty).ok()?;
        let xy = ty.checked_mul(tiles_across)?.checked_add(tx)?;
        match self.layout.planar_config {
            PlanarConfig::Chunky => Some(xy),
            PlanarConfig::Planar => {
                let per_plane = tiles_across.checked_mul(tiles_down)?;
                usize::from(band).checked_mul(per_plane)?.checked_add(xy)
            }
        }
    }

    /// Return `(offset, len)` for a populated tile `(tx, ty, band)` (0-based `band`), or `None`
    /// when out of bounds or sparse (`byte_count == 0`).
    ///
    /// Prefer [`Self::tile_byte_range_checked`] or [`Self::tile`] + [`TileLocation::byte_range`]
    /// for a half-open [`Range<u64>`].
    #[inline(always)]
    pub fn tile_byte_range(&self, tx: u32, ty: u32, band: u16) -> Option<(u64, u32)> {
        let idx = self.checked_tile_index(tx, ty, band)?;
        let count = *self.tile_byte_counts.get(idx)?;
        if count == 0 {
            return None;
        }
        let offset = *self.tile_offsets.get(idx)?;
        Some((offset, count))
    }

    /// Return the checked half-open [`Range<u64>`] for a populated tile
    /// `(tx, ty, band)` (0-based `band`), or `None` when out of bounds, sparse, or when tile-index
    /// or `offset + len` arithmetic overflows.
    #[inline]
    pub fn tile_byte_range_checked(&self, tx: u32, ty: u32, band: u16) -> Option<Range<u64>> {
        let (offset, len) = self.tile_byte_range(tx, ty, band)?;
        byte_range(offset, u64::from(len))
    }

    /// Resolution magnitude in CRS units per pixel `(abs(scale_x), abs(scale_y))`.
    #[inline(always)]
    pub fn pixel_resolution(&self) -> (f64, f64) {
        let rx = crate::math::sqrt(
            self.pixel_to_crs.a * self.pixel_to_crs.a + self.pixel_to_crs.d * self.pixel_to_crs.d,
        );
        let ry = crate::math::sqrt(
            self.pixel_to_crs.b * self.pixel_to_crs.b + self.pixel_to_crs.e * self.pixel_to_crs.e,
        );
        (rx, ry)
    }

    /// Map pixel `(col, row)` to source CRS `(x, y)`, using the polynomial GCP warp when present.
    #[inline(always)]
    pub fn pixel_to_crs_pt(&self, col: f64, row: f64) -> (f64, f64) {
        if let Some(poly) = self.gcp_poly.as_deref() {
            poly.pixel_to_crs(col, row)
        } else {
            self.pixel_to_crs.forward(col, row)
        }
    }

    /// Map source CRS `(x, y)` to pixel `(col, row)`, using the polynomial GCP warp when present.
    #[inline(always)]
    pub fn crs_to_pixel_pt(&self, x: f64, y: f64) -> (f64, f64) {
        if let Some(poly) = self.gcp_poly.as_deref() {
            poly.crs_to_pixel(x, y)
        } else {
            self.crs_to_pixel.forward(x, y)
        }
    }
}

/// Source of the primary image's georeferencing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Georef {
    /// Affine geotransform (ModelPixelScale/Tiepoint or ModelTransformation).
    Affine,
    /// Maximum pixel residual of the ground control point fit.
    Gcp {
        /// Maximum pixel residual of the fit.
        residual_px: f64,
    },
    /// Only an RPC00B camera model is available.
    RpcOnly,
    /// Whether RPC metadata was present but could not georeference the image.
    None {
        /// `true` when RPC metadata was present but unusable.
        rpc_unusable: bool,
    },
}

/// Complete parsed metadata index for a single Cloud Optimized GeoTIFF (COG).
#[derive(Debug, Clone)]
pub struct CogIndex {
    /// File byte order from the header.
    pub byte_order: ByteOrder,
    /// `true` for BigTIFF (magic 43).
    pub is_bigtiff: bool,
    /// Source of the primary image's georeferencing.
    pub georef: Georef,
    /// Parsed & validated RPC00B rational polynomial camera model (from Tag 50844, Tag 42112,
    /// `.RPB` sidecar, or STAC `rpc:*` fallback).
    pub rpc: Option<Box<RpcCoeffs>>,
    /// Byte offset of the main (first) IFD read from the TIFF/BigTIFF header.
    pub main_ifd_offset: u64,
    /// Byte offsets of each image IFD corresponding 1:1 with `ifds`.
    pub ifd_offsets: Vec<u64>,
    /// `None` means no explicit GDAL_NODATA tag (NaN is still always treated as nodata).
    /// `Some(v)` where `v.is_nan()` means explicit NaN nodata; finite `v` means sentinel nodata.
    pub nodata: Option<f32>,
    /// Full-precision `f64` GDAL_NODATA value for wide sample types (`Uint32`/`Int32`/`Uint64`/`Int64`/`Float64`).
    pub nodata_f64: Option<f64>,
    /// Exact 64-bit signed integer `GDAL_NODATA` when the tag string parses cleanly as `i64`.
    pub nodata_i64: Option<i64>,
    /// Exact 64-bit unsigned integer `GDAL_NODATA` when the tag string parses cleanly as `u64`.
    pub nodata_u64: Option<u64>,
    /// Raw `GDAL_NODATA` tag string when present and non-empty but lacking any parseable numeric
    /// prefix (e.g. `"none"`), preserved so callers can inspect or report it instead of silently
    /// dropping it.
    pub nodata_raw: Option<String>,
    /// Per-band scale factors parsed from `GDAL_METADATA` (defaults to `1.0` per band).
    pub scales: Vec<f32>,
    /// Per-band additive offsets parsed from `GDAL_METADATA` (defaults to `0.0` per band).
    pub offsets: Vec<f32>,
    /// Full `f64` precision scale factors parsed from `GDAL_METADATA`.
    pub scales_f64: Vec<f64>,
    /// Full `f64` precision additive offsets parsed from `GDAL_METADATA`.
    pub offsets_f64: Vec<f64>,
    /// Per-band GDAL metadata key/value tags parsed from `GDAL_METADATA` (`sample="k"`).
    pub band_metadata: Vec<Vec<(String, String)>>,
    /// Optional per-band descriptions parsed from `GDAL_METADATA` (`name="DESCRIPTION"`).
    pub band_descriptions: Vec<String>,
    /// Optional embedded TIFF palette (Tag 320 `ColorMap`) as RGBA entries `[r, g, b, 255]`.
    pub color_map: Option<Vec<[u8; 4]>>,
    /// Decoded GeoKey directory of the main IFD.
    pub geo_keys: GeoKeys,
    /// IFDs sorted from highest resolution (index 0) to lowest resolution overview. Shared via
    /// `Arc` so cloning the index does not copy the tile tables.
    pub ifds: alloc::sync::Arc<[IfdMeta]>,
}

impl CogIndex {
    /// Source of the primary image's georeferencing.
    pub fn georef(&self) -> Georef {
        self.georef
    }

    /// `true` unless the georeference is [`Georef::None`].
    pub fn is_georeferenced(&self) -> bool {
        !matches!(self.georef, Georef::None { .. })
    }

    /// `true` for affine or GCP georeferencing (a pixel-to-CRS transform exists).
    pub fn has_geo_transform(&self) -> bool {
        matches!(self.georef, Georef::Affine | Georef::Gcp { .. })
    }

    /// Maximum GCP fit residual in pixels when georeferenced by GCPs.
    pub fn gcp_residual_px(&self) -> Option<f64> {
        match self.georef {
            Georef::Gcp { residual_px } => Some(residual_px),
            _ => None,
        }
    }

    /// `true` when RPC metadata was present but could not georeference the image.
    pub fn has_unusable_rpc(&self) -> bool {
        matches!(self.georef, Georef::None { rpc_unusable: true })
    }

    /// Canonical EPSG code from [`Self::geo_keys`], or `None` when the CRS is user-defined
    /// (`32767`), unspecified (`0` or absent), or a custom projection.
    ///
    /// When `projected_cs_type` is `Some(32767)` (user-defined projected CRS), returns `None`
    /// rather than falling back to `geographic_type`, which in GeoTIFF names only the base
    /// datum of the custom projection.
    #[inline]
    pub fn epsg(&self) -> Option<u16> {
        const USER_DEFINED: u16 = 32767;
        if let Some(pcs) = self.geo_keys.projected_cs_type {
            return (pcs != 0 && pcs != USER_DEFINED).then_some(pcs);
        }
        if self.geo_keys.model_type == Some(1) {
            return None;
        }
        if self.geo_keys.geographic_type == Some(4326) && self.geo_keys.vertical_type == Some(4979)
        {
            return Some(4979);
        }
        self.geo_keys
            .geographic_type
            .filter(|&gcs| gcs != 0 && gcs != USER_DEFINED)
    }

    /// Full-resolution (first) image IFD.
    ///
    /// # Panics
    ///
    /// Panics if `ifds` is empty. Indices returned by this crate's parsers are never empty, but
    /// `ifds` is a public field; use [`Self::try_full_res`] for hand-built or mutated indices.
    #[inline(always)]
    pub fn full_res(&self) -> &IfdMeta {
        &self.ifds[0]
    }

    /// Full-resolution (first) image IFD, or `None` if `ifds` is empty.
    #[inline(always)]
    pub fn try_full_res(&self) -> Option<&IfdMeta> {
        self.ifds.first()
    }

    /// Resolve the `f64` scale factor for 0-based `band`, using [`Self::scales_f64`] as the
    /// primary precision source.
    ///
    /// Preserves compatibility with callers that manually construct or mutate only
    /// [`Self::scales`]: falls back to `f64::from(self.scales[band])` when `scales_f64` has no
    /// entry for `band` or still holds the default `1.0` while `scales[band]` was set to a
    /// non-default value.
    #[inline]
    pub fn band_scale_f64(&self, band: usize) -> f64 {
        match (
            self.scales_f64.get(band).copied(),
            self.scales.get(band).copied(),
        ) {
            (Some(s64), Some(s32)) if s64 == 1.0 && s32 != 1.0 => f64::from(s32),
            (Some(s64), _) => s64,
            (None, Some(s32)) => f64::from(s32),
            (None, None) => 1.0,
        }
    }

    /// Resolve the `f64` additive offset for 0-based `band`, using [`Self::offsets_f64`] as the
    /// primary precision source.
    ///
    /// Preserves compatibility with callers that manually construct or mutate only
    /// [`Self::offsets`]: falls back to `f64::from(self.offsets[band])` when `offsets_f64` has no
    /// entry for `band` or still holds the default `0.0` while `offsets[band]` was set to a
    /// non-default value.
    #[inline]
    pub fn band_offset_f64(&self, band: usize) -> f64 {
        match (
            self.offsets_f64.get(band).copied(),
            self.offsets.get(band).copied(),
        ) {
            (Some(o64), Some(o32)) if o64 == 0.0 && o32 != 0.0 => f64::from(o32),
            (Some(o64), _) => o64,
            (None, Some(o32)) => f64::from(o32),
            (None, None) => 0.0,
        }
    }

    /// Select the best overview IFD for a target pixel resolution `(target_rx, target_ry)` in source CRS.
    /// Picks the coarsest overview whose resolution is `<= target * 1.05` (matching GDAL/rio-tiler
    /// so we never alias by picking an overly coarse overview, nor over-fetch full-res when zoomed out).
    pub fn select_ifd(&self, target_rx: f64, target_ry: f64) -> usize {
        let target = target_rx.min(target_ry);
        if !target.is_finite() || target <= 0.0 {
            return self.ifds.len().saturating_sub(1);
        }
        let mut best = 0usize;
        for (i, ifd) in self.ifds.iter().enumerate().skip(1) {
            let (rx, ry) = ifd.pixel_resolution();
            let res = rx.max(ry);
            if res <= target * 1.05 {
                best = i;
            } else {
                break;
            }
        }
        best
    }

    /// Attach or override `RpcCoeffs` (e.g. from STAC `rpc:*` metadata or a `.RPB` sidecar).
    /// Without a GeoTransform or GCPs, use the RPC tangent for overview selection.
    pub fn attach_rpc(&mut self, rpc: RpcCoeffs) {
        let valid = rpc.is_valid();
        if self.has_geo_transform() {
            if valid {
                self.rpc = Some(Box::new(rpc));
            }
            return;
        }

        let Some(base_aff) = valid.then(|| rpc.nominal_tangent_affine()).flatten() else {
            if matches!(self.georef, Georef::None { .. }) {
                self.georef = Georef::None { rpc_unusable: true };
            }
            return;
        };
        // Compute every IFD's (affine, inverse) pair up front so a singular overview affine
        // rejects the RPC as a whole instead of leaving `georef`/`rpc`/`ifds` half-updated.
        let mut pairs: Vec<(Affine2D, Affine2D)> = Vec::with_capacity(self.ifds.len());
        if !self.ifds.is_empty() {
            let bw = self.ifds[0].width.max(1) as f64;
            let bh = self.ifds[0].height.max(1) as f64;
            for ifd in self.ifds.iter() {
                let scale_x = bw / (ifd.width.max(1) as f64);
                let scale_y = bh / (ifd.height.max(1) as f64);
                let aff = Affine2D {
                    a: base_aff.a * scale_x,
                    b: base_aff.b * scale_y,
                    c: base_aff.c,
                    d: base_aff.d * scale_x,
                    e: base_aff.e * scale_y,
                    f: base_aff.f,
                };
                let Some(inv) = aff.invert() else {
                    if matches!(self.georef, Georef::None { .. }) {
                        self.georef = Georef::None { rpc_unusable: true };
                    }
                    return;
                };
                pairs.push((aff, inv));
            }
        }
        self.georef = Georef::RpcOnly;
        self.rpc = Some(Box::new(rpc));
        if !pairs.is_empty() {
            let mut updated: Vec<IfdMeta> = self.ifds.iter().cloned().collect();
            for (ifd, (aff, inv)) in updated.iter_mut().zip(pairs) {
                ifd.pixel_to_crs = aff;
                ifd.crs_to_pixel = inv;
            }
            self.ifds = updated.into();
        }
    }
}

#[cfg(test)]
mod tests;
