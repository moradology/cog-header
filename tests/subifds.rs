//! Independent little-endian TIFF fixtures with directories separated for sparse reads.
use cog_header::{HeaderBuffer, ParseLimits, TiffError, parse_cog, parse_cog_with_limits};

const ROOT: u64 = 16;
const A: u64 = 4096;
const B: u64 = 8192;
const C: u64 = 12288;
const D: u64 = 16384;

struct File {
    bytes: Vec<u8>,
    big: bool,
    ty: u64,
    fill_order: Option<(u64, u16)>,
}

impl File {
    fn new(big: bool, ty: u64) -> Self {
        let mut bytes = if big {
            b"II+\0\x08\0\0\0".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        bytes.extend_from_slice(&ROOT.to_le_bytes());
        bytes.resize(18432, 0);
        Self {
            bytes,
            big,
            ty,
            fill_order: None,
        }
    }

    // One uncompressed strip per square image. The pixel data, transform and
    // optional child array live at fixed offsets relative to their directory.
    fn ifd(&mut self, at: u64, size: u64, flags: u64, children: &[u64], next: u64) {
        let word = if self.big { 8 } else { 4 };
        let mask = flags & 4 != 0;
        let len = if mask {
            size.div_ceil(8) * size
        } else {
            size * size
        };
        let mut tags = vec![
            (254, 4, 1, flags),
            (256, 4, 1, size),
            (257, 4, 1, size),
            (258, 3, 1, if mask { 1 } else { 8 }),
            (259, 3, 1, 1),
            (262, 3, 1, if mask { 4 } else { 1 }),
            (273, 4, 1, at + 512),
            (277, 3, 1, 1),
            (278, 4, 1, size),
            (279, 4, 1, len),
        ];
        if let Some((_, order)) = self.fill_order.filter(|&(offset, _)| offset == at) {
            tags.push((266, 3, 1, u64::from(order)));
            tags.sort_by_key(|tag| tag.0);
        }
        let base = at as usize;
        if !mask {
            self.bytes[base + 512..base + 512 + len as usize].fill(42);
        }
        if !children.is_empty() {
            let width = if self.ty >= 16 { 8 } else { 4 };
            let mut offsets = Vec::new();
            for child in children {
                offsets.extend_from_slice(&child.to_le_bytes()[..width]);
            }
            let value = if offsets.len() <= word {
                offsets.resize(8, 0);
                u64::from_le_bytes(offsets.try_into().unwrap())
            } else {
                self.bytes[base + 1536..base + 1536 + offsets.len()].copy_from_slice(&offsets);
                at + 1536
            };
            tags.push((330, self.ty, children.len() as u64, value));
        }
        if at == ROOT {
            tags.extend([(33550, 12, 3, at + 600), (33922, 12, 6, at + 624)]);
            for (i, v) in [1_f64, 1., 0., 0., 0., 0., 10., 20., 0.]
                .into_iter()
                .enumerate()
            {
                let pos = base + 600 + i * 8;
                self.bytes[pos..pos + 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        let mut pos = base;
        let mut put = |n: u64, width: usize| {
            self.bytes[pos..pos + width].copy_from_slice(&n.to_le_bytes()[..width]);
            pos += width;
        };
        put(tags.len() as u64, if self.big { 8 } else { 2 });
        for (tag, ty, count, value) in tags {
            put(tag, 2);
            put(ty, 2);
            put(count, word);
            put(value, word);
        }
        put(next, word);
    }
}

const TYPES: [(bool, u64); 6] = [
    (false, 4),
    (false, 13),
    (true, 16),
    (true, 18),
    (true, 4),
    (true, 13),
];

#[test]
fn full_resolution_mask() {
    for (big, ty) in TYPES {
        let mut f = File::new(big, ty);
        f.ifd(ROOT, 1, 0, &[A], 0);
        f.ifd(A, 1, 4, &[], 0);
        let index = parse_cog(&f.bytes).unwrap();
        let image = index.full_res();
        let pixel = image.tile(0, 0, 0).unwrap().byte_range().unwrap();
        let mask = image
            .mask()
            .unwrap()
            .tile(0, 0)
            .unwrap()
            .byte_range()
            .unwrap();
        assert_eq!(mask.start(), A + 512);
        assert_eq!(f.bytes[pixel.start() as usize], 42);
        assert_eq!(f.bytes[mask.start() as usize], 0);
        f.ifd(ROOT, 1, 0, &[], A);
        assert_eq!(index, parse_cog(&f.bytes).unwrap());
    }
}

#[test]
fn overview_with_nested_mask_matches_chain() {
    for (big, ty) in TYPES {
        let mut f = File::new(big, ty);
        f.ifd(ROOT, 2, 0, &[A], 0);
        f.ifd(A, 1, 1, &[B], 0);
        f.ifd(B, 1, 5, &[], 0);
        let index = parse_cog(&f.bytes).unwrap();
        assert_eq!(index.overviews().len(), 1);
        let overview = &index.overviews()[0];
        assert_eq!(overview.size(), (1, 1));
        assert_eq!(overview.mask().unwrap().size(), (1, 1));
        assert!(index.full_res().mask().is_none());
        f.ifd(ROOT, 2, 0, &[], A);
        f.ifd(A, 1, 1, &[], B);
        assert_eq!(index, parse_cog(&f.bytes).unwrap());
    }
}

#[test]
fn multiple_children_and_both_sibling_chains() {
    for (big, ty) in TYPES {
        let mut f = File::new(big, ty);
        f.ifd(ROOT, 8, 0, &[A, B], D);
        f.ifd(A, 1, 1, &[], C);
        f.ifd(B, 4, 1, &[], 0);
        f.ifd(C, 2, 1, &[], 0);
        f.ifd(D, 8, 4, &[], 0);
        let expected = parse_cog(&f.bytes).unwrap();
        assert_eq!(
            expected
                .overviews()
                .iter()
                .map(|i| i.size())
                .collect::<Vec<_>>(),
            [(4, 4), (2, 2), (1, 1)]
        );
        assert!(expected.full_res().mask().is_some());
        let mut buffer = HeaderBuffer::with_file_len(f.bytes.len() as u64);
        buffer.insert(0, &f.bytes[..1024]);
        let mut reads = Vec::new();
        let got = buffer
            .parse_blocking(&ParseLimits::default(), |ranges| {
                reads.extend(ranges.clone());
                Ok::<_, TiffError>(
                    ranges
                        .into_iter()
                        .map(|r| f.bytes[r.start as usize..r.end as usize].to_vec())
                        .collect(),
                )
            })
            .unwrap();
        assert_eq!(got, expected);
        if !big || ty >= 16 {
            assert!(reads.contains(&(ROOT + 1536..ROOT + 1536 + if big { 16 } else { 8 })));
        }
        let mut limits = ParseLimits::default();
        limits.max_ifds = 4;
        assert!(matches!(
            parse_cog_with_limits(&f.bytes, &limits),
            Err(TiffError::LimitExceeded {
                limit: "max_ifds",
                ..
            })
        ));
    }
}

#[test]
fn cycles_and_invalid_offsets() {
    for (big, ty) in TYPES {
        let mut f = File::new(big, ty);
        f.ifd(ROOT, 2, 0, &[ROOT], 0);
        assert!(matches!(
            parse_cog(&f.bytes),
            Err(TiffError::Corrupt { .. })
        ));
        f.ifd(ROOT, 2, 0, &[A], 0);
        f.ifd(A, 1, 1, &[], ROOT);
        assert!(matches!(
            parse_cog(&f.bytes),
            Err(TiffError::Corrupt { .. })
        ));
        let eof = f.bytes.len() as u64;
        f.ifd(ROOT, 2, 0, &[eof], 0);
        let mut buffer = HeaderBuffer::with_file_len(eof);
        buffer.insert(0, &f.bytes);
        for err in [
            parse_cog(&f.bytes).unwrap_err(),
            buffer.parse(&ParseLimits::default()).unwrap_err(),
        ] {
            assert!(
                matches!(err,TiffError::Truncated{required,available} if available == eof && required == eof + if big {8} else {2})
            );
        }
        if ty >= 16 {
            f.ifd(ROOT, 2, 0, &[u64::MAX], 0);
            assert!(matches!(
                parse_cog(&f.bytes),
                Err(TiffError::Corrupt { .. })
            ));
        }
    }
}

#[test]
fn child_count_includes_pending_siblings_before_array_fetch() {
    let mut f = File::new(false, 13);
    f.ifd(ROOT, 8, 0, &[A, B], D);
    let mut buffer = HeaderBuffer::new();
    buffer.insert(0, &f.bytes[..1024]);
    let mut limits = ParseLimits::default();
    limits.max_ifds = 3;
    assert!(matches!(
        buffer.parse(&limits),
        Err(TiffError::LimitExceeded {
            limit: "max_ifds",
            actual: 4,
            max: 3
        })
    ));
}

#[test]
fn sparse_bigtiff_child_above_four_gib() {
    let high = (1_u64 << 32) + A;
    for ty in [16, 18] {
        let mut f = File::new(true, ty);
        f.ifd(ROOT, 2, 0, &[high], 0);
        f.ifd(A, 1, 1, &[], 0);
        let mut buffer = HeaderBuffer::new();
        buffer.insert(0, &f.bytes[..1024]);
        let got = buffer
            .parse_blocking(&ParseLimits::default(), |ranges| {
                assert_eq!(ranges, vec![high..high + 1024]);
                Ok::<_, TiffError>(vec![f.bytes[A as usize..A as usize + 1024].to_vec()])
            })
            .unwrap();
        assert_eq!(got.overviews()[0].size(), (1, 1));
    }
}

#[test]
fn fill_order_is_checked_on_each_image_and_mask() {
    for (big, ty) in [(false, 13), (true, 18)] {
        for target in [ROOT, A, B] {
            let mut f = File::new(big, ty);
            for order in [None, Some(1), Some(2)] {
                // Main image -> chained overview -> mask SubIFD.
                f.fill_order = order.map(|value| (target, value));
                f.ifd(ROOT, 2, 0, &[], A);
                f.ifd(A, 1, 1, &[B], 0);
                f.ifd(B, 1, 5, &[], 0);
                let result = parse_cog(&f.bytes);
                if order == Some(2) {
                    let err = result.unwrap_err();
                    assert_eq!(
                        err,
                        TiffError::Unsupported(cog_header::Unsupported::FillOrder(2))
                    );
                    assert!(err.to_string().contains("FillOrder=2"));
                } else {
                    let index = result.unwrap();
                    assert_eq!(index.full_res().fill_order(), 1);
                    assert_eq!(index.overviews()[0].fill_order(), 1);
                    assert!(index.overviews()[0].mask().is_some());
                }
            }
        }
    }
}
