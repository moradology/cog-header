//! Geospatial leaf types: [`Affine2D`], [`PixelTransform`], GeoTIFF [`GeoKeys`], GCP polynomial
//! fits ([`GcpPoly`], [`GcpFit`], [`fit_gcps`]), and RPC00B ([`RpcCoeffs`], [`Rpc`]).
//!
//! Self-contained geospatial math; no projection engine beyond affine/polynomial warps and
//! RPC00B tangent affines.

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::TiffError;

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
        (
            self.a * col + self.b * row + self.c,
            self.d * col + self.e * row + self.f,
        )
    }

    /// Inverse transform, or `None` if any coefficient is non-finite or the matrix is singular.
    #[inline]
    #[must_use]
    pub fn invert(&self) -> Option<Self> {
        if !self.a.is_finite()
            || !self.b.is_finite()
            || !self.c.is_finite()
            || !self.d.is_finite()
            || !self.e.is_finite()
            || !self.f.is_finite()
        {
            return None;
        }
        let scale = self
            .a
            .abs()
            .max(self.b.abs())
            .max(self.d.abs())
            .max(self.e.abs());
        if scale == 0.0 || !scale.is_finite() {
            return None;
        }
        let a_n = self.a / scale;
        let b_n = self.b / scale;
        let d_n = self.d / scale;
        let e_n = self.e / scale;
        let det_n = a_n * e_n - b_n * d_n;
        if !det_n.is_finite() || det_n.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det_n;
        let a = (e_n * inv) / scale;
        let b = (-b_n * inv) / scale;
        let d = (-d_n * inv) / scale;
        let e = (a_n * inv) / scale;
        let c = -(a * self.c + b * self.f);
        let f = -(d * self.c + e * self.f);
        if !a.is_finite()
            || !b.is_finite()
            || !c.is_finite()
            || !d.is_finite()
            || !e.is_finite()
            || !f.is_finite()
        {
            return None;
        }
        Some(Self { a, b, c, d, e, f })
    }

    /// `true` when there is no rotation or shear (`b == 0 && d == 0`).
    #[inline(always)]
    pub fn is_axis_aligned(&self) -> bool {
        self.b == 0.0 && self.d == 0.0
    }

    /// Returns `true` when `self` and `other` share the same linear pixel basis `(a, b, d, e)` in
    /// `self`'s pixel coordinates: `M_self⁻¹ * M_other ≈ I` with every matrix entry within `tol`
    /// (dimensionless pixels per pixel).
    ///
    /// Works identically for north-up, south-up, and rotated/sheared grids and is independent of
    /// absolute CRS origin coordinates `(c, f)`. Returns `false` if `self` is singular, if `tol`
    /// is negative or non-finite, or if any basis coefficient is non-finite.
    pub fn same_basis(&self, other: &Self, tol: f64) -> bool {
        if !tol.is_finite() || tol < 0.0 {
            return false;
        }
        if !other.a.is_finite()
            || !other.b.is_finite()
            || !other.d.is_finite()
            || !other.e.is_finite()
        {
            return false;
        }
        let Some(inv) = self.invert() else {
            return false;
        };
        let m00 = inv.a * other.a + inv.b * other.d;
        let m01 = inv.a * other.b + inv.b * other.e;
        let m10 = inv.d * other.a + inv.e * other.d;
        let m11 = inv.d * other.b + inv.e * other.e;
        m00.is_finite()
            && m01.is_finite()
            && m10.is_finite()
            && m11.is_finite()
            && (m00 - 1.0).abs() <= tol
            && m01.abs() <= tol
            && m10.abs() <= tol
            && (m11 - 1.0).abs() <= tol
    }

    /// Express `other`'s upper-left origin `(other.c, other.f)` in `self`'s pixel coordinates
    /// `(col, row)`.
    ///
    /// Subtracts `(other.c - self.c, other.f - self.f)` before applying `self`'s inverse linear
    /// basis so precision is independent of large CRS origin coordinates (such as UTM eastings or
    /// Web Mercator metres). Returns `None` if `self` is singular or if the result is non-finite.
    pub fn pixel_offset_of(&self, other: &Self) -> Option<(f64, f64)> {
        if !other.c.is_finite() || !other.f.is_finite() {
            return None;
        }
        let inv = self.invert()?;
        let dx = other.c - self.c;
        let dy = other.f - self.f;
        let col = inv.a * dx + inv.b * dy;
        let row = inv.d * dx + inv.e * dy;
        (col.is_finite() && row.is_finite()).then_some((col, row))
    }

    /// Returns `true` when `self` and `other` define the same pixel grid in pixel coordinates:
    /// identical linear pixel basis (`same_basis(other, subpixel_tol)`) and coincident origin
    /// (`|Δcol| <= subpixel_tol && |Δrow| <= subpixel_tol`), independent of absolute CRS
    /// coordinates.
    pub fn matches_grid(&self, other: &Self, subpixel_tol: f64) -> bool {
        if !self.same_basis(other, subpixel_tol) {
            return false;
        }
        let Some((dcol, drow)) = self.pixel_offset_of(other) else {
            return false;
        };
        dcol.abs() <= subpixel_tol && drow.abs() <= subpixel_tol
    }
}

/// Decoded GeoTIFF GeoKey directory (tags 34735 / 34736 / 34737). Field names follow the GeoKey
/// names; `None` means absent. `#[non_exhaustive]` so more keys can be decoded later: start from
/// [`GeoKeys::default`] and assign fields to build one.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct GeoKeys {
    /// GTModelTypeGeoKey (1024): 1 projected, 2 geographic, 3 geocentric.
    pub model_type: Option<u16>,
    /// GTRasterTypeGeoKey (1025): 1 PixelIsArea, 2 PixelIsPoint.
    pub raster_type: Option<u16>,
    /// GeographicTypeGeoKey (2048): geographic CRS EPSG code.
    pub geographic_type: Option<u16>,
    /// VerticalGeoKey (4096), including the 3D geographic CRS for ellipsoidal height.
    pub vertical_type: Option<u16>,
    /// VerticalUnitsGeoKey (4099): 9001 metre, 9002 foot, 9003 US survey foot.
    pub vertical_units: Option<u16>,
    /// ProjectedCSTypeGeoKey (3072): projected CRS EPSG code; `32767` is user-defined.
    pub projected_cs_type: Option<u16>,
    /// ProjectionGeoKey (3074); `32767` is user-defined.
    pub projection_code: Option<u16>,
    /// ProjCoordTransGeoKey (3075): coordinate transformation method.
    pub proj_coord_trans: Option<u16>,
    /// ProjLinearUnitsGeoKey (3076): linear unit code (9001 metre).
    pub proj_linear_units: Option<u16>,
    /// GeogSemiMajorAxisGeoKey (2057).
    pub semi_major_axis: Option<f64>,
    /// GeogSemiMinorAxisGeoKey (2058).
    pub semi_minor_axis: Option<f64>,
    /// GeogInvFlatteningGeoKey (2059).
    pub inv_flattening: Option<f64>,
    /// ProjStdParallel1GeoKey (3078).
    pub std_parallel_1: Option<f64>,
    /// ProjStdParallel2GeoKey (3079).
    pub std_parallel_2: Option<f64>,
    /// ProjNatOriginLongGeoKey (3080).
    pub nat_origin_long: Option<f64>,
    /// ProjNatOriginLatGeoKey (3081).
    pub nat_origin_lat: Option<f64>,
    /// ProjFalseEastingGeoKey (3082).
    pub false_easting: Option<f64>,
    /// ProjFalseNorthingGeoKey (3083).
    pub false_northing: Option<f64>,
    /// ProjCenterLongGeoKey (3088).
    pub center_long: Option<f64>,
    /// ProjCenterLatGeoKey (3089).
    pub center_lat: Option<f64>,
    /// ProjScaleAtNatOriginGeoKey (3092).
    pub scale_at_nat_origin: Option<f64>,
    /// GeogGeodeticDatumGeoKey (2050).
    pub geodetic_datum: Option<u16>,
    /// GeogPrimeMeridianGeoKey (2051); 8901 is Greenwich.
    pub prime_meridian: Option<u16>,
    /// GeogPrimeMeridianLongGeoKey (2061); 0.0 is Greenwich.
    pub prime_meridian_long: Option<f64>,
    /// GeogAngularUnitsGeoKey (2054); 9102 is degrees.
    pub geog_angular_units: Option<u16>,
    /// GeogEllipsoidGeoKey (2056); 7019 is GRS80, 7030 is WGS84.
    pub ellipsoid: Option<u16>,
    /// ProjFalseOriginLongGeoKey (3084).
    pub false_origin_long: Option<f64>,
    /// ProjFalseOriginLatGeoKey (3085).
    pub false_origin_lat: Option<f64>,
    /// ProjFalseOriginEastingGeoKey (3086).
    pub false_origin_easting: Option<f64>,
    /// ProjFalseOriginNorthingGeoKey (3087).
    pub false_origin_northing: Option<f64>,
    /// ProjCenterEastingGeoKey (3090).
    pub center_easting: Option<f64>,
    /// ProjCenterNorthingGeoKey (3091).
    pub center_northing: Option<f64>,
    /// ProjScaleAtCenterGeoKey (3093).
    pub scale_at_center: Option<f64>,
    /// ProjAzimuthAngleGeoKey (3094).
    pub azimuth_angle: Option<f64>,
    /// ProjStraightVertPoleLongGeoKey (3095): the central meridian of a polar stereographic.
    pub straight_vert_pole_long: Option<f64>,
    /// ProjRectifiedGridAngleGeoKey (3096).
    pub rectified_grid_angle: Option<f64>,
    /// GTCitationGeoKey (1026), decoded from GeoAsciiParamsTag (34737).
    pub gt_citation: Option<String>,
    /// PCSCitationGeoKey (3073), decoded from GeoAsciiParamsTag (34737).
    /// GDAL writes `ESRI PE String = PROJCS[...]` here for projections without
    /// a GeoTIFF EPSG code or CT transform method (such as `ESRI:54009` World Mollweide).
    pub pcs_citation: Option<String>,
}

/// Maximum pixel residual (in pixels) below which a GCP set is represented as an exact
/// `Affine2D` with zero runtime polynomial overhead.
const AFFINE_RESIDUAL_THRESHOLD_PX: f64 = 0.05;

/// Order of a nonlinear [`GcpPoly`] warp (order-1 fits are represented as exact affines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolyOrder {
    /// Second order: 6 terms, needs at least 6 GCPs.
    Quadratic,
    /// Third order: 10 terms, needs at least 10 GCPs.
    Cubic,
}

impl PolyOrder {
    #[inline(always)]
    const fn degree(self) -> u8 {
        match self {
            Self::Quadratic => 2,
            Self::Cubic => 3,
        }
    }
}

/// Normalized 2D polynomial warp (order 2 or 3) fitted to ground control points, with a
/// separately fitted inverse that [`Self::to_pixel`] refines by Newton iteration.
///
/// Monomial basis (up to 10 terms for order 3):
/// `1, u, v, u^2, u*v, v^2, u^3, u^2*v, u*v^2, v^3`
#[derive(Debug, Clone, PartialEq)]
pub struct GcpPoly {
    order: PolyOrder,
    // Forward: pixel (col, row) -> CRS (x, y), on normalized (u, v).
    u_mean: f64,
    u_scale: f64,
    v_mean: f64,
    v_scale: f64,
    fwd_x: [f64; 10],
    fwd_y: [f64; 10],
    // Inverse: CRS (x, y) -> pixel (col, row), on normalized (x, y).
    x_mean: f64,
    x_scale: f64,
    y_mean: f64,
    y_scale: f64,
    inv_c: [f64; 10],
    inv_r: [f64; 10],
}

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

#[inline(always)]
fn term_count(order: u8) -> usize {
    match order {
        1 => 3,
        2 => 6,
        _ => 10,
    }
}

#[inline(always)]
fn eval_basis(u: f64, v: f64, order: u8) -> [f64; 10] {
    let mut b = [0.0f64; 10];
    b[0] = 1.0;
    b[1] = u;
    b[2] = v;
    if order >= 2 {
        let u2 = u * u;
        let uv = u * v;
        let v2 = v * v;
        b[3] = u2;
        b[4] = uv;
        b[5] = v2;
        if order >= 3 {
            b[6] = u2 * u;
            b[7] = u2 * v;
            b[8] = u * v2;
            b[9] = v2 * v;
        }
    }
    b
}

#[inline(always)]
fn dot_terms(coefs: &[f64; 10], basis: &[f64; 10], n: usize) -> f64 {
    let mut sum = 0.0;
    for i in 0..n {
        sum += coefs[i] * basis[i];
    }
    sum
}

/// Derivatives with respect to the normalized polynomial inputs.
fn gradient(c: &[f64; 10], u: f64, v: f64, order: u8) -> (f64, f64) {
    let (mut du, mut dv) = (c[1], c[2]);
    if order >= 2 {
        du += 2.0 * c[3] * u + c[4] * v;
        dv += c[4] * u + 2.0 * c[5] * v;
    }
    if order >= 3 {
        du += 3.0 * c[6] * u * u + 2.0 * c[7] * u * v + c[8] * v * v;
        dv += c[7] * u * u + 2.0 * c[8] * u * v + 3.0 * c[9] * v * v;
    }
    (du, dv)
}

impl GcpPoly {
    /// Polynomial order.
    #[inline]
    pub fn order(&self) -> PolyOrder {
        self.order
    }

    /// Forward pixel-column normalization `(mean, scale)`: `u = (col - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn col_normalization(&self) -> (f64, f64) {
        (self.u_mean, self.u_scale)
    }

    /// Forward pixel-row normalization `(mean, scale)`: `v = (row - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn row_normalization(&self) -> (f64, f64) {
        (self.v_mean, self.v_scale)
    }

    /// Inverse CRS-`x` normalization `(mean, scale)`: `xn = (x - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn x_normalization(&self) -> (f64, f64) {
        (self.x_mean, self.x_scale)
    }

    /// Inverse CRS-`y` normalization `(mean, scale)`: `yn = (y - mean) / scale`.
    #[inline]
    #[must_use]
    pub fn y_normalization(&self) -> (f64, f64) {
        (self.y_mean, self.y_scale)
    }

    /// Forward CRS `x` polynomial coefficients in the monomial basis
    /// `[1, u, v, u^2, u*v, v^2, u^3, u^2*v, u*v^2, v^3]` (indices `6..10` are `0.0` for
    /// [`PolyOrder::Quadratic`]).
    #[inline]
    #[must_use]
    pub fn forward_x_coeffs(&self) -> &[f64; 10] {
        &self.fwd_x
    }

    /// Forward CRS `y` polynomial coefficients in the same monomial basis as
    /// [`Self::forward_x_coeffs`].
    #[inline]
    #[must_use]
    pub fn forward_y_coeffs(&self) -> &[f64; 10] {
        &self.fwd_y
    }

    /// Inverse pixel-column polynomial coefficients in the normalized `(xn, yn)` monomial basis.
    #[inline]
    #[must_use]
    pub fn inverse_col_coeffs(&self) -> &[f64; 10] {
        &self.inv_c
    }

    /// Inverse pixel-row polynomial coefficients in the normalized `(xn, yn)` monomial basis.
    #[inline]
    #[must_use]
    pub fn inverse_row_coeffs(&self) -> &[f64; 10] {
        &self.inv_r
    }

    /// Evaluate forward: pixel `(col, row)` -> CRS `(x, y)`.
    #[inline]
    pub fn to_crs(&self, col: f64, row: f64) -> (f64, f64) {
        let order = self.order.degree();
        let u = (col - self.u_mean) / self.u_scale;
        let v = (row - self.v_mean) / self.v_scale;
        let b = eval_basis(u, v, order);
        let n = term_count(order);
        (dot_terms(&self.fwd_x, &b, n), dot_terms(&self.fwd_y, &b, n))
    }

    /// CRS `(x, y)` -> pixel `(col, row)`: the inverse fit refined by Newton iteration against
    /// [`Self::to_crs`], keeping the best estimate if the local Jacobian is singular or a step
    /// fails to reduce the residual.
    pub fn to_pixel(&self, x: f64, y: f64) -> (f64, f64) {
        let order = self.order.degree();
        let xn = (x - self.x_mean) / self.x_scale;
        let yn = (y - self.y_mean) / self.y_scale;
        let b = eval_basis(xn, yn, order);
        let n = term_count(order);
        let mut pixel = (dot_terms(&self.inv_c, &b, n), dot_terms(&self.inv_r, &b, n));
        let mut projected = self.to_crs(pixel.0, pixel.1);
        for _ in 0..10 {
            let (dx, dy) = (x - projected.0, y - projected.1);
            if dx == 0.0 && dy == 0.0 {
                break;
            }
            let u = (pixel.0 - self.u_mean) / self.u_scale;
            let v = (pixel.1 - self.v_mean) / self.v_scale;
            let (xu, xv) = gradient(&self.fwd_x, u, v, order);
            let (yu, yv) = gradient(&self.fwd_y, u, v, order);
            let det = xu * yv - xv * yu;
            if det == 0.0 || !det.is_finite() {
                break;
            }
            let col = pixel.0 + (yv * dx - xv * dy) / det * self.u_scale;
            let row = pixel.1 + (xu * dy - yu * dx) / det * self.v_scale;
            let next = self.to_crs(col, row);
            if crate::math::hypot(x - next.0, y - next.1) < crate::math::hypot(dx, dy) {
                pixel = (col, row);
                projected = next;
            } else {
                break;
            }
        }
        pixel
    }

    /// Scale this polynomial from full-resolution pixel coordinates to an overview IFD where
    /// `col_full = col_ov * scale_x` and `row_full = row_ov * scale_y`.
    pub(crate) fn scaled_for_overview(&self, scale_x: f64, scale_y: f64) -> Self {
        let mut out = self.clone();
        out.u_mean /= scale_x;
        out.u_scale /= scale_x;
        out.v_mean /= scale_y;
        out.v_scale /= scale_y;
        let inv_sx = 1.0 / scale_x;
        let inv_sy = 1.0 / scale_y;
        for c in &mut out.inv_c {
            *c *= inv_sx;
        }
        for r in &mut out.inv_r {
            *r *= inv_sy;
        }
        out
    }
}

fn solve_linear(n: usize, a_in: &[[f64; 10]; 10], b_in: &[f64; 10]) -> Option<[f64; 10]> {
    let mut a = *a_in;
    let mut b = *b_in;

    for col in 0..n {
        let mut piv_row = col;
        let mut piv_val = a[col][col].abs();
        for (r, row) in a.iter().enumerate().take(n).skip(col + 1) {
            let v = row[col].abs();
            if v > piv_val {
                piv_val = v;
                piv_row = r;
            }
        }
        if !piv_val.is_finite() || piv_val < 1e-12 {
            return None;
        }
        if piv_row != col {
            a.swap(col, piv_row);
            b.swap(col, piv_row);
        }
        let diag = a[col][col];
        for r in (col + 1)..n {
            let factor = a[r][col] / diag;
            a[r][col] = 0.0;
            for c in (col + 1)..n {
                a[r][c] -= factor * a[col][c];
            }
            b[r] -= factor * b[col];
        }
    }

    let mut x = [0.0f64; 10];
    for r in (0..n).rev() {
        let mut s = b[r];
        for c in (r + 1)..n {
            s -= a[r][c] * x[c];
        }
        let val = s / a[r][r];
        if !val.is_finite() {
            return None;
        }
        x[r] = val;
    }
    Some(x)
}

fn mean_scale(vals: impl Iterator<Item = f64> + Clone) -> Option<(f64, f64)> {
    let mut sum = 0.0;
    let mut cnt = 0usize;
    for v in vals.clone() {
        if !v.is_finite() {
            return None;
        }
        sum += v;
        cnt += 1;
    }
    if cnt == 0 {
        return None;
    }
    let mean = sum / (cnt as f64);
    let mut max_dev = 0.0f64;
    for v in vals {
        max_dev = max_dev.max((v - mean).abs());
    }
    let scale = if max_dev > 1e-12 { max_dev } else { 1.0 };
    Some((mean, scale))
}

type PolyPairFit = (f64, f64, f64, f64, [f64; 10], [f64; 10]);

fn fit_poly_pair(pts: &[(f64, f64, f64, f64)], order: u8) -> Option<PolyPairFit> {
    let n = term_count(order);
    if pts.len() < n {
        return None;
    }
    let (mx, sx) = mean_scale(pts.iter().map(|p| p.0))?;
    let (my, sy) = mean_scale(pts.iter().map(|p| p.1))?;

    let mut ata = [[0.0f64; 10]; 10];
    let mut atbx = [0.0f64; 10];
    let mut atby = [0.0f64; 10];

    for &(ix, iy, ox, oy) in pts {
        let u = (ix - mx) / sx;
        let v = (iy - my) / sy;
        let b = eval_basis(u, v, order);
        for r in 0..n {
            let br = b[r];
            atbx[r] += br * ox;
            atby[r] += br * oy;
            for c in r..n {
                ata[r][c] += br * b[c];
            }
        }
    }
    for r in 0..n {
        for c in 0..r {
            ata[r][c] = ata[c][r];
        }
    }

    let cx = solve_linear(n, &ata, &atbx)?;
    let cy = solve_linear(n, &ata, &atby)?;
    Some((mx, sx, my, sy, cx, cy))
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
    let (records, remainder) = tiepoints.as_chunks::<6>();
    let n_gcps = records.len();
    if !remainder.is_empty() || n_gcps < 3 {
        return None;
    }
    let shift = if pixel_is_point { 0.5 } else { 0.0 };
    let mut fwd_pts = Vec::with_capacity(n_gcps);
    let mut inv_pts = Vec::with_capacity(n_gcps);
    for &[col, row, _, x, y, _] in records {
        let col = col + shift;
        let row = row + shift;
        if !col.is_finite() || !row.is_finite() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        fwd_pts.push((col, row, x, y));
        inv_pts.push((x, y, col, row));
    }

    let (u_mean, u_scale, v_mean, v_scale, fx, fy) = fit_poly_pair(&fwd_pts, 1)?;
    let a = fx[1] / u_scale;
    let b = fx[2] / v_scale;
    let c = fx[0] - a * u_mean - b * v_mean;
    let d = fy[1] / u_scale;
    let e = fy[2] / v_scale;
    let f = fy[0] - d * u_mean - e * v_mean;
    let affine = Affine2D { a, b, c, d, e, f };
    let inv_affine = affine.invert()?;
    let fit = |poly: Option<GcpPoly>, residual_px: f64| GcpFit {
        transform: PixelTransform {
            affine,
            inverse: inv_affine,
            poly: poly.map(Box::new),
        },
        residual_px,
    };

    let mut affine_max_err = 0.0f64;
    for &(col, row, x, y) in &fwd_pts {
        let (pc, pr) = inv_affine.forward(x, y);
        affine_max_err = affine_max_err.max(crate::math::hypot(pc - col, pr - row));
    }

    if affine_max_err < AFFINE_RESIDUAL_THRESHOLD_PX || n_gcps < 6 {
        return Some(fit(None, affine_max_err));
    }

    let orders: &[PolyOrder] = if n_gcps >= 10 {
        &[PolyOrder::Cubic, PolyOrder::Quadratic]
    } else {
        &[PolyOrder::Quadratic]
    };
    for &order in orders {
        if let (Some((um, us, vm, vs, fwd_x, fwd_y)), Some((xm, xs, ym, ys, inv_c, inv_r))) = (
            fit_poly_pair(&fwd_pts, order.degree()),
            fit_poly_pair(&inv_pts, order.degree()),
        ) {
            let poly = GcpPoly {
                order,
                u_mean: um,
                u_scale: us,
                v_mean: vm,
                v_scale: vs,
                fwd_x,
                fwd_y,
                x_mean: xm,
                x_scale: xs,
                y_mean: ym,
                y_scale: ys,
                inv_c,
                inv_r,
            };
            let mut poly_max_err = 0.0f64;
            for &(col, row, x, y) in &fwd_pts {
                let (pc, pr) = poly.to_pixel(x, y);
                poly_max_err = poly_max_err.max(crate::math::hypot(pc - col, pr - row));
            }
            if poly_max_err < affine_max_err {
                return Some(fit(Some(poly), poly_max_err));
            }
        }
    }

    Some(fit(None, affine_max_err))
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
    /// Validate coefficients and compute the 1st-order tangent [`Affine2D`] in a single pass.
    fn validate_and_tangent(&self) -> Result<Affine2D, TiffError> {
        let scalars = [
            self.err_bias,
            self.err_rand,
            self.line_off,
            self.samp_off,
            self.lat_off,
            self.long_off,
            self.height_off,
            self.line_scale,
            self.samp_scale,
            self.lat_scale,
            self.long_scale,
            self.height_scale,
        ];
        if !scalars.iter().all(|v| v.is_finite()) {
            return Err(TiffError::invalid_rpc(
                "non-finite offset, scale, or error value",
            ));
        }
        if self.line_scale == 0.0
            || self.samp_scale == 0.0
            || self.lat_scale == 0.0
            || self.long_scale == 0.0
            || self.height_scale == 0.0
        {
            return Err(TiffError::invalid_rpc("scale factor is zero"));
        }
        if !self.line_num_coeff.iter().all(|v| v.is_finite())
            || !self.line_den_coeff.iter().all(|v| v.is_finite())
            || !self.samp_num_coeff.iter().all(|v| v.is_finite())
            || !self.samp_den_coeff.iter().all(|v| v.is_finite())
        {
            return Err(TiffError::invalid_rpc("non-finite polynomial coefficient"));
        }
        let line_den_nz = self.line_den_coeff.iter().any(|&v| v != 0.0);
        let samp_den_nz = self.samp_den_coeff.iter().any(|&v| v != 0.0);
        if !line_den_nz || !samp_den_nz {
            return Err(TiffError::invalid_rpc(
                "denominator polynomial is identically zero",
            ));
        }
        self.nominal_tangent_affine().ok_or(TiffError::invalid_rpc(
            "tangent affine at model origin is singular",
        ))
    }

    /// 1st-order tangent [`Affine2D`] mapping IFD-0 pixel-corner `(col, row)` -> `(lon, lat)`
    /// around `(LONG_OFF, LAT_OFF, HEIGHT_OFF)`.
    fn nominal_tangent_affine(&self) -> Option<Affine2D> {
        let dl0 = self.line_den_coeff[0];
        let ds0 = self.samp_den_coeff[0];
        if !dl0.is_finite() || !ds0.is_finite() || dl0.abs() < 1e-12 || ds0.abs() < 1e-12 {
            return None;
        }
        let nl0 = self.line_num_coeff[0];
        let ns0 = self.samp_num_coeff[0];

        let dcn_dl = (self.samp_num_coeff[1] * ds0 - ns0 * self.samp_den_coeff[1]) / (ds0 * ds0);
        let dcn_dp = (self.samp_num_coeff[2] * ds0 - ns0 * self.samp_den_coeff[2]) / (ds0 * ds0);
        let drn_dl = (self.line_num_coeff[1] * dl0 - nl0 * self.line_den_coeff[1]) / (dl0 * dl0);
        let drn_dp = (self.line_num_coeff[2] * dl0 - nl0 * self.line_den_coeff[2]) / (dl0 * dl0);

        let ds_dlon = dcn_dl * (self.samp_scale / self.long_scale);
        let ds_dlat = dcn_dp * (self.samp_scale / self.lat_scale);
        let dl_dlon = drn_dl * (self.line_scale / self.long_scale);
        let dl_dlat = drn_dp * (self.line_scale / self.lat_scale);

        let det = ds_dlon * dl_dlat - ds_dlat * dl_dlon;
        if !det.is_finite() || det.abs() < 1e-18 {
            return None;
        }

        let a = dl_dlat / det;
        let b = -ds_dlat / det;
        let d = -dl_dlon / det;
        let e = ds_dlon / det;

        let samp0 = self.samp_off + self.samp_scale * (ns0 / ds0);
        let line0 = self.line_off + self.line_scale * (nl0 / dl0);
        let off_shift = if self.pixel_is_area { 0.0 } else { 0.5 };
        let col0 = samp0 + off_shift;
        let row0 = line0 + off_shift;
        let c = self.long_off - a * col0 - b * row0;
        let f = self.lat_off - d * col0 - e * row0;
        let aff = Affine2D { a, b, c, d, e, f };
        if [a, b, c, d, e, f].iter().all(|v| v.is_finite()) && aff.invert().is_some() {
            Some(aff)
        } else {
            None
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
        let tangent = coeffs.validate_and_tangent()?;
        Ok(Self { coeffs, tangent })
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
