//! Layout vocabulary ([`SampleType`], [`Compression`], [`Predictor`], ...), byte ranges, and the
//! per-IFD types [`Ifd`] / [`MaskIfd`] with their [`BlockLayout`] / [`MaskBlockLayout`].

#[allow(unused_imports)]
use crate::prelude::*;

use core::fmt;
use core::iter::FusedIterator;
use core::ops::Range;

use crate::error::TiffError;
use crate::geo::PixelTransform;

/// Half-open byte range `[start, end)` in a file. `Copy`, unlike [`Range<u64>`]; convert with
/// [`From`] when an API wants a `Range`.
#[derive(Debug, Clone, Copy, Eq)]
pub struct ByteRange {
    start: u64,
    end: u64,
    required_end: u64,
}

// Fetch hints do not change the identity of a file interval, including across a
// Range<u64> round trip.
impl PartialEq for ByteRange {
    fn eq(&self, other: &Self) -> bool {
        (self.start, self.end) == (other.start, other.end)
    }
}

impl Ord for ByteRange {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        (self.start, self.end).cmp(&(other.start, other.end))
    }
}

impl PartialOrd for ByteRange {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl core::hash::Hash for ByteRange {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        (self.start, self.end).hash(state);
    }
}

impl ByteRange {
    /// `[start, end)`, or `None` when `start > end`.
    ///
    /// Prefer [`Self::from_offset_len`] when you have an offset and byte length rather than
    /// inclusive-start / exclusive-end bounds.
    #[inline]
    #[must_use]
    pub const fn from_start_end(start: u64, end: u64) -> Option<Self> {
        if start <= end {
            Some(Self {
                start,
                end,
                required_end: end,
            })
        } else {
            None
        }
    }

    /// `[offset, offset + len)`, or `None` when the end overflows `u64`.
    #[inline]
    #[must_use]
    pub const fn from_offset_len(offset: u64, len: u64) -> Option<Self> {
        match offset.checked_add(len) {
            Some(end) => Some(Self {
                start: offset,
                end,
                required_end: end,
            }),
            None => None,
        }
    }

    /// Inclusive start offset.
    #[inline]
    pub const fn start(self) -> u64 {
        self.start
    }

    /// Exclusive end offset.
    #[inline]
    pub const fn end(self) -> u64 {
        self.end
    }

    /// Exclusive end of the required prefix. Equals [`Self::end`] except for
    /// speculative IFD reads from [`crate::Parse::Incomplete`]. Converting to
    /// [`Range<u64>`] preserves the requested bounds but discards this hint.
    pub const fn required_end(self) -> u64 {
        self.required_end
    }

    pub(crate) fn prefetch_to(self, end: u64) -> Self {
        Self {
            end: self.end.max(end),
            ..self
        }
    }

    /// Length in bytes.
    #[inline]
    pub const fn len(self) -> u64 {
        self.end - self.start
    }

    /// `true` when the range covers no bytes.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

impl From<ByteRange> for Range<u64> {
    #[inline]
    fn from(r: ByteRange) -> Self {
        r.start..r.end
    }
}

impl TryFrom<Range<u64>> for ByteRange {
    type Error = TiffError;

    #[inline]
    fn try_from(r: Range<u64>) -> Result<Self, Self::Error> {
        Self::from_start_end(r.start, r.end)
            .ok_or(TiffError::corrupt("byte range start exceeds end"))
    }
}

impl fmt::Display for ByteRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}..{})", self.start, self.end)
    }
}

/// A tile or strip in TIFF storage order, including sparse blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tile {
    /// Zero-based column.
    pub tx: u32,
    /// Zero-based row.
    pub ty: u32,
    /// Zero-based band for planar images, or zero for chunky images and masks.
    pub plane: u16,
    /// Stored bytes, or `None` for a sparse block.
    pub bytes: Option<ByteRange>,
}

/// Location of a tile within a TIFF/COG byte stream, returned by [`Ifd::tile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TileLocation {
    /// The tile's stored (compressed) bytes.
    Data(ByteRange),
    /// The tile coordinates are valid but no bytes are stored (`byte_count == 0`, all nodata).
    Sparse,
}

impl TileLocation {
    /// The byte range for [`Self::Data`], `None` for [`Self::Sparse`].
    #[inline]
    pub const fn byte_range(self) -> Option<ByteRange> {
        match self {
            Self::Data(r) => Some(r),
            Self::Sparse => None,
        }
    }
}

/// Pixel sample type stored in TIFF/COG rasters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SampleType {
    /// Unsigned 1-bit packed integer (TIFF `NBITS=1`, unpacked to `uint8` values `0`/`1`).
    Uint1,
    /// Unsigned 4-bit packed integer (TIFF `NBITS=4`, unpacked to `uint8` values `0..=15`).
    Uint4,
    /// Unsigned 8-bit integer.
    Uint8,
    /// Signed 8-bit integer.
    Int8,
    /// Unsigned 12-bit packed integer (TIFF `NBITS=12`, unpacked to `uint16` values `0..=4095`).
    Uint12,
    /// Unsigned 16-bit integer.
    Uint16,
    /// Signed 16-bit integer.
    Int16,
    /// Unsigned 32-bit integer.
    Uint32,
    /// Signed 32-bit integer.
    Int32,
    /// Unsigned 64-bit integer.
    Uint64,
    /// Signed 64-bit integer.
    Int64,
    /// IEEE-754 16-bit half-precision float.
    Float16,
    /// IEEE-754 32-bit float.
    Float32,
    /// IEEE-754 64-bit float.
    Float64,
    /// Complex signed 16-bit integer `(re: i16, im: i16)` (`SampleFormat=5`, 32 bpp).
    CInt16,
    /// Complex signed 32-bit integer `(re: i32, im: i32)` (`SampleFormat=5`, 64 bpp).
    CInt32,
    /// Complex IEEE-754 32-bit float `(re: f32, im: f32)` (`SampleFormat=6`, 64 bpp).
    CFloat32,
    /// Complex IEEE-754 64-bit float `(re: f64, im: f64)` (`SampleFormat=6`, 128 bpp).
    CFloat64,
}

impl SampleType {
    /// True for complex `(re, im)` sample types.
    #[inline]
    pub const fn is_complex(self) -> bool {
        matches!(
            self,
            Self::CInt16 | Self::CInt32 | Self::CFloat32 | Self::CFloat64
        )
    }

    /// Byte width of a single scalar component (`2` for `CInt16`, `4` for `CInt32`/`CFloat32`,
    /// `8` for `CFloat64`, and equal to [`Self::bytes_per_sample`] for real types).
    #[inline]
    pub const fn component_bytes(self) -> usize {
        match self {
            Self::CInt16 => 2,
            Self::CInt32 | Self::CFloat32 => 4,
            Self::CFloat64 => 8,
            _ => self.bytes_per_sample(),
        }
    }

    /// Storage width of one unpacked sample in bytes.
    #[inline]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Uint1 | Self::Uint4 | Self::Uint8 | Self::Int8 => 1,
            Self::Uint12 | Self::Uint16 | Self::Int16 | Self::Float16 => 2,
            Self::Uint32 | Self::Int32 | Self::Float32 | Self::CInt16 => 4,
            Self::Uint64 | Self::Int64 | Self::Float64 | Self::CInt32 | Self::CFloat32 => 8,
            Self::CFloat64 => 16,
        }
    }

    /// Packed byte width of one uncompressed scanline of `width` pixels × `bands_in_block`
    /// samples. Sub-byte / packed types (`Uint1`, `Uint4`, `Uint12`) pad each row to a byte.
    #[inline]
    pub const fn row_bytes(self, width: usize, bands_in_block: usize) -> Option<usize> {
        let Some(samples) = (width as u128).checked_mul(bands_in_block as u128) else {
            return None;
        };
        let bytes = match self {
            Self::Uint1 => samples.div_ceil(8),
            Self::Uint4 => samples.div_ceil(2),
            Self::Uint12 => {
                // ceil(samples * 3 / 2) == samples + ceil(samples / 2), avoiding * 3 overflow.
                let Some(n) = samples.checked_add(samples.div_ceil(2)) else {
                    return None;
                };
                n
            }
            _ => {
                let Some(n) = samples.checked_mul(self.bytes_per_sample() as u128) else {
                    return None;
                };
                n
            }
        };
        if bytes <= usize::MAX as u128 {
            Some(bytes as usize)
        } else {
            None
        }
    }
}

impl fmt::Display for SampleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Uint1 => "uint1 (1-bit unsigned integer)",
            Self::Uint4 => "uint4 (4-bit unsigned integer)",
            Self::Uint8 => "uint8 (8-bit unsigned integer)",
            Self::Int8 => "int8 (8-bit signed integer)",
            Self::Uint12 => "uint12 (12-bit unsigned integer)",
            Self::Uint16 => "uint16 (16-bit unsigned integer)",
            Self::Int16 => "int16 (16-bit signed integer)",
            Self::Uint32 => "uint32 (32-bit unsigned integer)",
            Self::Int32 => "int32 (32-bit signed integer)",
            Self::Uint64 => "uint64 (64-bit unsigned integer)",
            Self::Int64 => "int64 (64-bit signed integer)",
            Self::Float16 => "float16 (16-bit floating-point)",
            Self::Float32 => "float32 (32-bit floating-point)",
            Self::Float64 => "float64 (64-bit floating-point)",
            Self::CInt16 => "cint16 (complex 16-bit signed integer)",
            Self::CInt32 => "cint32 (complex 32-bit signed integer)",
            Self::CFloat32 => "cfloat32 (complex 32-bit floating-point)",
            Self::CFloat64 => "cfloat64 (complex 64-bit floating-point)",
        })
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

impl fmt::Display for ByteOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Little => "little",
            Self::Big => "big",
        })
    }
}

/// TIFF container variant from the header magic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TiffVariant {
    /// Classic TIFF (magic 42, 32-bit offsets).
    Classic,
    /// BigTIFF (magic 43, 64-bit offsets).
    Big,
}

impl fmt::Display for TiffVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Classic => "classic",
            Self::Big => "big",
        })
    }
}

/// Raster block compression scheme (TIFF tag 259).
///
/// Codes without a named variant parse as [`Self::Other`]: this crate never decodes pixels, so
/// rejecting a codec is left to the decoder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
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
    /// JPEG XL (50002 or 52546).
    Jxl,
    /// LERC (34887) without an additional codec.
    Lerc,
    /// LERC (34887) wrapped in Deflate.
    LercDeflate,
    /// LERC (34887) wrapped in Zstandard.
    LercZstd,
    /// Any other tag 259 value.
    Other(u16),
}

impl Compression {
    /// Map a TIFF tag 259 (`Compression`) numeric code (before `LercParameters` refinement).
    #[inline]
    #[must_use]
    pub const fn from_code(code: u16) -> Self {
        match code {
            1 => Self::None,
            5 => Self::Lzw,
            7 => Self::Jpeg,
            8 | 32946 => Self::Deflate,
            32773 => Self::PackBits,
            34887 => Self::Lerc,
            50000 => Self::Zstd,
            50001 => Self::Webp,
            50002 | 52546 => Self::Jxl,
            other => Self::Other(other),
        }
    }

    /// TIFF tag 259 (`Compression`) numeric code.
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
            Self::Other(code) => code,
        }
    }
}

impl From<u16> for Compression {
    #[inline]
    fn from(code: u16) -> Self {
        Self::from_code(code)
    }
}

impl From<Compression> for u16 {
    #[inline]
    fn from(c: Compression) -> Self {
        c.tiff_code()
    }
}

impl fmt::Display for Compression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "none",
            Self::Lzw => "LZW",
            Self::Jpeg => "JPEG",
            Self::Deflate => "Deflate",
            Self::PackBits => "PackBits",
            Self::Zstd => "Zstd",
            Self::Webp => "WebP",
            Self::Jxl => "JXL",
            Self::Lerc => "LERC",
            Self::LercDeflate => "LERC+Deflate",
            Self::LercZstd => "LERC+Zstd",
            Self::Other(code) => return write!(f, "compression {code}"),
        })
    }
}

/// Predictor applied before compression / undone after decompression (TIFF tag 317).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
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
    /// Map a TIFF tag 317 (`Predictor`) numeric code, returning `None` for unknown codes.
    #[inline]
    #[must_use]
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::None),
            2 => Some(Self::HorizontalInt),
            3 => Some(Self::FloatingPoint),
            _ => None,
        }
    }

    /// TIFF tag 317 (`Predictor`) numeric code.
    #[inline]
    pub const fn tiff_code(self) -> u16 {
        match self {
            Self::None => 1,
            Self::HorizontalInt => 2,
            Self::FloatingPoint => 3,
        }
    }

    /// `true` if `self` is defined for `sample_type`.
    ///
    /// - [`Self::None`] is valid for every sample type.
    /// - [`Self::HorizontalInt`] is valid for byte-aligned integer, floating-point and complex
    ///   types, not for the packed `Uint1` / `Uint4` / `Uint12`.
    /// - [`Self::FloatingPoint`] is valid only for IEEE float types (real or complex).
    #[inline]
    pub const fn is_supported_for(self, sample_type: SampleType) -> bool {
        match self {
            Self::None => true,
            Self::HorizontalInt => !matches!(
                sample_type,
                SampleType::Uint1 | SampleType::Uint4 | SampleType::Uint12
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

impl fmt::Display for Predictor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "none",
            Self::HorizontalInt => "horizontal differencing",
            Self::FloatingPoint => "floating-point",
        })
    }
}

impl TryFrom<u16> for Predictor {
    type Error = crate::error::Unsupported;

    #[inline]
    fn try_from(code: u16) -> Result<Self, Self::Error> {
        Self::from_code(code).ok_or(crate::error::Unsupported::Predictor(code))
    }
}

impl From<Predictor> for u16 {
    #[inline]
    fn from(p: Predictor) -> Self {
        p.tiff_code()
    }
}

/// `PhotometricInterpretation` (TIFF tag 262).
///
/// Codes without a named variant parse as [`Self::Other`]; whether a color space can be
/// rendered is the decoder's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Photometric {
    /// 0: zero is white.
    MinIsWhite,
    /// 1: zero is black.
    MinIsBlack,
    /// 2: RGB.
    Rgb,
    /// 3: palette color (see [`crate::CogIndex::color_map`]).
    Palette,
    /// 4: transparency mask.
    TransparencyMask,
    /// 5: separated (usually CMYK).
    Separated,
    /// 6: YCbCr.
    YCbCr,
    /// 8: CIE L*a*b*.
    CieLab,
    /// 9: ICC L*a*b*.
    IccLab,
    /// 10: ITU L*a*b*.
    ItuLab,
    /// 32803: color filter array.
    Cfa,
    /// 32844: LogL.
    LogL,
    /// 32845: LogLuv.
    LogLuv,
    /// 34892: linear raw.
    LinearRaw,
    /// Any other tag 262 value.
    Other(u16),
}

impl Photometric {
    /// Map a TIFF tag 262 (`PhotometricInterpretation`) numeric code.
    #[inline]
    #[must_use]
    pub const fn from_code(code: u16) -> Self {
        match code {
            0 => Self::MinIsWhite,
            1 => Self::MinIsBlack,
            2 => Self::Rgb,
            3 => Self::Palette,
            4 => Self::TransparencyMask,
            5 => Self::Separated,
            6 => Self::YCbCr,
            8 => Self::CieLab,
            9 => Self::IccLab,
            10 => Self::ItuLab,
            32803 => Self::Cfa,
            32844 => Self::LogL,
            32845 => Self::LogLuv,
            34892 => Self::LinearRaw,
            other => Self::Other(other),
        }
    }

    /// TIFF tag 262 numeric code.
    #[inline]
    pub const fn tiff_code(self) -> u16 {
        match self {
            Self::MinIsWhite => 0,
            Self::MinIsBlack => 1,
            Self::Rgb => 2,
            Self::Palette => 3,
            Self::TransparencyMask => 4,
            Self::Separated => 5,
            Self::YCbCr => 6,
            Self::CieLab => 8,
            Self::IccLab => 9,
            Self::ItuLab => 10,
            Self::Cfa => 32803,
            Self::LogL => 32844,
            Self::LogLuv => 32845,
            Self::LinearRaw => 34892,
            Self::Other(code) => code,
        }
    }
}

impl From<u16> for Photometric {
    #[inline]
    fn from(code: u16) -> Self {
        Self::from_code(code)
    }
}

impl From<Photometric> for u16 {
    #[inline]
    fn from(p: Photometric) -> Self {
        p.tiff_code()
    }
}

impl fmt::Display for Photometric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MinIsWhite => "MinIsWhite",
            Self::MinIsBlack => "MinIsBlack",
            Self::Rgb => "RGB",
            Self::Palette => "Palette",
            Self::TransparencyMask => "TransparencyMask",
            Self::Separated => "Separated",
            Self::YCbCr => "YCbCr",
            Self::CieLab => "CIELab",
            Self::IccLab => "ICCLab",
            Self::ItuLab => "ITULab",
            Self::Cfa => "CFA",
            Self::LogL => "LogL",
            Self::LogLuv => "LogLuv",
            Self::LinearRaw => "LinearRaw",
            Self::Other(code) => return write!(f, "photometric {code}"),
        })
    }
}

/// Sample storage order within a raster block (TIFF tag 284).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PlanarConfig {
    /// Pixel-interleaved: `[b0, b1, b2, ...]` per pixel (TIFF value 1).
    #[default]
    Chunky,
    /// Band-separate: one block plane per band (TIFF value 2).
    Planar,
}

impl fmt::Display for PlanarConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Chunky => "chunky",
            Self::Planar => "planar",
        })
    }
}

/// How an IFD's pixels are cut into blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chunking {
    /// `TileWidth` × `TileLength` tiles; edge tiles are padded to full size.
    Tiles,
    /// Full-width strips of `rows_per_strip` rows; the last strip of each plane may be shorter
    /// (see [`Ifd::block_height`]).
    Strips {
        /// Effective `RowsPerStrip` (clamped to the image height).
        rows_per_strip: u32,
    },
}

impl fmt::Display for Chunking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tiles => "tiles",
            Self::Strips { .. } => "strips",
        })
    }
}

/// Non-default YCbCr-to-RGB conversion parameters from TIFF tags 529 (`YCbCrCoefficients`) and
/// 532 (`ReferenceBlackWhite`), stored as exact TIFF `RATIONAL` `(numerator, denominator)` pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct YCbCrParams {
    /// `YCbCrCoefficients` (tag 529): `[LumaRed, LumaGreen, LumaBlue]`.
    pub coefficients: [(u32, u32); 3],
    /// `ReferenceBlackWhite` (tag 532):
    /// `[refBlackY, refWhiteY, refBlackCb, refWhiteCb, refBlackCr, refWhiteCr]`.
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

/// Everything a block decoder needs for one IFD, built once at parse time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLayout {
    pub(crate) block_width: u32,
    pub(crate) block_height: u32,
    pub(crate) chunking: Chunking,
    pub(crate) sample_type: SampleType,
    pub(crate) samples_per_pixel: u16,
    pub(crate) planar_config: PlanarConfig,
    pub(crate) compression: Compression,
    pub(crate) predictor: Predictor,
    pub(crate) byte_order: ByteOrder,
    pub(crate) photometric: Photometric,
    pub(crate) extra_samples: Box<[u16]>,
    pub(crate) jpeg_tables: Option<Box<[u8]>>,
    pub(crate) ycbcr: Option<YCbCrParams>,
}

impl BlockLayout {
    /// Stored block `(width, height)` in pixels: the tile size, or `(image width,
    /// rows_per_strip)` for strips.
    #[inline]
    pub fn block_size(&self) -> (u32, u32) {
        (self.block_width, self.block_height)
    }

    /// Tiles or strips.
    #[inline]
    pub fn chunking(&self) -> Chunking {
        self.chunking
    }

    /// Sample data type.
    #[inline]
    pub fn sample_type(&self) -> SampleType {
        self.sample_type
    }

    /// Bands per pixel (`SamplesPerPixel`, tag 277).
    #[inline]
    pub fn samples_per_pixel(&self) -> u16 {
        self.samples_per_pixel
    }

    /// Chunky (interleaved) or planar band layout (tag 284).
    #[inline]
    pub fn planar_config(&self) -> PlanarConfig {
        self.planar_config
    }

    /// Block compression (tag 259, refined by `LercParameters`).
    #[inline]
    pub fn compression(&self) -> Compression {
        self.compression
    }

    /// Predictor (tag 317).
    #[inline]
    pub fn predictor(&self) -> Predictor {
        self.predictor
    }

    /// File byte order (multi-byte samples are stored in this order).
    #[inline]
    pub fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// `PhotometricInterpretation` (tag 262).
    #[inline]
    pub fn photometric(&self) -> Photometric {
        self.photometric
    }

    /// `ExtraSamples` (tag 338): 0 unspecified, 1 associated alpha, 2 unassociated alpha.
    #[inline]
    pub fn extra_samples(&self) -> &[u16] {
        &self.extra_samples
    }

    /// Shared JPEG quantization/Huffman tables (`JPEGTables`, tag 347); JPEG only.
    #[inline]
    pub fn jpeg_tables(&self) -> Option<&[u8]> {
        self.jpeg_tables.as_deref()
    }

    /// Non-default YCbCr conversion parameters for non-JPEG YCbCr rasters.
    #[inline]
    pub fn ycbcr(&self) -> Option<&YCbCrParams> {
        self.ycbcr.as_ref()
    }

    /// Consume the layout, returning the owned `ExtraSamples` slice.
    #[inline]
    #[must_use]
    pub fn into_extra_samples(self) -> Box<[u16]> {
        self.extra_samples
    }

    /// Consume the layout, returning the owned `JPEGTables` payload if present.
    #[inline]
    #[must_use]
    pub fn into_jpeg_tables(self) -> Option<Box<[u8]>> {
        self.jpeg_tables
    }

    /// Consume the layout, returning both owned variable-length buffers
    /// `(extra_samples, jpeg_tables)` without cloning.
    #[inline]
    #[must_use]
    pub fn into_buffers(self) -> (Box<[u16]>, Option<Box<[u8]>>) {
        (self.extra_samples, self.jpeg_tables)
    }
}

/// Everything a decoder needs for one internal transparency mask block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaskBlockLayout {
    pub(crate) block_width: u32,
    pub(crate) block_height: u32,
    pub(crate) chunking: Chunking,
    pub(crate) bits_per_sample: u16,
    pub(crate) compression: Compression,
    pub(crate) predictor: Predictor,
}

impl MaskBlockLayout {
    /// Stored block `(width, height)` in pixels.
    #[inline]
    pub fn block_size(&self) -> (u32, u32) {
        (self.block_width, self.block_height)
    }

    /// Tiles or strips.
    #[inline]
    pub fn chunking(&self) -> Chunking {
        self.chunking
    }

    /// Bits per sample: 1 or 8.
    #[inline]
    pub fn bits_per_sample(&self) -> u16 {
        self.bits_per_sample
    }

    /// Block compression (tag 259).
    #[inline]
    pub fn compression(&self) -> Compression {
        self.compression
    }

    /// Predictor (tag 317).
    #[inline]
    pub fn predictor(&self) -> Predictor {
        self.predictor
    }
}

mod tile_table;
pub use tile_table::{TileTable, TileTableSummary};

/// Rows actually stored in block row `ty` (shorter for the last strip; tiles are padded;
/// `0` when `ty >= tiles_down`).
#[inline]
fn stored_rows(
    chunking: Chunking,
    image_height: u32,
    block_height: u32,
    tiles_down: u32,
    ty: u32,
) -> u32 {
    if ty >= tiles_down {
        return 0;
    }
    match chunking {
        Chunking::Tiles => block_height,
        Chunking::Strips { .. } => image_height
            .saturating_sub(ty.saturating_mul(block_height))
            .min(block_height),
    }
}

/// Internal transparency mask IFD (`NewSubfileType & 4 != 0`), e.g. GDAL's 1-bit or 8-bit
/// `GDAL_TIFF_INTERNAL_MASK`, attached to the image IFD of the same size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskIfd {
    pub(crate) offset: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) tiles_across: u32,
    pub(crate) tiles_down: u32,
    pub(crate) layout: MaskBlockLayout,
    pub(crate) tiles: TileTable,
}

/// Owned fields returned by [`MaskIfd::into_full_parts`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MaskIfdParts {
    /// File offset of the IFD.
    pub offset: u64,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Block columns per plane.
    pub tiles_across: u32,
    /// Block rows per plane.
    pub tiles_down: u32,
    /// Decoder layout.
    pub layout: MaskBlockLayout,
    /// All stored blocks in TIFF order.
    pub tile_table: TileTable,
}

impl MaskIfd {
    /// Borrow the validated block arrays and their summary.
    pub fn tile_table(&self) -> &TileTable {
        &self.tiles
    }

    /// Transfer all fields, including the tile table, without cloning.
    #[must_use]
    pub fn into_full_parts(self) -> MaskIfdParts {
        MaskIfdParts {
            offset: self.offset,
            width: self.width,
            height: self.height,
            tiles_across: self.tiles_across,
            tiles_down: self.tiles_down,
            layout: self.layout,
            tile_table: self.tiles,
        }
    }

    /// File offset of this IFD.
    #[inline]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Image `(width, height)` in pixels.
    #[inline]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Decoder layout.
    #[inline]
    pub fn layout(&self) -> &MaskBlockLayout {
        &self.layout
    }

    /// Block grid `(columns, rows)`.
    #[inline]
    pub fn tile_grid(&self) -> (u32, u32) {
        (self.tiles_across, self.tiles_down)
    }

    /// Rows stored in block row `ty` (shorter for the final strip; `0` when `ty >= tiles_down`).
    #[inline]
    pub fn block_height(&self, ty: u32) -> u32 {
        stored_rows(
            self.layout.chunking,
            self.height,
            self.layout.block_height,
            self.tiles_down,
            ty,
        )
    }

    /// Locate mask block `(tx, ty)`.
    #[inline]
    pub fn tile(&self, tx: u32, ty: u32) -> Result<TileLocation, TiffError> {
        let out_of_range = || TiffError::TileOutOfRange {
            tx,
            ty,
            band: 0,
            tiles_across: self.tiles_across,
            tiles_down: self.tiles_down,
            bands: 1,
        };
        if tx >= self.tiles_across || ty >= self.tiles_down {
            return Err(out_of_range());
        }
        let idx = usize::try_from(ty)
            .ok()
            .zip(usize::try_from(self.tiles_across).ok())
            .and_then(|(ty, across)| ty.checked_mul(across))
            .and_then(|row| row.checked_add(usize::try_from(tx).ok()?))
            .ok_or_else(out_of_range)?;
        self.tiles.get(idx).ok_or_else(out_of_range)
    }

    /// Iterate every stored mask block in row-major `(ty, tx)` order without per-tile bounds
    /// checking.
    #[inline]
    pub fn tiles(
        &self,
    ) -> impl ExactSizeIterator<Item = Tile> + DoubleEndedIterator + FusedIterator + '_ {
        self.tiles.tiles(self.tiles_across, self.tiles_down)
    }
}

/// One image IFD (full resolution or overview) of a TIFF/COG.
#[derive(Debug, Clone, PartialEq)]
pub struct Ifd {
    pub(crate) fill_order: u16,
    pub(crate) offset: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) tiles_across: u32,
    pub(crate) tiles_down: u32,
    pub(crate) layout: BlockLayout,
    /// Chunky: `tiles_across * tiles_down` entries; planar: that many per band, band-major.
    pub(crate) tiles: TileTable,
    pub(crate) transform: Option<PixelTransform>,
    pub(crate) mask: Option<Box<MaskIfd>>,
}

/// Owned fields returned by [`Ifd::into_full_parts`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IfdParts {
    /// Bit order within each byte, as returned by [`Ifd::fill_order`].
    pub fill_order: u16,
    /// File offset of the IFD.
    pub offset: u64,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Block columns per plane.
    pub tiles_across: u32,
    /// Block rows per plane.
    pub tiles_down: u32,
    /// Decoder layout.
    pub layout: BlockLayout,
    /// All stored blocks in TIFF order.
    pub tile_table: TileTable,
    /// Pixel ↔ CRS transform, if available.
    pub transform: Option<PixelTransform>,
    /// Attached internal transparency mask, if present.
    pub mask: Option<MaskIfd>,
}

impl Ifd {
    /// TIFF FillOrder (tag 266). The parser accepts only MSB-first (1, the default).
    #[inline]
    pub fn fill_order(&self) -> u16 {
        self.fill_order
    }

    /// Borrow the validated block arrays and their summary.
    pub fn tile_table(&self) -> &TileTable {
        &self.tiles
    }

    /// Transfer all fields, including the tile table, without cloning.
    #[must_use]
    pub fn into_full_parts(self) -> IfdParts {
        IfdParts {
            fill_order: self.fill_order,
            offset: self.offset,
            width: self.width,
            height: self.height,
            tiles_across: self.tiles_across,
            tiles_down: self.tiles_down,
            layout: self.layout,
            tile_table: self.tiles,
            transform: self.transform,
            mask: self.mask.map(|m| *m),
        }
    }

    /// File offset of this IFD.
    #[inline]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Image `(width, height)` in pixels.
    #[inline]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Decoder layout (block size, sample type, codec, ...).
    #[inline]
    pub fn layout(&self) -> &BlockLayout {
        &self.layout
    }

    /// Block grid `(columns, rows)` per band plane.
    #[inline]
    pub fn tile_grid(&self) -> (u32, u32) {
        (self.tiles_across, self.tiles_down)
    }

    /// Number of independent block planes stored in this IFD: `1` for [`PlanarConfig::Chunky`],
    /// [`BlockLayout::samples_per_pixel`] for [`PlanarConfig::Planar`].
    ///
    /// Loop `0..ifd.plane_count()` (not `0..ifd.layout().samples_per_pixel()`) when fetching
    /// every distinct block in an IFD.
    #[inline]
    #[must_use]
    pub fn plane_count(&self) -> u16 {
        match self.layout.planar_config {
            PlanarConfig::Chunky => 1,
            PlanarConfig::Planar => self.layout.samples_per_pixel,
        }
    }

    /// Pixel ↔ CRS transform, `None` when the image is not georeferenced
    /// ([`crate::GeorefSource::None`]).
    #[inline]
    pub fn transform(&self) -> Option<&PixelTransform> {
        self.transform.as_ref()
    }

    /// The internal transparency mask of the same size, if the file has one.
    #[inline]
    pub fn mask(&self) -> Option<&MaskIfd> {
        self.mask.as_deref()
    }

    /// Consume the IFD, returning its owned [`BlockLayout`].
    #[inline]
    #[must_use]
    pub fn into_layout(self) -> BlockLayout {
        self.layout
    }

    /// Consume the IFD, returning its owned [`PixelTransform`], if any.
    #[inline]
    #[must_use]
    pub fn into_transform(self) -> Option<PixelTransform> {
        self.transform
    }

    /// Consume the IFD, returning its owned internal transparency [`MaskIfd`], if any.
    #[inline]
    #[must_use]
    pub fn into_mask(self) -> Option<MaskIfd> {
        self.mask.map(|m| *m)
    }

    /// Consume the IFD, returning its owned `(layout, transform, mask)` without cloning.
    #[inline]
    #[must_use]
    pub fn into_parts(self) -> (BlockLayout, Option<PixelTransform>, Option<MaskIfd>) {
        (self.layout, self.transform, self.mask.map(|m| *m))
    }

    /// Rows stored in block row `ty`: the tile height for tiled images, and for strips
    /// `min(rows_per_strip, height - ty * rows_per_strip)`. Returns `0` when `ty >= tiles_down`.
    #[inline]
    pub fn block_height(&self, ty: u32) -> u32 {
        stored_rows(
            self.layout.chunking,
            self.height,
            self.layout.block_height,
            self.tiles_down,
            ty,
        )
    }

    /// Locate block `(tx, ty)` of 0-based `band`.
    ///
    /// For [`PlanarConfig::Chunky`] every band lives in the same block, so any `band` below
    /// `samples_per_pixel` resolves to that shared block; for [`PlanarConfig::Planar`] `band`
    /// selects the plane. To iterate every distinct stored block without fetching chunky tiles
    /// multiple times, loop `band` over `0..ifd.plane_count()` rather than
    /// `0..ifd.layout().samples_per_pixel()`, or use [`Self::tiles`] for bulk extraction.
    ///
    /// # Errors
    ///
    /// [`TiffError::TileOutOfRange`] when `tx`, `ty` or `band` is outside the grid.
    #[inline]
    pub fn tile(&self, tx: u32, ty: u32, band: u16) -> Result<TileLocation, TiffError> {
        let out_of_range = || TiffError::TileOutOfRange {
            tx,
            ty,
            band,
            tiles_across: self.tiles_across,
            tiles_down: self.tiles_down,
            bands: self.layout.samples_per_pixel,
        };
        if tx >= self.tiles_across || ty >= self.tiles_down || band >= self.layout.samples_per_pixel
        {
            return Err(out_of_range());
        }
        let idx = self.tile_index(tx, ty, band).ok_or_else(out_of_range)?;
        self.tiles.get(idx).ok_or_else(out_of_range)
    }

    /// Iterate every stored block in table order without per-tile bounds checking.
    ///
    /// - [`PlanarConfig::Chunky`]: row-major `(ty, tx)` (`tiles_across * tiles_down` items).
    /// - [`PlanarConfig::Planar`]: band-major `(band, ty, tx)`
    ///   (`plane_count() * tiles_across * tiles_down` items).
    #[inline]
    pub fn tiles(
        &self,
    ) -> impl ExactSizeIterator<Item = Tile> + DoubleEndedIterator + FusedIterator + '_ {
        self.tiles.tiles(self.tiles_across, self.tiles_down)
    }

    /// Linear index into `tiles` with checked arithmetic (no bounds check).
    #[inline]
    fn tile_index(&self, tx: u32, ty: u32, band: u16) -> Option<usize> {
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

    /// Heap bytes retained by this IFD's variable-length tables (charged to the metadata
    /// budget at parse time; the mask is charged separately).
    pub(crate) fn retained_bytes(&self) -> usize {
        self.tiles
            .retained_bytes()
            .saturating_add(
                self.layout
                    .extra_samples
                    .len()
                    .saturating_mul(core::mem::size_of::<u16>()),
            )
            .saturating_add(self.layout.jpeg_tables.as_ref().map_or(0, |b| b.len()))
            .saturating_add(
                self.transform
                    .as_ref()
                    .and_then(PixelTransform::gcp_poly)
                    .map_or(0, |_| core::mem::size_of::<crate::geo::GcpPoly>()),
            )
    }
}

#[cfg(test)]
mod tests;
