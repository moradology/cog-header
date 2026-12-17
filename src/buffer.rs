//! Incremental (sans-IO) parsing: [`HeaderBuffer`], [`Parse`], and the shared [`ParseLimits`].

#[allow(unused_imports)]
use crate::prelude::*;

use alloc::borrow::Cow;
use core::future::Future;
use core::ops::Range;

use crate::error::TiffError;
use crate::index::CogIndex;
use crate::types::ByteRange;

/// Default [`ParseLimits::max_rounds`].
pub(crate) const DEFAULT_MAX_ROUNDS: usize = 64;
/// Default [`ParseLimits::max_ifds`].
pub(crate) const DEFAULT_MAX_IFDS: usize = 4096;
/// Default [`ParseLimits::max_metadata_bytes`] (64 MiB).
pub(crate) const DEFAULT_MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;
/// Default [`ParseLimits::max_ifd_entries`].
pub(crate) const DEFAULT_MAX_IFD_ENTRIES: u64 = 65_536;
/// Default [`ParseLimits::max_total_ifd_entries`].
pub(crate) const DEFAULT_MAX_TOTAL_IFD_ENTRIES: u64 = 1 << 20;
/// Default [`ParseLimits::max_tag_array_bytes`] (32 MiB).
pub(crate) const DEFAULT_MAX_TAG_ARRAY_BYTES: u64 = 32 * 1024 * 1024;
/// Default [`ParseLimits::max_jpeg_tables_bytes`] (64 KiB).
pub(crate) const DEFAULT_MAX_JPEG_TABLES_BYTES: usize = 64 * 1024;

/// Resource limits shared by [`crate::parse_cog`], [`crate::parse_cog_with_limits`],
/// [`HeaderBuffer::parse`] and [`crate::parse_grids`].
///
/// Cumulative budgets (`max_ifds`, `max_metadata_bytes`) apply to a whole parse; per-IFD /
/// per-tag caps (`max_ifd_entries`, `max_tag_array_bytes`, `max_jpeg_tables_bytes`) guard
/// individual structures. `#[non_exhaustive]`: start with
/// [`Self::default`] and use the named builders or adjust the public fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ParseLimits {
    /// Maximum number of visited and pending IFDs, including `SubIFDs`.
    /// Default: 4096.
    pub max_ifds: usize,
    /// Budget for decoded tag arrays, and separately for metadata retained by the result.
    /// Default: 64 MiB.
    pub max_metadata_bytes: usize,
    /// Maximum number of directory entries in a single IFD.
    /// Default: 65,536.
    pub max_ifd_entries: u64,
    /// Maximum cumulative number of directory entries across every IFD visited in one parse.
    /// Overlapping IFDs can each claim `max_ifd_entries` entries from a few bytes of file, so
    /// this bounds the CPU a hostile file can force. Default: 1,048,576.
    pub max_total_ifd_entries: u64,
    /// Maximum wire or decoded byte size of a single tag array.
    /// Default: 32 MiB.
    pub max_tag_array_bytes: u64,
    /// Maximum byte size of a `JPEGTables` (tag 347) payload.
    /// Default: 64 KiB.
    pub max_jpeg_tables_bytes: usize,
    /// Maximum number of fetch waves (rounds of [`Parse::Incomplete`]) that the driver loops
    /// [`HeaderBuffer::parse_with`] and [`HeaderBuffer::parse_blocking`] will issue.
    ///
    /// Every wave is one network round trip, so this bounds the latency and request count a
    /// hostile file can force with a long chain of IFDs, each of which is only discoverable
    /// after the previous one has been fetched. Exceeding it returns
    /// [`TiffError::LimitExceeded`] with `limit: "max_rounds"`.
    ///
    /// [`CogIndex::open_with`] and [`CogIndex::open_blocking`] always use the default; call the
    /// `HeaderBuffer` drivers to use a different value. [`HeaderBuffer::parse`] performs no I/O
    /// and ignores this field. Default: 64.
    pub max_rounds: usize,
}

impl ParseLimits {
    /// Set [`Self::max_ifds`].
    #[must_use]
    pub const fn with_max_ifds(mut self, value: usize) -> Self {
        self.max_ifds = value;
        self
    }

    /// Set [`Self::max_metadata_bytes`].
    #[must_use]
    pub const fn with_max_metadata_bytes(mut self, value: usize) -> Self {
        self.max_metadata_bytes = value;
        self
    }

    /// Set [`Self::max_ifd_entries`].
    #[must_use]
    pub const fn with_max_ifd_entries(mut self, value: u64) -> Self {
        self.max_ifd_entries = value;
        self
    }

    /// Set [`Self::max_total_ifd_entries`].
    #[must_use]
    pub const fn with_max_total_ifd_entries(mut self, value: u64) -> Self {
        self.max_total_ifd_entries = value;
        self
    }

    /// Set [`Self::max_tag_array_bytes`].
    #[must_use]
    pub const fn with_max_tag_array_bytes(mut self, value: u64) -> Self {
        self.max_tag_array_bytes = value;
        self
    }

    /// Set [`Self::max_jpeg_tables_bytes`].
    #[must_use]
    pub const fn with_max_jpeg_tables_bytes(mut self, value: usize) -> Self {
        self.max_jpeg_tables_bytes = value;
        self
    }

    /// Set [`Self::max_rounds`].
    #[must_use]
    pub const fn with_max_rounds(mut self, value: usize) -> Self {
        self.max_rounds = value;
        self
    }

    const DEFAULT: Self = Self {
        max_ifds: DEFAULT_MAX_IFDS,
        max_metadata_bytes: DEFAULT_MAX_METADATA_BYTES,
        max_ifd_entries: DEFAULT_MAX_IFD_ENTRIES,
        max_total_ifd_entries: DEFAULT_MAX_TOTAL_IFD_ENTRIES,
        max_tag_array_bytes: DEFAULT_MAX_TAG_ARRAY_BYTES,
        max_jpeg_tables_bytes: DEFAULT_MAX_JPEG_TABLES_BYTES,
        max_rounds: DEFAULT_MAX_ROUNDS,
    };
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Outcome of an incremental parse.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum Parse<T> {
    /// Every needed byte was resident.
    Complete(T),
    /// Fetch these ranges, [`HeaderBuffer::insert_range`] them, and parse again. Never empty; sorted,
    /// disjoint, non-adjacent, and never overlapping bytes already in the buffer.
    /// An IFD request may include up to 1 KiB starting at its entry count. A
    /// response may stop at EOF after [`ByteRange::required_end`] is reached.
    Incomplete(Vec<ByteRange>),
}

/// Header bytes fetched so far, keyed by file offset.
///
/// Chunks are kept sorted and coalesced: inserting bytes that overlap or touch a resident chunk
/// merges them, so a read spanning two fetches always resolves. Typical use: insert a
/// speculative 16–128 KiB prefix at offset 0, then loop on [`Self::parse`], fetching whatever
/// [`Parse::Incomplete`] asks for and inserting each response with [`Self::insert_range`]. Short responses
/// signal EOF. Use [`Self::with_file_len`] to clamp requests when the file size is known.
///
/// ```
/// use cog_header::{HeaderBuffer, Parse};
///
/// # fn fetch(file: &[u8], r: cog_header::ByteRange) -> &[u8] {
/// #     let end = (r.end() as usize).min(file.len());
/// #     &file[(r.start() as usize).min(end)..end]
/// # }
/// # fn run(file: &[u8]) -> Result<(), cog_header::TiffError> {
/// let mut buf = HeaderBuffer::new();
/// // The speculative prefix may be short; follow-up fetches use `insert_range` so EOF errors cleanly.
/// buf.insert(0, &file[..file.len().min(16 * 1024)])?;
/// let index = loop {
///     match buf.parse()? {
///         Parse::Complete(index) => break index,
///         Parse::Incomplete(ranges) => {
///             for r in ranges {
///                 buf.insert_range(r, fetch(file, r))?;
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
    file_len: Option<u64>,
    limits: ParseLimits,
}

impl HeaderBuffer {
    /// An empty buffer.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_limits(None, ParseLimits::DEFAULT)
    }

    /// Use these limits for every parse. Pass `None` for an unknown file length.
    #[must_use]
    pub const fn with_limits(file_len: Option<u64>, limits: ParseLimits) -> Self {
        Self {
            chunks: Vec::new(),
            file_len,
            limits,
        }
    }

    /// An empty buffer with a known file length. Use this for readers that require
    /// exact ranges. Requests stop at EOF and missing required bytes beyond it
    /// produce [`TiffError::Truncated`].
    #[must_use]
    pub const fn with_file_len(file_len: u64) -> Self {
        Self::with_limits(Some(file_len), ParseLimits::DEFAULT)
    }

    /// Add `bytes` read from file offset `offset`. Bytes already resident are kept (the file is
    /// assumed immutable); bytes past the known file length or `u64::MAX` are dropped.
    ///
    /// Pass a slice or transfer a `Vec<u8>` to avoid copying a disjoint chunk.
    ///
    /// # Errors
    ///
    /// On 32-bit targets (such as `wasm32`), returns [`TiffError::Corrupt`] instead of truncating
    /// or panicking if coalescing adjacent chunks would span more than `isize::MAX` bytes.
    pub fn insert<'a>(
        &mut self,
        offset: u64,
        bytes: impl Into<Cow<'a, [u8]>>,
    ) -> Result<(), TiffError> {
        let bytes = bytes.into();
        let max_len = usize::try_from(self.file_len.unwrap_or(u64::MAX).saturating_sub(offset))
            .unwrap_or(usize::MAX);
        let len = bytes.len().min(max_len);
        if len == 0 {
            return Ok(());
        }
        let end = offset + len as u64;
        // Chunks [lo, hi) overlap or touch [offset, end).
        let lo = self
            .chunks
            .partition_point(|(base, data)| base + (data.len() as u64) < offset);
        let hi = self.chunks.partition_point(|(base, _)| *base <= end);
        if lo == hi {
            let chunk = match bytes {
                Cow::Borrowed(slice) => slice[..len].to_vec(),
                Cow::Owned(mut data) => {
                    data.truncate(len);
                    data
                }
            };
            self.chunks.insert(lo, (offset, chunk));
            return Ok(());
        }
        let bytes = &bytes[..len];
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

    /// Insert a response starting at `range.start()`, caching any extra bytes too.
    ///
    /// Pass the original range from [`Parse::Incomplete`]. A short response signals
    /// EOF and is accepted only for a speculative suffix. The next [`Self::parse`]
    /// checks the actual IFD size against that EOF. For partial transport reads
    /// that do not signify EOF, use [`Self::insert`] instead.
    ///
    /// # Errors
    ///
    /// [`TiffError::Truncated`] if required bytes are missing or the response ends
    /// before a known file end, or [`TiffError::Corrupt`] on coalescing overflow.
    pub fn insert_range<'a>(
        &mut self,
        range: ByteRange,
        bytes: impl Into<Cow<'a, [u8]>>,
    ) -> Result<(), TiffError> {
        let bytes = bytes.into();
        let file_len = self.response_file_len(range, bytes.len())?;
        self.insert(range.start(), bytes)?;
        self.file_len = file_len;
        Ok(())
    }

    fn response_file_len(&self, range: ByteRange, len: usize) -> Result<Option<u64>, TiffError> {
        let available = range.start().saturating_add(len as u64);
        if available >= range.end() {
            return Ok(self.file_len);
        }
        let required = if self.file_len.is_some() {
            range.end()
        } else {
            range.required_end()
        };
        if available < required {
            return Err(TiffError::Truncated {
                required,
                available,
            });
        }
        Ok(Some(available))
    }

    /// Return the contiguous resident slice covering `range`, or `None` if any byte in `range` is
    /// missing.
    ///
    /// Empty ranges always return `Some(&[])`.
    #[inline]
    #[must_use]
    pub fn get(&self, range: ByteRange) -> Option<&[u8]> {
        if range.is_empty() {
            return Some(&[]);
        }
        Self::lookup(&self.chunks, range.start(), range.end())
    }

    /// `true` when every byte of `range` is resident in the buffer.
    #[inline]
    #[must_use]
    pub fn contains(&self, range: ByteRange) -> bool {
        self.get(range).is_some()
    }

    /// Sub-ranges of `range` that are not yet resident, sorted, disjoint, and non-adjacent.
    #[must_use]
    pub fn missing(&self, range: ByteRange) -> Vec<ByteRange> {
        let mut out = Vec::new();
        self.push_missing(range, &mut out);
        out
    }

    /// Exclusive end offset of the contiguous resident span starting at `offset`, or `offset`
    /// itself if the byte at `offset` is not resident.
    #[inline]
    #[must_use]
    pub fn resident_end_from(&self, offset: u64) -> u64 {
        let i = self.chunks.partition_point(|(base, _)| *base <= offset);
        if let Some((base, data)) = i.checked_sub(1).and_then(|idx| self.chunks.get(idx)) {
            let end = *base + data.len() as u64;
            if offset < end {
                return end;
            }
        }
        offset
    }

    /// `true` when no bytes have been inserted.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Total resident bytes.
    #[inline]
    #[must_use]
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
    /// Any [`TiffError`] the resident bytes prove, including [`TiffError::Truncated`]
    /// if a required byte lies beyond a supplied or inferred file length.
    pub fn parse(&self) -> Result<Parse<CogIndex>, TiffError> {
        Ok(
            match crate::parser::parse_sparse(&self.chunks, self.limits)? {
                Ok(index) => Parse::Complete(index),
                Err(missing) => {
                    if let Some(available) = self.file_len
                        && let Some(required) = missing
                            .iter()
                            .map(|r| r.required_end())
                            .find(|&end| end > available)
                    {
                        return Err(TiffError::Truncated {
                            required,
                            available,
                        });
                    }
                    Parse::Incomplete(self.subtract_resident(missing))
                }
            },
        )
    }

    /// Drive [`Self::parse`] to completion with an async *wave closure*.
    ///
    /// Each time the parser reports [`Parse::Incomplete`], `fetch` is called once with **all**
    /// missing ranges (one wave = one round trip) and must return one buffer per range, in the
    /// same order. Return the available prefix for requests crossing EOF. Missing
    /// required bytes produce [`TiffError::Truncated`]. At most
    /// [`ParseLimits::max_rounds`] waves are issued; exceeding it yields
    /// [`TiffError::LimitExceeded`] (`limit: "max_rounds"`).
    ///
    /// The returned future borrows `self` and is `Send` whenever `fetch` and its futures are.
    ///
    /// # Writing the closure
    ///
    /// `fetch` is an ordinary `FnMut(Vec<Range<u64>>) -> Fut`, so an *async closure* works
    /// directly. Use `async |r| ...` when the closure only needs to borrow state that outlives
    /// the parse (for example a shared `&client`); use `async move |r| ...` when it must own
    /// its captures, e.g. a cloned `Arc` handle, or when the future has to be `'static` to be
    /// spawned on a multi-threaded executor. The closure is called once per wave, so owned
    /// captures should be cheap to reuse (clone a handle inside, don't move a value out).
    /// Note that a non-`move` async closure cannot *mutably* borrow its environment across
    /// waves: the returned future would borrow the closure itself, which `Fut` cannot express.
    ///
    /// ```no_run
    /// use cog_header::{CogIndex, HeaderBuffer, TiffError};
    /// use std::ops::Range;
    ///
    /// async fn read(_file: &[u8], rs: &[Range<u64>]) -> Vec<Vec<u8>> { vec![vec![]; rs.len()] }
    ///
    /// async fn open(file: &[u8]) -> Result<CogIndex, TiffError> {
    ///     let mut buf = HeaderBuffer::new();
    ///     // Borrowing closure: `file` outlives the parse.
    ///     buf.parse_with(async |rs: Vec<Range<u64>>| {
    ///         Ok::<_, TiffError>(read(file, &rs).await)
    ///     })
    ///     .await
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Any parse error, the caller's fetch error `E`, a response with the wrong number of
    /// buffers ([`TiffError::Corrupt`]), or the round limit.
    pub async fn parse_with<F, Fut, E>(&mut self, mut fetch: F) -> Result<CogIndex, E>
    where
        F: FnMut(Vec<Range<u64>>) -> Fut,
        Fut: Future<Output = Result<Vec<Vec<u8>>, E>>,
        E: From<TiffError>,
    {
        let mut rounds = 0usize;
        loop {
            let missing = match self.parse()? {
                Parse::Complete(index) => return Ok(index),
                Parse::Incomplete(missing) => missing,
            };
            rounds = self.begin_wave(rounds)?;
            let bodies = fetch(missing.iter().map(|r| (*r).into()).collect()).await?;
            self.apply_wave(&missing, bodies)?;
        }
    }

    /// Blocking twin of [`Self::parse_with`], for synchronous readers (files, `pread`, blocking
    /// HTTP). `fetch` receives all missing ranges for one wave and returns one buffer per
    /// range, in order, shortened only at EOF. Honors [`ParseLimits::max_rounds`].
    ///
    /// ```no_run
    /// use cog_header::{HeaderBuffer, TiffError};
    ///
    /// let mut buf = HeaderBuffer::new();
    /// let index = buf.parse_blocking(|ranges| {
    ///     Ok::<_, TiffError>(ranges.iter().map(|_| Vec::new()).collect())
    /// });
    /// # let _ = index;
    /// ```
    ///
    /// # Errors
    ///
    /// Same as [`Self::parse_with`].
    pub fn parse_blocking<F, E>(&mut self, mut fetch: F) -> Result<CogIndex, E>
    where
        F: FnMut(Vec<Range<u64>>) -> Result<Vec<Vec<u8>>, E>,
        E: From<TiffError>,
    {
        let mut rounds = 0usize;
        loop {
            let missing = match self.parse()? {
                Parse::Complete(index) => return Ok(index),
                Parse::Incomplete(missing) => missing,
            };
            rounds = self.begin_wave(rounds)?;
            let bodies = fetch(missing.iter().map(|r| (*r).into()).collect())?;
            self.apply_wave(&missing, bodies)?;
        }
    }

    fn begin_wave(&self, rounds: usize) -> Result<usize, TiffError> {
        if rounds >= self.limits.max_rounds {
            return Err(TiffError::limit(
                "max_rounds",
                rounds as u64 + 1,
                self.limits.max_rounds as u64,
            ));
        }
        Ok(rounds + 1)
    }

    fn apply_wave(&mut self, ranges: &[ByteRange], bodies: Vec<Vec<u8>>) -> Result<(), TiffError> {
        if bodies.len() != ranges.len() {
            return Err(TiffError::corrupt(
                "fetch returned a different number of buffers than ranges requested",
            ));
        }
        for (r, b) in ranges.iter().zip(bodies) {
            self.insert_range(*r, b)?;
        }
        Ok(())
    }

    /// Slice `[offset, offset + len)` if it lies inside one chunk.
    pub(crate) fn lookup(chunks: &[(u64, Vec<u8>)], offset: u64, end: u64) -> Option<&[u8]> {
        let i = chunks.partition_point(|(base, _)| *base <= offset);
        let (base, data) = chunks.get(i.checked_sub(1)?)?;
        let s = usize::try_from(offset - base).ok()?;
        let e = usize::try_from(end - base).ok()?;
        data.get(s..e)
    }

    /// Append non-resident sub-ranges of `range` to `out` in ascending order.
    fn push_missing(&self, range: ByteRange, out: &mut Vec<ByteRange>) {
        if range.is_empty() {
            return;
        }
        let mut cur = range.start();
        let first = self
            .chunks
            .partition_point(|(base, data)| base + data.len() as u64 <= cur);
        // Stop speculative reads at the first resident byte after the count.
        // Never request a separate gap just to fill optional padding.
        let mut end = range.end().min(self.file_len.unwrap_or(u64::MAX));
        for (base, data) in &self.chunks[first..] {
            if *base >= range.required_end() {
                end = end.min(*base);
                break;
            }
            if *base > cur {
                out.extend(ByteRange::from_start_end(cur, *base));
            }
            cur = cur.max(base + data.len() as u64);
        }
        if cur < range.required_end() {
            out.extend(
                ByteRange::from_start_end(cur, range.required_end()).map(|r| r.prefetch_to(end)),
            );
        }
    }

    /// Remove resident bytes from `missing`, then sort and merge.
    fn subtract_resident(&self, missing: Vec<ByteRange>) -> Vec<ByteRange> {
        let mut out: Vec<ByteRange> = Vec::with_capacity(missing.len());
        for r in missing {
            self.push_missing(r, &mut out);
        }
        out.sort_unstable();
        let mut merged: Vec<ByteRange> = Vec::with_capacity(out.len());
        for r in out {
            match merged.last_mut() {
                Some(last) if r.start() <= last.end() => {
                    if let Some(joined) = ByteRange::from_start_end(
                        last.start(),
                        last.required_end().max(r.required_end()),
                    ) {
                        *last = joined.prefetch_to(last.end().max(r.end()));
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
        ByteRange::from_start_end(s, e).unwrap()
    }

    #[test]
    fn owned_insert_reuses_storage_and_respects_configured_eof() {
        let mut buf = HeaderBuffer::with_limits(Some(6), ParseLimits::default());
        let data = vec![1, 2, 3];
        let ptr = data.as_ptr();
        buf.insert(4, data).unwrap();
        let resident = buf.get(r(4, 6)).unwrap();
        assert_eq!(resident.as_ptr(), ptr);
        assert_eq!(resident, &[1, 2]);
        assert_eq!(buf.resident_len(), 2);
        assert!(matches!(
            buf.parse(),
            Err(TiffError::Truncated { available: 6, .. })
        ));
    }

    #[test]
    fn insert_coalesces_overlapping_and_adjacent_chunks() {
        let mut b = HeaderBuffer::new();
        b.insert(10, &[1, 2]).unwrap();
        b.insert(20, &[3]).unwrap();
        b.insert(12, &[9; 8]).unwrap(); // touches both
        assert_eq!(b.chunks.len(), 1);
        assert_eq!(b.chunks[0].0, 10);
        assert_eq!(b.chunks[0].1, vec![1, 2, 9, 9, 9, 9, 9, 9, 9, 9, 3]);
        b.insert(0, &[7; 3]).unwrap();
        b.insert(5, &[]).unwrap();
        assert_eq!(b.chunks.len(), 2);
        // Existing bytes win over a conflicting re-fetch.
        b.insert(9, &[0, 0]).unwrap();
        assert_eq!(b.chunks.len(), 2);
        assert_eq!(&b.chunks[1].1[..3], &[0, 1, 2]);
        assert_eq!(b.resident_len(), 3 + 12);
        assert_eq!(
            HeaderBuffer::lookup(&b.chunks, 9, 21),
            Some(&b.chunks[1].1[..])
        );
        assert_eq!(HeaderBuffer::lookup(&b.chunks, 2, 4), None);
        // Saturates at u64::MAX instead of overflowing.
        b.insert(u64::MAX - 1, &[1, 2, 3]).unwrap();
        assert_eq!(b.chunks.last().unwrap().1, vec![1]);
    }

    #[test]
    fn contained_and_right_edge_inserts_extend_in_place() {
        let mut b = HeaderBuffer::new();
        b.insert(4, &[1, 2, 3, 4]).unwrap();
        b.insert(5, &[9, 9]).unwrap(); // contained: no change
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4])]);
        b.insert(6, &[9, 9, 5, 6]).unwrap(); // overlaps the right edge
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4, 5, 6])]);
        b.insert(10, &[7]).unwrap(); // touches the right edge
        assert_eq!(b.chunks, vec![(4, vec![1, 2, 3, 4, 5, 6, 7])]);
        // Many sequential appends keep one chunk and never reallocate below capacity growth.
        let mut seq = HeaderBuffer::new();
        for i in 0..1000u64 {
            seq.insert(i * 8, &[i as u8; 8]).unwrap();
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
        b.insert(0, &file).unwrap();
        let Parse::Incomplete(first) = b.parse().unwrap() else {
            panic!("truncated file must be incomplete");
        };
        for r in &first {
            let end = (r.end() as usize).min(file.len());
            let got = &file[(r.start() as usize).min(end)..end];
            assert!((got.len() as u64) < r.len());
            b.insert(r.start(), got).unwrap();
        }
        let Parse::Incomplete(second) = b.parse().unwrap() else {
            panic!("still incomplete");
        };
        assert_eq!(first, second);
    }

    #[test]
    fn incomplete_ranges_exclude_resident_bytes() {
        let mut b = HeaderBuffer::new();
        b.insert(10, &[0; 10]).unwrap();
        b.insert(30, &[0; 10]).unwrap();
        let got = b.subtract_resident(vec![r(5, 45), r(0, 3), r(2, 6), r(12, 18)]);
        assert_eq!(got, vec![r(0, 10), r(20, 30), r(40, 45)]);
    }

    #[test]
    fn prefetch_stops_at_resident_bytes_and_preserves_merged_requirements() {
        let mut buf = HeaderBuffer::new();
        buf.insert(100, &[1]).unwrap();
        buf.insert(200, &[2]).unwrap();
        let requests = buf.subtract_resident(vec![r(100, 102).prefetch_to(1124), r(130, 150)]);
        assert_eq!(requests, [r(101, 200)]);
        let request = requests[0];
        assert_eq!(request.required_end(), 150);
        assert!(matches!(
            buf.insert_range(request, vec![0; 48]),
            Err(TiffError::Truncated {
                required: 150,
                available: 149
            })
        ));
        assert_eq!(buf.resident_len(), 2);
    }

    #[test]
    fn sparse_cache_inspection_and_insert_range() {
        let mut b = HeaderBuffer::new();
        assert!(b.is_empty());
        assert_eq!(b.resident_end_from(0), 0);
        assert_eq!(b.get(r(10, 10)), Some(&[][..]));
        assert!(b.contains(r(10, 10)));
        assert!(b.missing(r(10, 10)).is_empty());

        b.insert(10, vec![1, 2, 3, 4]).unwrap();
        assert!(!b.is_empty());
        assert_eq!(b.get(r(10, 14)), Some(&[1, 2, 3, 4][..]));
        assert_eq!(b.get(r(11, 13)), Some(&[2, 3][..]));
        assert_eq!(b.get(r(9, 14)), None);
        assert_eq!(b.get(r(10, 15)), None);
        assert!(b.contains(r(11, 13)));
        assert!(!b.contains(r(9, 14)));
        assert_eq!(b.resident_end_from(0), 0);
        assert_eq!(b.resident_end_from(10), 14);
        assert_eq!(b.resident_end_from(12), 14);
        assert_eq!(b.resident_end_from(14), 14);

        // insert_range rejects short reads with Truncated without modifying the buffer.
        let err = b.insert_range(r(20, 28), &[9, 9, 9]).unwrap_err();
        assert_eq!(
            err,
            TiffError::Truncated {
                required: 28,
                available: 23,
            }
        );
        assert!(!b.contains(r(20, 23)));

        // Exact or longer reads succeed and cache any prefetched tail.
        b.insert_range(r(20, 24), &[5, 6, 7, 8, 9]).unwrap();
        assert_eq!(b.get(r(20, 25)), Some(&[5, 6, 7, 8, 9][..]));
        assert_eq!(b.missing(r(5, 30)), vec![r(5, 10), r(14, 20), r(25, 30)]);

        // insert_range fills the gap and coalesces into one contiguous chunk.
        b.insert_range(r(14, 20), vec![0; 6]).unwrap();
        assert_eq!(b.resident_end_from(10), 25);
        assert!(b.contains(r(10, 25)));
        assert!(b.missing(r(10, 25)).is_empty());
        assert_eq!(b.chunks.len(), 1);
    }
}
