//! A picture's colour description in its XML metadata (`video.md` §2.2, §2.4).
//!
//! The description rides in the metadata region of the video extension header
//! (§3.2): an `ndi_color_info` element carries `primaries`, `transfer` and `matrix`,
//! and the companion `x_idn_color` element carries the range, which the first element
//! cannot express. The first may be wrapped in an `ndi_metadata_group`; this reader
//! finds the elements whether or not it is, because it looks for the elements
//! themselves rather than assuming a document shape.
//!
//! The elements are not a control message, so they are not handled by
//! [`crate::session::xml`]: they arrive inside a kind-7 picture's extension header,
//! next to whatever else the source put there.

use avconduit_core::{
    ColorDescription, ColorMatrixKind, ColorPrimaries, ColorRange, ColorTransfer,
};

use super::names;

/// The XML metadata a source writes for a picture whose caller stated a description.
///
/// Both elements are always written in full, so that every field of the description
/// crosses the wire even when it is the documented default. The result is one XML
/// document, wrapped in the group element, and is small enough for the metadata limit
/// of §3.2.
#[must_use]
pub fn metadata(description: ColorDescription) -> String {
    format!(
        "<{group}><{info} {primaries}=\"{}\" {transfer}=\"{}\" {matrix}=\"{}\"/><{companion} {range}=\"{}\"/></{group}>",
        description.primaries.wire_name(),
        description.transfer.wire_name(),
        description.matrix.wire_name(),
        description.range.wire_name(),
        group = names::METADATA_GROUP,
        info = names::COLOR_INFO,
        primaries = names::COLOR_PRIMARIES,
        transfer = names::COLOR_TRANSFER,
        matrix = names::COLOR_MATRIX,
        companion = names::COLOR_COMPANION,
        range = names::COLOR_RANGE,
    )
}

/// The colour description a picture's metadata claims, if it claims one.
///
/// `None` means the picture carried no description, or one so malformed that no field
/// could be read; either way the caller converts with [`ColorDescription::DEFAULT`],
/// which is what §2.4 assumes when the metadata says nothing. A malformed description
/// is logged and does not fail the picture.
///
/// A field the element does not carry takes its documented default. A field whose value
/// the documents do not accept also takes that default and is logged: an unknown
/// primaries or matrix is Rec. 709, an unknown transfer function is SDR (Rec. 709), and
/// an unknown range is limited.
#[must_use]
pub fn parse(metadata: &str) -> Option<ColorDescription> {
    let info = start_tag(metadata, names::COLOR_INFO);
    let companion = start_tag(metadata, names::COLOR_COMPANION);

    if info.is_none() && metadata.contains(names::COLOR_INFO) {
        log::warn!(
            "a {} element in the picture metadata is malformed; using the documented defaults",
            names::COLOR_INFO
        );
    }

    if companion.is_none() && metadata.contains(names::COLOR_COMPANION) {
        log::warn!(
            "a {} element in the picture metadata is malformed; its range is read as limited",
            names::COLOR_COMPANION
        );
    }

    if info.is_none() && companion.is_none() {
        return None;
    }

    let mut description = ColorDescription::DEFAULT;

    if let Some(tag) = info {
        description.primaries = primaries(tag);
        description.transfer = transfer(tag);
        description.matrix = matrix(tag);
    }

    if let Some(tag) = companion {
        description.range = range(tag);
    }

    Some(description)
}

/// Reads the primaries attribute, falling back to Rec. 709 and saying so.
fn primaries(tag: &str) -> ColorPrimaries {
    match attribute(tag, names::COLOR_PRIMARIES) {
        Attribute::Value(value) => match ColorPrimaries::from_name(value) {
            Some(primaries) => primaries,
            None => {
                log::warn!(
                    "unknown primaries {value:?} in the picture metadata; using Rec. 709 as \
                     video.md §2.4 says for an unstated description"
                );

                ColorPrimaries::default()
            }
        },
        Attribute::Absent => ColorPrimaries::default(),
        Attribute::Malformed => {
            log::warn!(
                "the colour description's primaries cannot be read; using Rec. 709 as \
                 video.md §2.4 says for an unstated description"
            );

            ColorPrimaries::default()
        }
    }
}

/// Reads the transfer attribute, falling back to SDR and saying so.
fn transfer(tag: &str) -> ColorTransfer {
    match attribute(tag, names::COLOR_TRANSFER) {
        Attribute::Value(value) => match ColorTransfer::from_name(value) {
            Some(transfer) => transfer,
            None => {
                log::warn!(
                    "unknown transfer function {value:?} in the picture metadata; reading it \
                     as SDR as video.md §2.4 says"
                );

                ColorTransfer::default()
            }
        },
        Attribute::Absent => ColorTransfer::default(),
        Attribute::Malformed => {
            log::warn!(
                "the colour description's transfer function cannot be read; reading it as \
                 SDR as video.md §2.4 says"
            );

            ColorTransfer::default()
        }
    }
}

/// Reads the matrix attribute, falling back to Rec. 709 and saying so.
fn matrix(tag: &str) -> ColorMatrixKind {
    match attribute(tag, names::COLOR_MATRIX) {
        Attribute::Value(value) => match ColorMatrixKind::from_name(value) {
            Some(matrix) => matrix,
            None => {
                log::warn!(
                    "unknown matrix coefficients {value:?} in the picture metadata; using \
                     Rec. 709 as video.md §2.4 says for an unstated description"
                );

                ColorMatrixKind::default()
            }
        },
        Attribute::Absent => ColorMatrixKind::default(),
        Attribute::Malformed => {
            log::warn!(
                "the colour description's matrix coefficients cannot be read; using Rec. 709 \
                 as video.md §2.4 says for an unstated description"
            );

            ColorMatrixKind::default()
        }
    }
}

/// Reads the range attribute, falling back to limited and saying so.
fn range(tag: &str) -> ColorRange {
    match attribute(tag, names::COLOR_RANGE) {
        Attribute::Value(value) => match ColorRange::from_name(value) {
            Some(range) => range,
            None => {
                log::warn!(
                    "unknown range {value:?} in the picture metadata; reading it as limited \
                     as video.md §2.4 says"
                );

                ColorRange::default()
            }
        },
        Attribute::Absent => ColorRange::default(),
        Attribute::Malformed => {
            log::warn!(
                "the colour description's range cannot be read; reading it as limited as \
                 video.md §2.4 says"
            );

            ColorRange::default()
        }
    }
}

/// Finds the start tag of `name` anywhere in `text`, comments excluded.
///
/// The returned slice runs from the opening `<` through the closing `>`, which is all
/// the attribute reader needs; children and text are not considered. A tag that never
/// closes is not found.
fn start_tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut at = 0usize;

    while let Some(open) = text.get(at..)?.find('<') {
        let start = at + open;
        let after = start + 1;

        // A comment may contain anything, including a tag-looking string.
        if text[after..].starts_with("!--") {
            let close = text[after..].find("-->")?;

            at = after + close + 3;

            continue;
        }

        if text[after..].starts_with(name) {
            let end_of_name = after + name.len();

            let boundary = bytes.get(end_of_name);

            if boundary
                .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(*byte, b'/' | b'>'))
            {
                return tag_end(text, start);
            }
        }

        at = after;
    }

    None
}

/// The extent of the start tag that begins at `start`, through its `>`.
///
/// A `>` inside a quoted attribute value does not close the tag.
fn tag_end(text: &str, start: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut quote = None;
    let mut at = start + 1;

    while let Some(&byte) = bytes.get(at) {
        match quote {
            Some(open) => {
                if byte == open {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return text.get(start..=at),
                _ => {}
            },
        }

        at += 1;
    }

    None
}

/// What a lookup for one attribute of a start tag found.
enum Attribute<'a> {
    /// The tag carries the attribute with this value.
    Value(&'a str),

    /// The tag parsed and does not carry the attribute, which is not an error: the
    /// documents give every field a default.
    Absent,

    /// The tag is not a sequence of quoted attributes, so no field of it is readable.
    Malformed,
}

/// The value of one attribute of a start tag.
///
/// A tag that does not parse as a sequence of quoted attributes reports
/// [`Attribute::Malformed`], which the callers turn into the documented default and a
/// log line rather than a failed picture.
fn attribute<'a>(tag: &'a str, wanted: &str) -> Attribute<'a> {
    let bytes = tag.as_bytes();
    let mut at = 1usize;

    // The element name, then whitespace-separated `key="value"` pairs.
    while let Some(&byte) = bytes.get(at) {
        if byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>') {
            break;
        }

        at += 1;
    }

    loop {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }

        match bytes.get(at) {
            // The end of the tag: every attribute was read and the wanted one was not
            // among them.
            Some(&b'/') | Some(&b'>') | None => return Attribute::Absent,
            Some(_) => {}
        }

        let key_start = at;

        while let Some(&byte) = bytes.get(at) {
            if byte.is_ascii_whitespace() || byte == b'=' {
                break;
            }

            at += 1;
        }

        let Some(key) = tag.get(key_start..at) else {
            return Attribute::Malformed;
        };

        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }

        if bytes.get(at) != Some(&b'=') {
            return Attribute::Malformed;
        }

        at += 1;

        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }

        let Some(&quote) = bytes.get(at) else {
            return Attribute::Malformed;
        };

        if !matches!(quote, b'"' | b'\'') {
            return Attribute::Malformed;
        }

        at += 1;
        let value_start = at;

        while let Some(&byte) = bytes.get(at) {
            if byte == quote {
                break;
            }

            at += 1;
        }

        let Some(value) = tag.get(value_start..at) else {
            return Attribute::Malformed;
        };

        if bytes.get(at) != Some(&quote) {
            return Attribute::Malformed;
        }

        at += 1;

        if key == wanted {
            return Attribute::Value(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A description that differs from the defaults in every field.
    fn stated() -> ColorDescription {
        ColorDescription {
            primaries: ColorPrimaries::Bt2020,
            transfer: ColorTransfer::Bt2100Pq,
            matrix: ColorMatrixKind::Bt2020,
            range: ColorRange::Full,
        }
    }

    #[test]
    fn the_metadata_has_the_documented_elements_and_attributes() {
        let document = metadata(stated());

        assert_eq!(
            document,
            format!(
                "<{group}><{info} {primaries}=\"bt_2020\" {transfer}=\"bt_2100_pq\" \
                 {matrix}=\"bt_2020\"/><{companion} {range}=\"full\"/></{group}>",
                group = names::METADATA_GROUP,
                info = names::COLOR_INFO,
                primaries = names::COLOR_PRIMARIES,
                transfer = names::COLOR_TRANSFER,
                matrix = names::COLOR_MATRIX,
                companion = names::COLOR_COMPANION,
                range = names::COLOR_RANGE,
            )
        );

        // The writer always writes every field, so the defaults travel explicitly.
        assert_eq!(
            parse(&metadata(ColorDescription::DEFAULT)),
            Some(ColorDescription::DEFAULT)
        );
    }

    #[test]
    fn reads_the_description_out_of_a_wrapped_document() {
        assert_eq!(parse(&metadata(stated())), Some(stated()));
    }

    #[test]
    fn reads_a_direct_element_without_the_group() {
        let info = format!(
            "<{info} {primaries}=\"bt_601\" {transfer}=\"bt_2100_hlg\" {matrix}=\"bt_2100\"/>",
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
            transfer = names::COLOR_TRANSFER,
            matrix = names::COLOR_MATRIX,
        );
        let companion = format!(
            "<{companion} {range}=\"full\"/>",
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
        );

        assert_eq!(
            parse(&format!("<title>a picture</title>{info}{companion}")),
            Some(ColorDescription {
                primaries: ColorPrimaries::Bt601,
                transfer: ColorTransfer::Bt2100Hlg,
                matrix: ColorMatrixKind::Bt2100,
                range: ColorRange::Full,
            })
        );
    }

    #[test]
    fn reads_the_range_from_the_companion_alone() {
        let companion = format!(
            "<{companion} {range}=\"full\"/>",
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
        );

        assert_eq!(
            parse(&companion),
            Some(ColorDescription {
                range: ColorRange::Full,
                ..ColorDescription::DEFAULT
            })
        );
    }

    #[test]
    fn an_absent_description_is_none() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("<title>no colour here</title>"), None);
    }

    /// The documented fallbacks, field by field, without failing.
    #[test]
    fn an_unknown_value_falls_back_to_its_documented_default() {
        let info = format!(
            "<{info} {primaries}=\"bt_999\" {transfer}=\"bt_999\" {matrix}=\"bt_999\"/>",
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
            transfer = names::COLOR_TRANSFER,
            matrix = names::COLOR_MATRIX,
        );
        let companion = format!(
            "<{companion} {range}=\"wide\"/>",
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
        );

        assert_eq!(
            parse(&format!("{info}{companion}")),
            Some(ColorDescription::DEFAULT)
        );

        // A missing attribute is the documented default too, and is not an error.
        let bare = format!("<{info}/>", info = names::COLOR_INFO);

        assert_eq!(parse(&bare), Some(ColorDescription::DEFAULT));
    }

    /// A truncated element is reported and then read as no description at all.
    #[test]
    fn a_malformed_element_is_read_as_no_description() {
        let broken = format!(
            "<{info} {primaries}=\"bt_2020\"",
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
        );

        assert_eq!(parse(&broken), None);
    }

    /// An element whose attributes do not parse is the documented default, field by
    /// field, not a failure.
    #[test]
    fn malformed_attributes_are_read_as_their_documented_defaults() {
        let malformed = format!(
            "<{info} {primaries}=bt_2020 {matrix}=\"bt_601\"/>",
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
            matrix = names::COLOR_MATRIX,
        );

        assert_eq!(parse(&malformed), Some(ColorDescription::DEFAULT));
    }

    /// A tag-shaped string inside a comment is not a description.
    #[test]
    fn a_commented_out_element_is_ignored() {
        let commented = format!(
            "<!-- <{info} {primaries}=\"bt_2020\"/> -->",
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
        );

        assert_eq!(parse(&commented), None);
    }
}
