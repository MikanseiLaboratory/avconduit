//! The XML documents of `docs/protocol/control.md` §3.7.
//!
//! Everything here is written by the serialisation rule of §3.3: no whitespace,
//! attributes in the order given, escapes limited to `&`, `<`, `>` and `"`, a NUL
//! character dropped, and an element with neither children nor text written as
//! `<x/>`. All the elements this session sends are empty elements, so the writers
//! are a single `element` helper plus one function per document.
//!
//! [`Element`] is a deliberately small reader for the same documents: it reads the
//! root element's name and its attributes, resolves the five predefined entities
//! and numeric character references, and refuses a DTD or an external entity. It
//! does not build a tree, because no control message in this layer needs one; a
//! root with children is still accepted and its attributes are still readable,
//! which is what a multicast announcement needs.

use avconduit_core::{ConduitError, StreamQuality};

use super::carrier::TransportOffer;
use crate::wire::names;

/// The advertised text kind, `3`, as a decimal string (§3.7).
const TEXT_KIND: &str = "3";

/// The advertised video kind, `7`, as a decimal string (§3.7).
const VIDEO_KIND: &str = "7";

/// The advertised audio kind, `5`, as a decimal string (§3.7).
const AUDIO_KIND: &str = "5";

/// The SDK version advertised in the version element (§5.4).
const SDK_VERSION: &str = "6.3.2.0";

/// The platform string advertised in the version element (§5.4).
const PLATFORM: &str = "OPENSRC";

/// The stream quality a receiver may ask for (§3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Quality {
    /// The full-resolution stream.
    High,
    /// The proxy stream.
    Low,
}

impl Quality {
    /// The attribute value on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => names::QUALITY_HIGH,
            Self::Low => names::QUALITY_LOW,
        }
    }

    /// The request form of one of the streams a source can encode.
    pub const fn from_stream(quality: StreamQuality) -> Self {
        match quality {
            StreamQuality::Full => Self::High,
            StreamQuality::Reduced => Self::Low,
        }
    }
}

/// The version advertisement sent by both sides immediately (§3.7, §5.4).
#[must_use]
pub fn version() -> String {
    element(
        names::VERSION,
        &[
            (names::TEXT, TEXT_KIND),
            (names::VIDEO, VIDEO_KIND),
            (names::AUDIO, AUDIO_KIND),
            (names::SDK, SDK_VERSION),
            (names::PLATFORM, PLATFORM),
        ],
    )
}

/// The identity of one side (§3.7).
#[must_use]
pub fn identify(name: &str) -> String {
    element(names::IDENTIFY, &[(names::NAME, name)])
}

/// The source-to-receiver remote-input element naming the source's own endpoint
/// (`kvm.md` §1.2).
#[must_use]
pub fn remote_input_source(address: &str) -> String {
    element(names::KVM, &[(names::KVM_SOURCE, address)])
}

/// The receiver-to-source remote-input element naming the receiver's own endpoint
/// (`kvm.md` §1.2).
#[must_use]
pub fn remote_input_receiver(address: &str) -> String {
    element(names::KVM, &[(names::KVM_RECEIVER, address)])
}

/// The stream quality request a receiver sends to a source (§3.7).
///
/// `quality_timestamp` is always written as `0`; §3.7 and open question 7 record
/// that its intended unit is not stated by the source.
#[must_use]
pub fn video(quality: Quality) -> String {
    element(
        names::VIDEO_REQUEST,
        &[
            (names::QUALITY, quality.as_str()),
            (names::QUALITY_TIMESTAMP, "0"),
        ],
    )
}

/// The keyframe request a receiver sends to a source (§3.7).
///
/// It is the quality request element with `request_keyframe` and no `quality`
/// attribute. The encoder this layer ships is intra-only (`video.md` §2.1), so every
/// picture already is one and the request asks for no extra work.
#[must_use]
pub fn keyframe() -> String {
    element(names::VIDEO_REQUEST, &[(names::REQUEST_KEYFRAME, "true")])
}

/// Which media a receiver wants, with no transport attributes (§3.7).
///
/// Sending no transport attribute is what selects the inline carrier, which is the
/// only carrier this session layer implements (`transport.md` §2.2).
///
/// The two picture-format flags are not optional in practice: a source that does
/// not see them answers in an older picture form this decoder does not read. They
/// are the whole difference between "a session opened" and "pictures arrive".
#[must_use]
pub fn enabled_streams(video: bool, audio: bool, text: bool) -> String {
    enabled_streams_with_offer(video, audio, text, &TransportOffer::default())
}

/// Which media a receiver wants, with the transport attributes it offers.
///
/// The attributes are the offer the source selects a carrier from (`transport.md`
/// §2.2). An empty offer writes exactly the inline-only element.
#[must_use]
pub(crate) fn enabled_streams_with_offer(
    video: bool,
    audio: bool,
    text: bool,
    offer: &TransportOffer,
) -> String {
    let mut attributes: Vec<(&str, String)> = vec![
        (names::VIDEO, bool_value(video).to_owned()),
        (names::AUDIO, bool_value(audio).to_owned()),
        (names::TEXT, bool_value(text).to_owned()),
        (names::SKIP_BLOCK, "true".to_owned()),
        (names::SHORT_DC, "true".to_owned()),
    ];

    if offer.multicast {
        attributes.push((names::VIDEO_MULTICAST, "true".to_owned()));
        attributes.push((names::AUDIO_MULTICAST, "true".to_owned()));
    }

    if let Some(((video_port, video_id), (audio_port, audio_id))) = offer.udp {
        attributes.push((names::VIDEO_UNICAST_PORT, video_port.to_string()));
        attributes.push((names::VIDEO_UNICAST_ID, video_id.to_string()));
        attributes.push((names::AUDIO_UNICAST_PORT, audio_port.to_string()));
        attributes.push((names::AUDIO_UNICAST_ID, audio_id.to_string()));
    }

    if let Some((video_port, audio_port)) = offer.tcp {
        attributes.push((names::VIDEO_TCP_PORT, video_port.to_string()));
        attributes.push((names::AUDIO_TCP_PORT, audio_port.to_string()));
    }

    if let Some((port, video_id, audio_id)) = offer.quic {
        attributes.push((names::VIDEO_QUIC_PORT, port.to_string()));
        attributes.push((names::VIDEO_QUIC_ID, video_id.to_string()));
        attributes.push((names::AUDIO_QUIC_PORT, port.to_string()));
        attributes.push((names::AUDIO_QUIC_ID, audio_id.to_string()));
    }

    let references: Vec<(&str, &str)> = attributes
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();

    element(names::ENABLED_STREAMS, &references)
}

/// The message with which a routing source sends a receiver to the real source
/// (`control.md` §3.7).
///
/// It is carried as a kind-3 frame and names the target's socket address in the `ip`
/// attribute. When the router knows the target's display name, that goes in the
/// `name` attribute next to it; attribute order is not significant on receipt.
#[must_use]
pub fn routing(ip: &str, name: Option<&str>) -> String {
    match name {
        Some(name) => element(names::ROUTING, &[(names::IP, ip), (names::NAME, name)]),
        None => element(names::ROUTING, &[(names::IP, ip)]),
    }
}

/// The capabilities a source advertises, one attribute per capability (`control.md`
/// §3.7).
#[must_use]
pub fn capabilities(pairs: &[(&str, &str)]) -> String {
    element(names::CAPABILITIES, pairs)
}

/// Tally, receiver to source (§3.7).
#[must_use]
pub fn tally(on_program: bool, on_preview: bool) -> String {
    element(
        names::TALLY,
        &[
            (names::ON_PROGRAM, bool_value(on_program)),
            (names::ON_PREVIEW, bool_value(on_preview)),
        ],
    )
}

/// Tally echo, source to every receiver, carried as a kind-3 frame (§3.7).
#[must_use]
pub fn tally_echo(on_program: bool, on_preview: bool) -> String {
    element(
        names::TALLY_ECHO,
        &[
            (names::ON_PROGRAM, bool_value(on_program)),
            (names::ON_PREVIEW, bool_value(on_preview)),
        ],
    )
}

/// The lowercase `true`/`false` the protocol writes for booleans (§3.7).
const fn bool_value(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// Serialises one empty element by the rule of §3.3.
fn element(name: &str, attributes: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(32 + name.len());

    out.push('<');
    out.push_str(name);

    for (key, value) in attributes {
        out.push(' ');
        out.push_str(key);
        out.push_str("=\"");
        escape_into(&mut out, value);
        out.push('"');
    }

    out.push_str("/>");
    out
}

/// Appends `value` with only the four escapes of §3.3 and NUL dropped.
fn escape_into(out: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\0' => {}
            other => out.push(other),
        }
    }
}

/// One parsed XML element: its root name and attributes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Element {
    /// The root element's name.
    name: String,

    /// The root element's attributes, in document order.
    attributes: Vec<(String, String)>,
}

impl Element {
    /// Parses the root element of one XML document.
    ///
    /// A leading XML declaration, comments and whitespace are skipped. The root's
    /// children, text and any trailing markup are ignored, so this handles both the
    /// empty elements of §3.7 and a document such as the multicast announcement
    /// whose interesting data is in child elements.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the document is not UTF-8, has no root
    /// element, has a malformed start tag, uses an unknown entity or a character
    /// reference that is not a Unicode scalar value, or declares a document type.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConduitError> {
        let text = core::str::from_utf8(bytes)
            .map_err(|_| ConduitError::Invalid("XML document is not UTF-8 (control.md §3.3)"))?;
        let mut cursor = 0usize;

        skip_whitespace(text, &mut cursor);
        skip_prologue(text, &mut cursor)?;

        if text.as_bytes().get(cursor) != Some(&b'<') {
            return Err(ConduitError::Invalid(
                "XML document has no root element (control.md §3.3)",
            ));
        }

        cursor += 1;

        if matches!(text.as_bytes().get(cursor), Some(b'!') | Some(b'?')) {
            return Err(ConduitError::Invalid(
                "XML document type declarations are refused (control.md §3.3)",
            ));
        }

        let name_start = cursor;

        while let Some(&byte) = text.as_bytes().get(cursor) {
            if byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>' | b'=') {
                break;
            }

            cursor += 1;
        }

        if cursor == name_start {
            return Err(ConduitError::Invalid(
                "XML element has no name (control.md §3.3)",
            ));
        }

        let name = text[name_start..cursor].to_owned();
        let mut attributes = Vec::new();

        loop {
            skip_whitespace(text, &mut cursor);

            if text[cursor..].starts_with("/>") {
                break;
            }

            if text[cursor..].starts_with('>') {
                // The rest of the document (children, text, the closing tag) is not
                // needed to interpret any control message in this layer.
                break;
            }

            let key = read_attribute_name(text, &mut cursor)?;
            skip_whitespace(text, &mut cursor);

            if text.as_bytes().get(cursor) != Some(&b'=') {
                return Err(ConduitError::Invalid(
                    "XML attribute has no value (control.md §3.3)",
                ));
            }

            cursor += 1;
            skip_whitespace(text, &mut cursor);

            let quote = match text.as_bytes().get(cursor) {
                Some(&quote @ (b'"' | b'\'')) => quote,
                _ => {
                    return Err(ConduitError::Invalid(
                        "XML attribute value is not quoted (control.md §3.3)",
                    ));
                }
            };

            cursor += 1;
            let value_start = cursor;

            while let Some(&byte) = text.as_bytes().get(cursor) {
                if byte == quote {
                    break;
                }

                cursor += 1;
            }

            if text.as_bytes().get(cursor) != Some(&quote) {
                return Err(ConduitError::Invalid(
                    "XML attribute value is not terminated (control.md §3.3)",
                ));
            }

            let raw = &text[value_start..cursor];
            cursor += 1;
            attributes.push((key, unescape(raw)?));
        }

        Ok(Self { name, attributes })
    }

    /// The root element's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Every attribute of the root, in the order it was written.
    pub fn attributes(&self) -> &[(String, String)] {
        &self.attributes
    }

    /// The value of an attribute, if the root has it.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The value of a `true`/`false` attribute, if present and well formed.
    ///
    /// Values other than the two lowercase words are reported as `None` rather than
    /// guessed at (§3.7 writes booleans in lowercase).
    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.attribute(name)? {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

/// Advances past whitespace before the root element.
fn skip_whitespace(text: &str, cursor: &mut usize) {
    while let Some(byte) = text.as_bytes().get(*cursor) {
        if !byte.is_ascii_whitespace() {
            break;
        }

        *cursor += 1;
    }
}

/// Skips an XML declaration or a comment before the root element.
fn skip_prologue(text: &str, cursor: &mut usize) -> Result<(), ConduitError> {
    loop {
        if text[*cursor..].starts_with("<?") {
            let end = text[*cursor..].find("?>").ok_or(ConduitError::Invalid(
                "XML declaration is not terminated (control.md §3.3)",
            ))?;

            *cursor += end + 2;
            skip_whitespace(text, cursor);
        } else if text[*cursor..].starts_with("<!--") {
            let end = text[*cursor..].find("-->").ok_or(ConduitError::Invalid(
                "XML comment is not terminated (control.md §3.3)",
            ))?;

            *cursor += end + 3;
            skip_whitespace(text, cursor);
        } else if text[*cursor..].starts_with("<!") {
            return Err(ConduitError::Invalid(
                "XML document type declarations are refused (control.md §3.3)",
            ));
        } else {
            return Ok(());
        }
    }
}

/// Reads one attribute name, which stops at whitespace, `=`, `/` or `>`.
fn read_attribute_name(text: &str, cursor: &mut usize) -> Result<String, ConduitError> {
    let start = *cursor;

    while let Some(&byte) = text.as_bytes().get(*cursor) {
        if byte.is_ascii_whitespace() || matches!(byte, b'=' | b'/' | b'>') {
            break;
        }

        *cursor += 1;
    }

    if *cursor == start {
        return Err(ConduitError::Invalid(
            "XML attribute has no name (control.md §3.3)",
        ));
    }

    Ok(text[start..*cursor].to_owned())
}

/// Resolves the five predefined entities and numeric character references (§3.3).
fn unescape(raw: &str) -> Result<String, ConduitError> {
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0usize;

    while cursor < raw.len() {
        let Some(character) = raw[cursor..].chars().next() else {
            break;
        };

        if character != '&' {
            out.push(character);
            cursor += character.len_utf8();
            continue;
        }

        let rest = &raw[cursor + 1..];
        let end = rest.find(';').ok_or(ConduitError::Invalid(
            "XML entity is not terminated (control.md §3.3)",
        ))?;
        let entity = &rest[..end];

        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => out.push(decode_character_reference(entity)?),
        }

        cursor += end + 2;
    }

    Ok(out)
}

/// Resolves `#123` or `#x7B` to the character it names.
fn decode_character_reference(entity: &str) -> Result<char, ConduitError> {
    let digits = entity.strip_prefix('#').ok_or(ConduitError::Invalid(
        "XML entity is not one of the predefined five (control.md §3.3)",
    ))?;

    let code = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16)
    } else {
        digits.parse::<u32>()
    }
    .map_err(|_| ConduitError::Invalid("XML character reference is malformed (control.md §3.3)"))?;

    char::from_u32(code).ok_or(ConduitError::Invalid(
        "XML character reference is not a Unicode scalar value (control.md §3.3)",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the documented bytes of one empty element, so that an expectation
    /// spells the protocol's names through the constants rather than repeating them.
    fn documented_bytes(name: &str, attributes: &[(&str, &str)]) -> String {
        let mut out = format!("<{name}");

        for (key, value) in attributes {
            out.push_str(&format!(" {key}=\"{value}\""));
        }

        out.push_str("/>");
        out
    }

    #[test]
    fn version_has_the_documented_bytes() {
        assert_eq!(
            version(),
            documented_bytes(
                names::VERSION,
                &[
                    (names::TEXT, TEXT_KIND),
                    (names::VIDEO, VIDEO_KIND),
                    (names::AUDIO, AUDIO_KIND),
                    (names::SDK, SDK_VERSION),
                    (names::PLATFORM, PLATFORM),
                ]
            )
        );
    }

    #[test]
    fn identify_has_the_documented_bytes() {
        assert_eq!(
            identify("SND (LAB)"),
            documented_bytes(names::IDENTIFY, &[(names::NAME, "SND (LAB)")])
        );
    }

    #[test]
    fn the_remote_input_elements_have_the_documented_bytes() {
        assert_eq!(
            remote_input_source("192.0.2.10:5960"),
            documented_bytes(names::KVM, &[(names::KVM_SOURCE, "192.0.2.10:5960")])
        );
        assert_eq!(
            remote_input_receiver("192.0.2.11:5961"),
            documented_bytes(names::KVM, &[(names::KVM_RECEIVER, "192.0.2.11:5961")])
        );
    }

    #[test]
    fn video_has_the_documented_bytes() {
        assert_eq!(
            video(Quality::High),
            documented_bytes(
                names::VIDEO_REQUEST,
                &[(names::QUALITY, "high"), (names::QUALITY_TIMESTAMP, "0")]
            )
        );
        assert_eq!(
            video(Quality::Low),
            documented_bytes(
                names::VIDEO_REQUEST,
                &[(names::QUALITY, "low"), (names::QUALITY_TIMESTAMP, "0")]
            )
        );
    }

    #[test]
    fn a_keyframe_request_has_the_documented_bytes() {
        assert_eq!(
            keyframe(),
            documented_bytes(names::VIDEO_REQUEST, &[(names::REQUEST_KEYFRAME, "true")])
        );
    }

    #[test]
    fn enabled_streams_has_the_documented_bytes() {
        assert_eq!(
            enabled_streams(true, true, true),
            documented_bytes(
                names::ENABLED_STREAMS,
                &[
                    (names::VIDEO, "true"),
                    (names::AUDIO, "true"),
                    (names::TEXT, "true"),
                    (names::SKIP_BLOCK, "true"),
                    (names::SHORT_DC, "true"),
                ]
            )
        );
        assert_eq!(
            enabled_streams(false, true, true),
            documented_bytes(
                names::ENABLED_STREAMS,
                &[
                    (names::VIDEO, "false"),
                    (names::AUDIO, "true"),
                    (names::TEXT, "true"),
                    (names::SKIP_BLOCK, "true"),
                    (names::SHORT_DC, "true"),
                ]
            )
        );
    }

    #[test]
    fn enabled_streams_with_an_offer_carries_every_transport_attribute() {
        let offer = TransportOffer {
            quic: Some((5990, 7, 8)),
            udp: Some(((6100, 9), (6101, 10))),
            tcp: Some((6000, 6001)),
            multicast: true,
        };

        assert_eq!(
            enabled_streams_with_offer(true, true, true, &offer),
            documented_bytes(
                names::ENABLED_STREAMS,
                &[
                    (names::VIDEO, "true"),
                    (names::AUDIO, "true"),
                    (names::TEXT, "true"),
                    (names::SKIP_BLOCK, "true"),
                    (names::SHORT_DC, "true"),
                    (names::VIDEO_MULTICAST, "true"),
                    (names::AUDIO_MULTICAST, "true"),
                    (names::VIDEO_UNICAST_PORT, "6100"),
                    (names::VIDEO_UNICAST_ID, "9"),
                    (names::AUDIO_UNICAST_PORT, "6101"),
                    (names::AUDIO_UNICAST_ID, "10"),
                    (names::VIDEO_TCP_PORT, "6000"),
                    (names::AUDIO_TCP_PORT, "6001"),
                    (names::VIDEO_QUIC_PORT, "5990"),
                    (names::VIDEO_QUIC_ID, "7"),
                    (names::AUDIO_QUIC_PORT, "5990"),
                    (names::AUDIO_QUIC_ID, "8"),
                ]
            )
        );
    }

    #[test]
    fn a_routing_redirect_has_the_documented_bytes() {
        assert_eq!(
            routing("1.2.3.4:5961", Some("OTHER (source)")),
            documented_bytes(
                names::ROUTING,
                &[(names::IP, "1.2.3.4:5961"), (names::NAME, "OTHER (source)"),]
            )
        );
        assert_eq!(
            routing("192.0.2.1:5961", None),
            documented_bytes(names::ROUTING, &[(names::IP, "192.0.2.1:5961")])
        );
    }

    #[test]
    fn tally_has_the_documented_bytes() {
        assert_eq!(
            tally(false, false),
            documented_bytes(
                names::TALLY,
                &[(names::ON_PROGRAM, "false"), (names::ON_PREVIEW, "false")]
            )
        );
        assert_eq!(
            tally_echo(true, false),
            documented_bytes(
                names::TALLY_ECHO,
                &[(names::ON_PROGRAM, "true"), (names::ON_PREVIEW, "false")]
            )
        );
    }

    #[test]
    fn escaping_is_limited_to_the_four_entities_and_drops_nul() {
        assert_eq!(
            identify("A & B <C> \"D\"\0"),
            documented_bytes(
                names::IDENTIFY,
                &[(names::NAME, "A &amp; B &lt;C&gt; &quot;D&quot;")]
            )
        );
    }

    #[test]
    fn reads_every_written_element_back() {
        let documents = [
            version(),
            identify("HOST (receiver)"),
            remote_input_source("192.0.2.10:5960"),
            remote_input_receiver("192.0.2.11:5961"),
            video(Quality::High),
            keyframe(),
            enabled_streams(true, false, true),
            tally(true, false),
            tally_echo(false, true),
            routing("192.0.2.1:5961", Some("OTHER (source)")),
        ];

        for document in documents {
            let element = Element::parse(document.as_bytes()).expect("parse");

            assert_eq!(
                document,
                format!("<{}{}/>", element.name(), attributes(&element))
            );
        }
    }

    /// Rebuilds the attribute list of a parsed element, for the round-trip above.
    fn attributes(element: &Element) -> String {
        let mut out = String::new();

        for (key, value) in &element.attributes {
            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            out.push_str(value);
            out.push('"');
        }

        out
    }

    #[test]
    fn resolves_entities_and_character_references() {
        let element =
            Element::parse(b"<x a=\"&amp;&lt;&gt;&quot;&apos;&#65;&#x42;\"/>").expect("parse");

        assert_eq!(element.attribute("a"), Some("&<>\"'AB"));
    }

    #[test]
    fn accepts_a_declaration_comments_and_children() {
        // A multicast announcement: a root with the encryption marker and one child
        // stream element, which the reader must accept even though it ignores children.
        let document = format!(
            "<?xml version=\"1.0\"?>\n<!-- a comment -->\n\
             <{announcement} {encrypted}=\"1\">\
             <{stream} {kind}=\"{audio}\" {address}=\"239.255.1.2:29252\" {id}=\"3\"/>\
             </{announcement}>",
            announcement = names::MULTICAST_ANNOUNCEMENT,
            encrypted = names::MULTICAST_ENCRYPTED,
            stream = names::STREAM,
            kind = names::TYPE,
            audio = names::STREAM_TYPE_AUDIO,
            address = names::ADDRESS,
            id = names::ID,
        );

        let element = Element::parse(document.as_bytes()).expect("parse");

        assert_eq!(element.name(), names::MULTICAST_ANNOUNCEMENT);
        assert_eq!(element.flag(names::MULTICAST_ENCRYPTED), None);
        assert_eq!(element.attribute(names::MULTICAST_ENCRYPTED), Some("1"));
    }

    #[test]
    fn flags_are_strict_and_attributes_are_ordered() {
        let element = Element::parse(b"<z a=\"true\" b=\"false\" c=\"TRUE\"/>").expect("parse");

        assert_eq!(element.flag("a"), Some(true));
        assert_eq!(element.flag("b"), Some(false));
        assert_eq!(element.flag("c"), None);
        assert_eq!(element.flag("missing"), None);
    }

    #[test]
    fn rejects_malformed_documents() {
        for document in [
            &b""[..],
            b"no root",
            b"<x a=/>",
            b"<x a>",
            b"<x a=\"unterminated/>",
            b"<!DOCTYPE x><x/>",
            b"<x a=\"&bogus;\"/>",
            b"<x a=\"&#x110000;\"/>",
            b"<x a=\"&no-semicolon\"/>",
        ] {
            assert!(
                Element::parse(document).is_err(),
                "{} must be rejected",
                String::from_utf8_lossy(document)
            );
        }
    }
}
