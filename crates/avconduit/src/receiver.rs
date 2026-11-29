//! Reading media from a source.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(feature = "async")]
use avconduit_core::Notifier;
use avconduit_core::{
    AudioFrame, ConduitError, Event, MediaSource, PeerInfo, ReceiverConfig, SourceId, Statistics,
    StreamQuality, Transport, VideoFrame,
};

/// How many events may be held back while the caller asks for a specific kind.
const DEFERRED_LIMIT: usize = 64;

/// Reads media from a source.
///
/// [`Receiver::recv`] returns whatever arrives next. The typed helpers
/// ([`Receiver::recv_video`], [`Receiver::recv_audio_timeout`]) skip events of
/// other kinds and keep them for the next [`Receiver::recv`], so asking for
/// video never discards audio.
pub struct Receiver {
    source: Arc<dyn MediaSource>,
    id: SourceId,
    deferred: Mutex<VecDeque<Event>>,
}

impl Receiver {
    /// Opens a source.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::BackendUnavailable`] when the source's transport
    /// is not compiled in, and the transport's own error when the session cannot
    /// be established.
    pub fn open(id: SourceId, config: ReceiverConfig) -> Result<Self, ConduitError> {
        let source = crate::registry::factory(id.transport())?.open_source(&id, &config)?;

        Ok(Self::from_parts(source, id))
    }

    /// Opens a source by address, skipping discovery.
    ///
    /// `target` is `host:port` or `ip:port`, as the transport reports it. Use this
    /// when discovery is unreliable — on a host with several network interfaces the
    /// announcement and the browse can land on different links, and then only an
    /// address reaches the peer.
    ///
    /// # Errors
    ///
    /// The same errors as [`Receiver::open`].
    pub fn open_at(target: &str, config: ReceiverConfig) -> Result<Self, ConduitError> {
        Self::open(SourceId::address(Transport::Relay, target), config)
    }

    /// Builds a receiver around an already-open transport source.
    ///
    /// This is how a transport, a test or an embedding host joins a source it
    /// opened itself without going through the registry.
    #[doc(hidden)]
    pub fn from_parts(source: Arc<dyn MediaSource>, id: SourceId) -> Self {
        Self {
            source,
            id,
            deferred: Mutex::new(VecDeque::new()),
        }
    }

    /// The source being read.
    pub fn source(&self) -> &SourceId {
        &self.id
    }

    /// What the source has told us about itself: its name and what it can do.
    ///
    /// Available once the source's opening messages have arrived; `None` before that
    /// and for a transport that does not report it.
    pub fn peer_info(&self) -> Option<PeerInfo> {
        self.source.peer_info()
    }

    /// The counters for this source.
    pub fn statistics(&self) -> Statistics {
        self.source.statistics()
    }

    /// Signals tally to the source.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport has no tally.
    pub fn set_tally(&self, on: bool) -> Result<(), ConduitError> {
        self.source.set_tally(on)
    }

    /// Asks the running source for the full or the reduced stream, mid-session.
    ///
    /// The request is a control message, so the media path carries on: pictures already
    /// in flight keep arriving, and the source's next picture follows the new choice.
    /// The receiver remembers the request, exposes it through
    /// [`Receiver::requested_quality`], and asks for the same quality again if the
    /// session reconnects.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot change quality,
    /// and the transport's own error when the request cannot be written.
    pub fn request_quality(&self, quality: StreamQuality) -> Result<(), ConduitError> {
        self.source.request_quality(quality)
    }

    /// The quality this receiver last asked for.
    ///
    /// [`StreamQuality::Full`] until [`Receiver::request_quality`] asks for something
    /// else, and for a transport that does not support quality requests.
    pub fn requested_quality(&self) -> StreamQuality {
        self.source.requested_quality()
    }

    /// Asks the running source for a keyframe.
    ///
    /// A source whose encoder is intra-only already satisfies this; the request is
    /// accepted and the next picture is the keyframe.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot pass the request
    /// on.
    pub fn request_keyframe(&self) -> Result<(), ConduitError> {
        self.source.request_keyframe()
    }

    /// Ends the session now rather than when the value is dropped.
    pub fn close(&self) {
        self.source.shutdown();
    }

    /// Waits up to `timeout` for the next event of any kind.
    pub fn recv(&self, timeout: Duration) -> Option<Event> {
        if let Some(event) = self.pop_deferred() {
            return Some(event);
        }

        self.source.recv(timeout)
    }

    /// Waits up to `timeout` for the next picture.
    ///
    /// Events of other kinds are kept for the next call.
    pub fn recv_video(&self, timeout: Duration) -> Option<VideoFrame> {
        self.find(timeout, |event| match event {
            Event::Video(frame) => Some(frame.clone()),
            _ => None,
        })
    }

    /// Waits up to `timeout` for the next block of audio.
    ///
    /// Events of other kinds are kept for the next call.
    pub fn recv_audio_timeout(&self, timeout: Duration) -> Option<AudioFrame> {
        self.find(timeout, |event| match event {
            Event::Audio(frame) => Some(frame.clone()),
            _ => None,
        })
    }

    fn find<T>(&self, timeout: Duration, pick: impl Fn(&Event) -> Option<T>) -> Option<T> {
        let deadline = Instant::now().checked_add(timeout);

        loop {
            let mut leftover = Vec::new();

            while let Some(event) = self.pop_deferred() {
                match pick(&event) {
                    Some(value) => {
                        for event in leftover {
                            self.push_deferred(event);
                        }

                        return Some(value);
                    }
                    None => leftover.push(event),
                }
            }

            for event in leftover {
                self.push_deferred(event);
            }

            let now = Instant::now();
            let remaining = deadline?.checked_duration_since(now)?;

            let event = self.source.recv(remaining)?;

            match pick(&event) {
                Some(value) => return Some(value),
                None => self.push_deferred(event),
            }
        }
    }

    fn pop_deferred(&self) -> Option<Event> {
        lock(&self.deferred).pop_front()
    }

    fn push_deferred(&self, event: Event) {
        let mut deferred = lock(&self.deferred);

        if deferred.len() >= DEFERRED_LIMIT {
            deferred.pop_front();
        }

        deferred.push_back(event);
    }

    /// Registers the wakeup a transport calls when an event is ready.
    #[cfg(feature = "async")]
    pub(crate) fn set_notifier(&self, notifier: Arc<dyn Notifier>) -> bool {
        if self.source.supports_notifier() {
            self.source.set_notifier(notifier);

            true
        } else {
            false
        }
    }

    /// Takes an event the caller held back while asking for another kind.
    #[cfg(feature = "async")]
    pub(crate) fn take_deferred(&self) -> Option<Event> {
        self.pop_deferred()
    }

    /// Holds an event back for the next call.
    #[cfg(feature = "async")]
    pub(crate) fn defer(&self, event: Event) {
        self.push_deferred(event);
    }

    /// Asks the transport directly, ignoring anything held back.
    #[cfg(feature = "async")]
    pub(crate) fn source_try_recv(&self) -> Option<Event> {
        self.source.try_recv()
    }

    /// Waits on the transport directly, ignoring anything held back.
    #[cfg(feature = "async")]
    pub(crate) fn source_recv(&self, timeout: Duration) -> Option<Event> {
        self.source.recv(timeout)
    }
}

impl std::fmt::Debug for Receiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Receiver")
            .field("source", &self.id)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
