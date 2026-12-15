//! Backfilled `#[ignore]` oracle tests proving open issues #37–#41, #43, #45–#48, and #55
//! in `cog-header`. (Issue #42 lives in `tests/oracle.rs` beside `same()`.)
//!
//! Each test asserts the **correct** post-fix behavior and MUST FAIL on current code when run
//! with `cargo test --all-features --test issue_backfill_oracle -- --ignored`.

use cog_header::{
    Compression, GeorefSource, OwnedBand, ParseLimits, SampleType, TiffError, parse_cog,
    parse_cog_with_limits, parse_grids,
};

type RawIfdEntry = (u16, u16, u32, Vec<u8>);

/// Simple Classic little-endian TIFF builder supporting multiple IFDs and arbitrary out-of-line
/// tag payloads.
#[derive(Clone)]
struct IfdBuilder {
    entries: Vec<RawIfdEntry>,
}

impl IfdBuilder {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn short(mut self, tag: u16, val: u16) -> Self {
        self.entries.push((tag, 3, 1, val.to_le_bytes().to_vec()));
        self
    }

    fn shorts(mut self, tag: u16, vals: &[u16]) -> Self {
        let mut bytes = Vec::with_capacity(vals.len() * 2);
        for &v in vals {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.entries.push((tag, 3, vals.len() as u32, bytes));
        self
    }

    fn long(mut self, tag: u16, val: u32) -> Self {
        self.entries.push((tag, 4, 1, val.to_le_bytes().to_vec()));
        self
    }

    fn longs(mut self, tag: u16, vals: &[u32]) -> Self {
        let mut bytes = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.entries.push((tag, 4, vals.len() as u32, bytes));
        self
    }

    fn floats(mut self, tag: u16, vals: &[f32]) -> Self {
        let mut bytes = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.entries.push((tag, 11, vals.len() as u32, bytes));
        self
    }

    fn doubles(mut self, tag: u16, vals: &[f64]) -> Self {
        let mut bytes = Vec::with_capacity(vals.len() * 8);
        for &v in vals {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.entries.push((tag, 12, vals.len() as u32, bytes));
        self
    }

    fn ascii(mut self, tag: u16, s: &str) -> Self {
        let mut bytes = s.as_bytes().to_vec();
        if !bytes.ends_with(&[0]) {
            bytes.push(0);
        }
        self.entries.push((tag, 2, bytes.len() as u32, bytes));
        self
    }

    fn base_tiled_4x4(n_bands: u16) -> Self {
        let mut b = Self::new()
            .long(256, 4) // ImageWidth
            .long(257, 4) // ImageLength
            .short(259, 1) // Compression = None
            .short(262, if n_bands >= 3 { 2 } else { 1 }) // Photometric
            .short(277, n_bands) // SamplesPerPixel
            .short(284, 1) // PlanarConfiguration = Chunky
            .long(322, 4) // TileWidth
            .long(323, 4) // TileLength
            .long(324, 0) // TileOffsets (patched / dummy)
            .long(325, 16 * u32::from(n_bands)); // TileByteCounts
        let bps = vec![8u16; usize::from(n_bands)];
        b = b.shorts(258, &bps);
        b
    }

    fn set_or_replace(mut self, tag: u16, ty: u16, count: u32, payload: Vec<u8>) -> Self {
        self.entries.retain(|(t, _, _, _)| *t != tag);
        self.entries.push((tag, ty, count, payload));
        self
    }
}

/// Serialize a chain of IFDs (where `next_ifd` links `ifds[i] -> ifds[i+1]` when `chain[i]` is
/// `Some(next_idx)`). Also supports patching a tag's LONG value with the byte offset of another
/// IFD (e.g. `TAG_SUB_IFDS = 330`).
fn build_tiff(
    ifds: &[IfdBuilder],
    next_links: &[Option<usize>],
    sub_ifd_patches: &[(usize, usize)],
) -> Vec<u8> {
    assert_eq!(ifds.len(), next_links.len());
    let mut sorted_ifds: Vec<Vec<RawIfdEntry>> = ifds
        .iter()
        .map(|b| {
            let mut e = b.entries.clone();
            e.sort_by_key(|(tag, _, _, _)| *tag);
            e
        })
        .collect();

    // Reserve placeholder entries for sub_ifd_patches if not already present.
    for &(parent_idx, _) in sub_ifd_patches {
        if !sorted_ifds[parent_idx].iter().any(|(t, _, _, _)| *t == 330) {
            sorted_ifds[parent_idx].push((330, 4, 1, 0u32.to_le_bytes().to_vec()));
            sorted_ifds[parent_idx].sort_by_key(|(tag, _, _, _)| *tag);
        }
    }

    // Compute layout: header (8 bytes), then each IFD followed by its out-of-line payloads.
    let mut ifd_offsets = vec![0u32; sorted_ifds.len()];
    let mut cursor = 8u32;
    for (idx, entries) in sorted_ifds.iter().enumerate() {
        ifd_offsets[idx] = cursor;
        cursor += 2 + (entries.len() as u32) * 12 + 4;
        for (_, _, _, payload) in entries {
            if payload.len() > 4 {
                cursor += payload.len() as u32;
            }
        }
    }

    // Patch SubIFDs offsets.
    for &(parent_idx, child_idx) in sub_ifd_patches {
        let child_off = ifd_offsets[child_idx];
        for (tag, _, _, payload) in &mut sorted_ifds[parent_idx] {
            if *tag == 330 {
                *payload = child_off.to_le_bytes().to_vec();
            }
        }
    }

    let mut out = Vec::with_capacity(cursor as usize + 64);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd_offsets[0].to_le_bytes());

    for (idx, entries) in sorted_ifds.iter().enumerate() {
        assert_eq!(out.len() as u32, ifd_offsets[idx]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let mut data_cursor = ifd_offsets[idx] + 2 + (entries.len() as u32) * 12 + 4;
        let mut ool_blobs: Vec<&[u8]> = Vec::new();
        for (tag, ty, count, payload) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if payload.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..payload.len()].copy_from_slice(payload);
                out.extend_from_slice(&inline);
            } else {
                out.extend_from_slice(&data_cursor.to_le_bytes());
                data_cursor += payload.len() as u32;
                ool_blobs.push(payload.as_slice());
            }
        }
        let next_off = next_links[idx].map_or(0u32, |n| ifd_offsets[n]);
        out.extend_from_slice(&next_off.to_le_bytes());
        for blob in ool_blobs {
            out.extend_from_slice(blob);
        }
    }

    // Append dummy tile data so offsets are in-bounds if inspected.
    out.resize(out.len() + 64, 0);
    out
}

#[test]
fn issue_37_mask_ifd_lerc_additional_compression_and_validation() {
    let main = IfdBuilder::base_tiled_4x4(1);
    let mask_lerc_zstd = IfdBuilder::base_tiled_4x4(1)
        .long(254, 4) // NewSubfileType = transparency mask
        .set_or_replace(259, 3, 1, 34887u16.to_le_bytes().to_vec()) // Compression = LERC
        .longs(50674, &[4, 2]); // LercParameters = [v4, Zstd]
    let bytes = build_tiff(&[main.clone(), mask_lerc_zstd], &[Some(1), None], &[]);
    let idx = parse_cog(&bytes).expect("valid COG with LERC+Zstd internal mask");
    let mask = idx.full_res().mask().expect("mask IFD should be attached");
    assert_eq!(
        mask.layout().compression(),
        Compression::LercZstd,
        "internal mask IFD must preserve LercZstd refinement from TAG_LERC_PARAMETERS"
    );

    // Mask IFD with SamplesPerPixel = 2 must not be silently accepted as a valid 1-band mask.
    let mask_two_samples = IfdBuilder::base_tiled_4x4(2).long(254, 4);
    let bytes_bad = build_tiff(&[main, mask_two_samples], &[Some(1), None], &[]);
    if let Ok(idx_bad) = parse_cog(&bytes_bad) {
        assert!(
            idx_bad.full_res().mask().is_none(),
            "mask IFD with SamplesPerPixel=2 must be rejected or ignored, not accepted"
        );
    }
}

#[test]
fn issue_38_lerc_parameters_propagates_limit_exceeded() {
    // LercParameters = [4, 2] as LONG[2]: 8 wire bytes, 16 decoded u64 bytes.
    let ifd = IfdBuilder::base_tiled_4x4(1)
        .set_or_replace(259, 3, 1, 34887u16.to_le_bytes().to_vec())
        .longs(50674, &[4, 2]);
    let bytes = build_tiff(&[ifd], &[None], &[]);

    let mut limits = ParseLimits::default();
    limits.max_tag_array_bytes = 8;
    let err = parse_cog_with_limits(&bytes, &limits)
        .expect_err("LercParameters exceeding max_tag_array_bytes must return LimitExceeded");
    assert!(
        matches!(err, TiffError::LimitExceeded { .. }),
        "expected TiffError::LimitExceeded, got {err:?}"
    );
}

#[test]
fn issue_39_ycbcr_subsampling_non_short_ignored_for_non_ycbcr_ifd() {
    // Non-YCbCr (MinIsBlack) IFD carrying YCbCrSubSampling (530) with LONG[2] instead of SHORT[2].
    let ifd = IfdBuilder::base_tiled_4x4(1).longs(530, &[2, 2]);
    let bytes = build_tiff(&[ifd], &[None], &[]);
    parse_cog(&bytes).expect("non-YCbCr IFD must not abort on non-SHORT YCbCrSubSampling tag");
}

#[test]
fn issue_40_retained_gdal_nodata_charged_to_max_metadata_bytes() {
    // 4 bands charge 4 * size_of::<OwnedBand>() to retained metadata, while decoded tags stay small.
    // A 200-byte GDAL_NODATA fits in decoded-tag budget but must push retained metadata over limit.
    let nodata_str = format!("-9999.{}", "0".repeat(194));
    let ifd = IfdBuilder::base_tiled_4x4(4).ascii(42113, &nodata_str);
    let bytes = build_tiff(&[ifd], &[None], &[]);

    let base_retained = 4 * core::mem::size_of::<OwnedBand>();
    let mut limits = ParseLimits::default();
    limits.max_metadata_bytes = base_retained + 64;
    let err = parse_cog_with_limits(&bytes, &limits)
        .expect_err("retained GDAL_NODATA string must count toward max_metadata_bytes");
    assert!(
        matches!(err, TiffError::LimitExceeded { .. }),
        "expected TiffError::LimitExceeded, got {err:?}"
    );
}

#[test]
fn issue_41_gdal_meta_comments_cdata_and_invalid_sample_attr() {
    let xml = concat!(
        "<GDALMetadata>",
        "<Item name=\"DESCRIPTION\" sample=\"0\" role=\"description\">A<!-- </Item> -->B</Item>",
        "<Item name=\"SCALE\" sample=\"0\" role=\"scale\"><![CDATA[0.25]]></Item>",
        "<Item name=\"DESCRIPTION\" sample=\"invalid\" role=\"description\">ShouldNotBroadcast</Item>",
        "</GDALMetadata>"
    );
    let ifd = IfdBuilder::base_tiled_4x4(2).ascii(42112, xml);
    let bytes = build_tiff(&[ifd], &[None], &[]);
    let idx = parse_cog(&bytes).expect("parse_cog should succeed");

    let b0 = idx.band(0).expect("band 0");
    let b1 = idx.band(1).expect("band 1");
    assert_eq!(
        b0.description(),
        "AB",
        "XML comment containing </Item> must not truncate item body"
    );
    assert!(
        (b0.scale() - 0.25).abs() < 1e-12,
        "CDATA inside <Item> must be unwrapped before parsing scale, got {}",
        b0.scale()
    );
    assert_eq!(
        b1.description(),
        "",
        "invalid sample=\"invalid\" attribute must not broadcast description to other bands"
    );
}

#[test]
fn issue_43_parse_grids_follows_next_ifd_chains_inside_subifds() {
    let root = IfdBuilder::base_tiled_4x4(1);
    let sub_a = IfdBuilder::base_tiled_4x4(1);
    let sub_b = IfdBuilder::base_tiled_4x4(1);
    // root -> SubIFDs[sub_a], and sub_a.next_ifd -> sub_b.
    let bytes = build_tiff(&[root, sub_a, sub_b], &[None, Some(2), None], &[(0, 1)]);
    let grids = parse_grids(&bytes, &ParseLimits::default()).expect("parse_grids should succeed");
    assert_eq!(
        grids.len(),
        3,
        "parse_grids must follow next_ifd chains inside SubIFDs (got {} grids)",
        grids.len()
    );
    assert_eq!(grids[1].parent(), Some(0));
    assert_eq!(grids[2].parent(), Some(0));
}

#[test]
fn issue_45_epsg_rejects_reserved_and_private_use_geokey_codes() {
    // GeoKeyDirectory: version=1, rev=1.0, num_keys=1, ProjectedCSTypeGeoKey (3072) = 40000 (private-use).
    let ifd_private = IfdBuilder::base_tiled_4x4(1).shorts(34735, &[1, 1, 0, 1, 3072, 0, 1, 40000]);
    let idx_private = parse_cog(&build_tiff(&[ifd_private], &[None], &[])).expect("parse_cog");
    assert_eq!(
        idx_private.epsg(),
        None,
        "private-use ProjectedCSTypeGeoKey 40000 must not be exposed as an EPSG code"
    );

    // GeographicTypeGeoKey (2048) = 42 (reserved 1..=1023).
    let ifd_reserved = IfdBuilder::base_tiled_4x4(1).shorts(34735, &[1, 1, 0, 1, 2048, 0, 1, 42]);
    let idx_reserved = parse_cog(&build_tiff(&[ifd_reserved], &[None], &[])).expect("parse_cog");
    assert_eq!(
        idx_reserved.epsg(),
        None,
        "reserved GeographicTypeGeoKey 42 must not be exposed as an EPSG code"
    );
}

#[test]
fn issue_46_geotiff_transform_tag_cardinality_validation() {
    // ModelPixelScale (33550) requires count == 3; count == 2 must be rejected.
    let bad_scale = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[10.0, 10.0])
        .doubles(33922, &[0.0, 0.0, 0.0, 100.0, 200.0, 0.0]);
    assert!(
        parse_cog(&build_tiff(&[bad_scale], &[None], &[])).is_err(),
        "ModelPixelScale with count=2 must be rejected"
    );

    // ModelTiepoint (33922) requires non-zero multiple of 6; count == 7 must be rejected.
    let bad_tiepoint = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[10.0, 10.0, 0.0])
        .doubles(33922, &[0.0, 0.0, 0.0, 100.0, 200.0, 0.0, 999.0]);
    assert!(
        parse_cog(&build_tiff(&[bad_tiepoint], &[None], &[])).is_err(),
        "ModelTiepoint with count=7 must be rejected"
    );

    // ModelTransformation (34264) requires count == 16; count == 17 must be rejected.
    let mut mat = vec![0.0; 17];
    mat[0] = 1.0;
    mat[5] = -1.0;
    mat[15] = 1.0;
    let bad_transform = IfdBuilder::base_tiled_4x4(1).doubles(34264, &mat);
    assert!(
        parse_cog(&build_tiff(&[bad_transform], &[None], &[])).is_err(),
        "ModelTransformation with count=17 must be rejected"
    );
}

#[test]
fn issue_47_missing_rpc_err_bias_and_err_rand_default_to_minus_one() {
    let rpb = r#"
SpecId = "RPC00B";
BEGIN_GROUP = IMAGE
    lineOffset = 500; sampOffset = 500;
    latOffset = 37.75; longOffset = -122.25; heightOffset = 100;
    lineScale = 500; sampScale = 500;
    latScale = 0.05; longScale = 0.05; heightScale = 500;
    lineNumCoef = (0, 0, -1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    lineDenCoef = (1, 0,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampNumCoef = (0, 1,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    sampDenCoef = (1, 0,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
END_GROUP = IMAGE
"#;
    let rpc = cog_header::Rpc::from_rpb(rpb).expect("valid RPB without errBias/errRand");
    assert_eq!(
        rpc.coeffs().err_bias,
        -1.0,
        "missing errBias must default to -1.0"
    );
    assert_eq!(
        rpc.coeffs().err_rand,
        -1.0,
        "missing errRand must default to -1.0"
    );

    let gdal_items = [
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
        ("LINE_NUM_COEFF", "0 0 -1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0"),
        ("LINE_DEN_COEFF", "1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0"),
        ("SAMP_NUM_COEFF", "0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0"),
        ("SAMP_DEN_COEFF", "1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0"),
    ];
    let rpc_gdal = cog_header::Rpc::from_gdal_metadata_items(gdal_items, false)
        .expect("valid GDAL RPC without ERR_BIAS");
    assert_eq!(
        rpc_gdal.coeffs().err_bias,
        -1.0,
        "missing ERR_BIAS must default to -1.0"
    );
    assert_eq!(
        rpc_gdal.coeffs().err_rand,
        -1.0,
        "missing ERR_RAND must default to -1.0"
    );
}

#[test]
fn issue_48_sample_type_row_bytes_intermediate_overflow() {
    let width = (usize::MAX / 3) + 1;
    let expected_u12 = usize::try_from((width as u128 * 3).div_ceil(2)).unwrap();
    assert_eq!(
        SampleType::Uint12.row_bytes(width, 1),
        Some(expected_u12),
        "Uint12::row_bytes must not overflow intermediate samples*3 when packed result fits in usize"
    );

    let expected_u1 = usize::try_from((width as u128 * 3).div_ceil(8)).unwrap();
    assert_eq!(
        SampleType::Uint1.row_bytes(width, 3),
        Some(expected_u1),
        "Uint1::row_bytes must not overflow intermediate width*bands when packed result fits in usize"
    );
}

#[test]
fn issue_55_color_map_unscaled_8bit_palette_matches_gdal() {
    // 8-bit palette TIFF whose ColorMap (tag 320, 3*256 SHORTs) uses unscaled 0..=255 values.
    let mut cmap = vec![0u16; 768];
    cmap[1] = 255; // R[1]
    cmap[256 + 1] = 128; // G[1]
    cmap[512 + 1] = 64; // B[1]

    let ifd = IfdBuilder::base_tiled_4x4(1)
        .set_or_replace(262, 3, 1, 3u16.to_le_bytes().to_vec()) // Photometric = Palette
        .shorts(320, &cmap);
    let bytes = build_tiff(&[ifd], &[None], &[]);
    let idx = parse_cog(&bytes).expect("parse_cog should succeed");
    let lut = idx.color_map().expect("palette TIFF must have color_map");
    assert_eq!(
        lut[1],
        [255, 128, 64, 255],
        "unscaled 0..=255 ColorMap must be preserved like GDAL instead of >> 8 turning it black"
    );
}

#[test]
fn issue_81_model_transformation_vs_tiepoint_pixel_scale_precedence() {
    // ModelTransformation has scale 20, origin (100, 200), while Tiepoint+PixelScale has
    // scale 10, origin (500000, 4000000). GDAL prefers Tiepoint+PixelScale.
    let model_transform = [
        20.0, 0.0, 0.0, 100.0, //
        0.0, -20.0, 0.0, 200.0, //
        0.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let ifd = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[10.0, 10.0, 0.0])
        .doubles(33922, &[0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0])
        .doubles(34264, &model_transform);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).expect("parse_cog should succeed");
    assert_eq!(idx.georef(), GeorefSource::Affine);
    let a = idx.full_res().transform().expect("transform").affine();
    assert_eq!(
        (a.a, a.b, a.c, a.d, a.e, a.f),
        (10.0, 0.0, 500_000.0, 0.0, -10.0, 4_000_000.0)
    );

    // When PixelScale is degenerate (0.0), fall back to ModelTransformation.
    let ifd_fallback = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[0.0, 10.0, 0.0])
        .doubles(33922, &[0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0])
        .doubles(34264, &model_transform);
    let idx_fallback =
        parse_cog(&build_tiff(&[ifd_fallback], &[None], &[])).expect("parse_cog should succeed");
    assert_eq!(idx_fallback.georef(), GeorefSource::Affine);
    let af = idx_fallback
        .full_res()
        .transform()
        .expect("transform")
        .affine();
    assert_eq!(
        (af.a, af.b, af.c, af.d, af.e, af.f),
        (20.0, 0.0, 100.0, 0.0, -20.0, 200.0)
    );
}

#[test]
fn issue_81_negative_pixel_scale_y_ignored_like_gdal() {
    let ifd = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[10.0, -10.0, 0.0])
        .doubles(33922, &[0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0]);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).expect("parse_cog should succeed");
    assert_eq!(idx.georef(), GeorefSource::Affine);
    let a = idx.full_res().transform().expect("transform").affine();
    assert_eq!(
        (a.a, a.b, a.c, a.d, a.e, a.f),
        (10.0, 0.0, 500_000.0, 0.0, -10.0, 4_000_000.0)
    );

    // Non-zero tiepoint pixel coordinate (I=2, J=3) uses sy = -10.0 for f as well.
    let ifd_offset = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[10.0, -10.0, 0.0])
        .doubles(33922, &[2.0, 3.0, 0.0, 500_000.0, 4_000_000.0, 0.0]);
    let idx_offset =
        parse_cog(&build_tiff(&[ifd_offset], &[None], &[])).expect("parse_cog should succeed");
    let ao = idx_offset
        .full_res()
        .transform()
        .expect("transform")
        .affine();
    assert_eq!(
        (ao.a, ao.b, ao.c, ao.d, ao.e, ao.f),
        (10.0, 0.0, 499_980.0, 0.0, -10.0, 4_000_030.0)
    );
}

#[test]
fn issue_81_two_tiepoints_without_pixel_scale_succeeds_with_no_transform() {
    let two_gcps = [
        0.0,
        0.0,
        0.0,
        500_000.0,
        4_000_000.0,
        0.0, // GCP 0
        4.0,
        4.0,
        0.0,
        500_040.0,
        3_999_960.0,
        0.0, // GCP 1
    ];
    let ifd = IfdBuilder::base_tiled_4x4(1).doubles(33922, &two_gcps);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[]))
        .expect("2 tiepoints without PixelScale must not fail parse_cog");
    assert_eq!(idx.georef(), GeorefSource::None);
    assert!(idx.full_res().transform().is_none());
    assert_eq!(idx.tiepoints(), &two_gcps);
}

#[test]
fn issue_81_float_typed_tiepoint_pixel_scale_and_model_transform() {
    let ifd = IfdBuilder::base_tiled_4x4(1)
        .floats(33550, &[10.0, 10.0, 0.0])
        .floats(33922, &[0.0, 0.0, 0.0, 500_000.0, 4_000_000.0, 0.0]);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[]))
        .expect("FLOAT-typed ModelPixelScale/ModelTiepoint must widen to f64");
    assert_eq!(idx.georef(), GeorefSource::Affine);
    let a = idx.full_res().transform().expect("transform").affine();
    assert_eq!(
        (a.a, a.b, a.c, a.d, a.e, a.f),
        (10.0, 0.0, 500_000.0, 0.0, -10.0, 4_000_000.0)
    );

    // ModelTransformation (34264) written as FLOAT should also widen cleanly.
    let model_transform = [
        20.0_f32, 0.0, 0.0, 100.0, //
        0.0, -20.0, 0.0, 200.0, //
        0.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];
    let ifd_mt = IfdBuilder::base_tiled_4x4(1).floats(34264, &model_transform);
    let idx_mt = parse_cog(&build_tiff(&[ifd_mt], &[None], &[]))
        .expect("FLOAT-typed ModelTransformation must widen to f64");
    let am = idx_mt.full_res().transform().expect("transform").affine();
    assert_eq!(
        (am.a, am.b, am.c, am.d, am.e, am.f),
        (20.0, 0.0, 100.0, 0.0, -20.0, 200.0)
    );
}

#[test]
fn issue_81_pixel_scale_without_tiepoint_defaults_to_origin_zero() {
    let ifd = IfdBuilder::base_tiled_4x4(1).doubles(33550, &[10.0, 10.0, 0.0]);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).expect("parse_cog should succeed");
    assert_eq!(idx.georef(), GeorefSource::Affine);
    let a = idx.full_res().transform().expect("transform").affine();
    assert_eq!(
        (a.a, a.b, a.c, a.d, a.e, a.f),
        (10.0, 0.0, 0.0, 0.0, -10.0, 0.0)
    );

    // Negative ScaleY without Tiepoint also yields e = -10.0.
    let ifd_neg = IfdBuilder::base_tiled_4x4(1).doubles(33550, &[10.0, -10.0, 0.0]);
    let idx_neg =
        parse_cog(&build_tiff(&[ifd_neg], &[None], &[])).expect("parse_cog should succeed");
    let an = idx_neg.full_res().transform().expect("transform").affine();
    assert_eq!(
        (an.a, an.b, an.c, an.d, an.e, an.f),
        (10.0, 0.0, 0.0, 0.0, -10.0, 0.0)
    );
}

#[test]
fn issue_96_pixel_scale_uses_first_tiepoint_and_preserves_all() {
    let points = [0., 0., 0., 0., 0., 0., 1., 0., 0., 2., 0., 0.];
    let ifd = IfdBuilder::base_tiled_4x4(1)
        .doubles(33550, &[2., 4., 0.])
        .doubles(33922, &points);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).unwrap();
    assert_eq!(idx.georef(), GeorefSource::Affine);
    assert_eq!(idx.tiepoints(), &points);
    let a = idx.full_res().transform().unwrap().affine();
    assert_eq!((a.c, a.a, a.b, a.f, a.d, a.e), (0., 2., 0., 0., 0., -4.));
}

#[test]
fn issue_96_valid_scale_takes_precedence_over_gcp_fit() {
    // The GCPs imply different scales from the explicit (2, 4).
    let points = [
        1., 1., 0., 12., 16., 0., 2., 1., 0., 22., 16., 0., 1., 2., 0., 12., 6., 0.,
    ];
    for scale in [None, Some([0., 4., 0.]), Some([2., 4., 0.])] {
        let mut ifd = IfdBuilder::base_tiled_4x4(1).doubles(33922, &points);
        if let Some(ps) = scale {
            ifd = ifd.doubles(33550, &ps);
        }
        let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).unwrap();
        assert_eq!(idx.tiepoints(), &points);
        let a = idx.full_res().transform().unwrap().affine();
        if scale == Some([2., 4., 0.]) {
            assert_eq!(idx.georef(), GeorefSource::Affine);
            assert_eq!((a.c, a.a, a.b, a.f, a.d, a.e), (10., 2., 0., 20., 0., -4.));
        } else {
            assert!(matches!(idx.georef(), GeorefSource::Gcp { .. }));
            assert!((a.a - 10.).abs() < 1e-10 && (a.e + 10.).abs() < 1e-10);
        }
    }
}

#[test]
fn issue_96_pixel_is_point_shifts_only_an_explicit_tiepoint() {
    for (explicit, expected) in [
        (false, (0., 2., 0., 0., 0., -4.)),
        (true, (-1., 2., 0., 2., 0., -4.)),
    ] {
        let mut ifd = IfdBuilder::base_tiled_4x4(1)
            .doubles(33550, &[2., 4., 0.])
            .shorts(34735, &[1, 1, 0, 1, 1025, 0, 1, 2]);
        if explicit {
            ifd = ifd.doubles(33922, &[0.; 6]);
        }
        let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).unwrap();
        assert_eq!(idx.georef(), GeorefSource::Affine);
        let a = idx.full_res().transform().unwrap().affine();
        assert_eq!((a.c, a.a, a.b, a.f, a.d, a.e), expected);
    }
}

#[test]
fn issue_81_gdal_metadata_numeric_prefix_and_sample_whitespace() {
    let xml = concat!(
        "<GDALMetadata>",
        "<Item name=\"OFFSET\" sample=\"1\" role=\"offset\">5xyz</Item>",
        "<Item name=\"SCALE\" sample=\" 1\" role=\"scale\">2.5abc</Item>",
        "<Item name=\"DESCRIPTION\" sample=\" 0 \" role=\"description\">BandZero</Item>",
        "<Item name=\"KEY\" sample=\"\t1\">val</Item>",
        "<Item name=\"OFFSET\" sample=\"0\" role=\"offset\">xyz</Item>",
        "<Item name=\"SCALE\" sample=\"invalid\" role=\"scale\">99.0</Item>",
        "</GDALMetadata>"
    );
    let ifd = IfdBuilder::base_tiled_4x4(2).ascii(42112, xml);
    let idx = parse_cog(&build_tiff(&[ifd], &[None], &[])).expect("parse_cog should succeed");

    let b0 = idx.band(0).expect("band 0");
    let b1 = idx.band(1).expect("band 1");
    assert_eq!(b0.description(), "BandZero");
    assert_eq!(b0.scale(), 1.0);
    assert_eq!(b0.offset(), 0.0);
    assert_eq!(b1.scale(), 2.5);
    assert_eq!(b1.offset(), 5.0);
    assert_eq!(b1.metadata(), &[("KEY".to_string(), "val".to_string())]);
}
