//! Zero-dependency extractors for TIFF tag 42112 (`GDAL_METADATA`) XML payloads.
//!
//! Handles band scale/offset/description/metadata items in the default domain as well as
//! `domain="RPC"` rational polynomial coefficient items and `RPC_PIXEL_IS_AREA`.

use crate::error::TiffError;
use crate::index::OwnedBand;
#[allow(unused_imports)]
use crate::prelude::*;

use alloc::borrow::Cow;

/// Decode a single XML entity reference (the substring between `&` and `;`).
fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let num = entity.strip_prefix('#')?;
            let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
                if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                u32::from_str_radix(hex, 16).ok()?
            } else {
                if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                num.parse::<u32>().ok()?
            };
            // Reject NUL (`&#0;`), which is invalid in XML 1.0; `char::from_u32` also rejects surrogates.
            if code == 0 {
                return None;
            }
            char::from_u32(code)
        }
    }
}

/// Unescape XML 1.0 predefined and numeric character entities once.
///
/// Unknown, malformed, or incomplete entity references are passed through verbatim.
fn unescape_xml_once(input: &str) -> Cow<'_, str> {
    const MAX_ENTITY_BODY_BYTES: usize = 16;
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let search_len = after_amp.len().min(MAX_ENTITY_BODY_BYTES + 1);
        let decoded = after_amp.as_bytes()[..search_len]
            .iter()
            .position(|&b| b == b';')
            .and_then(|semi| {
                // `semi` is at an ASCII `;` byte, so `&after_amp[..semi]` is always valid UTF-8.
                decode_xml_entity(&after_amp[..semi]).map(|ch| (ch, semi))
            });
        if let Some((ch, semi)) = decoded {
            out.push(ch);
            rest = &after_amp[semi + 1..];
        } else {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Unescape a `GDAL_METADATA` `<Item>` element value the way GDAL reads it.
///
/// GDAL's GeoTIFF writer escapes item text with `CPLEscapeString(..., CPLES_XML)` before
/// `CPLSerializeXMLTree` serializes the XML document, producing double-escaped entities
/// (e.g. `&` -> `&amp;amp;`, `<` -> `&amp;lt;`). On read, `CPLParseXMLString` unescapes
/// once and `GTiffDataset::ReadMetadata` calls `CPLUnescapeString` a second time.
/// Applying `unescape_xml_once` twice matches GDAL's exact behavior for both GDAL-written
/// double-escaped values and single-escaped values while passing malformed `&` through safely.
fn unescape_gdal_item_value(input: &str) -> Cow<'_, str> {
    let first = unescape_xml_once(input);
    if !first.contains('&') {
        return first;
    }
    Cow::Owned(unescape_xml_once(&first).into_owned())
}

/// Extract a quoted XML 1.0 attribute value (`key = "..."` or `key = '...'`) from raw tag
/// attributes, skipping over quoted values of preceding attributes so substrings inside values
/// are never mistaken for attribute names.
fn extract_attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'/' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'/' | b'"' | b'\'')
        {
            i += 1;
        }
        let name = &attrs[name_start..i];
        if name.is_empty() {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = &attrs[val_start..i];
        i += 1;
        if name == key {
            return Some(val);
        }
    }
    None
}

/// Find the byte index of the closing `>` of an XML start tag, ignoring `>` inside quoted
/// attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
    }
    None
}

/// Find the next XML 1.0 `</Item` + optional ASCII whitespace + `>` end tag, returning
/// `(body_end_offset, after_end_tag_offset)`.
fn find_item_end_tag(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut offset = 0;
    while let Some(pos) = s[offset..].find("</Item") {
        let start = offset + pos;
        let mut i = start + 6;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            return Some((start, i + 1));
        }
        offset = start + 6;
    }
    None
}

/// Advance `rest` to the next non-self-closing `<Item ...>...</Item>` element,
/// skipping XML comments (`<!-- ... -->`) and CDATA sections, and returning
/// `(raw_attrs, trimmed_value)`.
fn next_item<'a>(rest: &mut &'a str) -> Option<(&'a str, &'a str)> {
    while let Some(lt) = rest.find('<') {
        let after_lt = &rest[lt..];
        if let Some(comment) = after_lt.strip_prefix("<!--") {
            let Some(end) = comment.find("-->") else {
                *rest = "";
                return None;
            };
            *rest = &comment[end + 3..];
            continue;
        }
        if let Some(cdata) = after_lt.strip_prefix("<![CDATA[") {
            let Some(end) = cdata.find("]]>") else {
                *rest = "";
                return None;
            };
            *rest = &cdata[end + 3..];
            continue;
        }
        if let Some(after_item) = after_lt.strip_prefix("<Item") {
            let next_byte = after_item.as_bytes().first().copied();
            if next_byte.is_some_and(|b| b.is_ascii_whitespace() || b == b'>' || b == b'/') {
                let tag_end = find_tag_end(after_item)?;
                let raw_attrs = &after_item[..tag_end];
                *rest = &after_item[tag_end + 1..];
                // Self-closing `<Item .../>` has no body; do not swallow up to a later `</Item>`!
                if raw_attrs.trim_end().ends_with('/') {
                    continue;
                }
                let (val_end, after_end) = find_item_end_tag(rest)?;
                let val_str = rest[..val_end].trim();
                *rest = &rest[after_end..];
                return Some((raw_attrs, val_str));
            }
        }
        *rest = &after_lt[1..];
    }
    None
}

/// Extract `<Item name="..." domain="RPC">...</Item>` entries and any `RPC_PIXEL_IS_AREA` flag
/// from TIFF tag 42112 (`GDAL_METADATA`).
pub(crate) fn extract_gdal_rpc_items(xml: &str) -> (Vec<(String, String)>, bool) {
    const MAX_RPC_ITEMS: usize = 64;
    const MAX_RPC_VALUE_BYTES: usize = 4096;
    let mut items = Vec::new();
    let mut pixel_is_area = false;
    let mut rest = xml;
    while let Some((attrs, val_str)) = next_item(&mut rest) {
        let dom = extract_attr(attrs, "domain")
            .map(unescape_xml_once)
            .unwrap_or(Cow::Borrowed(""));
        let Some(raw_name) = extract_attr(attrs, "name").filter(|s| !s.is_empty()) else {
            continue;
        };
        if raw_name.len() > MAX_RPC_VALUE_BYTES || val_str.len() > MAX_RPC_VALUE_BYTES {
            continue;
        }
        let name = unescape_xml_once(raw_name);
        let val = unescape_gdal_item_value(val_str);
        if name.eq_ignore_ascii_case("RPC_PIXEL_IS_AREA")
            && (dom.is_empty() || dom.eq_ignore_ascii_case("RPC"))
        {
            pixel_is_area = crate::rpc::parse_bool_flag(&val);
        }
        if dom.eq_ignore_ascii_case("RPC") && items.len() < MAX_RPC_ITEMS {
            items.push((name.into_owned(), val.into_owned()));
        }
    }
    (items, pixel_is_area)
}

/// Lightweight zero-dep extractor for `<Item name="..." sample="0">...</Item>`
/// inside TIFF tag 42112 (`GDAL_METADATA`), writing directly into `bands`.
pub(crate) fn parse_gdal_metadata(
    xml: &str,
    bands: &mut [OwnedBand],
    budget: &mut usize,
    max_limit: usize,
) -> Result<(), TiffError> {
    const MAX_META_ITEMS: usize = 256;
    const MAX_META_VALUE_BYTES: usize = 4096;
    let mut stored_items = 0usize;
    let mut rest = xml;
    while let Some((attrs, val_str)) = next_item(&mut rest) {
        // Ignore items belonging to a non-default GDAL metadata domain (e.g. domain="xml:ESRI").
        if let Some(dom) = extract_attr(attrs, "domain")
            && !dom.is_empty()
        {
            continue;
        }

        let Some(raw_name) = extract_attr(attrs, "name").filter(|s| !s.is_empty()) else {
            continue;
        };

        let sample_idx = extract_attr(attrs, "sample").and_then(|s| s.parse::<usize>().ok());

        // GDAL writes calibration as a per-sample role. Ordinary metadata
        // may use the very same names at either dataset or band scope.
        let role = extract_attr(attrs, "role").unwrap_or_default();
        let is_scale = role.eq_ignore_ascii_case("scale");
        if is_scale || role.eq_ignore_ascii_case("offset") {
            if let Some(band) = sample_idx.and_then(|i| bands.get_mut(i))
                && let Ok(v) = val_str.parse::<f64>()
                && v.is_finite()
            {
                if is_scale {
                    band.scale = v;
                } else {
                    band.offset = v;
                }
            }
            continue;
        }

        if raw_name.len() > MAX_META_VALUE_BYTES
            || val_str.len() > MAX_META_VALUE_BYTES
            || stored_items >= MAX_META_ITEMS
        {
            continue;
        }

        // GDAL unescapes XML attributes once (`CPLParseXMLString`) and element text twice
        // (`CPLParseXMLString` + `CPLUnescapeString(..., CPLES_XML)`).
        let name = unescape_xml_once(raw_name);
        let val = unescape_gdal_item_value(val_str);

        if name.eq_ignore_ascii_case("DESCRIPTION") {
            match sample_idx {
                Some(idx) if idx < bands.len() => {
                    charge(budget, val.len(), max_limit)?;
                    bands[idx].description = val.into_owned();
                }
                None => {
                    const MAX_BROADCAST_DESC_BYTES: usize = 256 * 1024;
                    let mut broadcast = MAX_BROADCAST_DESC_BYTES;
                    for b in bands.iter_mut() {
                        if b.description.is_empty() && broadcast >= val.len() {
                            charge(budget, val.len(), max_limit)?;
                            b.description = val.to_string();
                            broadcast -= val.len();
                        }
                    }
                }
                _ => {}
            }
            stored_items += 1;
        } else if let Some(idx) = sample_idx
            && idx < bands.len()
        {
            charge(
                budget,
                core::mem::size_of::<(String, String)>() + name.len() + val.len(),
                max_limit,
            )?;
            bands[idx]
                .metadata
                .push((name.into_owned(), val.into_owned()));
            stored_items += 1;
        }
    }
    Ok(())
}

/// Deduct `bytes` from the remaining retained-metadata `budget` before the allocation exists.
fn charge(budget: &mut usize, bytes: usize, max_limit: usize) -> Result<(), TiffError> {
    let Some(next) = budget.checked_sub(bytes) else {
        let used = max_limit.saturating_sub(*budget);
        return Err(TiffError::limit(
            "max_metadata_bytes",
            used.saturating_add(bytes) as u64,
            max_limit as u64,
        ));
    };
    *budget = next;
    Ok(())
}

#[cfg(test)]
mod tests;
