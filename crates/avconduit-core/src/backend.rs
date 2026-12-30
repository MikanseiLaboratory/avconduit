//! The interface each transport implements.
//!
//! These traits are the seam between the facade and the transport crates. They
//! are public only because the transports live in their own crates; nothing in
//! here is part of the documented surface, and a caller never names a
//! transport-specific type.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::time::Duration;

use crate::config::{ReceiverConfig, SenderConfig};
use crate::error::ConduitError;
use crate::event::Event;
use crate::frame::{AudioFrame, EncodedAudio, EncodedFrame, PictureInfo, VideoFrame};
use crate::kinds::Kinds;
use crate::kvm::KvmEvent;
use crate::metadata::Metadata;
use crate::quality::StreamQuality;
use crate::source::{Capabilities, PeerInfo, SourceId};
use crate::stats::Statistics;
use crate::tally::TallyState;

/// Which transport a source or sink belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    /// The local-network video transport.
    Relay,
    /// The audio-network transport.
    Endpoint,
}

impl Transport {
    /// A short name, for logs and diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            Self::Relay => "relay",
            Self::Endpoint => "endpoint",
        }
    }
}

/// A source as a transport reports it, before the facade wraps it.
#[derive(Clone, Debug)]
pub struct BackendSource {
    /// The transport's own handle for the source.
    pub locator: u64,
    /// The display name.
    pub label: String,
    /// The media the source carries.
    pub kinds: Kinds,
    /// What the source reports about itself.
    pub caps: Capabilities,
    /// The groups the source advertises (`discovery.md` §3.4).
    ///
    /// A source found by multicast gets this from its TXT record, including the
    /// `public` default for an absent group key; one found through a discovery server
    /// gets it from the registration. Names are kept as they arrived.
    pub groups: Vec<String>,
    /// The raw attributes the source advertised, key and value exactly as they
    /// arrived (`discovery.md` §3.4).
    ///
    /// A discovery server carries no attributes, so a source found through one has an
    /// empty list. A bare key has an empty value.
    pub attributes: Vec<(String, String)>,
    /// Whether the source advertised the bare `routing` key (`discovery.md` §3.4).
    ///
    /// A discovery server carries no attributes, so a source found through one is never
    /// reported as a router here.
    pub routing: bool,
}

impl BackendSource {
    /// Builds a source with no groups and no advertised attributes.
    pub fn new(locator: u64, label: impl Into<String>, kinds: Kinds, caps: Capabilities) -> Self {
        Self {
            locator,
            label: label.into(),
            kinds,
            caps,
            groups: Vec::new(),
            attributes: Vec::new(),
            routing: false,
        }
    }

    /// Marks the source as a routing source (`discovery.md` §3.4).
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
}

/// A change in the set of visible sources.
#[derive(Clone, Debug)]
pub enum SourceEvent {
    /// A source became visible.
    Added(BackendSource),
    /// A source disappeared; the locator identifies it.
    Removed(u64),
}

/// A transport's view of the sources on the network.
///
/// One browser per transport per process; the facade owns it and fans the
/// results out to every listener.
pub trait SourceBrowser: Send + Sync {
    /// Which transport this browser watches.
    fn kind(&self) -> Transport;

    /// Starts watching. Called once, before the first refresh.
    ///
    /// `interface` is the local address to browse on; `None` means the system's
    /// choice, which is unreliable on a host with several interfaces.
    fn start(&self, interface: Option<Ipv4Addr>) -> Result<(), ConduitError>;

    /// Asks for a fresh sweep. Implementations may answer from a cache.
    fn refresh(&self) -> Result<(), ConduitError>;

    /// The sources visible right now.
    fn sources(&self) -> Vec<BackendSource>;

    /// Changes since the previous call.
    fn poll(&self) -> Vec<SourceEvent>;

    /// Stops watching and releases sockets.
    fn stop(&self) {}
}

/// Something to nudge when a transport has news for a waiting consumer.
///
/// The wakeup is deliberately runtime-agnostic: the transport does not know
/// whether the other end is a blocking loop, a `tokio` task or something else.
/// A transport calls [`Notifier::notify`] from its own thread, right after it has
/// made data available or space in a send queue; the wait side turns that into
/// whatever its runtime understands.
///
/// `notify` must not block and must be safe to call spuriously: the consumer
/// always re-checks its queue after waking.
pub trait Notifier: Send + Sync {
    /// Says "look again". Never blocks.
    fn notify(&self);
}

/// A destination the caller writes media into.
pub trait MediaSink: Send + Sync {
    /// Offers a picture. Returns [`ConduitError::Backpressure`] when the network
    /// cannot keep up.
    fn send_video(&self, frame: &VideoFrame) -> Result<(), ConduitError>;

    /// Offers a block of audio.
    fn send_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError>;

    /// Offers a block of audio in the lossless float payload.
    ///
    /// Where [`MediaSink::send_audio`] quantises to 16 bits per sample, this carries
    /// the samples exactly, `-0.0` and NaN included, so a caller that needs
    /// bit-exactness across the wire can ask for it. A caller that never calls this
    /// method sends exactly what it sends today.
    ///
    /// A transport that cannot carry the lossless payload reports
    /// [`ConduitError::Unsupported`].
    ///
    /// # Errors
    ///
    /// The same errors as [`MediaSink::send_audio`].
    fn send_lossless_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        let _ = frame;

        Err(ConduitError::Unsupported("lossless audio"))
    }

    /// Offers one compressed picture, already encoded by the caller.
    ///
    /// The transport wraps it as it is: nothing decodes or re-encodes it. A transport
    /// that cannot carry compressed pictures reports
    /// [`ConduitError::Unsupported`].
    fn send_encoded(&self, frame: &EncodedFrame) -> Result<(), ConduitError> {
        let _ = frame;

        Err(ConduitError::Unsupported("compressed pictures"))
    }

    /// Offers one compressed audio access unit, already encoded by the caller.
    ///
    /// The transport wraps it in an audio container carrying the caller's codec,
    /// geometry and timestamp; nothing decodes or re-encodes it. A transport that
    /// cannot carry compressed audio reports [`ConduitError::Unsupported`].
    fn send_encoded_audio(&self, unit: &EncodedAudio) -> Result<(), ConduitError> {
        let _ = unit;

        Err(ConduitError::Unsupported("compressed audio"))
    }

    /// Publishes metadata such as titles and tally.
    fn set_metadata(&self, metadata: &Metadata) -> Result<(), ConduitError>;

    /// The counters for this destination.
    fn statistics(&self) -> Statistics;

    /// The local port a receiver can connect to, when the transport listens.
    ///
    /// This is what lets a caller hand out an address instead of relying on
    /// discovery.
    fn port(&self) -> Option<u16> {
        None
    }

    /// The stream the source is encoding right now.
    ///
    /// A transport that can follow a receiver's quality request reports its current
    /// choice here, so an operator or a test can see it without guessing from the
    /// pictures. The default is [`StreamQuality::Full`], which is also what a
    /// transport that does not change quality always serves.
    fn stream_quality(&self) -> StreamQuality {
        StreamQuality::Full
    }

    /// The combined tally of every receiver connected to this sink.
    ///
    /// A transport that aggregates receiver tallies reports the logical OR of each
    /// flag across its sessions here, which is the same combination it echoes back
    /// to those receivers. The default is [`TallyState::OFF`], for a transport
    /// that carries no tally.
    fn tally_state(&self) -> TallyState {
        TallyState::OFF
    }

    /// Whether this transport calls back through a [`Notifier`] once a full send
    /// queue has room again.
    fn supports_notifier(&self) -> bool {
        false
    }

    /// Registers the callback used to wake a producer waiting out backpressure.
    ///
    /// Only called when [`MediaSink::supports_notifier`] is true.
    fn set_notifier(&self, notifier: Arc<dyn Notifier>) {
        drop(notifier);
    }

    /// Waits up to `timeout` for the next remote-input event from a receiver.
    ///
    /// A source that accepts remote input decodes each event its receivers send and
    /// queues it here, in arrival order, without blocking the media path. The event
    /// arrives as [`Event::Kvm`](crate::Event::Kvm).
    ///
    /// The default is `None`: a transport that carries no remote input has nothing
    /// to report, and a caller waits out the timeout as it would on an idle source.
    ///
    /// A malformed event is not reported and does not end the session; the transport
    /// counts it and drops it.
    fn recv_event(&self, timeout: Duration) -> Option<Event> {
        let _ = timeout;

        None
    }

    /// How many remote-input events this sink dropped.
    ///
    /// A transport that carries input counts malformed events, events it refuses
    /// because it did not advertise the capability, and events lost when a caller
    /// fell behind. The default is zero, for a transport that carries no input.
    fn dropped_input_events(&self) -> u64 {
        0
    }

    /// Ends the session.
    fn shutdown(&self) {}
}

/// A source the caller reads media from.
pub trait MediaSource: Send + Sync {
    /// Waits up to `timeout` for the next event.
    fn recv(&self, timeout: Duration) -> Option<Event>;

    /// Waits up to `timeout` for the next picture and writes it into `out`.
    ///
    /// This is the caller-buffer form of the media path: instead of handing back a
    /// [`VideoFrame`](crate::VideoFrame) whose pixels the transport allocated, the
    /// transport converts the picture straight into the slice the caller lends and
    /// returns a [`PictureInfo`](crate::PictureInfo) saying what it wrote. A caller
    /// that reuses one buffer in a loop — a player uploading to a texture, a recorder
    /// writing into a mapped file, a test timing delivery — allocates nothing per
    /// picture for the delivery itself.
    ///
    /// The transport's decoder is not pooled: it still allocates the planes it decodes
    /// into for every picture, and this call only skips the second buffer that the
    /// ordinary frame path builds and converts into. The whole path is therefore not
    /// allocation-free, and this method does not claim it is.
    ///
    /// The picture is written as tightly packed RGBA8. A buffer that cannot hold the
    /// whole picture is refused with
    /// [`ConduitError::BufferTooSmall`](crate::ConduitError::BufferTooSmall) and
    /// nothing is written; a transport never crops a picture to fit. The refused
    /// picture is consumed by the call rather than kept for a retry, so a caller that
    /// learns the size and resizes asks the source for the next picture and a live
    /// source sends it. A picture that fits is written whole, and its true geometry
    /// comes back in the [`PictureInfo`](crate::PictureInfo): a caller that planned for
    /// a fixed size must check it rather than assume the planned size was what
    /// arrived.
    ///
    /// Returns `Ok(None)` when no picture arrived within `timeout` or the session
    /// ended, exactly as [`MediaSource::recv`] does. Events of other kinds that arrive
    /// meanwhile are held back for the next [`MediaSource::recv`]; a compressed
    /// picture is one of them, because this path only carries pictures the transport
    /// itself can decode.
    ///
    /// The default reports [`ConduitError::Unsupported`]: a transport that cannot
    /// decode, or that builds its frame before a caller can lend a buffer, does not
    /// have this path.
    ///
    /// # Errors
    ///
    /// [`ConduitError::Unsupported`] when the transport has no such path,
    /// [`ConduitError::BufferTooSmall`](crate::ConduitError::BufferTooSmall) when
    /// `out` cannot hold the picture, and the transport's own error when the
    /// conversion fails.
    fn recv_video_into(
        &self,
        timeout: Duration,
        out: &mut [u8],
    ) -> Result<Option<PictureInfo>, ConduitError> {
        let _ = (timeout, out);

        Err(ConduitError::Unsupported(
            "receiving a picture into a caller's buffer",
        ))
    }

    /// Takes the next event if one is already waiting.
    fn try_recv(&self) -> Option<Event> {
        self.recv(Duration::ZERO)
    }

    /// Signals tally to the source.
    fn set_tally(&self, on: bool) -> Result<(), ConduitError>;

    /// Signals the program and preview tallies to the source independently.
    ///
    /// The default maps a request without preview onto [`MediaSource::set_tally`]
    /// and reports [`ConduitError::Unsupported`] when preview is requested, for a
    /// transport that only carries the program flag.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot carry the
    /// requested tally, and the transport's own error when the message cannot be
    /// written.
    fn set_tally_state(&self, program: bool, preview: bool) -> Result<(), ConduitError> {
        if preview {
            return Err(ConduitError::Unsupported("preview tally"));
        }

        self.set_tally(program)
    }

    /// The counters for this source.
    fn statistics(&self) -> Statistics;

    /// Asks the running source for the full or the reduced stream (`control.md` §3.7).
    ///
    /// This is the mid-session form of the request: the transport writes a fresh
    /// request document on the control connection, leaving the media path alone.
    ///
    /// A transport that cannot change quality reports
    /// [`ConduitError::Unsupported`].
    fn request_quality(&self, quality: StreamQuality) -> Result<(), ConduitError> {
        let _ = quality;

        Err(ConduitError::Unsupported("dynamic quality control"))
    }

    /// The quality this receiver last asked for.
    ///
    /// [`StreamQuality::Full`] until the caller asks for something else, and for a
    /// transport that does not support quality requests.
    fn requested_quality(&self) -> StreamQuality {
        StreamQuality::Full
    }

    /// Asks the running source for a keyframe (`control.md` §3.7).
    ///
    /// A source whose encoder is intra-only already satisfies this: every picture is a
    /// keyframe, so accepting the request is the whole of the work. A transport that
    /// cannot pass the request on reports [`ConduitError::Unsupported`].
    fn request_keyframe(&self) -> Result<(), ConduitError> {
        Err(ConduitError::Unsupported("keyframe requests"))
    }

    /// What the source has told us about itself on this connection, once it has.
    fn peer_info(&self) -> Option<PeerInfo> {
        None
    }

    /// Whether this transport calls back through a [`Notifier`] when an event
    /// becomes ready.
    fn supports_notifier(&self) -> bool {
        false
    }

    /// Sends one remote-input event to the source over the session's control
    /// connection.
    ///
    /// The event is one kind-3 text document, written the way every other control
    /// message is. It returns [`ConduitError::Disconnected`] once the session is
    /// gone, and the transport's own error when the write fails; it takes the same
    /// per-session write lock as the other control writes, so it never starts a
    /// second writer and cannot reorder media around it.
    ///
    /// A transport that cannot carry remote input reports
    /// [`ConduitError::Unsupported`].
    fn send_kvm(&self, event: &KvmEvent) -> Result<(), ConduitError> {
        let _ = event;

        Err(ConduitError::Unsupported("remote input"))
    }

    /// Registers the callback used to wake a waiting consumer.
    ///
    /// Only called when [`MediaSource::supports_notifier`] is true.
    fn set_notifier(&self, notifier: Arc<dyn Notifier>) {
        drop(notifier);
    }

    /// Ends the session.
    fn shutdown(&self) {}
}

/// Everything a transport crate hands to the facade.
pub trait BackendFactory: Send + Sync + 'static {
    /// Which transport this factory builds.
    fn kind(&self) -> Transport;

    /// Builds the source browser for this transport.
    fn browser(&self) -> Result<Arc<dyn SourceBrowser>, ConduitError>;

    /// Publishes a named destination.
    fn create_sink(
        &self,
        name: &str,
        kinds: Kinds,
        config: &SenderConfig,
    ) -> Result<Arc<dyn MediaSink>, ConduitError>;

    /// Opens a source.
    fn open_source(
        &self,
        id: &SourceId,
        config: &ReceiverConfig,
    ) -> Result<Arc<dyn MediaSource>, ConduitError>;
}
