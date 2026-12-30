//! Running the stack inside an async runtime.
//!
//! The wrappers are thin. They hold the same [`crate::Sender`],
//! [`crate::Receiver`] and [`crate::Discovery`] the blocking API uses, and turn
//! "wait for something" into a future. Nothing here changes how a transport
//! behaves, so both styles share one code path and cannot drift apart, and
//! nothing here names a runtime: the same types run on `tokio`, `async-std`,
//! `smol` or any other executor that polls `std` futures.
//!
//! Waking up works without the transports knowing about the executor: a
//! transport that reports [`avconduit_core::MediaSource::supports_notifier`]
//! calls the [`Notifier`] it was given, and the wrapper turns that call into a
//! task wake through the [`Waker`] it parked for exactly that purpose. A
//! transport that does not report it falls back to running the blocking call on
//! a thread of its own, which is slower but never wrong.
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

use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use async_channel::Receiver as EventStream;
use avconduit_core::{
    AudioFrame, ConduitError, DiscoveryConfig, Event, Kinds, MediaSink, MediaSource, Metadata,
    Notifier, PeerInfo, ReceiverConfig, SenderConfig, SourceId, SourceInfo, Statistics,
    StreamQuality, TallyState, Transport, VideoFrame,
};
use futures_timer::Delay;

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

/// A transport's "look again", turned into a task wake.
///
/// The notification flag and the parked wakers live under one lock, so a
/// transport cannot deliver a notification in the gap between the waiter's
/// "is there anything?" check and its park: either the waiter sees the flag on
/// its next poll and checks again, or it registered a waker first and the
/// transport wakes it. No side spins.
struct Wake {
    state: Mutex<WakeState>,
}

/// What [`Wake`] knows at any moment.
#[derive(Default)]
struct WakeState {
    /// A notification that arrived while no task was parked.
    notified: bool,
    /// The tasks parked on this wakeup, one waker per task.
    waiters: Vec<Waker>,
}

impl Wake {
    /// Builds a wakeup with nothing parked and nothing pending.
    fn new() -> Self {
        Self {
            state: Mutex::new(WakeState::default()),
        }
    }

    /// Records a notification and wakes every parked task.
    fn signal(&self) {
        // Wake after releasing the lock: a waker belongs to the executor, and
        // some executors do a little work inside `wake`.
        let waiters: Vec<Waker> = {
            let mut state = lock(&self.state);
            state.notified = true;
            std::mem::take(&mut state.waiters)
        };

        for waker in waiters {
            waker.wake();
        }
    }

    /// Returns a future that completes on the next notification.
    ///
    /// A notification that arrived before the future was polled completes it on
    /// the first poll, which is what lets the caller check its queue and then
    /// wait without racing the transport.
    fn wait(&self) -> Wait<'_> {
        Wait {
            wake: self,
            registered: None,
        }
    }
}

impl Notifier for Wake {
    fn notify(&self) {
        self.signal();
    }
}

/// The future returned by [`Wake::wait`].
struct Wait<'a> {
    wake: &'a Wake,
    /// The waker this future has in [`WakeState::waiters`], so dropping the
    /// future can take it back out instead of leaving a stale entry behind.
    registered: Option<Waker>,
}

impl Future for Wait<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut state = lock(&this.wake.state);

        if state.notified {
            state.notified = false;
            this.registered = None;

            return Poll::Ready(());
        }

        // An executor may hand out a fresh waker on a later poll; replace the
        // one this future registered instead of accumulating entries.
        if let Some(previous) = this.registered.take() {
            state.waiters.retain(|waker| !waker.will_wake(&previous));
        }

        state.waiters.push(cx.waker().clone());
        this.registered = Some(cx.waker().clone());

        Poll::Pending
    }
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        let Some(previous) = self.registered.take() else {
            return;
        };

        lock(&self.wake.state)
            .waiters
            .retain(|waker| !waker.will_wake(&previous));
    }
}

/// Runs `work` until it finishes or `limit` elapses.
///
/// The clock is the executor-agnostic one from `futures-timer`, which sleeps on
/// a thread it owns; nothing here polls the clock or the future in a loop.
async fn within<F>(limit: Duration, work: F) -> Option<F::Output>
where
    F: Future,
{
    let mut work = pin!(work);
    let mut timer = pin!(Delay::new(limit));

    poll_fn(|cx| {
        if let Poll::Ready(value) = work.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }

        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Runs a synchronous call on a thread of its own and hands back its result.
///
/// The executor is never blocked. The cost is one thread, which is why this is
/// used for session setup and sweeps rather than the media path. If the thread
/// panics, its sender disappears and the waiting side reports
/// [`ConduitError::Transport`] instead of hanging.
async fn blocking<T, F>(work: F) -> Result<T, ConduitError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ConduitError> + Send + 'static,
{
    let (sender, receiver) = async_channel::bounded(1);

    std::thread::Builder::new()
        .name("avconduit-blocking".to_owned())
        .spawn(move || {
            // The caller may already have dropped the future; there is nobody
            // left to report to.
            let _ = sender.send_blocking(work());
        })
        .map_err(ConduitError::Io)?;

    receiver
        .recv()
        .await
        .map_err(|_| ConduitError::Transport("blocking task failed".to_owned()))?
}

/// Watches sources from an async task.
pub struct AsyncDiscovery {
    inner: Arc<Discovery>,
    events: EventStream<DiscoveryEvent>,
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
        let (sender, events) = async_channel::bounded(64);

        std::thread::Builder::new()
            .name("avconduit-discovery-events".to_owned())
            .spawn(move || {
                while let Ok(event) = subscription.recv() {
                    if sender.send_blocking(event).is_err() {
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
        self.events.recv().await.ok()
    }
}

/// Publishes a named source from an async task.
pub struct AsyncSender {
    inner: Arc<Sender>,
    wake: Option<Arc<Wake>>,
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

    /// The stream the source is encoding right now.
    pub fn stream_quality(&self) -> StreamQuality {
        self.inner.stream_quality()
    }

    /// The combined tally of every receiver connected to this source.
    ///
    /// Each flag is the logical OR of that flag across the connected receivers,
    /// which is the same combination the source echoes back to them
    /// (`control.md` §3.7). A receiver that leaves stops contributing, and
    /// [`TallyState::OFF`] is reported while no receiver has set a tally or when
    /// the transport carries no tally.
    pub fn tally_state(&self) -> TallyState {
        self.inner.tally_state()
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

    /// Offers a block of audio in the lossless float payload, waiting for room when
    /// the network is behind.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Backpressure`] when room does not appear within a few
    /// seconds, [`ConduitError::Unsupported`] when this transport cannot carry the
    /// lossless payload, and [`ConduitError::Invalid`] when the geometry breaks the
    /// protocol's bounds.
    pub async fn send_lossless_audio(&self, frame: AudioFrame) -> Result<(), ConduitError> {
        self.retry(|| self.inner.send_lossless_audio(frame.clone()))
            .await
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
        let wake = Arc::new(Wake::new());
        let installed = inner.set_notifier(Arc::clone(&wake) as Arc<dyn Notifier>);

        Self {
            inner: Arc::new(inner),
            wake: installed.then_some(wake),
        }
    }

    async fn retry(
        &self,
        mut attempt: impl FnMut() -> Result<(), ConduitError>,
    ) -> Result<(), ConduitError> {
        let started = Instant::now();

        loop {
            match attempt() {
                Err(ConduitError::Backpressure) => {
                    let Some(remaining) = BACKPRESSURE_BUDGET.checked_sub(started.elapsed()) else {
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
            Some(wake) => {
                let _ = within(remaining, wake.wait()).await;
            }
            None => Delay::new(FALLBACK_POLL).await,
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
    wake: Option<Arc<Wake>>,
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

    /// What the source has told us about itself: its name, what it can do, and the
    /// tally echo it last sent.
    ///
    /// Available once the source's opening messages have arrived; `None` before that
    /// and for a transport that does not report it.
    pub fn peer_info(&self) -> Option<PeerInfo> {
        self.inner.peer_info()
    }

    /// Signals the program tally to the source, with preview off.
    ///
    /// This is the one-flag form kept for callers that only drive program: it is
    /// equivalent to [`AsyncReceiver::set_tally_state`]`(on, false)`, so it also
    /// clears the preview tally. Use [`AsyncReceiver::set_tally_state`] to set the
    /// two flags independently.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport has no tally.
    pub fn set_tally(&self, on: bool) -> Result<(), ConduitError> {
        self.inner.set_tally(on)
    }

    /// Signals the program and preview tallies to the source independently.
    ///
    /// The two flags travel in one tally document (`control.md` §3.7), so setting
    /// one does not require clearing the other. The source combines the tally of
    /// every connected receiver with a logical OR per flag and echoes the result
    /// back; read it through [`AsyncReceiver::peer_info`] or
    /// [`AsyncReceiver::tally_state`].
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot carry the
    /// requested tally, [`ConduitError::Disconnected`] when the session is gone,
    /// and the transport's own error when the message cannot be written.
    pub fn set_tally_state(&self, program: bool, preview: bool) -> Result<(), ConduitError> {
        self.inner.set_tally_state(program, preview)
    }

    /// The tally state the source last echoed to this receiver.
    ///
    /// This is the source's combined tally across every connected receiver, not
    /// only this receiver's own request. [`TallyState::OFF`] until an echo arrives
    /// and for a transport that reports no peer information.
    pub fn tally_state(&self) -> TallyState {
        self.inner.tally_state()
    }

    /// Asks the running source for the full or the reduced stream, mid-session.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot change quality,
    /// and the transport's own error when the request cannot be written.
    pub fn request_quality(&self, quality: StreamQuality) -> Result<(), ConduitError> {
        self.inner.request_quality(quality)
    }

    /// The quality this receiver last asked for.
    pub fn requested_quality(&self) -> StreamQuality {
        self.inner.requested_quality()
    }

    /// Asks the running source for a keyframe.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot pass the
    /// request on.
    pub fn request_keyframe(&self) -> Result<(), ConduitError> {
        self.inner.request_keyframe()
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
        let wake = Arc::new(Wake::new());
        let installed = inner.set_notifier(Arc::clone(&wake) as Arc<dyn Notifier>);

        Self {
            inner: Arc::new(inner),
            wake: installed.then_some(wake),
        }
    }

    async fn wait_any(&self, limit: Duration) -> Option<Event> {
        if let Some(event) = self.inner.source_try_recv() {
            return Some(event);
        }

        match &self.wake {
            Some(wake) => {
                let arrived = async {
                    loop {
                        if let Some(event) = self.inner.source_try_recv() {
                            return Some(event);
                        }

                        wake.wait().await;
                    }
                };

                within(limit, arrived).await.flatten()
            }
            None => {
                let inner = Arc::clone(&self.inner);

                blocking(move || Ok(inner.source_recv(limit)))
                    .await
                    .ok()
                    .flatten()
            }
        }
    }

    async fn find<T>(&self, timeout: Duration, pick: impl Fn(&Event) -> Option<T>) -> Option<T> {
        let started = Instant::now();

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

            let remaining = timeout.checked_sub(started.elapsed())?;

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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
