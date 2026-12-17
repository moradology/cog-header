use super::*;
use crate::error::{ErrorKind, Unsupported};
use crate::fixture::{CogIndexBuilder, IfdBuilder};
use crate::geo::{Affine2D, GeoKeys};
use crate::index::CogIndex;
#[allow(unused_imports)]
use crate::prelude::*;

fn sample_ifd(
    planar_config: PlanarConfig,
    samples_per_pixel: u16,
    tile_offsets: Vec<u64>,
    tile_byte_counts: Vec<u32>,
) -> Ifd {
    IfdBuilder::new(512, 512)
        .tile_size(256, 256)
        .sample_type(SampleType::Float32)
        .bands(samples_per_pixel)
        .planar(planar_config)
        .compression(Compression::Deflate)
        .photometric(1)
        .offsets_and_counts(tile_offsets, tile_byte_counts)
        .build()
}

fn index_with_geo_keys(f: impl FnOnce(&mut GeoKeys)) -> CogIndex {
    let mut gk = GeoKeys::default();
    f(&mut gk);
    CogIndexBuilder::new(sample_ifd(PlanarConfig::Chunky, 1, vec![0; 4], vec![1; 4]))
        .geo_keys(gk)
        .build()
}

fn data(start: u64, len: u64) -> TileLocation {
    TileLocation::Data(ByteRange::from_offset_len(start, len).unwrap())
}

#[test]
fn cog_index_epsg_standard_and_user_defined() {
    let utm = index_with_geo_keys(|g| {
        g.model_type = Some(1);
        g.projected_cs_type = Some(32610);
    });
    assert_eq!(utm.epsg(), Some(32610));

    let wgs84 = index_with_geo_keys(|g| {
        g.model_type = Some(2);
        g.geographic_type = Some(4326);
    });
    assert_eq!(wgs84.epsg(), Some(4326));

    // User-defined projected CRS (32767) with base geographic datum (4326) must return None,
    // NOT Some(32767) and NOT Some(4326).
    let custom_proj = index_with_geo_keys(|g| {
        g.model_type = Some(1);
        g.projected_cs_type = Some(32767);
        g.geographic_type = Some(4326);
    });
    assert_eq!(custom_proj.epsg(), None);

    let custom_geog = index_with_geo_keys(|g| {
        g.model_type = Some(2);
        g.geographic_type = Some(32767);
    });
    assert_eq!(custom_geog.epsg(), None);

    // Projected model with omitted projected_cs_type must not fall back to geographic_type.
    let omitted_pcs = index_with_geo_keys(|g| {
        g.model_type = Some(1);
        g.geographic_type = Some(4326);
    });
    assert_eq!(omitted_pcs.epsg(), None);

    let zero_pcs = index_with_geo_keys(|g| g.projected_cs_type = Some(0));
    assert_eq!(zero_pcs.epsg(), None);
    assert_eq!(index_with_geo_keys(|_| {}).epsg(), None);

    let ellipsoidal = index_with_geo_keys(|g| {
        g.geographic_type = Some(4326);
        g.vertical_type = Some(4979);
    });
    assert_eq!(ellipsoidal.epsg(), Some(4979));

    // GeoTIFF 1.1 code-range boundaries: 1..=1023 reserved, 1024..=32766 EPSG,
    // 32767 user-defined, 32768..=65535 private-use.
    for rejected in [0u16, 1, 1023, 32767, 32768, 65535] {
        assert_eq!(
            index_with_geo_keys(|g| {
                g.projected_cs_type = Some(rejected);
                g.geographic_type = Some(4326);
            })
            .epsg(),
            None,
            "projected_cs_type={rejected} must not return an EPSG code or fall back"
        );
        assert_eq!(
            index_with_geo_keys(|g| g.geographic_type = Some(rejected)).epsg(),
            None,
            "geographic_type={rejected} must not return an EPSG code"
        );
    }
    for accepted in [1024u16, 32766] {
        assert_eq!(
            index_with_geo_keys(|g| g.projected_cs_type = Some(accepted)).epsg(),
            Some(accepted)
        );
        assert_eq!(
            index_with_geo_keys(|g| g.geographic_type = Some(accepted)).epsg(),
            Some(accepted)
        );
    }
}

#[test]
fn ifd_tile_distinguishes_data_sparse_and_out_of_range() {
    // 2x2 tile grid, chunky 3-band: tile (1, 0) is sparse (byte_count == 0).
    let chunky = sample_ifd(
        PlanarConfig::Chunky,
        3,
        vec![100, 0, 300, 500],
        vec![128, 0, 200, 256],
    );
    assert_eq!(chunky.tile_grid(), (2, 2));
    assert_eq!(chunky.tile(0, 0, 0).unwrap(), data(100, 128));
    assert_eq!(chunky.tile(0, 0, 2).unwrap(), data(100, 128));
    assert_eq!(chunky.tile(1, 0, 0).unwrap(), TileLocation::Sparse);
    assert_eq!(chunky.tile(1, 0, 0).unwrap().byte_range(), None);
    assert!(matches!(
        chunky.tile(2, 0, 0),
        Err(TiffError::TileOutOfRange {
            tx: 2,
            ty: 0,
            band: 0,
            ..
        })
    ));
    assert!(matches!(
        chunky.tile(0, 2, 0),
        Err(TiffError::TileOutOfRange { ty: 2, .. })
    ));
    assert!(matches!(
        chunky.tile(0, 0, 3),
        Err(TiffError::TileOutOfRange { band: 3, .. })
    ));

    // 2x2 tile grid, planar 2-band: band 1 tile (0, 0) is sparse, band 1 tile (1, 1) has data.
    let planar = sample_ifd(
        PlanarConfig::Planar,
        2,
        vec![10, 20, 30, 40, 0, 60, 70, 80],
        vec![11, 22, 33, 44, 0, 66, 77, 88],
    );
    assert_eq!(planar.tile(1, 0, 0).unwrap(), data(20, 22));
    assert_eq!(planar.tile(0, 0, 1).unwrap(), TileLocation::Sparse);
    assert_eq!(planar.tile(1, 1, 1).unwrap(), data(80, 88));
    let err = planar.tile(0, 0, 2).unwrap_err();
    assert!(matches!(
        err,
        TiffError::TileOutOfRange {
            band: 2,
            bands: 2,
            ..
        }
    ));
    assert_eq!(err.kind(), ErrorKind::OutOfBounds);
}

#[test]
fn tiff_error_kind_classifies_every_variant() {
    let cases: &[(TiffError, ErrorKind)] = &[
        (
            TiffError::Truncated {
                required: 128,
                available: 64,
            },
            ErrorKind::Incomplete,
        ),
        (
            TiffError::InvalidHeader { bytes: [0; 8] },
            ErrorKind::Corrupt,
        ),
        (TiffError::corrupt("IFD cycle"), ErrorKind::Corrupt),
        (
            TiffError::InvalidRpc {
                reason: "scale factor is zero",
            },
            ErrorKind::Corrupt,
        ),
        (
            Unsupported::SampleFormat {
                format: 9,
                bits: 32,
            }
            .into(),
            ErrorKind::Unsupported,
        ),
        (Unsupported::Predictor(99).into(), ErrorKind::Unsupported),
        (
            Unsupported::PredictorForSampleType {
                predictor: Predictor::FloatingPoint,
                sample_type: SampleType::Uint8,
            }
            .into(),
            ErrorKind::Unsupported,
        ),
        (
            Unsupported::YCbCr {
                reason: "chroma subsampling other than 1x1",
            }
            .into(),
            ErrorKind::Unsupported,
        ),
        (Unsupported::NotTiled.into(), ErrorKind::Unsupported),
        (Unsupported::TooFewGcps(2).into(), ErrorKind::Unsupported),
        (
            Unsupported::HeterogeneousBands.into(),
            ErrorKind::Unsupported,
        ),
        (TiffError::limit("max_ifds", 5, 4), ErrorKind::LimitExceeded),
        (
            TiffError::TileOutOfRange {
                tx: 4,
                ty: 0,
                band: 0,
                tiles_across: 4,
                tiles_down: 4,
                bands: 1,
            },
            ErrorKind::OutOfBounds,
        ),
    ];
    for (err, expected) in cases {
        assert_eq!(err.kind(), *expected, "unexpected kind for {err:?}");
    }
}

#[test]
fn error_display_includes_context_and_names() {
    let e = TiffError::corrupt("bad thing").in_ifd(Some(324), 8);
    assert_eq!(
        e.to_string(),
        "corrupt TIFF structure: bad thing (tag 324, IFD at offset 8)"
    );
    // Context set closer to the fault wins.
    assert_eq!(e.clone().in_ifd(Some(1), 99), e);
    assert_eq!(
        TiffError::corrupt("x").to_string(),
        "corrupt TIFF structure: x"
    );
    let e: TiffError = Unsupported::PredictorForSampleType {
        predictor: Predictor::FloatingPoint,
        sample_type: SampleType::Uint8,
    }
    .into();
    assert_eq!(
        e.to_string(),
        "unsupported: floating-point predictor for uint8 (8-bit unsigned integer) samples"
    );
    assert_eq!(Photometric::from_code(8).to_string(), "CIELab");
    assert_eq!(Photometric::from_code(7).to_string(), "photometric 7");
    assert_eq!(Photometric::from_code(7).tiff_code(), 7);
}

#[test]
fn compression_and_photometric_round_trip_codes() {
    for code in [
        1u16, 5, 7, 8, 32773, 34887, 50000, 50001, 50002, 9, 0, 65535,
    ] {
        assert_eq!(Compression::from_code(code).tiff_code(), code);
    }
    assert_eq!(Compression::from_code(32946), Compression::Deflate);
    assert_eq!(Compression::from_code(52546), Compression::Jxl);
    assert_eq!(Compression::from_code(34661), Compression::Other(34661));
    for code in [
        0u16, 1, 2, 3, 4, 5, 6, 8, 9, 10, 32803, 32844, 32845, 34892, 7, 999,
    ] {
        assert_eq!(Photometric::from_code(code).tiff_code(), code);
    }
}

#[test]
fn byte_range_invariants() {
    assert_eq!(ByteRange::from_start_end(5, 4), None);
    assert_eq!(ByteRange::from_offset_len(u64::MAX, 1), None);
    let r = ByteRange::from_start_end(10, 25).unwrap();
    assert_eq!(
        (r.start(), r.end(), r.len(), r.is_empty()),
        (10, 25, 15, false)
    );
    assert!(ByteRange::from_start_end(3, 3).unwrap().is_empty());
    assert_eq!(Range::from(r), 10..25);
    assert_eq!(r.to_string(), "[10..25)");
}

#[test]
fn tile_byte_range_overflow_is_an_error_not_a_panic() {
    assert!(matches!(
        TileTable::try_from_fn(1, |_| Ok((u64::MAX - 4, 16))),
        Err(TiffError::Corrupt {
            what: "tile byte range overflows u64",
            ..
        })
    ));
}

#[test]
fn huge_hand_built_grids_never_panic_or_wrap() {
    // Planar grid whose `band * (tiles_across * tiles_down)` overflows `usize` on both
    // 32-bit (wasm32) and 64-bit targets.
    let mut huge_planar = sample_ifd(PlanarConfig::Planar, u16::MAX, vec![10], vec![20]);
    huge_planar.tiles_across = u32::MAX;
    huge_planar.tiles_down = u32::MAX;
    assert!(matches!(
        huge_planar.tile(u32::MAX - 1, u32::MAX - 1, u16::MAX - 1),
        Err(TiffError::TileOutOfRange { .. })
    ));
    assert!(matches!(
        huge_planar.tile(0, 0, 2),
        Err(TiffError::TileOutOfRange { .. })
    ));

    // 65_536 x 65_536 planar grid (wasm32 usize overflow).
    let mut wasm_overflow_grid = sample_ifd(PlanarConfig::Planar, 2, vec![10], vec![20]);
    wasm_overflow_grid.tiles_across = 65_536;
    wasm_overflow_grid.tiles_down = 65_536;
    assert!(wasm_overflow_grid.tile(0, 0, 1).is_err());
}

#[test]
fn planar_index_is_band_major() {
    let ifd = sample_ifd(PlanarConfig::Planar, 2, (0..8).collect(), vec![4; 8]);
    // 512x512 with 256x256 tiles: 2x2 grid, 2 planes.
    assert_eq!(ifd.tile(1, 1, 1).unwrap(), data(7, 4));
    assert_eq!(ifd.tile(1, 0, 1).unwrap(), data(5, 4));
    assert_eq!(ifd.tile(0, 1, 0).unwrap(), data(2, 4));
}

#[test]
fn levels_is_exact_size_and_double_ended() {
    let full = sample_ifd(PlanarConfig::Chunky, 1, vec![0; 4], vec![1; 4]);
    let ov = IfdBuilder::new(256, 256).build();
    let one = CogIndexBuilder::new(full.clone()).build();
    assert_eq!(one.levels().len(), 1);
    assert!(one.overviews().is_empty());
    let two = CogIndexBuilder::new(full).overview(ov).build();
    let mut it = two.levels();
    assert_eq!(it.len(), 2);
    assert_eq!(it.next_back().map(Ifd::size), Some((256, 256)));
    assert_eq!(it.len(), 1);
    assert_eq!(it.next().map(Ifd::size), Some((512, 512)));
    assert_eq!(it.next(), None);
    assert!(core::ptr::eq(two.levels().next().unwrap(), two.full_res()));
}

#[test]
fn strip_block_height_is_short_only_for_the_last_strip() {
    let mut ifd = IfdBuilder::new(10, 10).tile_size(10, 4).build();
    ifd.layout.chunking = Chunking::Strips { rows_per_strip: 4 };
    assert_eq!(ifd.tile_grid(), (1, 3));
    assert_eq!(
        (0..4).map(|ty| ifd.block_height(ty)).collect::<Vec<_>>(),
        vec![4, 4, 2, 0]
    );
    assert_eq!(ifd.block_height(100), 0);
    ifd.layout.chunking = Chunking::Tiles;
    assert_eq!(ifd.block_height(2), 4);
    assert_eq!(ifd.block_height(3), 0);
}

#[test]
fn plane_count_and_consuming_accessors() {
    let chunky = sample_ifd(PlanarConfig::Chunky, 3, vec![10; 4], vec![20; 4]);
    assert_eq!(chunky.plane_count(), 1);
    let planar = sample_ifd(PlanarConfig::Planar, 3, vec![10; 12], vec![20; 12]);
    assert_eq!(planar.plane_count(), 3);

    let (layout, transform, mask) = chunky.into_parts();
    assert!(mask.is_none());
    let t = transform.unwrap();
    assert_eq!(t.affine(), Affine2D::IDENTITY);
    assert_eq!(t.inverse(), Affine2D::IDENTITY);
    let (extra, jt) = layout.into_buffers();
    assert!(extra.is_empty());
    assert!(jt.is_none());
}

#[test]
fn ifd_and_mask_tiles_iterators_match_indexed_lookup() {
    let chunky = sample_ifd(
        PlanarConfig::Chunky,
        3,
        vec![100, 0, 300, 500],
        vec![128, 0, 200, 256],
    );
    let got: Vec<_> = chunky
        .tiles()
        .map(|tile| {
            assert_eq!(tile.plane, 0);
            let loc = chunky.tile(tile.tx, tile.ty, tile.plane).unwrap();
            assert_eq!(tile.bytes, loc.byte_range());
            loc
        })
        .collect();
    assert_eq!(chunky.tiles().len(), 4);
    assert_eq!(
        got,
        vec![
            data(100, 128),
            TileLocation::Sparse,
            data(300, 200),
            data(500, 256),
        ]
    );
    assert_eq!(
        chunky.tiles().next_back(),
        Some(Tile {
            tx: 1,
            ty: 1,
            plane: 0,
            bytes: data(500, 256).byte_range()
        })
    );

    let planar = sample_ifd(
        PlanarConfig::Planar,
        2,
        vec![10, 20, 30, 40, 0, 60, 70, 80],
        vec![11, 22, 33, 44, 0, 66, 77, 88],
    );
    assert_eq!(planar.tiles().len(), 8);
    let mut expected = Vec::new();
    for band in 0..planar.plane_count() {
        for ty in 0..2 {
            for tx in 0..2 {
                expected.push(Tile {
                    tx,
                    ty,
                    plane: band,
                    bytes: planar.tile(tx, ty, band).unwrap().byte_range(),
                });
            }
        }
    }
    assert_eq!(planar.tiles().collect::<Vec<_>>(), expected);
}

#[test]
fn standard_conversions_defaults_and_display_impls() {
    assert_eq!(
        ByteRange::try_from(10..25).unwrap(),
        ByteRange::from_start_end(10, 25).unwrap()
    );
    assert!(ByteRange::try_from(Range { start: 25, end: 10 }).is_err());

    assert_eq!(Compression::from(8u16), Compression::Deflate);
    assert_eq!(u16::from(Compression::Deflate), 8);
    assert_eq!(Compression::Deflate.to_string(), "Deflate");
    assert_eq!(Compression::LercZstd.to_string(), "LERC+Zstd");
    assert_eq!(Compression::Other(42).to_string(), "compression 42");

    assert_eq!(Photometric::from(2u16), Photometric::Rgb);
    assert_eq!(u16::from(Photometric::Rgb), 2);

    assert_eq!(Predictor::try_from(3u16), Ok(Predictor::FloatingPoint));
    assert_eq!(u16::from(Predictor::FloatingPoint), 3);
    assert_eq!(Predictor::try_from(99u16), Err(Unsupported::Predictor(99)));

    assert_eq!(PlanarConfig::default(), PlanarConfig::Chunky);
    assert_eq!(PlanarConfig::Chunky.to_string(), "chunky");
    assert_eq!(PlanarConfig::Planar.to_string(), "planar");
    assert_eq!(ByteOrder::Little.to_string(), "little");
    assert_eq!(ByteOrder::Big.to_string(), "big");
    assert_eq!(TiffVariant::Classic.to_string(), "classic");
    assert_eq!(TiffVariant::Big.to_string(), "big");
    assert_eq!(Chunking::Tiles.to_string(), "tiles");
    assert_eq!(Chunking::Strips { rows_per_strip: 8 }.to_string(), "strips");
}

#[test]
fn sample_type_row_bytes_handles_sub_byte_and_packed_boundaries() {
    assert_eq!(SampleType::Uint1.row_bytes(usize::MAX, 8), Some(usize::MAX));
    assert_eq!(SampleType::Uint1.row_bytes(usize::MAX, 9), None);

    assert_eq!(SampleType::Uint4.row_bytes(usize::MAX, 2), Some(usize::MAX));
    assert_eq!(SampleType::Uint4.row_bytes(usize::MAX, 3), None);

    let max_u12_samples = (usize::MAX / 3) * 2;
    assert_eq!(
        SampleType::Uint12.row_bytes(max_u12_samples, 1),
        Some(usize::try_from((max_u12_samples as u128 * 3).div_ceil(2)).unwrap())
    );
    assert_eq!(SampleType::Uint12.row_bytes(usize::MAX, 1), None);

    assert_eq!(SampleType::Uint8.row_bytes(usize::MAX, 1), Some(usize::MAX));
    assert_eq!(SampleType::Uint8.row_bytes(usize::MAX, 2), None);
    assert_eq!(SampleType::Uint16.row_bytes(usize::MAX, 1), None);
    assert_eq!(SampleType::Uint12.row_bytes(0, usize::MAX), Some(0));
}

#[test]
fn tile_table_summary_handles_empty_sparse_and_unordered_ranges() {
    let table = |entries: &[(u64, u32)]| {
        TileTable::try_from_fn(entries.len() as u64, |i| Ok(entries[i])).unwrap()
    };
    let empty = table(&[]);
    assert!(empty.is_empty());
    assert_eq!(
        empty.summary(),
        TileTableSummary {
            min_data_offset: None,
            max_data_offset: None,
            max_data_end: 0,
            all_present: true,
        }
    );
    let sparse = table(&[(999, 0), (u64::MAX, 0)]);
    assert!(!sparse.is_empty());
    assert_eq!(sparse.offsets(), &[0, 0]);
    assert_eq!(
        sparse.summary(),
        TileTableSummary {
            all_present: false,
            ..empty.summary()
        }
    );

    let dense = table(&[(100, 5), (0, 10), (50, 100)]);
    assert_eq!(
        dense.summary(),
        TileTableSummary {
            min_data_offset: Some(0),
            max_data_offset: Some(100),
            max_data_end: 150,
            all_present: true,
        }
    );
}
