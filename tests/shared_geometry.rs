//! The public import paths must refer to the shared types without conversion.
use cog_header::{Affine2D, GeoKeys};

#[test]
fn header_geometry_uses_normalized_affines_and_shared_keys() {
    let affine = Affine2D::from_gdal([0., 1e-16, 0., 0., 0., 1e-16]);
    let shared: pure_proj_core::normalized::Affine2D = affine;
    assert!(shared.invert().is_some());

    let mut keys = GeoKeys::default();
    keys.projected_cs_type = Some(32660);
    let shared: pure_proj_core::GeoKeys = keys;
    assert_eq!(shared.projected_cs_type, Some(32660));
}
