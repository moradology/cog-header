use super::*;
use crate::buffer::Parse;
use crate::index::NodataValue;
#[allow(unused_imports)]
use crate::prelude::*;
use crate::types::TileLocation;

fn is_corrupt(err: &TiffError, msg: &str) -> bool {
    matches!(err, TiffError::Corrupt { what, .. } if *what == msg)
}

fn is_limit(err: &TiffError, name: &str) -> bool {
    matches!(err, TiffError::LimitExceeded { limit, actual, max } if *limit == name && *actual > *max)
}

fn level(index: &CogIndex, i: usize) -> &Ifd {
    index.levels().nth(i).expect("level index in range")
}

fn data(start: u64, len: u64) -> TileLocation {
    TileLocation::Data(ByteRange::from_offset_len(start, len).unwrap())
}

/// Drive a [`HeaderBuffer`] against an in-memory file until it completes, returning the index and
/// the number of fetch rounds.
fn parse_incrementally(file: &[u8], initial: usize) -> (Result<CogIndex, TiffError>, usize) {
    let mut buf = HeaderBuffer::new();
    buf.insert(0, &file[..initial.min(file.len())]).unwrap();
    for round in 0..64 {
        match buf.parse() {
            Ok(Parse::Complete(index)) => return (Ok(index), round),
            Ok(Parse::Incomplete(ranges)) => {
                assert!(!ranges.is_empty());
                let before = buf.resident_len();
                for r in ranges {
                    let end = (r.end() as usize).min(file.len());
                    let start = (r.start() as usize).min(end);
                    buf.insert(r.start(), &file[start..end]).unwrap();
                }
                assert!(
                    buf.resident_len() > before,
                    "round {round} made no progress"
                );
            }
            Err(e) => return (Err(e), round),
        }
    }
    panic!("no completion after 64 rounds");
}

#[test]
fn hostile_bigtiff_num_entries_overflow_is_rejected_cleanly() {
    // 32-byte BigTIFF header pointing to IFD at offset 16 with num_entries = 1 << 62
    // (formerly wrapped `num_entries * 20 == 0` in release and aborted in Vec::with_capacity).
    let mut buf = Vec::with_capacity(32);
    buf.extend_from_slice(b"II"); // little-endian
    buf.extend_from_slice(&43u16.to_le_bytes()); // BigTIFF
    buf.extend_from_slice(&8u16.to_le_bytes()); // offset byte size
    buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
    buf.extend_from_slice(&16u64.to_le_bytes()); // first IFD offset
    buf.extend_from_slice(&(1u64 << 62).to_le_bytes()); // overflowing num_entries
    buf.extend_from_slice(&0u64.to_le_bytes()); // next IFD
    let err = parse_cog(&buf).unwrap_err();
    assert!(is_limit(&err, "max_ifd_entries"), "got {err:?}");
    assert_eq!(err.kind(), crate::ErrorKind::LimitExceeded);
}

#[test]
fn hostile_integer_array_type_and_amplification_are_rejected_before_alloc() {
    // Classic TIFF with a single IFD entry: TAG_TILE_OFFSETS (324) with ty=TYPE_BYTE (1)
    // and count=33_554_432 (formerly allocated 256 MiB before rejecting TYPE_BYTE).
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    buf.extend_from_slice(&TAG_TILE_OFFSETS.to_le_bytes());
    buf.extend_from_slice(&TYPE_BYTE.to_le_bytes());
    buf.extend_from_slice(&33_554_432u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD
    let err = parse_cog(&buf).unwrap_err();
    // The decoded size is charged to the budget before the type is even looked at.
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");

    // Same header with ty=TYPE_SHORT (3) and count=8_000_000: wire=16 MiB, output u64=64 MiB
    // (> 32 MiB cap), must be rejected before reading or allocating.
    buf[12..14].copy_from_slice(&TYPE_SHORT.to_le_bytes());
    buf[14..18].copy_from_slice(&8_000_000u32.to_le_bytes());
    let err2 = parse_cog(&buf).unwrap_err();
    assert!(is_limit(&err2, "max_tag_array_bytes"), "got {err2:?}");
}

#[test]
fn hostile_duplicate_ifd_tags_are_rejected_immediately() {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes()); // 2 duplicate TAG_TILE_OFFSETS entries
    for _ in 0..2 {
        buf.extend_from_slice(&TAG_TILE_OFFSETS.to_le_bytes());
        buf.extend_from_slice(&TYPE_LONG.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    let err = parse_cog(&buf).unwrap_err();
    assert_eq!(
        err,
        TiffError::Corrupt {
            what: "duplicate TIFF tag in IFD",
            tag: Some(TAG_TILE_OFFSETS),
            ifd_offset: Some(8),
        }
    );
    assert_eq!(
        err.to_string(),
        "corrupt TIFF structure: duplicate TIFF tag in IFD (tag 324, IFD at offset 8)"
    );
}

#[test]
fn unknown_field_type_on_ascii_tag_is_rejected_without_range_fetch() {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    buf.extend_from_slice(&TAG_GDAL_NODATA.to_le_bytes());
    buf.extend_from_slice(&99u16.to_le_bytes()); // unknown TIFF field type
    buf.extend_from_slice(&33_554_432u32.to_le_bytes()); // 32 MiB count
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    let err = parse_cog(&buf).unwrap_err();
    assert!(
        is_corrupt(&err, "unexpected TIFF field type for ASCII tag"),
        "got {err:?}"
    );
}

#[test]
fn duplicate_lerc_parameters_rejected() {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    for _ in 0..2 {
        buf.extend_from_slice(&TAG_LERC_PARAMETERS.to_le_bytes());
        buf.extend_from_slice(&TYPE_LONG.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    let err = parse_cog(&buf).unwrap_err();
    assert!(is_corrupt(&err, "duplicate TIFF tag in IFD"), "got {err:?}");
}

#[test]
fn minisblack_synthesizes_only_for_single_band_bilevel_images() {
    use crate::fixture::RawTiffBuilder;
    let image = |bits: u16, bands: u16| {
        RawTiffBuilder::new(8, 1)
            .bps(bits)
            .bands(bands)
            .photometric(1)
            .pixels_bytes(vec![0; usize::from(bits * bands)])
    };
    let black = [0, 0, 0, 255];
    let white = [255; 4];
    let bilevel = image(1, 1).build();
    assert_eq!(
        parse_cog(&bilevel).unwrap().color_map().unwrap(),
        &[black, white]
    );
    let inverted = image(1, 1).photometric(0).build();
    assert_eq!(
        parse_cog(&inverted).unwrap().color_map().unwrap(),
        &[white, black]
    );
    for (bits, bands) in [(4, 1), (8, 1), (1, 2), (1, 3)] {
        let buf = image(bits, bands).build();
        assert_eq!(
            parse_cog(&buf).unwrap().color_map(),
            None,
            "{bits} bits, {bands} bands"
        );
    }
    assert_eq!(min_budget(&bilevel), min_budget(&image(8, 1).build()) + 8);
}

#[test]
fn bilevel_minisblack_preserves_explicit_palette() {
    let buf = crate::fixture::RawTiffBuilder::new(8, 1)
        .bps(1)
        .photometric(1)
        .colormap(vec![65535, 0, 0, 65535, 0, 0])
        .pixels_bytes(vec![0])
        .build();
    assert_eq!(
        parse_cog(&buf).unwrap().color_map().unwrap(),
        &[[255, 0, 0, 255], [0, 255, 0, 255]]
    );
}

#[test]
fn leading_bilevel_minisblack_mask_does_not_supply_image_palette() {
    use crate::fixture::RawTiffBuilder;
    let buf = RawTiffBuilder::new(8, 8)
        .new_subfile_type(4)
        .bps(1)
        .photometric(1)
        .tiled(8, 8)
        .pixels_bytes(vec![0; 8])
        .page(
            RawTiffBuilder::new(8, 8)
                .photometric(1)
                .tiled(8, 8)
                .pixels_bytes(vec![0; 64]),
        )
        .build();
    let idx = parse_cog(&buf).unwrap();
    assert!(idx.full_res().mask().is_some());
    assert_eq!(idx.color_map(), None);
}

#[test]
fn miniswhite_synthesizes_inverted_grayscale_palette() {
    let buf = crate::fixture::RawTiffBuilder::new(4, 4)
        .photometric(0)
        .pixels_bytes(vec![0u8; 16])
        .build();
    let cog = parse_cog(&buf).expect("parse MinIsWhite TIFF");
    let pal = cog
        .color_map()
        .expect("MinIsWhite should synthesize inverted palette");
    assert_eq!(pal.len(), 256);
    assert_eq!(pal[0], [255, 255, 255, 255]);
    assert_eq!(pal[1], [254, 254, 254, 255]);
    assert_eq!(pal[255], [0, 0, 0, 255]);
}

#[test]
fn miniswhite_with_alpha_extra_sample_synthesizes_inverted_palette() {
    let buf = crate::fixture::RawTiffBuilder::new(4, 4)
        .bands(2)
        .photometric(0)
        .extra_samples(2)
        .pixels_bytes(vec![0u8; 32])
        .build();
    let cog = parse_cog(&buf).expect("parse MinIsWhite + alpha TIFF");
    assert_eq!(cog.full_res().layout().samples_per_pixel(), 2);
    assert_eq!(cog.full_res().layout().extra_samples(), &[2]);
    let pal = cog
        .color_map()
        .expect("MinIsWhite + alpha should synthesize inverted palette");
    assert_eq!(pal.len(), 256);
    assert_eq!(pal[0], [255, 255, 255, 255]);
    assert_eq!(pal[255], [0, 0, 0, 255]);
}

#[test]
fn miniswhite_uint16_preserves_photometric_without_synthesizing_palette() {
    let buf = crate::fixture::RawTiffBuilder::new(2, 2)
        .bps(16)
        .photometric(0)
        .pixels_bytes(vec![0u8; 8])
        .build();
    let cog = parse_cog(&buf).expect("parse 16-bit MinIsWhite TIFF");
    assert_eq!(
        cog.full_res().layout().photometric(),
        Photometric::MinIsWhite
    );
    assert_eq!(cog.full_res().layout().sample_type(), SampleType::Uint16);
    assert!(
        cog.color_map().is_none(),
        "16-bit MinIsWhite must not synthesize a 65,536-entry ColorMap"
    );
}

#[test]
fn jxl_compression_tags_map_to_jxl_and_50000_stays_zstd() {
    for (code, expected) in [
        (50000u16, Compression::Zstd),
        (50001u16, Compression::Webp),
        (50002u16, Compression::Jxl),
        (52546u16, Compression::Jxl),
    ] {
        let buf = crate::fixture::RawTiffBuilder::new(4, 4)
            .compression(code)
            .pixels_bytes(vec![0u8; 16])
            .build();
        let cog = parse_cog(&buf).expect("parse compression TIFF");
        assert_eq!(
            cog.full_res().layout().compression(),
            expected,
            "code={code}"
        );
    }
}

#[test]
fn parses_rpc_tag_50844_and_gdal_metadata_rpc_domain() {
    use crate::fixture::RawTiffBuilder;
    let mut rpc_vals = [0.0f64; 92];
    rpc_vals[2] = 32.0; // LINE_OFF
    rpc_vals[3] = 32.0; // SAMP_OFF
    rpc_vals[4] = 37.75; // LAT_OFF
    rpc_vals[5] = -122.25; // LONG_OFF
    rpc_vals[6] = 100.0; // HEIGHT_OFF
    rpc_vals[7] = 32.0; // LINE_SCALE
    rpc_vals[8] = 32.0; // SAMP_SCALE
    rpc_vals[9] = 0.01; // LAT_SCALE
    rpc_vals[10] = 0.01; // LONG_SCALE
    rpc_vals[11] = 100.0; // HEIGHT_SCALE
    rpc_vals[12 + 2] = -1.0; // LINE_NUM_COEFF[2] = -P
    rpc_vals[32] = 1.0; // LINE_DEN_COEFF[0] = 1
    rpc_vals[52 + 1] = 1.0; // SAMP_NUM_COEFF[1] = +L
    rpc_vals[72] = 1.0; // SAMP_DEN_COEFF[0] = 1
    let buf = RawTiffBuilder::new(64, 64)
        .rpc(rpc_vals.to_vec())
        .pixels_bytes(vec![1u8; 64 * 64])
        .build();
    let cog = parse_cog(&buf).expect("parse RPC tag 50844 TIFF");
    assert_eq!(cog.georef(), GeorefSource::Rpc);
    assert!(cog.rpc().valid().is_some());
    let (rx, ry) = cog.full_res().transform().unwrap().resolution();
    assert!((rx - 0.01 / 32.0).abs() < 1e-10);
    assert!((ry - 0.01 / 32.0).abs() < 1e-10);

    // Now test Tag 42112 GDAL_METADATA domain="RPC" without Tag 50844
    let xml = concat!(
        "<GDALMetadata>",
        "<Item name=\"LINE_OFF\" domain=\"RPC\">32</Item>",
        "<Item name=\"SAMP_OFF\" domain=\"RPC\">32</Item>",
        "<Item name=\"LAT_OFF\" domain=\"RPC\">37.75</Item>",
        "<Item name=\"LONG_OFF\" domain=\"RPC\">-122.25</Item>",
        "<Item name=\"HEIGHT_OFF\" domain=\"RPC\">100</Item>",
        "<Item name=\"LINE_SCALE\" domain=\"RPC\">32</Item>",
        "<Item name=\"SAMP_SCALE\" domain=\"RPC\">32</Item>",
        "<Item name=\"LAT_SCALE\" domain=\"RPC\">0.01</Item>",
        "<Item name=\"LONG_SCALE\" domain=\"RPC\">0.01</Item>",
        "<Item name=\"HEIGHT_SCALE\" domain=\"RPC\">100</Item>",
        "<Item name=\"LINE_NUM_COEFF\" domain=\"RPC\">0 0 -1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
        "<Item name=\"LINE_DEN_COEFF\" domain=\"RPC\">1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
        "<Item name=\"SAMP_NUM_COEFF\" domain=\"RPC\">0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
        "<Item name=\"SAMP_DEN_COEFF\" domain=\"RPC\">1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
        "</GDALMetadata>"
    );
    let buf2 = RawTiffBuilder::new(64, 64)
        .gdal_metadata(xml)
        .pixels_bytes(vec![1u8; 64 * 64])
        .build();
    let cog2 = parse_cog(&buf2).expect("parse GDAL_METADATA RPC TIFF");
    assert_eq!(cog2.georef(), GeorefSource::Rpc);
    let rpc = cog2.rpc().valid().expect("parsed GDAL RPC").clone();
    rpc_vals[53] = 0.0; // Remove the sample derivative, making the tangent singular.
    let buf = RawTiffBuilder::new(64, 64)
        .rpc(rpc_vals.to_vec())
        .pixels_bytes(vec![1u8; 64 * 64])
        .build();
    let index = parse_cog(&buf).expect("parse TIFF with singular RPC");
    assert_eq!(index.georef(), GeorefSource::None);
    assert_eq!(index.rpc(), &RpcState::Invalid);
    assert!(index.full_res().transform().is_none());

    // A singular model cannot even be constructed, so it can never reach an index.
    let mut singular = rpc.coeffs().clone();
    singular.samp_num_coeff[1] = 0.0;
    assert!(matches!(
        crate::Rpc::new(singular),
        Err(TiffError::InvalidRpc { reason }) if reason.contains("singular")
    ));

    let index = index.with_rpc(rpc.clone()).expect("attach valid RPC");
    assert_eq!(index.georef(), GeorefSource::Rpc);
    assert_eq!(index.rpc().valid(), Some(&rpc));
    let (rx, _) = index.full_res().transform().unwrap().resolution();
    assert!((rx - 0.01 / 32.0).abs() < 1e-10);
}

#[test]
fn parse_geo_keys_extracts_omerc_double_params() {
    let raw_keys: [u16; 4 + 4 * 4] = [
        1,
        1,
        0,
        4, // header, 4 keys
        3075,
        0,
        1,
        3, // CT_ObliqueMercator
        3093,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        0, // scale_at_center
        3094,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        1, // azimuth_angle
        3096,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        2, // rectified_grid_angle
    ];
    let doubles = [0.99984, 323.025_796_466_666_66, 323.130_102_361_111_1];
    let gk = parse_geo_keys(&raw_keys, &doubles, None).unwrap();
    assert_eq!(gk.proj_coord_trans, Some(3));
    assert_eq!(gk.scale_at_center, Some(0.99984));
    assert_eq!(gk.azimuth_angle, Some(323.025_796_466_666_66));
    assert_eq!(gk.rectified_grid_angle, Some(323.130_102_361_111_1));
}

#[test]
fn parse_geo_keys_extracts_gdal_esri_54009_pe_string() {
    // Exact GeoKeyDirectory, GeoDoubleParams, and GeoAsciiParams written by GDAL for ESRI:54009.
    let ascii = concat!(
        "World_Mollweide|",
        "GCS Name = WGS 84|Primem = Greenwich||",
        r#"ESRI PE String = PROJCS["World_Mollweide",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mollweide"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],UNIT["Meter",1.0]]|"#,
        "\0"
    );
    let raw_keys: [u16; 4 + 12 * 4] = [
        1,
        1,
        0,
        12,
        1024,
        0,
        1,
        32767,
        1025,
        0,
        1,
        1,
        1026,
        TAG_GEO_ASCII_PARAMS,
        16,
        0,
        2048,
        0,
        1,
        32767,
        2049,
        TAG_GEO_ASCII_PARAMS,
        38,
        16,
        2050,
        0,
        1,
        6326,
        2054,
        0,
        1,
        9102,
        2057,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        1,
        2059,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        0,
        2061,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        2,
        3073,
        TAG_GEO_ASCII_PARAMS,
        328,
        54,
        3076,
        0,
        1,
        9001,
    ];
    let doubles = [298.257_223_563, 6_378_137.0, 0.0];
    let gk = parse_geo_keys(&raw_keys, &doubles, Some(ascii.as_bytes())).unwrap();
    assert_eq!(gk.model_type, Some(32767));
    assert_eq!(gk.gt_citation.as_deref(), Some("World_Mollweide"));
    assert_eq!(gk.projected_cs_type, None);
    assert_eq!(gk.proj_coord_trans, None);
    assert_eq!(gk.proj_linear_units, Some(9001));
    let pcs = gk
        .pcs_citation
        .as_deref()
        .expect("PCSCitationGeoKey missing");
    assert!(pcs.starts_with(r#"ESRI PE String = PROJCS["World_Mollweide""#));
    assert!(pcs.ends_with(r#"UNIT["Meter",1.0]]"#));
}

#[test]
fn parse_geo_keys_extracts_gdal_geostationary_goes_and_meteosat_pe_strings() {
    for (label, pe) in [
        (
            "GOES-16",
            r#"ESRI PE String = PROJCS["unnamed",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Geostationary_Satellite"],PARAMETER["central_meridian",-75],PARAMETER["satellite_height",35786023],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],EXTENSION["PROJ4","+proj=geos +h=35786023 +lon_0=-75 +sweep=x +datum=WGS84 +units=m +no_defs"]]"#,
        ),
        (
            "Meteosat",
            r#"ESRI PE String = PROJCS["unnamed",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Geostationary_Satellite"],PARAMETER["central_meridian",0],PARAMETER["satellite_height",35785831],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],EXTENSION["PROJ4","+proj=geos +h=35785831 +lon_0=0 +sweep=y +datum=WGS84 +units=m +no_defs"]]"#,
        ),
    ] {
        let ascii = format!("{pe}|\0");
        let raw_keys: [u16; 4 + 5 * 4] = [
            1,
            1,
            0,
            5,
            1024,
            0,
            1,
            32767,
            1025,
            0,
            1,
            1,
            2048,
            0,
            1,
            4326,
            3073,
            TAG_GEO_ASCII_PARAMS,
            (pe.len() + 1) as u16,
            0,
            3076,
            0,
            1,
            9001,
        ];
        let gk = parse_geo_keys(&raw_keys, &[], Some(ascii.as_bytes())).unwrap();
        assert_eq!(gk.model_type, Some(32767), "{label}");
        assert_eq!(gk.projected_cs_type, None, "{label}");
        assert_eq!(gk.proj_coord_trans, None, "{label}");
        assert_eq!(gk.proj_linear_units, Some(9001), "{label}");
        assert_eq!(gk.pcs_citation.as_deref(), Some(pe), "{label}");
    }
}

#[test]
fn parse_cog_reads_gdal_esri_54009_geo_ascii_params_tag() {
    let ascii = concat!(
        "World_Mollweide|",
        "GCS Name = WGS 84|Primem = Greenwich||",
        r#"ESRI PE String = PROJCS["World_Mollweide",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mollweide"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],UNIT["Meter",1.0]]|"#,
        "\0"
    );
    let raw_keys: [u16; 4 + 12 * 4] = [
        1,
        1,
        0,
        12,
        1024,
        0,
        1,
        32767,
        1025,
        0,
        1,
        1,
        1026,
        TAG_GEO_ASCII_PARAMS,
        16,
        0,
        2048,
        0,
        1,
        32767,
        2049,
        TAG_GEO_ASCII_PARAMS,
        38,
        16,
        2050,
        0,
        1,
        6326,
        2054,
        0,
        1,
        9102,
        2057,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        1,
        2059,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        0,
        2061,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        2,
        3073,
        TAG_GEO_ASCII_PARAMS,
        328,
        54,
        3076,
        0,
        1,
        9001,
    ];
    let doubles = [298.257_223_563_f64, 6_378_137.0, 0.0];
    let pixel_scale = [500_000.0_f64, 500_000.0, 0.0];
    let tiepoint = [0.0_f64, 0.0, 0.0, -1_000_000.0, 1_000_000.0, 0.0];

    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());

    let n_entries: u16 = 16;
    let ifd_end = 8 + 2 + (n_entries as usize) * 12 + 4;
    let mut extra = Vec::new();

    let tile_off = (ifd_end + extra.len()) as u32;
    extra.extend(std::iter::repeat_n(0u8, 16));

    let ps_off = (ifd_end + extra.len()) as u32;
    for v in pixel_scale {
        extra.extend_from_slice(&v.to_le_bytes());
    }
    let tp_off = (ifd_end + extra.len()) as u32;
    for v in tiepoint {
        extra.extend_from_slice(&v.to_le_bytes());
    }
    let gk_off = (ifd_end + extra.len()) as u32;
    for v in raw_keys {
        extra.extend_from_slice(&v.to_le_bytes());
    }
    let gd_off = (ifd_end + extra.len()) as u32;
    for v in doubles {
        extra.extend_from_slice(&v.to_le_bytes());
    }
    let ga_off = (ifd_end + extra.len()) as u32;
    extra.extend_from_slice(ascii.as_bytes());

    let mut entries: Vec<(u16, u16, u32, u32)> = vec![
        (TAG_IMAGE_WIDTH, TYPE_LONG, 1, 4),
        (TAG_IMAGE_LENGTH, TYPE_LONG, 1, 4),
        (TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, 8),
        (TAG_COMPRESSION, TYPE_SHORT, 1, 1),
        (TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1),
        (TAG_SAMPLES_PER_PIXEL, TYPE_SHORT, 1, 1),
        (TAG_PLANAR_CONFIG, TYPE_SHORT, 1, 1),
        (TAG_TILE_WIDTH, TYPE_LONG, 1, 4),
        (TAG_TILE_LENGTH, TYPE_LONG, 1, 4),
        (TAG_TILE_OFFSETS, TYPE_LONG, 1, tile_off),
        (TAG_TILE_BYTE_COUNTS, TYPE_LONG, 1, 16),
        (TAG_MODEL_PIXEL_SCALE, TYPE_DOUBLE, 3, ps_off),
        (TAG_MODEL_TIEPOINT, TYPE_DOUBLE, 6, tp_off),
        (
            TAG_GEO_KEY_DIRECTORY,
            TYPE_SHORT,
            raw_keys.len() as u32,
            gk_off,
        ),
        (
            TAG_GEO_DOUBLE_PARAMS,
            TYPE_DOUBLE,
            doubles.len() as u32,
            gd_off,
        ),
        (TAG_GEO_ASCII_PARAMS, TYPE_ASCII, ascii.len() as u32, ga_off),
    ];
    entries.sort_by_key(|e| e.0);
    assert_eq!(entries.len(), n_entries as usize);

    buf.extend_from_slice(&n_entries.to_le_bytes());
    for (tag, ty, cnt, val) in entries {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&cnt.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&extra);

    let cog = parse_cog(&buf).expect("GDAL ESRI:54009 GeoTIFF should parse");
    assert_eq!(cog.epsg(), None);
    assert_eq!(cog.geo_keys.gt_citation.as_deref(), Some("World_Mollweide"));
    let pcs = cog
        .geo_keys
        .pcs_citation
        .as_deref()
        .expect("PCSCitationGeoKey should be extracted from GeoAsciiParamsTag");
    assert!(pcs.contains(r#"PROJECTION["Mollweide"]"#));

    // Interior NUL must truncate the GeoKey slice before any trailing payload.
    let nul_ascii = b"World\0|ESRI PE String = PROJCS[...]|";
    let nul_keys: [u16; 4 + 4] = [
        1,
        1,
        0,
        1,
        3073,
        TAG_GEO_ASCII_PARAMS,
        nul_ascii.len() as u16,
        0,
    ];
    let gk_nul = parse_geo_keys(&nul_keys, &[], Some(nul_ascii)).unwrap();
    assert_eq!(gk_nul.pcs_citation.as_deref(), Some("World"));

    // Non-ASCII field type (TYPE_BYTE) on GeoAsciiParamsTag (34737) must be rejected.
    let mut bad_buf = buf.clone();
    // Locate TAG_GEO_ASCII_PARAMS (34737 = 0x87B1) in the IFD and mutate its type to TYPE_BYTE (1).
    for chunk in bad_buf[10..10 + (n_entries as usize) * 12]
        .as_chunks_mut::<12>()
        .0
        .iter_mut()
    {
        if u16::from_le_bytes([chunk[0], chunk[1]]) == TAG_GEO_ASCII_PARAMS {
            chunk[2..4].copy_from_slice(&TYPE_BYTE.to_le_bytes());
        }
    }
    assert!(parse_cog(&bad_buf).is_err());
}

#[test]
fn read_typed_vec_handles_le_be_and_width_conversions() {
    // Test LE & BE for u16, u32 (from SHORT/LONG/LONG8), u64 (from SHORT/LONG/LONG8), and f64
    for bo in [ByteOrder::Little, ByteOrder::Big] {
        let mut raw = Vec::new();
        let push_u16 = |b: &mut Vec<u8>, v: u16| match bo {
            ByteOrder::Little => b.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => b.extend_from_slice(&v.to_be_bytes()),
        };
        let push_u32 = |b: &mut Vec<u8>, v: u32| match bo {
            ByteOrder::Little => b.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => b.extend_from_slice(&v.to_be_bytes()),
        };
        let push_u64 = |b: &mut Vec<u8>, v: u64| match bo {
            ByteOrder::Little => b.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => b.extend_from_slice(&v.to_be_bytes()),
        };
        let push_f32 = |b: &mut Vec<u8>, v: f32| match bo {
            ByteOrder::Little => b.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => b.extend_from_slice(&v.to_be_bytes()),
        };
        let push_f64 = |b: &mut Vec<u8>, v: f64| match bo {
            ByteOrder::Little => b.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => b.extend_from_slice(&v.to_be_bytes()),
        };

        let off_u16 = raw.len() as u64;
        push_u16(&mut raw, 7);
        push_u16(&mut raw, 42);

        let off_u32 = raw.len() as u64;
        push_u32(&mut raw, 100_000);
        push_u32(&mut raw, 200_000);

        let off_u64 = raw.len() as u64;
        push_u64(&mut raw, 500);
        push_u64(&mut raw, u32::MAX as u64 + 1);

        let off_f32 = raw.len() as u64;
        push_f32(&mut raw, 1.5);
        push_f32(&mut raw, -2.25);

        let off_f64 = raw.len() as u64;
        push_f64(&mut raw, 1.5);
        push_f64(&mut raw, -2.25);

        let r = Reader {
            backing: Backing::Contiguous(&raw),
            bo,
        };

        let max_bytes = ParseLimits::default().max_tag_array_bytes;
        let e_u16 = TagEntry {
            tag: TAG_BITS_PER_SAMPLE,
            ty: TYPE_SHORT,
            count: 2,
            value_offset: off_u16,
        };
        assert_eq!(
            e_u16.read_typed_vec::<u16>(&r, max_bytes).unwrap(),
            vec![7, 42]
        );
        assert_eq!(
            e_u16.read_typed_vec::<u32>(&r, max_bytes).unwrap(),
            vec![7, 42]
        );
        assert_eq!(
            e_u16.read_typed_vec::<u64>(&r, max_bytes).unwrap(),
            vec![7, 42]
        );

        let e_u32 = TagEntry {
            tag: TAG_TILE_OFFSETS,
            ty: TYPE_LONG,
            count: 2,
            value_offset: off_u32,
        };
        assert_eq!(
            e_u32.read_typed_vec::<u32>(&r, max_bytes).unwrap(),
            vec![100_000, 200_000]
        );
        assert_eq!(
            e_u32.read_typed_vec::<u64>(&r, max_bytes).unwrap(),
            vec![100_000, 200_000]
        );

        let e_u64 = TagEntry {
            tag: TAG_TILE_BYTE_COUNTS,
            ty: TYPE_LONG8,
            count: 2,
            value_offset: off_u64,
        };
        assert_eq!(
            e_u64.read_typed_vec::<u64>(&r, max_bytes).unwrap(),
            vec![500, u32::MAX as u64 + 1]
        );
        assert!(matches!(
            e_u64.read_typed_vec::<u32>(&r, max_bytes),
            Err(Fault::Error(TiffError::Corrupt {
                what: "tile byte count exceeds u32",
                ..
            }))
        ));

        let e_f32 = TagEntry {
            tag: TAG_MODEL_PIXEL_SCALE,
            ty: TYPE_FLOAT,
            count: 2,
            value_offset: off_f32,
        };
        assert_eq!(
            e_f32.read_typed_vec::<f64>(&r, max_bytes).unwrap(),
            vec![1.5, -2.25]
        );

        let e_f64 = TagEntry {
            tag: TAG_MODEL_PIXEL_SCALE,
            ty: TYPE_DOUBLE,
            count: 2,
            value_offset: off_f64,
        };
        assert_eq!(
            e_f64.read_typed_vec::<f64>(&r, max_bytes).unwrap(),
            vec![1.5, -2.25]
        );
    }
}

#[test]
fn parse_gdal_nodata_matches_gdal_atof_semantics() {
    // Leading numeric prefixes (including decimal comma and hex-like 0x07)
    assert_eq!(parse_gdal_nodata("7,0"), Some(7.0));
    assert_eq!(parse_gdal_nodata("0x07"), Some(0.0));
    assert_eq!(parse_gdal_nodata("7 "), Some(7.0));
    assert_eq!(parse_gdal_nodata("  7"), Some(7.0));
    assert_eq!(parse_gdal_nodata("7e0"), Some(7.0));
    assert_eq!(parse_gdal_nodata("+7"), Some(7.0));
    assert_eq!(parse_gdal_nodata("-9999"), Some(-9999.0));
    assert_eq!(parse_gdal_nodata(".5"), Some(0.5));
    assert_eq!(parse_gdal_nodata("7."), Some(7.0));
    assert_eq!(parse_gdal_nodata("7e"), Some(7.0));
    assert_eq!(parse_gdal_nodata("7e+"), Some(7.0));
    assert_eq!(parse_gdal_nodata("7e+2px"), Some(700.0));
    assert_eq!(parse_gdal_nodata("7\0garbage"), Some(7.0));
    assert_eq!(parse_gdal_nodata("  -3.5,extra"), Some(-3.5));

    // NaN and Inf forms (case-insensitive)
    assert!(parse_gdal_nodata("nan").unwrap().is_nan());
    assert!(parse_gdal_nodata("NaN").unwrap().is_nan());
    assert!(parse_gdal_nodata("-nan").unwrap().is_nan());
    assert!(parse_gdal_nodata("+NaN").unwrap().is_nan());
    assert!(parse_gdal_nodata("nan(0)").unwrap().is_nan());
    assert_eq!(parse_gdal_nodata("inf"), Some(f64::INFINITY));
    assert_eq!(parse_gdal_nodata("+inf"), Some(f64::INFINITY));
    assert_eq!(parse_gdal_nodata("-inf"), Some(f64::NEG_INFINITY));
    assert_eq!(parse_gdal_nodata("Infinity"), Some(f64::INFINITY));
    assert_eq!(parse_gdal_nodata("-INFINITY"), Some(f64::NEG_INFINITY));

    // No numeric prefix -> None (including non-ASCII UTF-8 safety)
    assert_eq!(parse_gdal_nodata("none"), None);
    assert_eq!(parse_gdal_nodata("invalid"), None);
    assert_eq!(parse_gdal_nodata("info"), None);
    assert_eq!(parse_gdal_nodata("nanny"), None);
    assert_eq!(parse_gdal_nodata(""), None);
    assert_eq!(parse_gdal_nodata("   "), None);
    assert_eq!(parse_gdal_nodata("+"), None);
    assert_eq!(parse_gdal_nodata("-"), None);
    assert_eq!(parse_gdal_nodata("."), None);
    assert_eq!(parse_gdal_nodata("aaé"), None);
    assert_eq!(parse_gdal_nodata("ééé"), None);
}

#[test]
fn parse_gdal_nodata_decimal_comma_prefixes() {
    for (raw, expected) in [
        ("-9999,5", -9999.5),
        (",5", 0.5),
        ("-0,25", -0.25),
        ("1,5e-3", 0.0015),
        (" \t+1,25E+2px", 125.0),
        ("1,e2", 100.0),
        ("12,3e-", 12.3),
        ("3,5junk", 3.5),
        ("1,5\0e2", 1.5),
        // CPLAtofM uses the first separator as a decimal, never as digit grouping.
        ("1,234,567", 1.234),
        ("1,234.56", 1.234),
        ("1.234,56", 1.234),
        ("1,,2", 1.0),
        ("1e2,3", 100.0),
    ] {
        assert_eq!(parse_gdal_nodata(raw), Some(expected), "{raw:?}");
    }
    for raw in [",", "+,e2", ",,5"] {
        assert_eq!(parse_gdal_nodata(raw), None, "{raw:?}");
    }
    assert!(parse_gdal_nodata("-0,0").unwrap().is_sign_negative());
}

#[test]
fn decimal_comma_search_counts_leading_whitespace_and_sign() {
    // GDAL 3.12.2 CPLAtofM checks byte offsets 0..50, then defaults to a dot.
    for (spaces, expected) in [(47, -1.5), (48, -1.0)] {
        let raw = format!("{}-1,5", " ".repeat(spaces));
        assert_eq!(parse_gdal_nodata(&raw), Some(expected));
        let buf = build_minimal_tiff_with_tags(1, Some(&raw));
        let idx = parse_cog(&buf).unwrap();
        assert_eq!(idx.nodata().unwrap().as_f64(), Some(expected));
    }
}

#[test]
fn decimal_comma_in_float32_nodata_and_band_calibration() {
    let xml = r#"<GDALMetadata>
        <Item name="OFFSET" sample="0" role="offset">2,5</Item>
        <Item name="SCALE" sample="0" role="scale">3,25</Item>
    </GDALMetadata>"#;
    let buf = crate::fixture::RawTiffBuilder::new(1, 1)
        .nodata("-9999,5")
        .gdal_metadata(xml)
        .pixels_f32(&[-9999.5])
        .build();
    let idx = parse_cog(&buf).unwrap();
    let nd = idx.nodata().unwrap();
    assert_eq!(nd.raw(), "-9999,5");
    assert_eq!(nd.value(), Some(NodataValue::Float(-9999.5)));
    let band = idx.band(0).unwrap();
    assert_eq!((band.offset(), band.scale()), (2.5, 3.25));
}

fn build_minimal_tiff_with_tags(photometric: u16, gdal_nodata: Option<&str>) -> Vec<u8> {
    let spp: u16 = if matches!(photometric, 2 | 6 | 8..=10) {
        3
    } else {
        1
    };
    let mut b = crate::fixture::RawTiffBuilder::new(4, 4)
        .bands(spp)
        .photometric(photometric)
        .sample_format(1)
        .tiled(4, 4)
        .pixels_bytes(vec![0u8; 4 * 4 * usize::from(spp)]);
    if photometric == 6 {
        b = b.extra_tag(
            TAG_YCBCR_SUBSAMPLING,
            TYPE_SHORT,
            2,
            [1u16, 1].iter().flat_map(|v| v.to_le_bytes()).collect(),
        );
    }
    if let Some(nd) = gdal_nodata {
        b = b.nodata(nd);
    }
    b.build()
}

#[test]
fn parse_cog_gdal_nodata_variants_and_unparseable_raw() {
    let nodata = |text: &str| {
        parse_cog(&build_minimal_tiff_with_tags(1, Some(text)))
            .unwrap()
            .nodata()
            .cloned()
    };
    let f64_of = |text: &str| nodata(text).and_then(|n| n.as_f64());

    assert_eq!(f64_of("7,0"), Some(7.0));
    assert_eq!(nodata("7,0").unwrap().raw(), "7,0");
    assert_eq!(f64_of("0x07"), Some(0.0));
    assert_eq!(f64_of("7e0"), Some(7.0));
    assert_eq!(
        nodata("7e0").unwrap().value(),
        Some(NodataValue::Float(7.0))
    );
    assert!(f64_of("-NaN").unwrap().is_nan());
    assert_eq!(f64_of("-inf"), Some(f64::NEG_INFINITY));
    assert_eq!(
        nodata("-9999").unwrap().value(),
        Some(NodataValue::Int(-9999))
    );
    assert_eq!(nodata("-9999").unwrap().as_f64(), Some(-9999.0));
    // "-0" preserves IEEE-754 negative zero as Float(-0.0) so as_u64() is None and the sign survives.
    let neg_zero = nodata("-0").unwrap();
    assert_eq!(neg_zero.raw(), "-0");
    assert_eq!(neg_zero.value(), Some(NodataValue::Float(-0.0)));
    assert!(neg_zero.as_f64().unwrap().is_sign_negative());
    assert_eq!(neg_zero.as_i64(), None);
    assert_eq!(neg_zero.as_u64(), None);

    // Nodata::parse trims embedded NULs and surrounding whitespace in raw() directly.
    let trimmed = Nodata::parse("  -9999 \0trailing").unwrap();
    assert_eq!(trimmed.raw(), "-9999");
    assert_eq!(trimmed.as_i64(), Some(-9999));
    let trimmed_neg_zero = Nodata::parse("  -0 \0junk").unwrap();
    assert_eq!(trimmed_neg_zero.raw(), "-0");
    assert!(trimmed_neg_zero.as_f64().unwrap().is_sign_negative());
    assert_eq!(Nodata::parse("  \0junk"), None);
    assert_eq!(Nodata::parse("-").unwrap().value(), None);

    // Non-numeric text is kept verbatim with no value.
    let none = nodata("none").unwrap();
    assert_eq!(none.raw(), "none");
    assert_eq!(none.value(), None);
    assert_eq!(none.as_f64(), None);

    assert_eq!(nodata(""), None);

    let big = nodata("9007199254740993").unwrap();
    assert_eq!(big.as_i64(), Some(9_007_199_254_740_993));
    assert_eq!(big.as_u64(), Some(9_007_199_254_740_993));

    let neg = nodata("-9007199254740993").unwrap();
    assert_eq!(neg.as_i64(), Some(-9_007_199_254_740_993));
    assert_eq!(neg.as_u64(), None);

    let u64_max = nodata("18446744073709551614").unwrap();
    assert_eq!(u64_max.value(), Some(NodataValue::UInt(u64::MAX - 1)));
    assert_eq!(u64_max.as_i64(), None);
    assert_eq!(u64_max.as_u64(), Some(u64::MAX - 1));

    // Floats never claim an exact integer view.
    assert_eq!(nodata("1.5").unwrap().as_i64(), None);
}

#[test]
fn parse_cog_reports_every_photometric_without_rejecting_it() {
    // A codec-free parser leaves color-space support to the decoder.
    for (code, expected) in [
        (0u16, Photometric::MinIsWhite),
        (1, Photometric::MinIsBlack),
        (2, Photometric::Rgb),
        (3, Photometric::Palette),
        (4, Photometric::TransparencyMask),
        (5, Photometric::Separated),
        (6, Photometric::YCbCr),
        (8, Photometric::CieLab),
        (9, Photometric::IccLab),
        (10, Photometric::ItuLab),
        (32803, Photometric::Cfa),
        (32844, Photometric::LogL),
        (32845, Photometric::LogLuv),
        (999, Photometric::Other(999)),
    ] {
        let tiff = build_minimal_tiff_with_tags(code, None);
        let idx = parse_cog(&tiff)
            .unwrap_or_else(|e| panic!("photometric {code} should parse, got {e:?}"));
        assert_eq!(idx.full_res().layout().photometric(), expected);
        assert_eq!(expected.tiff_code(), code);
    }
}

struct TestPageSpec {
    width: u32,
    height: u32,
    subfile_type: Option<u32>,
    spp: u16,
    bps: u16,
    sample_format: u16,
    photometric: u16,
    fill_byte: u8,
}

fn build_multipage_tiff(pages: &[TestPageSpec]) -> Vec<u8> {
    use crate::fixture::RawTiffBuilder;
    let to_builder = |p: &TestPageSpec| {
        let n =
            (p.width as usize) * (p.height as usize) * usize::from(p.spp) * usize::from(p.bps / 8);
        let mut b = RawTiffBuilder::new(p.width, p.height)
            .bands(p.spp)
            .bps(p.bps)
            .photometric(p.photometric)
            .sample_format(p.sample_format)
            .tiled(p.width, p.height)
            .pixels_bytes(vec![p.fill_byte; n]);
        if let Some(st) = p.subfile_type {
            b = b.new_subfile_type(st);
        }
        b
    };
    let mut iter = pages.iter().map(to_builder);
    let mut root = iter.next().expect("at least one page");
    for p in iter {
        root = root.page(p);
    }
    root.build()
}

fn u8_page(width: u32, height: u32, subfile_type: Option<u32>, fill_byte: u8) -> TestPageSpec {
    TestPageSpec {
        width,
        height,
        subfile_type,
        spp: 1,
        bps: 8,
        sample_format: 1,
        photometric: 1,
        fill_byte,
    }
}

#[test]
fn multipage_tiff_ignores_non_overview_pages_and_keeps_ifd0_pinned() {
    // 1. Explicit NewSubfileType = 0 on smaller second page -> 0 overviews.
    let tiff_explicit_zero = build_multipage_tiff(&[
        u8_page(256, 256, Some(0), 100),
        u8_page(64, 64, Some(0), 200),
    ]);
    let idx = parse_cog(&tiff_explicit_zero).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));

    // 2. Omitted NewSubfileType (default 0, e.g. GDAL APPEND_SUBDATASET=YES / tifffile)
    //    on a smaller second page -> 0 overviews.
    let tiff_absent_smaller =
        build_multipage_tiff(&[u8_page(256, 256, None, 100), u8_page(64, 64, None, 200)]);
    let idx = parse_cog(&tiff_absent_smaller).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));

    // 3. Larger second page (omitted NewSubfileType) must never replace IFD 0.
    let tiff_absent_larger =
        build_multipage_tiff(&[u8_page(256, 256, None, 100), u8_page(512, 512, None, 200)]);
    let idx = parse_cog(&tiff_absent_larger).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));

    // 4. Page bit (NewSubfileType = 2) and mismatched band count / sample type / aspect ratio
    //    without reduced-resolution bit -> all ignored.
    let tiff_misc_pages = build_multipage_tiff(&[
        u8_page(256, 256, None, 100),
        u8_page(64, 64, Some(2), 200),
        TestPageSpec {
            width: 64,
            height: 64,
            subfile_type: None,
            spp: 3,
            bps: 8,
            sample_format: 1,
            photometric: 2,
            fill_byte: 200,
        },
        TestPageSpec {
            width: 64,
            height: 64,
            subfile_type: None,
            spp: 1,
            bps: 16,
            sample_format: 1,
            photometric: 1,
            fill_byte: 200,
        },
        u8_page(128, 32, None, 200),
    ]);
    let idx = parse_cog(&tiff_misc_pages).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));
}

#[test]
fn ignored_secondary_full_res_page_is_not_decoded_or_validated() {
    use crate::fixture::RawTiffBuilder;
    let page = |w: u32, st: Option<u32>, pred: Option<u16>| {
        let mut b = RawTiffBuilder::new(w, w)
            .bps(8)
            .tiled(w, w)
            .pixels_bytes(vec![0u8; (w * w) as usize]);
        if let Some(st) = st {
            b = b.new_subfile_type(st);
        }
        if let Some(p) = pred {
            b = b.predictor(p);
        }
        b
    };
    for st in [None, Some(0), Some(2)] {
        let tiff = page(256, None, None)
            .page(page(64, st, Some(34892)))
            .build();
        let idx = parse_cog(&tiff).expect("ignored page must not fail the parse");
        assert_eq!(idx.levels().len(), 1);
        assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));
    }
    // The same unsupported predictor on an overview page is still rejected.
    let tiff = page(256, None, None)
        .page(page(64, Some(1), Some(34892)))
        .build();
    assert!(parse_cog(&tiff).is_err());
}

/// Regression for the `sparse_equivalence` fuzz failure: the secondary-page skip must not depend
/// on whether IFD 0 has been finalized, which differs between the full-slice parse and an
/// incremental parse whose first IFD still has non-resident out-of-line tag values.
#[test]
fn ignored_secondary_page_with_corrupt_width_type_is_equivalent_incremental_and_full() {
    use crate::fixture::RawTiffBuilder;
    let page = |w: u32| {
        RawTiffBuilder::new(w, w)
            .bps(8)
            .tiled(w, w)
            .pixels_bytes(vec![0u8; (w * w) as usize])
    };
    // ModelPixelScale (3 doubles) is stored out of line in IFD 0.
    let mut tiff = page(256)
        .scale_tiepoint([2., 3., 0.], vec![0., 0., 0., 10., 20., 0.])
        .page(page(64))
        .build();
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
    assert_eq!(&tiff[..2], b"II");
    let ifd0 = u32_at(&tiff, 4);
    let n0 = u16_at(&tiff, ifd0);
    let ifd1 = u32_at(&tiff, ifd0 + 2 + n0 * 12);
    assert_ne!(ifd1, 0);
    // Hole: IFD 0's out-of-line ModelPixelScale array (tag 33550).
    let (mut hole_start, mut hole_end) = (0, 0);
    for i in 0..n0 {
        let e = ifd0 + 2 + i * 12;
        if u16_at(&tiff, e) == 33550 {
            hole_start = u32_at(&tiff, e + 8);
            hole_end = hole_start + 8 * u32_at(&tiff, e + 4);
        }
    }
    assert!(hole_start > 0 && hole_end > hole_start);
    // Corrupt tag 256 on the secondary page: type 12 (DOUBLE) is not a scalar integer type.
    let n1 = u16_at(&tiff, ifd1);
    let mut patched = false;
    for i in 0..n1 {
        let e = ifd1 + 2 + i * 12;
        if u16_at(&tiff, e) == 256 {
            tiff[e + 2..e + 4].copy_from_slice(&12u16.to_le_bytes());
            patched = true;
        }
    }
    assert!(patched);

    let full = parse_cog(&tiff);
    assert!(
        full.is_ok(),
        "ignored secondary page must not be validated: {:?}",
        full.as_ref().err()
    );

    let mut buf = HeaderBuffer::new();
    buf.insert(0, &tiff[..hole_start]).unwrap();
    buf.insert(hole_end as u64, &tiff[hole_end..]).unwrap();
    match buf.parse() {
        Ok(Parse::Incomplete(ranges)) => assert!(!ranges.is_empty()),
        other => panic!("expected Incomplete with a hole in IFD 0, got {other:?}"),
    }
    buf.insert(hole_start as u64, &tiff[hole_start..hole_end])
        .unwrap();
    match buf.parse() {
        Ok(Parse::Complete(idx)) => assert_eq!(idx, full.unwrap()),
        other => panic!("incremental parse diverged from parse_cog: {other:?}"),
    }
}

/// Regression for the `sparse_equivalence` fuzz failure where a secondary IFD stores an
/// out-of-line `NewSubfileType` (count > 1) and also has a corrupt `ImageWidth` type: an
/// incremental parse must request the missing `NewSubfileType` bytes rather than swallowing
/// `Fault::Missing` and rejecting the ignored page's other tags.
#[test]
fn ignored_secondary_page_with_out_of_line_subfile_type_is_equivalent_incremental_and_full() {
    use crate::fixture::RawTiffBuilder;
    let page = |w: u32, st: Option<u32>| {
        let mut b = RawTiffBuilder::new(w, w)
            .bps(8)
            .tiled(w, w)
            .pixels_bytes(vec![0u8; (w * w) as usize]);
        if let Some(st) = st {
            b = b.new_subfile_type(st);
        }
        b
    };
    let mut tiff = page(256, None).page(page(64, Some(0))).build();
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
    assert_eq!(&tiff[..2], b"II");
    let ifd0 = u32_at(&tiff, 4);
    let n0 = u16_at(&tiff, ifd0);
    let ifd1 = u32_at(&tiff, ifd0 + 2 + n0 * 12);
    assert_ne!(ifd1, 0);

    // Point tag 254 on the secondary page out-of-line to 4 appended zero bytes (count = 2),
    // and corrupt tag 256's type to 12 (DOUBLE).
    let hole_start = tiff.len();
    tiff.extend_from_slice(&[0u8; 4]);
    let hole_end = tiff.len();
    let n1 = u16_at(&tiff, ifd1);
    let (mut patched_254, mut patched_256) = (false, false);
    for i in 0..n1 {
        let e = ifd1 + 2 + i * 12;
        match u16_at(&tiff, e) {
            254 => {
                tiff[e + 4..e + 8].copy_from_slice(&2u32.to_le_bytes());
                tiff[e + 8..e + 12].copy_from_slice(&(hole_start as u32).to_le_bytes());
                patched_254 = true;
            }
            256 => {
                tiff[e + 2..e + 4].copy_from_slice(&12u16.to_le_bytes());
                patched_256 = true;
            }
            _ => {}
        }
    }
    assert!(patched_254 && patched_256);

    let full = parse_cog(&tiff).expect("ignored secondary page must not be validated");

    let mut buf = HeaderBuffer::new();
    buf.insert(0, &tiff[..hole_start]).unwrap();
    buf.insert(hole_end as u64, &tiff[hole_end..]).unwrap();
    match buf.parse() {
        Ok(Parse::Incomplete(ranges)) => {
            assert_eq!(
                ranges,
                vec![ByteRange::from_offset_len(hole_start as u64, 4).unwrap()]
            );
        }
        other => panic!("expected Incomplete requesting out-of-line NewSubfileType, got {other:?}"),
    }
    buf.insert(hole_start as u64, &tiff[hole_start..hole_end])
        .unwrap();
    match buf.parse() {
        Ok(Parse::Complete(idx)) => assert_eq!(idx, full),
        other => panic!("incremental parse diverged from parse_cog: {other:?}"),
    }
}

#[test]
fn anisotropic_overviews_are_invariant_to_ifd_order() {
    use crate::fixture::RawTiffBuilder;

    // Hand-ranked by width, then height. Pixel sizes follow from a 2048 x 3072
    // map extent, independently of how the parser sorts or scales the levels.
    const EXPECTED: [((u32, u32), f64, f64); 5] = [
        ((512, 512), 4., -6.),
        ((512, 256), 4., -12.),
        ((512, 128), 4., -24.),
        ((256, 256), 8., -12.),
        ((256, 64), 8., -48.),
    ];

    fn check(order: &mut [usize; 5], start: usize) {
        if start < order.len() {
            for i in start..order.len() {
                order.swap(start, i);
                check(order, start + 1);
                order.swap(start, i);
            }
            return;
        }

        for masked in [false, true] {
            let mut file = RawTiffBuilder::new(1024, 1024)
                .tiled(1024, 1024)
                .pixels_bytes(vec![0; 1024 * 1024])
                .scale_tiepoint([2., 3., 0.], vec![0., 0., 0., 10., 20., 0.]);
            for &i in order.iter() {
                let ((w, h), _, _) = EXPECTED[i];
                file = file.overview(
                    RawTiffBuilder::new(w, h)
                        .tiled(w, h)
                        .pixels_bytes(vec![0; (w * h) as usize]),
                );
            }
            if masked {
                // Reverse canonical order so positional attachment cannot pass.
                for ((w, h), _, _) in EXPECTED.into_iter().rev() {
                    file = file.page(
                        RawTiffBuilder::new(w, h)
                            .new_subfile_type(5)
                            .photometric(4)
                            .bps(1)
                            .tiled(w, h)
                            .pixels_bytes(vec![255; (w * h / 8) as usize]),
                    );
                }
            }
            let index = parse_cog(&file.build()).unwrap();
            assert_eq!(index.overviews().len(), EXPECTED.len());
            for (level, (size, a, e)) in index.overviews().iter().zip(EXPECTED) {
                assert_eq!(level.size(), size, "order {order:?}");
                assert_eq!(
                    level.transform().unwrap().affine(),
                    Affine2D {
                        a,
                        b: 0.,
                        c: 10.,
                        d: 0.,
                        e,
                        f: 20.,
                    }
                );
                assert_eq!(level.mask().map(|m| m.size()), masked.then_some(size));
            }
        }
    }

    check(&mut [2, 0, 1, 3, 4], 0);
}

#[test]
fn multipage_tiff_accepts_valid_reduced_resolution_overviews_and_masks() {
    // Positive control: true reduced-resolution overviews (NewSubfileType = 1) are accepted
    // and sorted coarsest-last, while unrelated pages (NewSubfileType = 0) are ignored, and
    // both full-res (NewSubfileType = 4) and overview (NewSubfileType = 5) masks attach.
    let tiff = build_multipage_tiff(&[
        u8_page(256, 256, None, 100),
        TestPageSpec {
            width: 256,
            height: 256,
            subfile_type: Some(4),
            spp: 1,
            bps: 8,
            sample_format: 1,
            photometric: 4,
            fill_byte: 255,
        },
        u8_page(64, 64, Some(0), 200),   // separate page -> ignored
        u8_page(64, 64, Some(1), 175),   // coarser overview
        u8_page(128, 128, Some(1), 150), // finer overview (out of order -> sorted after IFD 0)
        TestPageSpec {
            width: 128,
            height: 128,
            subfile_type: Some(5),
            spp: 1,
            bps: 8,
            sample_format: 1,
            photometric: 4,
            fill_byte: 255,
        },
    ]);
    let idx = parse_cog(&tiff).unwrap();
    assert_eq!(idx.levels().len(), 3);
    assert_eq!(level(&idx, 0).size(), (256, 256));
    assert_eq!(level(&idx, 1).size(), (128, 128));
    assert_eq!(level(&idx, 2).size(), (64, 64));
    assert!(level(&idx, 0).mask().is_some());
    assert!(level(&idx, 1).mask().is_some());
    assert!(level(&idx, 2).mask().is_none());

    // Malformed NewSubfileType = 1 IFDs (larger/equal dims, mismatched bands or sample type)
    // are ignored and never replace IFD 0.
    let tiff_bad_ovrs = build_multipage_tiff(&[
        u8_page(256, 256, None, 100),
        u8_page(512, 512, Some(1), 200),
        u8_page(256, 256, Some(1), 200),
        TestPageSpec {
            width: 64,
            height: 64,
            subfile_type: Some(1),
            spp: 3,
            bps: 8,
            sample_format: 1,
            photometric: 2,
            fill_byte: 200,
        },
        TestPageSpec {
            width: 64,
            height: 64,
            subfile_type: Some(1),
            spp: 1,
            bps: 16,
            sample_format: 1,
            photometric: 1,
            fill_byte: 200,
        },
    ]);
    let idx = parse_cog(&tiff_bad_ovrs).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_eq!((idx.full_res().width, idx.full_res().height), (256, 256));
}

fn build_minimal_predictor_tiff(
    bps: u16,
    sample_format: u16,
    predictor: u16,
    subfile_type: Option<u32>,
) -> Vec<u8> {
    let mut b = crate::fixture::RawTiffBuilder::new(16, 16)
        .bps(bps)
        .compression(8) // Deflate
        .predictor(predictor)
        .sample_format(sample_format)
        .tiled(16, 16)
        .scale_tiepoint([1.0, 1.0, 0.0], vec![0.0, 0.0, 0.0, 0.0, 16.0, 0.0])
        .pixels_bytes(vec![0u8; 64]);
    if let Some(st) = subfile_type {
        b = b.new_subfile_type(st);
    }
    b.build()
}

#[test]
fn parse_cog_rejects_unsupported_predictor_for_sample_type() {
    // Unknown predictor codes fail with UnsupportedPredictor.
    for bad_pred in [0u16, 4, 99] {
        let tiff = build_minimal_predictor_tiff(8, 1, bad_pred, None);
        assert!(
            parse_cog(&tiff) == Err(Unsupported::Predictor(bad_pred).into()),
            "expected UnsupportedPredictor({bad_pred})"
        );
    }

    // Predictor 3 (floating-point) on integer & complex-int sample types is rejected on open.
    for (bps, fmt, expected_type) in [
        (1u16, 1u16, "uint1"),
        (4, 1, "uint4"),
        (8, 1, "uint8"),
        (8, 2, "int8"),
        (12, 1, "uint12"),
        (16, 1, "uint16"),
        (16, 2, "int16"),
        (32, 1, "uint32"),
        (32, 2, "int32"),
        (64, 1, "uint64"),
        (64, 2, "int64"),
        (32, 5, "cint16"),
        (64, 5, "cint32"),
    ] {
        let tiff = build_minimal_predictor_tiff(bps, fmt, 3, None);
        let err = parse_cog(&tiff).unwrap_err();
        match &err {
            TiffError::Unsupported(Unsupported::PredictorForSampleType {
                predictor,
                sample_type,
            }) => {
                assert_eq!(*predictor, Predictor::FloatingPoint);
                assert!(
                    sample_type.to_string().starts_with(expected_type),
                    "expected {expected_type} for {sample_type}"
                );
            }
            other => panic!(
                "expected PredictorForSampleType for pred=3 bps={bps} fmt={fmt}, got {other:?}"
            ),
        }
        let msg = err.to_string();
        assert!(
            msg.contains("floating-point predictor") && msg.contains(expected_type),
            "error message must name both predictor and sample type: {msg}"
        );
    }

    // Predictor 2 (horizontal differencing) on 1-, 4-, and 12-bit samples is rejected on open.
    for (bps, expected_bits) in [(1u16, "1-bit"), (4, "4-bit"), (12, "12-bit")] {
        let tiff = build_minimal_predictor_tiff(bps, 1, 2, None);
        let err = parse_cog(&tiff).unwrap_err();
        match &err {
            TiffError::Unsupported(Unsupported::PredictorForSampleType {
                predictor,
                sample_type,
            }) => {
                assert_eq!(*predictor, Predictor::HorizontalInt);
                assert!(
                    sample_type.to_string().contains(expected_bits),
                    "expected {expected_bits} in {sample_type}"
                );
            }
            other => panic!("expected PredictorForSampleType for pred=2 bps={bps}, got {other:?}"),
        }
        let msg = err.to_string();
        assert!(
            msg.contains("horizontal differencing predictor") && msg.contains(expected_bits),
            "error message must name both predictor and bit depth: {msg}"
        );
    }

    // Mask IFDs also validate predictor against 1-bit / 8-bit sample types.
    for (mask_bps, pred, expected_bits) in [(1u16, 2u16, "1-bit"), (1, 3, "1-bit"), (8, 3, "uint8")]
    {
        let tiff = build_minimal_predictor_tiff(mask_bps, 1, pred, Some(4));
        let err = parse_cog(&tiff).unwrap_err();
        assert!(
            matches!(
                err,
                TiffError::Unsupported(Unsupported::PredictorForSampleType { predictor, .. })
                    if predictor.tiff_code() == pred
            ) && err.to_string().contains(expected_bits),
            "expected mask IFD pred={pred} bps={mask_bps} rejection, got {err:?}"
        );
    }

    // Valid combinations continue to parse cleanly.
    for (bps, fmt, pred) in [
        (1u16, 1u16, 1u16),
        (4, 1, 1),
        (12, 1, 1),
        (8, 1, 2),
        (16, 1, 2),
        (32, 2, 2),
        (64, 2, 2),
        (16, 3, 2),
        (16, 3, 3),
        (32, 3, 2),
        (32, 3, 3),
        (64, 3, 2),
        (64, 3, 3),
        (64, 6, 3),
        (128, 6, 3),
    ] {
        let tiff = build_minimal_predictor_tiff(bps, fmt, pred, None);
        let idx = parse_cog(&tiff).unwrap_or_else(|e| {
            panic!("expected valid pred={pred} bps={bps} fmt={fmt} to parse, got {e:?}")
        });
        assert_eq!(idx.full_res().layout().predictor().tiff_code(), pred);
    }
}

#[test]
fn parse_cog_rejects_truncated_header_and_invalid_magic_but_reports_unknown_compression() {
    // Truncated headers -> Truncated with exact required header length (8 for Classic, 16 for BigTIFF).
    for (truncated, expected_required) in [
        (&[][..], 8u64),
        (b"II", 8),
        (b"II\x2a\x00", 8),
        (b"II\x2a\x00\x08\x00\x00", 8),
        (b"II\x2b\x00\x08\x00\x00\x00\x10\x00", 16), // truncated BigTIFF (10 < 16 bytes)
    ] {
        let err = parse_cog(truncated).unwrap_err();
        assert_eq!(
            err,
            TiffError::Truncated {
                required: expected_required,
                available: truncated.len() as u64,
            },
            "expected Truncated for len={}, got {err:?}",
            truncated.len()
        );
    }

    // Invalid byte order, magic, or BigTIFF header fields -> InvalidHeader carrying first 8 bytes.
    let bad_headers: &[&[u8]] = &[
        b"XX\x2a\x00\x08\x00\x00\x00", // bad byte order
        b"II\x63\x00\x08\x00\x00\x00", // bad LE magic (99)
        b"MM\x00\x2c\x00\x00\x00\x08", // bad BE magic (44)
        b"II\x2b\x00\x04\x00\x00\x00\x10\x00\x00\x00\x00\x00\x00\x00", // BigTIFF offset_size != 8
        b"II\x2b\x00\x08\x00\x01\x00\x10\x00\x00\x00\x00\x00\x00\x00", // BigTIFF reserved != 0
    ];
    for hdr in bad_headers {
        let err = parse_cog(hdr).unwrap_err();
        assert_eq!(
            err,
            TiffError::InvalidHeader {
                bytes: hdr[..8].try_into().unwrap(),
            },
            "expected InvalidHeader for {hdr:?}, got {err:?}"
        );
    }

    // Unknown compression codes are reported, not rejected: the decoder decides.
    for other_comp in [6u16, 32771, 999] {
        let buf = crate::fixture::RawTiffBuilder::new(4, 4)
            .compression(other_comp)
            .pixels_bytes(vec![0u8; 16])
            .build();
        let idx = parse_cog(&buf).unwrap();
        assert_eq!(
            idx.full_res().layout().compression(),
            Compression::Other(other_comp)
        );
    }
}

#[test]
fn parse_cog_big_endian_classic_and_bigtiff_locate_blocks() {
    // 1. Classic Big-Endian ("MM") 4x2 Uint16 stripped TIFF with GDAL_NODATA = "0"
    let u16_pixels: [u16; 8] = [100, 0, 300, 400, 500, 600, 700, 0];
    let mut be_classic = Vec::new();
    be_classic.extend_from_slice(b"MM");
    be_classic.extend_from_slice(&42u16.to_be_bytes());
    be_classic.extend_from_slice(&8u32.to_be_bytes());
    let num_entries: u16 = 11;
    let pixel_off = (8 + 2 + usize::from(num_entries) * 12 + 4) as u32;
    let nodata_inline = u32::from_be_bytes([b'0', 0, 0, 0]);
    let entries: &[(u16, u16, u32, u32)] = &[
        (TAG_IMAGE_WIDTH, TYPE_LONG, 1, 4),
        (TAG_IMAGE_LENGTH, TYPE_LONG, 1, 2),
        (TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, 16 << 16),
        (TAG_COMPRESSION, TYPE_SHORT, 1, 1 << 16),
        (TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1 << 16),
        (TAG_STRIP_OFFSETS, TYPE_LONG, 1, pixel_off),
        (TAG_SAMPLES_PER_PIXEL, TYPE_SHORT, 1, 1 << 16),
        (TAG_ROWS_PER_STRIP, TYPE_LONG, 1, 2),
        (
            TAG_STRIP_BYTE_COUNTS,
            TYPE_LONG,
            1,
            (u16_pixels.len() * 2) as u32,
        ),
        (TAG_SAMPLE_FORMAT, TYPE_SHORT, 1, 1 << 16),
        (TAG_GDAL_NODATA, TYPE_ASCII, 2, nodata_inline),
    ];
    be_classic.extend_from_slice(&num_entries.to_be_bytes());
    for &(tag, typ, cnt, val) in entries {
        be_classic.extend_from_slice(&tag.to_be_bytes());
        be_classic.extend_from_slice(&typ.to_be_bytes());
        be_classic.extend_from_slice(&cnt.to_be_bytes());
        be_classic.extend_from_slice(&val.to_be_bytes());
    }
    be_classic.extend_from_slice(&0u32.to_be_bytes()); // next IFD = 0
    for px in u16_pixels {
        be_classic.extend_from_slice(&px.to_be_bytes());
    }

    let idx = parse_cog(&be_classic).expect("parse BE classic TIFF");
    assert_eq!(idx.byte_order(), ByteOrder::Big);
    assert_eq!(idx.variant(), TiffVariant::Classic);
    assert_eq!(idx.nodata().and_then(Nodata::as_f64), Some(0.0));
    assert_eq!(idx.full_res().layout().sample_type(), SampleType::Uint16);
    assert_eq!(idx.full_res().layout().byte_order(), ByteOrder::Big);
    assert_eq!(
        idx.full_res().tile(0, 0, 0).unwrap(),
        data(u64::from(pixel_off), 16)
    );
    // Sample bytes at the located range are big-endian as declared by the header.
    let start = pixel_off as usize;
    assert_eq!(&be_classic[start..start + 2], &100u16.to_be_bytes());

    // 2. Big-Endian ("MM") BigTIFF (magic=43) 4x2 Float32 stripped TIFF with GDAL_NODATA = "-9999"
    let f32_pixels: [f32; 8] = [1.5, -9999.0, 2.25, -0.5, 42.0, 0.0, -9999.0, 100.75];
    let mut be_big = Vec::new();
    be_big.extend_from_slice(b"MM");
    be_big.extend_from_slice(&43u16.to_be_bytes());
    be_big.extend_from_slice(&8u16.to_be_bytes()); // offset byte size
    be_big.extend_from_slice(&0u16.to_be_bytes()); // reserved
    be_big.extend_from_slice(&16u64.to_be_bytes()); // first IFD offset
    let big_entries_count: u64 = 11;
    let big_pixel_off = 16 + 8 + big_entries_count * 20 + 8;
    let nodata_big = u64::from_be_bytes([b'-', b'9', b'9', b'9', b'9', 0, 0, 0]);
    let big_entries: &[(u16, u16, u64, u64)] = &[
        (TAG_IMAGE_WIDTH, TYPE_LONG, 1, 4u64 << 32),
        (TAG_IMAGE_LENGTH, TYPE_LONG, 1, 2u64 << 32),
        (TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, 32u64 << 48),
        (TAG_COMPRESSION, TYPE_SHORT, 1, 1u64 << 48),
        (TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1u64 << 48),
        (TAG_STRIP_OFFSETS, TYPE_LONG8, 1, big_pixel_off),
        (TAG_SAMPLES_PER_PIXEL, TYPE_SHORT, 1, 1u64 << 48),
        (TAG_ROWS_PER_STRIP, TYPE_LONG, 1, 2u64 << 32),
        (
            TAG_STRIP_BYTE_COUNTS,
            TYPE_LONG8,
            1,
            (f32_pixels.len() * 4) as u64,
        ),
        (TAG_SAMPLE_FORMAT, TYPE_SHORT, 1, 3u64 << 48),
        (TAG_GDAL_NODATA, TYPE_ASCII, 6, nodata_big),
    ];
    be_big.extend_from_slice(&big_entries_count.to_be_bytes());
    for &(tag, typ, cnt, val) in big_entries {
        be_big.extend_from_slice(&tag.to_be_bytes());
        be_big.extend_from_slice(&typ.to_be_bytes());
        be_big.extend_from_slice(&cnt.to_be_bytes());
        be_big.extend_from_slice(&val.to_be_bytes());
    }
    be_big.extend_from_slice(&0u64.to_be_bytes()); // next IFD = 0
    for px in f32_pixels {
        be_big.extend_from_slice(&px.to_be_bytes());
    }

    let big_idx = parse_cog(&be_big).expect("parse BE BigTIFF");
    assert_eq!(big_idx.byte_order(), ByteOrder::Big);
    assert_eq!(big_idx.variant(), TiffVariant::Big);
    assert_eq!(big_idx.nodata().map(Nodata::raw), Some("-9999"));
    assert_eq!(
        big_idx.full_res().layout().sample_type(),
        SampleType::Float32
    );
    assert_eq!(
        big_idx.full_res().tile(0, 0, 0).unwrap(),
        data(big_pixel_off, 32)
    );

    // Reuse the inline SHORT for PhotometricInterpretation (also defaults to 1)
    // so the directory size and strip offsets stay unchanged.
    for (bytes, start, stride) in [(&mut be_classic, 10, 12), (&mut be_big, 24, 20)] {
        assert_eq!(parse_cog(bytes).unwrap().full_res().fill_order(), 1);
        let pos = bytes[start..]
            .chunks_exact(stride)
            .position(|entry| entry[..2] == TAG_PHOTOMETRIC.to_be_bytes())
            .unwrap();
        let tag = start + pos * stride;
        bytes[tag..tag + 2].copy_from_slice(&TAG_FILL_ORDER.to_be_bytes());
        assert_eq!(parse_cog(bytes).unwrap().full_res().fill_order(), 1);
        let value = tag + if stride == 12 { 8 } else { 12 };
        bytes[value..value + 2].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(
            parse_cog(bytes).unwrap_err(),
            TiffError::Unsupported(Unsupported::FillOrder(2))
        );
    }
}

#[test]
fn uncompressed_ycbcr_1x1_parses_and_rejects_unsupported_subsampling() {
    fn build_ycbcr_tiff(compression: u16, subsampling: Option<[u16; 2]>, pixels: &[u8]) -> Vec<u8> {
        let mut b = crate::fixture::RawTiffBuilder::new(2, 1)
            .bands(3)
            .compression(compression)
            .photometric(6)
            .sample_format(1)
            .tiled(2, 1)
            .pixels_bytes(pixels.to_vec());
        if let Some(sub) = subsampling {
            b = b.extra_tag(
                TAG_YCBCR_SUBSAMPLING,
                TYPE_SHORT,
                2,
                sub.iter().flat_map(|v| v.to_le_bytes()).collect(),
            );
        }
        b.build()
    }

    // 1. 1x1 uncompressed YCbCr:
    //    Pixel 0: neutral chroma Y=100, Cb=128, Cr=128 -> R=100, G=100, B=100
    //    Pixel 1: red-ish Y=76, Cb=85, Cr=255 -> R=254, G=0, B=0 (ITU-R BT.601 / libtiff)
    let ycbcr_pixels = [100u8, 128, 128, 76, 85, 255];
    let tiff_1x1 = build_ycbcr_tiff(1, Some([1, 1]), &ycbcr_pixels);
    let idx = parse_cog(&tiff_1x1).expect("1x1 uncompressed YCbCr must parse");
    assert_eq!(idx.full_res().layout().photometric(), Photometric::YCbCr);
    assert_eq!(idx.full_res().layout().samples_per_pixel(), 3);
    assert!(idx.full_res().layout().ycbcr().is_none());

    // 2. Uncompressed YCbCr with explicit 2x2 subsampling OR omitted tag (default [2, 2]) is rejected.
    let tiff_2x2 = build_ycbcr_tiff(1, Some([2, 2]), &ycbcr_pixels);
    assert!(matches!(
        parse_cog(&tiff_2x2),
        Err(TiffError::Unsupported(Unsupported::YCbCr { reason })) if reason.contains("subsampling")
    ));
    let tiff_default = build_ycbcr_tiff(1, None, &ycbcr_pixels);
    assert!(matches!(
        parse_cog(&tiff_default),
        Err(TiffError::Unsupported(Unsupported::YCbCr { reason })) if reason.contains("subsampling")
    ));

    // 3. JPEG YCbCr with omitted/2x2 subsampling continues to parse cleanly.
    let tiff_jpeg = build_ycbcr_tiff(7, Some([2, 2]), &ycbcr_pixels);
    let idx_jpeg = parse_cog(&tiff_jpeg).expect("JPEG YCbCr with 2x2 subsampling must parse");
    assert_eq!(
        idx_jpeg.full_res().layout().compression(),
        Compression::Jpeg
    );
    assert_eq!(
        idx_jpeg.full_res().layout().photometric(),
        Photometric::YCbCr
    );
}

#[test]
fn uncompressed_ycbcr_1x1_parses_reference_black_white_and_coefficients() {
    fn build_ycbcr_with_tags(
        pixels: &[u8],
        coeffs: Option<[(u32, u32); 3]>,
        rbw: Option<[(u32, u32); 6]>,
    ) -> Vec<u8> {
        let rat_bytes = |pairs: &[(u32, u32)]| -> Vec<u8> {
            pairs
                .iter()
                .flat_map(|&(n, d)| [n.to_le_bytes(), d.to_le_bytes()])
                .flatten()
                .collect()
        };
        let mut b = crate::fixture::RawTiffBuilder::new(2, 1)
            .bands(3)
            .photometric(6)
            .sample_format(1)
            .tiled(2, 1)
            .pixels_bytes(pixels.to_vec())
            .extra_tag(
                TAG_YCBCR_SUBSAMPLING,
                TYPE_SHORT,
                2,
                [1u16, 1].iter().flat_map(|v| v.to_le_bytes()).collect(),
            );
        if let Some(c) = coeffs {
            b = b.extra_tag(TAG_YCBCR_COEFFICIENTS, TYPE_RATIONAL, 3, rat_bytes(&c));
        }
        if let Some(r) = rbw {
            b = b.extra_tag(TAG_REFERENCE_BLACK_WHITE, TYPE_RATIONAL, 6, rat_bytes(&r));
        }
        b.build()
    }

    // Studio-swing ReferenceBlackWhite = [16, 235, 128, 240, 128, 240]:
    // Pixel 0: [16, 128, 128] -> RGB [0, 0, 0]
    // Pixel 1: [235, 128, 128] -> RGB [255, 255, 255]
    let studio_rbw = [(16, 1), (235, 1), (128, 1), (240, 1), (128, 1), (240, 1)];
    let tiff = build_ycbcr_with_tags(&[16, 128, 128, 235, 128, 128], None, Some(studio_rbw));
    let idx = parse_cog(&tiff).expect("parse studio-swing YCbCr");
    let params = *idx
        .full_res()
        .layout()
        .ycbcr()
        .expect("non-default YCbCr params retained");
    assert_eq!(params.reference_black_white, studio_rbw);
    assert_eq!(params.coefficients, YCbCrParams::DEFAULT_COEFFICIENTS);

    // Degenerate ReferenceBlackWhite (refWhite <= refBlack) is cleanly rejected.
    let bad_rbw = [(16, 1), (16, 1), (128, 1), (240, 1), (128, 1), (240, 1)];
    let bad_tiff = build_ycbcr_with_tags(&[16, 128, 128, 235, 128, 128], None, Some(bad_rbw));
    assert!(matches!(
        parse_cog(&bad_tiff),
        Err(TiffError::Unsupported(Unsupported::YCbCr { reason })) if reason.contains("ReferenceBlackWhite")
    ));
}

#[test]
fn abbreviated_jpeg_tables_retained_bytes_match_metadata_budget_accounting() {
    let fake_tables = vec![0xABu8; 4096];
    let buf = crate::fixture::RawTiffBuilder::new(16, 16)
        .bands(4)
        .compression(7) // JPEG
        .photometric(2) // RGB
        .extra_samples(2)
        .tiled(16, 16)
        .extra_tag(
            TAG_JPEG_TABLES,
            TYPE_UNDEFINED,
            fake_tables.len() as u32,
            fake_tables.clone(),
        )
        .pixels_bytes(vec![0xFF, 0xD8, 0xFF, 0xD9])
        .build();

    let idx = parse_cog(&buf).expect("parse abbreviated JPEG TIFF");
    let ifd = idx.full_res();
    let expected_retained = TileTable::ENTRY_BYTES // 1 tile
        + core::mem::size_of::<u16>() // extra_samples
        + fake_tables.len(); // jpeg_tables, stored once
    assert_eq!(ifd.retained_bytes(), expected_retained);
    assert_eq!(ifd.layout().jpeg_tables(), Some(fake_tables.as_slice()));
    assert_eq!(ifd.layout().extra_samples(), &[2]);

    // Seed the retained-metadata budget so the IFD fits exactly, then one byte less.
    let reader = Reader {
        backing: Backing::Contiguous(&buf),
        bo: ByteOrder::Little,
    };
    let (parsed_entries, _next_ifd) =
        parse_ifd_entries(&reader, 8, false, ParseLimits::default().max_ifd_entries)
            .expect("parse IFD entries");
    let limits = ParseLimits::default();
    let mut exact_state = CogParseState::new(limits);
    exact_state.total_meta_bytes = limits.max_metadata_bytes - expected_retained;
    parse_single_ifd(&reader, 8, &parsed_entries, &mut exact_state)
        .expect("exact retained-bytes budget should succeed");

    let mut over_state = CogParseState::new(limits);
    over_state.total_meta_bytes = limits.max_metadata_bytes - expected_retained + 1;
    let err = parse_single_ifd(&reader, 8, &parsed_entries, &mut over_state)
        .expect_err("one byte over must cross the metadata budget");
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

fn parse_single_ifd(
    r: &Reader<'_>,
    ifd_offset: u64,
    entries: &[TagEntry],
    state: &mut CogParseState,
) -> Result<(), TiffError> {
    let mut missing = Vec::new();
    let raw = decode_ifd_tags(
        r,
        entries,
        state,
        state.ifds.is_empty(),
        ifd_offset,
        &mut missing,
    )?;
    assert!(missing.is_empty());
    finalize_single_ifd(r.bo, ifd_offset, raw, state)
}

#[test]
fn nodata_raw_text_is_preserved_verbatim() {
    let with = build_minimal_tiff_with_tags(1, Some("-9999"));
    let idx = parse_cog(&with).unwrap();
    assert_eq!(idx.nodata().map(Nodata::raw), Some("-9999"));

    let without = build_minimal_tiff_with_tags(1, None);
    assert_eq!(parse_cog(&without).unwrap().nodata(), None);
}

#[test]
fn full_res_offset_and_nodata_come_from_the_image_when_ifd0_is_a_mask() {
    use crate::fixture::RawTiffBuilder;
    let page = |st: Option<u32>, nodata: &str| {
        let mut b = RawTiffBuilder::new(8, 8)
            .tiled(8, 8)
            .pixels_bytes(vec![0u8; 64])
            .nodata(nodata);
        if let Some(st) = st {
            b = b.new_subfile_type(st);
        }
        b
    };
    let tiff = page(Some(4), "1").page(page(None, "-9999")).build();
    let idx = parse_cog(&tiff).unwrap();
    assert_eq!(idx.levels().len(), 1);
    assert_ne!(idx.full_res().offset(), 8, "IFD 0 is the mask IFD");
    let mask = idx.full_res().mask().expect("leading mask attaches");
    assert_eq!(mask.offset(), 8);
    assert_eq!(idx.nodata().map(Nodata::raw), Some("-9999"));
    // The offset really is the image IFD: its entry count matches a re-read.
    let reader = Reader {
        backing: Backing::Contiguous(&tiff),
        bo: ByteOrder::Little,
    };
    let (entries, _) = parse_ifd_entries(
        &reader,
        idx.full_res().offset(),
        false,
        ParseLimits::default().max_ifd_entries,
    )
    .unwrap();
    assert!(entries.iter().any(|e| e.tag == TAG_GDAL_NODATA));
    assert!(!entries.iter().any(|e| e.tag == TAG_NEW_SUBFILE_TYPE));
}

fn sparse_tiff_for_wave_tests() -> Vec<u8> {
    // 4x4 tiles over a 16x16 image: tile tables are out-of-line.
    crate::fixture::RawTiffBuilder::new(16, 16)
        .tiled(4, 4)
        .tiles_bytes(vec![vec![7u8; 16]; 16])
        .build()
}

fn level_offsets(index: &CogIndex) -> Vec<u64> {
    index.levels().map(Ifd::offset).collect()
}

#[test]
fn header_buffer_spans_adjacent_and_overlapping_inserts() {
    let tiff = sparse_tiff_for_wave_tests();
    let expected = parse_cog(&tiff).unwrap();
    for step in [1usize, 3, 7, 16] {
        let mut buf = HeaderBuffer::new();
        for (i, c) in tiff.chunks(step).enumerate() {
            buf.insert((i * step) as u64, c).unwrap();
        }
        let Parse::Complete(got) = buf.parse().unwrap() else {
            panic!("step {step}: incomplete");
        };
        assert_eq!(got, expected, "step {step}");

        // Overlapping inserts, in reverse order.
        let mut buf = HeaderBuffer::new();
        for (i, c) in tiff.chunks(step).enumerate().rev() {
            let o = i * step;
            let start = o.saturating_sub(2);
            buf.insert(start as u64, &tiff[start..o + c.len()]).unwrap();
        }
        assert_eq!(buf.parse().unwrap(), Parse::Complete(expected.clone()));
    }
}

#[test]
fn header_buffer_matches_parse_cog_from_any_prefix() {
    let tiff = sparse_tiff_for_wave_tests();
    let expected = parse_cog(&tiff).unwrap();
    for initial in [0usize, 1, 8, 16, 100, tiff.len()] {
        let (got, rounds) = parse_incrementally(&tiff, initial);
        assert_eq!(got.unwrap(), expected, "initial {initial}");
        assert!(rounds <= 4, "initial {initial}: {rounds} rounds");
    }
    let (got, rounds) = parse_incrementally(&tiff, tiff.len());
    assert_eq!((got.unwrap(), rounds), (expected, 0));
}

#[test]
fn header_buffer_reports_ranges_for_out_of_line_dimensions_not_corrupt() {
    let mut tiff = sparse_tiff_for_wave_tests();
    // Rewrite ImageWidth as a 2-element LONG array stored out-of-line in an appended tail.
    let ifd = u32::from_le_bytes(tiff[4..8].try_into().unwrap()) as usize;
    let n = u16::from_le_bytes(tiff[ifd..ifd + 2].try_into().unwrap()) as usize;
    let entry = (0..n)
        .map(|i| ifd + 2 + i * 12)
        .find(|&e| u16::from_le_bytes(tiff[e..e + 2].try_into().unwrap()) == TAG_IMAGE_WIDTH)
        .expect("ImageWidth entry");
    let tail = tiff.len() as u32;
    tiff[entry + 2..entry + 4].copy_from_slice(&TYPE_LONG.to_le_bytes());
    tiff[entry + 4..entry + 8].copy_from_slice(&2u32.to_le_bytes());
    tiff[entry + 8..entry + 12].copy_from_slice(&tail.to_le_bytes());
    tiff.extend_from_slice(&16u32.to_le_bytes());
    tiff.extend_from_slice(&16u32.to_le_bytes());

    let mut buf = HeaderBuffer::new();
    buf.insert(0, &tiff[..tail as usize]).unwrap();
    match buf.parse().unwrap() {
        Parse::Incomplete(r) => {
            // A scalar read fetches only the first value.
            assert_eq!(
                r,
                vec![ByteRange::from_start_end(u64::from(tail), u64::from(tail) + 4).unwrap()]
            );
        }
        other => panic!("expected Incomplete, got {other:?}"),
    }
    buf.insert(u64::from(tail), &tiff[tail as usize..]).unwrap();
    let Parse::Complete(index) = buf.parse().unwrap() else {
        panic!("expected Complete");
    };
    assert_eq!(index.full_res().size(), (16, 16));
}

#[test]
fn header_buffer_never_reports_truncated_and_honours_limits() {
    let tiff = sparse_tiff_for_wave_tests();
    let buf = HeaderBuffer::new();
    assert_eq!(
        buf.parse().unwrap(),
        Parse::Incomplete(vec![ByteRange::from_start_end(0, 8).unwrap()])
    );
    let mut buf = HeaderBuffer::with_limits(
        None,
        ParseLimits::default()
            .with_max_ifds(0)
            .with_max_metadata_bytes(1 << 20),
    );
    buf.insert(0, &tiff).unwrap();
    let err = buf.parse().unwrap_err();
    assert!(is_limit(&err, "max_ifds"), "got {err:?}");
    let mut buf = HeaderBuffer::with_limits(
        None,
        ParseLimits::default()
            .with_max_ifds(16)
            .with_max_metadata_bytes(16),
    );
    buf.insert(0, &tiff).unwrap();
    let err = buf.parse().unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
    assert_eq!(level_offsets(&parse_cog(&tiff).unwrap()).len(), 1);
}

#[test]
fn with_rpc_leaves_transforms_alone_on_affine_and_replaces_them_otherwise() {
    use crate::fixture::RawTiffBuilder;
    let mut v = [0.0f64; 92];
    v[2] = 32.0;
    v[3] = 32.0;
    v[4] = 37.75;
    v[5] = -122.25;
    v[6] = 100.0;
    v[7] = 32.0;
    v[8] = 32.0;
    v[9] = 0.01;
    v[10] = 0.01;
    v[11] = 100.0;
    v[12 + 2] = -1.0;
    v[32] = 1.0;
    v[52 + 1] = 1.0;
    v[72] = 1.0;
    let rpc = crate::rpc::parse_rpc_tag_50844(&v, false).unwrap();

    // Ungeoreferenced with an overview: every level gets the scaled tangent.
    let buf = RawTiffBuilder::new(8, 8)
        .tiled(8, 8)
        .pixels_bytes(vec![1u8; 64])
        .overview(
            RawTiffBuilder::new(4, 4)
                .tiled(4, 4)
                .pixels_bytes(vec![1u8; 16]),
        )
        .build();
    let plain = parse_cog(&buf).unwrap();
    assert_eq!(plain.georef(), GeorefSource::None);
    assert_eq!(plain.rpc(), &RpcState::Absent);
    assert!(plain.levels().all(|l| l.transform().is_none()));
    let with = plain.with_rpc(rpc.clone()).unwrap();
    assert_eq!(with.georef(), GeorefSource::Rpc);
    let res: Vec<f64> = with
        .levels()
        .map(|l| l.transform().unwrap().resolution().0)
        .collect();
    assert_eq!(res.len(), 2);
    assert!((res[1] / res[0] - 2.0).abs() < 1e-12, "{res:?}");
    assert_eq!(
        with.full_res().transform().unwrap().affine(),
        rpc.tangent_affine()
    );

    // Affine-georeferenced: transforms unchanged, RPC recorded.
    let geo = parse_cog(
        &RawTiffBuilder::new(4, 4)
            .geo_4326(10.0, 50.0, 0.5)
            .pixels_bytes(vec![1u8; 16])
            .build(),
    )
    .unwrap();
    assert_eq!(geo.georef(), GeorefSource::Affine);
    let before = geo.full_res().transform().cloned();
    let geo = geo.with_rpc(rpc.clone()).unwrap();
    assert_eq!(geo.georef(), GeorefSource::Affine);
    assert_eq!(geo.full_res().transform().cloned(), before);
    assert_eq!(geo.rpc().valid(), Some(&rpc));
}

#[test]
fn with_rpc_rejects_a_singular_overview_without_partial_update() {
    let mut v = [0.0f64; 92];
    v[2] = 32.0;
    v[3] = 32.0;
    v[4] = 37.75;
    v[5] = -122.25;
    v[6] = 100.0;
    v[7] = 32.0;
    v[8] = 32.0;
    // Anisotropic base scales (condition number ~1e9): base affine is invertible, while extreme
    // anisotropic overview scaling pushes the normalized determinant below the singularity cutoff.
    v[9] = 1e-3;
    v[10] = 1e6;
    v[11] = 100.0;
    v[12 + 2] = -1.0;
    v[32] = 1.0;
    v[52 + 1] = 1.0;
    v[72] = 1.0;
    let rpc = crate::rpc::parse_rpc_tag_50844(&v, false).unwrap();

    let mut base = crate::fixture::IfdBuilder::new(1, 1)
        .pixel_to_crs(None)
        .build();
    base.width = u32::MAX;
    base.height = 1;
    let mut huge = base.clone();
    huge.width = 1;
    huge.height = u32::MAX;
    let index = crate::fixture::CogIndexBuilder::new(base)
        .overview(huge)
        .georef(GeorefSource::None)
        .build();
    let snapshot = index.clone();
    assert!(matches!(
        index.clone().with_rpc(rpc),
        Err(TiffError::InvalidRpc { reason }) if reason.contains("singular")
    ));
    // `with_rpc` consumed only the clone; the original is untouched by construction.
    assert_eq!(index, snapshot);
}

#[test]
fn scale_offset_and_band_metadata_come_from_gdal_metadata() {
    let xml = concat!(
        "<GDALMetadata>",
        "<Item name=\"SCALE\" role=\"scale\" sample=\"1\">0.5</Item>",
        "<Item name=\"OFFSET\" role=\"offset\" sample=\"1\">-3</Item>",
        "<Item name=\"DESCRIPTION\" role=\"description\" sample=\"0\">red</Item>",
        "<Item name=\"UNITS\" sample=\"2\">m</Item>",
        "</GDALMetadata>"
    );
    let buf = crate::fixture::RawTiffBuilder::new(4, 4)
        .bands(3)
        .photometric(2)
        .gdal_metadata(xml)
        .tiled(4, 4)
        .pixels_bytes(vec![0u8; 4 * 4 * 3])
        .build();
    let idx = parse_cog(&buf).unwrap();
    assert_eq!(idx.bands().len(), 3);
    let b0 = idx.band(0).unwrap();
    assert_eq!(
        (b0.scale(), b0.offset(), b0.description()),
        (1.0, 0.0, "red")
    );
    let b1 = idx.band(1).unwrap();
    assert_eq!((b1.scale(), b1.offset()), (0.5, -3.0));
    assert_eq!(
        idx.band(2).unwrap().metadata(),
        &[("UNITS".to_string(), "m".to_string())]
    );
    assert!(idx.band(3).is_none());
}

#[test]
fn duplicate_sub_ifds_tag_is_rejected() {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    for _ in 0..2 {
        buf.extend_from_slice(&TAG_SUB_IFDS.to_le_bytes());
        buf.extend_from_slice(&TYPE_LONG.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    for err in [
        parse_cog(&buf).unwrap_err(),
        gtg::parse_grids(&buf, ParseLimits::default()).unwrap_err(),
    ] {
        assert!(is_corrupt(&err, "duplicate TIFF tag in IFD"), "got {err:?}");
    }
}

#[test]
fn index_finalization_charges_per_band_bytes() {
    let xml =
        "<GDALMetadata><Item name=\"SCALE\" role=\"scale\" sample=\"0\">2</Item></GDALMetadata>";
    let buf = crate::fixture::RawTiffBuilder::new(4, 4)
        .bands(3)
        .photometric(2)
        .gdal_metadata(xml)
        .tiled(4, 4)
        .pixels_bytes(vec![0u8; 4 * 4 * 3])
        .build();
    let reader = Reader {
        backing: Backing::Contiguous(&buf),
        bo: ByteOrder::Little,
    };
    let (entries, _) =
        parse_ifd_entries(&reader, 8, false, ParseLimits::default().max_ifd_entries).unwrap();
    let need = 3 * core::mem::size_of::<Band>();
    let limits = ParseLimits::default();

    let mut exact = CogParseState::new(limits);
    parse_single_ifd(&reader, 8, &entries, &mut exact).unwrap();
    exact.total_meta_bytes = limits.max_metadata_bytes - need;
    exact.charge_index_finalization().expect("exact fit");

    let mut over = CogParseState::new(limits);
    parse_single_ifd(&reader, 8, &entries, &mut over).unwrap();
    over.total_meta_bytes = limits.max_metadata_bytes - need + 1;
    let err = over.charge_index_finalization().unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

fn parse_with_budget(file: &[u8], budget: usize) -> Result<CogIndex, TiffError> {
    parse_cog_with_limits(
        file,
        ParseLimits::default()
            .with_max_ifds(64)
            .with_max_metadata_bytes(budget),
    )
}

/// Smallest `max_metadata_bytes` under which `file` parses.
fn min_budget(file: &[u8]) -> usize {
    let (mut lo, mut hi) = (0usize, 1 << 20);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if parse_with_budget(file, mid).is_ok() {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

#[test]
fn synthesized_miniswhite_palette_counts_against_metadata_budget() {
    let build = |photometric| {
        crate::fixture::RawTiffBuilder::new(4, 4)
            .photometric(photometric)
            .pixels_bytes(vec![0u8; 16])
            .build()
    };
    // Identical files except that MinIsWhite synthesizes a 256-entry RGBA palette.
    assert_eq!(min_budget(&build(0)), min_budget(&build(1)) + 256 * 4);
}

#[test]
fn retained_gdal_metadata_items_count_against_metadata_budget() {
    let build = |xml: &str| {
        crate::fixture::RawTiffBuilder::new(4, 4)
            .pixels_bytes(vec![0u8; 16])
            .gdal_metadata(xml)
            .build()
    };
    let base = min_budget(&build("<GDALMetadata></GDALMetadata>"));
    let item = r#"<GDALMetadata><Item name="K" sample="0">VV</Item></GDALMetadata>"#;
    let with_item = min_budget(&build(item));
    // The tag array itself is charged to a separate budget, so the difference is the
    // retained pair: descriptor plus both owned strings.
    assert_eq!(
        with_item - base,
        core::mem::size_of::<(String, String)>() + 1 + 2
    );
    let err = parse_with_budget(&build(item), with_item - 1).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn parse_cog_exposes_raw_tiepoints_and_gcp_poly_coefficients() {
    // 7 GCPs (> 6 terms so quadratic fit has positive residual DoF) with quadratic warp:
    // x = col + 0.01 * col^2, y = -row - 0.01 * row^2.
    let pts: [[f64; 6]; 7] = [
        [0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [50.0, 0.0, 0.0, 75.0, 0.0, 0.0],
        [100.0, 0.0, 0.0, 200.0, 0.0, 0.0],
        [0.0, 50.0, 0.0, 0.0, -75.0, 0.0],
        [50.0, 50.0, 0.0, 75.0, -75.0, 0.0],
        [100.0, 50.0, 0.0, 200.0, -75.0, 0.0],
        [100.0, 100.0, 0.0, 200.0, -200.0, 0.0],
    ];
    let tiff = crate::fixture::RawTiffBuilder::new(100, 100)
        .gcps_4326(&pts)
        .tiled(100, 100)
        .pixels_bytes(vec![0u8; 100 * 100])
        .build();
    let idx = parse_cog(&tiff).unwrap();
    assert_eq!(idx.tiepoints().len(), 42);
    assert_eq!(idx.tiepoints().as_chunks::<6>().0, &pts);
    let tr = idx.full_res().transform().unwrap();
    let poly = tr.gcp_poly().expect("nonlinear GCP polynomial");
    assert_eq!(poly.order(), crate::PolyOrder::Quadratic);
    assert!(poly.col_normalization().1 > 0.0);
    assert!(poly.row_normalization().1 > 0.0);
    assert!(poly.x_normalization().1 > 0.0);
    assert!(poly.y_normalization().1 > 0.0);
    assert_eq!(&poly.forward_x_coeffs()[6..], &[0.0; 4]);
    assert_eq!(&poly.forward_y_coeffs()[6..], &[0.0; 4]);
    assert_eq!(&poly.inverse_col_coeffs()[6..], &[0.0; 4]);
    assert_eq!(&poly.inverse_row_coeffs()[6..], &[0.0; 4]);

    let parts = idx.into_parts();
    assert_eq!(parts.tiepoints.len(), 42);
}

#[test]
fn retained_geo_citations_count_against_metadata_budget() {
    let span_len = 600usize;
    let mut ascii = vec![b'A'; span_len - 1];
    ascii.push(b'|');
    let geokeys: [u16; 12] = [
        1,
        1,
        0,
        2,
        GEOKEY_GT_CITATION,
        TAG_GEO_ASCII_PARAMS,
        span_len as u16,
        0,
        GEOKEY_PCS_CITATION,
        TAG_GEO_ASCII_PARAMS,
        span_len as u16,
        0,
    ];
    let geokey_bytes: Vec<u8> = geokeys.iter().flat_map(|v| v.to_le_bytes()).collect();
    let tiff = crate::fixture::RawTiffBuilder::new(4, 4)
        .pixels_bytes(vec![0u8; 16])
        .extra_tag(
            TAG_GEO_KEY_DIRECTORY,
            TYPE_SHORT,
            geokeys.len() as u32,
            geokey_bytes,
        )
        .extra_tag(TAG_GEO_ASCII_PARAMS, TYPE_ASCII, ascii.len() as u32, ascii)
        .build();

    // Two retained copies of the 599-byte citation (1198 bytes) exceed a 1000-byte budget even
    // though the source GeoAsciiParamsTag is only 600 bytes.
    let err = parse_with_budget(&tiff, 1000).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");

    let needed = min_budget(&tiff);
    assert!(needed >= 2 * (span_len - 1), "needed={needed}");
    let idx = parse_with_budget(&tiff, needed).unwrap();
    assert_eq!(
        idx.geo_keys().gt_citation.as_deref().map(str::len),
        Some(span_len - 1)
    );
    assert_eq!(
        idx.geo_keys().pcs_citation.as_deref().map(str::len),
        Some(span_len - 1)
    );
}

#[test]
fn explicit_colormap_counts_against_metadata_budget() {
    // Retained per-band metadata makes the retained budget dominate even though
    // the TIFF palette uses six bytes per entry and the decoded palette uses four.
    let image = || {
        crate::fixture::RawTiffBuilder::new(1, 1)
            .bands(16)
            .tiled(1, 1)
            .pixels_bytes(vec![0; 16])
    };
    let base = image().build();
    let with_cm = image().colormap(vec![0u16; 256 * 3]).build();

    let base_budget = min_budget(&base);
    let cm_budget = min_budget(&with_cm);
    assert_eq!(cm_budget, base_budget + 256 * 4);
    let err = parse_with_budget(&with_cm, cm_budget - 1).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn gcp_polynomials_on_overviews_count_against_metadata_budget() {
    let pts: [[f64; 6]; 7] = [
        [0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [50.0, 0.0, 0.0, 75.0, 0.0, 0.0],
        [100.0, 0.0, 0.0, 200.0, 0.0, 0.0],
        [0.0, 50.0, 0.0, 0.0, -75.0, 0.0],
        [50.0, 50.0, 0.0, 75.0, -75.0, 0.0],
        [100.0, 50.0, 0.0, 200.0, -75.0, 0.0],
        [100.0, 100.0, 0.0, 200.0, -200.0, 0.0],
    ];
    let one_ifd = crate::fixture::RawTiffBuilder::new(100, 100)
        .gcps_4326(&pts)
        .tiled(100, 100)
        .pixels_bytes(vec![0u8; 100 * 100])
        .build();
    let with_ovr = crate::fixture::RawTiffBuilder::new(100, 100)
        .gcps_4326(&pts)
        .tiled(100, 100)
        .pixels_bytes(vec![0u8; 100 * 100])
        .overview(
            crate::fixture::RawTiffBuilder::new(50, 50)
                .tiled(50, 50)
                .pixels_bytes(vec![0u8; 50 * 50]),
        )
        .build();

    let base_budget = min_budget(&one_ifd);
    let ovr_budget = min_budget(&with_ovr);
    // Adding one single-tile overview adds one tile plus one boxed GcpPoly.
    assert_eq!(
        ovr_budget - base_budget,
        TileTable::ENTRY_BYTES + core::mem::size_of::<crate::geo::GcpPoly>()
    );
    let err = parse_with_budget(&with_ovr, ovr_budget - 1).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn bigtiff_out_of_range_lerc_parameter_does_not_wrap_into_codec() {
    let build_bigtiff_lerc = |additional: u64| -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&43u16.to_le_bytes());
        buf.extend_from_slice(&8u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&16u64.to_le_bytes()); // first IFD offset

        let num_entries: u64 = 9;
        let ifd_size = 8 + num_entries * 20 + 8;
        let lerc_params_offset = 16 + ifd_size;
        let data_offset = lerc_params_offset + 16;

        buf.extend_from_slice(&num_entries.to_le_bytes());
        let mut push_entry = |tag: u16, ty: u16, count: u64, val: u64| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&ty.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        };
        push_entry(TAG_IMAGE_WIDTH, TYPE_LONG, 1, 2);
        push_entry(TAG_IMAGE_LENGTH, TYPE_LONG, 1, 2);
        push_entry(TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, 8);
        push_entry(TAG_COMPRESSION, TYPE_SHORT, 1, 34887); // LERC
        push_entry(TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1);
        push_entry(TAG_STRIP_OFFSETS, TYPE_LONG8, 1, data_offset);
        push_entry(TAG_ROWS_PER_STRIP, TYPE_LONG, 1, 2);
        push_entry(TAG_STRIP_BYTE_COUNTS, TYPE_LONG8, 1, 4);
        push_entry(TAG_LERC_PARAMETERS, TYPE_LONG8, 2, lerc_params_offset);
        buf.extend_from_slice(&0u64.to_le_bytes()); // next IFD = 0

        assert_eq!(buf.len() as u64, lerc_params_offset);
        buf.extend_from_slice(&4u64.to_le_bytes()); // LERC version
        buf.extend_from_slice(&additional.to_le_bytes());
        assert_eq!(buf.len() as u64, data_offset);
        buf.extend_from_slice(&[0u8; 4]);
        buf
    };

    // Valid selectors still map to LercDeflate and LercZstd.
    let deflate = parse_cog(&build_bigtiff_lerc(1)).unwrap();
    assert_eq!(
        deflate.full_res().layout().compression(),
        Compression::LercDeflate
    );
    let zstd = parse_cog(&build_bigtiff_lerc(2)).unwrap();
    assert_eq!(
        zstd.full_res().layout().compression(),
        Compression::LercZstd
    );

    // Out-of-range u64 values whose low 32 bits are 1 or 2 must NOT wrap into LercDeflate/Zstd.
    let wrapped_deflate = parse_cog(&build_bigtiff_lerc((1u64 << 32) | 1)).unwrap();
    assert_eq!(
        wrapped_deflate.full_res().layout().compression(),
        Compression::Lerc
    );
    let wrapped_zstd = parse_cog(&build_bigtiff_lerc((1u64 << 32) | 2)).unwrap();
    assert_eq!(
        wrapped_zstd.full_res().layout().compression(),
        Compression::Lerc
    );
}

#[test]
fn omitted_bits_per_sample_defaults_to_uint1_for_classic_and_bigtiff() {
    // Classic TIFF builder: `bps` = None (omitted), Some(Some(1)) (explicit 1), Some(None) (count=0).
    let build_classic = |bps: Option<Option<u16>>| {
        let mut entries: Vec<(u16, u16, u32, u32)> = vec![
            (TAG_IMAGE_WIDTH, TYPE_LONG, 1, 8),
            (TAG_IMAGE_LENGTH, TYPE_LONG, 1, 8),
        ];
        if let Some(opt_val) = bps {
            match opt_val {
                Some(v) => entries.push((TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, u32::from(v))),
                None => entries.push((TAG_BITS_PER_SAMPLE, TYPE_SHORT, 0, 0)),
            }
        }
        entries.extend_from_slice(&[
            (TAG_COMPRESSION, TYPE_SHORT, 1, 1),
            (TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1),
            (TAG_STRIP_OFFSETS, TYPE_LONG, 1, 0), // patched below
            (TAG_SAMPLES_PER_PIXEL, TYPE_SHORT, 1, 1),
            (TAG_ROWS_PER_STRIP, TYPE_LONG, 1, 8),
            (TAG_STRIP_BYTE_COUNTS, TYPE_LONG, 1, 8),
        ]);
        let data_offset = 8 + 2 + (entries.len() as u32) * 12 + 4;
        for e in &mut entries {
            if e.0 == TAG_STRIP_OFFSETS {
                e.3 = data_offset;
            }
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, typ, count, val) in entries {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&typ.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }
        buf.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(buf.len() as u32, data_offset);
        buf.extend_from_slice(&[0u8; 8]);
        buf
    };

    let build_bigtiff = |bps: Option<Option<u16>>| {
        let mut entries: Vec<(u16, u16, u64, u64)> = vec![
            (TAG_IMAGE_WIDTH, TYPE_LONG, 1, 8),
            (TAG_IMAGE_LENGTH, TYPE_LONG, 1, 8),
        ];
        if let Some(opt_val) = bps {
            match opt_val {
                Some(v) => entries.push((TAG_BITS_PER_SAMPLE, TYPE_SHORT, 1, u64::from(v))),
                None => entries.push((TAG_BITS_PER_SAMPLE, TYPE_SHORT, 0, 0)),
            }
        }
        entries.extend_from_slice(&[
            (TAG_COMPRESSION, TYPE_SHORT, 1, 1),
            (TAG_PHOTOMETRIC, TYPE_SHORT, 1, 1),
            (TAG_STRIP_OFFSETS, TYPE_LONG8, 1, 0), // patched below
            (TAG_SAMPLES_PER_PIXEL, TYPE_SHORT, 1, 1),
            (TAG_ROWS_PER_STRIP, TYPE_LONG, 1, 8),
            (TAG_STRIP_BYTE_COUNTS, TYPE_LONG8, 1, 8),
        ]);
        let data_offset = 16 + 8 + (entries.len() as u64) * 20 + 8;
        for e in &mut entries {
            if e.0 == TAG_STRIP_OFFSETS {
                e.3 = data_offset;
            }
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&43u16.to_le_bytes());
        buf.extend_from_slice(&8u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&16u64.to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        for (tag, typ, count, val) in entries {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&typ.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }
        buf.extend_from_slice(&0u64.to_le_bytes());
        assert_eq!(buf.len() as u64, data_offset);
        buf.extend_from_slice(&[0u8; 8]);
        buf
    };

    let classic_omitted = parse_cog(&build_classic(None)).unwrap();
    let classic_explicit = parse_cog(&build_classic(Some(Some(1)))).unwrap();
    assert_eq!(
        classic_omitted.full_res().layout().sample_type(),
        SampleType::Uint1
    );
    assert_eq!(
        classic_omitted.full_res().layout(),
        classic_explicit.full_res().layout()
    );

    let big_omitted = parse_cog(&build_bigtiff(None)).unwrap();
    let big_explicit = parse_cog(&build_bigtiff(Some(Some(1)))).unwrap();
    assert_eq!(
        big_omitted.full_res().layout().sample_type(),
        SampleType::Uint1
    );
    assert_eq!(
        big_omitted.full_res().layout(),
        big_explicit.full_res().layout()
    );

    // Explicitly empty BitsPerSample tag (count=0) must still be rejected.
    for empty_bytes in [build_classic(Some(None)), build_bigtiff(Some(None))] {
        assert!(matches!(
            parse_cog(&empty_bytes),
            Err(TiffError::Unsupported(Unsupported::SampleFormat {
                format: 1,
                bits: 0,
            }))
        ));
    }
}

#[test]
fn parse_geo_keys_validates_directory_length_and_scalar_counts() {
    // Empty or short header must be rejected rather than returning default GeoKeys.
    for short in [&[][..], &[1, 1, 0][..]] {
        assert!(matches!(
            parse_geo_keys(short, &[], None),
            Err(TiffError::Corrupt {
                tag: Some(TAG_GEO_KEY_DIRECTORY),
                ..
            })
        ));
    }

    // Valid empty directory (num_keys == 0).
    assert_eq!(
        parse_geo_keys(&[1, 1, 0, 0], &[], None).unwrap(),
        GeoKeys::default()
    );

    // Truncated directory declaring 2 keys with only 1 present must fail instead of returning
    // partially populated GeoKeys.
    let truncated: [u16; 8] = [1, 1, 0, 2, GEOKEY_GT_RASTER_TYPE, 0, 1, 2];
    assert!(matches!(
        parse_geo_keys(&truncated, &[], None),
        Err(TiffError::Corrupt {
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ..
        })
    ));

    // Inline SHORT keys require tiff_tag_loc == 0 and count == 1.
    for bad_short in [
        [1, 1, 0, 1, GEOKEY_GT_RASTER_TYPE, 0, 0, 2],
        [1, 1, 0, 1, GEOKEY_GT_RASTER_TYPE, 0, 2, 2],
        [
            1,
            1,
            0,
            1,
            GEOKEY_PROJECTED_CS_TYPE,
            TAG_GEO_DOUBLE_PARAMS,
            1,
            0,
        ],
    ] {
        assert!(matches!(
            parse_geo_keys(&bad_short, &[3857.0], None),
            Err(TiffError::Corrupt {
                tag: Some(TAG_GEO_KEY_DIRECTORY),
                ..
            })
        ));
    }

    // Scalar DOUBLE keys require tiff_tag_loc == TAG_GEO_DOUBLE_PARAMS, count == 1, and in-bounds offset.
    for bad_double in [
        [
            1,
            1,
            0,
            1,
            GEOKEY_GEOG_SEMI_MAJOR_AXIS,
            TAG_GEO_DOUBLE_PARAMS,
            0,
            0,
        ],
        [
            1,
            1,
            0,
            1,
            GEOKEY_GEOG_SEMI_MAJOR_AXIS,
            TAG_GEO_DOUBLE_PARAMS,
            2,
            0,
        ],
        [1, 1, 0, 1, GEOKEY_GEOG_SEMI_MAJOR_AXIS, 0, 1, 0],
    ] {
        assert!(matches!(
            parse_geo_keys(&bad_double, &[6_378_137.0, 6_356_752.314], None),
            Err(TiffError::Corrupt {
                tag: Some(TAG_GEO_KEY_DIRECTORY),
                ..
            })
        ));
    }
    let oob_double = [
        1,
        1,
        0,
        1,
        GEOKEY_GEOG_SEMI_MAJOR_AXIS,
        TAG_GEO_DOUBLE_PARAMS,
        1,
        2,
    ];
    assert!(matches!(
        parse_geo_keys(&oob_double, &[6_378_137.0], None),
        Err(TiffError::Corrupt {
            tag: Some(TAG_GEO_DOUBLE_PARAMS),
            ..
        })
    ));

    // ASCII keys require tiff_tag_loc == TAG_GEO_ASCII_PARAMS, present tag, and in-bounds slice.
    let bad_ascii_loc = [1, 1, 0, 1, GEOKEY_GT_CITATION, 0, 1, 0];
    assert!(matches!(
        parse_geo_keys(&bad_ascii_loc, &[], Some(b"WGS84|")),
        Err(TiffError::Corrupt {
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ..
        })
    ));
    let missing_ascii = [1, 1, 0, 1, GEOKEY_GT_CITATION, TAG_GEO_ASCII_PARAMS, 5, 0];
    assert!(matches!(
        parse_geo_keys(&missing_ascii, &[], None),
        Err(TiffError::Corrupt {
            tag: Some(TAG_GEO_ASCII_PARAMS),
            ..
        })
    ));
    let oob_ascii = [1, 1, 0, 1, GEOKEY_PCS_CITATION, TAG_GEO_ASCII_PARAMS, 10, 0];
    assert!(matches!(
        parse_geo_keys(&oob_ascii, &[], Some(b"WGS84|")),
        Err(TiffError::Corrupt {
            tag: Some(TAG_GEO_ASCII_PARAMS),
            ..
        })
    ));

    // Unknown GeoKeys (e.g. GeogTOWGS84GeoKey array with count = 7) remain ignored.
    let unknown_array: [u16; 12] = [
        1,
        1,
        0,
        2,
        2062,
        TAG_GEO_DOUBLE_PARAMS,
        7,
        0,
        GEOKEY_GEOGRAPHIC_TYPE,
        0,
        1,
        4326,
    ];
    let gk = parse_geo_keys(&unknown_array, &[0.0; 7], None).unwrap();
    assert_eq!(gk.geographic_type, Some(4326));
}

#[test]
fn tile_table_rejects_capacity_above_isize_max_bytes() {
    let count = isize::MAX as u64 / TileTable::ENTRY_BYTES as u64 + 1;
    let err = TileTable::try_from_fn(count, |_| unreachable!()).unwrap_err();
    assert!(is_limit(&err, "max_tile_entries"));
}

#[test]
fn geo_key_short_rejects_offsets_into_header_and_entries() {
    // Offset 3 would interpret the key count as PixelIsPoint.
    for offset in [3, 7, 11] {
        let keys = [1, 1, 1, 2, 1024, 0, 1, 2, 1025, 34735, 1, offset];
        assert!(matches!(
            parse_geo_keys(&keys, &[], None),
            Err(TiffError::Corrupt {
                tag: Some(TAG_GEO_KEY_DIRECTORY),
                ..
            })
        ));
    }
}

#[test]
fn geo_key_short_accepts_spec_legal_geokeydirectory_location() {
    // GeoTIFF allows a SHORT GeoKey to store its value in GeoKeyDirectoryTag (34735)
    // indexed by val_or_offset. Here offset 8 holds EPSG:32610.
    let raw_keys: [u16; 9] = [1, 1, 0, 1, 3072, TAG_GEO_KEY_DIRECTORY, 1, 8, 32610];
    let gk = parse_geo_keys(&raw_keys, &[], None).unwrap();
    assert_eq!(gk.projected_cs_type, Some(32610));

    // Out-of-bounds offset in GeoKeyDirectoryTag must still be rejected.
    let oob_keys: [u16; 8] = [1, 1, 0, 1, 3072, TAG_GEO_KEY_DIRECTORY, 1, 8];
    assert!(parse_geo_keys(&oob_keys, &[], None).is_err());
}

#[test]
fn retained_gdal_nodata_counts_against_metadata_budget() {
    let build = |nodata: Option<&str>| {
        let mut b = crate::fixture::RawTiffBuilder::new(4, 4)
            .bands(4)
            .bps(8)
            .pixels_bytes(vec![0u8; 64]);
        if let Some(nd) = nodata {
            b = b.nodata(nd);
        }
        b.build()
    };
    let base = min_budget(&build(None));
    let long_nodata = format!("-9999.{}", "0".repeat(94));
    assert_eq!(long_nodata.len(), 100);
    let with_nd = min_budget(&build(Some(&long_nodata)));
    assert_eq!(
        with_nd - base,
        long_nodata.len(),
        "retained GDAL_NODATA string length must be charged to max_metadata_bytes"
    );
    let err = parse_with_budget(&build(Some(&long_nodata)), with_nd - 1).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn mask_ifd_lerc_refinement_and_validation() {
    use crate::fixture::RawTiffBuilder;

    let main = || {
        RawTiffBuilder::new(4, 4)
            .tiled(4, 4)
            .pixels_bytes(vec![0u8; 16])
    };

    // LERC + Deflate on an internal mask IFD.
    let mut lerc_deflate_bytes = Vec::with_capacity(8);
    lerc_deflate_bytes.extend_from_slice(&4u32.to_le_bytes());
    lerc_deflate_bytes.extend_from_slice(&1u32.to_le_bytes());
    let mask_deflate = RawTiffBuilder::new(4, 4)
        .new_subfile_type(4)
        .tiled(4, 4)
        .compression(34887)
        .extra_tag(TAG_LERC_PARAMETERS, TYPE_LONG, 2, lerc_deflate_bytes)
        .pixels_bytes(vec![0u8; 16]);
    let idx = parse_cog(&main().page(mask_deflate).build()).unwrap();
    assert_eq!(
        idx.full_res().mask().unwrap().layout().compression(),
        Compression::LercDeflate
    );

    // Mask IFD with width == 0 must be rejected as corrupt.
    let zero_mask = RawTiffBuilder::new(0, 4)
        .new_subfile_type(4)
        .tiled(4, 4)
        .pixels_bytes(vec![0u8; 16]);
    let err = parse_cog(&main().page(zero_mask).build()).unwrap_err();
    assert!(
        matches!(err, TiffError::Corrupt { .. }),
        "expected Corrupt for 0-width mask IFD, got {err:?}"
    );

    // Mask IFD with signed SampleFormat = 2 (Int8) is ignored rather than accepted as Uint8.
    let signed_mask = RawTiffBuilder::new(4, 4)
        .new_subfile_type(4)
        .tiled(4, 4)
        .sample_format(2)
        .pixels_bytes(vec![0u8; 16]);
    let idx = parse_cog(&main().page(signed_mask).build()).unwrap();
    assert!(
        idx.full_res().mask().is_none(),
        "signed Int8 mask IFD must not be accepted as Uint8 mask"
    );

    // Mask IFD with heterogeneous BitsPerSample is rejected.
    let hetero_raw = RawIfdTags {
        width: 4,
        height: 4,
        samples_per_pixel: 1,
        bits_per_sample: Some(vec![1, 8]),
        ..RawIfdTags::default()
    };
    let err = validate_common_ifd(&hetero_raw, IfdPurpose::Mask)
        .err()
        .expect("heterogeneous BitsPerSample mask must be rejected");
    assert!(
        matches!(err, TiffError::Unsupported(Unsupported::HeterogeneousBands)),
        "expected HeterogeneousBands for mask IFD, got {err:?}"
    );
}

#[test]
fn ycbcr_subsampling_non_short_gated_on_non_jpeg_ycbcr() {
    use crate::fixture::RawTiffBuilder;

    let mut sub_2_2 = Vec::with_capacity(8);
    sub_2_2.extend_from_slice(&2u32.to_le_bytes());
    sub_2_2.extend_from_slice(&2u32.to_le_bytes());
    // JPEG-compressed YCbCr IFD carrying non-SHORT YCbCrSubSampling (LONG[2]) must succeed.
    let jpeg_ycbcr = RawTiffBuilder::new(4, 4)
        .bands(3)
        .bps(8)
        .photometric(6)
        .compression(7) // JPEG
        .tiled(4, 4)
        .extra_tag(TAG_YCBCR_SUBSAMPLING, TYPE_LONG, 2, sub_2_2)
        .pixels_bytes(vec![0u8; 48])
        .build();
    parse_cog(&jpeg_ycbcr).expect("JPEG YCbCr IFD must ignore non-SHORT YCbCrSubSampling");

    let mut sub_1_1 = Vec::with_capacity(8);
    sub_1_1.extend_from_slice(&1u32.to_le_bytes());
    sub_1_1.extend_from_slice(&1u32.to_le_bytes());
    // Non-JPEG YCbCr IFD carrying non-SHORT YCbCrSubSampling (LONG[2]) must be rejected as Unsupported::YCbCr.
    let raw_ycbcr = RawTiffBuilder::new(4, 4)
        .bands(3)
        .bps(8)
        .photometric(6)
        .compression(1) // None
        .tiled(4, 4)
        .extra_tag(TAG_YCBCR_SUBSAMPLING, TYPE_LONG, 2, sub_1_1)
        .pixels_bytes(vec![0u8; 48])
        .build();
    let err = parse_cog(&raw_ycbcr).unwrap_err();
    assert!(
        matches!(err, TiffError::Unsupported(Unsupported::YCbCr { .. })),
        "expected Unsupported::YCbCr for non-JPEG YCbCr with non-SHORT YCbCrSubSampling, got {err:?}"
    );
}

#[test]
fn overlapping_ifds_hit_cumulative_entry_cap_quickly() {
    // A valid IFD 0 chains into a run of IFDs that each claim 65,535 entries yet start only
    // 16 bytes after the previous one: a small file whose naive parse work is
    // IFDs * 65,535 entries. IFD 1 pushes the running total past the cap before its tags are
    // decoded.
    const ENTRIES: usize = 65_535;
    const STRIDE: usize = 16;
    const N_IFDS: usize = 64;
    let mut buf = build_minimal_tiff_with_tags(1, None);
    let ifd0 = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
    let n0 = u16::from_le_bytes(buf[ifd0..ifd0 + 2].try_into().unwrap()) as usize;
    let next0 = ifd0 + 2 + 12 * n0;
    let base = buf.len().next_multiple_of(4);
    buf.resize(base + STRIDE * N_IFDS + 2 + 12 * ENTRIES + 4, 0);
    buf[next0..next0 + 4].copy_from_slice(&(base as u32).to_le_bytes());
    for k in 0..N_IFDS {
        let off = base + STRIDE * k;
        buf[off..off + 2].copy_from_slice(&(ENTRIES as u16).to_le_bytes());
        let next_pos = off + 2 + 12 * ENTRIES;
        buf[next_pos..next_pos + 4].copy_from_slice(&((off + STRIDE) as u32).to_le_bytes());
    }
    assert!(buf.len() < 1 << 20, "hostile file stays under 1 MiB");

    let start = std::time::Instant::now();
    let mut limits = ParseLimits::default();
    #[allow(clippy::field_reassign_with_default)]
    {
        limits.max_total_ifd_entries = ENTRIES as u64;
    }
    let err = parse_cog_with_limits(&buf, limits).unwrap_err();
    assert!(is_limit(&err, "max_total_ifd_entries"), "got {err:?}");
    assert_eq!(err.kind(), crate::ErrorKind::LimitExceeded);
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn owned_tables_preserve_planar_order_and_mask_without_copying() {
    use crate::{TileTableSummary, fixture::RawTiffBuilder};
    let mask = RawTiffBuilder::new(2, 1)
        .new_subfile_type(4)
        .tiled(2, 1)
        .pixels_bytes(vec![1, 1]);
    let bytes = RawTiffBuilder::new(2, 1)
        .bands(2)
        .planar(2)
        .tiled(1, 1)
        .tiles_bytes(vec![vec![1], vec![], vec![2; 3], vec![3; 4]])
        .page(mask)
        .build();
    let ifd = parse_cog(&bytes).unwrap().into_parts().full_res;
    let table = ifd.tile_table();
    assert_eq!(table.len(), 4);
    let start = table.offsets()[0];
    assert!(start > 0);
    assert_eq!(table.offsets(), &[start, 0, start + 1, start + 4]);
    assert_eq!(table.byte_counts(), &[1, 0, 3, 4]);
    assert_eq!(
        table.summary(),
        TileTableSummary {
            min_data_offset: Some(start),
            max_data_offset: Some(start + 4),
            max_data_end: start + 8,
            all_present: false,
        }
    );
    for (i, loc) in ifd.tiles().enumerate() {
        let expected = if table.byte_counts()[i] == 0 {
            TileLocation::Sparse
        } else {
            data(table.offsets()[i], u64::from(table.byte_counts()[i]))
        };
        assert_eq!(loc.bytes, expected.byte_range());
        assert_eq!(ifd.tile(i as u32 % 2, 0, i as u16 / 2).unwrap(), expected);
    }
    let pointers = |t: &TileTable| (t.offsets().as_ptr(), t.byte_counts().as_ptr());
    let image_ptrs = pointers(table);
    let mask = ifd.mask().unwrap();
    let mask_ptrs = pointers(mask.tile_table());
    let offset = mask.tile_table().offsets()[0];
    assert_eq!(
        mask.tile_table().summary(),
        TileTableSummary {
            min_data_offset: Some(offset),
            max_data_offset: Some(offset),
            max_data_end: offset + 2,
            all_present: true,
        }
    );
    assert_eq!(mask.tile(0, 0).unwrap(), data(offset, 2));
    assert!(mask.tiles().eq([crate::Tile {
        tx: 0,
        ty: 0,
        plane: 0,
        bytes: data(offset, 2).byte_range()
    }]));
    let parts = ifd.into_full_parts();
    let mask_parts = parts.mask.unwrap().into_full_parts();
    for (table, ptrs) in [
        (parts.tile_table, image_ptrs),
        (mask_parts.tile_table, mask_ptrs),
    ] {
        let (offsets, counts) = table.into_arrays();
        assert_eq!((offsets.as_ptr(), counts.as_ptr()), ptrs);
    }
}

#[test]
fn fill_order_defaults_to_and_accepts_msb_first() {
    for tag in [None, Some(1u16)] {
        let mut builder = crate::fixture::RawTiffBuilder::new(16, 16)
            .tiled(16, 16)
            .pixels_bytes(vec![0; 256]);
        if let Some(value) = tag {
            builder =
                builder.extra_tag(TAG_FILL_ORDER, TYPE_SHORT, 1, value.to_le_bytes().to_vec());
        }
        let index = parse_cog(&builder.build()).unwrap();
        assert_eq!(index.full_res().fill_order(), 1);
        assert_eq!(index.into_parts().full_res.into_full_parts().fill_order, 1);
    }
}

#[test]
fn malformed_fill_order_is_corrupt() {
    for (ty, count, bytes) in [
        (TYPE_SHORT, 1, vec![0, 0]),
        (TYPE_SHORT, 1, vec![3, 0]),
        (TYPE_LONG, 1, vec![1, 0, 0, 0]),
        (TYPE_SHORT, 0, vec![]),
        (TYPE_SHORT, 2, vec![1, 0, 2, 0]),
    ] {
        let bytes = crate::fixture::RawTiffBuilder::new(1, 1)
            .extra_tag(TAG_FILL_ORDER, ty, count, bytes)
            .pixels_u8(&[1])
            .build();
        assert!(matches!(
            parse_cog(&bytes),
            Err(TiffError::Corrupt {
                tag: Some(TAG_FILL_ORDER),
                ifd_offset: Some(8),
                ..
            })
        ));
    }
}

#[test]
fn oversized_blocks_are_bounded_by_unpacked_bytes() {
    use crate::fixture::RawTiffBuilder;

    for (w, h, count) in [(1 << 31, 16, 4), (16, 1 << 31, 4), (65_536, 65_536, 1)] {
        let file = RawTiffBuilder::new(64, 64)
            .tiled(w, h)
            .tiles_bytes(vec![vec![0]; count])
            .build();
        assert!(is_limit(&parse_cog(&file).unwrap_err(), "max_block_bytes"));
    }

    // Two 16-bit bands require 2 GiB together, but only 1 GiB per planar block.
    let file = |planar, count| {
        RawTiffBuilder::new(64, 64)
            .bands(2)
            .bps(16)
            .planar(planar)
            .tiled(32_768, 16_384)
            .tiles_bytes(vec![vec![0]; count])
            .build()
    };
    assert!(is_limit(
        &parse_cog(&file(1, 1)).unwrap_err(),
        "max_block_bytes"
    ));
    parse_cog(&file(2, 2)).unwrap();

    let huge = RawTiffBuilder::new(64, 64)
        .bps(16)
        .tiled(u32::MAX, u32::MAX)
        .pixels_u8(&[0])
        .build();
    assert!(matches!(
        parse_cog(&huge),
        Err(TiffError::LimitExceeded {
            limit: "max_block_bytes",
            actual: u64::MAX,
            ..
        })
    ));
}

#[test]
fn tiles_keep_padding_and_whole_image_strips_can_exceed_tile_limit() {
    use crate::fixture::RawTiffBuilder;

    for (w, h) in [
        (16, 16),
        (256, 256),
        (512, 512),
        (1024, 1024),
        (4096, 4096),
        (65_536, 16),
    ] {
        let file = RawTiffBuilder::new(10, 10)
            .tiled(w, h)
            .pixels_u8(&[0])
            .build();
        assert_eq!(
            parse_cog(&file).unwrap().full_res().layout().block_size(),
            (w, h)
        );
    }
    let strip = |size| {
        RawTiffBuilder::new(size, size)
            .rows_per_strip(u32::MAX)
            .pixels_u8(&[0])
            .build()
    };
    for size in [64, 65_536] {
        assert_eq!(
            parse_cog(&strip(size))
                .unwrap()
                .full_res()
                .layout()
                .block_size(),
            (size, size)
        );
    }
}

#[test]
fn colorinterp_overrides_are_visible_without_changing_rgb_extra_samples() {
    for (extra, value) in [(2, "Undefined"), (0, "Alpha")] {
        let buf = crate::fixture::RawTiffBuilder::new(4, 4)
            .bands(4)
            .photometric(2)
            .extra_samples(extra)
            .gdal_metadata(format!(r#"<GDALMetadata><Item name="COLORINTERP" sample="3" role="colorinterp">{value}</Item></GDALMetadata>"#))
            .pixels_bytes(vec![0; 64])
            .build();
        let cog = parse_cog(&buf).unwrap();
        assert_eq!(cog.full_res().layout().extra_samples(), &[extra]);
        assert_eq!(cog.band(2).unwrap().color_interp(), None);
        assert_eq!(cog.band(3).unwrap().color_interp(), Some(value));
        assert!(cog.band(3).unwrap().metadata().is_empty());
        let band = &cog.into_parts().bands[3];
        assert_eq!(band.color_interp.as_deref(), Some(value));
    }
}
