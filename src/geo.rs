//! Geospatial leaf types: [`Affine2D`], [`PixelTransform`], GeoTIFF [`GeoKeys`], GCP polynomial
//! fits ([`GcpPoly`], [`GcpFit`], [`fit_gcps`]), and RPC00B ([`RpcCoeffs`], [`Rpc`]).
//!
//! Shared geometry comes from pure-proj-sensor. TIFF parsing and error mapping stay here.

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::TiffError;

use pure_proj_sensor::normalized as geometry;

/// 2D affine transform mapping `(col, row)` -> `(x, y)` in source CRS:
/// `x = a * col + b * row + c`
/// `y = d * col + e * row + f`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2D {
    /// Column coefficient of `x` (pixel width for north-up grids).
    pub a: f64,
    /// Row coefficient of `x` (row rotation).
    pub b: f64,
    /// `x` of the top-left pixel corner.
    pub c: f64,
    /// Column coefficient of `y` (column rotation).
    pub d: f64,
    /// Row coefficient of `y` (negative pixel height for north-up grids).
    pub e: f64,
    /// `y` of the top-left pixel corner.
    pub f: f64,
}

impl Affine2D {
    #[inline]
    fn sensor(&self) -> geometry::Affine2D {
        geometry::Affine2D::from_gdal(self.to_gdal())
    }

    #[inline]
    fn from_sensor(affine: geometry::Affine2D) -> Self {
        Self::from_gdal(affine.to_gdal())
    }

    /// Identity affine transform: `(col, row) -> (col, row)`.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 1.0,
        f: 0.0,
    };

    /// Construct an [`Affine2D`] from a GDAL 6-element geotransform
    /// `[origin_x, pixel_w, row_rot, origin_y, col_rot, pixel_h]`.
    ///
    /// Uses GDAL's pixel-corner convention where `(col, row) = (0.0, 0.0)` is the upper-left
    /// corner of pixel `(0, 0)` and `(col + 0.5, row + 0.5)` is its center:
    /// - `x = pixel_w * col + row_rot * row + origin_x`
    /// - `y = col_rot * col + pixel_h * row + origin_y`
    #[inline(always)]
    #[must_use]
    pub const fn from_gdal(gt: [f64; 6]) -> Self {
        Self {
            a: gt[1],
            b: gt[2],
            c: gt[0],
            d: gt[4],
            e: gt[5],
            f: gt[3],
        }
    }

    /// Convert this [`Affine2D`] to a GDAL 6-element geotransform
    /// `[origin_x, pixel_w, row_rot, origin_y, col_rot, pixel_h]` (`[c, a, b, f, d, e]`,
    /// pixel-corner convention).
    #[inline(always)]
    #[must_use]
    pub const fn to_gdal(&self) -> [f64; 6] {
        [self.c, self.a, self.b, self.f, self.d, self.e]
    }

    /// Apply the transform to pixel `(col, row)`, returning `(x, y)`.
    #[inline(always)]
    #[must_use]
    pub fn forward(&self, col: f64, row: f64) -> (f64, f64) {
        self.sensor().forward(col, row)
    }

    /// Inverse transform, or `None` if any coefficient is non-finite or the matrix is singular.
    #[inline]
    #[must_use]
    pub fn invert(&self) -> Option<Self> {
        self.sensor().invert().map(Self::from_sensor)
    }

    /// `true` when there is no rotation or shear (`b == 0 && d == 0`).
    #[inline(always)]
    pub fn is_axis_aligned(&self) -> bool {
        self.sensor().is_axis_aligned()
    }

    /// Returns `true` when `self` and `other` share the same linear pixel basis `(a, b, d, e)` in
    /// `self`'s pixel coordinates: `M_self⁻¹ * M_other ≈ I` with every matrix entry within `tol`
    /// (dimensionless pixels per pixel).
    ///
    /// Works identically for north-up, south-up, and rotated/sheared grids and is independent of
    /// absolute CRS origin coordinates `(c, f)`. Returns `false` if `self` is singular, if `tol`
    /// is negative or non-finite, or if any basis coefficient is non-finite.
    pub fn same_basis(&self, other: &Self, tol: f64) -> bool {
        self.sensor().same_basis(&other.sensor(), tol)
    }

    /// Express `other`'s upper-left origin `(other.c, other.f)` in `self`'s pixel coordinates
    /// `(col, row)`.
    ///
    /// Subtracts `(other.c - self.c, other.f - self.f)` before applying `self`'s inverse linear
    /// basis so precision is independent of large CRS origin coordinates (such as UTM eastings or
    /// Web Mercator metres). Returns `None` if `self` is singular or if the result is non-finite.
    pub fn pixel_offset_of(&self, other: &Self) -> Option<(f64, f64)> {
        self.sensor().pixel_offset_of(&other.sensor())
    }

    /// Returns `true` when `self` and `other` define the same pixel grid in pixel coordinates:
    /// identical linear pixel basis (`same_basis(other, subpixel_tol)`) and coincident origin
    /// (`|Δcol| <= subpixel_tol && |Δrow| <= subpixel_tol`), independent of absolute CRS
    /// coordinates.
    pub fn matches_grid(&self, other: &Self, subpixel_tol: f64) -> bool {
        self.sensor().matches_grid(&other.sensor(), subpixel_tol)
    }
}

pure_proj_sensor::define_geo_keys!(String);

/// Order of a nonlinear [`GcpPoly`] warp (order-1 fits are represented as exact affines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolyOrder {
    /// Second order: 6 terms, needs at least 6 GCPs.
    Quadratic,
    /// Third order: 10 terms, needs at least 10 GCPs.
    Cubic,
}

/// Normalized 2D polynomial warp (order 2 or 3) fitted to ground control points, with a
/// separately fitted inverse that [`Self::to_pixel`] refines by Newton iteration.
///
/// Monomial basis (up to 10 terms for order 3):
/// `1, u, v, u^2, u*v, v^2, u^3, u^2*v, u*v^2, v^3`
#[derive(Debug, Clone, PartialEq)]
pub struct GcpPoly(geometry::GcpPoly);

/// Result of [`fit_gcps`].
#[derive(Debug, Clone, PartialEq)]
pub struct GcpFit {
    transform: PixelTransform,
    residual_px: f64,
}

impl GcpFit {
    /// The fitted transform: an exact affine when the affine residual is below 0.05 px (or
    /// there are too few GCPs for a polynomial), otherwise affine plus a [`GcpPoly`] warp.
    #[inline]
    pub fn transform(&self) -> &PixelTransform {
        &self.transform
    }

    /// Consume the fit, keeping the transform.
    #[inline]
    pub fn into_transform(self) -> PixelTransform {
        self.transform
    }

    /// Maximum pixel residual `hypot(pred_col - col, pred_row - row)` across all GCPs.
    #[inline]
    pub fn residual_px(&self) -> f64 {
        self.residual_px
    }
}

impl From<GcpFit> for PixelTransform {
    #[inline]
    fn from(fit: GcpFit) -> Self {
        fit.transform
    }
}

impl GcpPoly {
    /// Polynomial order.
    #[inline]
    pub fn order(&self) -> PolyOrder {
        match self.0.order() {
            2 => PolyOrder::Quadratic,
            3 => PolyOrder::Cubic,
            _ => unreachable!("nonlinear GCP degree"),
        }
    }

    /// Forward pixel-column normalization `(mean, scale)`: `u = (col - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn col_normalization(&self) -> (f64, f64) {
        self.0.col_normalization()
    }

    /// Forward pixel-row normalization `(mean, scale)`: `v = (row - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn row_normalization(&self) -> (f64, f64) {
        self.0.row_normalization()
    }

    /// Inverse CRS-`x` normalization `(mean, scale)`: `xn = (x - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn x_normalization(&self) -> (f64, f64) {
        self.0.x_normalization()
    }

    /// Inverse CRS-`y` normalization `(mean, scale)`: `yn = (y - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn y_normalization(&self) -> (f64, f64) {
        self.0.y_normalization()
    }

    /// Forward CRS `x` polynomial coefficients in the monomial basis
    /// `[1, u, v, u^2, u*v, v^2, u^3, u^2*v, u*v^2, v^3]` (indices `6..10` are `0.0` for
    /// [`PolyOrder::Quadratic`]).
    #[inline]
    #[must_use]
    pub fn forward_x_coeffs(&self) -> &[f64; 10] {
        self.0.forward_x_coeffs()
    }

    /// Forward CRS `y` polynomial coefficients in the same monomial basis as
    /// [`Self::forward_x_coeffs`].
    #[inline]
    #[must_use]
    pub fn forward_y_coeffs(&self) -> &[f64; 10] {
        self.0.forward_y_coeffs()
    }

    /// Inverse pixel-column polynomial coefficients in the normalized `(xn, yn)` monomial basis.
    #[inline]
    #[must_use]
    pub fn inverse_col_coeffs(&self) -> &[f64; 10] {
        self.0.inverse_col_coeffs()
    }

    /// Inverse pixel-row polynomial coefficients in the normalized `(xn, yn)` monomial basis.
    #[inline]
    #[must_use]
    pub fn inverse_row_coeffs(&self) -> &[f64; 10] {
        self.0.inverse_row_coeffs()
    }

    /// Evaluate forward: pixel `(col, row)` -> CRS `(x, y)`.
    #[inline]
    pub fn to_crs(&self, col: f64, row: f64) -> (f64, f64) {
        self.0.pixel_to_crs(col, row)
    }

    /// CRS `(x, y)` -> pixel `(col, row)`: the inverse fit refined by Newton iteration against
    /// [`Self::to_crs`], keeping the best estimate if the local Jacobian is singular or a step
    /// fails to reduce the residual.
    pub fn to_pixel(&self, x: f64, y: f64) -> (f64, f64) {
        self.0.crs_to_pixel(x, y)
    }

    /// Scale this polynomial from full-resolution pixel coordinates to an overview IFD where
    /// `col_full = col_ov * scale_x` and `row_full = row_ov * scale_y`.
    pub(crate) fn scaled_for_overview(&self, scale_x: f64, scale_y: f64) -> Self {
        Self(self.0.scaled_for_overview(scale_x, scale_y))
    }
}

/// Fit an affine (or order 2–3 polynomial when residuals exceed 0.05 px) to TIFF `ModelTiepointTag`
/// 6-tuples `(col, row, z_px, x, y, z)`.
///
/// # Example
///
/// ```
/// use cog_header::{PixelTransform, fit_gcps};
///
/// // Four corner tiepoints mapping a 100x100 raster onto [10, 20] x [40, 50].
/// let tiepoints: [f64; 24] = [
///     0.0,   0.0,   0.0, 10.0, 50.0, 0.0,
///     100.0, 0.0,   0.0, 20.0, 50.0, 0.0,
///     0.0,   100.0, 0.0, 10.0, 40.0, 0.0,
///     100.0, 100.0, 0.0, 20.0, 40.0, 0.0,
/// ];
/// let fit = fit_gcps(&tiepoints, false).expect("non-collinear GCPs");
/// assert!(fit.residual_px() < 1e-9);
///
/// let transform: PixelTransform = fit.into();
/// let (x, y) = transform.to_crs(50.0, 50.0);
/// assert!((x - 15.0).abs() < 1e-9 && (y - 45.0).abs() < 1e-9);
/// ```
pub fn fit_gcps(tiepoints: &[f64], pixel_is_point: bool) -> Option<GcpFit> {
    let fit = geometry::fit_gcps(tiepoints, pixel_is_point).ok()?;
    let residual_px = fit.residual_px();
    let (affine, poly) = fit.into_parts();
    let affine = Affine2D::from_sensor(affine);
    Some(GcpFit {
        transform: PixelTransform {
            affine,
            inverse: affine.invert()?,
            poly: poly.map(|p| Box::new(GcpPoly(p))),
        },
        residual_px,
    })
}

/// Pixel `(col, row)` ↔ CRS `(x, y)` mapping of one IFD: an invertible affine (forward and
/// inverse built together, so they cannot disagree) plus an optional nonlinear GCP warp.
#[derive(Debug, Clone, PartialEq)]
pub struct PixelTransform {
    affine: Affine2D,
    inverse: Affine2D,
    poly: Option<Box<GcpPoly>>,
}

impl PixelTransform {
    /// Wrap an affine, or `None` when it is singular or non-finite.
    #[inline]
    #[must_use]
    pub fn from_affine(affine: Affine2D) -> Option<Self> {
        let inverse = affine.invert()?;
        Some(Self {
            affine,
            inverse,
            poly: None,
        })
    }

    /// The affine part. Exact unless [`Self::gcp_poly`] is `Some`, in which case it is the
    /// best-fit order-1 approximation (fine for resolution and overview selection).
    #[inline]
    #[must_use]
    pub fn affine(&self) -> Affine2D {
        self.affine
    }

    /// Precomputed inverse of [`Self::affine`], mapping CRS `(x, y)` -> pixel `(col, row)`.
    #[inline]
    #[must_use]
    pub fn inverse(&self) -> Affine2D {
        self.inverse
    }

    /// Nonlinear GCP warp used by [`Self::to_crs`] / [`Self::to_pixel`], if any.
    #[inline]
    pub fn gcp_poly(&self) -> Option<&GcpPoly> {
        self.poly.as_deref()
    }

    /// Consume the transform, returning its owned [`GcpPoly`] warp if any.
    #[inline]
    #[must_use]
    pub fn into_gcp_poly(self) -> Option<GcpPoly> {
        self.poly.map(|p| *p)
    }

    /// Pixel `(col, row)` -> CRS `(x, y)`.
    #[inline]
    pub fn to_crs(&self, col: f64, row: f64) -> (f64, f64) {
        match self.poly.as_deref() {
            Some(poly) => poly.to_crs(col, row),
            None => self.affine.forward(col, row),
        }
    }

    /// CRS `(x, y)` -> pixel `(col, row)`.
    #[inline]
    pub fn to_pixel(&self, x: f64, y: f64) -> (f64, f64) {
        match self.poly.as_deref() {
            Some(poly) => poly.to_pixel(x, y),
            None => self.inverse.forward(x, y),
        }
    }

    /// Pixel size magnitude in CRS units, `(hypot(a, d), hypot(b, e))` of the affine.
    #[inline]
    pub fn resolution(&self) -> (f64, f64) {
        (
            crate::math::hypot(self.affine.a, self.affine.d),
            crate::math::hypot(self.affine.b, self.affine.e),
        )
    }

    /// This transform for an overview where `col_full = col_ov * scale_x` (likewise rows);
    /// `None` if the scaled affine is singular.
    pub(crate) fn scaled(&self, scale_x: f64, scale_y: f64) -> Option<Self> {
        let a = &self.affine;
        let mut out = Self::from_affine(Affine2D {
            a: a.a * scale_x,
            b: a.b * scale_y,
            c: a.c,
            d: a.d * scale_x,
            e: a.e * scale_y,
            f: a.f,
        })?;
        out.poly = self
            .poly
            .as_deref()
            .map(|p| Box::new(p.scaled_for_overview(scale_x, scale_y)));
        Some(out)
    }
}

/// RPC00B rational polynomial camera model coefficients (GeoTIFF Tag 50844 / GDAL `RPC` domain / `.RPB`).
///
/// Plain, unvalidated data; [`Rpc::new`] validates it.
///
/// # Coordinate convention
///
/// Field declarations follow the GeoTIFF Tag 50844 / RPC00B specification order (`line_off`
/// before `samp_off`, `lat_off` before `long_off`), where `line` is the image row (`y`) and
/// `samp` is the image column (`x`).
///
/// By contrast, [`Rpc::tangent_affine`] uses GDAL's `(x, y)` order: it maps full-resolution
/// pixel-corner `(col, row)` (= `(samp, line)`) to WGS84 `(lon_deg, lat_deg)` (longitude first,
/// latitude second).
///
/// Unless `pixel_is_area` is `true` (GDAL `RPC_PIXEL_IS_AREA=YES`), `(0.0, 0.0)` in RPC image
/// coordinates is the centre of the top-left pixel `(0, 0)`.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcCoeffs {
    /// `ERR_BIAS`: RMS bias error in metres (`-1.0` when unknown).
    pub err_bias: f64,
    /// `ERR_RAND`: RMS random error in metres (`-1.0` when unknown).
    pub err_rand: f64,
    /// `LINE_OFF`: line offset.
    pub line_off: f64,
    /// `SAMP_OFF`: sample offset.
    pub samp_off: f64,
    /// `LAT_OFF`: latitude offset (degrees).
    pub lat_off: f64,
    /// `LONG_OFF`: longitude offset (degrees).
    pub long_off: f64,
    /// `HEIGHT_OFF`: height offset (metres).
    pub height_off: f64,
    /// `LINE_SCALE`: line scale.
    pub line_scale: f64,
    /// `SAMP_SCALE`: sample scale.
    pub samp_scale: f64,
    /// `LAT_SCALE`: latitude scale.
    pub lat_scale: f64,
    /// `LONG_SCALE`: longitude scale.
    pub long_scale: f64,
    /// `HEIGHT_SCALE`: height scale.
    pub height_scale: f64,
    /// `LINE_NUM_COEFF_1..20`.
    pub line_num_coeff: [f64; 20],
    /// `LINE_DEN_COEFF_1..20`.
    pub line_den_coeff: [f64; 20],
    /// `SAMP_NUM_COEFF_1..20`.
    pub samp_num_coeff: [f64; 20],
    /// `SAMP_DEN_COEFF_1..20`.
    pub samp_den_coeff: [f64; 20],
    /// GDAL `RPC_PIXEL_IS_AREA=YES`: image coordinates refer to pixel corners, not centres.
    pub pixel_is_area: bool,
}

impl RpcCoeffs {
    fn sensor(&self) -> geometry::RpcCoeffs {
        geometry::RpcCoeffs {
            err_bias: self.err_bias,
            err_rand: self.err_rand,
            line_off: self.line_off,
            samp_off: self.samp_off,
            lat_off: self.lat_off,
            long_off: self.long_off,
            height_off: self.height_off,
            line_scale: self.line_scale,
            samp_scale: self.samp_scale,
            lat_scale: self.lat_scale,
            long_scale: self.long_scale,
            height_scale: self.height_scale,
            line_num_coeff: self.line_num_coeff,
            line_den_coeff: self.line_den_coeff,
            samp_num_coeff: self.samp_num_coeff,
            samp_den_coeff: self.samp_den_coeff,
            pixel_is_area: self.pixel_is_area,
        }
    }
}

/// Validated RPC00B camera model: the only form a [`crate::CogIndex`] accepts.
#[derive(Debug, Clone, PartialEq)]
pub struct Rpc {
    coeffs: RpcCoeffs,
    tangent: Affine2D,
}

impl Rpc {
    /// Validate `coeffs`.
    ///
    /// # Errors
    ///
    /// [`TiffError::InvalidRpc`] when a value is non-finite, a scale is zero, a denominator
    /// polynomial is identically zero, or the tangent affine at the model origin is singular.
    pub fn new(coeffs: RpcCoeffs) -> Result<Self, TiffError> {
        let tangent = coeffs.sensor().validate_and_tangent().map_err(|err| {
            TiffError::invalid_rpc(match err {
                pure_proj_sensor::RpcError::NonFiniteParameter => {
                    "non-finite offset, scale, or error value"
                }
                pure_proj_sensor::RpcError::ZeroScale => "scale factor is zero",
                pure_proj_sensor::RpcError::NonFiniteCoefficient => {
                    "non-finite polynomial coefficient"
                }
                pure_proj_sensor::RpcError::ZeroDenominator => {
                    "denominator polynomial is identically zero"
                }
                pure_proj_sensor::RpcError::SingularTangent => {
                    "tangent affine at model origin is singular"
                }
            })
        })?;
        Ok(Self {
            coeffs,
            tangent: Affine2D::from_sensor(tangent),
        })
    }

    /// Parse and validate a `.RPB` sidecar text file (DigitalGlobe / Maxar / Planet `RPC00B` or
    /// `RPC00A`) in one call.
    ///
    /// Shorthand for [`crate::rpc::parse_rpc_rpb`].
    ///
    /// # Errors
    ///
    /// [`TiffError::InvalidRpc`] if any required field is missing, unparseable, or fails model
    /// validation.
    pub fn from_rpb(text: &str) -> Result<Self, TiffError> {
        crate::rpc::parse_rpc_rpb(text)
    }

    /// Parse and validate the 92-double `RPCCoefficientTag` (TIFF tag 50844) layout in one call.
    ///
    /// Shorthand for [`crate::rpc::parse_rpc_tag_50844`].
    ///
    /// # Errors
    ///
    /// [`TiffError::InvalidRpc`] if `vals.len() != 92` or the model fails validation.
    pub fn from_tag_50844(vals: &[f64], pixel_is_area: bool) -> Result<Self, TiffError> {
        crate::rpc::parse_rpc_tag_50844(vals, pixel_is_area)
    }

    /// Parse and validate `GDAL_METADATA` `domain="RPC"` `(name, value)` items in one call.
    ///
    /// Shorthand for [`crate::rpc::parse_rpc_gdal_metadata_items`].
    ///
    /// # Errors
    ///
    /// [`TiffError::InvalidRpc`] if any required item is missing, unparseable, or fails model
    /// validation.
    pub fn from_gdal_metadata_items<K, V>(
        items: impl IntoIterator<Item = (K, V)>,
        pixel_is_area: bool,
    ) -> Result<Self, TiffError>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        crate::rpc::parse_rpc_gdal_metadata_items(items, pixel_is_area)
    }

    /// The validated coefficients.
    #[inline]
    pub fn coeffs(&self) -> &RpcCoeffs {
        &self.coeffs
    }

    /// Consume, returning the coefficients.
    #[inline]
    pub fn into_coeffs(self) -> RpcCoeffs {
        self.coeffs
    }

    /// Invertible 1st-order tangent affine mapping full-resolution pixel-corner `(col, row)` to
    /// WGS84 `(lon_deg, lat_deg)` (longitude = `x`, latitude = `y`) around `(long_off, lat_off,
    /// height_off)`.
    ///
    /// Note the axis order difference from [`RpcCoeffs`]: `RpcCoeffs` stores `line_off` before
    /// `samp_off` and `lat_off` before `long_off` (following Tag 50844), whereas
    /// `tangent_affine().forward(col, row)` takes `(col, row)` and returns `(lon_deg, lat_deg)`.
    ///
    /// This is a linear approximation suitable for resolution and overview selection, not for
    /// orthorectification.
    #[inline]
    #[must_use]
    pub fn tangent_affine(&self) -> Affine2D {
        self.tangent
    }

    /// Nominal full-resolution ground sample distance `(rx, ry)` in degrees per pixel.
    #[inline]
    #[must_use]
    pub fn deg_per_px(&self) -> (f64, f64) {
        let aff = self.tangent;
        (
            crate::math::hypot(aff.a, aff.d),
            crate::math::hypot(aff.b, aff.e),
        )
    }
}

impl TryFrom<RpcCoeffs> for Rpc {
    type Error = TiffError;

    #[inline]
    fn try_from(coeffs: RpcCoeffs) -> Result<Self, Self::Error> {
        Self::new(coeffs)
    }
}

impl AsRef<RpcCoeffs> for Rpc {
    #[inline]
    fn as_ref(&self) -> &RpcCoeffs {
        &self.coeffs
    }
}

impl From<Rpc> for RpcCoeffs {
    #[inline]
    fn from(rpc: Rpc) -> Self {
        rpc.coeffs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invert_handles_well_conditioned_tiny_and_huge_scales() {
        let tiny = Affine2D {
            a: 1e-16,
            b: 0.0,
            c: 10.0,
            d: 0.0,
            e: 1e-16,
            f: -20.0,
        };
        let inv = tiny
            .invert()
            .expect("well-conditioned 1e-16 diagonal must invert");
        assert!((inv.a - 1e16).abs() / 1e16 < 1e-12);
        assert!((inv.e - 1e16).abs() / 1e16 < 1e-12);
        assert!(tiny.same_basis(&tiny, 0.0));
        assert!(tiny.matches_grid(&tiny, 0.0));

        let huge = Affine2D {
            a: 1e160,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 1e160,
            f: 0.0,
        };
        let inv_huge = huge
            .invert()
            .expect("well-conditioned 1e160 diagonal must invert");
        assert!((inv_huge.a - 1e-160).abs() / 1e-160 < 1e-12);
        assert!((inv_huge.e - 1e-160).abs() / 1e-160 < 1e-12);
        assert!(huge.same_basis(&huge, 1e-12));

        // Truly singular matrices must still be rejected at any scale.
        let singular_tiny = Affine2D {
            a: 1e-16,
            b: 1e-16,
            c: 0.0,
            d: 1e-16,
            e: 1e-16,
            f: 0.0,
        };
        assert!(singular_tiny.invert().is_none());
        assert!(!singular_tiny.same_basis(&singular_tiny, 0.0));

        let zero = Affine2D {
            a: 0.0,
            b: 0.0,
            c: 1.0,
            d: 0.0,
            e: 0.0,
            f: 2.0,
        };
        assert!(zero.invert().is_none());
    }
}
