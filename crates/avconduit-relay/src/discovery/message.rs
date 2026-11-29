//! The documents the discovery server exchanges (`discovery.md` §3.8 to §3.11).
//!
//! A message is one XML document followed by a single NUL byte, and nothing else
//! delimits it (§3.8). This module writes the four documents the protocol defines —
//! the query, the registration, the full list and the two change wrappers — and
//! reads back the elements the server needs: the role-selecting first element of
//! §3.9, the registration of §3.10 and the entries of a list (§3.11).
//!
//! The reader is a fragment parser, not a general XML implementation: it accepts a
//! sequence of sibling elements, resolves the five predefined entities and numeric
//! character references, ignores whitespace between elements, skips an XML
//! declaration and comments, and refuses a document type declaration. That is
//! exactly the surface §3.9 dispatches on; anything else is a protocol error and
//! ends the connection rather than being guessed at.

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, TcpStream};

use avconduit_core::ConduitError;

use crate::wire::names;

/// The largest message this layer accepts or produces, in bytes (`discovery.md`
/// §3.8, §5.1).
///
/// The bound is on the XML document alone; the NUL that ends it is not counted.
/// §5.4 also caps the *first* message of a connection at 64 KiB, which this
/// implementation does not apply separately: one bound is easier to hold and the
/// 4 MiB framing limit is the one that protects the process.
pub(crate) const MAX_MESSAGE: usize = 4 << 20;

/// The bytes of a document read from a socket, without its NUL terminator.
pub(crate) type Message = Vec<u8>;

/// What one read attempt produced (§3.8).
pub(crate) enum Progress {
    /// One complete message, its terminator already removed.
    Message(Message),

    /// Nothing complete arrived before the socket timeout.
    ///
    /// Partial bytes stay in the caller's buffer, so the next attempt continues the
    /// same message instead of starting in the middle of the next one.
    Idle,

    /// The peer closed the connection.
    End,
}

/// One source as a discovery server holds or lists it (§3.10, §3.11).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceEntry {
    /// The full source name, `HOST (source name)` (§2.3).
    name: String,

    /// The hint text, empty or an extension-token string (§3.10).
    metadata: String,

    /// The address a peer can reach the source on; a server always writes the
    /// address it saw the registration from (§3.10).
    address: IpAddr,

    /// The source's control port.
    port: u16,

    /// The group names the source belongs to, possibly none.
    groups: Vec<String>,
}

impl SourceEntry {
    /// Builds one entry.
    pub(crate) fn new(
        name: String,
        metadata: String,
        address: IpAddr,
        port: u16,
        groups: Vec<String>,
    ) -> Self {
        Self {
            name,
            metadata,
            address,
            port,
            groups,
        }
    }

    /// The full source name, `HOST (source name)`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The hint text the source registered with.
    pub fn metadata(&self) -> &str {
        &self.metadata
    }

    /// The address a finder should dial, as the server saw the registration.
    pub fn address(&self) -> IpAddr {
        self.address
    }

    /// The source's control port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The group names the source belongs to.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }
}

// ------------------------------------------------------------------- writing

/// The finder's subscription and re-query document (§3.9, §3.11).
///
/// §3.11 compares a re-query against exactly these bytes, so the element is written
/// with no whitespace and no attributes.
pub(crate) fn query() -> String {
    format!("<{}/>", names::QUERY)
}

/// The registration document a source sends once (§3.10).
///
/// The address is written as `0.0.0.0` because the server overwrites it with the
/// address it saw the connection from.
pub(crate) fn registration(entry: &SourceEntry) -> String {
    source(entry, IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

/// One `<source>` element, with `address` chosen by the caller (§3.10).
pub(crate) fn source(entry: &SourceEntry, address: IpAddr) -> String {
    let mut out = String::with_capacity(64 + entry.name.len() + entry.metadata.len());

    out.push('<');
    out.push_str(names::SOURCE);
    out.push('>');

    element_text(&mut out, names::SOURCE_NAME, entry.name());
    element_text(&mut out, names::SOURCE_METADATA, &entry.metadata);
    element_text(&mut out, names::SOURCE_ADDRESS, &address.to_string());
    element_text(&mut out, names::SOURCE_PORT, &entry.port.to_string());

    out.push('<');
    out.push_str(names::GROUPS);

    if entry.groups.is_empty() {
        // A source with no groups, written the way the protocol writes an empty
        // element (§3.13 writes `<metadata/>` for the same case).
        out.push_str("/>");
    } else {
        out.push('>');

        for group in &entry.groups {
            element_text(&mut out, names::GROUP, group);
        }

        out.push_str("</");
        out.push_str(names::GROUPS);
        out.push('>');
    }

    out.push_str("</");
    out.push_str(names::SOURCE);
    out.push('>');

    out
}

/// The whole list a finder is sent first, with each entry's shown address chosen by
/// `shown` (§3.11 and the rewrite rule of §3.10).
pub(crate) fn sources(entries: &[SourceEntry], shown: impl Fn(&SourceEntry) -> IpAddr) -> String {
    let mut out = String::from("<");

    out.push_str(names::SOURCES);
    out.push('>');

    for entry in entries {
        out.push_str(&source(entry, shown(entry)));
    }

    out.push_str("</");
    out.push_str(names::SOURCES);
    out.push('>');

    out
}

/// The wrapper for a registration that appeared (§3.11).
pub(crate) fn add_source(entry: &SourceEntry, address: IpAddr) -> String {
    wrap(names::ADD_SOURCE, &source(entry, address))
}

/// The wrapper for a registration whose connection closed (§3.11).
pub(crate) fn remove_source(entry: &SourceEntry, address: IpAddr) -> String {
    wrap(names::REMOVE_SOURCE, &source(entry, address))
}

/// Wraps one document in a root element.
fn wrap(root: &str, body: &str) -> String {
    format!("<{root}>{body}</{root}>")
}

/// Appends one element holding `text`, self-closing when the text is empty.
fn element_text(out: &mut String, name: &str, text: &str) {
    out.push('<');
    out.push_str(name);

    if text.is_empty() {
        out.push_str("/>");

        return;
    }

    out.push('>');
    escape_into(out, text);
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// Appends `value` with the four escapes `control.md` §3.3 fixes and NUL dropped.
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

// ------------------------------------------------------------------- reading

/// Reads as much of one message as the socket has right now (§3.8).
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the document in `pending` grows past
/// [`MAX_MESSAGE`] without a terminator, and [`ConduitError::Io`] for any socket
/// error other than a timeout or an interruption.
pub(crate) fn poll(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
) -> Result<Progress, ConduitError> {
    let mut chunk = [0u8; 8192];

    loop {
        if let Some(end) = pending.iter().position(|byte| *byte == 0) {
            let message = pending[..end].to_vec();
            pending.drain(..=end);

            return Ok(Progress::Message(message));
        }

        if pending.len() > MAX_MESSAGE {
            return Err(ConduitError::Invalid(
                "a discovery message exceeds 4 MiB (discovery.md §3.8)",
            ));
        }

        match stream.read(&mut chunk) {
            Ok(0) => return Ok(Progress::End),
            Ok(read) => pending.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(Progress::Idle);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ConduitError::Io(error)),
        }
    }
}

/// One element of a discovery document (§3.10, §3.11).
#[derive(Debug, Default)]
pub(crate) struct Node {
    /// The element's name.
    name: String,

    /// The character data directly inside it, entities resolved.
    text: String,

    /// Its child elements, in document order.
    children: Vec<Node>,
}

impl Node {
    /// The element's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The element's child elements.
    pub(crate) fn children(&self) -> &[Node] {
        &self.children
    }
}

/// The deepest element nesting the reader accepts.
///
/// The documents of §3.10 and §3.11 nest four deep at most; the limit exists so that
/// a hostile 4 MiB document cannot exhaust the stack by nesting on and on.
const MAX_DEPTH: usize = 16;

/// Parses a message as the sequence of sibling elements §3.9 dispatches on.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the bytes are not UTF-8, contain no
/// element, declare a document type, nest deeper than [`MAX_DEPTH`], or are malformed
/// XML.
pub(crate) fn parse_fragment(bytes: &[u8]) -> Result<Vec<Node>, ConduitError> {
    let text = core::str::from_utf8(bytes)
        .map_err(|_| invalid("a discovery message is not UTF-8 (discovery.md §3.8)"))?;
    let mut parser = Parser { text, at: 0 };
    let mut nodes = Vec::new();

    loop {
        parser.skip_misc()?;

        if parser.at >= text.len() {
            break;
        }

        nodes.push(parser.element(0)?);
    }

    if nodes.is_empty() {
        return Err(invalid(
            "a discovery message holds no XML document (discovery.md §3.8)",
        ));
    }

    Ok(nodes)
}

/// Builds a registration from its `<source>` element, using `peer` as the address
/// (§3.10).
///
/// The address the client wrote is discarded: §3.10 has the server overwrite it with
/// the address it saw the connection from, and a client that fills in a real address
/// of its own choosing would otherwise be believed.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the element has no name, no usable port, or
/// is not a `<source>` element.
pub(crate) fn registration_entry(node: &Node, peer: IpAddr) -> Result<SourceEntry, ConduitError> {
    let (name, metadata, port, groups) = fields(node)?;

    Ok(SourceEntry::new(name, metadata, peer, port, groups))
}

/// Builds one entry of a `<sources>` list from its `<source>` element (§3.11).
///
/// # Errors
///
/// The same errors as [`registration_entry`], plus a missing or unreadable address
/// element.
pub(crate) fn listed_entry(node: &Node) -> Result<SourceEntry, ConduitError> {
    if node.name != names::SOURCE {
        return Err(invalid("a list entry is not a source (discovery.md §3.11)"));
    }

    let (name, metadata, port, groups) = fields(node)?;
    let address = child_text(node, names::SOURCE_ADDRESS)
        .unwrap_or("")
        .trim()
        .parse::<IpAddr>()
        .map_err(|_| invalid("a listed source has no address (discovery.md §3.11)"))?;

    Ok(SourceEntry::new(name, metadata, address, port, groups))
}

/// Reads the fields every `<source>` element carries (§3.10).
fn fields(node: &Node) -> Result<(String, String, u16, Vec<String>), ConduitError> {
    if node.name != names::SOURCE {
        return Err(invalid(
            "a registration is not a source (discovery.md §3.9)",
        ));
    }

    let name = child_text(node, names::SOURCE_NAME)
        .unwrap_or("")
        .to_owned();

    if name.is_empty() {
        return Err(invalid(
            "a source registration has no name (discovery.md §3.10)",
        ));
    }

    let port = child_text(node, names::SOURCE_PORT)
        .unwrap_or("")
        .trim()
        .parse::<u16>()
        .map_err(|_| invalid("a source registration has no port (discovery.md §3.10)"))?;

    if port == 0 {
        return Err(invalid(
            "a source registration names port 0 (discovery.md §3.10)",
        ));
    }

    let metadata = child_text(node, names::SOURCE_METADATA)
        .unwrap_or("")
        .to_owned();
    let groups = node
        .children
        .iter()
        .find(|child| child.name == names::GROUPS)
        .map(|groups| {
            groups
                .children
                .iter()
                .filter(|child| child.name == names::GROUP)
                .map(|child| child.text.trim().to_owned())
                .filter(|group| !group.is_empty())
                .collect()
        })
        .unwrap_or_default();

    Ok((name, metadata, port, groups))
}

/// The text of the first child element with this name.
fn child_text<'a>(node: &'a Node, name: &str) -> Option<&'a str> {
    node.children
        .iter()
        .find(|child| child.name == name)
        .map(|child| child.text.as_str())
}

/// A hand-written reader for the tiny XML vocabulary of §3.8 to §3.11.
struct Parser<'a> {
    /// The document.
    text: &'a str,

    /// The offset of the next byte to read; always a character boundary.
    at: usize,
}

impl Parser<'_> {
    /// Parses one element at `depth` (0 at the top level), starting at `<`.
    fn element(&mut self, depth: usize) -> Result<Node, ConduitError> {
        if depth > MAX_DEPTH {
            return Err(invalid(
                "an XML document nests deeper than this layer accepts (discovery.md §3.8)",
            ));
        }

        self.expect('<')?;

        let name = self.read_name()?;
        let empty = self.read_attributes()?;

        if empty {
            return Ok(Node {
                name,
                ..Node::default()
            });
        }

        let mut node = Node {
            name,
            ..Node::default()
        };

        loop {
            self.read_text(&mut node.text)?;

            if self.at >= self.text.len() {
                return Err(invalid("an XML element is not closed (discovery.md §3.8)"));
            }

            let rest = &self.text[self.at..];

            if rest.starts_with("</") {
                self.at += 2;

                let closing = self.read_name()?;

                self.skip_whitespace();
                self.expect('>')?;

                if closing != node.name {
                    return Err(invalid(
                        "an XML element is closed by another name (discovery.md §3.8)",
                    ));
                }

                return Ok(node);
            }

            if rest.starts_with("<!--") {
                let end = rest.find("-->").ok_or_else(|| {
                    invalid("an XML comment is not terminated (discovery.md §3.8)")
                })?;

                self.at += end + 3;

                continue;
            }

            if rest.starts_with("<?") {
                let end = rest.find("?>").ok_or_else(|| {
                    invalid("an XML declaration is not terminated (discovery.md §3.8)")
                })?;

                self.at += end + 2;

                continue;
            }

            if rest.starts_with("<!") {
                return Err(invalid(
                    "document type declarations are refused (discovery.md §3.8)",
                ));
            }

            node.children.push(self.element(depth + 1)?);
        }
    }

    /// Skips whitespace, an XML declaration and comments before an element.
    fn skip_misc(&mut self) -> Result<(), ConduitError> {
        loop {
            self.skip_whitespace();

            let rest = &self.text[self.at..];

            if rest.starts_with("<?") {
                let end = rest.find("?>").ok_or_else(|| {
                    invalid("an XML declaration is not terminated (discovery.md §3.8)")
                })?;

                self.at += end + 2;
            } else if rest.starts_with("<!--") {
                let end = rest.find("-->").ok_or_else(|| {
                    invalid("an XML comment is not terminated (discovery.md §3.8)")
                })?;

                self.at += end + 3;
            } else if rest.starts_with("<!") {
                return Err(invalid(
                    "document type declarations are refused (discovery.md §3.8)",
                ));
            } else {
                return Ok(());
            }
        }
    }

    /// Reads character data up to the next `<`.
    fn read_text(&mut self, out: &mut String) -> Result<(), ConduitError> {
        let start = self.at;

        while let Some(character) = self.peek() {
            if character == '<' {
                break;
            }

            self.at += character.len_utf8();
        }

        if start < self.at {
            out.push_str(&unescape(&self.text[start..self.at])?);
        }

        Ok(())
    }

    /// Reads the element's name.
    fn read_name(&mut self) -> Result<String, ConduitError> {
        let start = self.at;

        while let Some(character) = self.peek() {
            if character.is_ascii_whitespace() || matches!(character, '/' | '>' | '=') {
                break;
            }

            self.at += character.len_utf8();
        }

        if self.at == start {
            return Err(invalid("an XML element has no name (discovery.md §3.8)"));
        }

        Ok(self.text[start..self.at].to_owned())
    }

    /// Reads a start tag's attributes, reporting whether the tag closes itself.
    ///
    /// No discovery document in §3.10 or §3.11 carries an attribute this layer needs,
    /// but a peer may add one and the message is still well formed, so they are
    /// validated and dropped rather than refused.
    fn read_attributes(&mut self) -> Result<bool, ConduitError> {
        loop {
            self.skip_whitespace();

            let rest = &self.text[self.at..];

            if rest.starts_with("/>") {
                self.at += 2;

                return Ok(true);
            }

            if rest.starts_with('>') {
                self.at += 1;

                return Ok(false);
            }

            if rest.is_empty() {
                return Err(invalid(
                    "an XML start tag is not terminated (discovery.md §3.8)",
                ));
            }

            let start = self.at;

            while let Some(character) = self.peek() {
                if character.is_ascii_whitespace() || matches!(character, '=' | '/' | '>') {
                    break;
                }

                self.at += character.len_utf8();
            }

            if self.at == start {
                return Err(invalid("an XML attribute has no name (discovery.md §3.8)"));
            }

            self.skip_whitespace();
            self.expect('=')?;
            self.skip_whitespace();

            let quote = match self.peek() {
                Some(quote @ ('"' | '\'')) => quote,
                _ => {
                    return Err(invalid(
                        "an XML attribute value is not quoted (discovery.md §3.8)",
                    ));
                }
            };

            self.at += quote.len_utf8();

            let value_start = self.at;

            while let Some(character) = self.peek() {
                if character == quote {
                    break;
                }

                self.at += character.len_utf8();
            }

            if self.peek() != Some(quote) {
                return Err(invalid(
                    "an XML attribute value is not terminated (discovery.md §3.8)",
                ));
            }

            // Validate the value even though it is dropped, so a broken entity is a
            // protocol error rather than silently ignored markup.
            let _ = unescape(&self.text[value_start..self.at])?;

            self.at += 1;
        }
    }

    /// Requires the next character to be `expected`.
    fn expect(&mut self, expected: char) -> Result<(), ConduitError> {
        if self.peek() == Some(expected) {
            self.at += expected.len_utf8();

            Ok(())
        } else {
            Err(invalid("an XML document is malformed (discovery.md §3.8)"))
        }
    }

    /// Skips whitespace between markup.
    fn skip_whitespace(&mut self) {
        while let Some(character) = self.peek() {
            if !character.is_ascii_whitespace() {
                break;
            }

            self.at += 1;
        }
    }

    /// The next character, if any.
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }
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
        let end = rest
            .find(';')
            .ok_or_else(|| invalid("an XML entity is not terminated (discovery.md §3.8)"))?;

        match &rest[..end] {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            other => out.push(decode_character_reference(other)?),
        }

        cursor += end + 2;
    }

    Ok(out)
}

/// Resolves `#123` or `#x7B` to the character it names.
fn decode_character_reference(entity: &str) -> Result<char, ConduitError> {
    let digits = entity.strip_prefix('#').ok_or_else(|| {
        invalid("an XML entity is not one of the predefined five (discovery.md §3.8)")
    })?;

    let code = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16)
    } else {
        digits.parse::<u32>()
    }
    .map_err(|_| invalid("an XML character reference is malformed (discovery.md §3.8)"))?;

    char::from_u32(code).ok_or_else(|| {
        invalid("an XML character reference is not a Unicode scalar value (discovery.md §3.8)")
    })
}

/// Builds an invalid-value error with a protocol citation.
fn invalid(reason: &'static str) -> ConduitError {
    ConduitError::Invalid(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One entry as a source registers it.
    fn entry() -> SourceEntry {
        SourceEntry::new(
            "STUDIO (Main)".to_owned(),
            String::new(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            5961,
            vec!["public".to_owned(), "green".to_owned()],
        )
    }

    #[test]
    fn a_query_is_the_exact_documented_bytes() {
        assert_eq!(query(), format!("<{}/>", names::QUERY));
    }

    #[test]
    fn a_registration_carries_every_field_in_the_documented_order() {
        let document = registration(&entry());

        let expected = format!(
            "<{source}><{name}>STUDIO (Main)</{name}><{metadata}/>\
             <{address}>0.0.0.0</{address}><{port}>5961</{port}>\
             <{groups}><{group}>public</{group}><{group}>green</{group}></{groups}></{source}>",
            source = names::SOURCE,
            name = names::SOURCE_NAME,
            metadata = names::SOURCE_METADATA,
            address = names::SOURCE_ADDRESS,
            port = names::SOURCE_PORT,
            groups = names::GROUPS,
            group = names::GROUP,
        );

        assert_eq!(document, expected);
    }

    #[test]
    fn a_list_is_a_sources_root_of_source_elements() {
        let document = sources(&[entry()], |entry| entry.address());
        let roots = parse_fragment(document.as_bytes()).expect("parse");

        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].name(), names::SOURCES);
        assert_eq!(roots[0].children.len(), 1);
        assert_eq!(roots[0].children[0].name(), names::SOURCE);
    }

    #[test]
    fn a_registration_round_trips_through_the_parser() {
        let document = registration(&entry());
        let roots = parse_fragment(document.as_bytes()).expect("parse");
        let parsed =
            registration_entry(&roots[0], IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("a registration");

        assert_eq!(parsed.name(), "STUDIO (Main)");
        assert_eq!(parsed.port(), 5961);
        assert_eq!(parsed.groups(), ["public", "green"]);
        assert_eq!(parsed.address(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn the_server_address_overwrites_the_one_the_client_sent() {
        let document = registration(&entry());
        let roots = parse_fragment(document.as_bytes()).expect("parse");
        let peer = "10.1.2.3".parse().expect("an address");
        let parsed = registration_entry(&roots[0], peer).expect("a registration");

        assert_eq!(parsed.address(), peer);
    }

    #[test]
    fn a_source_with_no_groups_is_an_empty_element() {
        let entry = SourceEntry::new(
            "STUDIO (Solo)".to_owned(),
            String::new(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            5961,
            Vec::new(),
        );
        let document = registration(&entry);

        assert!(document.contains(&format!("<{}/>", names::GROUPS)));

        let roots = parse_fragment(document.as_bytes()).expect("parse");
        let parsed =
            registration_entry(&roots[0], IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("an entry");

        assert!(parsed.groups().is_empty());
    }

    #[test]
    fn a_query_with_a_sibling_is_two_elements() {
        let roots = parse_fragment(b"<query/><receiver/>").expect("parse");

        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].name(), names::QUERY);
    }

    #[test]
    fn text_is_unescaped_and_attributes_are_tolerated() {
        let roots =
            parse_fragment(b"<source id=\"7\"><name>A &amp; B</name><port>1</port></source>")
                .expect("parse");
        let parsed =
            registration_entry(&roots[0], IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("a registration");

        assert_eq!(parsed.name(), "A & B");
    }

    #[test]
    fn malformed_documents_are_refused() {
        // Nesting a message on and on must be an error, not a stack overflow.
        let deep = format!(
            "{}x{}",
            format!("<{source}>", source = names::SOURCE).repeat(MAX_DEPTH + 1),
            format!("</{source}>", source = names::SOURCE).repeat(MAX_DEPTH + 1),
        );
        let mut documents: Vec<Vec<u8>> = vec![deep.into_bytes()];

        documents.extend(
            [
                &b""[..],
                b"not xml",
                b"<source>",
                b"<source><name>unclosed</source>",
                b"<source><name>x</name><port>1</port></source",
                b"<!DOCTYPE source><source/>",
                b"<source><name>&bogus;</name></source>",
                b"<source><name>x</name><port>not a number</port></source>",
                b"<source><name>x</name><port>0</port></source>",
                b"<source><port>5961</port></source>",
            ]
            .map(<[u8]>::to_vec),
        );

        for document in documents {
            let text = String::from_utf8_lossy(&document);
            let parsed = parse_fragment(&document)
                .and_then(|nodes| registration_entry(&nodes[0], IpAddr::V4(Ipv4Addr::LOCALHOST)));

            assert!(parsed.is_err(), "{text} must be refused");
        }
    }

    #[test]
    fn two_messages_in_one_read_are_kept_apart() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("the local address");
        let mut client = TcpStream::connect(address).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");
        let mut pending = Vec::new();

        std::io::Write::write_all(&mut client, b"<query/>\0<query/>\0").expect("write");

        for _ in 0..2 {
            loop {
                match poll(&mut server, &mut pending).expect("poll") {
                    Progress::Message(message) => {
                        assert_eq!(message, b"<query/>");

                        break;
                    }
                    Progress::Idle => {}
                    Progress::End => panic!("the peer closed too early"),
                }
            }
        }
    }

    #[test]
    fn a_read_that_times_out_keeps_the_partial_bytes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("the local address");
        let mut client = TcpStream::connect(address).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");

        server
            .set_read_timeout(Some(core::time::Duration::from_millis(50)))
            .expect("set the read timeout");

        let mut pending = Vec::new();

        std::io::Write::write_all(&mut client, b"<query").expect("write half a document");

        assert!(matches!(
            poll(&mut server, &mut pending).expect("poll"),
            Progress::Idle
        ));
        assert_eq!(pending, b"<query");

        std::io::Write::write_all(&mut client, b"/>\0").expect("write the rest");

        assert!(matches!(
            poll(&mut server, &mut pending).expect("poll"),
            Progress::Message(message) if message == b"<query/>"
        ));
        assert!(pending.is_empty());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 256,
            failure_persistence: None,
            ..proptest::prelude::ProptestConfig::default()
        })]

        /// Bytes from the network reach this parser, so no input may unwind it: a
        /// malformed document is an error, and an error is a closed connection rather
        /// than a crashed server.
        #[test]
        fn arbitrary_bytes_never_panic(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..8192)
        ) {
            if let Ok(nodes) = parse_fragment(&bytes) {
                for node in &nodes {
                    let _ = registration_entry(node, IpAddr::V4(Ipv4Addr::LOCALHOST));
                    let _ = listed_entry(node);
                }
            }
        }
    }
}
