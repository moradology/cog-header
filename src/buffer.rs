//! Incremental (sans-IO) parsing: [`HeaderBuffer`], [`Parse`], and the shared [`ParseLimits`].

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::TiffError;
use crate::index::CogIndex;
use crate::types::ByteRange;

/// Default [`ParseLimits::max_ifds`].
pub(crate) const DEFAULT_MAX_IFDS: usize = 4096;
/// Default [`ParseLimits::max_metadata_bytes`] (64 MiB).
pub(crate) const DEFAULT_MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

/// Resource limits shared by [`crate::parse_cog`], [`HeaderBuffer::parse`] and
/// [`crate::parse_grids`].
///
/// Both apply to a whole parse, not to each IFD. `#[non_exhaustive]`: build one with
/// [`Self::new`] or [`Self::default`] and adjust the public fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ParseLimits {
    /// Maximum number of IFDs visited (plus, for [`crate::parse_grids`], queued `SubIFDs`).
    /// Default: 4096.
    pub max_ifds: usize,
    /// Budget for decoded tag arrays, and separately for metadata retained by the result.
    /// Default: 64 MiB.
    pub max_metadata_bytes: usize,
}

impl ParseLimits {
    /// Limits with explicit values.
    #[must_use]
    pub const fn new(max_ifds: usize, max_metadata_bytes: usize) -> Self {
        Self {
            max_ifds,
            max_metadata_bytes,
        }
    }
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_IFDS, DEFAULT_MAX_METADATA_BYTES)
    }
}

/// Outcome of an incremental parse.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum Parse<T> {
    /// Every needed byte was resident.
    Complete(T),
    /// Fetch these ranges, [`HeaderBuffer::insert`] them, and parse again. Never empty; sorted,
    /// disjoint, non-adjacent, and never overlapping bytes already in the buffer.
    Incomplete(Vec<ByteRange>),
}

/// Header bytes fetched so far, keyed by file offset.
///
/// Chunks are kept sorted and coalesced: inserting bytes that overlap or touch a resident chunk
/// merges them, so a read spanning two fetches always resolves. Typical use: insert a
/// speculative 16–128 KiB prefix at offset 0, then loop on [`Self::parse`], fetching whatever
/// [`Parse::Incomplete`] asks for.
///
/// ```
/// use cog_header::{HeaderBuffer, Parse, ParseLimits};
///
/// # fn fetch(file: &[u8], r: cog_header::ByteRange) -> &[u8] {
/// #     let end = (r.end() as usize).min(file.len());
/// #     &file[(r.start() as usize).min(end)..end]
/// # }
/// # fn run(file: &[u8]) -> Result<(), cog_header::TiffError> {
/// let mut buf = HeaderBuffer::new();
/// // The speculative prefix may be short; follow-up fetches must not be.
/// buf.insert(0, &file[..file.len().min(16 * 1024)]);
/// let index = loop {
///     match buf.parse(&ParseLimits::default())? {
///         Parse::Complete(index) => break index,
///         Parse::Incomplete(ranges) => {
///             for r in ranges {
///                 let bytes = fetch(file, r);
///                 if (bytes.len() as u64) < r.len() {
///                     // Past EOF: retrying would request the same range forever.
///                     return Err(cog_header::TiffError::Truncated {
///                         required: r.end(),
///                         available: r.start() + bytes.len() as u64,
///                     });
///                 }
///                 buf.insert(r.start(), bytes);
///             }
///         }
///     }
/// };
/// # let _ = index;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderBuffer {
    /// Sorted by offset; no two chunks overlap or touch; none is empty.
    chunks: Vec<(u64, Vec<u8>)>,
}

impl HeaderBuffer {
    /// An empty buffer.
    #[must_use]
    pub const fn new() -> Self {
        Self { chunks: Vec::new() }
    }

    /// Add `bytes` read from file offset `offset`. Bytes already resident are kept (the file is
    /// assumed immutable); bytes past `u64::MAX` are dropped.
    ///
    /// On 32-bit targets (such as `wasm32`), returns [`TiffError::Corrupt`] instead of truncating
    /// or panicking if coalescing adjacent chunks would span more than `isize::MAX` bytes.
    pub fn try_insert(&mut self, offset: u64, bytes: &[u8]) -> Result<(), TiffError> {
        let max_len = usize::try_from(u64::MAX - offset).unwrap_or(usize::MAX);
        let bytes = &bytes[..bytes.len().min(max_len)];
        if bytes.is_empty() {
            return Ok(());
        }
        let end = offset + bytes.len() as u64;
        // Chunks [lo, hi) overlap or touch [offset, end).
        let lo = self
            .chunks
            .partition_point(|(base, data)| base + (data.len() as u64) < offset);
        let hi = self.chunks.partition_point(|(base, _)| *base <= end);
        if lo == hi {
            self.chunks.insert(lo, (offset, bytes.to_vec()));
            return Ok(());
        }
        if hi - lo == 1 {
            let (base, data) = &mut self.chunks[lo];
            let chunk_end = *base + data.len() as u64;
            if end <= chunk_end && offset >= *base {
                return Ok(()); // wholly resident; existing bytes win
            }
            if offset >= *base {
                // Right-edge extension: append only the new tail.
                let skip = usize::try_from(chunk_end - offset).map_err(|_| {
                    TiffError::corrupt("header buffer chunk span exceeds addressable memory")
                })?;
                let tail = &bytes[skip..];
                if data
                    .len()
                    .checked_add(tail.len())
                    .is_none_or(|n| n > isize::MAX as usize)
                {
                    return Err(TiffError::corrupt(
                        "header buffer chunk span exceeds addressable memory",
                    ));
                }
                data.extend_from_slice(tail);
                return Ok(());
            }
        }
        let start = offset.min(self.chunks[lo].0);
        let (last_base, last) = &self.chunks[hi - 1];
        let merged_end = end.max(last_base + last.len() as u64);
        let merged_len = usize::try_from(merged_end - start)
            .ok()
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| {
                TiffError::corrupt("header buffer chunk span exceeds addressable memory")
            })?;
        let at = usize::try_from(offset - start).map_err(|_| {
            TiffError::corrupt("header buffer chunk span exceeds addressable memory")
        })?;
        let mut merged = vec![0u8; merged_len];
        merged[at..at + bytes.len()].copy_from_slice(bytes);
        for (base, data) in self.chunks.drain(lo..hi) {
            let at = (base - start) as usize;
            merged[at..at + data.len()].copy_from_slice(&data);
        }
        self.chunks.insert(lo, (start, merged));
        Ok(())
    }

    /// Add `bytes` read from file offset `offset`. Bytes already resident are kept (the file is
    /// assumed immutable); bytes past `u64::MAX` are dropped.
    pub fn insert(&mut self, offset: u64, bytes: &[u8]) {
        let _ = self.try_insert(offset, bytes);
    }

    /// Total resident bytes.
    pub fn resident_len(&self) -> u64 {
        self.chunks.iter().map(|(_, d)| d.len() as u64).sum()
    }

    /// Parse the header, IFDs and out-of-line tag arrays from the resident bytes.
    ///
    /// Each round reports every range knowable from what is resident (all missing tag arrays of
    /// resident IFDs, plus the next IFD), so a typical COG completes in one or two rounds.
    ///
    /// # Errors
    ///
    /// Any [`TiffError`] the resident bytes prove; never [`TiffError::Truncated`].
    pub fn parse(&self, limits: &ParseLimits) -> Result<Parse<CogIndex>, TiffError> {
        Ok(match crate::parser::parse_sparse(&self.chunks, limits)? {
            Ok(index) => Parse::Complete(index),
            Err(missing) => Parse::Incomplete(self.subtract_resident(missing)),
        })
    }

    /// Slice `[offset, offset + len)` if it lies inside one chunk.
    pub(crate) fn lookup(chunks: &[(u64, Vec<u8>)], offset: u64, end: u64) -> Option<&[u8]> {
        let i = chunks.partition_point(|(base, _)| *base <= offset);
        let (base, data) = chunks.get(i.checked_sub(1)?)?;
        let s = usize::try_from(offset - base).ok()?;
        let e = usize::try_from(end - base).ok()?;
        data.get(s..e)
    }

    /// Remove resident bytes from `missing`, then sort and merge.
    fn subtract_resident(&self, missing: Vec<ByteRange>) -> Vec<ByteRange> {
        let mut out: Vec<ByteRange> = Vec::with_capacity(missing.len());
        for r in missing {
            let mut cur = r.start();
            let first = self
                .chunks
                .partition_point(|(base, data)| base + data.len() as u64 <= cur);
            for (base, data) in &self.chunks[first..] {
                if *base >= r.end() {
                    break;
                }
                if *base > cur {
                    out.extend(ByteRange::new(cur, *base));
                }
                cur = cur.max(base + data.len() as u64);
            }
            if cur < r.end() {
                out.extend(ByteRange::new(cur, r.end()));
            }
        }
        out.sort_unstable();
        let mut merged: Vec<ByteRange> = Vec::with_capacity(out.len());
        for r in out {
            match merged.last_mut() {
                Some(last) if r.start() <= last.end() => {
                    if let Some(joined) = ByteRange::new(last.start(), last.end().max(r.end())) {
                        *last = joined;
                    }
                }
                _ => merged.push(r),
            }
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: u64, e: u64) -> ByteRange {
        ByteRange::new(s, e).unwrap()
    }

    #[test]
    fn insert_coalesces_overlapping_and_adjacent_chunks() {
        let mut b = HeaderBuffer::new();
        b.insert(10, &[1, 2]);
        b.insert(20, &[3]);
        b.insert(12, &[9; 8]); // touches both
        assert_eq!(b.chunks.len(), 1);
        assert_eq!(b.chunks[0].0, 10);
        assert_eq!(b.chunks[0].1, vec![1, 2, 9, 9, 9, 9, 9, 9, 9, 9, 3]);
        b.insert(0, &[7; 3]);
        b.insert(5, &[]);
        assert_eq!(b.chunks.len(), 2);
        // Existing bytes win over a conflicting re-fetch.
        b.insert(9, &[0, 0]);
        assert_eq!(b.chunks.len(), 2);
        assert_eq!(&b.chunks[1].1[..3], &[0, 1, 2]);
        assert_eq!(b.resident_len(), 3 + 12);
        assert_eq!(
            HeaderBuffer::lookup(&b.chunks, 9, 21),
            Some(&b.chunks[1].1[..])
        );
        assert_eq!(HeaderBuffer::lookup(&b.chunks, 2, 4), None);
        // Saturates at u64::MAX instead of overflowing.
        b.insert(u64::MAX - 1, &[1, 2, 3]);
        assert_eq!(b.chunks.last().unwrap().1, vec![1]);
    }

    #[test]
    fn contained_and_right_edge_inserts_extend_in_place() {
        let mut b = HeaderBuffer::new();
        b.insert(4, &[1, 2, 3, 4]);
        b.insert(5, &[9, 9]); // contained: no change
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4])]);
        b.insert(6, &[9, 9, 5, 6]); // overlaps the right edge
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4, 5, 6])]);
        b.insert(10, &[7]); // touches the right edge
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4, 5, 6, 7])]);
        // Many sequential appends keep one chunk and never reallocate below capacity growth.
        let mut seq = HeaderBuffer::new();
        for i in 0..1000u64 {
            seq.insert(i * 8, &[i as u8; 8]);
        }
        assert_eq!(seq.chunks.len(), 1);
        assert_eq!(seq.resident_len(), 8000);
    }

    #[test]
    fn short_follow_up_fetch_makes_no_progress() {
        // A truncated file: the parser keeps asking for the same range once the fetcher
        // clamps at EOF, so callers must treat a short follow-up fetch as truncation.
        let mut file = vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0];
        file.truncate(10);
        let mut b = HeaderBuffer::new();
        b.insert(0, &file);
        let Parse::Incomplete(first) = b.parse(&ParseLimits::default()).unwrap() else {
            panic!("truncated file must be incomplete");
        };
        for r in &first {
            let end = (r.end() as usize).min(file.len());
            let got = &file[(r.start() as usize).min(end)..end];
            assert!((got.len() as u64) < r.len());
            b.insert(r.start(), got);
        }
        let Parse::Incomplete(second) = b.parse(&ParseLimits::default()).unwrap() else {
            panic!("still incomplete");
        };
        assert_eq!(first, second);
    }

    #[test]
    fn incomplete_ranges_exclude_resident_bytes() {
        let mut b = HeaderBuffer::new();
        b.insert(10, &[0; 10]);
        b.insert(30, &[0; 10]);
        let got = b.subtract_resident(vec![r(5, 45), r(0, 3), r(2, 6), r(12, 18)]);
        assert_eq!(got, vec![r(0, 10), r(20, 30), r(40, 45)]);
    }
}
