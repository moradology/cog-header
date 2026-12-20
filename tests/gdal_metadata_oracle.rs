//! Differential XML 1.0 / GDAL 3.12.2 oracle for TIFF tag 42112 (`GDAL_METADATA`).
//!
//! Exercises both `parse_gdal_metadata` (band scale, offset, description, metadata) and
//! `extract_gdal_rpc_items` (`domain="RPC"` and `RPC_PIXEL_IS_AREA`) through `cog_header::parse_cog`
//! on valid Classic TIFFs carrying valid XML 1.0 `GDAL_METADATA` payloads:
//! - Quoted attribute values containing `domain="..."`, `role="scale"`, `sample="1"`, `>`, `/`.
//! - Non-space XML whitespace after `<Item` (`\n`, `\t`, `\r`) and around `=`.
//! - XML comments `<!-- ... -->` containing commented-out `<Item>` elements.
//! - Self-closing `<Item .../>` tags whose attributes contain `>`.
//! - End tags with XML 1.0 whitespace (`</Item >`, `</Item\n>`).
//! - 250 deterministic seeded multi-band `<GDALMetadata>` documents (SplitMix64 seed
//!   `202612122352`) compared against the ground-truth XML 1.0 / GDAL 3.12.2 model.
//!
//! Reference verified against GDAL 3.12.2 (`rasterio` + `tifffile`).
//!
//! Reproduction:
//! ```text
//! cargo test --test gdal_metadata_oracle
//! ```

use cog_header::parse_cog;

const SEED: u64 = 2026_1212_2352;

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) != 0
    }
}

/// Build a minimal valid Classic little-endian tiled TIFF with `n_bands` 8-bit bands and a
/// `GDAL_METADATA` (tag 42112) ASCII payload.
fn build_tiff_with_gdal_metadata(n_bands: u16, xml: &str) -> Vec<u8> {
    let mut xml_bytes = xml.as_bytes().to_vec();
    xml_bytes.push(0); // NUL-terminated TIFF ASCII tag

    let mut out = Vec::with_capacity(512 + xml_bytes.len());
    // Header: II, 42, first IFD at offset 8
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());

    let bps_inline = n_bands <= 2;
    let num_entries: u16 = 12;
    out.extend_from_slice(&num_entries.to_le_bytes());

    let ifd_end = 8 + 2 + usize::from(num_entries) * 12 + 4;
    let bps_off = ifd_end as u32;
    let bps_len = if bps_inline {
        0usize
    } else {
        usize::from(n_bands) * 2
    };
    let tile_data_off = bps_off + bps_len as u32;
    let tile_data_len = 16u32 * u32::from(n_bands); // 4x4 * n_bands
    let xml_off = tile_data_off + tile_data_len;

    let mut push_entry = |tag: u16, ty: u16, count: u32, val: u32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    };

    // Tags MUST be sorted ascending by tag ID.
    push_entry(256, 4, 1, 4); // ImageWidth = 4
    push_entry(257, 4, 1, 4); // ImageLength = 4
    if bps_inline {
        let mut packed = 0u32;
        for i in 0..usize::from(n_bands) {
            packed |= 8u32 << (i * 16);
        }
        push_entry(258, 3, u32::from(n_bands), packed);
    } else {
        push_entry(258, 3, u32::from(n_bands), bps_off);
    }
    push_entry(259, 3, 1, 1); // Compression = None
    push_entry(262, 3, 1, if n_bands >= 3 { 2 } else { 1 }); // Photometric
    push_entry(277, 3, 1, u32::from(n_bands)); // SamplesPerPixel
    push_entry(284, 3, 1, 1); // PlanarConfiguration = Chunky
    push_entry(322, 4, 1, 4); // TileWidth = 4
    push_entry(323, 4, 1, 4); // TileLength = 4
    push_entry(324, 4, 1, tile_data_off); // TileOffsets
    push_entry(325, 4, 1, tile_data_len); // TileByteCounts
    push_entry(42112, 2, xml_bytes.len() as u32, xml_off); // GDAL_METADATA

    // Next IFD = 0
    out.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(out.len(), ifd_end);

    if !bps_inline {
        for _ in 0..n_bands {
            out.extend_from_slice(&8u16.to_le_bytes());
        }
    }
    out.resize(out.len() + tile_data_len as usize, 0);
    out.extend_from_slice(&xml_bytes);
    out
}

#[test]
fn gdal_metadata_targeted_xml10_cases_match_gdal_3_12() {
    let mut checks = 0usize;
    let mut failures = Vec::new();

    // 1. Attribute value containing `domain="xml:ESRI"` must NOT be mistaken for a domain attr.
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name='note domain="xml:ESRI"' sample="0">keep_me</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(2, xml)).unwrap();
        let got = idx.band(0).unwrap().metadata();
        let want = vec![(
            r#"note domain="xml:ESRI""#.to_string(),
            "keep_me".to_string(),
        )];
        if got != want.as_slice() {
            failures.push(format!("attr_contains_domain: got={got:?} want={want:?}"));
        }
    }

    // 2. Attribute value containing `role="scale"` must NOT overwrite band.scale or drop metadata.
    {
        checks += 1;
        let xml =
            r#"<GDALMetadata><Item name='note role="scale"' sample="0">999</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(2, xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        let want_meta = vec![(r#"note role="scale""#.to_string(), "999".to_string())];
        if b0.scale() != 1.0 || b0.metadata() != want_meta.as_slice() {
            failures.push(format!(
                "attr_contains_role_scale: scale={} meta={:?}",
                b0.scale(),
                b0.metadata()
            ));
        }
    }

    // 3. Attribute value containing `sample="1"` must NOT route metadata to band 1.
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name='note sample="1"' sample="0">band0_val</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(2, xml)).unwrap();
        let b0 = idx.band(0).unwrap().metadata();
        let b1 = idx.band(1).unwrap().metadata();
        let want0 = vec![(r#"note sample="1""#.to_string(), "band0_val".to_string())];
        if b0 != want0.as_slice() || !b1.is_empty() {
            failures.push(format!("attr_contains_sample: b0={b0:?} b1={b1:?}"));
        }
    }

    // 4. Attribute value containing literal `>` (valid XML 1.0) must not truncate start tag.
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name="a > b" sample="0">gt_val</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let got = idx.band(0).unwrap().metadata();
        let want = vec![("a > b".to_string(), "gt_val".to_string())];
        if got != want.as_slice() {
            failures.push(format!("attr_contains_gt: got={got:?} want={want:?}"));
        }
    }

    // 5. Newline / tab after `<Item` (valid XML 1.0).
    {
        checks += 1;
        let xml = "<GDALMetadata><Item\n  name=\"SCALE\" role=\"scale\" sample=\"0\">0.25</Item><Item\tname=\"UNITS\" sample=\"0\">m</Item></GDALMetadata>";
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        if b0.scale() != 0.25 || b0.metadata() != [("UNITS".to_string(), "m".to_string())] {
            failures.push(format!(
                "newline_tab_after_item: scale={} meta={:?}",
                b0.scale(),
                b0.metadata()
            ));
        }
    }

    // 6. Whitespace around `=` in attributes (valid XML 1.0).
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name = "SCALE" role = "scale" sample = "0">0.5</Item><Item name = "UNITS" sample = "0">km</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        if b0.scale() != 0.5 || b0.metadata() != [("UNITS".to_string(), "km".to_string())] {
            failures.push(format!(
                "spaces_around_eq: scale={} meta={:?}",
                b0.scale(),
                b0.metadata()
            ));
        }
    }

    // 7. XML comments containing `<Item>` elements must be ignored.
    {
        checks += 1;
        let xml = concat!(
            "<GDALMetadata>",
            "<!-- <Item name=\"SCALE\" role=\"scale\" sample=\"0\">999</Item> -->",
            "<Item name=\"SCALE\" role=\"scale\" sample=\"0\">0.125</Item>",
            "<!-- <Item name=\"SCALE\" role=\"scale\" sample=\"0\">888</Item> -->",
            "</GDALMetadata>",
        );
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        if b0.scale() != 0.125 {
            failures.push(format!("xml_comment: scale={} want=0.125", b0.scale()));
        }
    }

    // 8. Self-closing `<Item>` with `>` in an attribute value must not swallow subsequent items.
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name="a > b" sample="0"/><Item name="UNITS" sample="0">m</Item></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let got = idx.band(0).unwrap().metadata();
        if got != [("UNITS".to_string(), "m".to_string())] {
            failures.push(format!("self_closing_gt: got={got:?}"));
        }
    }

    // 9. End tag with XML 1.0 whitespace `</Item >`.
    {
        checks += 1;
        let xml = r#"<GDALMetadata><Item name="UNITS" sample="0">m</Item ><Item name="SCALE" role="scale" sample="0">2.5</Item	></GDALMetadata>"#;
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        if b0.scale() != 2.5 || b0.metadata() != [("UNITS".to_string(), "m".to_string())] {
            failures.push(format!(
                "end_tag_ws: scale={} meta={:?}",
                b0.scale(),
                b0.metadata()
            ));
        }
    }

    // 10. `domain="RPC"` extraction with multiline `<Item\n>`, spaced `=`, and commented-out RPCs.
    {
        checks += 1;
        let xml = concat!(
            "<GDALMetadata>",
            "<!-- <Item name=\"LINE_OFF\" domain=\"RPC\">9999</Item> -->",
            "<Item\n  name = \"LINE_OFF\" domain = \"RPC\">500</Item>",
            "<Item\tname=\"SAMP_OFF\" domain=\"RPC\">500</Item>",
            "<Item name=\"LAT_OFF\" domain=\"RPC\">37.75</Item>",
            "<Item name=\"LONG_OFF\" domain=\"RPC\">-122.25</Item>",
            "<Item name=\"HEIGHT_OFF\" domain=\"RPC\">100</Item>",
            "<Item name=\"LINE_SCALE\" domain=\"RPC\">500</Item>",
            "<Item name=\"SAMP_SCALE\" domain=\"RPC\">500</Item>",
            "<Item name=\"LAT_SCALE\" domain=\"RPC\">0.05</Item>",
            "<Item name=\"LONG_SCALE\" domain=\"RPC\">0.05</Item>",
            "<Item name=\"HEIGHT_SCALE\" domain=\"RPC\">500</Item>",
            "<Item name=\"LINE_NUM_COEFF\" domain=\"RPC\">0 0 -1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
            "<Item name=\"LINE_DEN_COEFF\" domain=\"RPC\">1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
            "<Item name=\"SAMP_NUM_COEFF\" domain=\"RPC\">0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
            "<Item name=\"SAMP_DEN_COEFF\" domain=\"RPC\">1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0</Item>",
            "<Item\n name = \"RPC_PIXEL_IS_AREA\" domain = \"RPC\">YES</Item >",
            "</GDALMetadata>",
        );
        let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
        match idx.rpc() {
            cog_header::RpcState::Valid(rpc) => {
                if !rpc.coeffs().pixel_is_area || (rpc.coeffs().line_off - 500.0).abs() > 1e-12 {
                    failures.push(format!(
                        "rpc_multiline: line_off={} pixel_is_area={}",
                        rpc.coeffs().line_off,
                        rpc.coeffs().pixel_is_area
                    ));
                }
            }
            other => failures.push(format!("rpc_multiline: expected Valid(rpc), got {other:?}")),
        }
    }

    assert!(
        failures.is_empty(),
        "targeted GDAL_METADATA oracle: {}/{} checks failed:\n{}",
        failures.len(),
        checks,
        failures.join("\n")
    );
}

#[test]
fn gdal_metadata_seeded_xml10_sweep() {
    let mut rng = SplitMix64::new(SEED);
    let mut checks = 0usize;
    let mut failures = Vec::new();

    let tricky_names = [
        "UNITS",
        "STATISTICS_MEAN",
        r#"k domain="xml:ESRI""#,
        r#"k role="scale""#,
        r#"k role="offset""#,
        r#"k sample="1""#,
        "a > b",
        "x/y > z",
        "band_note",
    ];
    let item_seps = [" ", "\n  ", "\t", "\r\n "];
    let eq_forms = ["=", " = ", " =", "= "];
    let end_tags = ["</Item>", "</Item >", "</Item\n>", "</Item\t>"];

    for case in 0..250usize {
        checks += 1;
        let n_bands = 1 + rng.usize(3); // 1..=3 bands
        let mut expected_scale = vec![1.0f64; n_bands];
        let mut expected_offset = vec![0.0f64; n_bands];
        let mut expected_meta: Vec<Vec<(String, String)>> = vec![Vec::new(); n_bands];

        let mut xml = String::from("<GDALMetadata>");
        let n_items = 2 + rng.usize(6);
        for _ in 0..n_items {
            // Occasionally inject an XML comment containing a decoy `<Item>`
            if rng.usize(4) == 0 {
                xml.push_str(
                    "<!-- <Item name=\"SCALE\" role=\"scale\" sample=\"0\">777.0</Item> -->",
                );
            }
            // Occasionally inject a self-closing `<Item .../>` with `>` in name
            if rng.usize(5) == 0 {
                let sep = item_seps[rng.usize(item_seps.len())];
                xml.push_str(&format!("<Item{sep}name=\"skip > me\" sample=\"0\"/>"));
            }

            let band = rng.usize(n_bands);
            let sep = item_seps[rng.usize(item_seps.len())];
            let eq = eq_forms[rng.usize(eq_forms.len())];
            let end_tag = end_tags[rng.usize(end_tags.len())];
            let kind = rng.usize(4);

            let quote_attr = |val: &str, prefer_single: bool| -> String {
                if val.contains('"') {
                    format!("'{val}'")
                } else if val.contains('\'') {
                    format!("\"{val}\"")
                } else if prefer_single {
                    format!("'{val}'")
                } else {
                    format!("\"{val}\"")
                }
            };

            let mut attrs: Vec<String> = Vec::new();
            let (body, is_scale, is_offset, key_opt) = match kind {
                0 => {
                    let s = ((1 + rng.usize(200)) as f64) * 0.01;
                    attrs.push(format!("name{eq}{}", quote_attr("SCALE", rng.bool())));
                    attrs.push(format!("role{eq}{}", quote_attr("scale", rng.bool())));
                    attrs.push(format!(
                        "sample{eq}{}",
                        quote_attr(&band.to_string(), rng.bool())
                    ));
                    (format!("{s}"), true, false, None)
                }
                1 => {
                    let o = ((rng.usize(200) as i32) - 100) as f64 * 0.25;
                    attrs.push(format!("name{eq}{}", quote_attr("OFFSET", rng.bool())));
                    attrs.push(format!("role{eq}{}", quote_attr("offset", rng.bool())));
                    attrs.push(format!(
                        "sample{eq}{}",
                        quote_attr(&band.to_string(), rng.bool())
                    ));
                    (format!("{o}"), false, true, None)
                }
                2 => {
                    // Non-default domain: must be ignored
                    let k = tricky_names[rng.usize(tricky_names.len())];
                    attrs.push(format!("name{eq}{}", quote_attr(k, rng.bool())));
                    attrs.push(format!("domain{eq}{}", quote_attr("xml:ESRI", rng.bool())));
                    attrs.push(format!(
                        "sample{eq}{}",
                        quote_attr(&band.to_string(), rng.bool())
                    ));
                    ("ignored".to_string(), false, false, None)
                }
                _ => {
                    let k = tricky_names[rng.usize(tricky_names.len())];
                    let v = format!("val_{}", rng.usize(1000));
                    attrs.push(format!("name{eq}{}", quote_attr(k, rng.bool())));
                    attrs.push(format!(
                        "sample{eq}{}",
                        quote_attr(&band.to_string(), rng.bool())
                    ));
                    (v, false, false, Some(k.to_string()))
                }
            };

            // Shuffle attribute order deterministically
            for i in (1..attrs.len()).rev() {
                let j = rng.usize(i + 1);
                attrs.swap(i, j);
            }

            xml.push_str("<Item");
            xml.push_str(sep);
            xml.push_str(&attrs.join(" "));
            xml.push('>');
            xml.push_str(&body);
            xml.push_str(end_tag);

            if is_scale {
                expected_scale[band] = body.parse().unwrap();
            } else if is_offset {
                expected_offset[band] = body.parse().unwrap();
            } else if let Some(k) = key_opt {
                expected_meta[band].push((k, body));
            }
        }
        xml.push_str("</GDALMetadata>");

        let idx = parse_cog(&build_tiff_with_gdal_metadata(n_bands as u16, &xml)).unwrap();
        let mut mismatch = None;
        for b in 0..n_bands {
            let band = idx.band(b as u16).unwrap();
            if (band.scale() - expected_scale[b]).abs() > 1e-12 {
                mismatch = Some(format!(
                    "band {b} scale got={} want={}",
                    band.scale(),
                    expected_scale[b]
                ));
                break;
            }
            if (band.offset() - expected_offset[b]).abs() > 1e-12 {
                mismatch = Some(format!(
                    "band {b} offset got={} want={}",
                    band.offset(),
                    expected_offset[b]
                ));
                break;
            }
            if band.metadata() != expected_meta[b].as_slice() {
                mismatch = Some(format!(
                    "band {b} meta got={:?} want={:?}",
                    band.metadata(),
                    expected_meta[b]
                ));
                break;
            }
        }
        if let Some(msg) = mismatch {
            failures.push(format!("case {case}: {msg} (xml={xml})"));
        }
    }

    assert!(
        failures.is_empty(),
        "seeded GDAL_METADATA oracle: {}/{} cases failed (first 5):\n{}",
        failures.len(),
        checks,
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn gdal_metadata_description_role_separation_matches_gdal_3_12() {
    // Ground-truth expectations verified against GDAL 3.12 / rasterio on 2-band GeoTIFFs:
    // - Only `role="description"` (case-insensitive) with a valid `sample` sets `band.description`.
    // - Plain `<Item name="DESCRIPTION" sample="N">...</Item>` is ordinary band metadata and
    //   never sets or overwrites `band.description`.
    // - Dataset-level `<Item name="DESCRIPTION">...</Item>` (or `role="description"` without
    //   `sample`) never broadcasts into any band's `description`.
    // - `<Item name="FOO" sample="0" role="description">...</Item>` sets band 0's description
    //   and is not emitted as ordinary band metadata.
    struct Case {
        name: &'static str,
        xml: &'static str,
        want_desc: [&'static str; 2],
        want_meta0: &'static [(&'static str, &'static str)],
        want_meta1: &'static [(&'static str, &'static str)],
    }

    let cases = [
        Case {
            name: "role_desc_only",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" sample="0" role="description">Red</Item></GDALMetadata>"#,
            want_desc: ["Red", ""],
            want_meta0: &[],
            want_meta1: &[],
        },
        Case {
            name: "plain_band_desc_only",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" sample="0">band_tag</Item></GDALMetadata>"#,
            want_desc: ["", ""],
            want_meta0: &[("DESCRIPTION", "band_tag")],
            want_meta1: &[],
        },
        Case {
            name: "plain_ds_desc_only",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION">ds_tag</Item></GDALMetadata>"#,
            want_desc: ["", ""],
            want_meta0: &[],
            want_meta1: &[],
        },
        Case {
            name: "role_then_plain_band_desc",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" sample="0" role="description">Red</Item><Item name="DESCRIPTION" sample="0">band_tag</Item></GDALMetadata>"#,
            want_desc: ["Red", ""],
            want_meta0: &[("DESCRIPTION", "band_tag")],
            want_meta1: &[],
        },
        Case {
            name: "plain_band_desc_then_role",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" sample="0">band_tag</Item><Item name="DESCRIPTION" sample="0" role="description">Red</Item></GDALMetadata>"#,
            want_desc: ["Red", ""],
            want_meta0: &[("DESCRIPTION", "band_tag")],
            want_meta1: &[],
        },
        Case {
            name: "ds_desc_then_role_desc",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION">ds_tag</Item><Item name="DESCRIPTION" sample="0" role="description">Red</Item></GDALMetadata>"#,
            want_desc: ["Red", ""],
            want_meta0: &[],
            want_meta1: &[],
        },
        Case {
            name: "role_desc_without_sample",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" role="description">no_sample</Item></GDALMetadata>"#,
            want_desc: ["", ""],
            want_meta0: &[],
            want_meta1: &[],
        },
        Case {
            name: "role_desc_with_custom_name",
            xml: r#"<GDALMetadata><Item name="FOO" sample="0" role="description">FromFoo</Item></GDALMetadata>"#,
            want_desc: ["FromFoo", ""],
            want_meta0: &[],
            want_meta1: &[],
        },
        Case {
            name: "role_desc_uppercase_and_escaped",
            xml: r#"<GDALMetadata><Item name="DESCRIPTION" sample="1" role="DESCRIPTION">NIR &amp;amp; &amp;lt;1&amp;gt;</Item></GDALMetadata>"#,
            want_desc: ["", "NIR & <1>"],
            want_meta0: &[],
            want_meta1: &[],
        },
    ];

    let mut failures = Vec::new();
    for case in &cases {
        let idx = parse_cog(&build_tiff_with_gdal_metadata(2, case.xml)).unwrap();
        let b0 = idx.band(0).unwrap();
        let b1 = idx.band(1).unwrap();
        let got_desc = [b0.description(), b1.description()];
        let want_m0: Vec<(String, String)> = case
            .want_meta0
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let want_m1: Vec<(String, String)> = case
            .want_meta1
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect();
        if got_desc != case.want_desc
            || b0.metadata() != want_m0.as_slice()
            || b1.metadata() != want_m1.as_slice()
        {
            failures.push(format!(
                "{}: desc got={:?} want={:?}; m0 got={:?} want={:?}; m1 got={:?} want={:?}",
                case.name,
                got_desc,
                case.want_desc,
                b0.metadata(),
                want_m0,
                b1.metadata(),
                want_m1
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "GDAL_METADATA description-role separation: {}/{} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn gdal_metadata_seeded_description_role_oracle() {
    const DESC_SEED: u64 = 2026_1213_1140;
    let mut rng = SplitMix64::new(DESC_SEED);
    let mut checks = 0usize;
    let mut failures = Vec::new();

    for case in 0..200 {
        checks += 1;
        let n_bands = 1 + rng.usize(4);
        let n_items = 2 + rng.usize(8);
        let mut expected_desc = vec![String::new(); n_bands];
        let mut expected_meta: Vec<Vec<(String, String)>> = vec![Vec::new(); n_bands];

        let mut xml = String::from("<GDALMetadata>");
        for item_i in 0..n_items {
            let band = rng.usize(n_bands);
            let kind = rng.usize(6);
            match kind {
                0 => {
                    // Valid per-band role="description" (standard name)
                    let v = format!("desc_{case}_{item_i}");
                    let role = if rng.bool() {
                        "description"
                    } else {
                        "DESCRIPTION"
                    };
                    xml.push_str(&format!(
                        r#"<Item name="DESCRIPTION" sample="{band}" role="{role}">{v}</Item>"#
                    ));
                    expected_desc[band] = v;
                }
                1 => {
                    // Valid per-band role="description" with custom name
                    let v = format!("custom_{case}_{item_i}");
                    xml.push_str(&format!(
                        r#"<Item name="BAND_LABEL" sample="{band}" role="description">{v}</Item>"#
                    ));
                    expected_desc[band] = v;
                }
                2 => {
                    // Ordinary band metadata tag named DESCRIPTION (no role)
                    let v = format!("tag_{case}_{item_i}");
                    let key = if rng.bool() {
                        "DESCRIPTION"
                    } else {
                        "description"
                    };
                    xml.push_str(&format!(r#"<Item name="{key}" sample="{band}">{v}</Item>"#));
                    expected_meta[band].push((key.to_string(), v));
                }
                3 => {
                    // Dataset-level ordinary DESCRIPTION tag (no sample, no role): must not broadcast
                    xml.push_str(&format!(
                        r#"<Item name="DESCRIPTION">ds_{case}_{item_i}</Item>"#
                    ));
                }
                4 => {
                    // role="description" without sample: must not broadcast or leak to band metadata
                    xml.push_str(&format!(
                        r#"<Item name="DESCRIPTION" role="description">orphan_{case}_{item_i}</Item>"#
                    ));
                }
                _ => {
                    // Non-default domain role="description": GDAL 3.12 applies recognized band roles
                    // even when a non-default `domain` attribute is present (#52).
                    let v = format!("esri_{case}_{item_i}");
                    xml.push_str(&format!(
                        r#"<Item name="DESCRIPTION" sample="{band}" role="description" domain="xml:ESRI">{v}</Item>"#
                    ));
                    expected_desc[band] = v;
                }
            }
        }
        xml.push_str("</GDALMetadata>");

        let idx = parse_cog(&build_tiff_with_gdal_metadata(n_bands as u16, &xml)).unwrap();
        for b in 0..n_bands {
            let band = idx.band(b as u16).unwrap();
            if band.description() != expected_desc[b]
                || band.metadata() != expected_meta[b].as_slice()
            {
                failures.push(format!(
                    "case {case} band {b}: desc got={:?} want={:?}, meta got={:?} want={:?}",
                    band.description(),
                    expected_desc[b],
                    band.metadata(),
                    expected_meta[b]
                ));
                break;
            }
        }
    }

    assert!(
        failures.is_empty(),
        "seeded description-role oracle (seed {DESC_SEED}): {}/{} cases failed (first 5):\n{}",
        failures.len(),
        checks,
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Regression oracle for #52 (part 1): GDAL 3.12.2 applies recognized band roles
/// (`description`, `scale`, `offset`) even when a non-default `domain` attribute is present.
#[test]
fn gdal_metadata_domain_qualified_band_roles_match_gdal_3_12_52() {
    let xml = r#"<GDALMetadata>
        <Item name="DESCRIPTION" sample="0" role="description" domain="xml:ESRI">Red</Item>
        <Item name="SCALE" sample="0" role="scale" domain="xml:ESRI">999.0</Item>
    </GDALMetadata>"#;
    let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
    let b0 = idx.band(0).unwrap();
    assert_eq!(b0.description(), "Red");
    assert!((b0.scale() - 999.0).abs() < 1e-12);
}

/// GDAL 3.12.2 (`rasterio` `tags(1)`) keeps default-domain items as band metadata unless their
/// role is `scale`, `offset`, `unittype`, `description` or `colorinterp`: `role="unit"` and a
/// role-less `COLORINTERP` item are ordinary metadata, `role="unittype"` is the band unit.
#[test]
fn gdal_metadata_unrecognized_roles_and_plain_colorinterp_are_band_metadata() {
    let xml = r#"<GDALMetadata>
        <Item name="UNITTYPE" sample="0" role="unit">m</Item>
        <Item name="UNITTYPE" sample="0" role="unittype">K</Item>
        <Item name="COLORINTERP" sample="0">custom_tag_value</Item>
    </GDALMetadata>"#;
    let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
    let b0 = idx.band(0).unwrap();
    assert_eq!(b0.color_interp(), None);
    assert_eq!(
        b0.metadata(),
        [
            ("UNITTYPE".to_string(), "m".to_string()),
            ("COLORINTERP".to_string(), "custom_tag_value".to_string()),
        ]
    );
}

/// Regression oracle for #53: band-scoped RPC items (`sample="0"`) belong to band tags,
/// not dataset-level RPC georeferencing (`RpcState::Absent`).
#[test]
fn gdal_metadata_band_scoped_rpc_does_not_contaminate_dataset_53() {
    let xml = r#"<GDALMetadata>
        <Item name="LINE_OFF" domain="RPC" sample="0">500</Item>
    </GDALMetadata>"#;
    let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
    assert!(
        matches!(idx.rpc(), cog_header::RpcState::Absent),
        "expected RpcState::Absent, got {:?}",
        idx.rpc()
    );
}

/// Regression oracle for #54: XML entities in `role`/`sample`/calibration values must be
/// decoded, and trailing whitespace in descriptions/metadata must be preserved like GDAL 3.12.2.
#[test]
fn gdal_metadata_entities_and_trailing_whitespace_match_gdal_3_12_54() {
    let xml = r#"<GDALMetadata>
        <Item name="DESCRIPTION" sample="&#48;" role="&#100;escription">  Red  </Item>
        <Item name="SCALE" sample="&#48;" role="scale">&#50;.5</Item>
        <Item name="LABEL" sample="0">  Blue  </Item>
    </GDALMetadata>"#;
    let idx = parse_cog(&build_tiff_with_gdal_metadata(1, xml)).unwrap();
    let b0 = idx.band(0).unwrap();
    assert_eq!(b0.description(), "Red  ");
    assert!((b0.scale() - 2.5).abs() < 1e-12);
    assert_eq!(
        b0.metadata(),
        &[("LABEL".to_string(), "Blue  ".to_string())]
    );
}
