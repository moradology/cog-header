//! RPC00B / RPC00A metadata parsers: GeoTIFF tag 50844, GDAL `RPC` domain items, and `.RPB`
//! sidecar text.
//!
//! Each parser validates the resulting camera model via [`Rpc::new`] and returns a validated
//! [`Rpc`] (ready for [`crate::CogIndex::with_rpc`]) or a descriptive [`TiffError::InvalidRpc`].

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::TiffError;
use crate::geo::{Rpc, RpcCoeffs};

/// RPC00A -> RPC00B permutation: `rpc00b[i] = rpc00a[RPC00A_TO_B[i]]`.
const RPC00A_TO_B: [usize; 20] = [
    0, 1, 2, 3, 4, 5, 6, 8, 9, 10, 7, 11, 14, 17, 12, 15, 18, 13, 16, 19,
];

fn permute_rpc00a_to_b(coeffs: &mut [f64; 20]) {
    let orig = *coeffs;
    for (i, &src_idx) in RPC00A_TO_B.iter().enumerate() {
        coeffs[i] = orig[src_idx];
    }
}

fn parse_coeff_20(s: &str) -> Option<[f64; 20]> {
    let mut out = [0.0f64; 20];
    let mut count = 0usize;
    for tok in s.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        if count >= 20 {
            return None;
        }
        let v = tok.parse::<f64>().ok()?;
        if !v.is_finite() {
            return None;
        }
        out[count] = v;
        count += 1;
    }
    (count == 20).then_some(out)
}

/// Parse a GDAL-style boolean flag: `yes`, `true` (case-insensitive) or `1` are `true`.
#[inline]
#[must_use]
pub fn parse_bool_flag(s: &str) -> bool {
    let t = s.trim();
    t.eq_ignore_ascii_case("yes") || t.eq_ignore_ascii_case("true") || t == "1"
}

/// Parse and validate the 92-double `RPCCoefficientTag` (TIFF tag 50844) layout.
///
/// # Errors
///
/// [`TiffError::InvalidRpc`] unless `vals` has exactly 92 elements and passes [`Rpc::new`]
/// validation.
pub fn parse_rpc_tag_50844(vals: &[f64], pixel_is_area: bool) -> Result<Rpc, TiffError> {
    if vals.len() != 92 {
        return Err(TiffError::invalid_rpc(
            "RPCCoefficientTag (50844) must have exactly 92 values",
        ));
    }
    let mut line_num_coeff = [0.0f64; 20];
    let mut line_den_coeff = [0.0f64; 20];
    let mut samp_num_coeff = [0.0f64; 20];
    let mut samp_den_coeff = [0.0f64; 20];
    line_num_coeff.copy_from_slice(&vals[12..32]);
    line_den_coeff.copy_from_slice(&vals[32..52]);
    samp_num_coeff.copy_from_slice(&vals[52..72]);
    samp_den_coeff.copy_from_slice(&vals[72..92]);
    Rpc::new(RpcCoeffs {
        err_bias: vals[0],
        err_rand: vals[1],
        line_off: vals[2],
        samp_off: vals[3],
        lat_off: vals[4],
        long_off: vals[5],
        height_off: vals[6],
        line_scale: vals[7],
        samp_scale: vals[8],
        lat_scale: vals[9],
        long_scale: vals[10],
        height_scale: vals[11],
        line_num_coeff,
        line_den_coeff,
        samp_num_coeff,
        samp_den_coeff,
        pixel_is_area,
    })
}

#[derive(Default)]
struct RpcBuilder {
    err_bias: Option<f64>,
    err_rand: Option<f64>,
    line_off: Option<f64>,
    samp_off: Option<f64>,
    lat_off: Option<f64>,
    long_off: Option<f64>,
    height_off: Option<f64>,
    line_scale: Option<f64>,
    samp_scale: Option<f64>,
    lat_scale: Option<f64>,
    long_scale: Option<f64>,
    height_scale: Option<f64>,
    line_num_coeff: Option<[f64; 20]>,
    line_den_coeff: Option<[f64; 20]>,
    samp_num_coeff: Option<[f64; 20]>,
    samp_den_coeff: Option<[f64; 20]>,
}

impl RpcBuilder {
    /// `rpb`: the key comes from a `.RPB` file. Each format keeps its own spellings, as GDAL
    /// does: `.RPB` has no `SAMPLE_*` / `LON_*` names, and GDAL metadata has no camelCase ones.
    fn apply(
        &mut self,
        key: &str,
        raw_val: &str,
        rpb: bool,
        parse_scalar: fn(&str) -> Option<f64>,
        parse_list: fn(&str) -> Option<[f64; 20]>,
    ) {
        if key.len() > 24 || !key.is_ascii() {
            return;
        }
        let mut upper_buf = [0u8; 24];
        for (dst, &src) in upper_buf.iter_mut().zip(key.as_bytes()) {
            *dst = src.to_ascii_uppercase();
        }
        let upper = &upper_buf[..key.len()];
        let other_format = if rpb {
            upper.starts_with(b"SAMPLE_") || upper.starts_with(b"LON_")
        } else {
            !upper.contains(&b'_')
        };
        if other_format {
            return;
        }
        match upper {
            b"ERR_BIAS" | b"ERRBIAS" => {
                if let Some(v) = parse_scalar(raw_val) {
                    self.err_bias = Some(v);
                }
            }
            b"ERR_RAND" | b"ERRRAND" => {
                if let Some(v) = parse_scalar(raw_val) {
                    self.err_rand = Some(v);
                }
            }
            b"LINE_OFF" | b"LINEOFFSET" => self.line_off = parse_scalar(raw_val),
            b"SAMP_OFF" | b"SAMPLE_OFF" | b"SAMPOFFSET" => self.samp_off = parse_scalar(raw_val),
            b"LAT_OFF" | b"LATOFFSET" => self.lat_off = parse_scalar(raw_val),
            b"LONG_OFF" | b"LON_OFF" | b"LONGOFFSET" => self.long_off = parse_scalar(raw_val),
            b"HEIGHT_OFF" | b"HEIGHTOFFSET" => self.height_off = parse_scalar(raw_val),
            b"LINE_SCALE" | b"LINESCALE" => self.line_scale = parse_scalar(raw_val),
            b"SAMP_SCALE" | b"SAMPLE_SCALE" | b"SAMPSCALE" => {
                self.samp_scale = parse_scalar(raw_val);
            }
            b"LAT_SCALE" | b"LATSCALE" => self.lat_scale = parse_scalar(raw_val),
            b"LONG_SCALE" | b"LON_SCALE" | b"LONGSCALE" => self.long_scale = parse_scalar(raw_val),
            b"HEIGHT_SCALE" | b"HEIGHTSCALE" => self.height_scale = parse_scalar(raw_val),
            b"LINE_NUM_COEFF" | b"LINENUMCOEF" => self.line_num_coeff = parse_list(raw_val),
            b"LINE_DEN_COEFF" | b"LINEDENCOEF" => self.line_den_coeff = parse_list(raw_val),
            b"SAMP_NUM_COEFF" | b"SAMPLE_NUM_COEFF" | b"SAMPNUMCOEF" => {
                self.samp_num_coeff = parse_list(raw_val);
            }
            b"SAMP_DEN_COEFF" | b"SAMPLE_DEN_COEFF" | b"SAMPDENCOEF" => {
                self.samp_den_coeff = parse_list(raw_val);
            }
            _ => {}
        }
    }

    fn finish(self, pixel_is_area: bool, is_rpc00a: bool) -> Result<Rpc, TiffError> {
        let mut ln = self
            .line_num_coeff
            .ok_or(TiffError::invalid_rpc("missing or invalid LINE_NUM_COEFF"))?;
        let mut ld = self
            .line_den_coeff
            .ok_or(TiffError::invalid_rpc("missing or invalid LINE_DEN_COEFF"))?;
        let mut sn = self
            .samp_num_coeff
            .ok_or(TiffError::invalid_rpc("missing or invalid SAMP_NUM_COEFF"))?;
        let mut sd = self
            .samp_den_coeff
            .ok_or(TiffError::invalid_rpc("missing or invalid SAMP_DEN_COEFF"))?;
        if is_rpc00a {
            for coeffs in [&mut ln, &mut ld, &mut sn, &mut sd] {
                permute_rpc00a_to_b(coeffs);
            }
        }
        Rpc::new(RpcCoeffs {
            err_bias: self.err_bias.unwrap_or(-1.0),
            err_rand: self.err_rand.unwrap_or(-1.0),
            line_off: self
                .line_off
                .ok_or(TiffError::invalid_rpc("missing or invalid LINE_OFF"))?,
            samp_off: self
                .samp_off
                .ok_or(TiffError::invalid_rpc("missing or invalid SAMP_OFF"))?,
            lat_off: self
                .lat_off
                .ok_or(TiffError::invalid_rpc("missing or invalid LAT_OFF"))?,
            long_off: self
                .long_off
                .ok_or(TiffError::invalid_rpc("missing or invalid LONG_OFF"))?,
            height_off: self
                .height_off
                .ok_or(TiffError::invalid_rpc("missing or invalid HEIGHT_OFF"))?,
            line_scale: self
                .line_scale
                .ok_or(TiffError::invalid_rpc("missing or invalid LINE_SCALE"))?,
            samp_scale: self
                .samp_scale
                .ok_or(TiffError::invalid_rpc("missing or invalid SAMP_SCALE"))?,
            lat_scale: self
                .lat_scale
                .ok_or(TiffError::invalid_rpc("missing or invalid LAT_SCALE"))?,
            long_scale: self
                .long_scale
                .ok_or(TiffError::invalid_rpc("missing or invalid LONG_SCALE"))?,
            height_scale: self
                .height_scale
                .ok_or(TiffError::invalid_rpc("missing or invalid HEIGHT_SCALE"))?,
            line_num_coeff: ln,
            line_den_coeff: ld,
            samp_num_coeff: sn,
            samp_den_coeff: sd,
            pixel_is_area,
        })
    }
}

/// Parse and validate `GDAL_METADATA` (tag 42112) `domain="RPC"` `(name, value)` items.
///
/// Accepts any iterator of `(K, V)` pairs where `K: AsRef<str>` and `V: AsRef<str>` (such as
/// arrays, slices via `.iter().copied()`, maps, or `(String, String)` iterators) without
/// intermediate allocation.
///
/// # Errors
///
/// [`TiffError::InvalidRpc`] when a required item is missing, unparseable, or fails [`Rpc::new`]
/// validation.
pub fn parse_rpc_gdal_metadata_items<K, V>(
    items: impl IntoIterator<Item = (K, V)>,
    mut pixel_is_area: bool,
) -> Result<Rpc, TiffError>
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    let mut b = RpcBuilder::default();
    for (name, val) in items {
        let name = name.as_ref();
        let v_trim = val.as_ref().trim();
        if name.eq_ignore_ascii_case("RPC_PIXEL_IS_AREA") {
            pixel_is_area = parse_bool_flag(v_trim);
        } else {
            b.apply(
                name,
                v_trim,
                false,
                |s| s.parse::<f64>().ok(),
                parse_coeff_20,
            );
        }
    }
    b.finish(pixel_is_area, false)
}

/// Parse and validate a `.RPB` sidecar text file (DigitalGlobe / Maxar / Planet `RPC00B` or
/// `RPC00A`).
///
/// # Example
///
/// ```
/// use cog_header::{TiffError, rpc::parse_rpc_rpb};
///
/// let rpb = r#"
/// SpecId = "RPC00B";
/// BEGIN_GROUP = IMAGE
///     lineOffset = 500; sampOffset = 500;
///     latOffset = 37.75; longOffset = -122.25; heightOffset = 100;
///     lineScale = 500; sampScale = 500;
///     latScale = 0.05; longScale = 0.05; heightScale = 500;
///     lineNumCoef = (0, 0, -1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
///     lineDenCoef = (1, 0,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
///     sampNumCoef = (0, 1,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
///     sampDenCoef = (1, 0,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
/// END_GROUP = IMAGE
/// "#;
///
/// let rpc = parse_rpc_rpb(rpb)?;
/// // `tangent_affine()` maps pixel-corner (col, row) -> WGS84 (lon_deg, lat_deg).
/// let (lon, lat) = rpc.tangent_affine().forward(500.5, 500.5);
/// assert!((lon - (-122.25)).abs() < 1e-9 && (lat - 37.75).abs() < 1e-9);
/// # Ok::<(), TiffError>(())
/// ```
///
/// # Errors
///
/// [`TiffError::InvalidRpc`] when a required field is missing, unparseable, or fails [`Rpc::new`]
/// validation.
pub fn parse_rpc_rpb(text: &str) -> Result<Rpc, TiffError> {
    let mut is_rpc00a = false;
    let mut b = RpcBuilder::default();

    // Join logical `key = value;` statements across lines (supporting multi-line `(...)` lists
    // and header lines like `BEGIN_GROUP = IMAGE` that omit a trailing `;`).
    let mut rest = text;
    while let Some(eq_idx) = rest.find('=') {
        let key = rest[..eq_idx]
            .rsplit(|c: char| c.is_ascii_whitespace() || c == ';')
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let after_eq = rest[eq_idx + 1..].trim_start();
        let (raw_val, next_rest) = if after_eq.starts_with('(') {
            let close = after_eq.find(')').unwrap_or(after_eq.len());
            let val_slice = &after_eq[..=close.min(after_eq.len().saturating_sub(1))];
            let tail = after_eq.get(close + 1..).unwrap_or("");
            let tail = tail.trim_start().strip_prefix(';').unwrap_or(tail);
            (val_slice, tail)
        } else {
            let end = after_eq.find([';', '\n', '\r']).unwrap_or(after_eq.len());
            let val_slice = after_eq[..end].trim();
            let tail = after_eq.get(end + 1..).unwrap_or("");
            (val_slice, tail)
        };
        rest = next_rest;

        if key.eq_ignore_ascii_case("SpecId") || key.eq_ignore_ascii_case("spec_id") {
            let spec = raw_val.trim().trim_matches(|c| c == '"' || c == '\'');
            if spec.eq_ignore_ascii_case("RPC00A") {
                is_rpc00a = true;
            }
        } else {
            b.apply(
                key,
                raw_val,
                true,
                |s| {
                    s.trim()
                        .trim_matches(|c| c == '"' || c == '\'' || c == ';')
                        .trim()
                        .parse::<f64>()
                        .ok()
                },
                |s| parse_coeff_20(s.trim().trim_start_matches('(').trim_end_matches(')')),
            );
        }
    }

    b.finish(false, is_rpc00a)
}

#[cfg(test)]
mod tests;
