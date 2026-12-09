//! `grid_ifd_graph`: GTG / SubIFD traversal under small resource budgets.
//!
//! Invariants (issue #1 findings 1 and 2):
//! - never panics or aborts on any input;
//! - a successful result never holds more grids than `max_grid_ifds` (visited + pending is
//!   bounded, so a huge `SubIFDs` fan-out cannot be materialized);
//! - the retained metadata of *all* returned grids together stays within one
//!   `max_metadata_bytes` budget (not one budget per grid);
//! - every `parent` points at an earlier grid.
#![no_main]

use cog_header::{GridLimits, parse_grid_ifds, parse_grid_ifds_with_limits};
use libfuzzer_sys::fuzz_target;

const PER_BAND_BYTES: usize = 2 * core::mem::size_of::<f32>()
    + 2 * core::mem::size_of::<f64>()
    + core::mem::size_of::<Vec<(String, String)>>()
    + core::mem::size_of::<String>();

/// Wire layout: `max_grid_ifds` (u8), `budget` (u16 LE), then the TIFF bytes verbatim. Parsed by
/// hand rather than through `Arbitrary`: its `Vec<u8>` impl interleaves a continuation flag
/// before every element, which would destroy the `II`/`MM` header of every checked-in seed.
struct Input<'a> {
    /// `max_grid_ifds = 1 + max_grid_ifds % 64`.
    max_grid_ifds: u8,
    /// `max_metadata_bytes = budget * 64` bytes (0 .. ~4 MiB).
    budget: u16,
    /// TIFF bytes (rest of the input).
    file: &'a [u8],
}

impl<'a> Input<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let (head, file) = data.split_at_checked(3)?;
        Some(Self {
            max_grid_ifds: head[0],
            budget: u16::from_le_bytes([head[1], head[2]]),
            file,
        })
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(input) = Input::parse(data) else {
        return;
    };
    let limits = GridLimits::new(
        1 + usize::from(input.max_grid_ifds % 64),
        usize::from(input.budget) * 64,
    );
    if let Ok(grids) = parse_grid_ifds_with_limits(input.file, limits) {
        assert!(
            grids.len() <= limits.max_grid_ifds,
            "{} grids exceed limit {}",
            grids.len(),
            limits.max_grid_ifds
        );
        let retained: usize = grids
            .iter()
            .map(|g| {
                g.index
                    .ifds
                    .iter()
                    .map(|i| i.retained_meta_bytes())
                    .sum::<usize>()
                    + g.gdal_metadata.as_ref().map_or(0, String::len)
                    // Per-band vectors built by the index: scales/offsets (f32 and f64),
                    // band_metadata and band_descriptions backing storage.
                    + g.index.scales.len() * PER_BAND_BYTES
            })
            .sum();
        assert!(
            retained <= limits.max_metadata_bytes,
            "retained {retained} bytes exceed budget {}",
            limits.max_metadata_bytes
        );
        for (i, g) in grids.iter().enumerate() {
            assert!(!g.index.ifds.is_empty());
            assert!(g.index.try_full_res().is_some());
            if let Some(p) = g.parent {
                assert!(p < i, "parent {p} of grid {i} is not earlier");
            }
        }
    }
    // Default limits must also terminate without panicking.
    let _ = parse_grid_ifds(input.file);
});
