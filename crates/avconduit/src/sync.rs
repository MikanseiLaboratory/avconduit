//! Pairing audio with pictures on one clock.
//!
//! Pictures and audio arrive on separate paths and drift apart in the caller's
//! hands: audio has no idea which picture it belongs to, and a picture that is
//! handed out the moment it arrives has already missed the audio that follows it.
//! A [`SyncedReceiver`] reads a [`Receiver`] continuously, holds each picture in a
//! small buffer for a fixed latency, and releases it together with the audio that
//! shares its place on the clock.
//!
//! # The clock
//!
//! Both media carry a timestamp from the source: 100 ns units since the Unix epoch,
//! the same unit the wire uses and also the domain of [`Duration`] since that epoch.
//! A picture is released once it is `latency` old on that clock, so an audio block
//! that arrives slightly after it still finds it in the buffer. The clock the buffer
//! compares against is the later of the newest incoming timestamp and the local
//! clock, since both are measured from the same epoch: a live source sets it by its
//! own timestamps, and a stream that runs faster than real time is aged out by the
//! local clock instead of waiting for timestamps that will never catch up.
//!
//! # Pairing
//!
//! An audio block belongs to the picture whose timestamp is the latest one at or
//! before the block's own timestamp, within the buffer. Blocks that arrive before
//! any picture wait for the first one rather than being lost. Holding a picture for
//! `latency` is what gives the block that arrives a moment late the chance to be
//! attached before the picture goes out.
//!
//! A stream that carries audio and no picture at all would wait for a picture that is
//! never coming, so it has a way out: while no picture has been seen, a block that has
//! waited its `latency` on the clock is released on its own in a
//! [`SyncedFrame::AudioOnly`]. As soon as a picture does arrive, the pairing rule above
//! takes over again unchanged.
//!
//! # Bounds
//!
//! Pictures and audio blocks each have a cap ([`SyncedReceiver::MAX_PICTURES`] and
//! [`SyncedReceiver::MAX_AUDIO_BLOCKS`]); when it is reached the oldest is dropped
//! and counted. Once pictures have started, audio that falls more than `latency`
//! behind the clock can no longer belong to a picture still to come and is also
//! dropped and counted, so a stalled consumer costs a bounded amount of memory and a
//! visible counter rather than an unbounded queue. With no picture at all, audio that
//! reaches its `latency` is delivered alone instead of being dropped, so an audio-only
//! stream keeps every block until its own cap forces the oldest out.
//! [`SyncedReceiver::statistics`] reports the delivered pairs, the released blocks and
//! the counts of what was dropped.
//!
//! Compressed pictures, compressed audio (already encoded by the sender) and metadata
//! documents are passed through in a [`SyncedFrame`] without being paired with audio,
//! because their timing is the caller's business. Connection state changes are passed
//! through the same way.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use avconduit_core::{
    AudioFrame, EncodedAudio, EncodedFrame, Event, KvmEvent, Metadata, State, Statistics,
    StreamStats, VideoFrame,
};

use crate::receiver::Receiver;

/// How many events one call moves out of the receiver before looking at the buffer.
///
/// It bounds the work a single [`SyncedReceiver::recv`] does and, with the output
/// check at the top of that call, keeps the internal queue from growing across
/// calls when the caller is late.
const INGEST_BATCH: usize = 256;

/// The shortest wait worth asking for, so a picture that is due right now does not
/// turn the loop into a spin.
const MIN_WAIT: Duration = Duration::from_millis(1);

/// The longest wait when neither the caller's deadline nor a pending picture
/// bounds it.
const MAX_WAIT: Duration = Duration::from_secs(1);

/// One picture together with the audio that belongs with it, or a pass-through
/// event.
#[derive(Clone, Debug)]
pub enum SyncedFrame {
    /// A decoded picture and the audio blocks paired with it.
    ///
    /// The blocks are in the order they arrived; the slice is empty when no audio
    /// belongs to this picture.
    Picture {
        /// The picture.
        picture: VideoFrame,
        /// The audio blocks whose timestamps fall between this picture and the next
        /// one.
        audio: Vec<AudioFrame>,
    },

    /// Audio released on its own, because no picture has arrived to pair it with.
    ///
    /// This is how a stream that carries audio and no picture at all delivers its
    /// blocks, and how a stream whose pictures start later delivers the blocks that
    /// waited their `latency` before the first picture came. The blocks are in the
    /// order they arrived; a stamped block is released once it is at least `latency`
    /// old on the clock, and an unstamped one goes out at once, as an unstamped
    /// picture does.
    AudioOnly(Vec<AudioFrame>),

    /// A compressed access unit, passed through without pairing.
    Encoded(EncodedFrame),

    /// A compressed audio access unit, passed through without pairing.
    EncodedAudio(EncodedAudio),

    /// A metadata document, passed through without pairing.
    Metadata(Metadata),

    /// A remote-input event, passed through without pairing.
    ///
    /// A receiver does not normally see input events — they travel from a receiver
    /// to a source — but the event type is shared, so a transport that reports one
    /// here is passed through rather than dropped.
    Kvm(KvmEvent),

    /// A change of connection state, passed through.
    State(State),
}

impl SyncedFrame {
    /// The picture, when this frame is a decoded picture.
    pub fn picture(&self) -> Option<&VideoFrame> {
        match self {
            Self::Picture { picture, .. } => Some(picture),
            _ => None,
        }
    }

    /// The audio carried by this frame: the blocks paired with a picture, or the
    /// blocks released on their own; empty for anything else.
    pub fn audio(&self) -> &[AudioFrame] {
        match self {
            Self::Picture { audio, .. } | Self::AudioOnly(audio) => audio,
            _ => &[],
        }
    }

    /// The audio released on its own, when this frame is audio-only.
    pub fn audio_only(&self) -> Option<&[AudioFrame]> {
        match self {
            Self::AudioOnly(audio) => Some(audio),
            _ => None,
        }
    }

    /// The compressed access unit, when this frame is one.
    pub fn encoded(&self) -> Option<&EncodedFrame> {
        match self {
            Self::Encoded(frame) => Some(frame),
            _ => None,
        }
    }

    /// The compressed audio access unit, when this frame is one.
    pub fn encoded_audio(&self) -> Option<&EncodedAudio> {
        match self {
            Self::EncodedAudio(unit) => Some(unit),
            _ => None,
        }
    }

    /// The metadata document, when this frame is one.
    pub fn metadata(&self) -> Option<&Metadata> {
        match self {
            Self::Metadata(metadata) => Some(metadata),
            _ => None,
        }
    }

    /// The state change, when this frame is one.
    pub fn state(&self) -> Option<State> {
        match self {
            Self::State(state) => Some(*state),
            _ => None,
        }
    }
}

/// A receiver that hands out pictures paired with their audio on one clock.
///
/// Pictures and audio arrive on separate paths and drift apart in the caller's
/// hands. This wrapper reads the inner [`Receiver`] continuously, holds each picture
/// for `latency`, and releases it together with the audio that shares its place on
/// the clock, so the caller can present both streams from one timeline.
///
/// # Pairing
///
/// An audio block belongs to the picture whose timestamp is the latest one at or
/// before the block's own timestamp, within the buffer. Blocks that arrive before
/// any picture wait for the first one rather than being lost. A picture is released
/// once it is `latency` old on the wire clock — 100 ns units since the Unix epoch,
/// the same unit the media carry — which gives a block that arrives a moment after
/// its picture the chance to be attached. The clock the buffer compares against is
/// the later of the newest incoming timestamp and the local clock: both are measured
/// from that epoch, so a live source sets it by its own timestamps, while a stream
/// that runs faster than real time is aged out by the local clock instead of waiting
/// for timestamps that will never catch up.
///
/// A stream that never sends a picture would leave its blocks waiting forever, so
/// while no picture has been seen, a block that has waited its `latency` on that same
/// clock is released on its own as [`SyncedFrame::AudioOnly`]. Once a picture does
/// arrive, the pairing rule above is what holds again, unchanged.
///
/// # Bounds
///
/// Pictures and audio blocks are each capped ([`MAX_PICTURES`](Self::MAX_PICTURES)
/// and [`MAX_AUDIO_BLOCKS`](Self::MAX_AUDIO_BLOCKS)); the oldest is dropped and
/// counted when a cap is reached. Once pictures have started, audio that is more
/// than `latency` behind the clock can no longer belong to a picture still to come
/// and is dropped and counted as well, so a stalled consumer costs a bounded amount
/// of memory and a visible counter. With no picture at all the audio is released
/// instead of dropped, so an audio-only stream keeps what it sends until its own cap
/// is reached. [`statistics`](Self::statistics) reports the delivered pairs, the
/// released blocks and both drop counts.
///
/// Compressed pictures, compressed audio and metadata documents pass through without
/// being paired with audio, and connection state changes pass through the same way,
/// because their timing is the caller's business.
pub struct SyncedReceiver {
    /// The stream being read.
    receiver: Receiver,

    /// How long a picture is held before it is released.
    latency: Duration,

    /// The pictures, the audio and the frames ready to hand out.
    buffer: Mutex<Buffer>,
}

impl SyncedReceiver {
    /// The most pictures the buffer holds before the oldest is dropped.
    pub const MAX_PICTURES: usize = 64;

    /// The most audio blocks the buffer holds before the oldest is dropped.
    pub const MAX_AUDIO_BLOCKS: usize = 256;

    /// Wraps `receiver`, holding every picture for `latency` before releasing it.
    ///
    /// `latency` is the buffer's target depth on the wire clock: the longer it is,
    /// the more jitter it absorbs and the later the caller sees a picture. A
    /// picture is released together with the audio whose timestamp is at or before
    /// the next picture's, so audio that arrives within `latency` of its picture
    /// still reaches the caller attached to it.
    pub fn new(receiver: Receiver, latency: Duration) -> Self {
        Self {
            receiver,
            latency,
            buffer: Mutex::new(Buffer::default()),
        }
    }

    /// The receiver this one reads from.
    ///
    /// This is how a caller still reaches the transport's own counters, tally and
    /// peer information.
    pub fn receiver(&self) -> &Receiver {
        &self.receiver
    }

    /// How long a picture is held before it is released.
    pub fn latency(&self) -> Duration {
        self.latency
    }

    /// Waits up to `timeout` for the next synchronised frame.
    ///
    /// Returns a picture with its audio as soon as one is due, audio released on its
    /// own once it has waited its `latency` with no picture in sight, a compressed
    /// picture or metadata document as soon as it arrives, or the next state change.
    /// `None` means the timeout expired.
    pub fn recv(&self, timeout: Duration) -> Option<SyncedFrame> {
        // Hand out anything already released before reading more: a caller that is
        // slower than the stream must not make the queue grow.
        if let Some(frame) = lock(&self.buffer).pop() {
            return Some(frame);
        }

        let deadline = Instant::now().checked_add(timeout);

        loop {
            let mut ingested = 0;

            while ingested < INGEST_BATCH {
                let Some(event) = self.receiver.recv(Duration::ZERO) else {
                    break;
                };

                lock(&self.buffer).accept(event);
                ingested += 1;
            }

            {
                let mut buffer = lock(&self.buffer);
                buffer.release(self.latency, wall_clock());

                if let Some(frame) = buffer.pop() {
                    return Some(frame);
                }
            }

            let now = Instant::now();
            let remaining = match deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(now);

                    if remaining.is_zero() {
                        return None;
                    }

                    Some(remaining)
                }
                None => None,
            };

            let until = lock(&self.buffer).until_due(self.latency, wall_clock());
            let wait = until.map_or(MAX_WAIT, |until| until.max(MIN_WAIT));
            let wait = remaining.map_or(wait, |remaining| wait.min(remaining));
            let started = Instant::now();

            match self.receiver.recv(wait) {
                Some(event) => lock(&self.buffer).accept(event),
                None => {
                    // A source that answers "nothing" before its timeout would spin;
                    // sleep out the rest so a closed session costs no CPU.
                    let waited = started.elapsed();

                    if waited < wait {
                        std::thread::sleep(wait - waited);
                    }
                }
            }
        }
    }

    /// The counters for the synchroniser's own deliveries and drops.
    ///
    /// A delivered pair counts once under `video.frames`, and the audio attached to
    /// it counts under `audio.frames`; audio released on its own counts under
    /// `audio.frames` too. What the buffer had to drop counts under the matching
    /// `dropped` fields. The transport's own counters stay available through
    /// [`SyncedReceiver::receiver`].
    pub fn statistics(&self) -> Statistics {
        lock(&self.buffer).statistics()
    }
}

impl std::fmt::Debug for SyncedReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncedReceiver")
            .field("source", self.receiver.source())
            .field("latency", &self.latency)
            .finish_non_exhaustive()
    }
}

/// A picture held until it is old enough to be handed out.
struct PendingPicture {
    /// The wire timestamp, or `None` when the source did not stamp the picture.
    pts: Option<Duration>,

    /// The picture itself.
    frame: VideoFrame,
}

/// An audio block waiting for the picture it belongs to.
struct PendingAudio {
    /// The wire timestamp, or `None` when the source did not stamp the block.
    pts: Option<Duration>,

    /// The block itself.
    frame: AudioFrame,
}

/// The pictures, the audio and the frames ready to hand out.
#[derive(Default)]
struct Buffer {
    /// Pictures not yet released, oldest first.
    pictures: VecDeque<PendingPicture>,

    /// Audio not yet paired, oldest first.
    audio: VecDeque<PendingAudio>,

    /// Frames ready to hand to the caller, in the order they were finished.
    output: VecDeque<SyncedFrame>,

    /// The newest timestamp seen on the incoming stream.
    newest: Option<Duration>,

    /// Whether any picture has arrived, so the horizon can be judged.
    seen_picture: bool,

    /// Pairs handed to the caller.
    delivered_pictures: u64,

    /// Audio blocks handed to the caller.
    delivered_audio: u64,

    /// Pictures dropped because the buffer was full.
    dropped_pictures: u64,

    /// Audio blocks dropped because the buffer was full or they fell behind.
    dropped_audio: u64,
}

impl Buffer {
    /// Takes one incoming event into the buffer.
    fn accept(&mut self, event: Event) {
        match event {
            Event::Video(frame) => {
                let pts = frame.pts();

                self.seen_picture = true;

                if let Some(pts) = pts {
                    self.advance(pts);
                }

                let at = place_picture(&self.pictures, pts);
                self.pictures.insert(at, PendingPicture { pts, frame });

                while self.pictures.len() > SyncedReceiver::MAX_PICTURES {
                    if self.pictures.pop_front().is_some() {
                        self.dropped_pictures += 1;
                    }
                }
            }
            Event::Audio(frame) => {
                let pts = frame.pts();

                if let Some(pts) = pts {
                    self.advance(pts);
                }

                let at = place_audio(&self.audio, pts);
                self.audio.insert(at, PendingAudio { pts, frame });

                while self.audio.len() > SyncedReceiver::MAX_AUDIO_BLOCKS {
                    if self.audio.pop_front().is_some() {
                        self.dropped_audio += 1;
                    }
                }
            }
            Event::Encoded(frame) => self.output.push_back(SyncedFrame::Encoded(frame)),
            Event::EncodedAudio(unit) => self.output.push_back(SyncedFrame::EncodedAudio(unit)),
            Event::Metadata(metadata) => self.output.push_back(SyncedFrame::Metadata(metadata)),
            Event::Kvm(event) => self.output.push_back(SyncedFrame::Kvm(event)),
            Event::State(state) => self.output.push_back(SyncedFrame::State(state)),
        }
    }

    /// Releases every picture that is `latency` old on the clock.
    ///
    /// While no picture has ever been seen, the waiting audio cannot be paired with
    /// anything, so it is released on its own once it is due rather than held for a
    /// picture that may never come.
    fn release(&mut self, latency: Duration, wall: Duration) {
        let clock = self.clock(wall);

        while let Some(front) = self.pictures.front() {
            let due = match front.pts {
                Some(pts) => pts.saturating_add(latency) <= clock,
                // An unstamped picture cannot be held on the clock; waiting would be
                // waiting forever, so it goes out at once.
                None => true,
            };

            if !due {
                break;
            }

            let Some(picture) = self.pictures.pop_front() else {
                break;
            };

            // Everything up to the next picture's timestamp belongs to this picture:
            // that is exactly "the latest picture at or before the block". With no
            // later picture in the buffer, the audio that is waiting has no other
            // picture to belong to and goes with this one.
            let next = self.pictures.front().and_then(|picture| picture.pts);
            let mut paired = Vec::new();

            while let Some(block) = self.audio.front() {
                let belongs = match (block.pts, next) {
                    (None, _) | (Some(_), None) => true,
                    (Some(pts), Some(next)) => pts < next,
                };

                if !belongs {
                    break;
                }

                let Some(block) = self.audio.pop_front() else {
                    break;
                };

                paired.push(block.frame);
            }

            self.output.push_back(SyncedFrame::Picture {
                picture: picture.frame,
                audio: paired,
            });
        }

        // No picture has ever arrived, so no block can be paired: each one waits only
        // for its own latency and then goes out alone.
        if !self.seen_picture {
            self.release_audio_alone(latency, clock);
            return;
        }

        // Audio further behind the clock than the holding time can no longer belong
        // to a picture that is still to come; keeping it would only grow the buffer.
        while let Some(front) = self.audio.front() {
            let stale = match front.pts {
                Some(pts) => pts.saturating_add(latency) < clock,
                None => false,
            };

            if !stale {
                break;
            }

            if self.audio.pop_front().is_some() {
                self.dropped_audio += 1;
            }
        }
    }

    /// Releases the audio that has waited its `latency` while no picture has been
    /// seen, in one frame, in the order the blocks arrived.
    ///
    /// The comparison is the one a picture uses: a stamped block is due once its
    /// timestamp plus `latency` is at or behind the clock, and an unstamped block
    /// cannot be aged, so it is due at once — the same way an unstamped picture is.
    fn release_audio_alone(&mut self, latency: Duration, clock: Duration) {
        let mut released = Vec::new();

        while let Some(front) = self.audio.front() {
            let due = match front.pts {
                Some(pts) => pts.saturating_add(latency) <= clock,
                None => true,
            };

            if !due {
                break;
            }

            let Some(block) = self.audio.pop_front() else {
                break;
            };

            released.push(block.frame);
        }

        if !released.is_empty() {
            self.output.push_back(SyncedFrame::AudioOnly(released));
        }
    }

    /// Takes the next finished frame, counting what it means for the statistics.
    fn pop(&mut self) -> Option<SyncedFrame> {
        let frame = self.output.pop_front()?;

        match &frame {
            SyncedFrame::Picture { audio, .. } => {
                self.delivered_pictures += 1;
                self.delivered_audio += audio.len() as u64;
            }
            SyncedFrame::AudioOnly(audio) => self.delivered_audio += audio.len() as u64,
            _ => {}
        }

        Some(frame)
    }

    /// How long until the oldest picture, or with no picture yet the oldest block, is
    /// due, when one is waiting.
    fn until_due(&self, latency: Duration, wall: Duration) -> Option<Duration> {
        let clock = self.clock(wall);

        let picture = self.pictures.front().map(|front| match front.pts {
            Some(pts) => pts.saturating_add(latency).saturating_sub(clock),
            None => Duration::ZERO,
        });

        // Before the first picture it is the oldest block that is due next, because
        // the buffer releases it alone once its latency has passed.
        let audio = if self.seen_picture {
            None
        } else {
            self.audio.front().map(|front| match front.pts {
                Some(pts) => pts.saturating_add(latency).saturating_sub(clock),
                None => Duration::ZERO,
            })
        };

        picture.or(audio)
    }

    /// The clock the buffer compares media against.
    fn clock(&self, wall: Duration) -> Duration {
        self.newest.map_or(wall, |newest| newest.max(wall))
    }

    /// Remembers a timestamp from the incoming stream.
    fn advance(&mut self, pts: Duration) {
        self.newest = Some(self.newest.map_or(pts, |newest| newest.max(pts)));
    }

    /// The counts for what has been handed out and what was dropped.
    fn statistics(&self) -> Statistics {
        Statistics {
            video: StreamStats {
                frames: self.delivered_pictures,
                dropped: self.dropped_pictures,
                ..StreamStats::default()
            },
            audio: StreamStats {
                frames: self.delivered_audio,
                dropped: self.dropped_audio,
                ..StreamStats::default()
            },
            ..Statistics::default()
        }
    }
}

/// Where a picture belongs in a queue ordered oldest first.
///
/// An unstamped picture has no place on the clock; it is due at once, so it goes
/// first and is released before anything that is still ageing.
fn place_picture(queue: &VecDeque<PendingPicture>, pts: Option<Duration>) -> usize {
    let Some(pts) = pts else {
        return 0;
    };

    queue
        .iter()
        .position(|other| match other.pts {
            None => true,
            Some(other) => other > pts,
        })
        .unwrap_or(queue.len())
}

/// Where an audio block belongs in a queue ordered oldest first.
fn place_audio(queue: &VecDeque<PendingAudio>, pts: Option<Duration>) -> usize {
    let Some(pts) = pts else {
        return 0;
    };

    queue
        .iter()
        .position(|other| match other.pts {
            None => true,
            Some(other) => other > pts,
        })
        .unwrap_or(queue.len())
}

/// The local clock as a duration since the Unix epoch.
///
/// Media timestamps are measured from the same epoch, so the difference between the
/// two is the media's age. A clock before 1970 reads as zero rather than panicking.
fn wall_clock() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
}

/// Locks a mutex, recovering from a poisoned lock rather than panicking.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
