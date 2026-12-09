//! Multi-grid PROJ GeoTIFF (GTG) layouts (#789): every grid IFD, whether chained from the
//! header or nested through `SubIFDs` (tag 330), parsed as its own single-image index.
//!
//! Unlike [`super::parse_cog`], nothing here treats later IFDs as overviews: each grid keeps
//! its own geotransform, GeoKeys, and `GDAL_METADATA`, and nesting is reported via `parent`.

#[allow(unused_imports)]
use crate::prelude::*;

use super::{
    Backing, CogParseState, MAX_COG_METADATA_BYTES, decode_ifd_tags, finalize_cog_index,
    finalize_single_ifd, parse_ifd_entries, parse_tiff_header, per_band_bytes,
};
use crate::tags::TAG_SUB_IFDS;
use crate::types::{CogIndex, TiffError};

/// Upper bound on grid IFDs in one file (chained plus nested).
const MAX_GRID_IFDS: usize = 4096;

/// Resource limits for [`parse_grid_ifds_with_limits`].
///
/// Both limits apply to the *whole* traversal, not to each grid: `max_grid_ifds` bounds visited
/// plus pending IFDs (so a single `SubIFDs` tag claiming millions of children is rejected before
/// any child offset is materialized), and `max_metadata_bytes` bounds the decoded tag bytes and
/// the retained metadata of every returned grid combined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct GridLimits {
    /// Maximum number of IFDs (visited plus queued) in one traversal. Default: 4096.
    pub max_grid_ifds: usize,
    /// Aggregate decoded / retained metadata byte budget across all grids. Default: 64 MiB.
    pub max_metadata_bytes: usize,
}

impl GridLimits {
    /// Limits with explicit values (useful for tests and fuzzing with small budgets).
    #[must_use]
    pub const fn new(max_grid_ifds: usize, max_metadata_bytes: usize) -> Self {
        Self {
            max_grid_ifds,
            max_metadata_bytes,
        }
    }
}

impl Default for GridLimits {
    fn default() -> Self {
        Self::new(MAX_GRID_IFDS, MAX_COG_METADATA_BYTES)
    }
}

/// One grid image of a GTG file.
#[derive(Debug, Clone)]
pub struct GridIfd {
    /// Single-IFD index for this grid (its own georeference, GeoKeys, band metadata, nodata).
    pub index: CogIndex,
    /// Raw `GDAL_METADATA` XML of this IFD.
    pub gdal_metadata: Option<String>,
    /// Position in the returned list of the grid whose `SubIFDs` contain this one.
    pub parent: Option<usize>,
}

/// Parse every grid IFD of a TIFF prefix: the top-level chain in file order, each followed
/// by its `SubIFDs` subtree (depth first). Reduced-resolution (`NewSubfileType & 1`) and mask
/// (`& 4`) IFDs are skipped.
///
/// Uses [`GridLimits::default`]; see [`parse_grid_ifds_with_limits`].
///
/// Returns [`TiffError::NeedMoreBytes`] when `bytes` stops short of the metadata, so callers
/// reading over a network can retry with a longer prefix.
pub fn parse_grid_ifds(bytes: &[u8]) -> Result<Vec<GridIfd>, TiffError> {
    parse_grid_ifds_with_limits(bytes, GridLimits::default())
}

/// [`parse_grid_ifds`] with explicit resource limits.
///
/// # Errors
///
/// [`TiffError::Corrupt`] when the IFD graph is cyclic, exceeds `limits.max_grid_ifds`
/// (visited plus pending), or the aggregate metadata exceeds `limits.max_metadata_bytes`;
/// [`TiffError::NeedMoreBytes`] when `bytes` is too short.
pub fn parse_grid_ifds_with_limits(
    bytes: &[u8],
    limits: GridLimits,
) -> Result<Vec<GridIfd>, TiffError> {
    let header = parse_tiff_header(Backing::Contiguous(bytes))?;
    let reader = header.reader;
    let mut out: Vec<GridIfd> = Vec::new();
    let mut visited: Vec<u64> = Vec::new();
    // One budget for the whole traversal: carried from grid to grid.
    let mut parsed_tag_bytes = 0usize;
    let mut total_meta_bytes = 0usize;
    // (ifd offset, parent, follow the next-IFD chain)
    let mut stack: Vec<(u64, Option<usize>, bool)> = vec![(header.first_ifd, None, true)];
    while let Some((offset, parent, chain)) = stack.pop() {
        if offset == 0 {
            continue;
        }
        if visited.contains(&offset) {
            return Err(TiffError::Corrupt("cyclic IFD chain"));
        }
        if visited.len() >= limits.max_grid_ifds {
            return Err(TiffError::Corrupt("too many grid IFDs"));
        }
        visited.push(offset);
        let (entries, next) = parse_ifd_entries(&reader, offset, header.is_bigtiff)?;
        // Chained siblings come after this grid's subtree.
        if chain && next != 0 {
            stack.push((next, parent, true));
        }
        let mut state = CogParseState::with_budget(
            limits.max_metadata_bytes,
            parsed_tag_bytes,
            total_meta_bytes,
        );
        let sub_ifds: Vec<u64> = match entries.iter().find(|e| e.tag == TAG_SUB_IFDS) {
            Some(e) => {
                // Bound visited + pending before materializing or enqueuing any child.
                let claimed = usize::try_from(e.count).unwrap_or(usize::MAX);
                if visited
                    .len()
                    .saturating_add(stack.len())
                    .saturating_add(claimed)
                    > limits.max_grid_ifds
                {
                    return Err(TiffError::Corrupt("too many grid IFDs"));
                }
                // The decoded offsets count against the byte budget before they are read.
                state.charge_tag(e.count, core::mem::size_of::<u64>())?;
                e.read_typed_vec::<u64>(&reader)?
            }
            None => Vec::new(),
        };
        let raw = decode_ifd_tags(&reader, &entries, &mut state, true, None)?;
        if raw.subfile_type & 5 != 0 {
            parsed_tag_bytes = state.parsed_tag_bytes;
            total_meta_bytes = state.total_meta_bytes;
            continue;
        }
        let gdal_metadata = raw.gdal_metadata_xml.clone();
        // The returned copy is retained alongside the index: charge it too.
        state.charge_meta_bytes(gdal_metadata.as_ref().map_or(0, String::len))?;
        finalize_single_ifd(reader.bo, offset, raw, &mut state)?;
        // `finalize_cog_index` allocates per-band vectors: charge them before they exist.
        let n_bands = state
            .ifds
            .first()
            .map_or(0, |i| usize::from(i.samples_per_pixel));
        state.charge_meta_bytes(per_band_bytes(n_bands))?;
        parsed_tag_bytes = state.parsed_tag_bytes;
        total_meta_bytes = state.total_meta_bytes;
        let index = finalize_cog_index(reader.bo, header.is_bigtiff, offset, state)?;
        let me = out.len();
        out.push(GridIfd {
            index,
            gdal_metadata,
            parent,
        });
        for &sub in sub_ifds.iter().rev().filter(|&&s| s != 0) {
            stack.push((sub, Some(me), false));
        }
    }
    if out.is_empty() {
        return Err(TiffError::Corrupt("no grid IFDs found"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
