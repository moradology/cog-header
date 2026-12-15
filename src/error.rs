//! The [`TiffError`] taxonomy and its [`ErrorKind`] / [`Unsupported`] classifications.

use core::fmt;

use thiserror::Error;

use crate::types::{ByteRange, Predictor, SampleType};

/// High-level cause classification of a [`TiffError`], for callers that only need to branch on
/// the category (retry with more bytes, reject the file, report a bad request, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The input ended before the metadata did; supplying more bytes may succeed.
    Incomplete,
    /// The input is structurally invalid.
    Corrupt,
    /// The input is valid TIFF but uses a feature this crate does not model.
    Unsupported,
    /// A resource limit ([`crate::ParseLimits`] or a fixed per-tag cap) was exceeded.
    LimitExceeded,
    /// A query fell outside the dataset (e.g. tile coordinates out of range).
    OutOfBounds,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Incomplete => "incomplete",
            Self::Corrupt => "corrupt",
            Self::Unsupported => "unsupported",
            Self::LimitExceeded => "limit exceeded",
            Self::OutOfBounds => "out of bounds",
        })
    }
}

/// A valid-TIFF feature this crate does not model. Carried by [`TiffError::Unsupported`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Error)]
#[non_exhaustive]
pub enum Unsupported {
    /// `SampleFormat` (tag 339) / `BitsPerSample` (tag 258) combination.
    #[error(
        "sample format {format} with {bits} bits per sample (supported: u1, u4, u8, i8, u12, u16, i16, u32, i32, u64, i64, f16, f32, f64 and complex i16/i32/f32/f64)"
    )]
    SampleFormat {
        /// `SampleFormat` tag value.
        format: u16,
        /// `BitsPerSample` tag value.
        bits: u16,
    },
    /// Bands with different `BitsPerSample` or `SampleFormat` values.
    #[error("bands with heterogeneous BitsPerSample or SampleFormat")]
    HeterogeneousBands,
    /// Least-significant-bit-first `FillOrder` (tag 266).
    #[error("FillOrder={0} (tag 266), only MSB-first (1) is supported")]
    FillOrder(u16),
    /// `Predictor` (tag 317) code other than 1, 2 or 3.
    #[error("predictor code {0}")]
    Predictor(u16),
    /// A known predictor that is undefined for the sample type.
    #[error("{predictor} predictor for {sample_type} samples")]
    PredictorForSampleType {
        /// The predictor.
        predictor: Predictor,
        /// The sample type it was applied to.
        sample_type: SampleType,
    },
    /// Non-JPEG YCbCr layout or tag parameters not modelled by this crate.
    #[error("YCbCr layout: {reason}")]
    YCbCr {
        /// Specific reason this YCbCr layout was rejected.
        reason: &'static str,
    },
    /// The image has neither a complete tile table nor a complete strip table.
    #[error("image is neither tiled nor stripped")]
    NotTiled,
    /// Georeferenced by fewer than three ground control points.
    #[error("georeferencing by {0} ground control points (at least 3 are needed)")]
    TooFewGcps(usize),
}

/// Errors returned while parsing TIFF / BigTIFF / COG metadata or locating tiles.
///
/// [`crate::HeaderBuffer::parse`] reports missing bytes as [`crate::Parse::Incomplete`]
/// unless required bytes lie beyond a known EOF.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum TiffError {
    /// The file or contiguous prefix ends before the required metadata.
    #[error("truncated input: need {required} bytes, have {available}")]
    Truncated {
        /// Byte offset (exclusive end) the parser needed.
        required: u64,
        /// Exclusive end of the file, prefix, or short response.
        available: u64,
    },
    /// The first bytes are not a Classic TIFF or BigTIFF header.
    #[error("invalid TIFF header magic or byte order (bytes {bytes:02x?})")]
    InvalidHeader {
        /// The first 8 bytes read from offset 0.
        bytes: [u8; 8],
    },
    /// Structurally invalid input.
    #[error("corrupt TIFF structure: {what}{}", Context(*.tag, *.ifd_offset))]
    Corrupt {
        /// What was wrong.
        what: &'static str,
        /// The tag being decoded, when the problem is local to one tag.
        tag: Option<u16>,
        /// File offset of the IFD being decoded, when known.
        ifd_offset: Option<u64>,
    },
    /// Valid TIFF using a feature this crate does not model.
    #[error("unsupported: {0}")]
    Unsupported(Unsupported),
    /// A resource limit was exceeded; `limit` names it (e.g. `"max_metadata_bytes"`).
    #[error("resource limit exceeded: {limit} (actual {actual}, max {max})")]
    LimitExceeded {
        /// Name of the exceeded limit.
        limit: &'static str,
        /// Observed or requested value that crossed the limit (saturating on overflow).
        actual: u64,
        /// Configured upper bound.
        max: u64,
    },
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
        /// Bands addressable through [`crate::Ifd::tile`].
        bands: u16,
    },
    /// RPC00B metadata failed parsing or validation (missing/malformed field, non-finite value,
    /// zero scale, identically-zero denominator, or singular tangent affine).
    #[error("invalid RPC00B model: {reason}")]
    InvalidRpc {
        /// Why the RPC metadata or model was rejected.
        reason: &'static str,
    },
}

impl TiffError {
    /// Classify this error into a high-level [`ErrorKind`].
    #[inline]
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Truncated { .. } => ErrorKind::Incomplete,
            Self::InvalidHeader { .. } | Self::Corrupt { .. } | Self::InvalidRpc { .. } => {
                ErrorKind::Corrupt
            }
            Self::Unsupported(_) => ErrorKind::Unsupported,
            Self::LimitExceeded { .. } => ErrorKind::LimitExceeded,
            Self::TileOutOfRange { .. } => ErrorKind::OutOfBounds,
        }
    }

    /// `Corrupt` with no tag / IFD context (added later by [`Self::in_ifd`] / [`Fault::at`]).
    #[inline]
    pub(crate) const fn corrupt(what: &'static str) -> Self {
        Self::Corrupt {
            what,
            tag: None,
            ifd_offset: None,
        }
    }

    #[inline]
    pub(crate) const fn limit(limit: &'static str, actual: u64, max: u64) -> Self {
        Self::LimitExceeded { limit, actual, max }
    }

    #[inline]
    pub(crate) const fn invalid_rpc(reason: &'static str) -> Self {
        Self::InvalidRpc { reason }
    }

    /// Fill in missing `Corrupt` context; context already present (set closer to the fault) wins.
    pub(crate) fn in_ifd(self, at_tag: Option<u16>, at_ifd: u64) -> Self {
        match self {
            Self::Corrupt {
                what,
                tag,
                ifd_offset,
            } => Self::Corrupt {
                what,
                tag: tag.or(at_tag),
                ifd_offset: ifd_offset.or(Some(at_ifd)),
            },
            other => other,
        }
    }
}

impl From<Unsupported> for TiffError {
    fn from(u: Unsupported) -> Self {
        Self::Unsupported(u)
    }
}

/// Renders the optional `(tag N, IFD at offset M)` suffix of [`TiffError::Corrupt`].
struct Context(Option<u16>, Option<u64>);

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.0, self.1) {
            (None, None) => Ok(()),
            (Some(tag), None) => write!(f, " (tag {tag})"),
            (None, Some(ifd)) => write!(f, " (IFD at offset {ifd})"),
            (Some(tag), Some(ifd)) => write!(f, " (tag {tag}, IFD at offset {ifd})"),
        }
    }
}

/// Internal parse outcome: either a real error, or "these bytes are not resident yet" (which an
/// incremental parse turns into [`crate::Parse::Incomplete`], never into a [`TiffError`]).
#[derive(Debug)]
pub(crate) enum Fault {
    Missing(ByteRange),
    Error(TiffError),
}

impl Fault {
    /// See [`TiffError::in_ifd`].
    pub(crate) fn at(self, tag: Option<u16>, ifd_offset: u64) -> Self {
        match self {
            Self::Error(e) => Self::Error(e.in_ifd(tag, ifd_offset)),
            missing => missing,
        }
    }

    /// Collapse for contiguous backings, which report shortfalls as [`TiffError::Truncated`]
    /// themselves and never produce `Missing`.
    pub(crate) fn into_error(self) -> TiffError {
        match self {
            Self::Error(e) => e,
            Self::Missing(r) => TiffError::Truncated {
                required: r.end(),
                available: r.start(),
            },
        }
    }
}

impl From<TiffError> for Fault {
    fn from(e: TiffError) -> Self {
        Self::Error(e)
    }
}

impl From<Unsupported> for Fault {
    fn from(u: Unsupported) -> Self {
        Self::Error(TiffError::Unsupported(u))
    }
}
