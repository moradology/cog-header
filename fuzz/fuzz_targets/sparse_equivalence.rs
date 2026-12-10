//! `sparse_equivalence(file, initial_ranges)`: drive `HeaderBuffer` by serving the requested
//! ranges from an immutable in-memory file and compare the completed index with `parse_cog`
//! over the whole file.
//!
//! Invariants:
//! - every `Incomplete` list is non-empty, sorted, disjoint and non-adjacent;
//! - no requested byte is already resident (so every in-file round makes progress);
//! - a completed incremental index equals `parse_cog`'s;
//! - an incremental parse error on in-file data implies `parse_cog` errors too, and the
//!   incremental parse never reports `Truncated`.
//!
//! A request that reaches past EOF may terminate the driver as "truncated": a header-only
//! parser cannot know the physical file size, so that is not a failure.
#![no_main]

use cog_header::{ByteRange, HeaderBuffer, Parse, ParseLimits, TiffError, parse_cog};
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

/// The buffer under test plus an independent record of which file bytes it holds.
struct Fetcher<'a> {
    file: &'a [u8],
    buf: HeaderBuffer,
    resident: Vec<bool>,
}

impl<'a> Fetcher<'a> {
    fn new(file: &'a [u8]) -> Self {
        Self {
            file,
            buf: HeaderBuffer::new(),
            resident: vec![false; file.len()],
        }
    }

    /// Serve `[start, end)` clamped to the file; `true` if the range reaches past EOF.
    fn fetch(&mut self, start: u64, end: u64) -> bool {
        let len = self.file.len() as u64;
        let (s, e) = (start.min(len) as usize, end.min(len) as usize);
        self.buf.insert(start, &self.file[s..e]);
        self.resident[s..e].fill(true);
        end > len
    }

    fn check_request(&self, ranges: &[ByteRange]) {
        assert!(!ranges.is_empty(), "Incomplete with no ranges");
        for pair in ranges.windows(2) {
            assert!(
                pair[0].end() < pair[1].start(),
                "ranges not sorted, disjoint and non-adjacent: {ranges:?}"
            );
        }
        let len = self.file.len() as u64;
        for r in ranges {
            let (s, e) = (r.start().min(len) as usize, r.end().min(len) as usize);
            assert!(
                !self.resident[s..e].iter().any(|&b| b),
                "requested range {r} overlaps resident bytes"
            );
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
        let ranges = match fetcher.buf.parse(&ParseLimits::default()) {
            Ok(Parse::Complete(sparse)) => {
                let full =
                    parse_cog(file).expect("incremental parse completed but parse_cog failed");
                // `Debug` rather than `PartialEq`: a `nan` nodata is never `==` itself.
                assert_eq!(format!("{sparse:?}"), format!("{full:?}"));
                return;
            }
            Ok(Parse::Incomplete(ranges)) => ranges,
            Err(e) => {
                assert!(
                    !matches!(e, TiffError::Truncated { .. }),
                    "incremental parse reported Truncated"
                );
                assert!(
                    parse_cog(file).is_err(),
                    "incremental parse failed ({e}) but parse_cog succeeded"
                );
                return;
            }
        };
        fetcher.check_request(&ranges);
        let before = fetcher.buf.resident_len();
        let mut truncated = false;
        for r in ranges {
            truncated |= fetcher.fetch(r.start(), r.end());
        }
        if fetcher.buf.resident_len() == before {
            assert!(truncated, "fetch round made no progress on in-file ranges");
            return;
        }
    }
});
