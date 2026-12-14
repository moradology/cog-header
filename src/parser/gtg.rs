//! Multi-grid PROJ GeoTIFF (GTG) layouts: every grid IFD, whether chained from the header or
//! nested through `SubIFDs` (tag 330), parsed as its own single-image index.
//!
//! Unlike [`super::parse_cog`], nothing here treats later IFDs as overviews: each grid keeps
//! its own transform, GeoKeys, and `GDAL_METADATA`, and nesting is reported via
//! [`Grid::parent`].

#[allow(unused_imports)]
use crate::prelude::*;

use alloc::collections::BTreeSet;

use super::{
    Backing, CogParseState, decode_ifd_tags, finalize_cog_index, finalize_single_ifd,
    parse_ifd_entries, parse_tiff_header,
};
use crate::buffer::ParseLimits;
use crate::error::{Fault, TiffError};
use crate::index::CogIndex;
use crate::tags::TAG_SUB_IFDS;

/// One grid image of a GTG file.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    index: CogIndex,
    gdal_metadata: Option<String>,
    parent: Option<usize>,
}

impl Grid {
    /// Single-image index for this grid (its own transform, GeoKeys, band metadata, nodata);
    /// it never has overviews.
    #[inline]
    pub fn index(&self) -> &CogIndex {
        &self.index
    }

    /// Consume, keeping the index.
    #[inline]
    #[must_use]
    pub fn into_index(self) -> CogIndex {
        self.index
    }

    /// Consume, returning the owned `(index, gdal_metadata)` without cloning.
    #[inline]
    #[must_use]
    pub fn into_parts(self) -> (CogIndex, Option<String>) {
        (self.index, self.gdal_metadata)
    }

    /// Consume, returning the raw `GDAL_METADATA` XML of this IFD if present.
    #[inline]
    #[must_use]
    pub fn into_gdal_metadata(self) -> Option<String> {
        self.gdal_metadata
    }

    /// Raw `GDAL_METADATA` XML of this IFD (GTG grids keep grid-specific items there).
    #[inline]
    pub fn gdal_metadata(&self) -> Option<&str> {
        self.gdal_metadata.as_deref()
    }

    /// Position in the returned list of the grid whose `SubIFDs` contain this one.
    #[inline]
    pub fn parent(&self) -> Option<usize> {
        self.parent
    }
}

impl AsRef<CogIndex> for Grid {
    #[inline]
    fn as_ref(&self) -> &CogIndex {
        &self.index
    }
}

impl From<Grid> for CogIndex {
    #[inline]
    fn from(grid: Grid) -> Self {
        grid.index
    }
}

/// Parse every grid IFD of a contiguous TIFF prefix: the top-level chain in file order, each
/// followed by its `SubIFDs` subtree (depth first, including any `next_ifd` chains inside
/// `SubIFDs`). Reduced-resolution (`NewSubfileType & 1`) and mask (`& 4`) IFDs are skipped.
///
/// `limits` covers the *whole* traversal: `max_ifds` bounds visited plus pending IFDs (so a
/// `SubIFDs` tag claiming millions of children is rejected before any child offset is
/// materialized), and `max_metadata_bytes` bounds decoded tags and the retained metadata of every
/// returned grid combined.
///
/// # Example
///
/// ```
/// use cog_header::{ParseLimits, TiffError, parse_grids};
///
/// // Minimal single-grid 2x2 uncompressed little-endian TIFF.
/// let entries: [(u16, u16, u32, u32); 8] = [
///     (256, 3, 1, 2),   // ImageWidth
///     (257, 3, 1, 2),   // ImageLength
///     (258, 3, 1, 8),   // BitsPerSample
///     (259, 3, 1, 1),   // Compression: none
///     (262, 3, 1, 1),   // MinIsBlack
///     (273, 4, 1, 110), // StripOffsets
///     (278, 3, 1, 2),   // RowsPerStrip
///     (279, 4, 1, 4),   // StripByteCounts
/// ];
/// let mut bytes = b"II*\0".to_vec();
/// bytes.extend_from_slice(&8u32.to_le_bytes());
/// bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
/// for (tag, ty, count, val) in entries {
///     bytes.extend_from_slice(&tag.to_le_bytes());
///     bytes.extend_from_slice(&ty.to_le_bytes());
///     bytes.extend_from_slice(&count.to_le_bytes());
///     bytes.extend_from_slice(&val.to_le_bytes());
/// }
/// bytes.extend_from_slice(&0u32.to_le_bytes());
/// bytes.resize(114, 0);
///
/// let grids = parse_grids(&bytes, &ParseLimits::default())?;
/// assert_eq!(grids.len(), 1);
/// assert_eq!(grids[0].parent(), None);
/// assert_eq!(grids[0].index().full_res().size(), (2, 2));
/// # Ok::<(), TiffError>(())
/// ```
///
/// # Errors
///
/// [`TiffError::Truncated`] when `bytes` stops short of the metadata (retry with a longer
/// prefix); [`TiffError::LimitExceeded`] past `limits`; [`TiffError::Corrupt`] for a cyclic IFD
/// graph or a file without grids.
pub fn parse_grids(bytes: &[u8], limits: &ParseLimits) -> Result<Vec<Grid>, TiffError> {
    let header = parse_tiff_header(Backing::Contiguous(bytes)).map_err(Fault::into_error)?;
    let is_bigtiff = header.is_bigtiff();
    let variant = header.variant;
    let reader = header.reader;
    let mut missing = Vec::new();
    let mut out: Vec<Grid> = Vec::new();
    let mut visited: BTreeSet<u64> = BTreeSet::new();
    // One budget for the whole traversal: carried from grid to grid.
    let mut parsed_tag_bytes = 0usize;
    let mut total_meta_bytes = 0usize;
    let mut total_entries = 0u64;
    // (ifd offset, parent)
    let mut stack: Vec<(u64, Option<usize>)> = vec![(header.first_ifd, None)];
    while let Some((offset, parent)) = stack.pop() {
        if offset == 0 {
            continue;
        }
        if visited.contains(&offset) {
            return Err(TiffError::corrupt("cyclic IFD chain"));
        }
        if visited.len() >= limits.max_ifds {
            return Err(TiffError::limit(
                "max_ifds",
                (visited.len() + 1) as u64,
                limits.max_ifds as u64,
            ));
        }
        visited.insert(offset);
        let (entries, next) =
            parse_ifd_entries(&reader, offset, is_bigtiff, limits.max_ifd_entries)
                .map_err(|f| f.at(None, offset).into_error())?;
        total_entries = total_entries.saturating_add(entries.len() as u64);
        if total_entries > limits.max_total_ifd_entries {
            return Err(TiffError::limit(
                "max_total_ifd_entries",
                total_entries,
                limits.max_total_ifd_entries,
            ));
        }
        // Chained siblings (both top-level and within SubIFDs) come after this grid's subtree.
        if next != 0 {
            stack.push((next, parent));
        }
        let mut state = CogParseState::with_budget(limits, parsed_tag_bytes, total_meta_bytes);
        let sub_ifds: Vec<u64> = match entries.iter().find(|e| e.tag == TAG_SUB_IFDS) {
            Some(e) => {
                // Bound visited + pending before materializing or enqueuing any child.
                let claimed = usize::try_from(e.count).unwrap_or(usize::MAX);
                let total = visited
                    .len()
                    .saturating_add(stack.len())
                    .saturating_add(claimed);
                if total > limits.max_ifds {
                    return Err(TiffError::limit(
                        "max_ifds",
                        total as u64,
                        limits.max_ifds as u64,
                    ));
                }
                // The decoded offsets count against the byte budget before they are read.
                state.charge_tag(e.count, core::mem::size_of::<u64>())?;
                e.read_typed_vec::<u64>(&reader, limits.max_tag_array_bytes)
                    .map_err(|f| f.at(Some(TAG_SUB_IFDS), offset).into_error())?
            }
            None => Vec::new(),
        };
        let raw = decode_ifd_tags(&reader, &entries, &mut state, true, offset, &mut missing)?;
        if raw.subfile_type & 5 != 0 {
            parsed_tag_bytes = state.parsed_tag_bytes;
            total_meta_bytes = state.total_meta_bytes;
            continue;
        }
        let gdal_metadata = raw.gdal_metadata_xml.clone();
        // The returned copy is retained alongside the index: charge it too.
        state.charge_meta_bytes(gdal_metadata.as_ref().map_or(0, String::len))?;
        finalize_single_ifd(reader.bo, offset, raw, &mut state)
            .map_err(|e| e.in_ifd(None, offset))?;
        // `finalize_cog_index` allocates per-band vectors: charge them before they exist.
        state.charge_index_finalization()?;
        parsed_tag_bytes = state.parsed_tag_bytes;
        total_meta_bytes = state.total_meta_bytes;
        let index = finalize_cog_index(reader.bo, variant, state)?;
        let me = out.len();
        out.push(Grid {
            index,
            gdal_metadata,
            parent,
        });
        for &sub in sub_ifds.iter().rev().filter(|&&s| s != 0) {
            stack.push((sub, Some(me)));
        }
    }
    if out.is_empty() {
        return Err(TiffError::corrupt("no grid IFDs found"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
