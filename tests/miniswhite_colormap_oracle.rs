//! Differential oracle for `MinIsWhite` (`PhotometricInterpretation = 0`) inverted grayscale
//! palette synthesis across single-band, multi-band, `ExtraSamples` (alpha/unspecified),
//! `PlanarConfiguration`, bit-depth, and explicit `ColorMap` combinations.
//!
//! Ground truth verified against GDAL 3.12.2 (`rasterio 1.5.2`) and TIFF 6.0 §18 (ExtraSamples).
//!
//! Reproduction (external oracle check):
//! ```text
//! uv run --with rasterio python3 -c "..." # GDAL 3.12.2 / rasterio 1.5.2
//! ```
//!
//! Seed: `2026_1213_1320` (SplitMix64, 240 cases).

use cog_header::{Photometric, PlanarConfig, SampleType, parse_cog};

#[derive(Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn choose<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[(self.next_u64() as usize) % slice.len()]
    }
}

struct MinimalTiffSpec {
    width: u32,
    height: u32,
    bps: u16,
    sample_format: u16,
    spp: u16,
    photometric: u16,
    planar: u16,
    extra_samples: Vec<u16>,
    explicit_colormap: Option<Vec<u16>>,
}

/// Build a valid Classic LE stripped uncompressed TIFF matching `spec`.
fn build_minimal_tiff(spec: &MinimalTiffSpec) -> Vec<u8> {
    let planes: usize = if spec.planar == 2 {
        usize::from(spec.spp)
    } else {
        1
    };
    let samples_per_plane: usize = if spec.planar == 2 {
        1
    } else {
        usize::from(spec.spp)
    };
    let row_bytes = (spec.width as usize * samples_per_plane * usize::from(spec.bps)).div_ceil(8);
    let strip_bytes = row_bytes * spec.height as usize;

    // Collect (tag, field_type, count, raw_value_bytes)
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    let add_short = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u16]| {
        let mut raw = Vec::with_capacity(vals.len() * 2);
        for &v in vals {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        entries.push((tag, 3, vals.len() as u32, raw));
    };
    let add_longs = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u32]| {
        let mut raw = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        entries.push((tag, 4, vals.len() as u32, raw));
    };

    add_longs(&mut entries, 256, &[spec.width]);
    add_longs(&mut entries, 257, &[spec.height]);
    add_short(&mut entries, 258, &vec![spec.bps; usize::from(spec.spp)]);
    add_short(&mut entries, 259, &[1]); // Uncompressed
    add_short(&mut entries, 262, &[spec.photometric]);
    add_longs(&mut entries, 273, &vec![0u32; planes]); // placeholder StripOffsets
    add_short(&mut entries, 277, &[spec.spp]);
    add_longs(&mut entries, 278, &[spec.height]);
    add_longs(&mut entries, 279, &vec![strip_bytes as u32; planes]);
    add_short(&mut entries, 284, &[spec.planar]);
    if let Some(ref cm) = spec.explicit_colormap {
        add_short(&mut entries, 320, cm);
    }
    if !spec.extra_samples.is_empty() {
        add_short(&mut entries, 338, &spec.extra_samples);
    }
    if spec.sample_format != 1 {
        add_short(
            &mut entries,
            339,
            &vec![spec.sample_format; usize::from(spec.spp)],
        );
    }

    entries.sort_by_key(|e| e.0);

    let ifd_offset: u32 = 8;
    let ifd_size = 2 + entries.len() * 12 + 4;
    let base_ool = ifd_offset as usize + ifd_size;

    let mut ifd = Vec::with_capacity(ifd_size);
    ifd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut ool = Vec::new();
    let mut strip_offsets_inline_pos: Option<usize> = None;
    let mut strip_offsets_ool_pos: Option<usize> = None;

    for (tag, ty, count, raw) in entries {
        ifd.extend_from_slice(&tag.to_le_bytes());
        ifd.extend_from_slice(&ty.to_le_bytes());
        ifd.extend_from_slice(&count.to_le_bytes());
        if raw.len() <= 4 {
            if tag == 273 {
                strip_offsets_inline_pos = Some(ifd.len());
            }
            let mut inline = [0u8; 4];
            inline[..raw.len()].copy_from_slice(&raw);
            ifd.extend_from_slice(&inline);
        } else {
            let off = (base_ool + ool.len()) as u32;
            if tag == 273 {
                strip_offsets_ool_pos = Some(ool.len());
            }
            ool.extend_from_slice(&raw);
            if !ool.len().is_multiple_of(2) {
                ool.push(0);
            }
            ifd.extend_from_slice(&off.to_le_bytes());
        }
    }
    ifd.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    let img_base = (base_ool + ool.len()) as u32;
    if let Some(pos) = strip_offsets_inline_pos {
        ifd[pos..pos + 4].copy_from_slice(&img_base.to_le_bytes());
    } else if let Some(pos) = strip_offsets_ool_pos {
        for p in 0..planes {
            let off = img_base + (p * strip_bytes) as u32;
            ool[pos + p * 4..pos + (p + 1) * 4].copy_from_slice(&off.to_le_bytes());
        }
    }

    let mut out = Vec::with_capacity(base_ool + ool.len() + planes * strip_bytes);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd_offset.to_le_bytes());
    out.extend_from_slice(&ifd);
    out.extend_from_slice(&ool);
    out.resize(out.len() + planes * strip_bytes, 0);
    out
}

fn expected_inverted_ramp(max_v: usize) -> Vec<[u8; 4]> {
    (0..=max_v)
        .map(|i| {
            let g = (((max_v - i) * 255) / max_v) as u8;
            [g, g, g, 255]
        })
        .collect()
}

fn expected_color_map(spec: &MinimalTiffSpec) -> Option<Vec<[u8; 4]>> {
    if let Some(ref cm) = spec.explicit_colormap {
        let n = cm.len() / 3;
        return Some(
            (0..n)
                .map(|i| {
                    [
                        (cm[i] >> 8) as u8,
                        (cm[n + i] >> 8) as u8,
                        (cm[2 * n + i] >> 8) as u8,
                        255,
                    ]
                })
                .collect(),
        );
    }
    // GDAL 3.12.2 reports this palette for both planar configurations.
    if spec.photometric == 1 && spec.bps == 1 && spec.sample_format == 1 && spec.spp == 1 {
        return Some(vec![[0, 0, 0, 255], [255, 255, 255, 255]]);
    }
    if spec.photometric == 0 && spec.sample_format == 1 {
        let max_v = match spec.bps {
            1 => Some(1usize),
            4 => Some(15usize),
            8 => Some(255usize),
            _ => None,
        };
        return max_v.map(expected_inverted_ramp);
    }
    None
}

fn make_explicit_colormap(n: usize) -> Vec<u16> {
    let mut cm = vec![0u16; n * 3];
    for i in 0..n {
        let v = ((i * 65535) / (n - 1).max(1)) as u16;
        cm[i] = v; // R
        cm[n + i] = 65535 - v; // G
        cm[2 * n + i] = 0x8000; // B
    }
    cm
}

#[test]
fn miniswhite_extrasamples_and_bitdepth_matrix_matches_gdal_3_12() {
    struct Case {
        name: &'static str,
        spec: MinimalTiffSpec,
        expected_sample_type: SampleType,
    }

    let explicit_256 = make_explicit_colormap(256);
    let cases = vec![
        Case {
            name: "u1_spp1_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 1,
                sample_format: 1,
                spp: 1,
                photometric: 0,
                planar: 1,
                extra_samples: vec![],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint1,
        },
        Case {
            name: "u1_spp2_unassoc_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 1,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint1,
        },
        Case {
            name: "u4_spp1_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 4,
                sample_format: 1,
                spp: 1,
                photometric: 0,
                planar: 1,
                extra_samples: vec![],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint4,
        },
        Case {
            name: "u4_spp2_unassoc_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 4,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint4,
        },
        Case {
            name: "u4_spp2_assoc_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 4,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![1],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint4,
        },
        Case {
            name: "u8_spp1_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 1,
                photometric: 0,
                planar: 1,
                extra_samples: vec![],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_unassoc_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_assoc_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![1],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_unspecified_extra_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![0],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_planar_alpha_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 2,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp3_alpha_unspec_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 3,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2, 0],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_no_extrasamples_miniswhite",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp2_alpha_miniswhite_explicit_colormap",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: Some(explicit_256),
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u16_spp2_alpha_miniswhite_no_synth",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 16,
                sample_format: 1,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint16,
        },
        Case {
            name: "i8_spp2_alpha_miniswhite_no_synth",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 2,
                spp: 2,
                photometric: 0,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Int8,
        },
        Case {
            name: "u8_spp2_alpha_minisblack_no_synth",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 2,
                photometric: 1,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
        Case {
            name: "u8_spp4_rgba_no_synth",
            spec: MinimalTiffSpec {
                width: 16,
                height: 16,
                bps: 8,
                sample_format: 1,
                spp: 4,
                photometric: 2,
                planar: 1,
                extra_samples: vec![2],
                explicit_colormap: None,
            },
            expected_sample_type: SampleType::Uint8,
        },
    ];

    let mut failures = Vec::new();
    for case in &cases {
        let bytes = build_minimal_tiff(&case.spec);
        let cog = parse_cog(&bytes).unwrap_or_else(|e| panic!("case {} failed: {e}", case.name));
        let layout = cog.full_res().layout();
        assert_eq!(layout.sample_type(), case.expected_sample_type);
        assert_eq!(layout.samples_per_pixel(), case.spec.spp);
        assert_eq!(layout.extra_samples(), case.spec.extra_samples.as_slice());
        assert_eq!(
            layout.photometric(),
            Photometric::from_code(case.spec.photometric)
        );
        assert_eq!(
            layout.planar_config(),
            if case.spec.planar == 2 {
                PlanarConfig::Planar
            } else {
                PlanarConfig::Chunky
            }
        );

        let expected = expected_color_map(&case.spec);
        let actual = cog.color_map().map(<[[u8; 4]]>::to_vec);
        if actual != expected {
            failures.push(format!(
                "{}: expected color_map len {:?}, got {:?}",
                case.name,
                expected.as_ref().map(Vec::len),
                actual.as_ref().map(Vec::len)
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "MinIsWhite targeted oracle failed {}/{} cases:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn miniswhite_seeded_colormap_oracle() {
    let mut rng = SplitMix64(2026_1213_1320);
    let total_cases = 240usize;
    let mut failures = Vec::new();

    for idx in 0..total_cases {
        let photometric = *rng.choose(&[0u16, 0, 0, 1, 2, 3]);
        let (bps, sample_format) = *rng.choose(&[(1u16, 1u16), (4, 1), (8, 1), (8, 2), (16, 1)]);
        let spp: u16 = match photometric {
            2 => *rng.choose(&[3u16, 4]),
            _ => *rng.choose(&[1u16, 2, 3, 4]),
        };
        let planar = *rng.choose(&[1u16, 2]);

        let max_extra = usize::from(spp.saturating_sub(if photometric == 2 { 3 } else { 1 }));
        let extra_len = if max_extra == 0 || rng.next_u64().is_multiple_of(4) {
            0
        } else {
            ((rng.next_u64() as usize) % max_extra) + 1
        };
        let mut extra_samples = Vec::with_capacity(extra_len);
        for _ in 0..extra_len {
            extra_samples.push(*rng.choose(&[0u16, 1, 2]));
        }

        let explicit_colormap =
            if photometric == 3 || (photometric == 0 && rng.next_u64().is_multiple_of(8)) {
                let n = match bps {
                    1 => 2,
                    4 => 16,
                    8 => 256,
                    _ => 0,
                };
                (n > 0).then(|| make_explicit_colormap(n))
            } else {
                None
            };

        let spec = MinimalTiffSpec {
            width: 8,
            height: 8,
            bps,
            sample_format,
            spp,
            photometric,
            planar,
            extra_samples,
            explicit_colormap,
        };
        let bytes = build_minimal_tiff(&spec);
        let cog = parse_cog(&bytes).unwrap_or_else(|e| panic!("seed case {idx} failed: {e}"));
        let expected = expected_color_map(&spec);
        let actual = cog.color_map().map(<[[u8; 4]]>::to_vec);
        if actual != expected {
            failures.push(format!(
                "case {idx} (photo={photometric}, bps={bps}, fmt={sample_format}, spp={spp}, extra={:?}, planar={planar}, explicit={}): expected {:?}, got {:?}",
                spec.extra_samples,
                spec.explicit_colormap.is_some(),
                expected.as_ref().map(Vec::len),
                actual.as_ref().map(Vec::len),
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "MinIsWhite seeded oracle failed {}/{total_cases} cases (first 5):\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
