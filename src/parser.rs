//! TIFF / BigTIFF header and IFD parsing over contiguous or sparse bytes, plus GTG multi-grid
//! traversal ([`gtg`]).

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;

use crate::buffer::{HeaderBuffer, ParseLimits};
use crate::error::{Fault, TiffError, Unsupported};
use crate::gdal_meta::{extract_gdal_rpc_items, parse_gdal_metadata};
use crate::geo::{Affine2D, GeoKeys, PixelTransform};
use crate::index::{CogIndex, GeorefSource, Nodata, OwnedBand, RpcState};
#[allow(unused_imports)]
use crate::prelude::*;
use crate::tags::*;
use crate::types::{
    BlockLayout, ByteOrder, ByteRange, Chunking, Compression, Ifd, MaskBlockLayout, MaskIfd,
    Photometric, PlanarConfig, Predictor, SampleType, TiffVariant, TileTable, YCbCrParams,
};

// Structural sanity cap on SamplesPerPixel (not a ParseLimits budget).
const MAX_SAMPLES_PER_PIXEL: u16 = 1024;

// GDAL 3.12.2 rejects tile dimensions above INT_MAX. Apply that ceiling to
// unpacked bytes so both dimensions and the full decoder buffer fit in i32.
// For chunky tiles, multiplying by SamplesPerPixel deliberately makes this
// tighter than GDAL's per-band bound.
const MAX_TILE_BLOCK_BYTES: u64 = i32::MAX as u64;

#[inline(always)]
fn type_size(ty: u16) -> Option<u64> {
    match ty {
        TYPE_BYTE | TYPE_ASCII | TYPE_SBYTE | TYPE_UNDEFINED => Some(1),
        TYPE_SHORT | TYPE_SSHORT => Some(2),
        TYPE_LONG | TYPE_SLONG | TYPE_FLOAT | TYPE_IFD => Some(4),
        TYPE_RATIONAL | TYPE_SRATIONAL | TYPE_DOUBLE | TYPE_LONG8 | TYPE_SLONG8 | TYPE_IFD8 => {
            Some(8)
        }
        _ => None,
    }
}

#[inline(always)]
fn recognized_tag_bit(tag: u16) -> Option<u32> {
    Some(match tag {
        TAG_NEW_SUBFILE_TYPE => 0,
        TAG_IMAGE_WIDTH => 1,
        TAG_IMAGE_LENGTH => 2,
        TAG_BITS_PER_SAMPLE => 3,
        TAG_COMPRESSION => 4,
        TAG_PHOTOMETRIC => 5,
        TAG_STRIP_OFFSETS => 6,
        TAG_SAMPLES_PER_PIXEL => 7,
        TAG_ROWS_PER_STRIP => 8,
        TAG_STRIP_BYTE_COUNTS => 9,
        TAG_PLANAR_CONFIG => 10,
        TAG_PREDICTOR => 11,
        TAG_COLOR_MAP => 12,
        TAG_TILE_WIDTH => 13,
        TAG_TILE_LENGTH => 14,
        TAG_TILE_OFFSETS => 15,
        TAG_TILE_BYTE_COUNTS => 16,
        TAG_SUB_IFDS => 17,
        TAG_EXTRA_SAMPLES => 18,
        TAG_SAMPLE_FORMAT => 19,
        TAG_JPEG_TABLES => 20,
        TAG_YCBCR_COEFFICIENTS => 21,
        TAG_YCBCR_SUBSAMPLING => 22,
        TAG_REFERENCE_BLACK_WHITE => 23,
        TAG_MODEL_PIXEL_SCALE => 24,
        TAG_MODEL_TIEPOINT => 25,
        TAG_MODEL_TRANSFORMATION => 26,
        TAG_GEO_KEY_DIRECTORY => 27,
        TAG_GEO_DOUBLE_PARAMS => 28,
        TAG_GEO_ASCII_PARAMS => 29,
        TAG_GDAL_METADATA => 30,
        TAG_GDAL_NODATA => 31,
        TAG_LERC_PARAMETERS => 32,
        TAG_RPC_COEFFICIENT => 33,
        TAG_FILL_ORDER => 34,
        _ => return None,
    })
}

/// Where the parser reads bytes from.
#[derive(Clone, Copy)]
enum Backing<'a> {
    /// A file prefix: reads past its end are [`TiffError::Truncated`].
    Contiguous(&'a [u8]),
    /// [`HeaderBuffer`] chunks (sorted, coalesced): reads outside them are [`Fault::Missing`].
    Sparse(&'a [(u64, Vec<u8>)]),
}

impl<'a> Backing<'a> {
    #[inline(always)]
    fn need(&self, offset: u64, len: u64) -> Result<&'a [u8], Fault> {
        let range =
            ByteRange::from_offset_len(offset, len).ok_or(TiffError::corrupt("offset overflow"))?;
        match *self {
            Self::Contiguous(buf) => usize::try_from(offset)
                .ok()
                .zip(usize::try_from(range.end()).ok())
                .and_then(|(s, e)| buf.get(s..e))
                .ok_or_else(|| {
                    Fault::Error(TiffError::Truncated {
                        required: range.end(),
                        available: buf.len() as u64,
                    })
                }),
            Self::Sparse(chunks) => {
                HeaderBuffer::lookup(chunks, offset, range.end()).ok_or(Fault::Missing(range))
            }
        }
    }
}

struct Reader<'a> {
    backing: Backing<'a>,
    bo: ByteOrder,
}

impl<'a> Reader<'a> {
    #[inline(always)]
    fn need(&self, offset: u64, len: u64) -> Result<&'a [u8], Fault> {
        self.backing.need(offset, len)
    }

    #[inline(always)]
    fn u16_at(&self, offset: u64) -> Result<u16, Fault> {
        let b = self.need(offset, 2)?;
        let arr = [b[0], b[1]];
        Ok(match self.bo {
            ByteOrder::Little => u16::from_le_bytes(arr),
            ByteOrder::Big => u16::from_be_bytes(arr),
        })
    }

    #[inline(always)]
    fn u32_at(&self, offset: u64) -> Result<u32, Fault> {
        let b = self.need(offset, 4)?;
        let arr = [b[0], b[1], b[2], b[3]];
        Ok(match self.bo {
            ByteOrder::Little => u32::from_le_bytes(arr),
            ByteOrder::Big => u32::from_be_bytes(arr),
        })
    }

    #[inline(always)]
    fn u64_at(&self, offset: u64) -> Result<u64, Fault> {
        let b = self.need(offset, 8)?;
        let arr = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        Ok(match self.bo {
            ByteOrder::Little => u64::from_le_bytes(arr),
            ByteOrder::Big => u64::from_be_bytes(arr),
        })
    }
}

#[inline]
fn decode_chunks<const N: usize, T>(
    bytes: &[u8],
    bo: ByteOrder,
    from_le: fn([u8; N]) -> T,
    from_be: fn([u8; N]) -> T,
    out: &mut Vec<T>,
) {
    let f = match bo {
        ByteOrder::Little => from_le,
        ByteOrder::Big => from_be,
    };
    out.extend(bytes.as_chunks::<N>().0.iter().copied().map(f));
}

/// Scalar element types that can be decoded from a TIFF tag array via [`TagEntry::read_typed_vec`].
trait TiffScalar: Sized {
    fn wire_size(ty: u16) -> Result<u64, TiffError>;
    fn decode_slice(
        ty: u16,
        bo: ByteOrder,
        bytes: &[u8],
        out: &mut Vec<Self>,
    ) -> Result<(), TiffError>;
}

impl TiffScalar for u16 {
    fn wire_size(ty: u16) -> Result<u64, TiffError> {
        match ty {
            TYPE_SHORT => Ok(2),
            _ => Err(TiffError::corrupt("expected SHORT array")),
        }
    }

    fn decode_slice(
        _ty: u16,
        bo: ByteOrder,
        bytes: &[u8],
        out: &mut Vec<Self>,
    ) -> Result<(), TiffError> {
        decode_chunks(bytes, bo, u16::from_le_bytes, u16::from_be_bytes, out);
        Ok(())
    }
}

impl TiffScalar for u32 {
    fn wire_size(ty: u16) -> Result<u64, TiffError> {
        match ty {
            TYPE_SHORT => Ok(2),
            TYPE_LONG | TYPE_IFD => Ok(4),
            TYPE_LONG8 | TYPE_IFD8 => Ok(8),
            _ => Err(TiffError::corrupt("unexpected byte count array type")),
        }
    }

    fn decode_slice(
        ty: u16,
        bo: ByteOrder,
        bytes: &[u8],
        out: &mut Vec<Self>,
    ) -> Result<(), TiffError> {
        match ty {
            TYPE_SHORT => decode_chunks(
                bytes,
                bo,
                |b| u16::from_le_bytes(b) as u32,
                |b| u16::from_be_bytes(b) as u32,
                out,
            ),
            TYPE_LONG | TYPE_IFD => {
                decode_chunks(bytes, bo, u32::from_le_bytes, u32::from_be_bytes, out);
            }
            TYPE_LONG8 | TYPE_IFD8 => {
                for &arr in bytes.as_chunks::<8>().0 {
                    let v = match bo {
                        ByteOrder::Little => u64::from_le_bytes(arr),
                        ByteOrder::Big => u64::from_be_bytes(arr),
                    };
                    out.push(
                        u32::try_from(v)
                            .map_err(|_| TiffError::corrupt("tile byte count exceeds u32"))?,
                    );
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

impl TiffScalar for u64 {
    fn wire_size(ty: u16) -> Result<u64, TiffError> {
        match ty {
            TYPE_SHORT => Ok(2),
            TYPE_LONG | TYPE_IFD => Ok(4),
            TYPE_LONG8 | TYPE_IFD8 => Ok(8),
            _ => Err(TiffError::corrupt("unexpected integer array type")),
        }
    }

    fn decode_slice(
        ty: u16,
        bo: ByteOrder,
        bytes: &[u8],
        out: &mut Vec<Self>,
    ) -> Result<(), TiffError> {
        match ty {
            TYPE_SHORT => decode_chunks(
                bytes,
                bo,
                |b| u16::from_le_bytes(b) as u64,
                |b| u16::from_be_bytes(b) as u64,
                out,
            ),
            TYPE_LONG | TYPE_IFD => decode_chunks(
                bytes,
                bo,
                |b| u32::from_le_bytes(b) as u64,
                |b| u32::from_be_bytes(b) as u64,
                out,
            ),
            TYPE_LONG8 | TYPE_IFD8 => {
                decode_chunks(bytes, bo, u64::from_le_bytes, u64::from_be_bytes, out);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

impl TiffScalar for f64 {
    fn wire_size(ty: u16) -> Result<u64, TiffError> {
        match ty {
            TYPE_FLOAT => Ok(4),
            TYPE_DOUBLE => Ok(8),
            _ => Err(TiffError::corrupt("expected FLOAT or DOUBLE array")),
        }
    }

    fn decode_slice(
        ty: u16,
        bo: ByteOrder,
        bytes: &[u8],
        out: &mut Vec<Self>,
    ) -> Result<(), TiffError> {
        match ty {
            TYPE_FLOAT => decode_chunks(
                bytes,
                bo,
                |b| f32::from_le_bytes(b) as f64,
                |b| f32::from_be_bytes(b) as f64,
                out,
            ),
            TYPE_DOUBLE => {
                decode_chunks(bytes, bo, f64::from_le_bytes, f64::from_be_bytes, out);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

/// Validated raw wire bytes of a TIFF integer array (`SHORT` / `LONG` / `IFD` / `LONG8` /
/// `IFD8`), allowing block tables to be decoded directly into `TileTable` without
/// intermediate offset/count heap allocations.
#[derive(Clone, Copy)]
struct RawIntArray<'a> {
    tag: u16,
    ty: u16,
    count: u64,
    bytes: &'a [u8],
}

impl RawIntArray<'_> {
    #[inline]
    fn decode_u64(&self, bo: ByteOrder, i: usize) -> u64 {
        match self.ty {
            TYPE_SHORT => {
                let s = &self.bytes[i * 2..i * 2 + 2];
                let arr = [s[0], s[1]];
                match bo {
                    ByteOrder::Little => u16::from_le_bytes(arr) as u64,
                    ByteOrder::Big => u16::from_be_bytes(arr) as u64,
                }
            }
            TYPE_LONG | TYPE_IFD => {
                let s = &self.bytes[i * 4..i * 4 + 4];
                let arr = [s[0], s[1], s[2], s[3]];
                match bo {
                    ByteOrder::Little => u32::from_le_bytes(arr) as u64,
                    ByteOrder::Big => u32::from_be_bytes(arr) as u64,
                }
            }
            TYPE_LONG8 | TYPE_IFD8 => {
                let s = &self.bytes[i * 8..i * 8 + 8];
                let arr = [s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]];
                match bo {
                    ByteOrder::Little => u64::from_le_bytes(arr),
                    ByteOrder::Big => u64::from_be_bytes(arr),
                }
            }
            _ => unreachable!(),
        }
    }

    #[inline]
    fn decode_u32(&self, bo: ByteOrder, i: usize) -> Result<u32, TiffError> {
        let v = self.decode_u64(bo, i);
        u32::try_from(v).map_err(|_| TiffError::Corrupt {
            what: "tile byte count exceeds u32",
            tag: Some(self.tag),
            ifd_offset: None,
        })
    }
}

struct TagEntry {
    tag: u16,
    ty: u16,
    count: u64,
    /// Byte offset in file where the tag values reside (either inline inside IFD or out-of-line).
    value_offset: u64,
}

impl TagEntry {
    fn read_u64_scalar(&self, r: &Reader<'_>) -> Result<u64, Fault> {
        if self.count == 0 {
            return Err(TiffError::corrupt("empty scalar integer tag").into());
        }
        match self.ty {
            TYPE_SHORT => Ok(r.u16_at(self.value_offset)? as u64),
            TYPE_LONG | TYPE_IFD => Ok(r.u32_at(self.value_offset)? as u64),
            TYPE_LONG8 | TYPE_IFD8 => r.u64_at(self.value_offset),
            _ => Err(TiffError::corrupt("unexpected scalar integer tag type").into()),
        }
    }

    fn read_int_array<'a, T: TiffScalar>(
        &self,
        r: &Reader<'a>,
        max_tag_array_bytes: u64,
    ) -> Result<RawIntArray<'a>, Fault> {
        let wire_sz = T::wire_size(self.ty)?;
        let wire_bytes = self.count.saturating_mul(wire_sz);
        if self.count.checked_mul(wire_sz).is_none() || wire_bytes > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", wire_bytes, max_tag_array_bytes).into(),
            );
        }
        let out_elem_sz = core::mem::size_of::<T>() as u64;
        let out_bytes = self.count.saturating_mul(out_elem_sz);
        if self.count.checked_mul(out_elem_sz).is_none() || out_bytes > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", out_bytes, max_tag_array_bytes).into(),
            );
        }
        let bytes = r.need(self.value_offset, wire_bytes)?;
        Ok(RawIntArray {
            tag: self.tag,
            ty: self.ty,
            count: self.count,
            bytes,
        })
    }

    fn read_typed_vec<T: TiffScalar>(
        &self,
        r: &Reader<'_>,
        max_tag_array_bytes: u64,
    ) -> Result<Vec<T>, Fault> {
        let wire_sz = T::wire_size(self.ty)?;
        let wire_bytes = self.count.saturating_mul(wire_sz);
        if self.count.checked_mul(wire_sz).is_none() || wire_bytes > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", wire_bytes, max_tag_array_bytes).into(),
            );
        }
        let out_elem_sz = core::mem::size_of::<T>() as u64;
        let out_bytes = self.count.saturating_mul(out_elem_sz);
        if self.count.checked_mul(out_elem_sz).is_none() || out_bytes > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", out_bytes, max_tag_array_bytes).into(),
            );
        }
        let bytes = r.need(self.value_offset, wire_bytes)?;
        let mut out = Vec::with_capacity(self.count as usize);
        T::decode_slice(self.ty, r.bo, bytes, &mut out)?;
        Ok(out)
    }

    fn read_ascii<'a>(
        &self,
        r: &Reader<'a>,
        max_tag_array_bytes: u64,
    ) -> Result<Cow<'a, str>, Fault> {
        if !matches!(self.ty, TYPE_ASCII | TYPE_BYTE | TYPE_UNDEFINED) {
            return Err(TiffError::corrupt("unexpected TIFF field type for ASCII tag").into());
        }
        if self.count > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", self.count, max_tag_array_bytes).into(),
            );
        }
        let bytes = r.need(self.value_offset, self.count)?;
        let trimmed = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
        Ok(String::from_utf8_lossy(trimmed))
    }

    fn read_bytes(&self, r: &Reader<'_>, max_tag_array_bytes: u64) -> Result<Box<[u8]>, Fault> {
        if self.count > max_tag_array_bytes {
            return Err(
                TiffError::limit("max_tag_array_bytes", self.count, max_tag_array_bytes).into(),
            );
        }
        let bytes = r.need(self.value_offset, self.count)?;
        Ok(bytes.to_vec().into_boxed_slice())
    }

    fn read_rationals(
        &self,
        r: &Reader<'_>,
        max_tag_array_bytes: u64,
    ) -> Result<Vec<(u32, u32)>, Fault> {
        if self.ty != TYPE_RATIONAL {
            return Err(TiffError::corrupt("unexpected TIFF field type for RATIONAL tag").into());
        }
        let total = self.count.saturating_mul(8);
        if self.count.checked_mul(8).is_none() || total > max_tag_array_bytes {
            return Err(TiffError::limit("max_tag_array_bytes", total, max_tag_array_bytes).into());
        }
        let bytes = r.need(self.value_offset, total)?;
        let mut out = Vec::with_capacity(self.count as usize);
        for chunk in bytes.as_chunks::<8>().0 {
            let num_bytes = [chunk[0], chunk[1], chunk[2], chunk[3]];
            let den_bytes = [chunk[4], chunk[5], chunk[6], chunk[7]];
            let (num, den) = match r.bo {
                ByteOrder::Little => (u32::from_le_bytes(num_bytes), u32::from_le_bytes(den_bytes)),
                ByteOrder::Big => (u32::from_be_bytes(num_bytes), u32::from_be_bytes(den_bytes)),
            };
            out.push((num, den));
        }
        Ok(out)
    }
}

fn geo_key_short(
    tiff_tag_loc: u16,
    count: u16,
    val_or_offset: u16,
    raw_keys: &[u16],
    values_start: usize,
) -> Result<u16, TiffError> {
    if count != 1 {
        return Err(TiffError::Corrupt {
            what: "scalar SHORT GeoKey must have count 1",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        });
    }
    if tiff_tag_loc == 0 {
        return Ok(val_or_offset);
    }
    if tiff_tag_loc == TAG_GEO_KEY_DIRECTORY {
        return raw_keys
            .get(val_or_offset as usize)
            .filter(|_| val_or_offset as usize >= values_start)
            .copied()
            .ok_or(TiffError::Corrupt {
                what: "SHORT GeoKey offset out of bounds of GeoKeyDirectory",
                tag: Some(TAG_GEO_KEY_DIRECTORY),
                ifd_offset: None,
            });
    }
    Err(TiffError::Corrupt {
        what: "scalar SHORT GeoKey must use inline location 0 or GeoKeyDirectory",
        tag: Some(TAG_GEO_KEY_DIRECTORY),
        ifd_offset: None,
    })
}

fn geo_key_double(
    tiff_tag_loc: u16,
    count: u16,
    val_or_offset: u16,
    double_params: &[f64],
) -> Result<f64, TiffError> {
    if tiff_tag_loc != TAG_GEO_DOUBLE_PARAMS || count != 1 {
        return Err(TiffError::Corrupt {
            what: "scalar DOUBLE GeoKey must reference GeoDoubleParams with count 1",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        });
    }
    double_params
        .get(val_or_offset as usize)
        .copied()
        .ok_or(TiffError::Corrupt {
            what: "DOUBLE GeoKey offset out of bounds of GeoDoubleParams",
            tag: Some(TAG_GEO_DOUBLE_PARAMS),
            ifd_offset: None,
        })
}

fn geo_key_ascii(
    tiff_tag_loc: u16,
    count: u16,
    val_or_offset: u16,
    ascii_params: Option<&[u8]>,
) -> Result<Option<String>, TiffError> {
    if tiff_tag_loc != TAG_GEO_ASCII_PARAMS {
        return Err(TiffError::Corrupt {
            what: "ASCII GeoKey must reference GeoAsciiParams",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        });
    }
    let bytes = ascii_params.ok_or(TiffError::Corrupt {
        what: "ASCII GeoKey references missing GeoAsciiParams",
        tag: Some(TAG_GEO_ASCII_PARAMS),
        ifd_offset: None,
    })?;
    let start = val_or_offset as usize;
    let slice = start
        .checked_add(count as usize)
        .and_then(|end| bytes.get(start..end))
        .ok_or(TiffError::Corrupt {
            what: "ASCII GeoKey slice out of bounds of GeoAsciiParams",
            tag: Some(TAG_GEO_ASCII_PARAMS),
            ifd_offset: None,
        })?;
    let up_to_nul = slice.split(|&b| b == 0).next().unwrap_or(slice);
    let text = String::from_utf8_lossy(up_to_nul);
    let trimmed = text.trim_end_matches('|').trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn parse_geo_keys(
    raw_keys: &[u16],
    double_params: &[f64],
    ascii_params: Option<&[u8]>,
) -> Result<GeoKeys, TiffError> {
    if raw_keys.len() < 4 {
        return Err(TiffError::Corrupt {
            what: "GeoKeyDirectory header shorter than 4 entries",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        });
    }
    let num_keys = raw_keys[3] as usize;
    let required_len = num_keys
        .checked_mul(4)
        .and_then(|n| n.checked_add(4))
        .ok_or(TiffError::Corrupt {
            what: "GeoKeyDirectory length overflow",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        })?;
    if raw_keys.len() < required_len {
        return Err(TiffError::Corrupt {
            what: "GeoKeyDirectory truncated before declared key count",
            tag: Some(TAG_GEO_KEY_DIRECTORY),
            ifd_offset: None,
        });
    }

    let mut gk = GeoKeys::default();
    for entry in raw_keys[4..required_len].as_chunks::<4>().0 {
        let key_id = entry[0];
        let tiff_tag_loc = entry[1];
        let count = entry[2];
        let val_or_offset = entry[3];

        let get_short =
            || geo_key_short(tiff_tag_loc, count, val_or_offset, raw_keys, required_len);
        let get_double = || geo_key_double(tiff_tag_loc, count, val_or_offset, double_params);
        let get_ascii = || geo_key_ascii(tiff_tag_loc, count, val_or_offset, ascii_params);

        match key_id {
            GEOKEY_GT_MODEL_TYPE => gk.model_type = Some(get_short()?),
            GEOKEY_GT_RASTER_TYPE => gk.raster_type = Some(get_short()?),
            GEOKEY_GT_CITATION => gk.gt_citation = get_ascii()?,
            GEOKEY_GEOGRAPHIC_TYPE => gk.geographic_type = Some(get_short()?),
            GEOKEY_GEOG_GEODETIC_DATUM => gk.geodetic_datum = Some(get_short()?),
            GEOKEY_GEOG_PRIME_MERIDIAN => gk.prime_meridian = Some(get_short()?),
            GEOKEY_GEOG_ANGULAR_UNITS => gk.geog_angular_units = Some(get_short()?),
            GEOKEY_GEOG_ELLIPSOID => gk.ellipsoid = Some(get_short()?),
            GEOKEY_GEOG_SEMI_MAJOR_AXIS => gk.semi_major_axis = Some(get_double()?),
            GEOKEY_GEOG_SEMI_MINOR_AXIS => gk.semi_minor_axis = Some(get_double()?),
            GEOKEY_GEOG_INV_FLATTENING => gk.inv_flattening = Some(get_double()?),
            GEOKEY_GEOG_PRIME_MERIDIAN_LONG => gk.prime_meridian_long = Some(get_double()?),
            GEOKEY_PROJECTED_CS_TYPE => gk.projected_cs_type = Some(get_short()?),
            GEOKEY_PCS_CITATION => gk.pcs_citation = get_ascii()?,
            GEOKEY_PROJECTION => gk.projection_code = Some(get_short()?),
            GEOKEY_PROJ_COORD_TRANS => gk.proj_coord_trans = Some(get_short()?),
            GEOKEY_PROJ_LINEAR_UNITS => gk.proj_linear_units = Some(get_short()?),
            GEOKEY_PROJ_STD_PARALLEL_1 => gk.std_parallel_1 = Some(get_double()?),
            GEOKEY_PROJ_STD_PARALLEL_2 => gk.std_parallel_2 = Some(get_double()?),
            GEOKEY_PROJ_NAT_ORIGIN_LONG => gk.nat_origin_long = Some(get_double()?),
            GEOKEY_PROJ_NAT_ORIGIN_LAT => gk.nat_origin_lat = Some(get_double()?),
            GEOKEY_PROJ_FALSE_EASTING => gk.false_easting = Some(get_double()?),
            GEOKEY_PROJ_FALSE_NORTHING => gk.false_northing = Some(get_double()?),
            GEOKEY_PROJ_FALSE_ORIGIN_LONG => gk.false_origin_long = Some(get_double()?),
            GEOKEY_PROJ_FALSE_ORIGIN_LAT => gk.false_origin_lat = Some(get_double()?),
            GEOKEY_PROJ_FALSE_ORIGIN_EASTING => gk.false_origin_easting = Some(get_double()?),
            GEOKEY_PROJ_FALSE_ORIGIN_NORTHING => gk.false_origin_northing = Some(get_double()?),
            GEOKEY_PROJ_CENTER_LONG => gk.center_long = Some(get_double()?),
            GEOKEY_PROJ_CENTER_LAT => gk.center_lat = Some(get_double()?),
            GEOKEY_PROJ_CENTER_EASTING => gk.center_easting = Some(get_double()?),
            GEOKEY_PROJ_CENTER_NORTHING => gk.center_northing = Some(get_double()?),
            GEOKEY_PROJ_SCALE_AT_NAT_ORIGIN => gk.scale_at_nat_origin = Some(get_double()?),
            GEOKEY_PROJ_SCALE_AT_CENTER => gk.scale_at_center = Some(get_double()?),
            GEOKEY_PROJ_AZIMUTH_ANGLE => gk.azimuth_angle = Some(get_double()?),
            GEOKEY_PROJ_STRAIGHT_VERT_POLE_LONG => gk.straight_vert_pole_long = Some(get_double()?),
            GEOKEY_PROJ_RECTIFIED_GRID_ANGLE => gk.rectified_grid_angle = Some(get_double()?),
            GEOKEY_VERTICAL_CS_TYPE => gk.vertical_type = Some(get_short()?),
            GEOKEY_VERTICAL_UNITS => gk.vertical_units = Some(get_short()?),
            _ => {}
        }
    }
    Ok(gk)
}

fn parse_ifd_entries(
    r: &Reader<'_>,
    ifd_offset: u64,
    is_bigtiff: bool,
    max_ifd_entries: u64,
) -> Result<(Vec<TagEntry>, u64), Fault> {
    let (num_entries, entries_start, entry_size, inline_limit) = if is_bigtiff {
        let n = r.u64_at(ifd_offset)?;
        (n, ifd_offset + 8, 20u64, 8u64)
    } else {
        let n = r.u16_at(ifd_offset)? as u64;
        (n, ifd_offset + 2, 12u64, 4u64)
    };

    if num_entries > max_ifd_entries {
        return Err(TiffError::limit("max_ifd_entries", num_entries, max_ifd_entries).into());
    }
    let entries_bytes = num_entries
        .checked_mul(entry_size)
        .ok_or(TiffError::corrupt("IFD entries byte size overflow"))?;
    let next_ifd_pos = entries_start
        .checked_add(entries_bytes)
        .ok_or(TiffError::corrupt("IFD offset overflow"))?;
    let next_ifd_size = if is_bigtiff { 8u64 } else { 4u64 };
    let total_ifd_bytes = next_ifd_pos
        .checked_sub(ifd_offset)
        .and_then(|d| d.checked_add(next_ifd_size))
        .ok_or(TiffError::corrupt("IFD size overflow"))?;
    let _ = r.need(ifd_offset, total_ifd_bytes)?;

    let mut entries = Vec::with_capacity(num_entries as usize);
    for i in 0..num_entries {
        let off = entries_start + i * entry_size;
        let tag = r.u16_at(off)?;
        let ty = r.u16_at(off + 2)?;
        let (count, val_field_off) = if is_bigtiff {
            (r.u64_at(off + 4)?, off + 12)
        } else {
            (r.u32_at(off + 4)? as u64, off + 8)
        };
        let total_bytes = type_size(ty).unwrap_or(0).saturating_mul(count);
        let value_offset = if total_bytes <= inline_limit {
            val_field_off
        } else if is_bigtiff {
            r.u64_at(val_field_off)?
        } else {
            r.u32_at(val_field_off)? as u64
        };
        entries.push(TagEntry {
            tag,
            ty,
            count,
            value_offset,
        });
    }

    let next_ifd = if is_bigtiff {
        r.u64_at(next_ifd_pos)?
    } else {
        r.u32_at(next_ifd_pos)? as u64
    };

    Ok((entries, next_ifd))
}

/// Parse a TIFF/BigTIFF header, every image IFD, GeoKeys, and block tables from a contiguous
/// file prefix (an `mmap`, a whole file, or a large enough initial Range GET), using
/// [`ParseLimits::default`].
///
/// For custom limits use [`parse_cog_with_limits`]; for incremental fetching use [`HeaderBuffer`].
///
/// # Errors
///
/// [`TiffError::Truncated`] when an IFD or tag array lies beyond `bytes.len()` (retry with a
/// longer prefix); any other [`TiffError`] for invalid or unsupported input.
pub fn parse_cog(bytes: &[u8]) -> Result<CogIndex, TiffError> {
    parse_cog_with_limits(bytes, &ParseLimits::default())
}

/// Parse a TIFF/BigTIFF header, every image IFD, GeoKeys, and block tables from a contiguous
/// file prefix under explicit [`ParseLimits`].
///
/// [`parse_cog`] calls this with [`ParseLimits::default`]. For incremental fetching over Range
/// GETs use [`HeaderBuffer`] instead.
///
/// # Errors
///
/// [`TiffError::Truncated`] when an IFD or tag array lies beyond `bytes.len()` (retry with a
/// longer prefix); [`TiffError::LimitExceeded`] past `limits`; any other [`TiffError`] for
/// invalid or unsupported input.
pub fn parse_cog_with_limits(bytes: &[u8], limits: &ParseLimits) -> Result<CogIndex, TiffError> {
    match parse_inner(Backing::Contiguous(bytes), limits)? {
        Ok(index) => Ok(index),
        // A contiguous backing reports shortfalls as `Truncated` itself; never reached.
        Err(missing) => Err(TiffError::Truncated {
            required: missing.iter().map(|r| r.end()).max().unwrap_or(0),
            available: bytes.len() as u64,
        }),
    }
}

/// [`HeaderBuffer::parse`] backend: `Ok(Err(ranges))` lists what to fetch next (unsorted,
/// possibly overlapping resident bytes).
pub(crate) fn parse_sparse(
    chunks: &[(u64, Vec<u8>)],
    limits: &ParseLimits,
) -> Result<Result<CogIndex, Vec<ByteRange>>, TiffError> {
    parse_inner(Backing::Sparse(chunks), limits)
}

struct TiffHeader<'a> {
    reader: Reader<'a>,
    variant: TiffVariant,
    first_ifd: u64,
}

impl TiffHeader<'_> {
    fn is_bigtiff(&self) -> bool {
        self.variant == TiffVariant::Big
    }
}

fn parse_tiff_header(backing: Backing<'_>) -> Result<TiffHeader<'_>, Fault> {
    let hdr = backing.need(0, 8)?;
    let header_bytes: [u8; 8] = [
        hdr[0], hdr[1], hdr[2], hdr[3], hdr[4], hdr[5], hdr[6], hdr[7],
    ];
    let bo = match &hdr[0..2] {
        b"II" => ByteOrder::Little,
        b"MM" => ByteOrder::Big,
        _ => {
            return Err(TiffError::InvalidHeader {
                bytes: header_bytes,
            }
            .into());
        }
    };
    let reader = Reader { backing, bo };
    let magic = reader.u16_at(2)?;
    let (variant, first_ifd) = match magic {
        42 => (TiffVariant::Classic, reader.u32_at(4)? as u64),
        43 => {
            let offset_size = reader.u16_at(4)?;
            let zero = reader.u16_at(6)?;
            if offset_size != 8 || zero != 0 {
                return Err(TiffError::InvalidHeader {
                    bytes: header_bytes,
                }
                .into());
            }
            (TiffVariant::Big, reader.u64_at(8)?)
        }
        _ => {
            return Err(TiffError::InvalidHeader {
                bytes: header_bytes,
            }
            .into());
        }
    };
    Ok(TiffHeader {
        reader,
        variant,
        first_ifd,
    })
}

/// Cross-IFD state accumulated while walking the TIFF IFD chain.
struct CogParseState {
    /// Accepted image IFDs; the first is the full-resolution image.
    ifds: Vec<Ifd>,
    mask_ifds: Vec<MaskIfd>,
    geo_keys: GeoKeys,
    nodata: Option<Nodata>,
    gdal_metadata_xml: Option<String>,
    color_map: Option<Vec<[u8; 4]>>,
    tiepoints: Vec<f64>,
    /// Per-band records built (and charged) by `charge_index_finalization`.
    bands: Option<Vec<OwnedBand>>,
    /// Transform and size of the full-resolution image, scaled for each overview.
    base_transform: Option<PixelTransform>,
    base_size: (u32, u32),
    georef: GeorefSource,
    rpc: RpcState,
    total_meta_bytes: usize,
    parsed_tag_bytes: usize,
    /// Byte budget applied independently to `total_meta_bytes` and `parsed_tag_bytes`.
    meta_limit: usize,
    max_tag_array_bytes: u64,
    max_jpeg_tables_bytes: usize,
}

impl CogParseState {
    fn new(limits: &ParseLimits) -> Self {
        Self::with_budget(limits, 0, 0)
    }

    /// State that continues charging against an existing budget (e.g. across GTG grids), so the
    /// limit bounds the aggregate of every index built from one traversal.
    fn with_budget(limits: &ParseLimits, parsed_tag_bytes: usize, total_meta_bytes: usize) -> Self {
        Self {
            ifds: Vec::with_capacity(8),
            mask_ifds: Vec::new(),
            geo_keys: GeoKeys::default(),
            nodata: None,
            gdal_metadata_xml: None,
            color_map: None,
            tiepoints: Vec::new(),
            bands: None,
            base_transform: None,
            base_size: (0, 0),
            georef: GeorefSource::None,
            rpc: RpcState::Absent,
            total_meta_bytes,
            parsed_tag_bytes,
            meta_limit: limits.max_metadata_bytes,
            max_tag_array_bytes: limits.max_tag_array_bytes,
            max_jpeg_tables_bytes: limits.max_jpeg_tables_bytes,
        }
    }

    fn charge_tag(&mut self, count: u64, out_elem_bytes: usize) -> Result<(), TiffError> {
        let requested_u64 = count.saturating_mul(out_elem_bytes as u64);
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(out_elem_bytes))
            .ok_or_else(|| {
                TiffError::limit(
                    "max_metadata_bytes",
                    (self.parsed_tag_bytes as u64).saturating_add(requested_u64),
                    self.meta_limit as u64,
                )
            })?;
        self.parsed_tag_bytes = self.parsed_tag_bytes.saturating_add(bytes);
        if self.parsed_tag_bytes > self.meta_limit {
            return Err(TiffError::limit(
                "max_metadata_bytes",
                self.parsed_tag_bytes as u64,
                self.meta_limit as u64,
            ));
        }
        Ok(())
    }

    fn charge_meta_bytes(&mut self, bytes: usize) -> Result<(), TiffError> {
        self.total_meta_bytes = self.total_meta_bytes.saturating_add(bytes);
        if self.total_meta_bytes > self.meta_limit {
            return Err(TiffError::limit(
                "max_metadata_bytes",
                self.total_meta_bytes as u64,
                self.meta_limit as u64,
            ));
        }
        Ok(())
    }

    /// Build the per-band records `finalize_cog_index` returns, charging their storage (the
    /// `BandInfo` array plus every retained metadata/description string) before it exists.
    /// Shared by every traversal so the budget is accounted identically. (The raw
    /// `GDAL_METADATA` text is not retained by the index itself; callers that return a copy,
    /// like the GTG grid parser, charge that copy separately.)
    fn charge_index_finalization(&mut self) -> Result<(), TiffError> {
        let n_bands = self
            .ifds
            .first()
            .map_or(0, |i| usize::from(i.layout.samples_per_pixel));
        self.charge_meta_bytes(n_bands.saturating_mul(core::mem::size_of::<OwnedBand>()))?;
        let mut bands = vec![OwnedBand::default(); n_bands];
        if let Some(xml) = &self.gdal_metadata_xml {
            let mut remaining = self.meta_limit.saturating_sub(self.total_meta_bytes);
            let before = remaining;
            let res = parse_gdal_metadata(xml, &mut bands, &mut remaining, self.meta_limit);
            self.total_meta_bytes = self.total_meta_bytes.saturating_add(before - remaining);
            res?;
        }
        self.bands = Some(bands);
        Ok(())
    }
}

/// GeoTIFF georeferencing tags decoded from a single IFD (only populated on the first image IFD).
#[derive(Default)]
struct RawIfdGeoref {
    rpc_present: bool,
    pixel_scale: Option<Vec<f64>>,
    tiepoint: Option<Vec<f64>>,
    model_transform: Option<Vec<f64>>,
    raw_geo_keys: Option<Vec<u16>>,
    double_params: Vec<f64>,
    ascii_params: Option<Box<[u8]>>,
}

/// All raw tag values decoded from a single IFD before validation and layout resolution.
struct RawIfdTags<'a> {
    rpc_tag_doubles: Option<Vec<f64>>,
    subfile_type: u32,
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    samples_per_pixel: u16,
    planar_config: PlanarConfig,
    compression: Compression,
    lerc_additional: u64,
    predictor: Predictor,
    photometric: u16,
    ycbcr_subsampling: Option<[u16; 2]>,
    ycbcr_coefficients: Option<[(u32, u32); 3]>,
    reference_black_white: Option<[(u32, u32); 6]>,
    ycbcr_tags_invalid: bool,
    extra_samples: Vec<u16>,
    jpeg_tables: Option<Box<[u8]>>,
    bits_per_sample: Option<Vec<u16>>,
    sample_format: Option<Vec<u16>>,
    tile_offsets: Option<RawIntArray<'a>>,
    tile_byte_counts: Option<RawIntArray<'a>>,
    strip_offsets: Option<RawIntArray<'a>>,
    strip_byte_counts: Option<RawIntArray<'a>>,
    rows_per_strip: u32,
    georef: RawIfdGeoref,
    color_map: Option<Vec<[u8; 4]>>,
    gdal_metadata_xml: Option<String>,
    nodata: Option<Nodata>,
}

impl Default for RawIfdTags<'_> {
    fn default() -> Self {
        Self {
            rpc_tag_doubles: None,
            subfile_type: 0,
            width: 0,
            height: 0,
            tile_width: 0,
            tile_height: 0,
            samples_per_pixel: 1,
            planar_config: PlanarConfig::Chunky,
            compression: Compression::None,
            lerc_additional: 0,
            predictor: Predictor::None,
            photometric: 1,
            ycbcr_subsampling: None,
            ycbcr_coefficients: None,
            reference_black_white: None,
            ycbcr_tags_invalid: false,
            extra_samples: Vec::new(),
            jpeg_tables: None,
            bits_per_sample: None,
            sample_format: None,
            tile_offsets: None,
            tile_byte_counts: None,
            strip_offsets: None,
            strip_byte_counts: None,
            rows_per_strip: 0,
            georef: RawIfdGeoref::default(),
            color_map: None,
            gdal_metadata_xml: None,
            nodata: None,
        }
    }
}

/// Parse a `GDAL_NODATA` ASCII tag string using GDAL / C `strtod` leading-numeric-prefix
/// semantics.
///
/// - Truncates at the first embedded NUL byte and skips leading whitespace.
/// - Accepts optional leading `+` or `-`.
/// - Recognizes case-insensitive `nan`, `inf`, and `infinity` prefixes (provided the
///   immediately following byte is not ASCII alphabetic, so words like `"info"` are not
///   misread as infinity).
/// - Accepts one decimal point or comma. Like GDAL's `CPLAtofM`, a comma must occur
///   within the first 50 bytes, including leading whitespace and sign. A second
///   separator ends the number, so `"1,234.56"` yields `1.234`.
/// - Includes an optional `e` or `E` exponent only if its optional sign is followed by digits.
/// - Returns `None` when the string is empty or has no numeric prefix (e.g. `"none"`).
#[must_use]
pub fn parse_gdal_nodata(raw: &str) -> Option<f64> {
    let raw = raw.split('\0').next().unwrap_or(raw);
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let (neg, sign_len) = match bytes[0] {
        b'-' => (true, 1usize),
        b'+' => (false, 1usize),
        _ => (false, 0usize),
    };
    let rbytes = &bytes[sign_len..];
    if rbytes.is_empty() {
        return None;
    }

    let starts_keyword = |kw: &[u8]| -> bool {
        rbytes
            .get(..kw.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(kw))
            && rbytes
                .get(kw.len())
                .is_none_or(|b| !b.is_ascii_alphabetic())
    };

    if starts_keyword(b"nan") {
        return Some(f64::NAN);
    }
    if starts_keyword(b"infinity") || starts_keyword(b"inf") {
        return Some(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }

    let mut i = 0usize;
    let mut has_digits = false;

    while i < rbytes.len() && rbytes[i].is_ascii_digit() {
        has_digits = true;
        i += 1;
    }
    // CPLAtofM defaults to a dot if its 50-byte delimiter search finds nothing.
    let separator_pos = raw.len() - rbytes.len() + i;
    let decimal_comma = rbytes.get(i) == Some(&b',') && separator_pos < 50;
    if decimal_comma || rbytes.get(i) == Some(&b'.') {
        i += 1;
        while i < rbytes.len() && rbytes[i].is_ascii_digit() {
            has_digits = true;
            i += 1;
        }
    }
    if !has_digits {
        return None;
    }

    if i < rbytes.len() && matches!(rbytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < rbytes.len() && matches!(rbytes[j], b'+' | b'-') {
            j += 1;
        }
        let exp_digits_start = j;
        while j < rbytes.len() && rbytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digits_start {
            i = j;
        }
    }

    let prefix = &trimmed[..sign_len + i];
    if decimal_comma {
        prefix.replace(',', ".").parse().ok()
    } else {
        prefix.parse().ok()
    }
}

#[inline]
fn to_u32(v: u64) -> Result<u32, TiffError> {
    u32::try_from(v).map_err(|_| TiffError::corrupt("IFD integer tag exceeds u32::MAX"))
}

#[inline]
fn to_u16(v: u64) -> Result<u16, TiffError> {
    u16::try_from(v).map_err(|_| TiffError::corrupt("IFD integer tag exceeds u16::MAX"))
}

/// Decode every entry of one IFD. Out-of-line values that are not resident are appended to
/// `missing` (the tag keeps its default) so one pass reports every knowable range.
fn decode_ifd_tags<'a>(
    r: &Reader<'a>,
    entries: &[TagEntry],
    state: &mut CogParseState,
    is_first_image_ifd: bool,
    ifd_offset: u64,
    missing: &mut Vec<ByteRange>,
) -> Result<RawIfdTags<'a>, TiffError> {
    let mut raw = RawIfdTags::default();
    // Reject duplicate array/metadata tags within the same IFD (disallowed by TIFF 6.0 §2,
    // prevents transient CPU & allocation amplification from repeated value_offset=0 reads).
    let mut seen_tags_mask: u64 = 0;
    for entry in entries {
        if let Some(bit) = recognized_tag_bit(entry.tag) {
            let mask = 1u64 << bit;
            if (seen_tags_mask & mask) != 0 {
                return Err(TiffError::corrupt("duplicate TIFF tag in IFD")
                    .in_ifd(Some(entry.tag), ifd_offset));
            }
            seen_tags_mask |= mask;
        }
        match decode_tag(r, entry, state, &mut raw, is_first_image_ifd) {
            Ok(()) => {}
            Err(Fault::Missing(range)) => missing.push(range),
            Err(Fault::Error(e)) => return Err(e.in_ifd(Some(entry.tag), ifd_offset)),
        }
    }
    Ok(raw)
}

/// Returns `Ok(true)` when the IFD has at most one `NewSubfileType` (absent means 0) with neither
/// the reduced-resolution (1) nor transparency-mask (4) bit set.
///
/// Propagates `Err(range)` when an out-of-line `NewSubfileType` value is not yet resident so an
/// incremental parse requests it instead of misclassifying the page. Anything unusual (duplicate
/// tag, non-integer type, or out-of-range value) returns `Ok(false)` so the normal decode path
/// decides.
fn is_ignored_secondary_page(r: &Reader<'_>, entries: &[TagEntry]) -> Result<bool, ByteRange> {
    let mut it = entries.iter().filter(|e| e.tag == TAG_NEW_SUBFILE_TYPE);
    let Some(entry) = it.next() else {
        return Ok(true);
    };
    if it.next().is_some() {
        return Ok(false);
    }
    match entry.read_u64_scalar(r) {
        Ok(v) => Ok(to_u32(v).is_ok_and(|v| (v & 5) == 0)),
        Err(Fault::Missing(range)) => Err(range),
        Err(Fault::Error(_)) => Ok(false),
    }
}

fn decode_tag<'a>(
    r: &Reader<'a>,
    entry: &TagEntry,
    state: &mut CogParseState,
    raw: &mut RawIfdTags<'a>,
    is_first_image_ifd: bool,
) -> Result<(), Fault> {
    let max_tag_bytes = state.max_tag_array_bytes;
    match entry.tag {
        TAG_NEW_SUBFILE_TYPE => raw.subfile_type = to_u32(entry.read_u64_scalar(r)?)?,
        TAG_IMAGE_WIDTH => raw.width = to_u32(entry.read_u64_scalar(r)?)?,
        TAG_IMAGE_LENGTH => raw.height = to_u32(entry.read_u64_scalar(r)?)?,
        TAG_BITS_PER_SAMPLE => {
            state.charge_tag(entry.count, 2)?;
            raw.bits_per_sample = Some(entry.read_typed_vec::<u16>(r, max_tag_bytes)?);
        }
        TAG_COMPRESSION => {
            raw.compression = Compression::from_code(to_u16(entry.read_u64_scalar(r)?)?);
        }
        TAG_PHOTOMETRIC => raw.photometric = to_u16(entry.read_u64_scalar(r)?)?,
        TAG_FILL_ORDER => {
            // TIFF 6.0 defaults to MSB-first. Validate before images and masks diverge.
            if entry.ty != TYPE_SHORT || entry.count != 1 {
                return Err(TiffError::corrupt("FillOrder must be a single SHORT").into());
            }
            match r.u16_at(entry.value_offset)? {
                1 => {}
                2 => return Err(Unsupported::FillOrder(2).into()),
                _ => return Err(TiffError::corrupt("invalid FillOrder").into()),
            }
        }
        TAG_YCBCR_COEFFICIENTS => {
            if entry.ty == TYPE_RATIONAL && entry.count == 3 {
                let vals = entry.read_rationals(r, max_tag_bytes)?;
                raw.ycbcr_coefficients = Some([vals[0], vals[1], vals[2]]);
            } else {
                raw.ycbcr_tags_invalid = true;
            }
        }
        TAG_YCBCR_SUBSAMPLING => {
            if entry.ty == TYPE_SHORT && entry.count == 2 {
                let vals = entry.read_typed_vec::<u16>(r, max_tag_bytes)?;
                raw.ycbcr_subsampling = Some([vals[0], vals[1]]);
            } else {
                raw.ycbcr_tags_invalid = true;
            }
        }
        TAG_REFERENCE_BLACK_WHITE => {
            if entry.ty == TYPE_RATIONAL && entry.count == 6 {
                let vals = entry.read_rationals(r, max_tag_bytes)?;
                raw.reference_black_white =
                    Some([vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]]);
            } else {
                raw.ycbcr_tags_invalid = true;
            }
        }
        TAG_COLOR_MAP
            if is_first_image_ifd
                && state.color_map.is_none()
                && raw.color_map.is_none()
                && entry.count > 0
                && entry.count.is_multiple_of(3)
                && entry.count <= 3 * 65_536 =>
        {
            state.charge_tag(entry.count, 2)?;
            let vals = entry.read_typed_vec::<u16>(r, max_tag_bytes)?;
            let n = vals.len() / 3;
            // Match GDAL: when all entries fit in 0..=255, treat the ColorMap as an unscaled
            // 8-bit palette rather than shifting every channel to 0 via `>> 8`.
            let unscaled_8bit = vals.iter().all(|&v| v <= 255);
            let scale = |v: u16| {
                if unscaled_8bit {
                    v as u8
                } else {
                    (v >> 8) as u8
                }
            };
            let mut lut = Vec::with_capacity(n);
            for i in 0..n {
                let r_c = scale(vals[i]);
                let g_c = scale(vals[n + i]);
                let b_c = scale(vals[2 * n + i]);
                lut.push([r_c, g_c, b_c, 255]);
            }
            if !lut.is_empty() {
                raw.color_map = Some(lut);
            }
        }
        TAG_STRIP_OFFSETS => {
            state.charge_tag(entry.count, 8)?;
            raw.strip_offsets = Some(entry.read_int_array::<u64>(r, max_tag_bytes)?);
        }
        TAG_SAMPLES_PER_PIXEL => {
            raw.samples_per_pixel = to_u16(entry.read_u64_scalar(r)?)?;
        }
        TAG_ROWS_PER_STRIP => {
            raw.rows_per_strip = entry.read_u64_scalar(r)?.min(u32::MAX as u64) as u32;
        }
        TAG_STRIP_BYTE_COUNTS => {
            state.charge_tag(entry.count, 4)?;
            raw.strip_byte_counts = Some(entry.read_int_array::<u32>(r, max_tag_bytes)?);
        }
        TAG_PLANAR_CONFIG => {
            raw.planar_config = match entry.read_u64_scalar(r)? {
                1 => PlanarConfig::Chunky,
                2 => PlanarConfig::Planar,
                _ => return Err(TiffError::corrupt("invalid PlanarConfiguration").into()),
            };
        }
        TAG_PREDICTOR => {
            raw.predictor = match to_u16(entry.read_u64_scalar(r)?)? {
                1 => Predictor::None,
                2 => Predictor::HorizontalInt,
                3 => Predictor::FloatingPoint,
                other => return Err(Unsupported::Predictor(other).into()),
            };
        }
        TAG_TILE_WIDTH => raw.tile_width = to_u32(entry.read_u64_scalar(r)?)?,
        TAG_TILE_LENGTH => raw.tile_height = to_u32(entry.read_u64_scalar(r)?)?,
        TAG_TILE_OFFSETS => {
            state.charge_tag(entry.count, 8)?;
            raw.tile_offsets = Some(entry.read_int_array::<u64>(r, max_tag_bytes)?);
        }
        TAG_TILE_BYTE_COUNTS => {
            state.charge_tag(entry.count, 4)?;
            raw.tile_byte_counts = Some(entry.read_int_array::<u32>(r, max_tag_bytes)?);
        }
        TAG_EXTRA_SAMPLES => {
            state.charge_tag(entry.count, 2)?;
            raw.extra_samples = entry.read_typed_vec::<u16>(r, max_tag_bytes)?;
        }
        TAG_SAMPLE_FORMAT => {
            state.charge_tag(entry.count, 2)?;
            raw.sample_format = Some(entry.read_typed_vec::<u16>(r, max_tag_bytes)?);
        }
        TAG_JPEG_TABLES => {
            if !matches!(entry.ty, TYPE_UNDEFINED | TYPE_BYTE) {
                return Err(TiffError::corrupt("unexpected TIFF field type for JPEGTables").into());
            }
            if entry.count > state.max_jpeg_tables_bytes as u64 {
                return Err(TiffError::limit(
                    "max_jpeg_tables_bytes",
                    entry.count,
                    state.max_jpeg_tables_bytes as u64,
                )
                .into());
            }
            state.charge_tag(entry.count, 1)?;
            raw.jpeg_tables = Some(entry.read_bytes(r, max_tag_bytes)?);
        }
        TAG_LERC_PARAMETERS if entry.count >= 2 && entry.count <= 16 => {
            state.charge_tag(entry.count, 8)?;
            match entry.read_typed_vec::<u64>(r, max_tag_bytes) {
                Ok(vals) => {
                    if vals.len() >= 2 {
                        raw.lerc_additional = vals[1];
                    }
                }
                Err(
                    f @ (Fault::Missing(_)
                    | Fault::Error(
                        TiffError::Truncated { .. } | TiffError::LimitExceeded { .. },
                    )),
                ) => {
                    return Err(f);
                }
                // A malformed LercParameters tag leaves plain LERC.
                Err(Fault::Error(_)) => {}
            }
        }
        TAG_RPC_COEFFICIENT if is_first_image_ifd => {
            raw.georef.rpc_present = true;
            if matches!(entry.ty, TYPE_DOUBLE | TYPE_FLOAT) && entry.count == 92 {
                state.charge_tag(entry.count, 8)?;
                raw.rpc_tag_doubles = Some(entry.read_typed_vec::<f64>(r, max_tag_bytes)?);
            }
        }
        TAG_MODEL_PIXEL_SCALE if is_first_image_ifd => {
            if entry.count != 3 {
                return Err(
                    TiffError::corrupt("ModelPixelScale must have exactly 3 values").into(),
                );
            }
            state.charge_tag(entry.count, 8)?;
            raw.georef.pixel_scale = Some(entry.read_typed_vec::<f64>(r, max_tag_bytes)?);
        }
        TAG_MODEL_TIEPOINT if is_first_image_ifd => {
            if entry.count == 0 || !entry.count.is_multiple_of(6) {
                return Err(TiffError::corrupt(
                    "ModelTiepoint count must be a non-zero multiple of 6",
                )
                .into());
            }
            state.charge_tag(entry.count, 8)?;
            raw.georef.tiepoint = Some(entry.read_typed_vec::<f64>(r, max_tag_bytes)?);
        }
        TAG_MODEL_TRANSFORMATION if is_first_image_ifd => {
            if entry.count != 16 {
                return Err(
                    TiffError::corrupt("ModelTransformation must have exactly 16 values").into(),
                );
            }
            state.charge_tag(entry.count, 8)?;
            raw.georef.model_transform = Some(entry.read_typed_vec::<f64>(r, max_tag_bytes)?);
        }
        TAG_GEO_KEY_DIRECTORY if is_first_image_ifd => {
            state.charge_tag(entry.count, 2)?;
            raw.georef.raw_geo_keys = Some(entry.read_typed_vec::<u16>(r, max_tag_bytes)?);
        }
        TAG_GEO_DOUBLE_PARAMS if is_first_image_ifd => {
            state.charge_tag(entry.count, 8)?;
            raw.georef.double_params = entry.read_typed_vec::<f64>(r, max_tag_bytes)?;
        }
        TAG_GEO_ASCII_PARAMS if is_first_image_ifd => {
            if entry.ty != TYPE_ASCII {
                return Err(
                    TiffError::corrupt("unexpected TIFF field type for GeoAsciiParamsTag").into(),
                );
            }
            state.charge_tag(entry.count, 1)?;
            raw.georef.ascii_params = Some(entry.read_bytes(r, max_tag_bytes)?);
        }
        TAG_GDAL_METADATA if is_first_image_ifd => {
            state.charge_tag(entry.count, 1)?;
            raw.gdal_metadata_xml = Some(entry.read_ascii(r, max_tag_bytes)?.trim().to_owned());
        }
        TAG_GDAL_NODATA if is_first_image_ifd => {
            state.charge_tag(entry.count, 1)?;
            raw.nodata = Nodata::parse(&entry.read_ascii(r, max_tag_bytes)?);
        }
        _ => {}
    }
    Ok(())
}

struct RawBlockTables<'a> {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    rows_per_strip: u32,
    tile_offsets: Option<RawIntArray<'a>>,
    tile_byte_counts: Option<RawIntArray<'a>>,
    strip_offsets: Option<RawIntArray<'a>>,
    strip_byte_counts: Option<RawIntArray<'a>>,
}

struct ResolvedBlockTable {
    block_width: u32,
    block_height: u32,
    tiles_across: u32,
    tiles_down: u32,
    chunking: Chunking,
    tiles: TileTable,
}

/// Pick the tile or strip table (tiles win when `TileWidth`/`TileLength` are set), check it
/// covers the grid, and decode offsets + byte counts directly into `TileTable`.
/// `Ok(None)`: no complete table.
fn resolve_ifd_block_table(
    raw: RawBlockTables<'_>,
    bo: ByteOrder,
    planes: u64,
    bytes_per_pixel: u64,
    short_err: &'static str,
) -> Result<Option<ResolvedBlockTable>, TiffError> {
    let (block_width, block_height, chunking, offsets, byte_counts) =
        if raw.tile_width > 0 && raw.tile_height > 0 {
            let (Some(offs), Some(cnts)) = (raw.tile_offsets, raw.tile_byte_counts) else {
                return Ok(None);
            };
            (raw.tile_width, raw.tile_height, Chunking::Tiles, offs, cnts)
        } else if raw.width > 0
            && raw.height > 0
            && let (Some(offs), Some(cnts)) = (raw.strip_offsets, raw.strip_byte_counts)
        {
            let rps = if raw.rows_per_strip == 0 || raw.rows_per_strip > raw.height {
                raw.height
            } else {
                raw.rows_per_strip
            };
            (
                raw.width,
                rps,
                Chunking::Strips {
                    rows_per_strip: rps,
                },
                offs,
                cnts,
            )
        } else {
            return Ok(None);
        };

    // Tiles can extend beyond the image. Whole-image strips may exceed 2 GiB.
    if matches!(chunking, Chunking::Tiles) {
        let pixels = u64::from(block_width) * u64::from(block_height);
        let bytes = pixels.saturating_mul(bytes_per_pixel);
        if bytes > MAX_TILE_BLOCK_BYTES {
            return Err(TiffError::limit(
                "max_block_bytes",
                bytes,
                MAX_TILE_BLOCK_BYTES,
            ));
        }
    }

    let tiles_across = raw.width.div_ceil(block_width);
    let tiles_down = raw.height.div_ceil(block_height);
    let expected = (tiles_across as u64)
        .checked_mul(tiles_down as u64)
        .and_then(|n| n.checked_mul(planes))
        .ok_or(TiffError::corrupt("tile grid count overflow"))?;
    if offsets.count < expected || byte_counts.count < expected {
        return Err(TiffError::corrupt(short_err));
    }
    let tiles = TileTable::try_from_fn(expected, |i| {
        Ok((offsets.decode_u64(bo, i), byte_counts.decode_u32(bo, i)?))
    })?;
    Ok(Some(ResolvedBlockTable {
        block_width,
        block_height,
        tiles_across,
        tiles_down,
        chunking,
        tiles,
    }))
}

impl<'a> RawIfdTags<'a> {
    /// Move the block-table fields out for [`resolve_ifd_block_table`].
    fn take_block_tables(&mut self) -> RawBlockTables<'a> {
        RawBlockTables {
            width: self.width,
            height: self.height,
            tile_width: self.tile_width,
            tile_height: self.tile_height,
            rows_per_strip: self.rows_per_strip,
            tile_offsets: self.tile_offsets.take(),
            tile_byte_counts: self.tile_byte_counts.take(),
            strip_offsets: self.strip_offsets.take(),
            strip_byte_counts: self.strip_byte_counts.take(),
        }
    }
}

/// Role of a TIFF IFD within a COG / GTG file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IfdPurpose {
    /// Primary full-resolution image IFD.
    Main,
    /// Reduced-resolution overview image IFD (`NewSubfileType & 1 != 0`).
    Overview,
    /// Internal transparency mask IFD (`NewSubfileType & 4 != 0`).
    Mask,
}

#[inline]
fn resolve_compression(compression: Compression, lerc_additional: u64) -> Compression {
    match (compression, lerc_additional) {
        (Compression::Lerc, 1) => Compression::LercDeflate,
        (Compression::Lerc, 2) => Compression::LercZstd,
        (c, _) => c,
    }
}

/// Common validated properties shared by main, overview, and mask IFDs.
struct CommonIfdLayout {
    sample_type: SampleType,
    compression: Compression,
}

/// Validate dimensions, sample count, sample type, predictor compatibility, and LERC
/// compression refinement for any IFD, parameterized by [`IfdPurpose`].
///
/// Returns `Ok(None)` when a non-fatal purpose filter skips the IFD (e.g. a mask IFD with
/// `SamplesPerPixel != 1` or unsupported mask bit-depth/sample-format).
fn validate_common_ifd(
    raw: &RawIfdTags<'_>,
    purpose: IfdPurpose,
) -> Result<Option<CommonIfdLayout>, TiffError> {
    if raw.width == 0
        || raw.height == 0
        || raw.samples_per_pixel == 0
        || raw.samples_per_pixel > MAX_SAMPLES_PER_PIXEL
        || raw.width > i32::MAX as u32
        || raw.height > i32::MAX as u32
    {
        return Err(TiffError::corrupt(
            "IFD has invalid width, height, or samples_per_pixel",
        ));
    }

    if purpose == IfdPurpose::Mask && raw.samples_per_pixel != 1 {
        return Ok(None);
    }

    let sample_type =
        resolve_sample_type(raw.bits_per_sample.as_deref(), raw.sample_format.as_deref())?;

    if purpose == IfdPurpose::Mask && !matches!(sample_type, SampleType::Uint1 | SampleType::Uint8)
    {
        return Ok(None);
    }

    if !raw.predictor.is_supported_for(sample_type) {
        return Err(Unsupported::PredictorForSampleType {
            predictor: raw.predictor,
            sample_type,
        }
        .into());
    }

    let compression = resolve_compression(raw.compression, raw.lerc_additional);

    Ok(Some(CommonIfdLayout {
        sample_type,
        compression,
    }))
}

/// Capture internal transparency mask IFDs (bit 2 of `NewSubfileType == 4`),
/// supporting both tiled and stripped mask IFDs.
fn try_build_mask_ifd(
    mut raw: RawIfdTags<'_>,
    common: CommonIfdLayout,
    byte_order: ByteOrder,
    ifd_offset: u64,
    state: &mut CogParseState,
) -> Result<Option<MaskIfd>, TiffError> {
    let mask_bps = match common.sample_type {
        SampleType::Uint1 => 1,
        SampleType::Uint8 => 8,
        _ => return Ok(None),
    };

    let Some(table) = resolve_ifd_block_table(
        raw.take_block_tables(),
        byte_order,
        1,
        common.sample_type.bytes_per_sample() as u64,
        "mask IFD block table shorter than its block grid",
    )?
    else {
        return Ok(None);
    };
    state.charge_meta_bytes(table.tiles.retained_bytes())?;
    Ok(Some(MaskIfd {
        offset: ifd_offset,
        width: raw.width,
        height: raw.height,
        tiles_across: table.tiles_across,
        tiles_down: table.tiles_down,
        layout: MaskBlockLayout {
            block_width: table.block_width,
            block_height: table.block_height,
            chunking: table.chunking,
            bits_per_sample: mask_bps,
            compression: common.compression,
            predictor: raw.predictor,
        },
        tiles: table.tiles,
    }))
}

fn resolve_sample_type(
    bits_per_sample: Option<&[u16]>,
    sample_format: Option<&[u16]>,
) -> Result<SampleType, TiffError> {
    let uniform = |slice: Option<&[u16]>, default: u16, empty_value: u16| match slice {
        Some(v) if !v.is_empty() => {
            if v.iter().any(|&x| x != v[0]) {
                return Err(TiffError::from(Unsupported::HeterogeneousBands));
            }
            Ok(v[0])
        }
        Some(_) => Ok(empty_value),
        None => Ok(default),
    };
    // TIFF 6.0 (p. 29): BitsPerSample defaults to 1 and SampleFormat defaults to 1 when omitted.
    // Explicitly present empty tags (`Some(&[])`) are rejected as unsupported format/bit-depth 0.
    let bps = uniform(bits_per_sample, 1, 0)?;
    let fmt = uniform(sample_format, 1, 0)?;
    match (fmt, bps) {
        (1, 1) => Ok(SampleType::Uint1),
        (1, 4) => Ok(SampleType::Uint4),
        (1, 8) => Ok(SampleType::Uint8),
        (2, 8) => Ok(SampleType::Int8),
        (1, 12) => Ok(SampleType::Uint12),
        (1, 16) => Ok(SampleType::Uint16),
        (2, 16) => Ok(SampleType::Int16),
        (1, 32) => Ok(SampleType::Uint32),
        (2, 32) => Ok(SampleType::Int32),
        (1, 64) => Ok(SampleType::Uint64),
        (2, 64) => Ok(SampleType::Int64),
        (3, 16) => Ok(SampleType::Float16),
        (3, 32) => Ok(SampleType::Float32),
        (3, 64) => Ok(SampleType::Float64),
        (5, 32) => Ok(SampleType::CInt16),
        (5, 64) => Ok(SampleType::CInt32),
        (6, 64) => Ok(SampleType::CFloat32),
        (6, 128) => Ok(SampleType::CFloat64),
        _ => Err(Unsupported::SampleFormat {
            format: fmt,
            bits: bps,
        }
        .into()),
    }
}

/// The full-resolution transform: decode GeoKeys, then try `ModelPixelScale` (using the first
/// tiepoint or a zero origin if absent), `ModelTransformation`, GCPs (3+ tiepoints),
/// and finally the RPC tangent. Sets `state.georef`.
fn full_res_transform(
    state: &mut CogParseState,
    georef: RawIfdGeoref,
) -> Result<Option<PixelTransform>, TiffError> {
    if let Some(rk) = georef.raw_geo_keys {
        let geo_keys = parse_geo_keys(&rk, &georef.double_params, georef.ascii_params.as_deref())?;
        let citation_bytes = geo_keys
            .gt_citation
            .as_ref()
            .map_or(0, String::len)
            .saturating_add(geo_keys.pcs_citation.as_ref().map_or(0, String::len));
        state.charge_meta_bytes(citation_bytes)?;
        state.geo_keys = geo_keys;
    }
    if let Some(tp) = georef.tiepoint {
        state.charge_meta_bytes(tp.len().saturating_mul(core::mem::size_of::<f64>()))?;
        state.tiepoints = tp;
    }
    let tp_opt = (!state.tiepoints.is_empty()).then_some(state.tiepoints.as_slice());
    let pixel_is_point = state.geo_keys.raster_type == Some(2);
    let affine = if let Some(ps) = georef.pixel_scale.as_ref()
        && ps.len() >= 2
        && ps[0].is_finite()
        && ps[1].is_finite()
        && ps[0] != 0.0
        && ps[1] != 0.0
    {
        let sx = ps[0];
        // Match GDAL's default (GTIFF_HONOUR_NEGATIVE_SCALEY=NO): ignore negative ScaleY sign.
        let sy = if ps[1] > 0.0 { -ps[1] } else { ps[1] };
        let (mut c, mut f) = (0.0, 0.0);
        if let Some(tp) = tp_opt {
            // GDAL shifts only an explicit tiepoint, even when all its values are zero.
            c = tp[3] - tp[0] * sx;
            f = tp[4] - tp[1] * sy;
            if pixel_is_point {
                c -= 0.5 * sx;
                f -= 0.5 * sy;
            }
        }
        Affine2D {
            a: sx,
            b: 0.0,
            c,
            d: 0.0,
            e: sy,
            f,
        }
    } else if let Some(m) = georef.model_transform {
        if m.len() != 16 {
            return Err(TiffError::Corrupt {
                what: "ModelTransformation must have exactly 16 values",
                tag: Some(TAG_MODEL_TRANSFORMATION),
                ifd_offset: None,
            });
        }
        let mut c = m[3];
        let mut f = m[7];
        // PixelIsPoint shifts the origin by half a pixel along both axes.
        if pixel_is_point {
            c -= 0.5 * (m[0] + m[1]);
            f -= 0.5 * (m[4] + m[5]);
        }
        Affine2D {
            a: m[0],
            b: m[1],
            c,
            d: m[4],
            e: m[5],
            f,
        }
    } else if let Some(tp) = tp_opt
        && tp.len() >= 18
    {
        let fit = crate::geo::fit_gcps(tp, pixel_is_point).ok_or(TiffError::Corrupt {
            what: "degenerate or collinear GCPs",
            tag: Some(TAG_MODEL_TIEPOINT),
            ifd_offset: None,
        })?;
        state.georef = GeorefSource::Gcp {
            residual_px: fit.residual_px(),
        };
        return Ok(Some(fit.into_transform()));
    } else if let Some(rpc) = state.rpc.valid() {
        // RPC00B-only: the tangent affine approximates resolution for overview selection.
        state.georef = GeorefSource::Rpc;
        return Ok(PixelTransform::from_affine(rpc.tangent_affine()));
    } else {
        state.georef = GeorefSource::None;
        return Ok(None);
    };
    state.georef = GeorefSource::Affine;
    PixelTransform::from_affine(affine)
        .map(Some)
        .ok_or(TiffError::corrupt("singular GeoTransform affine"))
}

/// Validated RPC from tag 50844, falling back to the `GDAL_METADATA` `RPC` domain.
fn resolve_rpc(raw: &RawIfdTags<'_>, xml: Option<&str>) -> RpcState {
    let (xml_items, pixel_is_area) = xml.map(extract_gdal_rpc_items).unwrap_or_default();
    if !raw.georef.rpc_present && xml_items.is_empty() {
        return RpcState::Absent;
    }
    let from_tag = raw
        .rpc_tag_doubles
        .as_deref()
        .and_then(|vals| crate::rpc::parse_rpc_tag_50844(vals, pixel_is_area).ok());
    let rpc = from_tag.or_else(|| {
        crate::rpc::parse_rpc_gdal_metadata_items(
            xml_items.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            pixel_is_area,
        )
        .ok()
    });
    match rpc {
        Some(rpc) => RpcState::Valid(Box::new(rpc)),
        None => RpcState::Invalid,
    }
}

fn finalize_single_ifd(
    byte_order: ByteOrder,
    ifd_offset: u64,
    mut raw: RawIfdTags<'_>,
    state: &mut CogParseState,
) -> Result<(), TiffError> {
    let purpose = if (raw.subfile_type & 4) != 0 {
        IfdPurpose::Mask
    } else if state.ifds.is_empty() {
        IfdPurpose::Main
    } else if (raw.subfile_type & 1) != 0 {
        IfdPurpose::Overview
    } else {
        // After the primary full-resolution image, only IFDs with the reduced-resolution bit set
        // (`NewSubfileType & 1 != 0`, GDAL's rule) are overviews. Further full-resolution pages
        // (multi-page TIFFs, `APPEND_SUBDATASET=YES` GeoTIFFs) are separate images and ignored.
        return Ok(());
    };

    let Some(common) = validate_common_ifd(&raw, purpose)? else {
        return Ok(());
    };

    if purpose == IfdPurpose::Mask {
        if let Some(mask) = try_build_mask_ifd(raw, common, byte_order, ifd_offset, state)? {
            state.mask_ifds.push(mask);
        }
        return Ok(());
    }

    let is_full_res = purpose == IfdPurpose::Main;
    let sample_type = common.sample_type;
    let compression = common.compression;

    // Only commit first-image-IFD metadata after mask IFDs have been skipped.
    if is_full_res {
        if state.color_map.is_none()
            && let Some(lut) = raw.color_map.take()
        {
            state.charge_meta_bytes(lut.len().saturating_mul(core::mem::size_of::<[u8; 4]>()))?;
            state.color_map = Some(lut);
        }
        if state.gdal_metadata_xml.is_none() {
            state.gdal_metadata_xml = raw.gdal_metadata_xml.take();
        }
        if let Some(nodata) = raw.nodata.take() {
            state.charge_meta_bytes(nodata.raw().len())?;
            state.nodata = Some(nodata);
        }
        state.rpc = resolve_rpc(&raw, state.gdal_metadata_xml.as_deref());
    }

    // GDAL expands single-band MinIsBlack bits to black and white on display.
    if is_full_res
        && raw.photometric == 1
        && sample_type == SampleType::Uint1
        && raw.samples_per_pixel == 1
        && state.color_map.is_none()
    {
        let palette = [[0u8, 0, 0, 255], [255; 4]];
        state.charge_meta_bytes(core::mem::size_of_val(&palette))?;
        state.color_map = Some(palette.to_vec());
    }

    // GDAL exposes <=8-bit unsigned integer TIFFs with Photometric=MinIsWhite and no
    // ColorMap (including grayscale + ExtraSamples such as alpha) as an inverted grayscale
    // palette on band 1 (0 = white, max = black). Limiting this to <=8 bits keeps the
    // palette at <=256 entries; deeper MinIsWhite images keep raw values.
    if is_full_res && raw.photometric == 0 && state.color_map.is_none() {
        let max_val: Option<usize> = match sample_type {
            SampleType::Uint1 => Some(1),
            SampleType::Uint4 => Some(15),
            SampleType::Uint8 => Some(255),
            _ => None,
        };
        if let Some(max_v) = max_val {
            state.charge_meta_bytes((max_v + 1) * core::mem::size_of::<[u8; 4]>())?;
            let mut lut = Vec::with_capacity(max_v + 1);
            for i in 0..=max_v {
                let g = (((max_v - i) * 255) / max_v) as u8;
                lut.push([g, g, g, 255]);
            }
            state.color_map = Some(lut);
        }
    }

    // Ignore reduced-resolution IFDs that are not strictly smaller than the full-resolution
    // image or that disagree with its band count or sample type.
    if let Some(main) = state.ifds.first() {
        let is_smaller = raw.width <= main.width
            && raw.height <= main.height
            && (raw.width < main.width || raw.height < main.height);
        if !is_smaller
            || raw.samples_per_pixel != main.layout.samples_per_pixel
            || sample_type != main.layout.sample_type
        {
            return Ok(());
        }
    }

    let samples = u64::from(raw.samples_per_pixel);
    let (planes, samples_per_block_pixel) = match raw.planar_config {
        PlanarConfig::Chunky => (1, samples),
        PlanarConfig::Planar => (samples, 1),
    };
    let table = resolve_ifd_block_table(
        raw.take_block_tables(),
        byte_order,
        planes,
        samples_per_block_pixel * sample_type.bytes_per_sample() as u64,
        "truncated tile/strip offset or byte-count table",
    )?
    .ok_or(Unsupported::NotTiled)?;
    if raw.extra_samples.len() > raw.samples_per_pixel as usize {
        return Err(TiffError::corrupt("ExtraSamples exceeds SamplesPerPixel"));
    }
    let ycbcr = if raw.photometric == 6 && compression != Compression::Jpeg {
        resolve_ycbcr(&raw, compression, sample_type)?
    } else {
        None
    };
    let jpeg_tables = if compression == Compression::Jpeg {
        raw.jpeg_tables
    } else {
        None
    };
    let transform = if is_full_res {
        state.base_size = (raw.width, raw.height);
        state.base_transform = full_res_transform(state, raw.georef)?;
        state.base_transform.clone()
    } else {
        let (bw, bh) = state.base_size;
        state
            .base_transform
            .as_ref()
            .map(|base| {
                base.scaled(
                    f64::from(bw) / f64::from(raw.width),
                    f64::from(bh) / f64::from(raw.height),
                )
                .ok_or(TiffError::corrupt("singular GeoTransform affine"))
            })
            .transpose()?
    };

    let ifd = Ifd {
        fill_order: 1,
        offset: ifd_offset,
        width: raw.width,
        height: raw.height,
        tiles_across: table.tiles_across,
        tiles_down: table.tiles_down,
        layout: BlockLayout {
            block_width: table.block_width,
            block_height: table.block_height,
            chunking: table.chunking,
            sample_type,
            samples_per_pixel: raw.samples_per_pixel,
            planar_config: raw.planar_config,
            compression,
            predictor: raw.predictor,
            byte_order,
            photometric: Photometric::from_code(raw.photometric),
            extra_samples: raw.extra_samples.into_boxed_slice(),
            jpeg_tables,
            ycbcr,
        },
        tiles: table.tiles,
        transform,
        mask: None,
    };
    state.charge_meta_bytes(ifd.retained_bytes())?;
    state.ifds.push(ifd);
    Ok(())
}

/// Validate a non-JPEG YCbCr IFD and return its non-default conversion parameters.
///
/// Per TIFF 6.0 §21 an omitted `YCbCrSubSampling` means `[2, 2]`. Only 1x1-subsampled 8-bit
/// chunky >=3-band samples with a byte-oriented codec are modelled; anything else, or malformed
/// coefficient / reference tags, is rejected rather than served as wrong pixels.
fn resolve_ycbcr(
    raw: &RawIfdTags<'_>,
    compression: Compression,
    sample_type: SampleType,
) -> Result<Option<YCbCrParams>, TiffError> {
    let subsampling = raw.ycbcr_subsampling.unwrap_or([2, 2]);
    let supported_compression = matches!(
        compression,
        Compression::None
            | Compression::Deflate
            | Compression::Lzw
            | Compression::Zstd
            | Compression::PackBits
    );
    if subsampling != [1, 1] {
        return Err(Unsupported::YCbCr {
            reason: "chroma subsampling other than 1x1",
        }
        .into());
    }
    if !supported_compression {
        return Err(Unsupported::YCbCr {
            reason: "compression scheme not supported for non-JPEG YCbCr",
        }
        .into());
    }
    if sample_type != SampleType::Uint8 {
        return Err(Unsupported::YCbCr {
            reason: "sample type other than uint8",
        }
        .into());
    }
    if raw.planar_config != PlanarConfig::Chunky {
        return Err(Unsupported::YCbCr {
            reason: "planar YCbCr configuration",
        }
        .into());
    }
    if raw.samples_per_pixel < 3 {
        return Err(Unsupported::YCbCr {
            reason: "fewer than 3 samples per pixel",
        }
        .into());
    }
    if raw.ycbcr_tags_invalid {
        return Err(Unsupported::YCbCr {
            reason: "malformed YCbCrCoefficients or ReferenceBlackWhite tag",
        }
        .into());
    }
    if raw.ycbcr_coefficients.is_none() && raw.reference_black_white.is_none() {
        return Ok(None);
    }
    let coeffs = raw
        .ycbcr_coefficients
        .unwrap_or(YCbCrParams::DEFAULT_COEFFICIENTS);
    let rbw = raw
        .reference_black_white
        .unwrap_or(YCbCrParams::DEFAULT_REFERENCE_BLACK_WHITE);
    let coeffs_ok = coeffs.iter().all(|&(_, den)| den > 0) && {
        let lr = f64::from(coeffs[0].0) / f64::from(coeffs[0].1);
        let lg = f64::from(coeffs[1].0) / f64::from(coeffs[1].1);
        let lb = f64::from(coeffs[2].0) / f64::from(coeffs[2].1);
        lr.is_finite() && lg.is_finite() && lb.is_finite() && lg > 0.0
    };
    if !coeffs_ok {
        return Err(Unsupported::YCbCr {
            reason: "invalid YCbCrCoefficients rational values",
        }
        .into());
    }
    let rbw_ok = rbw.iter().all(|&(_, den)| den > 0) && {
        let v = |i: usize| f64::from(rbw[i].0) / f64::from(rbw[i].1);
        (0..6).all(|i| v(i).is_finite()) && v(1) > v(0) && v(3) > v(2) && v(5) > v(4)
    };
    if !rbw_ok {
        return Err(Unsupported::YCbCr {
            reason: "invalid ReferenceBlackWhite rational values",
        }
        .into());
    }
    Ok(Some(YCbCrParams {
        coefficients: coeffs,
        reference_black_white: rbw,
    }))
}

fn finalize_cog_index(
    byte_order: ByteOrder,
    variant: TiffVariant,
    mut state: CogParseState,
) -> Result<CogIndex, TiffError> {
    let mut levels = state.ifds.into_iter();
    let Some(mut full_res) = levels.next() else {
        return Err(TiffError::corrupt("no image IFDs found"));
    };
    // Finest first for anisotropic levels means descending width, then descending
    // height. Stable sorting preserves file order for identical dimensions.
    let mut overviews: Vec<Ifd> = levels.collect();
    overviews.sort_by_key(|ifd| core::cmp::Reverse(ifd.size()));

    // Attach each mask to the first unmasked image of the same size, finest first.
    for m in state.mask_ifds {
        if let Some(target) = core::iter::once(&mut full_res)
            .chain(overviews.iter_mut())
            .find(|i| i.width == m.width && i.height == m.height && i.mask.is_none())
        {
            target.mask = Some(Box::new(m));
        }
    }

    let bands = state.bands.take().unwrap_or_default().into_boxed_slice();

    Ok(CogIndex {
        byte_order,
        variant,
        full_res,
        overviews: overviews.into_boxed_slice(),
        georef: state.georef,
        rpc: state.rpc,
        geo_keys: state.geo_keys,
        nodata: state.nodata,
        bands,
        color_map: state.color_map.map(Vec::into_boxed_slice),
        tiepoints: state.tiepoints.into_boxed_slice(),
    })
}

/// Bound the entire frontier before fetching or allocating a SubIFD array.
/// Both the grid and image walkers include queued siblings in the budget.
fn read_sub_ifds(
    reader: &Reader<'_>,
    entries: &[TagEntry],
    state: &mut CogParseState,
    known_ifds: usize,
    limits: &ParseLimits,
) -> Result<Vec<u64>, Fault> {
    let Some(entry) = entries.iter().find(|e| e.tag == TAG_SUB_IFDS) else {
        return Ok(Vec::new());
    };
    if entry.count > limits.max_ifds.saturating_sub(known_ifds) as u64 {
        return Err(TiffError::limit(
            "max_ifds",
            (known_ifds as u64).saturating_add(entry.count),
            limits.max_ifds as u64,
        )
        .into());
    }
    state.charge_tag(entry.count, core::mem::size_of::<u64>())?;
    entry.read_typed_vec::<u64>(reader, limits.max_tag_array_bytes)
}

/// Walk the IFD chain and its SubIFD subtrees. For sparse backings,
/// `Ok(Err(ranges))` lists bytes to fetch before the index can be built.
fn parse_inner(
    backing: Backing<'_>,
    limits: &ParseLimits,
) -> Result<Result<CogIndex, Vec<ByteRange>>, TiffError> {
    let header = match parse_tiff_header(backing) {
        Ok(h) => h,
        Err(Fault::Missing(range)) => return Ok(Err(vec![range])),
        Err(Fault::Error(e)) => return Err(e),
    };
    let is_bigtiff = header.is_bigtiff();
    let reader = header.reader;

    let mut state = CogParseState::new(limits);
    // Guard against cyclic IFD chains and runaway IFD counts (O(log N) lookup).
    let mut visited_ifds: BTreeSet<u64> = BTreeSet::new();
    let mut pending = vec![header.first_ifd];
    let mut missing: Vec<ByteRange> = Vec::new();
    let mut is_first_image_ifd = true;
    let mut total_entries = 0u64;

    while let Some(ifd_offset) = pending.pop() {
        if ifd_offset == 0 {
            continue;
        }
        if visited_ifds.contains(&ifd_offset) {
            return Err(TiffError::corrupt("cyclic IFD chain"));
        }
        if visited_ifds.len() + pending.len() >= limits.max_ifds {
            return Err(TiffError::limit(
                "max_ifds",
                (visited_ifds.len() + pending.len() + 1) as u64,
                limits.max_ifds as u64,
            ));
        }
        visited_ifds.insert(ifd_offset);
        let (entries, following) =
            match parse_ifd_entries(&reader, ifd_offset, is_bigtiff, limits.max_ifd_entries) {
                Ok(pair) => pair,
                Err(Fault::Missing(range)) => {
                    // Only a missing entry count leaves the directory size unknown.
                    // Once resident, parse_ifd_entries requests the exact remaining span.
                    let count_size = if is_bigtiff { 8 } else { 2 };
                    let request = if range.len() == count_size {
                        range.prefetch_to(ifd_offset.saturating_add(1024))
                    } else {
                        range
                    };
                    missing.push(request);
                    continue;
                }
                Err(Fault::Error(e)) => return Err(e.in_ifd(None, ifd_offset)),
            };
        // Visit children in tag order before the next sibling at any depth.
        if following != 0 {
            pending.push(following);
        }
        total_entries = total_entries.saturating_add(entries.len() as u64);
        if total_entries > limits.max_total_ifd_entries {
            return Err(TiffError::limit(
                "max_total_ifd_entries",
                total_entries,
                limits.max_total_ifd_entries,
            ));
        }

        // Secondary full-resolution pages (neither overview bit 1 nor mask bit 4) are ignored by
        // `finalize_single_ifd`; skip decoding them so their tile tables and predictor codes are
        // never fetched, charged, or validated.
        if !is_first_image_ifd {
            match is_ignored_secondary_page(&reader, &entries) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(range) => {
                    missing.push(range);
                    continue;
                }
            }
        }

        let raw = decode_ifd_tags(
            &reader,
            &entries,
            &mut state,
            is_first_image_ifd,
            ifd_offset,
            &mut missing,
        )?;
        match read_sub_ifds(
            &reader,
            &entries,
            &mut state,
            visited_ifds.len() + pending.len(),
            limits,
        ) {
            Ok(children) => pending.extend(children.into_iter().rev().filter(|&o| o != 0)),
            Err(Fault::Missing(range)) => missing.push(range),
            Err(Fault::Error(e)) => return Err(e.in_ifd(Some(TAG_SUB_IFDS), ifd_offset)),
        }
        let is_mask = (raw.subfile_type & 4) != 0;
        // Out-of-line values that are not resident leave defaults behind: only judge an IFD
        // once nothing is outstanding.
        if missing.is_empty() {
            finalize_single_ifd(reader.bo, ifd_offset, raw, &mut state)
                .map_err(|e| e.in_ifd(None, ifd_offset))?;
        }
        if !is_mask {
            is_first_image_ifd = false;
        }
    }

    if !missing.is_empty() {
        return Ok(Err(missing));
    }
    if !state.ifds.is_empty() {
        state.charge_index_finalization()?;
    }
    finalize_cog_index(reader.bo, header.variant, state).map(Ok)
}

pub(crate) mod gtg;

#[cfg(test)]
mod tests;
