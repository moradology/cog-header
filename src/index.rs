//! [`CogIndex`], the parsed result, with its georeferencing ([`GeorefSource`], [`RpcState`]),
//! nodata ([`Nodata`]), and per-band ([`Band`]) metadata.

#[allow(unused_imports)]
use crate::prelude::*;

use core::future::Future;
use core::iter::FusedIterator;
use core::ops::Range;

use crate::buffer::{HeaderBuffer, ParseLimits};

use crate::error::TiffError;
use crate::geo::{GeoKeys, PixelTransform, Rpc};
use crate::types::{ByteOrder, Ifd, TiffVariant};

/// Where the full-resolution image's pixel ↔ CRS transform comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GeorefSource {
    /// `ModelPixelScale` + `ModelTiepoint`, or `ModelTransformation`.
    Affine,
    /// A fit to ground control points (`ModelTiepoint` with three or more points).
    Gcp {
        /// Maximum residual of the fit, in pixels.
        residual_px: f64,
    },
    /// Only an RPC00B camera model: [`Ifd::transform`] is its tangent affine (an
    /// approximation), and [`CogIndex::rpc`] is [`RpcState::Valid`].
    Rpc,
    /// Not georeferenced: [`Ifd::transform`] is `None`.
    None,
}

/// RPC00B metadata found in the file (tag 50844 or the `GDAL_METADATA` `RPC` domain) or
/// attached with [`CogIndex::with_rpc`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RpcState {
    /// No RPC metadata.
    Absent,
    /// RPC metadata is present but incomplete or fails [`Rpc::new`] validation.
    Invalid,
    /// A validated camera model.
    Valid(Box<Rpc>),
}

impl RpcState {
    /// The validated model, if any.
    #[inline]
    pub fn valid(&self) -> Option<&Rpc> {
        match self {
            Self::Valid(rpc) => Some(rpc),
            Self::Absent | Self::Invalid => None,
        }
    }

    /// Consume the state, returning the validated model if present without cloning.
    #[inline]
    #[must_use]
    pub fn into_valid(self) -> Option<Rpc> {
        match self {
            Self::Valid(rpc) => Some(*rpc),
            Self::Absent | Self::Invalid => None,
        }
    }
}

/// Numeric value of a `GDAL_NODATA` tag.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum NodataValue {
    /// An integer in `i64` range (exact).
    Int(i64),
    /// An integer above `i64::MAX` (exact).
    UInt(u64),
    /// Other numeric prefixes accepted by [`crate::parse_gdal_nodata`], including `nan` and `inf`.
    Float(f64),
}

/// The `GDAL_NODATA` tag (42113) of the full-resolution image: the raw text plus its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Nodata {
    pub(crate) raw: String,
    pub(crate) value: Option<NodataValue>,
}

impl Nodata {
    /// Parse a tag value the way GDAL does; `None` when `raw` is empty after NUL- and
    /// whitespace-trimming.
    ///
    /// Negative zero (`"-0"`, `"-00"`, ...) is preserved as [`NodataValue::Float`]`(-0.0)` so
    /// [`Self::as_f64`] retains the sign bit and [`Self::as_u64`] returns `None`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let clean = raw.split('\0').next().unwrap_or("").trim();
        if clean.is_empty() {
            return None;
        }
        let value = if let Some(rest) = clean.strip_prefix('-')
            && !rest.is_empty()
            && rest.bytes().all(|b| b == b'0')
        {
            Some(NodataValue::Float(-0.0))
        } else if let Ok(v) = clean.parse::<i64>() {
            Some(NodataValue::Int(v))
        } else if let Ok(v) = clean.parse::<u64>() {
            Some(NodataValue::UInt(v))
        } else {
            // GDAL counts leading whitespace when looking for a decimal comma.
            crate::parser::parse_gdal_nodata(raw).map(NodataValue::Float)
        };
        Some(Self {
            raw: clean.to_owned(),
            value,
        })
    }

    /// The tag text exactly as stored (NUL-trimmed and whitespace-trimmed), e.g. `"-9999"`.
    #[inline]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Consume, returning the NUL- and whitespace-trimmed tag text without cloning.
    #[inline]
    #[must_use]
    pub fn into_raw(self) -> String {
        self.raw
    }

    /// The numeric value, `None` when the text has no numeric prefix (e.g. `"none"`).
    #[inline]
    pub fn value(&self) -> Option<NodataValue> {
        self.value
    }

    /// The value as `f64` (inexact for integers beyond 2^53).
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        Some(match self.value? {
            NodataValue::Int(v) => v as f64,
            NodataValue::UInt(v) => v as f64,
            NodataValue::Float(v) => v,
        })
    }

    /// The exact value as `i64`, `None` for floats and out-of-range integers.
    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self.value? {
            NodataValue::Int(v) => Some(v),
            NodataValue::UInt(v) => i64::try_from(v).ok(),
            NodataValue::Float(_) => None,
        }
    }

    /// The exact value as `u64`, `None` for floats and negative integers.
    #[inline]
    pub fn as_u64(&self) -> Option<u64> {
        match self.value? {
            NodataValue::Int(v) => u64::try_from(v).ok(),
            NodataValue::UInt(v) => Some(v),
            NodataValue::Float(_) => None,
        }
    }
}

/// Owned per-band `GDAL_METADATA` record (returned by [`CogIndex::into_bands`] and
/// [`CogIndex::into_parts`]).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OwnedBand {
    /// GDAL band scale (default `1.0`). Zero is valid and yields a constant offset.
    /// Only the `scale` role sets this value. A plain `SCALE` band tag is metadata.
    pub scale: f64,
    /// GDAL band offset (default `0.0`). The `offset` role sets this value.
    /// Compute physical samples as `raw * scale + offset`.
    pub offset: f64,
    /// GDAL band description (empty when absent). Only the `description` role sets this value.
    /// A plain `DESCRIPTION` band tag is metadata.
    pub description: String,
    /// Other `(name, value)` items for this band, in file order.
    /// The last GDAL `colorinterp` role takes precedence over ordinary `COLORINTERP` items.
    /// Consumers should treat `COLORINTERP` (including `Undefined`) as overriding the color
    /// interpretation inferred from photometric and extra-sample tags.
    pub metadata: Vec<(String, String)>,
}

impl Default for OwnedBand {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset: 0.0,
            description: String::new(),
            metadata: Vec::new(),
        }
    }
}

/// One band's `GDAL_METADATA`: scale, offset, description, and `sample="N"` items.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band<'a> {
    info: &'a OwnedBand,
}

impl<'a> Band<'a> {
    /// GDAL band scale (default `1.0`). Zero is valid and yields a constant offset.
    /// Only the `scale` role sets this value. A plain `SCALE` band tag is metadata.
    #[inline]
    pub fn scale(self) -> f64 {
        self.info.scale
    }

    /// GDAL band offset (default `0.0`). The `offset` role sets this value.
    /// Compute physical samples as `raw * scale + offset`.
    #[inline]
    pub fn offset(self) -> f64 {
        self.info.offset
    }

    /// GDAL band description (empty when absent). Only the `description` role sets this value.
    /// A plain `DESCRIPTION` band tag is metadata.
    #[inline]
    pub fn description(self) -> &'a str {
        &self.info.description
    }

    /// Other `(name, value)` items for this band, in file order.
    /// The last GDAL `colorinterp` role takes precedence over ordinary `COLORINTERP` items.
    /// Consumers should treat `COLORINTERP` (including `Undefined`) as overriding the color
    /// interpretation inferred from photometric and extra-sample tags.
    #[inline]
    pub fn metadata(self) -> &'a [(String, String)] {
        &self.info.metadata
    }
}

/// Owned components of a dismantled [`CogIndex`], returned by [`CogIndex::into_parts`] so
/// downstream bridges can transfer ownership of every field without cloning.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CogIndexParts {
    /// File byte order.
    pub byte_order: ByteOrder,
    /// Classic TIFF or BigTIFF.
    pub variant: TiffVariant,
    /// Full-resolution image IFD.
    pub full_res: Ifd,
    /// Reduced-resolution IFDs, finest first.
    pub overviews: Box<[Ifd]>,
    /// Where the pixel ↔ CRS transforms come from.
    pub georef: GeorefSource,
    /// RPC00B metadata state.
    pub rpc: RpcState,
    /// Decoded GeoKey directory of the full-resolution image.
    pub geo_keys: GeoKeys,
    /// `GDAL_NODATA` of the full-resolution image, if present.
    pub nodata: Option<Nodata>,
    /// One entry per band of `full_res`.
    pub bands: Box<[OwnedBand]>,
    /// RGBA palette lookup table, if present or synthesized.
    pub color_map: Option<Box<[[u8; 4]]>>,
    /// Raw `ModelTiepointTag` (tag 33922) values as flat 6-tuples `(I, J, K, X, Y, Z)`.
    pub tiepoints: Box<[f64]>,
}

/// Complete parsed metadata of a TIFF / COG: the full-resolution image, its overviews, and
/// file-level georeferencing and band metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct CogIndex {
    pub(crate) byte_order: ByteOrder,
    pub(crate) variant: TiffVariant,
    pub(crate) full_res: Ifd,
    /// Sorted from finest to coarsest.
    pub(crate) overviews: Box<[Ifd]>,
    pub(crate) georef: GeorefSource,
    pub(crate) rpc: RpcState,
    pub(crate) geo_keys: GeoKeys,
    pub(crate) nodata: Option<Nodata>,
    /// One entry per band of `full_res`.
    pub(crate) bands: Box<[OwnedBand]>,
    pub(crate) color_map: Option<Box<[[u8; 4]]>>,
    pub(crate) tiepoints: Box<[f64]>,
}

impl CogIndex {
    /// Open a COG from a speculative `prefix` (bytes at file offset 0, possibly empty or short)
    /// plus an async *wave closure*: `fetch` receives every range the parser needs in one
    /// `Vec<Range<u64>>` and returns one buffer per range, in order.
    ///
    /// IFD requests may extend past EOF. Return the available bytes in that case,
    /// or use [`HeaderBuffer::with_file_len`] to bound requests before fetching.
    ///
    /// Bounded by the default [`ParseLimits`], including [`ParseLimits::max_rounds`] (64); use
    /// [`HeaderBuffer::parse_with`] to customize limits.
    ///
    /// The returned future borrows `prefix`, so pass a reference that outlives the `.await`
    /// (`&prefix`, not a temporary), and is `Send` whenever `fetch` and its futures are. Use
    /// `async |r| ...` if the closure only borrows state that outlives the call, and
    /// `async move |r| ...` if it must own its captures (e.g. a cloned client handle, or a
    /// `'static` future for spawning). See [`HeaderBuffer::parse_with`] for details.
    ///
    /// ```no_run
    /// use cog_header::{CogIndex, TiffError};
    /// use std::ops::Range;
    ///
    /// async fn open(prefix: Vec<u8>) -> Result<CogIndex, TiffError> {
    ///     CogIndex::open_with(&prefix, async move |rs: Vec<Range<u64>>| {
    ///         Ok::<_, TiffError>(rs.iter().map(|_| Vec::new()).collect())
    ///     })
    ///     .await
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Parse errors, fetch errors `E`, or [`TiffError::LimitExceeded`].
    pub async fn open_with<F, Fut, E>(prefix: &[u8], fetch: F) -> Result<Self, E>
    where
        F: FnMut(Vec<Range<u64>>) -> Fut,
        Fut: Future<Output = Result<Vec<Vec<u8>>, E>>,
        E: From<TiffError>,
    {
        let mut buf = HeaderBuffer::new();
        buf.insert(0, prefix);
        buf.parse_with(&ParseLimits::default(), fetch).await
    }

    /// Blocking twin of [`Self::open_with`], for synchronous readers. Uses the default
    /// [`ParseLimits`] (including [`ParseLimits::max_rounds`]).
    ///
    /// ```no_run
    /// use cog_header::{CogIndex, TiffError};
    ///
    /// let prefix: Vec<u8> = Vec::new();
    /// let index = CogIndex::open_blocking(&prefix, |ranges| {
    ///     Ok::<_, TiffError>(ranges.iter().map(|_| Vec::new()).collect())
    /// });
    /// # let _ = index;
    /// ```
    ///
    /// # Errors
    ///
    /// Same as [`Self::open_with`].
    pub fn open_blocking<F, E>(prefix: &[u8], fetch: F) -> Result<Self, E>
    where
        F: FnMut(Vec<Range<u64>>) -> Result<Vec<Vec<u8>>, E>,
        E: From<TiffError>,
    {
        let mut buf = HeaderBuffer::new();
        buf.insert(0, prefix);
        buf.parse_blocking(&ParseLimits::default(), fetch)
    }

    /// File byte order.
    #[inline]
    pub fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Classic TIFF or BigTIFF.
    #[inline]
    pub fn variant(&self) -> TiffVariant {
        self.variant
    }

    /// The full-resolution image IFD (not necessarily the first IFD in the file: a leading mask
    /// IFD is skipped).
    #[inline]
    pub fn full_res(&self) -> &Ifd {
        &self.full_res
    }

    /// Reduced-resolution IFDs, finest first by descending width, then descending height.
    /// For anisotropic levels, a wider image comes first even if it is shorter.
    /// Levels with identical dimensions retain file order.
    #[inline]
    pub fn overviews(&self) -> &[Ifd] {
        &self.overviews
    }

    /// [`Self::full_res`] followed by [`Self::overviews`].
    #[inline]
    pub fn levels(&self) -> impl ExactSizeIterator<Item = &Ifd> + DoubleEndedIterator + '_ {
        Levels {
            first: Some(&self.full_res),
            rest: self.overviews.iter(),
        }
    }

    /// Where the pixel ↔ CRS transforms come from.
    #[inline]
    pub fn georef(&self) -> GeorefSource {
        self.georef
    }

    /// RPC00B metadata state.
    #[inline]
    pub fn rpc(&self) -> &RpcState {
        &self.rpc
    }

    /// Decoded GeoKey directory of the full-resolution image.
    #[inline]
    pub fn geo_keys(&self) -> &GeoKeys {
        &self.geo_keys
    }

    /// Canonical EPSG code from [`Self::geo_keys`], or `None` when the CRS is user-defined
    /// (`32767`), reserved (`1..=1023`), private-use (`32768..=65535`), unspecified (`0` or
    /// absent), or a custom projection.
    ///
    /// A non-standard projected CRS returns `None` rather than its base `geographic_type`, and a
    /// projected model without `projected_cs_type` does not fall back to it either.
    pub fn epsg(&self) -> Option<u16> {
        let is_standard_epsg = |code: u16| (1024..=32766).contains(&code);
        let gk = &self.geo_keys;
        if let Some(pcs) = gk.projected_cs_type {
            return is_standard_epsg(pcs).then_some(pcs);
        }
        if gk.model_type == Some(1) {
            return None;
        }
        if gk.geographic_type == Some(4326) && gk.vertical_type == Some(4979) {
            return Some(4979);
        }
        gk.geographic_type.filter(|&gcs| is_standard_epsg(gcs))
    }

    /// `GDAL_NODATA` of the full-resolution image. `None` means no tag (NaN samples are still
    /// conventionally treated as nodata by GDAL).
    #[inline]
    pub fn nodata(&self) -> Option<&Nodata> {
        self.nodata.as_ref()
    }

    /// Metadata of 0-based `band`, `None` past the last band.
    #[inline]
    pub fn band(&self, band: u16) -> Option<Band<'_>> {
        self.bands.get(usize::from(band)).map(|info| Band { info })
    }

    /// Metadata of every band, in order.
    #[inline]
    pub fn bands(&self) -> impl ExactSizeIterator<Item = Band<'_>> + '_ {
        self.bands.iter().map(|info| Band { info })
    }

    /// Palette as RGBA `[r, g, b, 255]` entries: the `ColorMap` tag (320), or a synthesized
    /// grayscale ramp for ≤8-bit unsigned `MinIsWhite` (inverted) or single-band
    /// 1-bit `MinIsBlack` (black then white).
    #[inline]
    pub fn color_map(&self) -> Option<&[[u8; 4]]> {
        self.color_map.as_deref()
    }

    /// Raw `ModelTiepointTag` (tag 33922) values of the full-resolution image as flat 6-tuples
    /// `(col, row, z_px, x, y, z)`, empty when the tag was absent.
    ///
    /// Can be passed directly to [`crate::fit_gcps`] or iterated in 6-element chunks via
    /// `tiepoints().as_chunks::<6>().0`.
    #[inline]
    pub fn tiepoints(&self) -> &[f64] {
        &self.tiepoints
    }

    /// Consume the index, returning its full-resolution [`Ifd`].
    #[inline]
    #[must_use]
    pub fn into_full_res(self) -> Ifd {
        self.full_res
    }

    /// Consume the index, returning its overview [`Ifd`]s (finest first).
    #[inline]
    #[must_use]
    pub fn into_overviews(self) -> Box<[Ifd]> {
        self.overviews
    }

    /// Consume the index, returning every level (`full_res` followed by `overviews`).
    #[inline]
    #[must_use]
    pub fn into_levels(self) -> Vec<Ifd> {
        let mut levels = Vec::with_capacity(1 + self.overviews.len());
        levels.push(self.full_res);
        levels.extend(self.overviews);
        levels
    }

    /// Consume the index, returning its [`RpcState`].
    #[inline]
    #[must_use]
    pub fn into_rpc(self) -> RpcState {
        self.rpc
    }

    /// Consume the index, returning its [`GeoKeys`].
    #[inline]
    #[must_use]
    pub fn into_geo_keys(self) -> GeoKeys {
        self.geo_keys
    }

    /// Consume the index, returning its [`Nodata`] value, if any.
    #[inline]
    #[must_use]
    pub fn into_nodata(self) -> Option<Nodata> {
        self.nodata
    }

    /// Consume the index, returning its owned RGBA color map, if any.
    #[inline]
    #[must_use]
    pub fn into_color_map(self) -> Option<Box<[[u8; 4]]>> {
        self.color_map
    }

    /// Consume the index, returning its raw `ModelTiepointTag` (tag 33922) values.
    #[inline]
    #[must_use]
    pub fn into_tiepoints(self) -> Box<[f64]> {
        self.tiepoints
    }

    /// Consume the index, returning its owned per-band metadata records.
    #[inline]
    #[must_use]
    pub fn into_bands(self) -> Box<[OwnedBand]> {
        self.bands
    }

    /// Dismantle the index into all of its owned fields without cloning.
    #[inline]
    #[must_use]
    pub fn into_parts(self) -> CogIndexParts {
        CogIndexParts {
            byte_order: self.byte_order,
            variant: self.variant,
            full_res: self.full_res,
            overviews: self.overviews,
            georef: self.georef,
            rpc: self.rpc,
            geo_keys: self.geo_keys,
            nodata: self.nodata,
            bands: self.bands,
            color_map: self.color_map,
            tiepoints: self.tiepoints,
        }
    }

    /// Attach a validated RPC model (from a `.RPB` sidecar or STAC `rpc:*`).
    ///
    /// With [`GeorefSource::Affine`] or [`GeorefSource::Gcp`] the transforms are unchanged and
    /// only [`Self::rpc`] is replaced. Otherwise every level's transform becomes the RPC tangent
    /// affine (scaled per overview) and [`Self::georef`] becomes [`GeorefSource::Rpc`].
    ///
    /// # Errors
    ///
    /// [`TiffError::InvalidRpc`] if a scaled tangent affine is singular; all transforms are
    /// computed before anything is replaced.
    #[must_use = "with_rpc consumes and returns the updated CogIndex"]
    pub fn with_rpc(mut self, rpc: Rpc) -> Result<Self, TiffError> {
        if matches!(self.georef, GeorefSource::Affine | GeorefSource::Gcp { .. }) {
            self.rpc = RpcState::Valid(Box::new(rpc));
            return Ok(self);
        }
        let base = PixelTransform::from_affine(rpc.tangent_affine()).ok_or(
            TiffError::invalid_rpc("tangent affine at model origin is singular"),
        )?;
        let (bw, bh) = self.full_res.size();
        let scaled = |ifd: &Ifd| {
            let (w, h) = ifd.size();
            base.scaled(
                f64::from(bw.max(1)) / f64::from(w.max(1)),
                f64::from(bh.max(1)) / f64::from(h.max(1)),
            )
            .ok_or(TiffError::invalid_rpc(
                "scaled overview tangent affine is singular",
            ))
        };
        let overview_transforms = self
            .overviews
            .iter()
            .map(scaled)
            .collect::<Result<Vec<_>, _>>()?;
        self.full_res.transform = Some(base);
        for (ifd, t) in self.overviews.iter_mut().zip(overview_transforms) {
            ifd.transform = Some(t);
        }
        self.georef = GeorefSource::Rpc;
        self.rpc = RpcState::Valid(Box::new(rpc));
        Ok(self)
    }
}

/// Iterator behind [`CogIndex::levels`].
struct Levels<'a> {
    first: Option<&'a Ifd>,
    rest: core::slice::Iter<'a, Ifd>,
}

impl<'a> Iterator for Levels<'a> {
    type Item = &'a Ifd;

    fn next(&mut self) -> Option<&'a Ifd> {
        self.first.take().or_else(|| self.rest.next())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = usize::from(self.first.is_some()) + self.rest.len();
        (n, Some(n))
    }
}

impl DoubleEndedIterator for Levels<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.rest.next_back().or_else(|| self.first.take())
    }
}

impl ExactSizeIterator for Levels<'_> {}
impl FusedIterator for Levels<'_> {}
