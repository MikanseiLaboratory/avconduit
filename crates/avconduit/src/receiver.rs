//! Reading media from a source.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(feature = "async")]
use avconduit_core::Notifier;
use avconduit_core::{
    AudioFrame, ConduitError, Event, KvmEvent, MediaSource, PeerInfo, PictureInfo, PixelFormat,
    ReceiverConfig, SourceId, Statistics, StreamQuality, TallyState, Transport, VideoFrame,
};

/// How many events may be held back while the caller asks for a specific kind.
const DEFERRED_LIMIT: usize = 64;

/// Reads media from a source.
///
/// [`Receiver::recv`] returns whatever arrives next. The typed helpers
/// ([`Receiver::recv_video`], [`Receiver::recv_audio_timeout`]) skip events of
/// other kinds and keep them for the next [`Receiver::recv`], so asking for
/// video never discards audio. [`Receiver::recv_video_into`] is the same request
/// as [`Receiver::recv_video`], with the pixels written into a slice the caller
/// lends instead of a frame the transport allocates; the transport's decode scratch
/// is still allocated per picture.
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

    /// Signals the program tally to the source, with preview off.
    ///
    /// This is the one-flag form kept for callers that only drive program: it is
    /// equivalent to [`Receiver::set_tally_state`]`(on, false)`, so it also clears
    /// the preview tally. Use [`Receiver::set_tally_state`] to set the two flags
    /// independently.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport has no tally.
    pub fn set_tally(&self, on: bool) -> Result<(), ConduitError> {
        self.source.set_tally(on)
    }

    /// Signals the program and preview tallies to the source independently.
    ///
    /// The two flags travel in one tally document (`control.md` §3.7), so setting
    /// one does not require clearing the other. The source combines the tally of
    /// every connected receiver with a logical OR per flag and echoes the result
    /// back; read it through [`Receiver::peer_info`] or [`Receiver::tally_state`].
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot carry the
    /// requested tally, [`ConduitError::Disconnected`] when the session is gone,
    /// and the transport's own error when the message cannot be written.
    pub fn set_tally_state(&self, program: bool, preview: bool) -> Result<(), ConduitError> {
        self.source.set_tally_state(program, preview)
    }

    /// The tally state the source last echoed to this receiver.
    ///
    /// This is the source's combined tally across every connected receiver, not
    /// only this receiver's own request. [`TallyState::OFF`] until an echo arrives
    /// and for a transport that reports no peer information.
    pub fn tally_state(&self) -> TallyState {
        self.peer_info().map_or(TallyState::OFF, |info| {
            TallyState::new(info.on_program, info.on_preview)
        })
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

    /// Sends one keyboard or pointer event to the source.
    ///
    /// The event travels as an ordinary kind-3 control document on the connection
    /// this receiver already has; nothing new is dialled and the media path keeps
    /// running. A source that did not advertise remote input ignores the event, so a
    /// caller that wants a refusal should read
    /// [`Receiver::peer_info`] and check the capability first.
    ///
    /// What this does not support: there is no wheel event, key codes are the ASCII
    /// codes the capture showed, and only the two pointer buttons the capture showed
    /// are represented. A caller that presses a key or button must send its release:
    /// the library does not invent one when the session ends. The gaps are recorded
    /// in `docs/protocol/kvm.md` §2.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the session is gone, and the
    /// transport's own error when the write fails.
    pub fn send_kvm(&self, event: KvmEvent) -> Result<(), ConduitError> {
        self.source.send_kvm(&event)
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

    /// Waits up to `timeout` for the next picture and writes it into `out`.
    ///
    /// This is [`Receiver::recv_video`] without the frame allocation. The transport
    /// converts the decoded picture straight into the slice the caller lends and
    /// returns a [`PictureInfo`] describing what it wrote, so a loop that reuses one
    /// buffer — a player uploading to a texture, a recorder writing into a mapped
    /// file, a test measuring delivery — allocates nothing per picture for the
    /// delivery itself.
    ///
    /// What is still allocated is the transport's own decode scratch: the planes the
    /// decoder produces for every picture are not pooled, and this call does not
    /// change that. Only the second buffer the ordinary path builds, converts into and
    /// hands over as a [`VideoFrame`] is skipped.
    ///
    /// The picture is written as tightly packed RGBA8. `out` has to hold all of it: a
    /// slice that is too small is refused with [`ConduitError::BufferTooSmall`] before
    /// anything is written, so a picture is reported rather than truncated and the
    /// slice never receives a partial one. The refused picture is consumed by the call
    /// rather than kept for a retry, so a caller that resizes asks for the next
    /// picture. A picture that fits is written whole, and the [`PictureInfo`] reports
    /// its true width, height and stride — a caller that planned for one size checks
    /// those fields instead of assuming the picture that arrived has the planned
    /// size.
    ///
    /// The return value follows [`Receiver::recv`]: `Ok(None)` means nothing arrived
    /// within `timeout`. Events of other kinds are kept for the next call. A picture
    /// this receiver is already holding back for another typed helper (a
    /// [`Receiver::recv_audio_timeout`] that saw video first) is delivered here from
    /// its shared buffer rather than left behind.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Unsupported`] when the transport cannot decode into a
    /// caller's buffer — the audio transport and a test double report this — and the
    /// transport's own error when the conversion fails.
    pub fn recv_video_into(
        &self,
        timeout: Duration,
        out: &mut [u8],
    ) -> Result<Option<PictureInfo>, ConduitError> {
        // A picture held back while another typed helper waited for a different kind
        // is still one the caller paid to receive; copy it into the buffer rather than
        // waiting for a new one to arrive.
        if let Some(frame) = self.take_deferred_video() {
            return frame_into(&frame, out).map(Some);
        }

        self.source.recv_video_into(timeout, out)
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

    /// Takes a picture an earlier call held back while it waited for another kind.
    fn take_deferred_video(&self) -> Option<VideoFrame> {
        let mut deferred = lock(&self.deferred);
        let index = deferred
            .iter()
            .position(|event| matches!(event, Event::Video(_)))?;

        match deferred.remove(index) {
            Some(Event::Video(frame)) => Some(frame),
            _ => None,
        }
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

/// Copies one picture the receiver already holds into the caller's own slice.
///
/// A held-back picture has already been converted, so there is no conversion left to
/// skip; only the copy into the caller's memory remains, and it allocates nothing.
fn frame_into(frame: &VideoFrame, out: &mut [u8]) -> Result<PictureInfo, ConduitError> {
    if frame.format() != PixelFormat::Rgba8 {
        return Err(ConduitError::Unsupported(
            "delivering a picture in a layout other than RGBA8 into a caller's buffer",
        ));
    }

    let width = frame.width();
    let height = frame.height();
    let stride = (width as usize)
        .checked_mul(PixelFormat::Rgba8.bytes_per_pixel())
        .ok_or(ConduitError::Invalid("picture row size overflows"))?;
    let needed = stride
        .checked_mul(height as usize)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;
    let available = out.len();
    let target = out
        .get_mut(..needed)
        .ok_or(ConduitError::BufferTooSmall { needed, available })?;

    for y in 0..height {
        let row = frame.row(y);
        let start = y as usize * stride;
        target[start..start + row.len()].copy_from_slice(row);
    }

    Ok(PictureInfo {
        format: PixelFormat::Rgba8,
        width,
        height,
        stride,
        pts: frame.pts(),
        color: frame.color(),
        bit_depth: frame.bit_depth(),
        declared_bit_depth: frame.declared_bit_depth(),
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
