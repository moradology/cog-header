//! Independent wire fixtures for incremental IFD reads.
use cog_header::{HeaderBuffer, Parse, ParseLimits, TiffError, Unsupported, parse_cog};

const STRIDE: usize = 8192;

// Keep each IFD far from its neighbors and put the unused tables outside the first KiB.
fn stack(big: bool, pages: usize, extra: u16) -> Vec<u8> {
    let mut file = if big {
        b"II+\0\x08\0\0\0".to_vec()
    } else {
        b"II*\0".to_vec()
    };
    let word = if big { 8 } else { 4 };
    let put = |file: &mut Vec<u8>, n: usize, width| {
        file.extend_from_slice(&(n as u64).to_le_bytes()[..width]);
    };
    put(&mut file, STRIDE, word);
    for page in 1..=pages {
        let base = page * STRIDE;
        file.resize(base, 0);
        let primary = page == 1;
        let tiles = if primary { 1 } else { 512 };
        let entries = [
            (254, 4, 1, if primary { 0 } else { 2 }),
            (256, 4, 1, tiles * 16),
            (257, 4, 1, 16),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (317, 3, 1, if primary { 1 } else { 34892 }),
            (322, 4, 1, 16),
            (323, 4, 1, 16),
            (324, 4, tiles, if primary { 256 } else { base + 2048 }),
            (325, 4, tiles, if primary { 256 } else { base + 4096 }),
            (
                330,
                4,
                if primary { 1 } else { 3 },
                if primary { 0 } else { base + 6144 },
            ),
        ];
        put(
            &mut file,
            entries.len() + extra as usize,
            if big { 8 } else { 2 },
        );
        for (tag, ty, count, value) in entries
            .into_iter()
            .chain((0..extra).map(|i| (50000 + i, 4, 1, 0)))
        {
            put(&mut file, tag as usize, 2);
            put(&mut file, ty, 2);
            put(&mut file, count, word);
            put(&mut file, value, word);
        }
        put(
            &mut file,
            if page == pages { 0 } else { base + STRIDE },
            word,
        );
        if !primary {
            file.resize(base + 2048, 0);
            for _ in 0..2 * tiles {
                put(&mut file, 256, 4);
            }
            file.resize(base + STRIDE, 0);
        }
    }
    file
}

#[test]
fn separated_pages_take_one_wave_each() {
    for big in [false, true] {
        let file = stack(big, 40, 0);
        let expected = parse_cog(&file).unwrap();
        assert_eq!(expected.levels().len(), 1);
        let mut buf = HeaderBuffer::new();
        buf.insert(0, &file[..16]);
        let mut waves = 0;
        let limits = ParseLimits::default();
        let got = buf
            .parse_blocking(&limits, |ranges| {
                waves += 1;
                let base = (waves * STRIDE) as u64;
                assert_eq!(ranges.len(), 1);
                assert_eq!(ranges[0], base..base + 1024);
                Ok::<_, TiffError>(
                    ranges
                        .into_iter()
                        .map(|r| file[r.start as usize..r.end as usize].to_vec())
                        .collect(),
                )
            })
            .unwrap();
        assert_eq!(got, expected);
        assert_eq!(waves, 40);
        assert_eq!(buf.resident_len() - 16, 40 * 1024);
        eprintln!(
            "big={big} waves={waves} fetched={}",
            buf.resident_len() - 16
        );
    }
}

#[test]
fn tail_ifd_accepts_short_eof_only_for_optional_bytes() {
    for big in [false, true] {
        let file = stack(big, 1, 0);
        let eof = file.len() as u64;
        let limits = ParseLimits::default();
        for known in [false, true] {
            for cut in [0, 1, file.len() - STRIDE - 1] {
                let end = eof - cut as u64;
                let mut buf = if known {
                    HeaderBuffer::with_file_len(end)
                } else {
                    HeaderBuffer::new()
                };
                buf.insert(0, &file[..16]);
                let result = (|| {
                    let Parse::Incomplete(rs) = buf.parse(&limits)? else {
                        panic!("missing IFD")
                    };
                    assert_eq!(rs.len(), 1);
                    let r = rs[0];
                    assert_eq!(r.start(), STRIDE as u64);
                    assert_eq!(r.end(), if known { end } else { STRIDE as u64 + 1024 });
                    buf.insert_range(r, &file[STRIDE..end as usize])?;
                    buf.parse(&limits)
                })();
                if cut == 0 {
                    assert_eq!(result.unwrap(), Parse::Complete(parse_cog(&file).unwrap()));
                } else {
                    let required = if cut == 1 {
                        eof
                    } else {
                        STRIDE as u64 + if big { 8 } else { 2 }
                    };
                    assert!(
                        matches!(result, Err(TiffError::Truncated { required: r, available }) if (r, available) == (required, end)),
                        "{result:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn large_ifd_fetches_only_the_remaining_bytes() {
    for big in [false, true] {
        let file = stack(big, 1, 100);
        let mut buf = HeaderBuffer::new();
        buf.insert(0, &file[..16]);
        let mut requests = Vec::new();
        let got = buf
            .parse_blocking(&ParseLimits::default(), |ranges| {
                assert_eq!(ranges.len(), 1);
                let r = ranges[0].clone();
                requests.push(r.clone());
                Ok::<_, TiffError>(vec![file[r.start as usize..r.end as usize].to_vec()])
            })
            .unwrap();
        let start = STRIDE as u64;
        assert_eq!(
            requests,
            [start..start + 1024, start + 1024..file.len() as u64]
        );
        assert_eq!(got, parse_cog(&file).unwrap());
    }
}

#[test]
fn overview_and_mask_bits_still_require_decoding() {
    for big in [false, true] {
        for flags in [1u8, 4, 5] {
            let mut file = stack(big, 2, 0);
            // First entry's inline NewSubfileType value.
            file[2 * STRIDE + if big { 8 + 12 } else { 2 + 8 }] = flags;
            let err = parse_cog(&file).unwrap_err();
            assert!(
                matches!(err, TiffError::Unsupported(Unsupported::Predictor(34892))),
                "{err}"
            );
        }
    }
}
