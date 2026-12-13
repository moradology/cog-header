//! GeoTIFF 1.1 GeoKeyDirectory (tag 34735) validation oracle (locks down #44).
//!
//! Verifies that `cog_header::parse_cog`:
//! 1. Accepts valid GeoTIFF headers containing inline SHORT GeoKeys, scalar DOUBLE GeoKeys
//!    (tag 34736), ASCII GeoKeys (tag 34737), and unhandled multi-element array GeoKeys
//!    (e.g. `GeogTOWGS84GeoKey` = 2062).
//! 2. Rejects every malformed GeoKeyDirectory encoding (truncated header, declared `num_keys`
//!    exceeding directory length, non-scalar `count != 1` or non-zero `tiff_tag_loc` on SHORT
//!    keys, invalid `count`/`tiff_tag_loc`/OOB offset on DOUBLE keys, invalid `tiff_tag_loc`,
//!    missing tag 34737, or OOB byte slice on ASCII keys) with `TiffError::Corrupt` carrying
//!    the offending tag (`34735` for directory/key-entry errors, `34736` for `GeoDoubleParams`
//!    errors, `34737` for `GeoAsciiParams` errors) instead of silently returning partial keys.

use cog_header::{TiffError, parse_cog};

const TAG_GEO_KEY_DIRECTORY: u16 = 34735;
const TAG_GEO_DOUBLE_PARAMS: u16 = 34736;
const TAG_GEO_ASCII_PARAMS: u16 = 34737;

/// Build a minimal valid Classic little-endian tiled GeoTIFF with optional GeoKey tags.
fn build_geotiff(
    geo_keys: &[u16],
    geo_doubles: Option<&[f64]>,
    geo_ascii: Option<&[u8]>,
) -> Vec<u8> {
    let mut extra_tags: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    // 33550 ModelPixelScaleTag (3 doubles)
    let mut scale_bytes = Vec::with_capacity(24);
    for v in [10.0_f64, 10.0, 0.0] {
        scale_bytes.extend_from_slice(&v.to_le_bytes());
    }
    extra_tags.push((33550, 12, 3, scale_bytes));

    // 33922 ModelTiepointTag (6 doubles)
    let mut tie_bytes = Vec::with_capacity(48);
    for v in [0.0_f64, 0.0, 0.0, 500_000.0, 4_500_000.0, 0.0] {
        tie_bytes.extend_from_slice(&v.to_le_bytes());
    }
    extra_tags.push((33922, 12, 6, tie_bytes));

    // 34735 GeoKeyDirectoryTag (SHORT)
    let mut key_bytes = Vec::with_capacity(geo_keys.len() * 2);
    for &k in geo_keys {
        key_bytes.extend_from_slice(&k.to_le_bytes());
    }
    extra_tags.push((TAG_GEO_KEY_DIRECTORY, 3, geo_keys.len() as u32, key_bytes));

    if let Some(doubles) = geo_doubles {
        let mut d_bytes = Vec::with_capacity(doubles.len() * 8);
        for &d in doubles {
            d_bytes.extend_from_slice(&d.to_le_bytes());
        }
        extra_tags.push((TAG_GEO_DOUBLE_PARAMS, 12, doubles.len() as u32, d_bytes));
    }

    if let Some(ascii) = geo_ascii {
        extra_tags.push((TAG_GEO_ASCII_PARAMS, 2, ascii.len() as u32, ascii.to_vec()));
    }

    let base_entries = 11u16;
    let num_entries = base_entries + extra_tags.len() as u16;
    let ifd_end = 8 + 2 + usize::from(num_entries) * 12 + 4;
    let tile_data_off = ifd_end as u32;
    let tile_data_len = 16u32; // 4x4 single-band u8

    let mut payload = vec![0u8; tile_data_len as usize];
    let mut extra_offsets = Vec::with_capacity(extra_tags.len());
    for (_, _, _, data) in &extra_tags {
        if data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..data.len()].copy_from_slice(data);
            extra_offsets.push(u32::from_le_bytes(inline));
        } else {
            let off = tile_data_off + payload.len() as u32;
            extra_offsets.push(off);
            payload.extend_from_slice(data);
        }
    }

    let mut out = Vec::with_capacity(ifd_end + payload.len());
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&num_entries.to_le_bytes());

    let mut push_entry = |tag: u16, ty: u16, count: u32, val: u32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    };

    push_entry(256, 4, 1, 4); // ImageWidth
    push_entry(257, 4, 1, 4); // ImageLength
    push_entry(258, 3, 1, 8); // BitsPerSample
    push_entry(259, 3, 1, 1); // Compression = None
    push_entry(262, 3, 1, 1); // Photometric = MinIsBlack
    push_entry(277, 3, 1, 1); // SamplesPerPixel
    push_entry(284, 3, 1, 1); // PlanarConfiguration
    push_entry(322, 4, 1, 4); // TileWidth
    push_entry(323, 4, 1, 4); // TileLength
    push_entry(324, 4, 1, tile_data_off); // TileOffsets
    push_entry(325, 4, 1, tile_data_len); // TileByteCounts

    for ((tag, ty, count, _), off) in extra_tags.iter().zip(extra_offsets.iter()) {
        push_entry(*tag, *ty, *count, *off);
    }

    out.extend_from_slice(&0u32.to_le_bytes()); // Next IFD = 0
    assert_eq!(out.len(), ifd_end);
    out.extend_from_slice(&payload);
    out
}

#[test]
fn geokey_directory_validation_oracle() {
    // 1. Valid baseline: SHORT + DOUBLE + ASCII + unknown multi-element array GeoKey (2062).
    let valid_keys: &[u16] = &[
        1,
        1,
        0,
        5, // header: version 1, rev 1.0, 5 keys
        1024,
        0,
        1,
        1, // GTModelTypeGeoKey = Projected
        1025,
        0,
        1,
        1, // GTRasterTypeGeoKey = PixelIsArea
        1026,
        TAG_GEO_ASCII_PARAMS,
        12,
        0, // GTCitationGeoKey -> "WGS84 / UTM|"
        2062,
        TAG_GEO_DOUBLE_PARAMS,
        7,
        1, // GeogTOWGS84GeoKey (unhandled 7-double array)
        3081,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        0, // ProjNatOriginLatGeoKey -> doubles[0]
    ];
    let valid_doubles = [45.0_f64, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let valid_ascii = b"WGS84 / UTM|\0";

    let valid_tiff = build_geotiff(valid_keys, Some(&valid_doubles), Some(valid_ascii));
    let idx = parse_cog(&valid_tiff).expect("valid GeoKeyDirectory must parse");
    assert_eq!(idx.geo_keys().model_type, Some(1));
    assert_eq!(idx.geo_keys().raster_type, Some(1));
    assert_eq!(idx.geo_keys().nat_origin_lat, Some(45.0));

    // 2. Malformed GeoKeyDirectory matrix: every case MUST return Corrupt with the exact offending tag.
    type InvalidGeoKeyCase<'a> = (&'a str, u16, Vec<u16>, Option<&'a [f64]>, Option<&'a [u8]>);
    let invalid_cases: Vec<InvalidGeoKeyCase<'_>> = vec![
        (
            "short_header_3_shorts",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0],
            None,
            None,
        ),
        (
            "declared_num_keys_exceeds_len",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 2, 1024, 0, 1, 1],
            None,
            None,
        ),
        (
            "short_key_count_zero",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 1024, 0, 0, 1],
            None,
            None,
        ),
        (
            "short_key_count_two",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 3072, 0, 2, 32610],
            None,
            None,
        ),
        (
            "short_key_nonzero_location",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 3072, TAG_GEO_DOUBLE_PARAMS, 1, 0],
            Some(&[32610.0]),
            None,
        ),
        (
            "double_key_wrong_location",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 3081, 0, 1, 0],
            Some(&[45.0]),
            None,
        ),
        (
            "double_key_count_two",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 3081, TAG_GEO_DOUBLE_PARAMS, 2, 0],
            Some(&[45.0, 0.0]),
            None,
        ),
        (
            "double_key_oob_offset",
            TAG_GEO_DOUBLE_PARAMS,
            vec![1, 1, 0, 1, 3081, TAG_GEO_DOUBLE_PARAMS, 1, 1],
            Some(&[45.0]),
            None,
        ),
        (
            "double_key_missing_params_tag",
            TAG_GEO_DOUBLE_PARAMS,
            vec![1, 1, 0, 1, 3081, TAG_GEO_DOUBLE_PARAMS, 1, 0],
            None,
            None,
        ),
        (
            "ascii_key_wrong_location",
            TAG_GEO_KEY_DIRECTORY,
            vec![1, 1, 0, 1, 1026, 0, 1, 0],
            None,
            Some(b"ABC|\0"),
        ),
        (
            "ascii_key_missing_params_tag",
            TAG_GEO_ASCII_PARAMS,
            vec![1, 1, 0, 1, 1026, TAG_GEO_ASCII_PARAMS, 4, 0],
            None,
            None,
        ),
        (
            "ascii_key_oob_slice",
            TAG_GEO_ASCII_PARAMS,
            vec![1, 1, 0, 1, 1026, TAG_GEO_ASCII_PARAMS, 10, 2],
            None,
            Some(b"ABC|\0"),
        ),
    ];

    for (name, expected_tag, keys, doubles, ascii) in invalid_cases {
        let bytes = build_geotiff(&keys, doubles, ascii);
        let err = parse_cog(&bytes).expect_err(&format!(
            "case `{name}` must fail with Corrupt(tag={expected_tag}), not succeed"
        ));
        assert!(
            matches!(
                err,
                TiffError::Corrupt {
                    tag: Some(t),
                    ..
                } if t == expected_tag
            ),
            "case `{name}` returned unexpected error: {err:?} (expected tag={expected_tag})"
        );
    }
}
