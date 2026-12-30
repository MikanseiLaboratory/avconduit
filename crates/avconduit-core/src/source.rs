//! Source identity and capability reporting.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::hash::Hash;
use core::time::Duration;

use crate::backend::Transport;
use crate::kinds::Kinds;

/// What a source reports about itself.
///
/// Everything here is advisory: a transport that cannot report a value leaves
/// it at its default, and callers must treat a missing value as "unknown"
/// rather than "unsupported".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether the session can be protected with a passphrase.
    pub encryption: bool,
    /// Whether frames may carry an alpha channel.
    pub alpha: bool,
    /// Whether the source can signal high dynamic range.
    pub hdr: bool,
    /// Whether compressed access units can be delivered instead of pictures.
    pub compressed: bool,
    /// The largest picture the source advertises.
    pub max_res: Option<(u32, u32)>,
    /// A hint about the delay the transport adds.
    pub latency_hint: Option<Duration>,
}

/// The identity of a source.
///
/// The value is opaque: it carries which transport a source belongs to and the
/// transport's own locator privately, so that the public surface stays free of
/// transport vocabulary. Compare, hash and print it as an ordinary value.
#[derive(Clone)]
pub struct SourceId {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    locator: Locator,
    label: String,
}

/// What a source is known by.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Locator {
    /// The transport's own handle, learned from discovery.
    Discovered(u64),
    /// An address such as `192.0.2.1:5961`, used when discovery is skipped.
    Address(String),
}

impl SourceId {
    /// Builds an identifier. Called by the facade when a transport reports a
    /// source, not by callers.
    #[doc(hidden)]
    pub fn new(transport: Transport, locator: u64, label: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport,
                locator: Locator::Discovered(locator),
                label: label.into(),
            }),
        }
    }

    /// Builds an identifier for an address, skipping discovery.
    ///
    /// This is the reliable way to reach a peer on a host with several network
    /// interfaces, where the announcement and the browse can end up on different
    /// links.
    pub fn address(transport: Transport, target: impl Into<String>) -> Self {
        let target = target.into();

        Self {
            inner: Arc::new(Inner {
                transport,
                label: target.clone(),
                locator: Locator::Address(target),
            }),
        }
    }

    /// The human-readable name of the source.
    pub fn label(&self) -> &str {
        &self.inner.label
    }

    /// Which transport reported this source.
    pub fn transport(&self) -> Transport {
        self.inner.transport
    }

    /// The address this identifier stands for, when it was built from one.
    pub fn target(&self) -> Option<&str> {
        match &self.inner.locator {
            Locator::Address(target) => Some(target),
            Locator::Discovered(_) => None,
        }
    }

    /// The transport's own locator for this source, when discovery produced it.
    #[doc(hidden)]
    pub fn locator(&self) -> Option<u64> {
        match self.inner.locator {
            Locator::Discovered(locator) => Some(locator),
            Locator::Address(_) => None,
        }
    }
}

impl PartialEq for SourceId {
    fn eq(&self, other: &Self) -> bool {
        self.inner.transport == other.inner.transport && self.inner.locator == other.inner.locator
    }
}

impl Eq for SourceId {}

impl Hash for SourceId {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.inner.transport.hash(state);
        self.inner.locator.hash(state);
    }
}
impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.inner.label)
    }
}

impl fmt::Debug for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceId")
            .field("label", &self.inner.label)
            .field("locator", &self.inner.locator)
            .finish_non_exhaustive()
    }
}

/// A source together with what it reports about itself.
#[derive(Clone, Debug)]
pub struct SourceInfo {
    /// The identifier to pass to a receiver.
    pub id: SourceId,
    /// The display name.
    pub name: String,
    /// The media the source carries.
    pub kinds: Kinds,
    /// What the source reports about itself.
    pub caps: Capabilities,
    /// The groups the source advertises (`discovery.md` §3.4).
    ///
    /// A record that carries no group key advertises the single group `public`; a
    /// record with an empty value advertises no group at all, so this is empty and
    /// [`SourceInfo::in_group`] matches nothing. Names are kept as they arrived;
    /// the comparison trims and ASCII case folds both sides.
    pub groups: Vec<String>,
    /// The attributes the source advertised, key and value exactly as they arrived
    /// (`discovery.md` §3.4).
    ///
    /// This is the source's raw TXT record, not a vocabulary this library has
    /// interpreted: keys it does not use, and bare keys, are carried here too. A
    /// bare key has an empty value. Keys are matched exactly and case-sensitively by
    /// [`SourceInfo::attribute`].
    pub attributes: Vec<(String, String)>,

    /// Whether the source advertises the bare `routing` key (`discovery.md` §3.4).
    ///
    /// A routing source forwards receivers to another source instead of carrying
    /// media. The raw key is still in [`SourceInfo::attributes`]; this is the same
    /// fact as a first-class answer for a caller that is choosing where to connect.
    pub routing: bool,
}

impl SourceInfo {
    /// Builds a source with no groups and no advertised attributes.
    ///
    /// This is the constructor to use instead of a struct literal; the group and
    /// attribute fields were added after the first release, so constructing through
    /// here keeps a caller compiling across that change.
    pub fn new(id: SourceId, name: impl Into<String>, kinds: Kinds, caps: Capabilities) -> Self {
        Self {
            id,
            name: name.into(),
            kinds,
            caps,
            groups: Vec::new(),
            attributes: Vec::new(),
            routing: false,
        }
    }

    /// Marks the source as a routing source.
    #[must_use]
    pub fn with_routing(mut self, routing: bool) -> Self {
        self.routing = routing;

        self
    }

    /// Sets the groups the source advertises.
    #[must_use]
    pub fn with_groups(mut self, groups: impl IntoIterator<Item = String>) -> Self {
        self.groups = groups.into_iter().collect();

        self
    }

    /// Sets the attributes the source advertised.
    #[must_use]
    pub fn with_attributes(
        mut self,
        attributes: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.attributes = attributes.into_iter().collect();

        self
    }

    /// The groups the source advertises, as they arrived.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// The raw attributes the source advertised, as they arrived.
    pub fn attributes(&self) -> &[(String, String)] {
        &self.attributes
    }

    /// One advertised attribute's value, matched by exact key.
    ///
    /// A bare key such as `routing` has an empty value, so this returns
    /// `Some("")` for it.
    pub fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    }

    /// Whether this source is a routing source (`discovery.md` §3.4).
    ///
    /// A router carries no media of its own; opening it makes the receiver follow the
    /// source it names.
    pub fn is_router(&self) -> bool {
        self.routing
    }

    /// Whether this source advertises the group `group`.
    ///
    /// Group names are compared with leading and trailing whitespace removed and
    /// ASCII case folded (`discovery.md` §3.4). A source that advertises no group
    /// matches nothing, not even `public`.
    pub fn in_group(&self, group: &str) -> bool {
        let wanted = normalise_group(group);

        self.groups
            .iter()
            .any(|candidate| normalise_group(candidate) == wanted)
    }

    /// Whether this source advertises at least one of `groups`.
    ///
    /// An empty slice is not a match; a caller that wants every source asks whether
    /// the slice is empty before calling this.
    pub fn in_any_group<S: AsRef<str>>(&self, groups: &[S]) -> bool {
        groups.iter().any(|group| self.in_group(group.as_ref()))
    }

    /// Whether this source carries video.
    pub fn has_video(&self) -> bool {
        self.kinds.intersects(Kinds::VIDEO)
    }

    /// Whether this source carries audio.
    pub fn has_audio(&self) -> bool {
        self.kinds.intersects(Kinds::AUDIO)
    }
}

/// Group names are trimmed and ASCII case folded before comparison
/// (`discovery.md` §3.4).
fn normalise_group(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// What the source told us about itself on the connection.
///
/// A receiver learns this from the text frames the source sends while opening the
/// session: its name, what it says it can do, where its remote-input endpoint is, and
/// whether it considers us on program or preview. Empty capabilities mean the source
/// advertised none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerInfo {
    /// The name the source reported, if it reported one.
    pub name: Option<String>,

    /// The capabilities the source advertised, as attribute name and value.
    pub capabilities: Vec<(String, String)>,

    /// The address the source named for its own remote-input endpoint
    /// (`docs/protocol/kvm.md` §1.2), if it named one.
    ///
    /// `None` means the source sent no remote-input element, or an element with no
    /// address; it is never an empty string standing in for "unknown". The address is
    /// reported rather than dialled: the library sends its input events on the control
    /// connection, and the caller serves this endpoint itself if it wants one.
    pub remote_input: Option<String>,

    /// Whether the source considers this receiver on program.
    pub on_program: bool,

    /// Whether the source considers this receiver on preview.
    pub on_preview: bool,
}

impl PeerInfo {
    /// One advertised capability, if the source sent it.
    pub fn capability(&self, name: &str) -> Option<&str> {
        self.capabilities
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_sources_are_keyed_by_their_locator() {
        let first = SourceId::new(Transport::Relay, 7, "A");
        let same = SourceId::new(Transport::Relay, 7, "B");
        let other = SourceId::new(Transport::Relay, 8, "C");

        assert_eq!(first, same);
        assert_ne!(first, other);
        assert_eq!(first.locator(), Some(7));
        assert_eq!(first.target(), None);
    }

    #[test]
    fn address_sources_carry_their_target() {
        let source = SourceId::address(Transport::Relay, "192.0.2.1:5961");

        assert_eq!(source.target(), Some("192.0.2.1:5961"));
        assert_eq!(source.locator(), None);
        assert_eq!(source.label(), "192.0.2.1:5961");
        assert_ne!(
            source,
            SourceId::address(Transport::Relay, "192.0.2.2:5961")
        );
        assert_ne!(
            source,
            SourceId::address(Transport::Endpoint, "192.0.2.1:5961")
        );
    }

    #[test]
    fn a_discovered_source_never_equals_an_address() {
        assert_ne!(
            SourceId::new(Transport::Relay, 0, "x"),
            SourceId::address(Transport::Relay, "x")
        );
    }

    /// A source named `name` advertising `groups`.
    fn source_with(groups: impl IntoIterator<Item = String>) -> SourceInfo {
        SourceInfo::new(
            SourceId::new(Transport::Relay, 1, "STUDIO (Main)"),
            "STUDIO (Main)",
            Kinds::VIDEO,
            Capabilities::default(),
        )
        .with_groups(groups)
    }

    #[test]
    fn group_membership_ignores_surrounding_whitespace_and_ascii_case() {
        let source = source_with(["green".to_owned(), " Public ".to_owned()]);

        // §3.4: the comparison trims and case folds, so these all match.
        assert!(source.in_group("green"));
        assert!(source.in_group("  GREEN\t"));
        assert!(source.in_group("public"));
        assert!(source.in_group(" PUBLIC "));
        assert!(!source.in_group("red"));
        assert!(source.in_any_group(&["red".to_owned(), "GrEeN".to_owned()]));
        assert!(!source.in_any_group(&["red".to_owned(), "blue".to_owned()]));
    }

    #[test]
    fn a_source_that_advertises_no_group_matches_nothing() {
        let source = source_with(Vec::new());

        assert!(source.groups().is_empty());
        assert!(!source.in_group("public"));
        assert!(!source.in_group(""));
        assert!(!source.in_any_group(&["public"]));
    }

    #[test]
    fn a_routing_source_is_an_answer_not_only_a_raw_attribute() {
        let source = source_with(["public".to_owned()])
            .with_attributes([("routing".to_owned(), String::new())])
            .with_routing(true);

        assert!(source.is_router());
        assert_eq!(source.attribute("routing"), Some(""));
    }

    #[test]
    fn advertised_attributes_are_kept_as_they_arrived() {
        let source = source_with(["public".to_owned()]).with_attributes([
            ("routing".to_owned(), String::new()),
            ("vendor_ext".to_owned(), "resume/1 stats/1".to_owned()),
        ]);

        assert_eq!(
            source.attributes(),
            [
                ("routing".to_owned(), String::new()),
                ("vendor_ext".to_owned(), "resume/1 stats/1".to_owned()),
            ]
        );
        // The key is exact and case-sensitive; a bare key has an empty value.
        assert_eq!(source.attribute("routing"), Some(""));
        assert_eq!(source.attribute("Routing"), None);
        assert_eq!(source.attribute("vendor_ext"), Some("resume/1 stats/1"));
    }
}
