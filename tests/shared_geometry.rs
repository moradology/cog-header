//! The public import paths must refer to the shared types without conversion.
use cog_header::{Affine2D, GeoKeys, RpcCoeffs};

#[test]
fn header_geometry_uses_normalized_affines_and_shared_keys() {
    let affine = Affine2D::from_gdal([0., 1e-16, 0., 0., 0., 1e-16]);
    let shared: pure_proj_core::Affine2D = affine;
    assert!(shared.invert_normalized().is_some());

    let mut keys = GeoKeys::default();
    keys.projected_cs_type = Some(32660);
    let shared: pure_proj_core::GeoKeys = keys;
    assert_eq!(shared.projected_cs_type, Some(32660));
}

#[test]
fn rpc_coeffs_is_the_sensor_type() {
    let _: fn(RpcCoeffs) -> pure_proj_sensor::RpcCoeffs = core::convert::identity;
}
