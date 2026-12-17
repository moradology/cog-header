//! Zero-dependency, bounded XML 1.0 parser and typed dispatcher for TIFF tag 42112
//! (`GDAL_METADATA`) payloads.
//!
//! Parses `<Item>` elements via a bounded XML 1.0 event tokenizer (handling comments, CDATA
//! sections, processing instructions, quoted attribute values, and XML entities in both
//! attributes and text) into a typed intermediate representation (`GdalMetadataItem`) before
//! dispatching band roles (`scale`, `offset`, `description`, `colorinterp`), ordinary
//! default-domain band metadata, and dataset-scoped `domain="RPC"` / `RPC_PIXEL_IS_AREA` items.

use crate::error::TiffError;
use crate::index::OwnedBand;
#[allow(unused_imports)]
use crate::prelude::*;

use alloc::borrow::Cow;

/// Maximum byte length of a single `<Item>` name or text body retained by the parser.
const MAX_ITEM_BYTES: usize = 4096;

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

/// Find the byte index of the closing `>` of an XML start tag or declaration, ignoring `>`
/// inside single- or double-quoted attribute values.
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

/// Bounded pull-based XML 1.0 event emitted by [`XmlTokenizer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XmlEvent<'a> {
    /// `<Name raw_attrs>` (with `empty == true` for `<Name raw_attrs/>`).
    StartTag {
        name: &'a str,
        raw_attrs: &'a str,
        empty: bool,
    },
    /// `</Name>` (trailing ASCII whitespace trimmed from `name`).
    EndTag { name: &'a str },
    /// Character data outside CDATA (subject to XML 1.0 entity unescaping).
    Text(&'a str),
    /// `<![CDATA[...]]>` (literal character data, not unescaped by XML 1.0).
    CData(&'a str),
}

/// Zero-allocation XML 1.0 event tokenizer that skips comments (`<!-- ... -->`),
/// processing instructions (`<? ... ?>`), and simple document type declarations.
struct XmlTokenizer<'a> {
    rest: &'a str,
}

impl<'a> XmlTokenizer<'a> {
    fn new(xml: &'a str) -> Self {
        Self { rest: xml }
    }
}

impl<'a> Iterator for XmlTokenizer<'a> {
    type Item = XmlEvent<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.rest.is_empty() {
            if !self.rest.starts_with('<') {
                let end = self.rest.find('<').unwrap_or(self.rest.len());
                let text = &self.rest[..end];
                self.rest = &self.rest[end..];
                return Some(XmlEvent::Text(text));
            }

            // `self.rest` starts with `<`.
            if let Some(comment) = self.rest.strip_prefix("<!--") {
                let end = comment.find("--")?;
                if !comment[end..].starts_with("-->") {
                    return None;
                }
                self.rest = &comment[end + 3..];
                continue;
            }

            if let Some(cdata) = self.rest.strip_prefix("<![CDATA[") {
                let end = cdata.find("]]>")?;
                let content = &cdata[..end];
                self.rest = &cdata[end + 3..];
                return Some(XmlEvent::CData(content));
            }

            if let Some(pi) = self.rest.strip_prefix("<?") {
                let end = pi.find("?>")?;
                self.rest = &pi[end + 2..];
                continue;
            }

            if let Some(decl) = self.rest.strip_prefix("<!DOCTYPE ") {
                let end = find_tag_end(decl)?;
                self.rest = &decl[end + 1..];
                continue;
            }

            if let Some(after_end) = self.rest.strip_prefix("</") {
                let gt = after_end.find('>')?;
                let name = after_end[..gt].trim_ascii_end();
                self.rest = &after_end[gt + 1..];
                return Some(XmlEvent::EndTag { name });
            }

            let after_lt = &self.rest[1..];
            let tag_end = find_tag_end(after_lt)?;
            let inside = &after_lt[..tag_end];
            if inside.contains('<') {
                return None;
            }
            self.rest = &after_lt[tag_end + 1..];

            let name_end = inside
                .as_bytes()
                .iter()
                .position(|&b| b.is_ascii_whitespace() || b == b'/')
                .unwrap_or(inside.len());
            let name = &inside[..name_end];
            let raw_attrs = &inside[name_end..];
            let empty = raw_attrs.ends_with('/');
            return Some(XmlEvent::StartTag {
                name,
                raw_attrs,
                empty,
            });
        }
        None
    }
}

/// Raw (un-decoded) attributes extracted from an `<Item ...>` start tag.
#[derive(Default)]
struct RawItemAttrs<'a> {
    name: Option<&'a str>,
    domain: Option<&'a str>,
    role: Option<&'a str>,
    sample: Option<&'a str>,
}

/// Single-pass XML 1.0 attribute parser for `<Item>` start tags.
///
/// Skips over single- and double-quoted attribute values so substrings like `role="scale"` or
/// `domain="xml:ESRI"` inside another attribute's value are never mistaken for attributes.
fn parse_item_attrs(mut attrs: &str) -> Option<RawItemAttrs<'_>> {
    let mut out = RawItemAttrs::default();
    attrs = attrs.strip_suffix('/').unwrap_or(attrs);
    while !attrs.is_empty() {
        let trimmed = attrs.trim_ascii_start();
        if trimmed.len() == attrs.len() {
            return None;
        }
        if trimmed.is_empty() {
            break;
        }
        let end = trimmed.find(|c: char| c.is_ascii_whitespace() || c == '=')?;
        let key = &trimmed[..end];
        if !valid_xml_name(key) {
            return None;
        }
        let quoted = trimmed[end..]
            .trim_ascii_start()
            .strip_prefix('=')?
            .trim_ascii_start();
        let quote = quoted.chars().next().filter(|&c| matches!(c, '"' | '\''))?;
        let (val, rest) = quoted[1..].split_once(quote)?;
        attrs = rest;
        if key.eq_ignore_ascii_case("name") {
            out.name.get_or_insert(val);
        } else if key.eq_ignore_ascii_case("domain") {
            out.domain.get_or_insert(val);
        } else if key.eq_ignore_ascii_case("role") {
            out.role.get_or_insert(val);
        } else if key.eq_ignore_ascii_case("sample") {
            out.sample.get_or_insert(val);
        }
    }
    Some(out)
}

fn valid_xml_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().enumerate().all(|(i, b)| {
            !b.is_ascii()
                || b.is_ascii_alphabetic()
                || matches!(b, b'_' | b':')
                || (i > 0 && (b.is_ascii_digit() || matches!(b, b'-' | b'.')))
        })
}

/// Validate the entire document before either consumer can apply a partial result.
/// Borrow names from the input and cap stack space independently of the tag size.
fn valid_metadata_document(xml: &str) -> bool {
    let mut stack = [""; 64];
    let mut depth = 0;
    let mut seen_root = false;
    let mut tokens = XmlTokenizer::new(xml);
    for event in tokens.by_ref() {
        match event {
            XmlEvent::StartTag {
                name,
                raw_attrs,
                empty,
            } => {
                if depth == 0 {
                    if seen_root || !name.eq_ignore_ascii_case("GDALMetadata") {
                        return false;
                    }
                    seen_root = true;
                }
                if depth == stack.len()
                    || !valid_xml_name(name)
                    || parse_item_attrs(raw_attrs).is_none()
                {
                    return false;
                }
                if !empty {
                    stack[depth] = name;
                    depth += 1;
                }
            }
            XmlEvent::EndTag { name } => {
                if depth == 0 || !stack[depth - 1].eq_ignore_ascii_case(name) {
                    return false;
                }
                depth -= 1;
            }
            XmlEvent::Text(text) if depth == 0 && !text.trim_ascii().is_empty() => return false,
            XmlEvent::CData(_) if depth == 0 => return false,
            _ => {}
        }
    }
    // A truncated token ends iteration with its unconsumed suffix still present.
    seen_root && depth == 0 && tokens.rest.is_empty()
}

/// Scope derived from an `<Item>` element's `sample` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleScope {
    /// No `sample` attribute present (dataset-scoped).
    Dataset,
    /// `sample` attribute decoded to a valid 0-based band index.
    Band(usize),
    /// `sample` attribute present, but invalid (must neither match a band nor act as dataset-scoped).
    Invalid,
}

/// Typed intermediate representation of a single `<Item ...>...</Item>` element.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GdalMetadataItem<'a> {
    name: Cow<'a, str>,
    domain: Cow<'a, str>,
    role: Cow<'a, str>,
    sample: SampleScope,
    /// Decoded text with leading ASCII whitespace stripped and trailing whitespace preserved,
    /// matching GDAL 3.12 (`CPLParseXMLString` + `GTiffDataset::ReadMetadata`).
    text: Cow<'a, str>,
    /// True when the raw `name` or accumulated body exceeded [`MAX_ITEM_BYTES`].
    oversized: bool,
}

/// Iterator producing typed [`GdalMetadataItem`] values from a `GDAL_METADATA` XML payload.
struct GdalMetadataItems<'a> {
    tokens: XmlTokenizer<'a>,
    depth: usize,
}

impl<'a> GdalMetadataItems<'a> {
    fn new(xml: &'a str) -> Self {
        Self {
            tokens: XmlTokenizer::new(if valid_metadata_document(xml) {
                xml
            } else {
                ""
            }),
            depth: 0,
        }
    }
}

impl<'a> Iterator for GdalMetadataItems<'a> {
    type Item = GdalMetadataItem<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // The body loop consumes the matching end tag for each direct Item.
            let raw = match self.tokens.next()? {
                XmlEvent::StartTag {
                    name,
                    raw_attrs,
                    empty: false,
                } if self.depth == 1 && name.eq_ignore_ascii_case("Item") => {
                    parse_item_attrs(raw_attrs)?
                }
                XmlEvent::StartTag { empty: false, .. } => {
                    self.depth += 1;
                    continue;
                }
                XmlEvent::EndTag { .. } => {
                    self.depth -= 1;
                    continue;
                }
                _ => continue,
            };

            // Accumulate body text/CDATA until the matching `</Item>`, staying bounded by
            // `MAX_ITEM_BYTES`. Comments and PIs are skipped transparently by `XmlTokenizer`.
            let mut single_text: Option<Cow<'a, str>> = None;
            let mut owned_buf: Option<String> = None;
            let mut oversized = raw.name.is_some_and(|n| n.len() > MAX_ITEM_BYTES);
            let mut depth = 0usize;
            let mut closed = false;

            for ev in self.tokens.by_ref() {
                match ev {
                    XmlEvent::StartTag { empty: false, .. } => {
                        depth += 1;
                    }
                    XmlEvent::EndTag { .. } => {
                        if depth == 0 {
                            closed = true;
                            break;
                        }
                        depth -= 1;
                    }
                    XmlEvent::Text(chunk) if depth == 0 && !oversized => {
                        let decoded = unescape_xml_once(chunk);
                        push_body_chunk(&mut single_text, &mut owned_buf, &mut oversized, decoded);
                    }
                    XmlEvent::CData(chunk) if depth == 0 && !oversized => {
                        push_body_chunk(
                            &mut single_text,
                            &mut owned_buf,
                            &mut oversized,
                            Cow::Borrowed(chunk),
                        );
                    }
                    _ => {}
                }
            }

            if !closed {
                return None;
            }

            // Stage 1 result: strip leading ASCII whitespace while preserving trailing whitespace
            // (matching GDAL 3.12's `CPLParseXMLString`), then apply GDAL's second entity-unescape
            // pass (`GTiffDataset::ReadMetadata` -> `CPLUnescapeString(..., CPLES_XML)`).
            let text = if oversized {
                Cow::Borrowed("")
            } else {
                let stage1: Cow<'a, str> = match (owned_buf, single_text) {
                    (Some(buf), _) => Cow::Owned(buf),
                    (None, Some(c)) => c,
                    (None, None) => Cow::Borrowed(""),
                };
                finalize_gdal_item_text(stage1)
            };

            let name = match raw.name {
                Some(n) if !oversized => unescape_xml_once(n),
                _ => Cow::Borrowed(""),
            };
            let domain = raw
                .domain
                .map(unescape_xml_once)
                .unwrap_or(Cow::Borrowed(""));
            let role = raw.role.map(unescape_xml_once).unwrap_or(Cow::Borrowed(""));
            let sample = match raw.sample {
                None => SampleScope::Dataset,
                Some(s) => {
                    let decoded = unescape_xml_once(s);
                    match parse_gdal_sample_index(&decoded) {
                        Some(idx) => SampleScope::Band(idx),
                        None => SampleScope::Invalid,
                    }
                }
            };

            return Some(GdalMetadataItem {
                name,
                domain,
                role,
                sample,
                text,
                oversized,
            });
        }
    }
}

/// Append a decoded text or CDATA chunk to the bounded item body accumulator.
fn push_body_chunk<'a>(
    single: &mut Option<Cow<'a, str>>,
    owned: &mut Option<String>,
    oversized: &mut bool,
    chunk: Cow<'a, str>,
) {
    if chunk.is_empty() {
        return;
    }
    if let Some(buf) = owned.as_mut() {
        if buf.len().saturating_add(chunk.len()) > MAX_ITEM_BYTES {
            *oversized = true;
            *owned = None;
            return;
        }
        buf.push_str(&chunk);
    } else if let Some(prev) = single.take() {
        if prev.len().saturating_add(chunk.len()) > MAX_ITEM_BYTES {
            *oversized = true;
            return;
        }
        let mut buf = String::with_capacity(prev.len() + chunk.len());
        buf.push_str(&prev);
        buf.push_str(&chunk);
        *owned = Some(buf);
    } else if chunk.len() > MAX_ITEM_BYTES {
        *oversized = true;
    } else {
        *single = Some(chunk);
    }
}

/// Strip leading ASCII whitespace (preserving trailing whitespace) and apply GDAL's second
/// `CPLUnescapeString(..., CPLES_XML)` pass.
fn finalize_gdal_item_text(stage1: Cow<'_, str>) -> Cow<'_, str> {
    match stage1 {
        Cow::Borrowed(s) => {
            let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
            unescape_xml_once(trimmed)
        }
        Cow::Owned(s) => {
            let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.contains('&') {
                Cow::Owned(unescape_xml_once(trimmed).into_owned())
            } else if trimmed.len() == s.len() {
                Cow::Owned(s)
            } else {
                Cow::Owned(trimmed.to_owned())
            }
        }
    }
}

/// Extract dataset-scoped `<Item name="..." domain="RPC">...</Item>` entries and any
/// dataset-scoped `RPC_PIXEL_IS_AREA` flag from TIFF tag 42112 (`GDAL_METADATA`).
///
/// Band-scoped items (any `<Item>` carrying a `sample` attribute) are ignored so band-level
/// metadata cannot contaminate dataset-level RPC georeferencing.
pub(crate) fn extract_gdal_rpc_items(xml: &str) -> (Vec<(String, String)>, bool) {
    const MAX_RPC_ITEMS: usize = 64;
    let mut items = Vec::new();
    let mut pixel_is_area = false;
    for item in GdalMetadataItems::new(xml) {
        if item.sample != SampleScope::Dataset || item.oversized || item.name.is_empty() {
            continue;
        }
        let val = item.text.trim();
        if item.name.eq_ignore_ascii_case("RPC_PIXEL_IS_AREA")
            && (item.domain.is_empty() || item.domain.eq_ignore_ascii_case("RPC"))
        {
            pixel_is_area = crate::rpc::parse_bool_flag(val);
        }
        if item.domain.eq_ignore_ascii_case("RPC") && items.len() < MAX_RPC_ITEMS {
            items.push((item.name.into_owned(), val.to_owned()));
        }
    }
    (items, pixel_is_area)
}

/// Parse TIFF tag 42112 (`GDAL_METADATA`) into `bands`, charging retained allocations against
/// `budget` (`max_metadata_bytes`).
///
/// For a valid band sample, dispatch items as follows:
/// 1. Apply finite scale and offset values regardless of domain.
/// 2. Set the description regardless of domain.
/// 3. Store the last `colorinterp` role from any domain as `COLORINTERP`.
/// 4. Retain role-less default-domain metadata unless it conflicts with that override.
///    Ignore all other items.
pub(crate) fn parse_gdal_metadata(
    xml: &str,
    bands: &mut [OwnedBand],
    budget: &mut usize,
    max_limit: usize,
) -> Result<(), TiffError> {
    let mut color_slots: Vec<Option<usize>> = alloc::vec![None; bands.len()];
    for item in GdalMetadataItems::new(xml) {
        if item.oversized || item.name.is_empty() {
            continue;
        }

        // 1. Recognized band roles apply even when a non-default `domain` attribute is present.
        let is_scale = item.role.eq_ignore_ascii_case("scale");
        if is_scale || item.role.eq_ignore_ascii_case("offset") {
            if let SampleScope::Band(idx) = item.sample
                && let Some(band) = bands.get_mut(idx)
                && let Some(v) = crate::parser::parse_gdal_nodata(&item.text)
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

        // 2. Description
        if item.role.eq_ignore_ascii_case("description") {
            if let SampleScope::Band(idx) = item.sample
                && let Some(band) = bands.get_mut(idx)
            {
                charge(budget, item.text.len(), max_limit)?;
                band.description = item.text.into_owned();
            }
            continue;
        }

        let SampleScope::Band(idx) = item.sample else {
            continue;
        };
        let Some(band) = bands.get_mut(idx) else {
            continue;
        };

        // 3. The role determines the key even for a custom item name or domain.
        let is_color = item.role.eq_ignore_ascii_case("colorinterp");
        let name = if is_color {
            Cow::Borrowed("COLORINTERP")
        } else if item.role.is_empty() && item.domain.is_empty() {
            // 4. Ordinary metadata cannot shadow a role.
            if color_slots[idx].is_some() && item.name.eq_ignore_ascii_case("colorinterp") {
                continue;
            }
            item.name
        } else {
            continue;
        };

        charge(
            budget,
            core::mem::size_of::<(String, String)>() + name.len() + item.text.len(),
            max_limit,
        )?;
        if is_color {
            if let Some(slot) = color_slots[idx] {
                band.metadata[slot].1 = item.text.into_owned();
                continue;
            }
            band.metadata
                .retain(|(key, _)| !key.eq_ignore_ascii_case("colorinterp"));
            color_slots[idx] = Some(band.metadata.len());
        }
        band.metadata
            .push((name.into_owned(), item.text.into_owned()));
    }
    Ok(())
}

/// Parse a band index from the `sample` attribute of a `GDAL_METADATA` `<Item>`, skipping leading
/// ASCII whitespace and allowing an optional `+` sign and trailing non-digits (matching GDAL's
/// `atoi` while rejecting strings with no leading digits so `sample="invalid"` stays invalid).
fn parse_gdal_sample_index(s: &str) -> Option<usize> {
    let s = s.trim_ascii_start();
    let s = s.strip_prefix('+').unwrap_or(s);
    let end = s.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    s[..end].parse::<usize>().ok()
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
