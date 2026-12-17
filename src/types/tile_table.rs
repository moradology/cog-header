use super::{ByteRange, TiffError, Tile, TileLocation};
use crate::prelude::*;
use core::iter::FusedIterator;

/// Physical bounds and density across all planes of a tile or strip table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileTableSummary {
    /// Smallest start of a non-sparse block, or `None` without data.
    pub min_data_offset: Option<u64>,
    /// Largest start of a non-sparse block, or `None` without data.
    pub max_data_offset: Option<u64>,
    /// Largest exclusive end of any non-sparse block, or zero without data.
    pub max_data_end: u64,
    /// True if every block has a nonzero byte count (also true for an empty table).
    pub all_present: bool,
}

/// Validated tile or strip ranges in TIFF order, row-major within each band plane.
/// Sparse blocks have both offset and byte count set to zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileTable {
    offsets: Box<[u64]>,
    byte_counts: Box<[u32]>,
    summary: TileTableSummary,
}

impl TileTable {
    /// File offsets in the same order as [`crate::Ifd::tiles`].
    pub fn offsets(&self) -> &[u64] {
        &self.offsets
    }

    /// Block sizes in bytes, paired by index with [`Self::offsets`].
    pub fn byte_counts(&self) -> &[u32] {
        &self.byte_counts
    }

    /// Bounds and density computed during validation.
    pub fn summary(&self) -> TileTableSummary {
        self.summary
    }

    /// Number of blocks across all planes, including sparse blocks.
    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    /// Whether there are no blocks.
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    /// Transfer the offset and byte-count arrays without allocating or copying.
    pub fn into_arrays(self) -> (Box<[u64]>, Box<[u32]>) {
        (self.offsets, self.byte_counts)
    }

    pub(crate) const ENTRY_BYTES: usize = size_of::<u64>() + size_of::<u32>();

    pub(crate) fn retained_bytes(&self) -> usize {
        self.len().saturating_mul(Self::ENTRY_BYTES)
    }

    pub(crate) fn try_from_fn(
        count: u64,
        mut decode: impl FnMut(usize) -> Result<(u64, u32), TiffError>,
    ) -> Result<Self, TiffError> {
        let max = (isize::MAX as usize / Self::ENTRY_BYTES) as u64;
        if count > max {
            return Err(TiffError::limit("max_tile_entries", count, max));
        }
        let mut offsets = Vec::new();
        let mut byte_counts = Vec::new();
        offsets
            .try_reserve_exact(count as usize)
            .and_then(|_| byte_counts.try_reserve_exact(count as usize))
            .map_err(|_| TiffError::limit("tile_table_allocation", count, 0))?;
        let mut summary = TileTableSummary {
            min_data_offset: None,
            max_data_offset: None,
            max_data_end: 0,
            all_present: true,
        };
        for i in 0..count as usize {
            let (offset, len) = decode(i)?;
            if len == 0 {
                summary.all_present = false;
                offsets.push(0);
            } else {
                let end = offset
                    .checked_add(u64::from(len))
                    .ok_or(TiffError::corrupt("tile byte range overflows u64"))?;
                summary.min_data_offset =
                    Some(summary.min_data_offset.unwrap_or(u64::MAX).min(offset));
                summary.max_data_offset = Some(summary.max_data_offset.unwrap_or(0).max(offset));
                summary.max_data_end = summary.max_data_end.max(end);
                offsets.push(offset);
            }
            byte_counts.push(len);
        }
        Ok(Self {
            offsets: offsets.into_boxed_slice(),
            byte_counts: byte_counts.into_boxed_slice(),
            summary,
        })
    }

    pub(super) fn get(&self, idx: usize) -> Option<TileLocation> {
        Some(location(*self.offsets.get(idx)?, self.byte_counts[idx]))
    }

    pub(super) fn tiles(
        &self,
        across: u32,
        down: u32,
    ) -> impl ExactSizeIterator<Item = Tile> + DoubleEndedIterator + FusedIterator + '_ {
        self.offsets
            .iter()
            .zip(self.byte_counts.iter())
            .enumerate()
            .map(move |(i, (&offset, &len))| {
                let row = i / across as usize;
                Tile {
                    tx: (i % across as usize) as u32,
                    ty: (row % down as usize) as u32,
                    plane: (row / down as usize) as u16,
                    bytes: location(offset, len).byte_range(),
                }
            })
    }
}

// Only called with paired entries from an immutable table. try_from_fn checked
// every nonempty range for overflow before storing it.
fn location(start: u64, len: u32) -> TileLocation {
    if len == 0 {
        return TileLocation::Sparse;
    }
    let end = start + u64::from(len);
    TileLocation::Data(ByteRange {
        start,
        end,
        required_end: end,
    })
}
