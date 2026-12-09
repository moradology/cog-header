//! Synthetic TIFF fixtures for unit tests (writer-free: raw little-endian IFD builders).

#[allow(unused_imports)]
use crate::prelude::*;

use crate::geo::Affine2D;
use crate::types::{
    BlockLayout, ByteOrder, CogIndex, Compression, GeoKeys, Georef, IfdMeta, PlanarConfig,
    Predictor, SampleType,
};

pub(crate) struct IfdMetaBuilder {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    sample_type: SampleType,
    samples_per_pixel: u16,
    planar_config: PlanarConfig,
    compression: Compression,
    predictor: Predictor,
    photometric: Option<u16>,
    extra_samples: Vec<u16>,
    is_stripped: bool,
    pixel_to_crs: Affine2D,
    tile_offsets: Option<Vec<u64>>,
    tile_byte_counts: Option<Vec<u32>>,
    default_tile_byte_count: u32,
}

impl IfdMetaBuilder {
    /// Start a single-tile `Uint8` Chunky uncompressed IFD stub with identity transform.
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
            predictor: Predictor::None,
            photometric: None,
            extra_samples: Vec::new(),
            is_stripped: false,
            pixel_to_crs: Affine2D {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 0.0,
                e: 1.0,
                f: 0.0,
            },
            tile_offsets: None,
            tile_byte_counts: None,
            default_tile_byte_count: 128,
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
    pub(crate) fn predictor(mut self, p: Predictor) -> Self {
        self.predictor = p;
        self
    }
    #[must_use]
    pub(crate) fn photometric(mut self, p: u16) -> Self {
        self.photometric = Some(p);
        self
    }
    #[must_use]
    pub(crate) fn extra_samples(mut self, es: Vec<u16>) -> Self {
        self.extra_samples = es;
        self
    }
    #[must_use]
    pub(crate) fn stripped(mut self, is_stripped: bool) -> Self {
        self.is_stripped = is_stripped;
        self
    }
    #[must_use]
    pub(crate) fn pixel_to_crs(mut self, affine: Affine2D) -> Self {
        self.pixel_to_crs = affine;
        self
    }
    #[must_use]
    pub(crate) fn offsets_and_counts(mut self, offsets: Vec<u64>, counts: Vec<u32>) -> Self {
        self.tile_offsets = Some(offsets);
        self.tile_byte_counts = Some(counts);
        self
    }
    #[must_use]
    pub(crate) fn default_tile_byte_count(mut self, len: u32) -> Self {
        self.default_tile_byte_count = len;
        self
    }

    /// Set `pixel_to_crs` from `[min_x, min_y, max_x, max_y]` (north-up, `e < 0`).
    #[must_use]
    pub(crate) fn bbox(mut self, bbox: [f64; 4]) -> Self {
        let rx = (bbox[2] - bbox[0]) / f64::from(self.width.max(1));
        let ry = (bbox[3] - bbox[1]) / f64::from(self.height.max(1));
        self.pixel_to_crs = Affine2D {
            a: rx,
            b: 0.0,
            c: bbox[0],
            d: 0.0,
            e: -ry,
            f: bbox[3],
        };
        self
    }

    #[must_use]
    pub(crate) fn build(self) -> IfdMeta {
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
        let crs_to_pixel = self.pixel_to_crs.invert().unwrap_or(self.pixel_to_crs);
        let tile_offsets = self
            .tile_offsets
            .unwrap_or_else(|| vec![0u64; n_tiles])
            .into_boxed_slice();
        let tile_byte_counts = self
            .tile_byte_counts
            .unwrap_or_else(|| vec![self.default_tile_byte_count; n_tiles])
            .into_boxed_slice();
        let layout = BlockLayout {
            tile_width: self.tile_width,
            tile_height: self.tile_height,
            sample_type: self.sample_type,
            samples_per_pixel: self.samples_per_pixel,
            planar_config: self.planar_config,
            compression: self.compression,
            predictor: self.predictor,
            byte_order: ByteOrder::Little,
            photometric,
            extra_samples: self.extra_samples.clone(),
            jpeg_tables: None,
            is_stripped: self.is_stripped,
            ycbcr: None,
        };
        IfdMeta {
            width: self.width,
            height: self.height,
            tile_width: self.tile_width,
            tile_height: self.tile_height,
            tiles_across,
            tiles_down,
            sample_type: self.sample_type,
            samples_per_pixel: self.samples_per_pixel,
            planar_config: self.planar_config,
            compression: self.compression,
            predictor: self.predictor,
            photometric,
            extra_samples: self.extra_samples,
            jpeg_tables: None,
            mask_ifd: None,
            is_stripped: self.is_stripped,
            layout,
            pixel_to_crs: self.pixel_to_crs,
            crs_to_pixel,
            gcp_poly: None,
            tile_offsets,
            tile_byte_counts,
        }
    }
}

/// Fluent builder for synthetic in-memory [`CogIndex`] test stubs.
#[derive(Debug, Clone)]
pub(crate) struct CogIndexBuilder {
    ifds: Vec<IfdMeta>,
    geo_keys: GeoKeys,
    georef: Georef,
    nodata: Option<f64>,
    scales: Option<Vec<f32>>,
    offsets: Option<Vec<f32>>,
}

impl CogIndexBuilder {
    /// Start a [`CogIndex`] stub containing a single IFD (defaulting to EPSG:3857).
    #[must_use]
    pub(crate) fn from_ifd(ifd: IfdMeta) -> Self {
        Self::from_ifds(vec![ifd])
    }

    /// Start a [`CogIndex`] stub from a list of IFDs (may be empty for GeoKeys-only tests).
    #[must_use]
    pub(crate) fn from_ifds(ifds: Vec<IfdMeta>) -> Self {
        Self {
            ifds,
            geo_keys: GeoKeys {
                model_type: Some(1),
                projected_cs_type: Some(3857),
                ..GeoKeys::default()
            },
            georef: Georef::Affine,
            nodata: None,
            scales: None,
            offsets: None,
        }
    }

    /// Populate `geo_keys` for either geographic (`4326`) or projected EPSG codes.
    #[must_use]
    pub(crate) fn epsg(mut self, epsg: u16) -> Self {
        self.geo_keys = if epsg == 4326 {
            GeoKeys {
                model_type: Some(2),
                geographic_type: Some(4326),
                ..GeoKeys::default()
            }
        } else {
            GeoKeys {
                model_type: Some(1),
                projected_cs_type: Some(epsg),
                ..GeoKeys::default()
            }
        };
        self
    }

    #[must_use]
    pub(crate) fn geo_keys(mut self, geo_keys: GeoKeys) -> Self {
        self.geo_keys = geo_keys;
        self
    }
    #[must_use]
    pub(crate) fn nodata(mut self, nodata: f64) -> Self {
        self.nodata = Some(nodata);
        self
    }
    #[must_use]
    pub(crate) fn scales_offsets(mut self, scales: Vec<f32>, offsets: Vec<f32>) -> Self {
        self.scales = Some(scales);
        self.offsets = Some(offsets);
        self
    }
    #[must_use]
    pub(crate) fn georeferenced(mut self, is_georeferenced: bool) -> Self {
        self.georef = if is_georeferenced {
            Georef::Affine
        } else {
            Georef::None {
                rpc_unusable: false,
            }
        };
        self
    }

    #[must_use]
    pub(crate) fn build(self) -> CogIndex {
        let n_bands = self
            .ifds
            .first()
            .map_or(1, |i| usize::from(i.samples_per_pixel.max(1)));
        let scales = self.scales.unwrap_or_else(|| vec![1.0; n_bands]);
        let offsets = self.offsets.unwrap_or_else(|| vec![0.0; n_bands]);
        let scales_f64 = scales.iter().map(|&v| f64::from(v)).collect();
        let offsets_f64 = offsets.iter().map(|&v| f64::from(v)).collect();
        let ifd_offsets = if self.ifds.is_empty() {
            vec![8]
        } else {
            (0..self.ifds.len()).map(|i| 8 + (i as u64) * 256).collect()
        };
        CogIndex {
            byte_order: ByteOrder::Little,
            is_bigtiff: false,
            georef: self.georef,
            rpc: None,
            main_ifd_offset: 8,
            ifd_offsets,
            nodata: self.nodata.map(|v| v as f32),
            nodata_f64: self.nodata,
            nodata_i64: None,
            nodata_u64: None,
            nodata_raw: None,
            scales,
            offsets,
            scales_f64,
            offsets_f64,
            band_metadata: vec![Vec::new(); n_bands],
            band_descriptions: vec![String::new(); n_bands],
            color_map: None,
            geo_keys: self.geo_keys,
            ifds: self.ifds.into(),
        }
    }
}

#[derive(Debug, Clone)]
enum TilePayloads {
    Explicit(Vec<Vec<u8>>),
    Repeated(Vec<u8>, usize),
}

/// Declarative classic little-endian raw-IFD TIFF / GeoTIFF builder for synthetic test fixtures
/// (multi-IFD overviews/masks, sparse tiles, trailing IFDs, RPCs, GCPs, colormaps, planar layouts).
#[derive(Debug, Clone)]
pub(crate) struct RawTiffBuilder {
    width: u32,
    height: u32,
    bands: u16,
    bps: u16,
    sample_format: Option<u16>,
    photometric: u16,
    compression: u16,
    predictor: Option<u16>,
    planar: u16,
    extra_samples: Option<u16>,
    nodata: Option<String>,
    gdal_metadata: Option<String>,
    colormap: Option<Vec<u16>>,
    tiled: Option<(u32, u32)>,
    rows_per_strip: Option<u32>,
    scale: Option<[f64; 3]>,
    tiepoints: Vec<f64>,
    geokeys: Vec<u16>,
    rpc: Option<Vec<f64>>,
    new_subfile_type: Option<u32>,
    overviews: Vec<Self>,
    ifd_at_tail: Option<usize>,
    blocks: TilePayloads,
    extra_tags: Vec<(u16, u16, u32, Vec<u8>)>,
}

impl RawTiffBuilder {
    #[must_use]
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            bands: 1,
            bps: 8,
            sample_format: None,
            photometric: 1,
            compression: 1,
            predictor: None,
            planar: 1,
            extra_samples: None,
            nodata: None,
            gdal_metadata: None,
            colormap: None,
            tiled: None,
            rows_per_strip: None,
            scale: None,
            tiepoints: Vec::new(),
            geokeys: Vec::new(),
            rpc: None,
            new_subfile_type: None,
            overviews: Vec::new(),
            ifd_at_tail: None,
            blocks: TilePayloads::Explicit(Vec::new()),
            extra_tags: Vec::new(),
        }
    }

    #[must_use]
    pub(crate) fn bands(mut self, n: u16) -> Self {
        self.bands = n;
        self
    }
    #[must_use]
    pub(crate) fn bps(mut self, b: u16) -> Self {
        self.bps = b;
        self
    }
    #[must_use]
    pub(crate) fn sample_format(mut self, sf: u16) -> Self {
        self.sample_format = Some(sf);
        self
    }
    #[must_use]
    pub(crate) fn photometric(mut self, p: u16) -> Self {
        self.photometric = p;
        self
    }
    #[must_use]
    pub(crate) fn compression(mut self, c: u16) -> Self {
        self.compression = c;
        self
    }
    #[must_use]
    pub(crate) fn predictor(mut self, p: u16) -> Self {
        self.predictor = Some(p);
        self
    }
    #[must_use]
    pub(crate) fn planar(mut self, p: u16) -> Self {
        self.planar = p;
        self
    }
    #[must_use]
    pub(crate) fn extra_samples(mut self, e: u16) -> Self {
        self.extra_samples = Some(e);
        self
    }
    #[must_use]
    pub(crate) fn nodata(mut self, s: impl Into<String>) -> Self {
        self.nodata = Some(s.into());
        self
    }
    #[must_use]
    pub(crate) fn gdal_metadata(mut self, s: impl Into<String>) -> Self {
        self.gdal_metadata = Some(s.into());
        self
    }
    #[must_use]
    pub(crate) fn colormap(mut self, cm: Vec<u16>) -> Self {
        self.photometric = 3;
        self.colormap = Some(cm);
        self
    }
    #[must_use]
    pub(crate) fn tiled(mut self, tw: u32, th: u32) -> Self {
        self.tiled = Some((tw, th));
        self
    }
    #[must_use]
    pub(crate) fn rows_per_strip(mut self, rps: u32) -> Self {
        self.rows_per_strip = Some(rps);
        self
    }
    #[must_use]
    pub(crate) fn new_subfile_type(mut self, ty: u32) -> Self {
        self.new_subfile_type = Some(ty);
        self
    }
    /// Append a chained IFD page without altering its `NewSubfileType` tag.
    #[must_use]
    pub(crate) fn page(mut self, page: Self) -> Self {
        self.overviews.push(page);
        self
    }
    /// Append an overview IFD (defaults `NewSubfileType = 1` when unset).
    #[must_use]
    pub(crate) fn overview(self, mut ovr: Self) -> Self {
        if ovr.new_subfile_type.is_none() {
            ovr.new_subfile_type = Some(1);
        }
        self.page(ovr)
    }
    #[must_use]
    pub(crate) fn ifd_at_tail(mut self, min_pad: usize) -> Self {
        self.ifd_at_tail = Some(min_pad);
        self
    }
    #[must_use]
    pub(crate) fn rpc(mut self, coeffs: Vec<f64>) -> Self {
        self.rpc = Some(coeffs);
        self
    }
    /// Append an arbitrary raw TIFF tag `(tag_id, tiff_type, count, raw_le_bytes)`.
    #[must_use]
    pub(crate) fn extra_tag(mut self, tag: u16, ty: u16, count: u32, raw: Vec<u8>) -> Self {
        self.extra_tags.push((tag, ty, count, raw));
        self
    }
    /// Set `ModelPixelScale` and `ModelTiepoint` directly without emitting `GeoKeyDirectory`.
    #[must_use]
    pub(crate) fn scale_tiepoint(mut self, scale: [f64; 3], tiepoints: Vec<f64>) -> Self {
        self.scale = Some(scale);
        self.tiepoints = tiepoints;
        self
    }

    #[must_use]
    pub(crate) fn geo_4326(self, origin_lon: f64, origin_lat: f64, pixel_deg: f64) -> Self {
        self.geo_4326_xy(origin_lon, origin_lat, pixel_deg, pixel_deg)
    }

    #[must_use]
    pub(crate) fn geo_4326_xy(
        mut self,
        origin_lon: f64,
        origin_lat: f64,
        sx: f64,
        sy: f64,
    ) -> Self {
        self.scale = Some([sx, sy, 0.0]);
        self.tiepoints = vec![0.0, 0.0, 0.0, origin_lon, origin_lat, 0.0];
        self.geokeys = raw_epsg_geokeys(4326).to_vec();
        self
    }

    #[must_use]
    pub(crate) fn geo_bbox(mut self, epsg: u16, bbox: [f64; 4]) -> Self {
        let sx = (bbox[2] - bbox[0]) / f64::from(self.width);
        let sy = (bbox[3] - bbox[1]) / f64::from(self.height);
        self.scale = Some([sx, sy, 0.0]);
        self.tiepoints = vec![0.0, 0.0, 0.0, bbox[0], bbox[3], 0.0];
        self.geokeys = raw_epsg_geokeys(epsg).to_vec();
        self
    }

    #[must_use]
    pub(crate) fn geo_4326_bbox(self, bbox: [f64; 4]) -> Self {
        self.geo_bbox(4326, bbox)
    }

    #[must_use]
    pub(crate) fn geo_projected(
        mut self,
        epsg: u16,
        origin_x: f64,
        origin_y: f64,
        pixel_size: f64,
    ) -> Self {
        self.scale = Some([pixel_size, pixel_size, 0.0]);
        self.tiepoints = vec![0.0, 0.0, 0.0, origin_x, origin_y, 0.0];
        self.geokeys = vec![1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, epsg];
        self
    }

    #[must_use]
    pub(crate) fn gcps_4326(mut self, gcps: &[[f64; 6]]) -> Self {
        self.scale = None;
        self.tiepoints = gcps.iter().flat_map(|g| g.iter().copied()).collect();
        self.geokeys = vec![1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];
        self
    }

    #[must_use]
    pub(crate) fn pixels_bytes(self, bytes: Vec<u8>) -> Self {
        self.tiles_bytes(vec![bytes])
    }
    #[must_use]
    pub(crate) fn pixels_u8(self, px: &[u8]) -> Self {
        self.pixels_bytes(px.to_vec())
    }
    #[must_use]
    pub(crate) fn pixels_u16(self, px: &[u16]) -> Self {
        self.bps(16)
            .pixels_bytes(px.iter().flat_map(|v| v.to_le_bytes()).collect())
    }
    #[must_use]
    pub(crate) fn pixels_i32(self, px: &[i32]) -> Self {
        self.bps(32)
            .sample_format(2)
            .pixels_bytes(px.iter().flat_map(|v| v.to_le_bytes()).collect())
    }
    #[must_use]
    pub(crate) fn pixels_f32(self, px: &[f32]) -> Self {
        self.bps(32)
            .sample_format(3)
            .pixels_bytes(px.iter().flat_map(|v| v.to_le_bytes()).collect())
    }
    #[must_use]
    pub(crate) fn pixels_f64(self, px: &[f64]) -> Self {
        self.bps(64)
            .sample_format(3)
            .pixels_bytes(px.iter().flat_map(|v| v.to_le_bytes()).collect())
    }
    #[must_use]
    pub(crate) fn tiles_bytes(mut self, tiles: Vec<Vec<u8>>) -> Self {
        self.blocks = TilePayloads::Explicit(tiles);
        self
    }
    #[must_use]
    pub(crate) fn repeated_tile(mut self, tile: Vec<u8>, count: usize) -> Self {
        self.blocks = TilePayloads::Repeated(tile, count);
        self
    }

    #[must_use]
    pub(crate) fn build(mut self) -> Vec<u8> {
        let overviews = std::mem::take(&mut self.overviews);
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let mut next_ptr = self.write_ifd(&mut buf, 4);
        for ovr in overviews {
            next_ptr = ovr.write_ifd(&mut buf, next_ptr);
        }
        buf
    }

    fn write_ifd(self, buf: &mut Vec<u8>, prev_ifd_ptr_pos: usize) -> usize {
        if !buf.len().is_multiple_of(2) {
            buf.push(0);
        }
        let mut tags: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
        let u32_tag = |v: u32| v.to_le_bytes().to_vec();
        let u16_tag = |v: u16| v.to_le_bytes().to_vec();
        let u16_rep = |v: u16, n: u16| (0..n).flat_map(|_| v.to_le_bytes()).collect::<Vec<_>>();
        let f64_vec = |vs: &[f64]| vs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
        let u16_vec = |vs: &[u16]| vs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();

        if let Some(nst) = self.new_subfile_type {
            tags.push((254, 4, 1, u32_tag(nst)));
        }
        tags.push((256, 4, 1, u32_tag(self.width)));
        tags.push((257, 4, 1, u32_tag(self.height)));
        tags.push((258, 3, u32::from(self.bands), u16_rep(self.bps, self.bands)));
        tags.push((259, 3, 1, u16_tag(self.compression)));
        tags.push((262, 3, 1, u16_tag(self.photometric)));
        tags.push((277, 3, 1, u16_tag(self.bands)));
        tags.push((284, 3, 1, u16_tag(self.planar)));
        if let Some(es) = self.extra_samples {
            tags.push((338, 3, 1, u16_tag(es)));
        }
        if let Some(sf) = self.sample_format {
            tags.push((339, 3, u32::from(self.bands), u16_rep(sf, self.bands)));
        }
        if let Some(sc) = self.scale {
            tags.push((33550, 12, 3, f64_vec(&sc)));
        }
        if !self.tiepoints.is_empty() {
            tags.push((
                33922,
                12,
                self.tiepoints.len() as u32,
                f64_vec(&self.tiepoints),
            ));
        }
        if !self.geokeys.is_empty() {
            tags.push((34735, 3, self.geokeys.len() as u32, u16_vec(&self.geokeys)));
        }
        if let Some(p) = self.predictor {
            tags.push((317, 3, 1, u16_tag(p)));
        }
        if let Some(cm) = self.colormap {
            tags.push((320, 3, cm.len() as u32, u16_vec(&cm)));
        }
        if let Some(gm) = self.gdal_metadata {
            let mut b = gm.into_bytes();
            b.push(0);
            tags.push((42112, 2, b.len() as u32, b));
        }
        if let Some(nd) = self.nodata {
            let mut b = nd.into_bytes();
            b.push(0);
            tags.push((42113, 2, b.len() as u32, b));
        }
        if let Some(rpc) = self.rpc {
            tags.push((50844, 12, rpc.len() as u32, f64_vec(&rpc)));
        }
        tags.extend(self.extra_tags);

        let (blocks, repeats) = match &self.blocks {
            TilePayloads::Explicit(tiles) => (tiles.as_slice(), 1),
            TilePayloads::Repeated(tile, count) => (std::slice::from_ref(tile), *count),
        };
        let nblocks = (blocks.len() * repeats) as u32;
        assert!(
            nblocks >= 1,
            "RawTiffBuilder requires at least one pixel block"
        );
        let (off_tag, cnt_tag) = if let Some((tw, th)) = self.tiled {
            tags.push((322, 4, 1, u32_tag(tw)));
            tags.push((323, 4, 1, u32_tag(th)));
            (324u16, 325u16)
        } else {
            tags.push((
                278,
                4,
                1,
                u32_tag(self.rows_per_strip.unwrap_or(self.height)),
            ));
            (273u16, 279u16)
        };
        let table_size = nblocks as usize * 4;
        // Each LONG table occupies an out-of-line field when it has multiple entries.
        let ifd_size = 2 + (tags.len() + 2) * 12 + 4;
        let metadata_end = buf.len()
            + ifd_size
            + tags
                .iter()
                .map(|t| t.3.len())
                .filter(|&n| n > 4)
                .sum::<usize>()
            + if nblocks > 1 { 2 * table_size } else { 0 };
        let mut offset = if self.ifd_at_tail.is_some() {
            buf.len()
        } else {
            metadata_end
        };
        let mut offsets = Vec::with_capacity(table_size);
        let mut counts = Vec::with_capacity(table_size);
        for block in blocks {
            let start = if block.is_empty() { 0 } else { offset as u32 };
            for _ in 0..repeats {
                offsets.extend_from_slice(&start.to_le_bytes());
                counts.extend_from_slice(&(block.len() as u32).to_le_bytes());
            }
            offset += block.len();
        }
        tags.push((off_tag, 4, nblocks, offsets));
        tags.push((cnt_tag, 4, nblocks, counts));
        tags.sort_by_key(|t| t.0);

        let write_blocks = |buf: &mut Vec<u8>| {
            for block in blocks {
                buf.extend_from_slice(block);
            }
        };
        if let Some(min_pad) = self.ifd_at_tail {
            write_blocks(buf);
            buf.resize(buf.len().max(min_pad), 0);
        }
        let ifd_pos = buf.len();
        buf[prev_ifd_ptr_pos..prev_ifd_ptr_pos + 4]
            .copy_from_slice(&(ifd_pos as u32).to_le_bytes());
        buf.resize(ifd_pos + ifd_size, 0);
        let mut ifd = Vec::with_capacity(ifd_size);
        ifd.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, ty, count, raw) in &tags {
            ifd.extend_from_slice(&tag.to_le_bytes());
            ifd.extend_from_slice(&ty.to_le_bytes());
            ifd.extend_from_slice(&count.to_le_bytes());
            if raw.len() <= 4 {
                let mut val = [0u8; 4];
                val[..raw.len()].copy_from_slice(raw);
                ifd.extend_from_slice(&val);
            } else {
                let off = buf.len() as u32;
                buf.extend_from_slice(raw);
                ifd.extend_from_slice(&off.to_le_bytes());
            }
        }
        ifd.extend_from_slice(&0u32.to_le_bytes());
        buf[ifd_pos..ifd_pos + ifd_size].copy_from_slice(&ifd);
        if self.ifd_at_tail.is_none() {
            write_blocks(buf);
        }
        ifd_pos + ifd_size - 4
    }

    #[allow(clippy::unwrap_used)]
    pub(crate) fn write(self, path: &std::path::Path) {
        std::fs::write(path, self.build()).unwrap();
    }
}

fn raw_epsg_geokeys(epsg: u16) -> [u16; 16] {
    if epsg == 4326 {
        [1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326]
    } else {
        [1, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, epsg]
    }
}
