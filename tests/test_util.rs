//! Exercise the downstream fixture API through both public parser paths.
#![cfg(feature = "test-util")]

use cog_header::{
    ByteOrder, Chunking, CogIndex, Compression, HeaderBuffer, Parse, PlanarConfig, Predictor,
    SampleType, TiffVariant, TileLocation, parse_cog, test_util::GeoTiffBuilder as Image,
};

fn round_trip(image: Image, check: impl Fn(&CogIndex, &[u8])) {
    for variant in [TiffVariant::Classic, TiffVariant::Big] {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let bytes = image.clone().variant(variant).byte_order(order).build();
            let index = parse_cog(&bytes).unwrap();
            assert_eq!((index.variant(), index.byte_order()), (variant, order));
            check(&index, &bytes);

            let mut buf = HeaderBuffer::with_file_len(bytes.len() as u64);
            buf.insert(0, &bytes[..8]).unwrap();
            for round in 0..32 {
                match buf.parse().unwrap() {
                    Parse::Complete(incremental) => {
                        assert_eq!(incremental, index);
                        break;
                    }
                    Parse::Incomplete(ranges) => {
                        assert!(round < 31 && !ranges.is_empty());
                        for r in ranges {
                            buf.insert_range(r, &bytes[r.start() as usize..r.end() as usize])
                                .unwrap();
                        }
                    }
                }
            }
        }
    }
}

fn payload(bytes: &[u8], location: TileLocation) -> &[u8] {
    let r = location.byte_range().unwrap();
    &bytes[r.start() as usize..r.end() as usize]
}

#[test]
fn tiled_pyramid_masks_sparse_and_georeferencing() {
    let level = |size: u32| {
        Image::new(size, size)
            .tiled(16, 16)
            .pixels_bytes(vec![size as u8; 256])
    };
    let mask = |size| {
        Image::new(size, size)
            .tiled(16, 16)
            .pixels_bytes(vec![0xaa; 32])
    };
    let root = Image::new(32, 32)
        .tiled(16, 16)
        .tiles_bytes(vec![vec![1; 256], vec![], vec![3; 256], vec![4; 256]])
        .geo_projected(3857, 100., 200., 2.)
        .mask(
            Image::new(32, 32)
                .tiled(16, 16)
                .tiles_bytes(vec![vec![0xff; 32]; 4]),
        )
        .overview(level(16).mask(mask(16)))
        .sub_ifd(level(8))
        .sub_ifd(level(4));
    round_trip(root, |index, bytes| {
        assert_eq!(index.epsg(), Some(3857));
        assert_eq!(index.geo_keys().raster_type, Some(1));
        let full = index.full_res();
        assert_eq!(full.layout().chunking(), Chunking::Tiles);
        assert_eq!(full.tile_grid(), (2, 2));
        assert_eq!(full.transform().unwrap().to_crs(3., 4.), (106., 192.));
        assert_eq!(full.tile(1, 0, 0).unwrap(), TileLocation::Sparse);
        assert_eq!(payload(bytes, full.tile(0, 1, 0).unwrap()), &[3; 256]);
        assert_eq!(
            payload(bytes, full.mask().unwrap().tile(1, 1).unwrap()),
            &[0xff; 32]
        );
        assert_eq!(index.overviews().len(), 3);
        for (ifd, size) in index.overviews().iter().zip([16, 8, 4]) {
            assert_eq!(ifd.size(), (size, size));
            assert_eq!(
                payload(bytes, ifd.tile(0, 0, 0).unwrap()),
                &[size as u8; 256]
            );
            assert_eq!(ifd.mask().is_some(), size == 16);
        }
        assert_eq!(
            payload(
                bytes,
                index.overviews()[0].mask().unwrap().tile(0, 0).unwrap()
            ),
            &[0xaa; 32]
        );
    });
}

#[test]
fn planar_strips_with_codec_tags_and_gdal_metadata() {
    let image = Image::new(3, 3)
        .rows_per_strip(2)
        .bands(2)
        .planar(2)
        .bps(16)
        .sample_format(2)
        .extra_samples(2)
        .compression(8)
        .predictor(2)
        .nodata("-99")
        .gdal_metadata(
            r#"<GDALMetadata><Item name="SCALE" sample="1" role="scale">2.5</Item></GDALMetadata>"#,
        )
        .tiles_bytes(vec![vec![1], vec![2, 3], vec![4, 5, 6], vec![]]);
    round_trip(image, |index, bytes| {
        let ifd = index.full_res();
        let l = ifd.layout();
        assert_eq!(l.chunking(), Chunking::Strips { rows_per_strip: 2 });
        assert_eq!(l.planar_config(), PlanarConfig::Planar);
        assert_eq!(l.sample_type(), SampleType::Int16);
        assert_eq!(l.compression(), Compression::Deflate);
        assert_eq!(l.predictor(), Predictor::HorizontalInt);
        assert_eq!(l.extra_samples(), &[2]);
        assert_eq!(index.nodata().unwrap().raw(), "-99");
        assert_eq!(index.band(1).unwrap().scale(), 2.5);
        assert_eq!(payload(bytes, ifd.tile(0, 1, 0).unwrap()), &[2, 3]);
        assert_eq!(payload(bytes, ifd.tile(0, 0, 1).unwrap()), &[4, 5, 6]);
        assert_eq!(ifd.tile(0, 1, 1).unwrap(), TileLocation::Sparse);
    });
}

#[test]
fn geographic_matrix_palette_and_inline_sub_ifd() {
    let image = Image::new(8, 2)
        .bps(1)
        .colormap(vec![65535, 0, 0, 65535, 0, 0])
        .geo_keys(&[(2048, 4326), (1025, 1), (1024, 2)])
        .transformation([
            2., 1., 0., 10., 0., -3., 0., 20., 0., 0., 1., 0., 0., 0., 0., 1.,
        ])
        .pixels_bytes(vec![0x55, 0xaa])
        .sub_ifd(
            Image::new(4, 1)
                .bps(1)
                .photometric(3)
                .pixels_bytes(vec![0x50]),
        );
    round_trip(image, |index, bytes| {
        assert_eq!(index.epsg(), Some(4326));
        assert_eq!(
            index.full_res().transform().unwrap().to_crs(2., 3.),
            (17., 11.)
        );
        assert_eq!(
            index.color_map().unwrap(),
            &[[255, 0, 0, 255], [0, 255, 0, 255]]
        );
        assert_eq!(
            payload(bytes, index.full_res().tile(0, 0, 0).unwrap()),
            &[0x55, 0xaa]
        );
        assert_eq!(index.overviews()[0].size(), (4, 1));
    });
}
