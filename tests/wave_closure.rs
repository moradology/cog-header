//! Wave-closure driver tests: Send proof, multi-wave open, hostile chained-IFD file.
use cog_header::{CogIndex, HeaderBuffer, ParseLimits, TiffError};
use std::ops::Range;

fn assert_send<F: std::future::Future + Send>(_: F) {}

/// Classic LE TIFF with `n` chained single-strip IFDs (first = full-res, rest = reduced overviews).
fn chained_tiff(n: usize, stride: usize) -> Vec<u8> {
    const ENTRIES: u16 = 10;
    let ifd_len = stride.max(2 + ENTRIES as usize * 12 + 4);
    let mut out = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
    for i in 0..n {
        let next = if i + 1 < n { 8 + (i + 1) * ifd_len } else { 0 } as u32;
        out.extend(ENTRIES.to_le_bytes());
        let e = |tag: u16, ty: u16, v: u32| {
            let mut b = Vec::new();
            b.extend(tag.to_le_bytes());
            b.extend(ty.to_le_bytes());
            b.extend(1u32.to_le_bytes());
            b.extend(v.to_le_bytes());
            b
        };
        // Keep each strip at most 1 GiB so long chains exercise the round limit.
        let dim = 1u32 << (n - 1 - i).min(15);
        let sub = if i == 0 { 0 } else { 1 };
        let data_off = (8 + n * ifd_len) as u32;
        for ent in [
            e(254, 4, sub),
            e(256, 4, dim),
            e(257, 4, dim),
            e(258, 3, 8),
            e(259, 3, 1),
            e(262, 3, 1),
            e(273, 4, data_off),
            e(277, 3, 1),
            e(278, 4, dim),
            e(279, 4, 1),
        ] {
            out.extend(ent);
        }
        out.extend(next.to_le_bytes());
        out.resize(8 + (i + 1) * ifd_len, 0);
    }
    out.push(0);
    out
}

/// Mock fetcher: counts waves and ranges.
#[derive(Default)]
struct Mock {
    waves: usize,
    ranges: usize,
}
fn serve(file: &[u8], rs: &[Range<u64>]) -> Vec<Vec<u8>> {
    rs.iter()
        .map(|r| {
            let e = (r.end as usize).min(file.len());
            file[(r.start as usize).min(e)..e].to_vec()
        })
        .collect()
}

#[test]
fn small_chain_opens_in_expected_waves() {
    let file = chained_tiff(5, 0);
    let mut m = Mock::default();
    let idx = CogIndex::open_blocking(&file[..8], |rs| {
        m.waves += 1;
        m.ranges += rs.len();
        Ok::<_, TiffError>(serve(&file, &rs))
    })
    .unwrap();
    assert_eq!(idx.levels().count(), 5);
    eprintln!(
        "5 IFDs from 8-byte prefix: waves={} ranges={}",
        m.waves, m.ranges
    );
    assert_eq!((m.waves, m.ranges), (1, 1));
    // full prefix => zero waves
    let mut m2 = Mock::default();
    CogIndex::open_blocking(&file, |rs| {
        m2.waves += 1;
        Ok::<_, TiffError>(serve(&file, &rs))
    })
    .unwrap();
    assert_eq!(m2.waves, 0);
}

#[test]
fn hostile_chain_stops_at_max_rounds_blocking() {
    let file = chained_tiff(250, 1024);
    let mut waves = 0usize;
    let mut buf = HeaderBuffer::new();
    buf.insert(0, &file[..8]);
    let err = buf
        .parse_blocking(&ParseLimits::default(), |rs| {
            waves += 1;
            Ok::<_, TiffError>(serve(&file, &rs))
        })
        .unwrap_err();
    eprintln!("hostile 250-IFD chain: waves={waves} err={err}");
    assert!(matches!(
        err,
        TiffError::LimitExceeded {
            limit: "max_rounds",
            max: 64,
            ..
        }
    ));
    assert_eq!(waves, 64);
    // Raising the cap lets the same file through.
    let mut limits = ParseLimits::default();
    limits.max_rounds = 1000;
    let mut buf = HeaderBuffer::new();
    buf.insert(0, &file[..8]);
    let idx = buf
        .parse_blocking(&limits, |rs| Ok::<_, TiffError>(serve(&file, &rs)))
        .unwrap();
    assert!(idx.levels().count() >= 1);
}

#[test]
fn async_open_with_is_send_and_enforces_rounds() {
    let file = std::sync::Arc::new(chained_tiff(250, 1024));
    let f = file.clone();
    let prefix = file[..8].to_vec();
    let fut = CogIndex::open_with(&prefix, async |rs: Vec<Range<u64>>| {
        Ok::<_, TiffError>(serve(&f, &rs))
    });
    assert_send(fut);
    // parse_with too
    let f = file.clone();
    let mut buf = HeaderBuffer::new();
    let lim = ParseLimits::default();
    let fut = buf.parse_with(&lim, async |rs: Vec<Range<u64>>| {
        Ok::<_, TiffError>(serve(&f, &rs))
    });
    assert_send(fut);

    let f = file.clone();
    let err = block_on(CogIndex::open_with(
        &file[..8],
        async |rs: Vec<Range<u64>>| Ok::<_, TiffError>(serve(&f, &rs)),
    ))
    .unwrap_err();
    assert!(matches!(
        err,
        TiffError::LimitExceeded {
            limit: "max_rounds",
            ..
        }
    ));
}

#[test]
fn wrong_buffer_count_and_short_read_are_errors() {
    let file = chained_tiff(3, 0);
    let e = CogIndex::open_blocking(&file[..8], |_| Ok::<_, TiffError>(vec![])).unwrap_err();
    assert!(matches!(e, TiffError::Corrupt { .. }));
    let e = CogIndex::open_blocking(&file[..8], |rs| {
        Ok::<_, TiffError>(rs.iter().map(|_| vec![]).collect())
    })
    .unwrap_err();
    assert!(matches!(e, TiffError::Truncated { .. }));
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}
