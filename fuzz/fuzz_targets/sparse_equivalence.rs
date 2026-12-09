//! `sparse_equivalence(file, initial_ranges)`: drive `parse_cog_sparse_batch` by serving the
//! requested ranges from an immutable in-memory file and compare the completed index with
//! `parse_cog` over the whole file.
//!
//! Invariants:
//! - every requested range has `start <= end` (checked range ends);
//! - every successful fetch round makes progress (adds at least one new resident byte);
//! - a completed sparse index has the same IFDs and tile locations as `parse_cog`;
//! - a sparse parse error on in-file data implies `parse_cog` errors too.
//!
//! A request that reaches past EOF may terminate the driver as "truncated": a header-only
//! parser cannot know the physical file size, so that is not a failure.
#![no_main]

use cog_header::{CogIndex, SparseParseResult, TiffError, parse_cog, parse_cog_sparse_batch};
use libfuzzer_sys::fuzz_target;

const MAX_ROUNDS: usize = 4096;

/// Wire layout: `n_ranges` (u8), four `(start, len)` u16 LE pairs, then the file bytes verbatim.
/// Parsed by hand rather than through `Arbitrary`: its `Vec<u8>` impl interleaves a continuation
/// flag before every element, which would destroy the `II`/`MM` header of every checked-in seed.
struct Input<'a> {
    /// Number of `initial_ranges` used (`% 5`).
    n_ranges: u8,
    /// `(start, len)` ranges pre-fetched before the first round (clamped to the file).
    initial_ranges: [(u16, u16); 4],
    /// The immutable file (rest of the input).
    file: &'a [u8],
}

impl<'a> Input<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let (head, file) = data.split_at_checked(17)?;
        let mut initial_ranges = [(0u16, 0u16); 4];
        for (i, r) in initial_ranges.iter_mut().enumerate() {
            let at = 1 + 4 * i;
            *r = (
                u16::from_le_bytes([head[at], head[at + 1]]),
                u16::from_le_bytes([head[at + 2], head[at + 3]]),
            );
        }
        Some(Self {
            n_ranges: head[0],
            initial_ranges,
            file,
        })
    }
}

/// The `(offset, bytes)` chunks handed to the parser. The sparse backing serves a read only
/// from a single chunk that contains it, so "progress" means a requested range that no
/// existing chunk contains was added.
struct Fetcher<'a> {
    file: &'a [u8],
    chunks: Vec<(u64, Vec<u8>)>,
}

enum Fetch {
    Progress,
    NoProgress,
    PastEof,
}

impl<'a> Fetcher<'a> {
    fn new(file: &'a [u8]) -> Self {
        Self {
            file,
            chunks: Vec::new(),
        }
    }

    /// Serve `[start, end)`, clamped to the file.
    fn fetch(&mut self, start: u64, end: u64) -> Fetch {
        assert!(start <= end, "inverted range [{start}, {end})");
        let len = self.file.len() as u64;
        if start >= len {
            return Fetch::PastEof;
        }
        let past_eof = end > len;
        let clamped_end = end.min(len);
        let covered = self
            .chunks
            .iter()
            .any(|(base, data)| *base <= start && clamped_end <= base + data.len() as u64);
        if !covered {
            let (s, e) = (start as usize, clamped_end as usize);
            self.chunks.push((start, self.file[s..e].to_vec()));
            Fetch::Progress
        } else if past_eof {
            Fetch::PastEof
        } else {
            Fetch::NoProgress
        }
    }
}

fn assert_equivalent(sparse: &CogIndex, full: &CogIndex) {
    assert_eq!(sparse.byte_order, full.byte_order);
    assert_eq!(sparse.is_bigtiff, full.is_bigtiff);
    assert_eq!(sparse.main_ifd_offset, full.main_ifd_offset);
    assert_eq!(sparse.ifd_offsets, full.ifd_offsets);
    assert_eq!(sparse.ifds.len(), full.ifds.len());
    for (a, b) in sparse.ifds.iter().zip(full.ifds.iter()) {
        assert_eq!((a.width, a.height), (b.width, b.height));
        assert_eq!(
            (a.tiles_across, a.tiles_down),
            (b.tiles_across, b.tiles_down)
        );
        assert_eq!(a.samples_per_pixel, b.samples_per_pixel);
        assert_eq!(a.tile_offsets, b.tile_offsets);
        assert_eq!(a.tile_byte_counts, b.tile_byte_counts);
        // Spot-check the public lookup on the first tiles of every band.
        for band in 0..a.samples_per_pixel.min(4) {
            for ty in 0..a.tiles_down.min(4) {
                for tx in 0..a.tiles_across.min(4) {
                    assert_eq!(a.tile(tx, ty, band).ok(), b.tile(tx, ty, band).ok());
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(input) = Input::parse(data) else {
        return;
    };
    let file = input.file;
    let mut fetcher = Fetcher::new(file);
    for &(start, len) in input
        .initial_ranges
        .iter()
        .take(usize::from(input.n_ranges % 5))
    {
        let start = u64::from(start);
        let _ = fetcher.fetch(start, start + u64::from(len));
    }

    for _ in 0..MAX_ROUNDS {
        let ranges = match parse_cog_sparse_batch(&fetcher.chunks) {
            Ok(SparseParseResult::Complete(sparse)) => {
                let full = parse_cog(file).expect("sparse parse completed but parse_cog failed");
                assert_equivalent(&sparse, &full);
                return;
            }
            Ok(SparseParseResult::NeedsRanges(ranges)) => {
                assert!(!ranges.is_empty(), "NeedsRanges with no ranges");
                ranges
            }
            Err(TiffError::NeedRange { offset, end }) => vec![(offset, end)],
            Err(_) => {
                assert!(
                    parse_cog(file).is_err(),
                    "sparse parse failed on resident data but parse_cog succeeded"
                );
                return;
            }
        };
        let mut progressed = false;
        let mut truncated = false;
        for (start, end) in ranges {
            match fetcher.fetch(start, end) {
                Fetch::Progress => progressed = true,
                Fetch::PastEof => truncated = true,
                Fetch::NoProgress => {}
            }
        }
        if !progressed {
            assert!(truncated, "fetch round made no progress on in-file ranges");
            return;
        }
    }
});
