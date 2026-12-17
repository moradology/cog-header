//! Synthetic TIFF and GeoTIFF bytes for tests. Enable the `test-util` feature.
//!
//! ```
//! use cog_header::{parse_cog, test_util::GeoTiffBuilder, TileLocation};
//!
//! let bytes = GeoTiffBuilder::new(32, 16)
//!     .tiled(16, 16)
//!     .geo_4326(-100., 40., 0.01)
//!     .tiles_bytes(vec![vec![7; 256], vec![]])
//!     .build();
//! let index = parse_cog(&bytes).unwrap();
//! assert_eq!(index.epsg(), Some(4326));
//! assert_eq!(index.full_res().tile(1, 0, 0).unwrap(), TileLocation::Sparse);
//! ```

use crate::{ByteOrder, TiffVariant, prelude::*, tags::*};

/// Builds a small TIFF with directories before block data. Each builder describes one IFD.
///
/// Supply stored bytes for every tile or strip, including any padding, prediction,
/// compression and sample byte ordering. Tag setters take TIFF numeric codes.
/// This helper performs no pixel encoding, payload validation or COG conformance checks.
#[derive(Debug, Clone)]
pub struct GeoTiffBuilder {
    width: u32,
    height: u32,
    bands: u16,
    bps: u16,
    sample_format: Option<u16>,
    photometric: u16,
    compression: u16,
    predictor: Option<u16>,
    planar: u16,
    extra_samples: Vec<u16>,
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
    pages: Vec<Self>,
    mask: Option<Box<Self>>,
    children: Vec<Self>,
    variant: TiffVariant,
    order: ByteOrder,
    matrix: Option<[f64; 16]>,
    blocks: Vec<Vec<u8>>,
    extra_tags: Vec<(u16, u16, u32, Vec<u8>)>,
}

impl GeoTiffBuilder {
    /// Start a Classic little-endian, single-strip, uncompressed 8-bit grayscale image.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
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
            extra_samples: Vec::new(),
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
            pages: Vec::new(),
            mask: None,
            children: Vec::new(),
            variant: TiffVariant::Classic,
            order: ByteOrder::Little,
            matrix: None,
            blocks: Vec::new(),
            extra_tags: Vec::new(),
        }
    }

    /// Set SamplesPerPixel, including extra samples.
    #[must_use]
    pub fn bands(mut self, n: u16) -> Self {
        self.bands = n;
        self
    }
    /// Set BitsPerSample for all bands.
    #[must_use]
    pub fn bps(mut self, b: u16) -> Self {
        self.bps = b;
        self
    }
    /// Set SampleFormat for all bands (1 unsigned, 2 signed, 3 floating point).
    #[must_use]
    pub fn sample_format(mut self, sf: u16) -> Self {
        self.sample_format = Some(sf);
        self
    }
    /// Set PhotometricInterpretation (e.g. 1 grayscale, 2 RGB).
    #[must_use]
    pub fn photometric(mut self, p: u16) -> Self {
        self.photometric = p;
        self
    }
    /// Set Compression (e.g. 8 for Deflate).
    #[must_use]
    pub fn compression(mut self, c: u16) -> Self {
        self.compression = c;
        self
    }
    /// Set Predictor (e.g. 2 for horizontal differencing).
    #[must_use]
    pub fn predictor(mut self, p: u16) -> Self {
        self.predictor = Some(p);
        self
    }
    /// Set PlanarConfiguration (1 chunky, 2 separate planes).
    #[must_use]
    pub fn planar(mut self, p: u16) -> Self {
        self.planar = p;
        self
    }
    /// Append an ExtraSamples code (0 unspecified, 1 associated alpha, 2 unassociated).
    #[must_use]
    pub fn extra_samples(mut self, e: u16) -> Self {
        self.extra_samples.push(e);
        self
    }
    /// Set GDAL_NODATA text, without the terminating NUL.
    #[must_use]
    pub fn nodata(mut self, s: impl Into<String>) -> Self {
        self.nodata = Some(s.into());
        self
    }
    /// Set GDAL_METADATA XML, without the terminating NUL.
    #[must_use]
    pub fn gdal_metadata(mut self, s: impl Into<String>) -> Self {
        self.gdal_metadata = Some(s.into());
        self
    }
    /// Set palette photometry and ColorMap values in red, green, then blue planes.
    #[must_use]
    pub fn colormap(mut self, cm: Vec<u16>) -> Self {
        self.photometric = 3;
        self.colormap = Some(cm);
        self
    }
    /// Use tiles of the given width and height.
    #[must_use]
    pub fn tiled(mut self, tw: u32, th: u32) -> Self {
        self.tiled = Some((tw, th));
        self
    }
    /// Use full-width strips with the given number of rows.
    #[must_use]
    pub fn rows_per_strip(mut self, rps: u32) -> Self {
        self.tiled = None;
        self.rows_per_strip = Some(rps);
        self
    }
    /// Set the NewSubfileType bit field explicitly.
    #[must_use]
    pub fn new_subfile_type(mut self, ty: u32) -> Self {
        self.new_subfile_type = Some(ty);
        self
    }
    /// Append a chained IFD page without altering its `NewSubfileType` tag.
    #[must_use]
    pub fn page(mut self, page: Self) -> Self {
        self.pages.push(page);
        self
    }
    /// Append an overview IFD (defaults `NewSubfileType = 1` when unset).
    #[must_use]
    pub fn overview(self, mut ovr: Self) -> Self {
        if ovr.new_subfile_type.is_none() {
            ovr.new_subfile_type = Some(1);
        }
        self.page(ovr)
    }
    /// Select Classic TIFF or BigTIFF for the entire file on the root builder.
    #[must_use]
    pub fn variant(mut self, variant: TiffVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Select the entire file's metadata byte order on the root builder.
    #[must_use]
    pub fn byte_order(mut self, order: ByteOrder) -> Self {
        self.order = order;
        self
    }

    /// Append a reduced-resolution child via SubIFDs (tag 330).
    #[must_use]
    pub fn sub_ifd(mut self, mut child: Self) -> Self {
        child.new_subfile_type.get_or_insert(1);
        self.children.push(child);
        self
    }

    /// Append a one-bit transparency mask page for this level. Supply matching
    /// dimensions and packed mask blocks. Reduced levels also set bit 0.
    #[must_use]
    pub fn mask(mut self, mask: Self) -> Self {
        self.mask = Some(Box::new(mask.bps(1).photometric(4)));
        self
    }

    /// Set ModelPixelScale and ModelTiepoint (flat I,J,K,X,Y,Z tuples).
    #[must_use]
    pub fn scale_tiepoint(mut self, scale: [f64; 3], tiepoints: Vec<f64>) -> Self {
        self.matrix = None;
        self.scale = Some(scale);
        self.tiepoints = tiepoints;
        self
    }

    /// Set a row-major 4×4 ModelTransformation instead of scale and tiepoints.
    #[must_use]
    pub fn transformation(mut self, matrix: [f64; 16]) -> Self {
        self.scale = None;
        self.tiepoints.clear();
        self.matrix = Some(matrix);
        self
    }

    /// Set inline SHORT GeoKeys as (key ID, value) pairs, e.g.
    /// `[(1024, 2), (1025, 1), (2048, 4326)]` for geographic WGS84 PixelIsArea.
    #[must_use]
    pub fn geo_keys(mut self, keys: &[(u16, u16)]) -> Self {
        assert!(keys.len() <= u16::MAX as usize);
        self.geokeys = vec![1, 1, 0, keys.len() as u16];
        let mut keys = keys.to_vec();
        keys.sort_by_key(|k| k.0);
        for (id, value) in keys {
            self.geokeys.extend([id, 0, 1, value]);
        }
        self
    }

    /// Set north-up WGS84 georeferencing from the upper-left corner and degrees per pixel.
    #[must_use]
    pub fn geo_4326(self, lon: f64, lat: f64, size: f64) -> Self {
        self.geo_keys(&[(1024, 2), (1025, 1), (2048, 4326)])
            .scale_tiepoint([size, size, 0.], vec![0., 0., 0., lon, lat, 0.])
    }

    /// Set north-up projected georeferencing from an EPSG code, upper-left corner and pixel size.
    #[must_use]
    pub fn geo_projected(self, epsg: u16, x: f64, y: f64, size: f64) -> Self {
        self.geo_keys(&[(1024, 1), (1025, 1), (3072, epsg)])
            .scale_tiepoint([size, size, 0.], vec![0., 0., 0., x, y, 0.])
    }

    /// Supply a single stored strip or tile.
    #[must_use]
    pub fn pixels_bytes(self, bytes: Vec<u8>) -> Self {
        self.tiles_bytes(vec![bytes])
    }

    /// Supply tiles or strips in row-major order, one plane at a time for planar
    /// storage. An empty block writes a sparse (zero offset, zero count) entry.
    #[must_use]
    pub fn tiles_bytes(mut self, blocks: Vec<Vec<u8>>) -> Self {
        self.blocks = blocks;
        self
    }

    /// Serialize the fixture. Panics if any IFD lacks blocks or a field exceeds
    /// its TIFF representation.
    #[must_use]
    pub fn build(self) -> Vec<u8> {
        let fmt = Format {
            order: self.order,
            big: self.variant == TiffVariant::Big,
        };
        let mut buf = match self.order {
            ByteOrder::Little => b"II".to_vec(),
            ByteOrder::Big => b"MM".to_vec(),
        };
        buf.extend(fmt.short(if fmt.big { 43 } else { 42 }));
        if fmt.big {
            buf.extend(fmt.short(8));
            buf.extend([0; 2]);
        }
        let root = buf.len();
        buf.resize(root + fmt.word(), 0);
        let mut payloads = Vec::new();
        self.write_ifd(fmt, &mut buf, root, &mut payloads);
        // Keep the directories together and put the last overview's data first.
        for (table, blocks) in payloads.into_iter().rev() {
            for (i, block) in blocks.into_iter().enumerate() {
                if !block.is_empty() {
                    let start = buf.len();
                    fmt.patch(&mut buf, table + i * fmt.word(), start);
                    buf.extend(block);
                }
            }
        }
        buf
    }

    fn write_ifd(
        self,
        fmt: Format,
        buf: &mut Vec<u8>,
        link: usize,
        payloads: &mut Vec<Payload>,
    ) -> usize {
        let word = fmt.word();
        let mut tags = self.extra_tags;
        let mut short = |id, values: &[u16]| {
            tags.push((
                id,
                TYPE_SHORT,
                count(values.len()),
                values.iter().flat_map(|&v| fmt.short(v)).collect(),
            ));
        };
        short(TAG_BITS_PER_SAMPLE, &vec![self.bps; self.bands as usize]);
        short(TAG_COMPRESSION, &[self.compression]);
        short(TAG_PHOTOMETRIC, &[self.photometric]);
        short(TAG_SAMPLES_PER_PIXEL, &[self.bands]);
        short(TAG_PLANAR_CONFIG, &[self.planar]);
        if !self.extra_samples.is_empty() {
            short(TAG_EXTRA_SAMPLES, &self.extra_samples);
        }
        if let Some(sf) = self.sample_format {
            short(TAG_SAMPLE_FORMAT, &vec![sf; self.bands as usize]);
        }
        if let Some(p) = self.predictor {
            short(TAG_PREDICTOR, &[p]);
        }
        if let Some(cm) = self.colormap {
            short(TAG_COLOR_MAP, &cm);
        }
        if !self.geokeys.is_empty() {
            short(TAG_GEO_KEY_DIRECTORY, &self.geokeys);
        }

        let mut long = |id, v: u32| {
            let bytes = match fmt.order {
                ByteOrder::Little => v.to_le_bytes(),
                ByteOrder::Big => v.to_be_bytes(),
            };
            tags.push((id, TYPE_LONG, 1, bytes.to_vec()));
        };
        long(TAG_IMAGE_WIDTH, self.width);
        long(TAG_IMAGE_LENGTH, self.height);
        if let Some(flags) = self.new_subfile_type {
            long(TAG_NEW_SUBFILE_TYPE, flags);
        }
        let (offsets, counts) = if let Some((w, h)) = self.tiled {
            long(TAG_TILE_WIDTH, w);
            long(TAG_TILE_LENGTH, h);
            (TAG_TILE_OFFSETS, TAG_TILE_BYTE_COUNTS)
        } else {
            long(
                TAG_ROWS_PER_STRIP,
                self.rows_per_strip.unwrap_or(self.height),
            );
            (TAG_STRIP_OFFSETS, TAG_STRIP_BYTE_COUNTS)
        };

        for (id, values) in [
            (TAG_MODEL_PIXEL_SCALE, self.scale.as_slice().as_flattened()),
            (TAG_MODEL_TIEPOINT, self.tiepoints.as_slice()),
            (
                TAG_MODEL_TRANSFORMATION,
                self.matrix.as_slice().as_flattened(),
            ),
            (TAG_RPC_COEFFICIENT, self.rpc.as_deref().unwrap_or_default()),
        ] {
            if !values.is_empty() {
                let raw = values
                    .iter()
                    .flat_map(|v| match fmt.order {
                        ByteOrder::Little => v.to_le_bytes(),
                        ByteOrder::Big => v.to_be_bytes(),
                    })
                    .collect();
                tags.push((id, TYPE_DOUBLE, count(values.len()), raw));
            }
        }
        for (id, value) in [
            (TAG_GDAL_NODATA, self.nodata),
            (TAG_GDAL_METADATA, self.gdal_metadata),
        ] {
            if let Some(value) = value {
                let mut raw = value.into_bytes();
                raw.push(0);
                tags.push((id, TYPE_ASCII, count(raw.len()), raw));
            }
        }
        let n = self.blocks.len();
        assert!(n > 0, "supply at least one tile or strip per IFD");
        let ty = if fmt.big { TYPE_LONG8 } else { TYPE_LONG };
        tags.push((offsets, ty, count(n), vec![0; n * word]));
        let mut sizes = vec![0; n * word];
        for (i, block) in self.blocks.iter().enumerate() {
            fmt.patch(&mut sizes, i * word, block.len());
        }
        tags.push((counts, ty, count(n), sizes));
        if !self.children.is_empty() {
            let n = self.children.len();
            tags.push((
                TAG_SUB_IFDS,
                if fmt.big { TYPE_IFD8 } else { TYPE_IFD },
                count(n),
                vec![0; n * word],
            ));
        }
        tags.sort_by_key(|t| t.0);

        fmt.align(buf);
        let start = buf.len();
        fmt.patch(buf, link, start);
        if fmt.big {
            buf.resize(start + word, 0);
            fmt.patch(buf, start, tags.len());
        } else {
            assert!(tags.len() <= u16::MAX as usize);
            buf.extend(fmt.short(tags.len() as u16));
        }
        let mut entry = buf.len();
        let mut next = entry + tags.len() * (4 + 2 * word);
        buf.resize(next + word, 0);
        let mut table = 0;
        let mut children = 0;
        for (id, ty, n, raw) in tags {
            buf[entry..entry + 2].copy_from_slice(&fmt.short(id));
            buf[entry + 2..entry + 4].copy_from_slice(&fmt.short(ty));
            fmt.patch(buf, entry + 4, n as usize);
            let slot = entry + 4 + word;
            let pos = if raw.len() <= word {
                buf[slot..slot + raw.len()].copy_from_slice(&raw);
                slot
            } else {
                fmt.align(buf);
                let pos = buf.len();
                fmt.patch(buf, slot, pos);
                buf.extend(raw);
                pos
            };
            if id == offsets {
                table = pos;
            }
            if id == TAG_SUB_IFDS {
                children = pos;
            }
            entry = slot + word;
        }
        payloads.push((table, self.blocks));
        for (i, child) in self.children.into_iter().enumerate() {
            child.write_ifd(fmt, buf, children + i * word, payloads);
        }
        if let Some(mask) = self.mask {
            let flags = 4 | (self.new_subfile_type.unwrap_or_default() & 1);
            next = mask
                .new_subfile_type(flags)
                .write_ifd(fmt, buf, next, payloads);
        }
        for page in self.pages {
            next = page.write_ifd(fmt, buf, next, payloads);
        }
        next
    }
}

type Payload = (usize, Vec<Vec<u8>>);

fn count(n: usize) -> u32 {
    assert!(u32::try_from(n).is_ok(), "fixture exceeds 32-bit field");
    n as u32
}

#[derive(Clone, Copy)]
struct Format {
    order: ByteOrder,
    big: bool,
}

impl Format {
    fn word(self) -> usize {
        if self.big { 8 } else { 4 }
    }
    fn align(self, buf: &mut Vec<u8>) {
        buf.resize(buf.len().next_multiple_of(if self.big { 8 } else { 2 }), 0);
    }
    fn short(self, v: u16) -> [u8; 2] {
        match self.order {
            ByteOrder::Little => v.to_le_bytes(),
            ByteOrder::Big => v.to_be_bytes(),
        }
    }
    fn patch(self, buf: &mut [u8], pos: usize, value: usize) {
        let slot = &mut buf[pos..pos + self.word()];
        match (self.big, self.order) {
            (true, ByteOrder::Little) => slot.copy_from_slice(&(value as u64).to_le_bytes()),
            (true, ByteOrder::Big) => slot.copy_from_slice(&(value as u64).to_be_bytes()),
            (false, ByteOrder::Little) => slot.copy_from_slice(&count(value).to_le_bytes()),
            (false, ByteOrder::Big) => slot.copy_from_slice(&count(value).to_be_bytes()),
        }
    }
}

#[cfg(test)]
impl GeoTiffBuilder {
    pub(crate) fn rpc(mut self, coeffs: Vec<f64>) -> Self {
        self.rpc = Some(coeffs);
        self
    }
    pub(crate) fn extra_tag(mut self, tag: u16, ty: u16, count: u32, raw: Vec<u8>) -> Self {
        self.extra_tags.push((tag, ty, count, raw));
        self
    }
    pub(crate) fn gcps_4326(mut self, gcps: &[[f64; 6]]) -> Self {
        self.scale = None;
        self.tiepoints = gcps.iter().flat_map(|g| g.iter().copied()).collect();
        self.geokeys = vec![1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];
        self
    }
    pub(crate) fn pixels_u8(self, px: &[u8]) -> Self {
        self.pixels_bytes(px.to_vec())
    }
    pub(crate) fn pixels_f32(self, px: &[f32]) -> Self {
        self.bps(32)
            .sample_format(3)
            .pixels_bytes(px.iter().flat_map(|v| v.to_le_bytes()).collect())
    }
}
