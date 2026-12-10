use super::*;
use crate::error::TiffError;
use crate::geo::Rpc;
#[allow(unused_imports)]
use crate::prelude::*;

fn sample_rpc00b() -> RpcCoeffs {
    let mut line_num = [0.0; 20];
    let mut line_den = [0.0; 20];
    let mut samp_num = [0.0; 20];
    let mut samp_den = [0.0; 20];
    line_num[2] = -1.0; // -P (north-up)
    line_num[3] = 0.02; // height parallax
    line_den[0] = 1.0;
    samp_num[1] = 1.0; // +L
    samp_num[3] = 0.05; // off-nadir height parallax
    samp_den[0] = 1.0;
    RpcCoeffs {
        err_bias: 1.2,
        err_rand: 0.4,
        line_off: 500.0,
        samp_off: 500.0,
        lat_off: 37.75,
        long_off: -122.25,
        height_off: 100.0,
        line_scale: 500.0,
        samp_scale: 500.0,
        lat_scale: 0.05,
        long_scale: 0.05,
        height_scale: 500.0,
        line_num_coeff: line_num,
        line_den_coeff: line_den,
        samp_num_coeff: samp_num,
        samp_den_coeff: samp_den,
        pixel_is_area: false,
    }
}

#[test]
fn parses_tag_50844_and_rejects_zero_scale() {
    let rpc = sample_rpc00b();
    let mut v = Vec::with_capacity(92);
    v.extend_from_slice(&[
        rpc.err_bias,
        rpc.err_rand,
        rpc.line_off,
        rpc.samp_off,
        rpc.lat_off,
        rpc.long_off,
        rpc.height_off,
        rpc.line_scale,
        rpc.samp_scale,
        rpc.lat_scale,
        rpc.long_scale,
        rpc.height_scale,
    ]);
    v.extend_from_slice(&rpc.line_num_coeff);
    v.extend_from_slice(&rpc.line_den_coeff);
    v.extend_from_slice(&rpc.samp_num_coeff);
    v.extend_from_slice(&rpc.samp_den_coeff);
    assert_eq!(v.len(), 92);

    let valid = parse_rpc_tag_50844(&v, false).expect("92 doubles");
    assert_eq!(valid.coeffs(), &rpc);
    let (rx, ry) = valid.deg_per_px();
    assert!((rx - 1e-4).abs() < 1e-12);
    assert!((ry - 1e-4).abs() < 1e-12);
    assert!(valid.tangent_affine().invert().is_some());
    assert!(matches!(
        parse_rpc_tag_50844(&v[..91], false),
        Err(TiffError::InvalidRpc { reason }) if reason.contains("92")
    ));

    let rejected_reason = |vals: &[f64]| -> &'static str {
        match parse_rpc_tag_50844(vals, false) {
            Err(TiffError::InvalidRpc { reason }) => reason,
            other => panic!("expected InvalidRpc, got {other:?}"),
        }
    };
    // Zero-filled 92-double array (like sweep40_mm1) must be rejected cleanly
    assert_eq!(rejected_reason(&[0.0; 92]), "scale factor is zero");

    // Zero height_scale must be rejected
    let mut bad_h = v.clone();
    bad_h[11] = 0.0;
    assert_eq!(rejected_reason(&bad_h), "scale factor is zero");

    // NaN coefficient must be rejected
    let mut bad_nan = v.clone();
    bad_nan[12] = f64::NAN;
    assert_eq!(
        rejected_reason(&bad_nan),
        "non-finite polynomial coefficient"
    );

    // A singular tangent (no sample derivative) must be rejected
    let mut singular = v.clone();
    singular[52 + 1] = 0.0;
    assert_eq!(
        rejected_reason(&singular),
        "tangent affine at model origin is singular"
    );
}

#[test]
fn parses_rpb_rpc00b_and_rpc00a_permutation() {
    let rpb_b = r#"
satId = "WV02";
SpecId = "RPC00B";
BEGIN_GROUP = IMAGE
    errBias = 1.2;
    errRand = 0.4;
    lineOffset = 500.0;
    sampOffset = 500.0;
    latOffset = 37.75;
    longOffset = -122.25;
    heightOffset = 100.0;
    lineScale = 500.0;
    sampScale = 500.0;
    latScale = 0.05;
    longScale = 0.05;
    heightScale = 500.0;
    lineNumCoef = (0, 0, -1, 0.02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    lineDenCoef = (1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampNumCoef = (0, 1, 0, 0.05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampDenCoef = (1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
END_GROUP = IMAGE
END;
"#;
    let parsed = Rpc::from_rpb(rpb_b).expect("valid RPC00B RPB");
    assert_eq!(parsed.coeffs(), &sample_rpc00b());
    // GDAL-metadata-only spellings are not RPB keys, as in GDAL.
    let with_gdal_key = rpb_b.replace("END_GROUP", "LON_OFF = 5.0;\nEND_GROUP");
    assert_eq!(
        parse_rpc_rpb(&with_gdal_key).unwrap().coeffs(),
        &sample_rpc00b()
    );
    // Missing field reports which field is missing.
    assert!(matches!(
        parse_rpc_rpb("lineOffset = 500;"),
        Err(TiffError::InvalidRpc { reason }) if reason.contains("LINE_NUM_COEFF")
    ));
    // ...and RPB camelCase spellings are not GDAL metadata keys.
    let want = sample_rpc00b();
    let coef = |c: &[f64; 20]| c.iter().map(f64::to_string).collect::<Vec<_>>().join(" ");
    let (ln, ld) = (coef(&want.line_num_coeff), coef(&want.line_den_coeff));
    let (sn, sd) = (coef(&want.samp_num_coeff), coef(&want.samp_den_coeff));
    let items = [
        ("ERR_BIAS", "1.2"),
        ("ERR_RAND", "0.4"),
        ("LINE_OFF", "500"),
        ("SAMP_OFF", "500"),
        ("LAT_OFF", "37.75"),
        ("LONG_OFF", "-122.25"),
        ("HEIGHT_OFF", "100"),
        ("LINE_SCALE", "500"),
        ("SAMP_SCALE", "500"),
        ("LAT_SCALE", "0.05"),
        ("LONG_SCALE", "0.05"),
        ("HEIGHT_SCALE", "500"),
        ("LINE_NUM_COEFF", &ln),
        ("LINE_DEN_COEFF", &ld),
        ("SAMP_NUM_COEFF", &sn),
        ("SAMP_DEN_COEFF", &sd),
        ("longOffset", "5"),
    ];
    assert_eq!(
        parse_rpc_gdal_metadata_items(items, false)
            .unwrap()
            .coeffs(),
        &want
    );

    // RPC00A puts PLH at index 7, L^2 at 8, L^2P at 12, LP^2 at 14, L^2H at 13, LH^2 at 17, P^2H at 16, PH^2 at 18
    let rpb_a = r#"
SpecId = "RPC00A";
BEGIN_GROUP = IMAGE
    lineOffset = 500; sampOffset = 500; latOffset = 37.75; longOffset = -122.25; heightOffset = 100;
    lineScale = 500; sampScale = 500; latScale = 0.05; longScale = 0.05; heightScale = 500;
    lineNumCoef = (0, 0, -1, 0, 0, 0, 0, 0.77, 0.22, 0, 0, 0, 0.44, 0, 0.55, 0, 0, 0, 0, 0);
    lineDenCoef = (1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampNumCoef = (0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampDenCoef = (1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
END_GROUP = IMAGE
"#;
    let parsed_a = parse_rpc_rpb(rpb_a).expect("valid RPC00A RPB");
    assert_eq!(parsed_a.coeffs().line_num_coeff[7], 0.22); // L^2
    assert_eq!(parsed_a.coeffs().line_num_coeff[10], 0.77); // PLH
    assert_eq!(parsed_a.coeffs().line_num_coeff[12], 0.55); // LP^2
    assert_eq!(parsed_a.coeffs().line_num_coeff[14], 0.44); // L^2P

    // Trait conversions on Rpc / RpcCoeffs.
    let coeffs: RpcCoeffs = parsed_a.into();
    let roundtrip = Rpc::try_from(coeffs.clone()).expect("TryFrom<RpcCoeffs>");
    assert_eq!(roundtrip.as_ref(), &coeffs);
}
