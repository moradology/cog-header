use super::*;
#[allow(unused_imports)]
use crate::prelude::*;

fn parse_bands(xml: &str, n_bands: usize) -> Vec<OwnedBand> {
    let mut bands = vec![OwnedBand::default(); n_bands];
    let mut budget = usize::MAX;
    parse_gdal_metadata(xml, &mut bands, &mut budget, usize::MAX).unwrap();
    bands
}

#[test]
fn gdal_metadata_handles_self_closing_items_and_non_default_domains() {
    let xml = r#"<GDALMetadata>
            <Item name="DESCRIPTION" sample="0"/>
            <Item name="SCALE" role="scale" sample="0">0.0001</Item>
            <Item name="OFFSET" role="offset" sample="0">-0.2</Item>
            <Item name="ESRI_NOTE" sample="0" domain="xml:ESRI">ignored</Item>
            <Item name="SCALE" role="scale" sample="1">0.0</Item>
        </GDALMetadata>"#;
    let bands = parse_bands(xml, 2);
    assert!((bands[0].scale - 0.0001).abs() < 1e-7);
    assert!((bands[0].offset + 0.2).abs() < 1e-6);
    assert!(bands[0].metadata.is_empty());
    assert_eq!(bands[1].scale, 0.0);
}

#[test]
fn decimal_comma_calibration_uses_finite_numeric_prefixes() {
    let xml = r#"<GDALMetadata>
        <Item name="SCALE" role="scale" sample="0">1,5e-3</Item>
        <Item name="OFFSET" role="offset" sample="0"> -0,25px</Item>
        <Item name="SCALE" role="scale" sample="1">,5</Item>
        <Item name="OFFSET" role="offset" sample="1">2,5,7</Item>
        <Item name="SCALE" role="scale" sample="1">1,5e999</Item>
        <Item name="OFFSET" role="offset" sample="1">,</Item>
    </GDALMetadata>"#;
    let bands = parse_bands(xml, 2);
    assert_eq!((bands[0].scale, bands[0].offset), (0.0015, -0.25));
    assert_eq!((bands[1].scale, bands[1].offset), (0.5, 2.5));
}

#[test]
fn oversized_gdal_metadata_name_is_skipped() {
    let huge_name = "K".repeat(8192);
    let xml = format!(
        r#"<GDALMetadata><Item name="{huge_name}" sample="0">x</Item><Item name="ok" sample="0">y</Item></GDALMetadata>"#
    );
    let bands = parse_bands(&xml, 1);
    assert_eq!(bands[0].metadata, vec![("ok".to_string(), "y".to_string())]);
}

#[test]
fn gdal_metadata_unescapes_gdal_double_escaped_values() {
    // Exact tag 42112 payload written by GDAL 3.12 / rasterio 1.5 for:
    //   dst.set_band_description(1, "Reflectance & Emissivity")
    //   dst.update_tags(1, note="T < 0", quote='a "b" \'c\' > d', num="A & B", lit_amp="&amp;", amp_lt="&lt;")
    //   dst.set_band_unit(1, "W/m² & K")
    let xml = r#"<GDALMetadata>
  <Item name="amp_lt" sample="0">&amp;amp;lt;</Item>
  <Item name="lit_amp" sample="0">&amp;amp;amp;</Item>
  <Item name="note" sample="0">T &amp;lt; 0</Item>
  <Item name="num" sample="0">A &amp;amp; B</Item>
  <Item name="quote" sample="0">a &amp;quot;b&amp;quot; 'c' &amp;gt; d</Item>
  <Item name="UNITTYPE" sample="0" role="unittype">W/m² &amp;amp; K</Item>
  <Item name="DESCRIPTION" sample="0" role="description">Reflectance &amp;amp; Emissivity</Item>
</GDALMetadata>"#;
    let bands = parse_bands(xml, 1);

    assert_eq!(bands[0].description, "Reflectance & Emissivity");
    assert_eq!(
        bands[0].metadata,
        vec![
            ("amp_lt".to_string(), "&lt;".to_string()),
            ("lit_amp".to_string(), "&amp;".to_string()),
            ("note".to_string(), "T < 0".to_string()),
            ("num".to_string(), "A & B".to_string()),
            ("quote".to_string(), "a \"b\" 'c' > d".to_string()),
        ]
    );
}

#[test]
fn gdal_metadata_unescapes_single_escaped_numeric_and_attribute_entities() {
    let xml = r#"<GDALMetadata>
  <Item name="k&amp;1" sample="0">T &lt; 0 &amp; x &gt; 1</Item>
  <Item name="k&amp;amp;2" sample="0">&apos;a&apos; &quot;b&quot;</Item>
  <Item name="num_single" sample="0">&#65; &#x3C; &#x00B2; &#X3e;</Item>
  <Item name="num_double" sample="0">&amp;#65; &amp;#x3C; &amp;#x00B2;</Item>
  <Item name="apos_double" sample="0">a &amp;apos;b&amp;apos;</Item>
</GDALMetadata>"#;
    let bands = parse_bands(xml, 1);

    assert_eq!(
        bands[0].metadata,
        vec![
            ("k&1".to_string(), "T < 0 & x > 1".to_string()),
            ("k&amp;2".to_string(), "'a' \"b\"".to_string()),
            ("num_single".to_string(), "A < ² >".to_string()),
            ("num_double".to_string(), "A < ²".to_string()),
            ("apos_double".to_string(), "a 'b'".to_string()),
        ]
    );
}

#[test]
fn gdal_metadata_malformed_entities_pass_through_safely() {
    let xml = r#"<GDALMetadata>
  <Item name="bad" sample="0">a & b &unknown; &#; &#x; &#999999999999; &#xD800; &#0; &amp</Item>
  <Item name="mixed" sample="0">a & b &lt; c &amp;amp; d &</Item>
</GDALMetadata>"#;
    let bands = parse_bands(xml, 1);

    assert_eq!(
        bands[0].metadata,
        vec![
            (
                "bad".to_string(),
                "a & b &unknown; &#; &#x; &#999999999999; &#xD800; &#0; &amp".to_string()
            ),
            ("mixed".to_string(), "a & b < c & d &".to_string()),
        ]
    );
}

#[test]
fn ordinary_tags_do_not_override_calibration_or_broadcast() {
    let xml = r#"<GDALMetadata>
        <Item name="SCALE" sample="0" role="scale">0</Item>
        <Item name="OFFSET" sample="0" role="offset">5</Item>
        <Item name="SCALE">4.5</Item>
        <Item name="OFFSET">20</Item>
        <Item name="SCALE" sample="0">3</Item>
        <Item name="OFFSET" sample="0">10</Item>
        <Item name="SCALE" role="scale" sample="invalid">8</Item>
        <Item name="OFFSET" role="offset" sample="1">NaN</Item>
    </GDALMetadata>"#;
    let bands = parse_bands(xml, 2);
    assert_eq!((bands[0].scale, bands[0].offset), (0., 5.));
    assert_eq!(
        bands[0].metadata,
        vec![
            ("SCALE".to_string(), "3".to_string()),
            ("OFFSET".to_string(), "10".to_string())
        ]
    );
    assert_eq!((bands[1].scale, bands[1].offset), (1., 0.));
}

#[test]
fn ordinary_description_tags_do_not_override_or_broadcast() {
    let xml = r#"<GDALMetadata>
        <Item name="DESCRIPTION">dataset_note</Item>
        <Item name="DESCRIPTION" role="description">orphan_role</Item>
        <Item name="DESCRIPTION" sample="0" role="description">Red</Item>
        <Item name="DESCRIPTION" sample="0">band_tag</Item>
        <Item name="LABEL" sample="1" role="description">Green</Item>
        <Item name="DESCRIPTION" sample="invalid" role="description">Bad</Item>
    </GDALMetadata>"#;
    let bands = parse_bands(xml, 2);
    assert_eq!(bands[0].description, "Red");
    assert_eq!(
        bands[0].metadata,
        vec![("DESCRIPTION".to_string(), "band_tag".to_string())]
    );
    assert_eq!(bands[1].description, "Green");
    assert!(bands[1].metadata.is_empty());
}

#[test]
fn xml_scanner_handles_quoted_values_whitespace_and_comments() {
    let xml = concat!(
        "<GDALMetadata>",
        "<!-- <Item name=\"SCALE\" role=\"scale\" sample=\"0\">999</Item> -->",
        "<Item name='note domain=\"xml:ESRI\"' sample=\"0\">keep</Item>",
        "<Item name='note role=\"scale\"' sample=\"0\">42</Item>",
        "<Item name='note sample=\"1\"' sample=\"0\">b0</Item>",
        "<Item name=\"a > b\" sample=\"0\">gt</Item >",
        "<Item\n  name = \"SCALE\" role = \"scale\" sample = \"0\">0.25</Item>",
        "<Item name=\"skip > me\" sample=\"0\"/>",
        "<Item\tname=\"UNITS\" sample=\"1\">m</Item\n>",
        "</GDALMetadata>",
    );
    let bands = parse_bands(xml, 2);
    assert_eq!(bands[0].scale, 0.25);
    assert_eq!(
        bands[0].metadata,
        vec![
            (r#"note domain="xml:ESRI""#.to_string(), "keep".to_string()),
            (r#"note role="scale""#.to_string(), "42".to_string()),
            (r#"note sample="1""#.to_string(), "b0".to_string()),
            ("a > b".to_string(), "gt".to_string()),
        ]
    );
    assert_eq!(
        bands[1].metadata,
        vec![("UNITS".to_string(), "m".to_string())]
    );
}

#[test]
fn structured_parser_handles_body_comments_cdata_roles_and_rpc_scope() {
    let xml = concat!(
        "<?xml version=\"1.0\"?>",
        "<GDALMetadata>",
        "<Item name=\"DESCRIPTION\" sample=\"&#48;\" role=\"&#100;escription\">  A<!-- </Item> -->B  </Item>",
        "<Item name=\"SCALE\" sample=\"0\" role=\"scale\" domain=\"xml:ESRI\"><![CDATA[0.25]]></Item>",
        "<Item name=\"UNITTYPE\" sample=\"0\" role=\"unit\">m</Item>",
        "<Item name=\"LINE_OFF\" domain=\"RPC\" sample=\"0\">500</Item>",
        "<Item name=\"RPC_PIXEL_IS_AREA\" domain=\"RPC\" sample=\"0\">YES</Item>",
        "<Item name=\"LINE_OFF\" domain=\"RPC\" sample=\"invalid\">600</Item>",
        "<Item name=\"SAMP_OFF\" domain=\"RPC\">  400  </Item>",
        "<Item name=\"RPC_PIXEL_IS_AREA\">true</Item>",
        "</GDALMetadata>",
    );
    let bands = parse_bands(xml, 2);
    assert_eq!(bands[0].description, "AB  ");
    assert!((bands[0].scale - 0.25).abs() < 1e-12);
    assert!(bands[0].metadata.is_empty());
    assert_eq!(bands[1].description, "");

    let (rpc_items, pixel_is_area) = extract_gdal_rpc_items(xml);
    assert!(pixel_is_area);
    assert_eq!(rpc_items, vec![("SAMP_OFF".to_string(), "400".to_string())]);
}

#[test]
fn oversized_body_is_skipped_cleanly() {
    let huge = "V".repeat(MAX_ITEM_BYTES + 128);
    let xml = format!(
        r#"<GDALMetadata><Item name="big" sample="0">{huge}</Item><Item name="ok" sample="0">y</Item></GDALMetadata>"#
    );
    let bands = parse_bands(&xml, 1);
    assert_eq!(bands[0].metadata, vec![("ok".to_string(), "y".to_string())]);
}

#[test]
fn hyperspectral_band_descriptions_are_not_truncated() {
    let mut xml = String::from("<GDALMetadata>");
    for i in 0..285 {
        xml.push_str(&format!(
            r#"<Item name="DESCRIPTION" sample="{i}" role="description">band_{}</Item><Item name="wl" sample="{i}">{}</Item>"#,
            i + 1,
            400 + i
        ));
    }
    xml.push_str("</GDALMetadata>");
    let bands = parse_bands(&xml, 285);
    for (i, b) in bands.iter().enumerate() {
        assert_eq!(b.description, format!("band_{}", i + 1));
        assert_eq!(b.metadata, vec![("wl".to_string(), (400 + i).to_string())]);
    }
}

const SCALE: &str = r#"<Item name="SCALE" sample="0" role="scale">4</Item>"#;

#[test]
fn only_direct_metadata_children_set_calibration() {
    for xml in [
        format!("<Foo>{SCALE}</Foo>"),
        format!("<GDALMetadata><Group>{SCALE}</Group></GDALMetadata>"),
        format!("<GDALMetadata>{SCALE}"),
    ] {
        assert_eq!(parse_bands(&xml, 1)[0].scale, 1.0, "{xml}");
    }
    let xml = r#"<GDALMetadata><item name="SCALE" sample="0" role="scale">4</item></GDALMetadata>"#;
    assert_eq!(parse_bands(xml, 1)[0].scale, 4.0);
}

#[test]
fn metadata_names_ignore_ascii_case_and_skip_nested_and_empty_items() {
    let xml = format!(
        r#" <?xml version="1.0"?> <!-- before -->
        <gdalmetadata>
          <Group>{SCALE}</Group>
          <Item name="empty" sample="0"/>
          <iTeM NAME="OFFSET" SaMpLe="0" ROLE="offset">-2</item>
          <ITEM Name="LINE_OFF" DOMAIN="RPC">5</ITEM>
        </GdalMetadata><!-- after --> "#
    );
    let bands = parse_bands(&xml, 1);
    assert_eq!(bands[0].scale, 1.0);
    assert_eq!(bands[0].offset, -2.0);
    assert!(bands[0].metadata.is_empty());
    assert_eq!(
        extract_gdal_rpc_items(&xml),
        (vec![("LINE_OFF".into(), "5".into())], false)
    );
}

#[test]
fn rpc_requires_direct_metadata_children() {
    let rpc =
        r#"<Item name="LINE_OFF" domain="RPC">5</Item><Item name="RPC_PIXEL_IS_AREA">YES</Item>"#;
    for xml in [
        format!("<Foo>{rpc}</Foo>"),
        format!("<GDALMetadata><Group>{rpc}</Group></GDALMetadata>"),
        format!("<GDALMetadata>{rpc}"),
    ] {
        assert_eq!(extract_gdal_rpc_items(&xml), (vec![], false));
    }
}

#[test]
fn malformed_document_never_yields_even_a_valid_prefix() {
    for tail in [
        "",
        "</Foo>",
        "<Item>4</GDALMetadata>",
        "<Item>4</Foo></GDALMetadata>",
        "<A><B></A></B></GDALMetadata>",
        "</GDALMetadata><Foo/>",
        "</GDALMetadata><!--",
        "</GDALMetadata>junk",
        "<Group broken></Group></GDALMetadata>",
    ] {
        let xml = format!("<GDALMetadata>{SCALE}{tail}");
        assert_eq!(GdalMetadataItems::new(&xml).next(), None, "{tail}");
    }
}

#[test]
fn metadata_depth_is_bounded_before_dispatch() {
    let xml = format!(
        "<GDALMetadata>{SCALE}{}{}</GDALMetadata>",
        "<A>".repeat(100_000),
        "</A>".repeat(100_000)
    );
    assert_eq!(GdalMetadataItems::new(&xml).next(), None);
}

#[test]
fn colorinterp_requires_band_scope_and_charges_canonical_metadata() {
    let xml = r#"<GDALMetadata>
        <Item name="X" role="colorinterp">Red</Item>
        <Item name="X" sample="bad" role="colorinterp">Green</Item>
        <Item name="X" sample="1" role="colorinterp">Blue</Item>
        <Item name="X" sample="0" role="unit">m</Item>
        <Item name="X" sample="0" domain="custom" role="COLORINTERP">Alpha</Item>
    </GDALMetadata>"#;
    let cost = core::mem::size_of::<(String, String)>() + "COLORINTERP".len() + "Alpha".len();
    let mut bands = [OwnedBand::default()];
    let mut remaining = cost - 1;
    assert!(
        matches!(parse_gdal_metadata(xml, &mut bands, &mut remaining, cost - 1),
        Err(TiffError::LimitExceeded { limit: "max_metadata_bytes", actual, max })
        if actual == cost as u64 && max == (cost - 1) as u64)
    );
    assert!(bands[0].metadata.is_empty());
    remaining = cost;
    parse_gdal_metadata(xml, &mut bands, &mut remaining, cost).unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(bands[0].metadata, [("COLORINTERP".into(), "Alpha".into())]);
}

#[test]
fn last_colorinterp_role_wins_per_band() {
    let xml = r#"<GDALMetadata>
        <Item name="colorInterp" sample="0">Alpha</Item>
        <Item name="COLORINTERP" sample="0" role="colorinterp">Undefined</Item>
        <Item name="X" sample="1" role="colorinterp">Red</Item>
        <Item name="colorinterp" sample="1">Alpha</Item>
        <Item name="X" sample="2" role="colorinterp">Alpha</Item>
        <Item name="X" sample="2" role="colorinterp">Green</Item>
        <Item name="COLORINTERP" sample="3">Blue</Item>
    </GDALMetadata>"#;
    let mut bands = [(); 4].map(|_| OwnedBand::default());
    let mut remaining = 4096;
    parse_gdal_metadata(xml, &mut bands, &mut remaining, 4096).unwrap();
    for (band, value) in bands.iter().zip(["Undefined", "Red", "Green", "Blue"]) {
        assert_eq!(band.metadata, [("COLORINTERP".into(), value.into())]);
    }
}
