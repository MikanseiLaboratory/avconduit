//! Running the stack inside an async runtime.
//!
//! The wrappers are thin. They hold the same [`crate::Sender`],
//! [`crate::Receiver`] and [`crate::Discovery`] the blocking API uses, and turn
//! "wait for something" into a future. Nothing here changes how a transport
//! behaves, so both styles share one code path and cannot drift apart.
//!
//! Waking up is arranged without the transports knowing about the runtime: a
//! transport that reports [`avconduit_core::MediaSource::supports_notifier`] calls
//! the [`Notifier`] it was given, and the wrapper turns that into a task wake. A
//! transport that does not report it falls back to running the blocking call on
//! `tokio`'s blocking pool, which is slower but never wrong.
//!
//! ```
//! use avconduit::{AsyncDiscovery, AsyncReceiver, AsyncSender, DiscoveryConfig, Kinds, ReceiverConfig, SenderConfig};
//! use std::time::Duration;
//!
//! # async fn run() -> Result<(), avconduit::ConduitError> {
//! let discovery = AsyncDiscovery::new(DiscoveryConfig::default()).await?;
//! discovery.refresh().await?;
//!
//! if let Some(source) = discovery.sources().into_iter().find(|s| s.has_video()) {
//!     let receiver = AsyncReceiver::open(source.id, ReceiverConfig::default()).await?;
//!
//!     if let Some(frame) = receiver.recv_video(Duration::from_millis(500)).await {
//!         println!("{}x{}", frame.width(), frame.height());
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::sync::Arc;
use std::time::Duration;

use avconduit_core::{
    AudioFrame, ConduitError, DiscoveryConfig, Event, Kinds, MediaSink, MediaSource, Metadata,
    Notifier, ReceiverConfig, SenderConfig, SourceId, SourceInfo, Statistics, Transport,
    VideoFrame,
};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::discovery::{Discovery, DiscoveryEvent};
use crate::receiver::Receiver;
use crate::sender::Sender;

/// How long a send may wait out backpressure before reporting it.
///
/// The transport notifies as soon as room appears, so this bound only matters
/// when a transport is wedged; returning the error is better than hanging.
const BACKPRESSURE_BUDGET: Duration = Duration::from_secs(5);

/// How long the no-notifier fallback sleeps between attempts: long enough not to
/// spin a core, short enough to stay well under a frame interval.
const FALLBACK_POLL: Duration = Duration::from_micros(250);

/// Turns "notify me" into "wake the task waiting here".
struct Wakeup(Arc<Notify>);

impl Notifier for Wakeup {
    fn notify(&self) {
        // `notify_one` leaves a permit behind when nobody is waiting, so a
        // wakeup that lands between a check and a wait is not lost.
        self.0.notify_one();
    }
}

async fn blocking<T, F>(work: F) -> Result<T, ConduitError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ConduitError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(ConduitError::Transport(format!(
            "blocking task failed: {error}"
        ))),
    }
}

/// Watches sources from an async task.
pub struct AsyncDiscovery {
    inner: Arc<Discovery>,
    events: tokio::sync::mpsc::Receiver<DiscoveryEvent>,
}

impl AsyncDiscovery {
    /// Starts watching the transports named in the configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when a transport fails to bring up its discovery socket.
    pub async fn new(config: DiscoveryConfig) -> Result<Self, ConduitError> {
        let discovery = blocking(move || Discovery::new(config)).await?;
        let subscription = discovery.subscribe();
        let (sender, events) = tokio::sync::mpsc::channel(64);

        std::thread::Builder::new()
            .name("avconduit-discovery-events".to_owned())
            .spawn(move || {
                while let Ok(event) = subscription.recv() {
                    if sender.blocking_send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(ConduitError::Io)?;

        Ok(Self {
            inner: Arc::new(discovery),
            events,
        })
    }

    /// The transports this discovery watches.
    pub fn transports(&self) -> Vec<Transport> {
        self.inner.transports()
    }

    /// The sources visible after the last refresh, sorted by name.
    pub fn sources(&self) -> Vec<SourceInfo> {
        self.inner.sources()
    }

    /// Looks one source up by identifier.
    pub fn source(&self, id: &SourceId) -> Option<SourceInfo> {
        self.inner.source(id)
    }

    /// Asks every transport for a fresh sweep.
    ///
    /// # Errors
    ///
    /// Returns the first transport error; sources already collected are kept.
    pub async fn refresh(&self) -> Result<(), ConduitError> {
        let inner = Arc::clone(&self.inner);

        blocking(move || inner.refresh()).await
    }

    /// Waits for the next change in the set of visible sources.
    ///
    /// Ends when the discovery is dropped.
    pub async fn next_event(&mut self) -> Option<DiscoveryEvent> {
        self.events.recv().await
    }
}

/// Publishes a named source from an async task.
pub struct AsyncSender {
    inner: Arc<Sender>,
    wake: Option<Arc<Notify>>,
}

impl AsyncSender {
    /// Creates a source with the given name.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] for an empty name or an empty set of
    /// media kinds, and [`ConduitError::BackendUnavailable`] when the requested
    /// transport is not compiled in.
    pub async fn create(
        name: impl Into<String>,
        kinds: Kinds,
        config: SenderConfig,
    ) -> Result<Self, ConduitError> {
        let name = name.into();

        blocking(move || Sender::create(&name, kinds, config))
            .await
            .map(Self::wrap)
    }

    /// Builds a sender around an already-open transport sink.
    #[doc(hidden)]
    pub fn from_sink(
        sink: Arc<dyn MediaSink>,
        name: impl Into<String>,
        kinds: Kinds,
        transport: Transport,
    ) -> Self {
        Self::wrap(Sender::from_parts(sink, name.into(), kinds, transport))
    }

    /// The synchronous sender behind this wrapper.
    pub fn sender(&self) -> &Sender {
        &self.inner
    }

    /// The name other machines see.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// The counters for this source.
    pub fn statistics(&self) -> Statistics {
        self.inner.statistics()
    }

    /// Ends the session now rather than when the value is dropped.
    pub fn close(&self) {
        self.inner.close();
    }

    /// Offers a picture, waiting for room when the network is behind.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Backpressure`] when room does not appear within a
    /// few seconds, and [`ConduitError::Unsupported`] when this transport does
    /// not carry video.
    pub async fn send_video(&self, frame: VideoFrame) -> Result<(), ConduitError> {
        self.retry(|| self.inner.send_video(frame.clone())).await
    }

    /// Offers a block of audio, waiting for room when the network is behind.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Backpressure`] when room does not appear within a
    /// few seconds, and [`ConduitError::Unsupported`] when this transport does
    /// not carry audio.
    pub async fn send_audio(&self, frame: AudioFrame) -> Result<(), ConduitError> {
        self.retry(|| self.inner.send_audio(frame.clone())).await
    }

    /// Publishes metadata such as titles and tally.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when this transport carries no
    /// metadata.
    pub async fn set_metadata(&self, metadata: &Metadata) -> Result<(), ConduitError> {
        self.inner.set_metadata(metadata)
    }

    fn wrap(inner: Sender) -> Self {
        let notify = Arc::new(Notify::new());
        let installed = inner.set_notifier(Arc::new(Wakeup(Arc::clone(&notify))));

        Self {
            inner: Arc::new(inner),
            wake: installed.then_some(notify),
        }
    }

    async fn retry(
        &self,
        mut attempt: impl FnMut() -> Result<(), ConduitError>,
    ) -> Result<(), ConduitError> {
        let deadline = Instant::now() + BACKPRESSURE_BUDGET;

        loop {
            match attempt() {
                Err(ConduitError::Backpressure) => {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        return Err(ConduitError::Backpressure);
                    };

                    self.wait_for_room(remaining).await;
                }
                other => return other,
            }
        }
    }

    async fn wait_for_room(&self, remaining: Duration) {
        match &self.wake {
            Some(notify) => {
                let _ = tokio::time::timeout(remaining, notify.notified()).await;
            }
            None => tokio::time::sleep(FALLBACK_POLL).await,
        }
    }
}

/// Reads media from a source from an async task.
///
/// [`AsyncReceiver::recv`] returns whatever arrives next. The typed helpers skip
/// events of other kinds and keep them for the next call, so asking for video
/// never discards audio.
pub struct AsyncReceiver {
    inner: Arc<Receiver>,
    wake: Option<Arc<Notify>>,
}

impl AsyncReceiver {
    /// Opens a source.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::BackendUnavailable`] when the source's transport
    /// is not compiled in, and the transport's own error when the session cannot
    /// be established.
    pub async fn open(id: SourceId, config: ReceiverConfig) -> Result<Self, ConduitError> {
        blocking(move || Receiver::open(id, config))
            .await
            .map(Self::wrap)
    }

    /// Builds a receiver around an already-open transport source.
    #[doc(hidden)]
    pub fn from_source(source: Arc<dyn MediaSource>, id: SourceId) -> Self {
        Self::wrap(Receiver::from_parts(source, id))
    }

    /// The synchronous receiver behind this wrapper.
    pub fn receiver(&self) -> &Receiver {
        &self.inner
    }

    /// The source being read.
    pub fn source(&self) -> &SourceId {
        self.inner.source()
    }

    /// The counters for this source.
    pub fn statistics(&self) -> Statistics {
        self.inner.statistics()
    }

    /// Signals tally to the source.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport has no tally.
    pub fn set_tally(&self, on: bool) -> Result<(), ConduitError> {
        self.inner.set_tally(on)
    }

    /// Ends the session now rather than when the value is dropped.
    pub fn close(&self) {
        self.inner.close();
    }

    /// Waits up to `timeout` for the next event of any kind.
    pub async fn recv(&self, timeout: Duration) -> Option<Event> {
        if let Some(event) = self.inner.take_deferred() {
            return Some(event);
        }

        self.wait_any(timeout).await
    }

    /// Waits up to `timeout` for the next picture.
    ///
    /// Events of other kinds are kept for the next call.
    pub async fn recv_video(&self, timeout: Duration) -> Option<VideoFrame> {
        self.find(timeout, |event| match event {
            Event::Video(frame) => Some(frame.clone()),
            _ => None,
        })
        .await
    }

    /// Waits up to `timeout` for the next block of audio.
    ///
    /// Events of other kinds are kept for the next call.
    pub async fn recv_audio_timeout(&self, timeout: Duration) -> Option<AudioFrame> {
        self.find(timeout, |event| match event {
            Event::Audio(frame) => Some(frame.clone()),
            _ => None,
        })
        .await
    }

    fn wrap(inner: Receiver) -> Self {
        let notify = Arc::new(Notify::new());
        let installed = inner.set_notifier(Arc::new(Wakeup(Arc::clone(&notify))));

        Self {
            inner: Arc::new(inner),
            wake: installed.then_some(notify),
        }
    }

    async fn wait_any(&self, timeout: Duration) -> Option<Event> {
        if let Some(event) = self.inner.source_try_recv() {
            return Some(event);
        }

        match &self.wake {
            Some(notify) => {
                let arrived = async {
                    loop {
                        if let Some(event) = self.inner.source_try_recv() {
                            return Some(event);
                        }

                        notify.notified().await;
                    }
                };

                tokio::time::timeout(timeout, arrived).await.ok().flatten()
            }
            None => {
                let inner = Arc::clone(&self.inner);

                tokio::task::spawn_blocking(move || inner.source_recv(timeout))
                    .await
                    .ok()
                    .flatten()
            }
        }
    }

    async fn find<T>(&self, timeout: Duration, pick: impl Fn(&Event) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + timeout;

        loop {
            let mut leftover = Vec::new();
            let mut found = None;

            while let Some(event) = self.inner.take_deferred() {
                match pick(&event) {
                    Some(value) => {
                        found = Some(value);
                        break;
                    }
                    None => leftover.push(event),
                }
            }

            for event in leftover {
                self.inner.defer(event);
            }

            if let Some(value) = found {
                return Some(value);
            }

            let remaining = deadline.checked_duration_since(Instant::now())?;

            match self.wait_any(remaining).await {
                Some(event) => match pick(&event) {
                    Some(value) => return Some(value),
                    None => self.inner.defer(event),
                },
                None => return None,
            }
        }
    }
}
