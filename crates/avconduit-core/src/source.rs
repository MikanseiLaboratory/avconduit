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
}

impl SourceInfo {
    /// Whether this source carries video.
    pub fn has_video(&self) -> bool {
        self.kinds.intersects(Kinds::VIDEO)
    }

    /// Whether this source carries audio.
    pub fn has_audio(&self) -> bool {
        self.kinds.intersects(Kinds::AUDIO)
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
}
/// What the source told us about itself on the connection.
///
/// A receiver learns this from the text frames the source sends while opening the
/// session: its name, what it says it can do, and whether it considers us on program
/// or preview. Empty capabilities mean the source advertised none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerInfo {
    /// The name the source reported, if it reported one.
    pub name: Option<String>,

    /// The capabilities the source advertised, as attribute name and value.
    pub capabilities: Vec<(String, String)>,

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
