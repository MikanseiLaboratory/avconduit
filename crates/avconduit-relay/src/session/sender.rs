//! A session that behaves as a source.
//!
//! The source is the TCP listener (`control.md` §2.1). [`Sender::bind`] listens on a
//! local port and accepts one receiver; the session then follows §4.3 in order: it
//! writes its own `ndi_version` immediately, waits up to ten seconds for the
//! receiver's first frame, answers `ndi_identify`, and builds the media path when
//! `ndi_enabled_streams` arrives.
//!
//! The path this layer builds is the inline one of `transport.md` §4.5: a kind-7
//! frame written whole on the same TCP connection, one frame at a time under the
//! writer lock, and scrambled by version 0's scheme B over the extension header
//! only. [`MediaSink::send_video`] offers one picture; when no receiver has built a
//! path yet, or the five-second write timeout has ended the session, the call fails
//! instead of blocking the caller.
//!
//! One listening port serves one receiver. The 64 concurrent sessions, the sixteen
//! per address and the refusal element of §2.2 are not implemented; see [`super`].

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::{
    AudioFrame, ConduitError, MediaSink, Metadata, Statistics, StreamStats, VideoFrame,
};

use super::audio;
use super::encoder::{EncodedPicture, PictureEncoder, ShqEncoder};
use super::frame::{Connection, Frame, Limits, SESSION_POLL, Wait};
use super::xml::{self, Element};
use crate::wire::{Field, Kind, PictureHeader};

/// The source's budget to read the receiver's first frame (`control.md` §2.2, §4.3, §5.3).
pub const FIRST_FRAME_DEADLINE: Duration = Duration::from_secs(10);

/// How often the non-blocking accept loop checks for a shutdown.
const ACCEPT_POLL: Duration = Duration::from_millis(20);

/// The name reported in `ndi_identify` when the caller gives none (`control.md` §3.7).
///
/// The documents do not fix a source's name; this is a local choice.
// UNVERIFIED: §3.7 gives the shape of a name, not its value.
const SOURCE_NAME: &str = "AVCONDUIT (source)";

/// The frame-rate numerator written into the video extension header.
///
/// `video.md` §3.2 gives 30000 as an example and the documents do not fix a rate;
/// this is a local default.
const FPS_NUMERATOR: u32 = 30_000;

/// The frame-rate denominator written into the video extension header (`video.md` §3.2).
const FPS_DENOMINATOR: u32 = 1001;

/// The timecode advance per picture in 100 ns units, matching the rate above.
const TIMECODE_STEP: i64 = 333_333;

/// The full-quality bit of the extension header's `stream` field (`video.md` §3.2).
const FULL_QUALITY_STREAM: u32 = 1;

/// A source that a caller publishes to, as a [`MediaSink`].
pub struct Sender {
    /// The bound address, for a caller that has to tell its receiver where to dial.
    local: SocketAddr,

    /// Session state shared with the accepting thread.
    shared: Arc<Shared>,

    /// The accepting thread, joined on shutdown.
    session: Mutex<Option<JoinHandle<()>>>,
}

/// Everything the session thread and the caller share.
struct Shared {
    /// The name to report in `ndi_identify`.
    name: String,

    /// The picture encoder in use.
    encoder: Arc<dyn PictureEncoder>,

    /// The sending half of the accepted connection, once there is one.
    writer: Mutex<Option<Connection>>,

    /// The tally this receiver last asked for.
    tally: Mutex<Tally>,

    /// Whether a receiver has built the inline media path.
    active: AtomicBool,

    /// Set by [`Sender::close`] and by the session thread when it ends.
    closed: AtomicBool,

    /// Pictures written to the connection.
    video_frames: AtomicU64,

    /// Payload bytes written.
    video_bytes: AtomicU64,

    /// Pictures refused because no path existed or a write failed.
    video_dropped: AtomicU64,

    /// Pictures offered so far, used to advance the timecode.
    frame_index: AtomicU64,

    /// Audio blocks written.
    audio_frames: AtomicU64,

    /// Audio payload bytes written.
    audio_bytes: AtomicU64,

    /// Audio blocks refused because no path existed or a write failed.
    audio_dropped: AtomicU64,
}

/// The tally state of the one receiver this session serves.
#[derive(Default)]
struct Tally {
    /// The program tally.
    on_program: bool,

    /// The preview tally.
    on_preview: bool,
}

impl Sender {
    /// Listens on `addr` and serves one receiver, using the default name and encoder.
    ///
    /// # Errors
    ///
    /// Returns the operating-system error when the address cannot be bound or the
    /// listener cannot be configured.
    pub fn bind(addr: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        Self::bind_with(addr, SOURCE_NAME, Arc::new(ShqEncoder))
    }

    /// Listens on `addr`, reporting `name` in `ndi_identify`.
    ///
    /// # Errors
    ///
    /// The same errors as [`Sender::bind`].
    pub fn bind_named(addr: impl ToSocketAddrs, name: &str) -> Result<Self, ConduitError> {
        Self::bind_with(addr, name, Arc::new(ShqEncoder))
    }

    /// Listens on `addr`, reporting `name`, and encodes pictures with `encoder`.
    ///
    /// This is the seam for the codec's own encoder: pass an implementation that
    /// calls `codec::encode` and the rest of the session layer needs no change.
    ///
    /// # Errors
    ///
    /// The same errors as [`Sender::bind`].
    pub fn bind_with(
        addr: impl ToSocketAddrs,
        name: &str,
        encoder: Arc<dyn PictureEncoder>,
    ) -> Result<Self, ConduitError> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let shared = Arc::new(Shared {
            name: name.to_owned(),
            encoder,
            writer: Mutex::new(None),
            tally: Mutex::new(Tally::default()),
            active: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            video_frames: AtomicU64::new(0),
            video_bytes: AtomicU64::new(0),
            video_dropped: AtomicU64::new(0),
            frame_index: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_bytes: AtomicU64::new(0),
            audio_dropped: AtomicU64::new(0),
        });

        let session_shared = Arc::clone(&shared);
        let session = thread::spawn(move || accept_loop(listener, session_shared));

        Ok(Self {
            local,
            shared,
            session: Mutex::new(Some(session)),
        })
    }

    /// The address the source is listening on.
    ///
    /// A caller that bound port 0 learns the port here; with discovery out of scope,
    /// this is also how a test or an embedding host finds the source.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Whether a receiver has selected the inline media path and pictures can flow.
    pub fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::Relaxed)
    }

    /// Ends the session and waits for the accepting thread.
    ///
    /// Idempotent; also called when the value is dropped.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);

        if let Some(connection) = lock(&self.shared.writer).take() {
            connection.shutdown();
        }

        if let Some(session) = lock(&self.session).take() {
            let _ = session.join();
        }
    }
}

impl MediaSink for Sender {
    fn send_video(&self, frame: &VideoFrame) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        if !self.shared.active.load(Ordering::Relaxed) {
            // No receiver has built the media path yet (§4.3, step 6); the caller can
            // try again once one connects.
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        let encoded = self.shared.encoder.encode(frame)?;
        let index = self.shared.frame_index.fetch_add(1, Ordering::Relaxed);
        let header = picture_header(frame, &encoded, index);

        let result = {
            let mut writer = lock(&self.shared.writer);
            let Some(connection) = writer.as_mut() else {
                return Err(ConduitError::Disconnected);
            };

            let result = connection.write_picture(&header, &encoded.payload);

            if result.is_err() {
                // The peer stopped reading: after a five-second write timeout the
                // connection is shut rather than written on (§4.4).
                connection.shutdown();
            }

            result
        };

        if let Err(error) = result {
            // The peer stopped reading, or the session ended between frames. Retire
            // this session and keep the source alive: a source outlives its receivers,
            // and closing here would also withdraw it from discovery.
            self.shared.active.store(false, Ordering::Relaxed);
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);
            *lock(&self.shared.writer) = None;

            log::debug!("picture write ended the session: {error}");

            return Err(ConduitError::Backpressure);
        }

        self.shared.video_frames.fetch_add(1, Ordering::Relaxed);
        self.shared
            .video_bytes
            .fetch_add(encoded.payload.len() as u64, Ordering::Relaxed);

        Ok(())
    }

    fn send_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        if !self.shared.active.load(Ordering::Relaxed) {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        let floats = audio::frame_to_floats(frame)?;
        let channels = usize::from(frame.channels());
        let samples = frame.samples();
        let payload = audio::encode_block_scaled(&floats, channels, samples)?;
        let header =
            audio::AudioHeader::fowt(samples as u32, u32::from(frame.channels()), frame.rate());

        let result = {
            let mut writer = lock(&self.shared.writer);
            let Some(connection) = writer.as_mut() else {
                return Err(ConduitError::Disconnected);
            };

            let result = connection.write_audio(&header, &payload);

            if result.is_err() {
                connection.shutdown();
            }

            result
        };

        if let Err(error) = result {
            self.shared.active.store(false, Ordering::Relaxed);
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);
            *lock(&self.shared.writer) = None;

            log::debug!("audio write ended the session: {error}");

            return Err(ConduitError::Backpressure);
        }

        self.shared.audio_frames.fetch_add(1, Ordering::Relaxed);
        self.shared
            .audio_bytes
            .fetch_add(payload.len() as u64, Ordering::Relaxed);

        Ok(())
    }

    fn set_metadata(&self, _metadata: &Metadata) -> Result<(), ConduitError> {
        Err(ConduitError::Unsupported("metadata publishing"))
    }

    fn statistics(&self) -> Statistics {
        Statistics {
            audio: StreamStats {
                frames: self.shared.audio_frames.load(Ordering::Relaxed),
                bytes: self.shared.audio_bytes.load(Ordering::Relaxed),
                dropped: self.shared.audio_dropped.load(Ordering::Relaxed),
                ..StreamStats::default()
            },
            video: StreamStats {
                frames: self.shared.video_frames.load(Ordering::Relaxed),
                bytes: self.shared.video_bytes.load(Ordering::Relaxed),
                dropped: self.shared.video_dropped.load(Ordering::Relaxed),
                ..StreamStats::default()
            },
            ..Statistics::default()
        }
    }

    fn port(&self) -> Option<u16> {
        Some(self.local_addr().port())
    }

    fn shutdown(&self) {
        self.close();
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.close();
    }
}

/// Accepts receivers and runs their sessions.
///
/// Sessions are served one after another: a second receiver that arrives while the
/// first is still connected waits, rather than being refused. Concurrent sessions
/// (§2.2 allows 64) need one writer per receiver and are the next step.
fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    while !shared.closed.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                if let Err(error) = stream.set_nonblocking(false) {
                    log::warn!("cannot make the accepted connection blocking: {error}");
                    continue;
                }

                run_session(stream, &shared);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(error) => {
                log::warn!("accept failed: {error}");
                break;
            }
        }
    }

    shared.active.store(false, Ordering::Relaxed);
    shared.closed.store(true, Ordering::Relaxed);

    if let Some(connection) = lock(&shared.writer).take() {
        connection.shutdown();
    }
}

/// Runs the source's side of one accepted connection (§4.3).
fn run_session(stream: TcpStream, shared: &Shared) {
    let mut connection = match Connection::new(stream, Limits::CONTROL) {
        Ok(connection) => connection,
        Err(error) => {
            log::warn!("cannot configure the accepted connection: {error}");

            return;
        }
    };

    let writer = match connection.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::warn!("cannot split the accepted connection: {error}");

            return;
        }
    };

    *lock(&shared.writer) = Some(writer);

    // Step 2 of §4.3: the source writes its version before reading anything.
    if let Err(error) = write_text(shared, Kind::Control, &xml::version()) {
        log::warn!("cannot write the source version: {error}");

        return;
    }

    // Step 3 of §4.3: a peer that sends nothing for ten seconds is dropped. The
    // budget is measured from the start of the wait and, as in §5.3, a frame that has
    // started is allowed to finish.
    // UNVERIFIED: §4.3 says "sends nothing", which this reads as "starts no frame
    // within ten seconds"; it is not a deadline on the whole first frame.
    let started = Instant::now();
    let first = loop {
        if shared.closed.load(Ordering::Relaxed) {
            return;
        }

        match connection.read_frame_within(SESSION_POLL) {
            Ok(Wait::Frame(frame)) => break frame,
            Ok(Wait::Idle) => {
                if started.elapsed() >= FIRST_FRAME_DEADLINE {
                    log::warn!(
                        "receiver sent nothing within {FIRST_FRAME_DEADLINE:?}; dropping it"
                    );

                    return;
                }
            }
            Ok(Wait::End) => {
                log::debug!("receiver closed the connection before sending anything");

                return;
            }
            Err(error) => {
                log::warn!("no usable first frame: {error}");

                return;
            }
        }
    };

    let mut pending = Some(first);

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        let frame = match pending.take() {
            Some(frame) => frame,
            None => match connection.read_frame_within(SESSION_POLL) {
                Ok(Wait::Frame(frame)) => frame,
                Ok(Wait::Idle) => continue,
                Ok(Wait::End) => {
                    log::debug!("receiver closed the session");

                    break;
                }
                Err(error) => {
                    log::warn!("session read failed: {error}");

                    break;
                }
            },
        };

        if !handle_frame(frame, shared) {
            break;
        }
    }

    shared.active.store(false, Ordering::Relaxed);
}

/// Handles one frame from the receiver; the return value says whether to continue.
fn handle_frame(frame: Frame, shared: &Shared) -> bool {
    match frame.kind {
        Kind::Control | Kind::Metadata => {
            let element = match frame
                .text()
                .ok()
                .and_then(|text| Element::parse(text.as_bytes()).ok())
            {
                Some(element) => element,
                None => {
                    log::warn!("ignoring a text message that could not be parsed");

                    return true;
                }
            };

            match element.name() {
                "ndi_identify" => {
                    // Step 4 of §4.3: answer with the source's own identity.
                    let document = xml::identify(&shared.name);

                    if let Err(error) = write_text(shared, Kind::Control, &document) {
                        log::warn!("cannot answer ndi_identify: {error}");

                        return false;
                    }

                    let tally = lock(&shared.tally);
                    let (on_program, on_preview) = (tally.on_program, tally.on_preview);
                    drop(tally);

                    if (on_program || on_preview)
                        && send_tally_echo(shared, on_program, on_preview).is_err()
                    {
                        return false;
                    }

                    true
                }
                "ndi_version" => {
                    // Extension tokens are ignored: this side advertises none, so no
                    // extension is active (§4.6).
                    log::debug!(
                        "receiver advertises sdk {:?} on {:?}",
                        element.attribute("sdk"),
                        element.attribute("platform")
                    );

                    true
                }
                "ndi_tally" => {
                    let on_program = element.flag("on_program").unwrap_or(false);
                    let on_preview = element.flag("on_preview").unwrap_or(false);

                    let changed = {
                        let mut tally = lock(&shared.tally);
                        let changed =
                            tally.on_program != on_program || tally.on_preview != on_preview;
                        tally.on_program = on_program;
                        tally.on_preview = on_preview;

                        changed
                    };

                    if changed
                        && (on_program || on_preview)
                        && send_tally_echo(shared, on_program, on_preview).is_err()
                    {
                        return false;
                    }

                    true
                }
                "ndi_enabled_streams" => {
                    // Step 6 of §4.3: with no transport attributes this is the inline
                    // path. Only video is carried by this layer.
                    let video = element.flag("video").unwrap_or(false);

                    if !video {
                        log::warn!("receiver did not ask for video; the media path stays idle");
                    }

                    shared.active.store(video, Ordering::Relaxed);

                    true
                }
                other => {
                    log::debug!("ignoring control message <{other}/>");

                    true
                }
            }
        }
        Kind::Video | Kind::Audio => {
            log::debug!("ignoring a media frame from the receiver");

            true
        }
    }
}

/// Writes one text document through the shared sending half.
fn write_text(shared: &Shared, kind: Kind, document: &str) -> Result<(), ConduitError> {
    let mut writer = lock(&shared.writer);
    let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

    connection.write_text(kind, document)
}

/// Sends the source-to-receiver tally echo as a kind-3 frame (§3.7).
// UNVERIFIED: §3.7 broadcasts the combined tally to every receiver; this layer has
// one receiver, so the echo is not a broadcast.
fn send_tally_echo(
    shared: &Shared,
    on_program: bool,
    on_preview: bool,
) -> Result<(), ConduitError> {
    let document = xml::tally_echo(on_program, on_preview);

    write_text(shared, Kind::Metadata, &document)
}

/// Builds the extension header for one encoded picture.
// UNVERIFIED: the frame rate, aspect, field, stream, timecode and timestamp are
// local choices; video.md §3.2 gives examples, not sender policy.
fn picture_header(frame: &VideoFrame, encoded: &EncodedPicture, index: u64) -> PictureHeader {
    let height = frame.height();
    let display_aspect = if height == 0 {
        0.0
    } else {
        frame.width() as f32 / height as f32
    };
    let timecode = i64::try_from(index)
        .unwrap_or(i64::MAX)
        .saturating_mul(TIMECODE_STEP);

    PictureHeader {
        layout: encoded.layout,
        width: frame.width(),
        height,
        fps_numerator: FPS_NUMERATOR,
        fps_denominator: FPS_DENOMINATOR,
        display_aspect,
        field: Field::Progressive,
        stream: FULL_QUALITY_STREAM,
        timecode,
        timestamp: 0,
        metadata: String::new(),
    }
}

/// Locks a mutex, recovering from a poisoned lock rather than panicking.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
