//! `grid_ifd_graph`: GTG / SubIFD traversal under small resource budgets.
//!
//! Invariants (issue #1 findings 1 and 2):
//! - never panics or aborts on any input;
//! - a successful result never holds more grids than `max_ifds` (visited + pending is
//!   bounded, so a huge `SubIFDs` fan-out cannot be materialized);
//! - the retained metadata of *all* returned grids together stays within one
//!   `max_metadata_bytes` budget (not one budget per grid);
//! - every `parent` points at an earlier grid.
#![no_main]

use cog_header::{Ifd, ParseLimits, PlanarConfig, parse_grids};
use libfuzzer_sys::fuzz_target;

/// Per-band storage the index keeps: scale and offset (`f64`), a description `String`, and a
/// `Vec` of metadata items. A lower bound on what the parser charges per band.
const PER_BAND_BYTES: usize = 2 * core::mem::size_of::<f64>()
    + core::mem::size_of::<Vec<(String, String)>>()
    + core::mem::size_of::<String>();

/// A block table entry is at least an `(offset: u64, len: u32)` pair.
const TILE_ENTRY_BYTES: usize = 12;

/// Lower bound on the bytes the parser retains (and charges) for one level, from the public API.
fn retained(ifd: &Ifd) -> usize {
    let layout = ifd.layout();
    let (across, down) = ifd.tile_grid();
    let planes = match layout.planar_config() {
        PlanarConfig::Chunky => 1,
        PlanarConfig::Planar => usize::from(layout.samples_per_pixel()),
    };
    let tiles = across as usize * down as usize * planes;
    let mask_tiles = ifd.mask().map_or(0, |m| {
        let (a, d) = m.tile_grid();
        a as usize * d as usize
    });
    (tiles + mask_tiles) * TILE_ENTRY_BYTES
        + layout.extra_samples().len() * 2
        + layout.jpeg_tables().map_or(0, <[u8]>::len)
}

/// Wire layout: `max_grid_ifds` (u8), `budget` (u16 LE), then the TIFF bytes verbatim. Parsed by
/// hand rather than through `Arbitrary`: its `Vec<u8>` impl interleaves a continuation flag
/// before every element, which would destroy the `II`/`MM` header of every checked-in seed.
struct Input<'a> {
    /// `max_ifds = 1 + max_ifds % 64`.
    max_ifds: u8,
    /// `max_metadata_bytes = budget * 64` bytes (0 .. ~4 MiB).
    budget: u16,
    /// TIFF bytes (rest of the input).
    file: &'a [u8],
}

impl<'a> Input<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let (head, file) = data.split_at_checked(3)?;
        Some(Self {
            max_ifds: head[0],
            budget: u16::from_le_bytes([head[1], head[2]]),
            file,
        })
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(input) = Input::parse(data) else {
        return;
    };
    let limits = ParseLimits::new(
        1 + usize::from(input.max_ifds % 64),
        usize::from(input.budget) * 64,
    );
    if let Ok(grids) = parse_grids(input.file, &limits) {
        assert!(
            grids.len() <= limits.max_ifds,
            "{} grids exceed limit {}",
            grids.len(),
            limits.max_ifds
        );
        let retained: usize = grids
            .iter()
            .map(|g| {
                g.index().levels().map(retained).sum::<usize>()
                    + g.gdal_metadata().map_or(0, str::len)
                    + g.index().bands().len() * PER_BAND_BYTES
            })
            .sum();
        assert!(
            retained <= limits.max_metadata_bytes,
            "retained {retained} bytes exceed budget {}",
            limits.max_metadata_bytes
        );
        for (i, g) in grids.iter().enumerate() {
            // Grids are single images: no overviews, one band record per sample.
            assert!(g.index().overviews().is_empty());
            assert_eq!(
                g.index().bands().len(),
                usize::from(g.index().full_res().layout().samples_per_pixel())
            );
            if let Some(p) = g.parent() {
                assert!(p < i, "parent {p} of grid {i} is not earlier");
            }
        }
    }
    // Default limits must also terminate without panicking.
    let _ = parse_grids(input.file, &ParseLimits::default());
});
