use super::{Grid, parse_grids};
use crate::buffer::ParseLimits;
use crate::error::TiffError;
use crate::fixture_gtg::{GtgGridSpec, build_gtg};
#[allow(unused_imports)]
use crate::prelude::*;

fn parse_grid_ifds(bytes: &[u8]) -> Result<Vec<Grid>, TiffError> {
    parse_grids(bytes, ParseLimits::default())
}

fn parse_grid_ifds_with_limits(bytes: &[u8], limits: ParseLimits) -> Result<Vec<Grid>, TiffError> {
    parse_grids(bytes, limits)
}

fn is_limit(err: &TiffError, name: &str) -> bool {
    matches!(err, TiffError::LimitExceeded { limit, actual, max } if *limit == name && *actual > *max)
}

fn grid(w: u32, h: u32, west: f64, north: f64, res: f64) -> GtgGridSpec {
    GtgGridSpec::from_fn(
        w,
        h,
        west,
        north,
        res,
        false,
        &[("geoid_undulation", "metre")],
        |_, lon, _| lon,
    )
}

#[test]
fn keeps_every_grid_with_its_own_georeference_and_metadata() {
    let parent = grid(32, 16, 10.0, 50.0, 0.5)
        .item("TYPE", "VERTICAL_OFFSET_GEOGRAPHIC_TO_VERTICAL")
        .child(grid(16, 16, 12.0, 48.0, 0.125).child(grid(16, 16, 12.5, 47.5, 0.0625)));
    let sibling = grid(16, 16, 40.0, 10.0, 1.0);
    let bytes = build_gtg(&[parent, sibling]);
    let grids = parse_grid_ifds(&bytes).unwrap();
    let summary: Vec<_> = grids
        .iter()
        .map(|g| {
            (
                g.index().levels().len(),
                g.index().full_res().size().0,
                g.index().full_res().transform().unwrap().affine().a,
                g.parent(),
            )
        })
        .collect();
    // Pre-order: parent, child, grandchild, then the chained sibling; finer grids are not
    // sorted away as overviews.
    assert_eq!(
        summary,
        [
            (1, 32, 0.5, None),
            (1, 16, 0.125, Some(0)),
            (1, 16, 0.0625, Some(1)),
            (1, 16, 1.0, None)
        ]
    );
    let affine = |g: &Grid| g.index().full_res().transform().unwrap().affine();
    assert_eq!(affine(&grids[1]).c, 12.0);
    assert_eq!(affine(&grids[3]).f, 10.0);
    assert!(
        grids[0]
            .gdal_metadata()
            .unwrap()
            .contains("VERTICAL_OFFSET")
    );
    let descriptions: Vec<_> = grids[2].index().bands().map(|b| b.description()).collect();
    assert_eq!(descriptions, ["geoid_undulation"]);
    assert_eq!(grids[2].index().geo_keys().geographic_type, Some(4326));
    // Each grid IFD offset is distinct and points at its own IFD.
    let mut offsets: Vec<u64> = grids
        .iter()
        .map(|g| g.index().full_res().offset())
        .collect();
    offsets.dedup();
    assert_eq!(offsets.len(), 4);
}

#[test]
fn short_prefix_asks_for_more_bytes() {
    let bytes = build_gtg(&[grid(16, 16, 0.0, 0.0, 1.0)]);
    assert!(matches!(
        parse_grid_ifds(&bytes[..40]),
        Err(TiffError::Truncated { .. })
    ));
}

/// Classic little-endian TIFF: an `n_ifds`-long chain of minimal 2x2 strip IFDs. Every IFD's
/// `GDAL_METADATA` points at the *same* `payload_len`-byte ASCII payload, and the first IFD
/// optionally carries a `SubIFDs` tag of type LONG claiming `sub_ifd_count` children whose
/// offsets live at `sub_ifd_offsets_at` (possibly past EOF).
fn shared_payload_tiff(n_ifds: u32, payload_len: u32, sub_ifds: Option<(u32, u32)>) -> Vec<u8> {
    let mut b = b"II*\0".to_vec();
    let payload_at = 8u32;
    let strip_at = payload_at + payload_len;
    let first_ifd = strip_at + 4;
    b.extend_from_slice(&first_ifd.to_le_bytes());
    b.extend(std::iter::repeat_n(b'A', payload_len as usize - 1));
    b.push(0);
    b.extend_from_slice(&[0u8; 4]);
    let base: [(u16, u16, u32, u32); 8] = [
        (256, 3, 1, 2),
        (257, 3, 1, 2),
        (258, 3, 1, 8),
        (259, 3, 1, 1),
        (262, 3, 1, 1),
        (273, 4, 1, strip_at),
        (278, 3, 1, 2),
        (279, 4, 1, 4),
    ];
    for i in 0..n_ifds {
        let mut entries = base.to_vec();
        if i == 0
            && let Some((count, at)) = sub_ifds
        {
            entries.push((330, 4, count, at));
        }
        entries.push((42112, 2, payload_len, payload_at));
        let ifd_len = 2 + 12 * entries.len() as u32 + 4;
        let here = b.len() as u32;
        let next = if i + 1 < n_ifds { here + ifd_len } else { 0 };
        b.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, count, val) in entries {
            b.extend_from_slice(&tag.to_le_bytes());
            b.extend_from_slice(&ty.to_le_bytes());
            b.extend_from_slice(&count.to_le_bytes());
            b.extend_from_slice(&val.to_le_bytes());
        }
        b.extend_from_slice(&next.to_le_bytes());
    }
    b
}

#[test]
fn shared_payload_fixture_parses_under_default_limits() {
    let bytes = shared_payload_tiff(3, 64, None);
    let grids = parse_grid_ifds(&bytes).unwrap();
    assert_eq!(grids.len(), 3);
    assert!(grids.iter().all(|g| g.gdal_metadata().unwrap().len() == 63));
}

#[test]
fn metadata_budget_spans_all_grids_with_small_limit() {
    // 20 IFDs x one shared 4 KiB payload: each grid alone fits a 16 KiB budget, the
    // aggregate does not.
    let bytes = shared_payload_tiff(20, 4096, None);
    let limits = ParseLimits::default()
        .with_max_ifds(4096)
        .with_max_metadata_bytes(16 * 1024);
    assert!(parse_grid_ifds_with_limits(&shared_payload_tiff(2, 4096, None), limits).is_ok());
    let err = parse_grid_ifds_with_limits(&bytes, limits).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn metadata_budget_spans_all_grids_with_default_limit() {
    // 80 IFDs share one 1 MiB GDAL_METADATA payload (~1 MiB file); before the shared budget,
    // each grid was charged against a fresh 64 MiB and ~160 MiB was decoded and retained.
    let bytes = shared_payload_tiff(80, 1 << 20, None);
    assert!(bytes.len() < (1 << 20) + 16 * 1024);
    let err = parse_grid_ifds(&bytes).unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

#[test]
fn huge_sub_ifd_fan_out_is_rejected_before_materializing() {
    // One SubIFDs tag claiming 4,000,000 LONG offsets that are not even present in the
    // buffer: the count alone exceeds the traversal limit, so no read (and no
    // NeedMoreBytes) happens.
    let bytes = shared_payload_tiff(1, 16, Some((4_000_000, 0x7fff_0000)));
    let err = parse_grid_ifds(&bytes).unwrap_err();
    assert!(is_limit(&err, "max_ifds"), "got {err:?}");
}

#[test]
fn sub_ifd_fan_out_counts_visited_and_pending_against_small_limit() {
    // 3 chained IFDs; the first claims 3 SubIFDs (zero offsets). visited(1) + pending
    // chain(1) + claimed(3) = 5 > 4.
    let bytes = shared_payload_tiff(3, 16, Some((3, 8)));
    let err = parse_grid_ifds_with_limits(
        &bytes,
        ParseLimits::default()
            .with_max_ifds(4)
            .with_max_metadata_bytes(1 << 20),
    )
    .unwrap_err();
    assert!(is_limit(&err, "max_ifds"), "got {err:?}");
}

#[test]
fn sub_ifd_offsets_are_charged_before_decoding() {
    // 100 claimed SubIFD offsets (800 decoded bytes) against a 64-byte budget, with the
    // offsets past EOF: the budget must trip before any read is attempted.
    let bytes = shared_payload_tiff(1, 16, Some((100, 0x7fff_0000)));
    let err = parse_grid_ifds_with_limits(
        &bytes,
        ParseLimits::default()
            .with_max_ifds(4096)
            .with_max_metadata_bytes(64),
    )
    .unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

/// Classic little-endian single-IFD TIFF with `bands` chunky 8-bit samples per pixel.
fn many_band_tiff(bands: u16) -> Vec<u8> {
    let n = u32::from(bands);
    let mut b = b"II*\0".to_vec();
    b.extend_from_slice(&8u32.to_le_bytes());
    let bits_at = 8 + 2 + 12 * 9 + 4;
    let strip_at = bits_at + 2 * n;
    let entries: [(u16, u16, u32, u32); 9] = [
        (256, 3, 1, 2),
        (257, 3, 1, 2),
        (258, 3, n, bits_at),
        (259, 3, 1, 1),
        (262, 3, 1, 1),
        (273, 4, 1, strip_at),
        (277, 3, 1, n),
        (278, 3, 1, 2),
        (279, 4, 1, 4 * n),
    ];
    b.extend_from_slice(&9u16.to_le_bytes());
    for (tag, ty, count, val) in entries {
        b.extend_from_slice(&tag.to_le_bytes());
        b.extend_from_slice(&ty.to_le_bytes());
        b.extend_from_slice(&count.to_le_bytes());
        b.extend_from_slice(&val.to_le_bytes());
    }
    b.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..n {
        b.extend_from_slice(&8u16.to_le_bytes());
    }
    b.extend(std::iter::repeat_n(0u8, 4 * bands as usize));
    b
}

#[test]
fn per_band_vectors_are_charged_to_the_budget() {
    let bytes = many_band_tiff(1000);
    // Generous budget parses; a budget below the ~64 KB of per-band storage must not.
    let ok = parse_grid_ifds_with_limits(
        &bytes,
        ParseLimits::default()
            .with_max_ifds(4)
            .with_max_metadata_bytes(1 << 20),
    )
    .unwrap();
    assert_eq!(ok[0].index().bands().len(), 1000);
    let err = parse_grid_ifds_with_limits(
        &bytes,
        ParseLimits::default()
            .with_max_ifds(4)
            .with_max_metadata_bytes(40_000),
    )
    .unwrap_err();
    assert!(is_limit(&err, "max_metadata_bytes"), "got {err:?}");
}

/// Build a Classic LE TIFF with `n` minimal 2x2 IFDs where `next_links[i]` is the `next_ifd`
/// target of IFD `i` and `sub_ifd_links[i]` is an optional single `SubIFDs` child of IFD `i`.
fn graph_tiff(next_links: &[Option<usize>], sub_ifd_links: &[Option<usize>]) -> Vec<u8> {
    assert_eq!(next_links.len(), sub_ifd_links.len());
    let strip_at = 8u32;
    let first_ifd = strip_at + 4;
    let base: [(u16, u16, u32, u32); 8] = [
        (256, 3, 1, 2),
        (257, 3, 1, 2),
        (258, 3, 1, 8),
        (259, 3, 1, 1),
        (262, 3, 1, 1),
        (273, 4, 1, strip_at),
        (278, 3, 1, 2),
        (279, 4, 1, 4),
    ];
    let mut offsets = Vec::with_capacity(next_links.len());
    let mut cursor = first_ifd;
    for sub in sub_ifd_links {
        offsets.push(cursor);
        let n_entries = base.len() as u32 + u32::from(sub.is_some());
        cursor += 2 + 12 * n_entries + 4;
    }

    let mut b = b"II*\0".to_vec();
    b.extend_from_slice(&first_ifd.to_le_bytes());
    b.extend_from_slice(&[0u8; 4]);
    for (i, (&next, &sub)) in next_links.iter().zip(sub_ifd_links.iter()).enumerate() {
        assert_eq!(b.len() as u32, offsets[i]);
        let mut entries = base.to_vec();
        if let Some(child) = sub {
            entries.push((330, 4, 1, offsets[child]));
        }
        b.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, count, val) in entries {
            b.extend_from_slice(&tag.to_le_bytes());
            b.extend_from_slice(&ty.to_le_bytes());
            b.extend_from_slice(&count.to_le_bytes());
            b.extend_from_slice(&val.to_le_bytes());
        }
        let next_off = next.map_or(0, |n| offsets[n]);
        b.extend_from_slice(&next_off.to_le_bytes());
    }
    b
}

#[test]
fn sub_ifd_chain_cycles_and_max_ifds_are_bounded() {
    // Cycle inside SubIFD next_ifd chain: root -> SubIFDs[1], 1.next -> 2, 2.next -> 1.
    let cyclic = graph_tiff(&[None, Some(2), Some(1)], &[Some(1), None, None]);
    let err = parse_grid_ifds(&cyclic).unwrap_err();
    assert!(
        matches!(err, TiffError::Corrupt { what, .. } if what.contains("cyclic")),
        "expected cyclic IFD error, got {err:?}"
    );

    // Cycle back to root from SubIFD next_ifd chain: root -> SubIFDs[1], 1.next -> 0.
    let back_to_root = graph_tiff(&[None, Some(0)], &[Some(1), None]);
    let err = parse_grid_ifds(&back_to_root).unwrap_err();
    assert!(
        matches!(err, TiffError::Corrupt { what, .. } if what.contains("cyclic")),
        "expected cyclic IFD error, got {err:?}"
    );

    // Acyclic SubIFD chain of 4 IFDs (root -> sub1 -> sub2 -> sub3) bounded by max_ifds = 3.
    let chain4 = graph_tiff(
        &[None, Some(2), Some(3), None],
        &[Some(1), None, None, None],
    );
    let grids = parse_grid_ifds_with_limits(
        &chain4,
        ParseLimits::default()
            .with_max_ifds(4)
            .with_max_metadata_bytes(1 << 20),
    )
    .unwrap();
    assert_eq!(grids.len(), 4);
    assert_eq!(grids[1].parent(), Some(0));
    assert_eq!(grids[2].parent(), Some(0));
    assert_eq!(grids[3].parent(), Some(0));

    let err = parse_grid_ifds_with_limits(
        &chain4,
        ParseLimits::default()
            .with_max_ifds(3)
            .with_max_metadata_bytes(1 << 20),
    )
    .unwrap_err();
    assert!(is_limit(&err, "max_ifds"), "got {err:?}");
}
