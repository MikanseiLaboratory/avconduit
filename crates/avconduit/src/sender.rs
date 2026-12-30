//! Publishing a named source.

use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "async")]
use avconduit_core::Notifier;
use avconduit_core::{
    AudioFrame, ConduitError, EncodedAudio, EncodedFrame, Event, Kinds, MediaSink, Metadata,
    SenderConfig, Statistics, StreamQuality, TallyState, Transport, VideoFrame,
};

/// Publishes one named source.
///
/// A sender owns the network side of the source; dropping it ends the session.
/// Sending never blocks: when the network cannot keep up the call returns
/// [`ConduitError::Backpressure`] and the caller decides whether to drop the
/// frame.
pub struct Sender {
    sink: Arc<dyn MediaSink>,
    name: String,
    kinds: Kinds,
    transport: Transport,
}

impl Sender {
    /// Creates a source with the given name.
    ///
    /// [`SenderConfig::routing`] turns it into a routing source: it carries no media
    /// of its own, every receiver that connects is sent the routing message of
    /// `control.md` §3.7, and its announcement carries the bare `routing` key of
    /// `discovery.md` §3.4. An empty set of media kinds is accepted in that case and
    /// refused otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] for an empty name, an empty set of media kinds
    /// without a routing target, or a routing target with no address, and
    /// [`ConduitError::BackendUnavailable`] when the requested transport is not
    /// compiled in.
    pub fn create(name: &str, kinds: Kinds, config: SenderConfig) -> Result<Self, ConduitError> {
        if name.is_empty() {
            return Err(ConduitError::config("a source needs a name"));
        }

        let routing = config.routing.is_some();

        if kinds.is_empty() && !routing {
            return Err(ConduitError::config(
                "a source must carry at least one media kind, or route to one that does",
            ));
        }

        if let Some(target) = &config.routing
            && target.address.trim().is_empty()
        {
            return Err(ConduitError::config(
                "a routing source needs a target address",
            ));
        }

        // A routing source carries no media of its own, whatever kinds the caller
        // named for a source that is not one.
        let kinds = if routing { Kinds::empty() } else { kinds };
        let transport = config.transport.unwrap_or(Transport::Relay);
        let sink = crate::registry::factory(transport)?.create_sink(name, kinds, &config)?;

        Ok(Self {
            sink,
            name: name.to_owned(),
            kinds,
            transport,
        })
    }

    /// Builds a sender around an already-open transport sink.
    ///
    /// This is how a transport, a test or an embedding host publishes through a
    /// sink it opened itself without going through the registry.
    #[doc(hidden)]
    pub fn from_parts(
        sink: Arc<dyn MediaSink>,
        name: impl Into<String>,
        kinds: Kinds,
        transport: Transport,
    ) -> Self {
        Self {
            sink,
            name: name.into(),
            kinds,
            transport,
        }
    }

    /// Registers the wakeup a transport calls when a full send queue has room.
    #[cfg(feature = "async")]
    pub(crate) fn set_notifier(&self, notifier: Arc<dyn Notifier>) -> bool {
        if self.sink.supports_notifier() {
            self.sink.set_notifier(notifier);

            true
        } else {
            false
        }
    }

    /// The name other machines see.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The media this source carries.
    ///
    /// Empty for a routing source, which carries no media of its own and only points
    /// receivers at the source that does.
    pub fn kinds(&self) -> Kinds {
        self.kinds
    }

    /// The transport this source is published on.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// Offers a picture.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Backpressure`] when the network is behind,
    /// [`ConduitError::Unsupported`] when this transport does not carry video.
    pub fn send_video(&self, frame: VideoFrame) -> Result<(), ConduitError> {
        self.sink.send_video(&frame)
    }

    /// Offers a block of audio.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Backpressure`] when the network is behind,
    /// [`ConduitError::Unsupported`] when this transport does not carry audio.
    pub fn send_audio(&self, frame: AudioFrame) -> Result<(), ConduitError> {
        self.sink.send_audio(&frame)
    }

    /// Offers a block of audio in the lossless float payload.
    ///
    /// The samples cross the wire exactly, `-0.0` and NaN included, so a caller that
    /// needs bit-exactness gets it. A caller that never calls this method keeps
    /// sending the standard block-scaled payload through
    /// [`Sender::send_audio`], which is lossy by design.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when this transport cannot carry the
    /// lossless payload, [`ConduitError::Invalid`] when the geometry breaks the
    /// protocol's bounds, and [`ConduitError::Backpressure`] when the network is
    /// behind.
    pub fn send_lossless_audio(&self, frame: AudioFrame) -> Result<(), ConduitError> {
        self.sink.send_lossless_audio(&frame)
    }

    /// Offers a compressed picture the caller has already encoded.
    ///
    /// The transport wraps it as it is: nothing decodes or re-encodes it, so a caller
    /// that owns an encoder keeps control of the codec, the rate and the picture type.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when this transport cannot carry
    /// compressed pictures, and [`ConduitError::Backpressure`] when the network is
    /// behind.
    pub fn send_encoded(&self, frame: EncodedFrame) -> Result<(), ConduitError> {
        self.sink.send_encoded(&frame)
    }

    /// Offers a compressed audio access unit the caller has already encoded.
    ///
    /// The transport wraps it in an audio container carrying the caller's codec, the
    /// block geometry and the timestamp; nothing decodes or re-encodes it, so a caller
    /// that owns an encoder keeps control of the codec and the block size.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when this transport cannot carry
    /// compressed audio, [`ConduitError::Invalid`] when the geometry breaks the
    /// protocol's bounds, and [`ConduitError::Backpressure`] when the network is
    /// behind.
    pub fn send_encoded_audio(&self, unit: EncodedAudio) -> Result<(), ConduitError> {
        self.sink.send_encoded_audio(&unit)
    }

    /// Publishes metadata such as titles and tally.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when this transport carries no
    /// metadata.
    pub fn set_metadata(&self, metadata: &Metadata) -> Result<(), ConduitError> {
        self.sink.set_metadata(metadata)
    }

    /// The counters for this source.
    pub fn statistics(&self) -> Statistics {
        self.sink.statistics()
    }

    /// The stream the source is encoding right now.
    ///
    /// A source with several receivers serves the lowest quality any of them asked
    /// for, because one encode serves every session; it returns to
    /// [`StreamQuality::Full`] when the last receiver that asked for the reduced stream
    /// leaves. A transport that cannot change quality always reports
    /// [`StreamQuality::Full`].
    pub fn stream_quality(&self) -> StreamQuality {
        self.sink.stream_quality()
    }

    /// The combined tally of every receiver connected to this source.
    ///
    /// Each flag is the logical OR of that flag across the connected receivers,
    /// which is the same combination the source echoes back to them
    /// (`control.md` §3.7). A receiver that leaves stops contributing, and
    /// [`TallyState::OFF`] is reported while no receiver has set a tally or when
    /// the transport carries no tally.
    pub fn tally_state(&self) -> TallyState {
        self.sink.tally_state()
    }

    /// The local port a receiver can connect to, when the transport listens.
    ///
    /// Together with the machine's address this gives a target that
    /// [`crate::Receiver::open_at`] accepts, which is the path that works without
    /// discovery.
    pub fn port(&self) -> Option<u16> {
        self.sink.port()
    }

    /// Waits up to `timeout` for the next remote-input event from a receiver.
    ///
    /// A receiver driving this source's keyboard or pointer sends one event per
    /// control message; the event arrives here as [`Event::Kvm`], in arrival order.
    /// The session's reading thread queues it, so a wait here never holds up the
    /// media path.
    ///
    /// Only a source whose configuration enables remote input
    /// ([`SenderConfig::with_input`](avconduit_core::SenderConfig::with_input))
    /// advertises the capability and accepts events; a source without it drops them and
    /// keeps serving. A malformed event is counted and dropped rather than reported.
    ///
    /// What this does not do: there is no wheel event, key codes are the ASCII codes
    /// the capture showed, only two pointer buttons are represented, and the library
    /// never invents the release of a key or button still held — the caller sends
    /// that. The gaps are recorded in `docs/protocol/kvm.md` §2.
    pub fn recv_event(&self, timeout: Duration) -> Option<Event> {
        self.sink.recv_event(timeout)
    }

    /// How many remote-input events this source dropped.
    ///
    /// Counts malformed events, events sent to a source that does not accept input,
    /// and events lost when the caller fell behind the queue.
    pub fn dropped_input_events(&self) -> u64 {
        self.sink.dropped_input_events()
    }

    /// Ends the session now rather than when the value is dropped.
    pub fn close(&self) {
        self.sink.shutdown();
    }
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender")
            .field("name", &self.name)
            .field("kinds", &self.kinds)
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}
