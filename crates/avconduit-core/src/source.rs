//! Source identity and capability reporting.

use alloc::string::String;
use alloc::sync::Arc;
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
    locator: u64,
    label: String,
}

impl SourceId {
    /// Builds an identifier. Called by the facade when a transport reports a
    /// source, not by callers.
    #[doc(hidden)]
    pub fn new(transport: Transport, locator: u64, label: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport,
                locator,
                label: label.into(),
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

    /// The transport's own locator for this source.
    #[doc(hidden)]
    pub fn locator(&self) -> u64 {
        self.inner.locator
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
