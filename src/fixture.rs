//! Synthetic TIFF fixtures for unit tests.

#[allow(unused_imports)]
use crate::prelude::*;

use crate::geo::{Affine2D, GeoKeys, PixelTransform};
use crate::index::{Band, CogIndex, GeorefSource, RpcState};
use crate::types::{
    BlockLayout, ByteOrder, Chunking, Compression, Ifd, Photometric, PlanarConfig, Predictor,
    SampleType, TiffVariant, TileTable,
};

/// Fluent builder for hand-made [`Ifd`] stubs (bypasses the parser's validation on purpose).
pub(crate) struct IfdBuilder {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    sample_type: SampleType,
    samples_per_pixel: u16,
    planar_config: PlanarConfig,
    compression: Compression,
    photometric: Option<u16>,
    pixel_to_crs: Option<Affine2D>,
    tiles: Option<Vec<(u64, u32)>>,
}

impl IfdBuilder {
    /// Start a single-tile `Uint8` chunky uncompressed IFD with an identity transform.
    #[must_use]
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            tile_width: width,
            tile_height: height,
            sample_type: SampleType::Uint8,
            samples_per_pixel: 1,
            planar_config: PlanarConfig::Chunky,
            compression: Compression::None,
            photometric: None,
            pixel_to_crs: Some(Affine2D::IDENTITY),
            tiles: None,
        }
    }

    #[must_use]
    pub(crate) fn tile_size(mut self, tw: u32, th: u32) -> Self {
        self.tile_width = tw;
        self.tile_height = th;
        self
    }
    #[must_use]
    pub(crate) fn sample_type(mut self, st: SampleType) -> Self {
        self.sample_type = st;
        self
    }
    #[must_use]
    pub(crate) fn bands(mut self, spp: u16) -> Self {
        self.samples_per_pixel = spp;
        self
    }
    #[must_use]
    pub(crate) fn planar(mut self, pc: PlanarConfig) -> Self {
        self.planar_config = pc;
        self
    }
    #[must_use]
    pub(crate) fn compression(mut self, c: Compression) -> Self {
        self.compression = c;
        self
    }
    #[must_use]
    pub(crate) fn photometric(mut self, p: u16) -> Self {
        self.photometric = Some(p);
        self
    }
    #[must_use]
    pub(crate) fn pixel_to_crs(mut self, affine: Option<Affine2D>) -> Self {
        self.pixel_to_crs = affine;
        self
    }
    /// Explicit `(offset, len)` block table.
    #[must_use]
    pub(crate) fn offsets_and_counts(mut self, offsets: Vec<u64>, counts: Vec<u32>) -> Self {
        self.tiles = Some(offsets.into_iter().zip(counts).collect());
        self
    }

    #[must_use]
    pub(crate) fn build(self) -> Ifd {
        let tw = self.tile_width.max(1);
        let th = self.tile_height.max(1);
        let tiles_across = self.width.div_ceil(tw);
        let tiles_down = self.height.div_ceil(th);
        let n_planes = match self.planar_config {
            PlanarConfig::Chunky => 1usize,
            PlanarConfig::Planar => usize::from(self.samples_per_pixel.max(1)),
        };
        let n_tiles = (tiles_across as usize) * (tiles_down as usize) * n_planes;
        let photometric =
            self.photometric
                .unwrap_or(if self.samples_per_pixel >= 3 { 2 } else { 1 });
        let entries = self.tiles.unwrap_or_else(|| vec![(0, 128); n_tiles]);
        let tiles = TileTable::try_from_fn(entries.len() as u64, |i| Ok(entries[i])).unwrap();
        Ifd {
            fill_order: 1,
            offset: 8,
            width: self.width,
            height: self.height,
            tiles_across,
            tiles_down,
            layout: BlockLayout {
                block_width: self.tile_width,
                block_height: self.tile_height,
                chunking: Chunking::Tiles,
                sample_type: self.sample_type,
                samples_per_pixel: self.samples_per_pixel,
                planar_config: self.planar_config,
                compression: self.compression,
                predictor: Predictor::None,
                byte_order: ByteOrder::Little,
                photometric: Photometric::from_code(photometric),
                extra_samples: Box::default(),
                jpeg_tables: None,
                ycbcr: None,
            },
            tiles,
            transform: self.pixel_to_crs.and_then(PixelTransform::from_affine),
            mask: None,
        }
    }
}

/// Fluent builder for hand-made [`CogIndex`] stubs.
#[derive(Debug, Clone)]
pub(crate) struct CogIndexBuilder {
    full_res: Ifd,
    overviews: Vec<Ifd>,
    geo_keys: GeoKeys,
    georef: GeorefSource,
}

impl CogIndexBuilder {
    /// Start from a full-resolution IFD (GeoKeys default to EPSG:3857).
    #[must_use]
    pub(crate) fn new(full_res: Ifd) -> Self {
        Self {
            full_res,
            overviews: Vec::new(),
            geo_keys: {
                let mut keys = GeoKeys::default();
                keys.model_type = Some(1);
                keys.projected_cs_type = Some(3857);
                keys
            },
            georef: GeorefSource::Affine,
        }
    }

    #[must_use]
    pub(crate) fn overview(mut self, ifd: Ifd) -> Self {
        self.overviews.push(ifd);
        self
    }
    #[must_use]
    pub(crate) fn geo_keys(mut self, geo_keys: GeoKeys) -> Self {
        self.geo_keys = geo_keys;
        self
    }
    #[must_use]
    pub(crate) fn georef(mut self, georef: GeorefSource) -> Self {
        self.georef = georef;
        self
    }

    #[must_use]
    pub(crate) fn build(self) -> CogIndex {
        let n_bands = usize::from(self.full_res.layout.samples_per_pixel);
        CogIndex {
            byte_order: ByteOrder::Little,
            variant: TiffVariant::Classic,
            full_res: self.full_res,
            overviews: self.overviews.into_boxed_slice(),
            georef: self.georef,
            rpc: RpcState::Absent,
            geo_keys: self.geo_keys,
            nodata: None,
            bands: vec![Band::default(); n_bands].into_boxed_slice(),
            color_map: None,
            tiepoints: Box::default(),
        }
    }
}

pub(crate) use crate::test_util::GeoTiffBuilder as RawTiffBuilder;
