//! A session that behaves as a receiver.
//!
//! The receiver is the TCP client (`control.md` §2.1). [`Receiver::connect`] dials
//! the source's `ip:port` within five seconds, sends the five opening frames of
//! §4.2 in the order that chapter gives, and then reads frames forever on a
//! background thread. Text frames update the session's view of its peer; a kind-7
//! frame is handed to the codec and, when it is one of the five intra layouts,
//! arrives at the caller as [`Event::Video`].
//!
//! A caller that wants the pixels in memory it already owns lends a slice to
//! [`MediaSource::recv_video_into`] instead: the decoded picture is converted
//! straight into that slice and described by a [`PictureInfo`], so the delivery
//! allocates nothing per picture. The codec's own planes are still allocated for
//! every picture and are not pooled.
//!
//! A receiver can also change the stream the source sends without restarting the
//! session: [`Receiver::request_quality`] writes the quality request element of §3.7 on
//! the same control connection, and the source follows with its next picture. The
//! choice is held in the session, exposed by [`Receiver::requested_quality`], and asked
//! for again by the opening sequence after a reconnect.
//!
//! A source that is a router sends the routing message of §3.7 instead of carrying
//! media. The receiver sends an all-false enabled-streams element back on that session,
//! then opens a new session to the address the message named; it does not start a
//! second connection loop, it reuses the one that reconnects. The number of hops is
//! bounded by [`MAX_ROUTING_HOPS`], so two routers that point at each other stop with
//! [`State::Disconnected`] rather than looping forever. A caller that sets
//! [`ReceiverConfig::follow_routing`] to `false` keeps the endpoint it chose: the
//! message is recorded in [`Receiver::last_routing`] and logged, and the session
//! stays where it is. This is the documented choice a receiver that does not follow
//! routing makes.
//!
//! A source that accepts remote input names its endpoint in the remote-input element of
//! `kvm.md` §1.2; the receiver keeps that address on [`PeerInfo::remote_input`],
//! exposed through [`MediaSource::peer_info`]. A receiver configured with its own
//! address ([`ReceiverConfig::remote_input`]) answers with it once per session. A
//! caller drives the source with [`Receiver::send_kvm`], which writes one event
//! (`kvm.md` §6, §12) as a kind-3 document on this same connection; neither address is
//! dialled, and the events the caller sends do not need an endpoint.
//!
//! End of stream exactly at a frame boundary is the clean end of §4.4 and becomes
//! [`Event::State`] with [`State::Disconnected`]; end of stream inside a frame and
//! any oversized header ends the session the same way, having been logged. When the
//! configured policy asks for it, the receiver reconnects to the address it is using
//! — the routing target once a redirect was followed — with an exponential backoff
//! and reports each attempt as [`State::Reconnecting`]; reconnecting by
//! address rather than by name is this layer's choice, because it never resolved a
//! name. See [`super`] for the full list of gaps.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::{
    AudioCodec, BitDepth, Codec, ColorDescription, ConduitError, EncodedAudio, EncodedFrame, Event,
    Kinds, KvmEvent, MediaSource, Metadata, PeerInfo, PictureInfo, PixelFormat, PlanarPicture,
    PlaneView, ReceiverConfig, ReconnectPolicy, RelayCarriers, State, Statistics, StreamQuality,
    StreamStats, VideoFrame, planes_to_rgba8,
};
use avconduit_net::Queue;

use super::audio;
use super::carrier::TransportOffer;
use super::frame::{Connection, Frame, Limits, SESSION_POLL, Wait};
use super::media::multi_tcp::{ChunkReader, TICK, TcpReassembler};
use super::media::multicast::{self, MulticastStream};
use super::media::udp::{UdpReassembler, is_probe, probe_reply};
use super::xml::{self, Element};
use crate::codec::{self, Picture, Plane};
use crate::wire::names;
use crate::wire::{Kind, Layout, PictureHeader, kvm};

/// Budget to establish the TCP connection (`control.md` §4.2).
pub const CONNECT_BUDGET: Duration = Duration::from_secs(5);

/// How many events the receiver holds for a caller that is briefly late.
///
/// The documents give no receiver-side queue depth; media is lossy for a slow
/// consumer by design, so the oldest event is dropped when a burst outruns the
/// caller (`transport.md` §4.1).
// UNVERIFIED: this depth is a local choice; no chapter fixes one.
const EVENT_QUEUE: usize = 8;

/// How many events a picture-into call may hold back for the next [`Receiver::recv`].
///
/// A caller that only ever asks for pictures still has to let a state change or a
/// metadata document through eventually; the backlog is bounded the same way the
/// facade bounds the events its typed helpers hold back.
const DEFERRED_EVENTS: usize = 64;

/// The name this side reports in the identify element (`control.md` §3.7).
///
/// The documents do not fix a receiver's name; this is a local choice.
// UNVERIFIED: §3.7 gives the shape of a name, not its value.
const RECEIVER_NAME: &str = "AVCONDUIT (receiver)";

/// How many routing hops one receiver follows before it gives up.
///
/// `control.md` §3.7 has a receiver follow the source a router names but fixes no
/// bound. A finite bound is what stops two routers that point at each other; this is
/// a local choice, and the hop number is logged for every redirect.
pub const MAX_ROUTING_HOPS: u32 = 8;

/// One routing message a receiver was sent, as it understood it (`control.md` §3.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingRedirect {
    /// The address from the message's `ip` attribute.
    pub ip: String,

    /// The name from the message's `name` attribute, when the source sent one.
    pub name: Option<String>,

    /// The hop this message would be (or was), counted from one.
    pub hop: u32,

    /// Whether this receiver followed it.
    pub followed: bool,
}

/// A source the caller reads from, as a [`MediaSource`].
pub struct Receiver {
    /// Session state shared with the reading thread.
    shared: Arc<Shared>,

    /// The reading thread, joined on shutdown.
    reader: Mutex<Option<JoinHandle<()>>>,

    /// Events a call that asked for a picture held back for the next `recv`.
    ///
    /// A caller that only reads pictures would otherwise never see a state change or
    /// a metadata document that arrived between two of them.
    deferred: Mutex<VecDeque<Event>>,
}

/// One item the reading thread hands to the caller.
///
/// A decoded picture stays in the codec's own planes until the caller asks for it.
/// The conversion into RGBA then runs on the caller's thread: [`Receiver::recv`]
/// converts into a fresh frame, and [`MediaSource::recv_video_into`] converts into
/// the slice the caller lent, so the caller-buffer path never builds the frame's own
/// buffer in the first place.
enum Delivery {
    /// An event that needs no conversion.
    Event(Event),

    /// A decoded picture and the stamp the wire carried for it.
    Picture(Decoded),
}

/// A decoded picture on its way from the reading thread to the caller.
struct Decoded {
    /// The planes the codec produced.
    picture: Picture,

    /// The source's timestamp, when the wire header carried one.
    pts: Option<Duration>,

    /// The colour description the picture's metadata claimed, when it claimed one.
    ///
    /// `None` is the documented default of §2.4 (Rec. 709, limited range); the
    /// conversion falls back to it rather than failing the picture.
    color: Option<ColorDescription>,

    /// The source depth the picture's metadata claimed, when it claimed one.
    ///
    /// `None` is the documented 8-bit default of §2.3, which is the depth the
    /// reconstructed picture has anyway; the distinction is what lets a caller tell a
    /// source that said eight from one that said nothing.
    depth: Option<BitDepth>,
}

/// Everything the reading thread and the caller share.
struct Shared {
    /// The sending half of the socket; tally is the only thing written after the
    /// opening sequence.
    writer: Mutex<Option<Connection>>,

    /// Deliveries waiting for the caller.
    events: Queue<Delivery>,

    /// Set by [`Receiver::close`] and by the reading thread when it ends.
    closed: AtomicBool,

    /// Media endpoints bound for the current session (multi-TCP today; UDP/QUIC later).
    media: Mutex<Option<MediaEndpoints>>,

    /// UDP unicast endpoints bound for the current session.
    udp_media: Mutex<Option<MediaEndpoints>>,

    /// Multicast endpoints joined for the current session.
    multicast_media: Mutex<Option<MediaEndpoints>>,

    /// A multicast announcement waiting for the reading loop to join its groups.
    pending_multicast: Mutex<Option<Vec<MulticastStream>>>,

    /// What the peer has told us about itself.
    peer: Mutex<Peer>,

    /// The stream this receiver last asked the source for (`control.md` §3.7).
    ///
    /// Held here rather than in the reading thread so that it survives a reconnect:
    /// the opening sequence of a new session asks for it again.
    requested_quality: Mutex<StreamQuality>,

    /// The address this receiver names for its own remote-input endpoint, when the
    /// caller configured one (`kvm.md` §1.2).
    own_remote_input: Option<String>,

    /// Whether the current session has already answered the source's remote-input
    /// element. Reset by every opening sequence, so a reconnect answers again.
    remote_input_answered: AtomicBool,

    /// Whether a routing message is followed (`control.md` §3.7).
    ///
    /// Held here because the text handler, not the reconnecting loop, sees the
    /// message and decides whether the session moves.
    follow_routing: bool,

    /// The routing messages seen and the hops followed so far.
    routing: Mutex<Routing>,

    /// The header of the most recent picture, for the tests that check what the source
    /// put on the wire. Not kept in a build that has no tests to read it.
    #[cfg(test)]
    last_header: Mutex<Option<PictureHeader>>,

    /// Decoded pictures delivered.
    video_frames: AtomicU64,

    /// Payload bytes decoded.
    video_bytes: AtomicU64,

    /// Pictures dropped because the caller was late or the codec refused them.
    video_dropped: AtomicU64,

    /// Audio blocks delivered.
    audio_frames: AtomicU64,

    /// Audio payload bytes decoded.
    audio_bytes: AtomicU64,

    /// Audio blocks dropped.
    audio_dropped: AtomicU64,
}

/// The receiver's routing state across sessions (`control.md` §3.7).
#[derive(Default)]
struct Routing {
    /// How many routing redirects have been followed.
    hops: u32,

    /// The most recent routing message, whether it was followed or not.
    last: Option<RoutingRedirect>,

    /// The address the reading thread should open after it leaves this session.
    ///
    /// Set by the text handler, which owns the decision, and taken by the reading
    /// loop, which owns the connection.
    pending: Option<String>,
}

/// What the source has said about itself in text frames (`control.md` §3.7).
#[derive(Default)]
struct Peer {
    /// The name from the identify element.
    name: Option<String>,

    /// The program tally from the tally echo element.
    on_program: bool,

    /// The preview tally from the tally echo element.
    on_preview: bool,

    /// Capabilities the source advertised (`control.md` §3.7), attribute by attribute.
    capabilities: Vec<(String, String)>,

    /// The address the source named for its own remote-input endpoint, if it named
    /// one (`kvm.md` §1.2).
    remote_input: Option<String>,
}

impl Receiver {
    /// Connects to `target`, an `ip:port` or `host:port`, and performs the
    /// receiver's opening sequence.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when the target cannot be resolved,
    /// [`ConduitError::Io`] when the connection or a write fails or times out, and
    /// [`ConduitError::Invalid`] for a target that names no address.
    pub fn connect(target: &str) -> Result<Self, ConduitError> {
        Self::connect_with(target, &ReceiverConfig::default())
    }

    /// Connect with an explicit receiver configuration.
    ///
    /// `config.kinds` decides the video attribute of the enabled-streams element.
    /// `audio` is always declined because this layer does not carry it, and `text`
    /// is always requested so that tally echoes can arrive.
    ///
    /// # Errors
    ///
    /// The same errors as [`Receiver::connect`].
    pub fn connect_with(target: &str, config: &ReceiverConfig) -> Result<Self, ConduitError> {
        let own_remote_input = match config.remote_input.as_deref() {
            Some(address) if address.trim().is_empty() => {
                return Err(ConduitError::Config(
                    "a remote-input endpoint needs an address".to_owned(),
                ));
            }
            Some(address) => Some(address.to_owned()),
            None => None,
        };
        let shared = Arc::new(Shared {
            writer: Mutex::new(None),
            events: Queue::new(EVENT_QUEUE),
            closed: AtomicBool::new(false),
            media: Mutex::new(None),
            udp_media: Mutex::new(None),
            multicast_media: Mutex::new(None),
            pending_multicast: Mutex::new(None),
            peer: Mutex::new(Peer::default()),
            requested_quality: Mutex::new(StreamQuality::Full),
            own_remote_input,
            remote_input_answered: AtomicBool::new(false),
            follow_routing: config.follow_routing,
            routing: Mutex::new(Routing::default()),
            #[cfg(test)]
            last_header: Mutex::new(None),
            video_frames: AtomicU64::new(0),
            video_bytes: AtomicU64::new(0),
            video_dropped: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_bytes: AtomicU64::new(0),
            audio_dropped: AtomicU64::new(0),
        });

        push_event(&shared, Event::State(State::Connecting));

        let connection = open_session(target, config, &shared)?;

        push_event(&shared, Event::State(State::Connected));

        // The reader owns the session and reconnects by the same address when the
        // policy asks for it (§4.4). Reconnecting by address rather than by name is
        // this layer's choice: it never resolved a name in the first place.
        let reader_shared = Arc::clone(&shared);
        let reader_target = target.to_owned();
        let reader_config = config.clone();
        let reader = thread::spawn(move || {
            read_loop(connection, reader_shared, reader_target, reader_config)
        });

        Ok(Self {
            shared,
            reader: Mutex::new(Some(reader)),
            deferred: Mutex::new(VecDeque::new()),
        })
    }

    /// The peer's reported name, once its identify element has arrived.
    pub fn peer_name(&self) -> Option<String> {
        lock(&self.shared.peer).name.clone()
    }

    /// Sends one remote-input value exactly as given, without re-encoding it.
    ///
    /// **Diagnostic only.** This is not part of the supported API and carries no
    /// compatibility promise: it exists so a captured event can be replayed verbatim
    /// while one field is changed at a time, which is how the field-isolation runs in
    /// `kvm.md` §8 and §12 were made. A caller that wants to send input should use
    /// [`Receiver::send_kvm`] with a [`KvmEvent`].
    ///
    /// The value is the base64 text that goes in the element's `u` attribute, so an
    /// arbitrary string can be written there.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the session is gone.
    #[doc(hidden)]
    pub fn send_kvm_raw(&self, value: &str) -> Result<(), ConduitError> {
        let document = format!(
            "<{kvm} {u}=\"{value}\"/>",
            kvm = crate::wire::names::KVM,
            u = crate::wire::names::KVM_RECEIVER
        );

        let mut writer = lock(&self.shared.writer);
        let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        connection.write_text(Kind::Metadata, &document)
    }

    /// The most recent tally echo: `(on_program, on_preview)`.
    pub fn tally(&self) -> (bool, bool) {
        let peer = lock(&self.shared.peer);

        (peer.on_program, peer.on_preview)
    }

    /// Asks the running source for the full or the reduced stream (`control.md` §3.7).
    ///
    /// The request is one fresh text frame on the control connection, so the media path
    /// is untouched: pictures already in flight keep arriving. The request is
    /// remembered even if the write fails, so a session that reconnects asks for the
    /// same quality again when it rejoins (§4.4).
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the session has been closed, and
    /// the transport's own error when the request cannot be written.
    pub fn request_quality(&self, quality: StreamQuality) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        *lock(&self.shared.requested_quality) = quality;

        let document = xml::video(xml::Quality::from_stream(quality));
        let mut writer = lock(&self.shared.writer);
        let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        connection.write_text(Kind::Control, &document)
    }

    /// The quality this receiver last asked for.
    ///
    /// [`StreamQuality::Full`] until the caller asks for something else; the value
    /// survives a reconnect because it is what the opening sequence asks for.
    pub fn requested_quality(&self) -> StreamQuality {
        *lock(&self.shared.requested_quality)
    }

    /// The most recent routing message this receiver was sent.
    ///
    /// `None` until a source sends one. A message that was not followed — because
    /// [`ReceiverConfig::follow_routing`] is `false`, or because it was the one that
    /// exceeded [`MAX_ROUTING_HOPS`] — is reported here too, with
    /// [`RoutingRedirect::followed`] telling the two cases apart.
    pub fn last_routing(&self) -> Option<RoutingRedirect> {
        lock(&self.shared.routing).last.clone()
    }

    /// How many routing hops this receiver has followed.
    ///
    /// A chain of two routers that ends at a real source leaves this at two. It never
    /// exceeds [`MAX_ROUTING_HOPS`].
    pub fn routing_hops(&self) -> u32 {
        lock(&self.shared.routing).hops
    }

    /// Sends one remote-input event to the source (`kvm.md` §6, §12).
    ///
    /// The event is one remote-input element carrying a base64 `u` value in an
    /// ordinary kind-3 text frame on the control connection this session already has;
    /// no endpoint is dialled and no second connection is opened. The pointer layout is
    /// the one verified against a real peer in `kvm.md` §12: x at `[4..6]`, y at
    /// `[8..10]`, on a saturating `0..=0x7fff` scale. The write takes the same
    /// per-session lock as the tally, quality and keyframe requests, so it is never
    /// interleaved with another control write; the socket's five-second write
    /// timeout is the bound on a stalled peer.
    ///
    /// The caller is responsible for sending a release for every key and button it
    /// pressed, as the reference binding's API warns: an event stream that stops with
    /// a button down leaves the remote machine holding it.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the session has been closed, and
    /// the transport's own error when the write fails.
    pub fn send_kvm(&self, event: &KvmEvent) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let document = kvm::encode_document(event);
        let mut writer = lock(&self.shared.writer);
        let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        connection.write_text(Kind::Metadata, &document)
    }

    /// Asks the running source for a keyframe (`control.md` §3.7).
    ///
    /// This encoder is intra-only (`video.md` §2.1), so every picture already is a
    /// keyframe: the source accepts the request and the next picture satisfies it.
    ///
    /// # Errors
    ///
    /// The same errors as [`Receiver::request_quality`].
    pub fn request_keyframe(&self) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let document = xml::keyframe();
        let mut writer = lock(&self.shared.writer);
        let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        connection.write_text(Kind::Control, &document)
    }

    /// Takes an event a picture call held back for the next [`Receiver::recv`].
    fn take_deferred(&self) -> Option<Event> {
        lock(&self.deferred).pop_front()
    }

    /// Holds an event back for the next [`Receiver::recv`], bounding the backlog.
    fn hold_back(&self, event: Event) {
        let mut deferred = lock(&self.deferred);

        if deferred.len() >= DEFERRED_EVENTS {
            deferred.pop_front();
        }

        deferred.push_back(event);
    }

    /// The header of the most recent picture the source sent.
    ///
    /// Tests use this to read the wire header (`video.md` §3.2) rather than infer its
    /// fields from the decoded picture.
    #[cfg(test)]
    pub(crate) fn last_picture_header(&self) -> Option<PictureHeader> {
        lock(&self.shared.last_header).clone()
    }

    /// Ends the session and waits for the reading thread.
    ///
    /// Idempotent; also called when the value is dropped.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);

        if let Some(connection) = lock(&self.shared.writer).take() {
            connection.shutdown();
        }

        self.shared.events.close();
        *lock(&self.shared.media) = None;
        *lock(&self.shared.udp_media) = None;
        *lock(&self.shared.multicast_media) = None;
        *lock(&self.shared.pending_multicast) = None;

        if let Some(reader) = lock(&self.reader).take() {
            let _ = reader.join();
        }
    }
}

impl MediaSource for Receiver {
    fn recv(&self, timeout: Duration) -> Option<Event> {
        if let Some(event) = self.take_deferred() {
            return Some(event);
        }

        let deadline = Instant::now().checked_add(timeout);

        loop {
            let wait = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => timeout,
            };

            match self.shared.events.pop_timeout(wait)? {
                Delivery::Event(event) => return Some(event),
                Delivery::Picture(decoded) => match to_video(&decoded) {
                    Ok(frame) => return Some(Event::Video(frame)),
                    Err(error) => {
                        log::warn!("ignoring a picture that cannot be converted to RGBA: {error}");
                        self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                },
            }
        }
    }

    fn recv_video_into(
        &self,
        timeout: Duration,
        out: &mut [u8],
    ) -> Result<Option<PictureInfo>, ConduitError> {
        let deadline = Instant::now().checked_add(timeout);

        loop {
            let wait = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => timeout,
            };

            let Some(delivery) = self.shared.events.pop_timeout(wait) else {
                return Ok(None);
            };

            match delivery {
                Delivery::Picture(decoded) => return picture_into(&decoded, out).map(Some),
                // Audio, metadata, a state change or a compressed picture is not what
                // this call was asked for; keep it for the next `recv` rather than
                // dropping it on the floor.
                Delivery::Event(event) => self.hold_back(event),
            }
        }
    }

    fn set_tally(&self, on: bool) -> Result<(), ConduitError> {
        self.set_tally_state(on, false)
    }

    fn set_tally_state(&self, program: bool, preview: bool) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let document = xml::tally(program, preview);
        let mut writer = lock(&self.shared.writer);
        let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        connection.write_text(Kind::Control, &document)
    }

    fn request_quality(&self, quality: StreamQuality) -> Result<(), ConduitError> {
        Receiver::request_quality(self, quality)
    }

    fn requested_quality(&self) -> StreamQuality {
        Receiver::requested_quality(self)
    }

    fn request_keyframe(&self) -> Result<(), ConduitError> {
        Receiver::request_keyframe(self)
    }

    fn send_kvm(&self, event: &KvmEvent) -> Result<(), ConduitError> {
        Receiver::send_kvm(self, event)
    }

    fn peer_info(&self) -> Option<PeerInfo> {
        let peer = lock(&self.shared.peer);

        Some(PeerInfo {
            name: peer.name.clone(),
            capabilities: peer.capabilities.clone(),
            remote_input: peer.remote_input.clone(),
            on_program: peer.on_program,
            on_preview: peer.on_preview,
        })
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

    fn shutdown(&self) {
        self.close();
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.close();
    }
}

/// Connects to the first address of `target` within the five-second budget.
///
/// The budget covers the TCP handshake. A host name is resolved first with the
/// platform's resolver, which the standard library gives no way to bound; an
/// address-direct caller passes an `ip:port` and never pays for it.
fn connect_within_budget(target: &str) -> Result<TcpStream, ConduitError> {
    let target = target.trim();

    if target.is_empty() {
        return Err(ConduitError::Config(
            "a receiver needs an ip:port target".to_owned(),
        ));
    }

    let addresses: Vec<SocketAddr> = target
        .to_socket_addrs()
        .map_err(|error| ConduitError::Config(format!("cannot resolve {target}: {error}")))?
        .collect();

    if addresses.is_empty() {
        return Err(ConduitError::Config(format!(
            "{target} resolved to no address"
        )));
    }

    let started = Instant::now();
    let mut last_error = None;

    for address in addresses {
        let Some(remaining) = CONNECT_BUDGET.checked_sub(started.elapsed()) else {
            break;
        };

        if remaining.is_zero() {
            break;
        }

        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }

    match last_error {
        Some(error) => Err(ConduitError::Io(error)),
        None => Err(ConduitError::Transport(format!(
            "could not connect to {target} within {CONNECT_BUDGET:?}"
        ))),
    }
}

/// Connects to `target` and performs the receiver's opening sequence (§4.2).
///
/// The five frames go out in order — version, identify, video request, enabled
/// streams, tally — and neither side waits for the other's version: both write theirs
/// immediately, so waiting here would deadlock against a conforming source.
fn open_session(
    target: &str,
    config: &ReceiverConfig,
    shared: &Arc<Shared>,
) -> Result<Connection, ConduitError> {
    let stream = connect_within_budget(target)?;
    let peer_ip = stream.peer_addr().map_err(ConduitError::Io)?.ip();
    let mut connection = Connection::new(stream, Limits::DEFAULT)?;

    // A new session answers the source's remote-input element once more, even though
    // the previous one already did (`kvm.md` §1.2).
    shared.remote_input_answered.store(false, Ordering::Relaxed);

    *lock(&shared.writer) = Some(connection.try_clone()?);

    connection.write_text(Kind::Control, &xml::version())?;
    connection.write_text(Kind::Control, &xml::identify(RECEIVER_NAME))?;

    // A reconnect asks for the quality the caller last chose, not for the initial one:
    // the session is resumed, not restarted, so the source follows the same choice it
    // was following before the break.
    let quality = *lock(&shared.requested_quality);

    connection.write_text(
        Kind::Control,
        &xml::video(xml::Quality::from_stream(quality)),
    )?;

    let mut offer = TransportOffer::default();
    let endpoints = if config.carriers.contains(RelayCarriers::MULTI_TCP) {
        match start_multi_tcp(shared, config, peer_ip) {
            Ok((video, audio, endpoints)) => {
                offer.tcp = Some((video, audio));
                Some(endpoints)
            }
            Err(error) => {
                log::warn!("multi-TCP endpoint could not start: {error}");
                None
            }
        }
    } else {
        None
    };
    *lock(&shared.media) = endpoints;

    let udp_endpoints = if config.carriers.contains(RelayCarriers::UDP_UNICAST) {
        match start_udp_unicast(shared, config) {
            Ok((udp, endpoints)) => {
                offer.udp = Some(udp);
                Some(endpoints)
            }
            Err(error) => {
                log::warn!("UDP unicast endpoint could not start: {error}");
                None
            }
        }
    } else {
        None
    };
    *lock(&shared.udp_media) = udp_endpoints;
    if config.carriers.contains(RelayCarriers::UDP_MULTICAST) {
        offer.multicast = true;
    }

    connection.write_text(
        Kind::Control,
        &xml::enabled_streams_with_offer(
            config.kinds.contains(Kinds::VIDEO),
            config.kinds.contains(Kinds::AUDIO),
            true,
            &offer,
        ),
    )?;
    connection.write_text(Kind::Control, &xml::tally(false, false))?;

    Ok(connection)
}

/// Media endpoints bound for one control session. Dropping it stops the accept
/// threads and joins them.
struct MediaEndpoints {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for MediaEndpoints {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Binds the video and audio multi-TCP listeners for one session and returns their
/// ports with the endpoint handle.
fn start_multi_tcp(
    shared: &Arc<Shared>,
    config: &ReceiverConfig,
    peer_ip: IpAddr,
) -> std::io::Result<(u16, u16, MediaEndpoints)> {
    let bind_ip = config
        .interface
        .map(IpAddr::V4)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let video = TcpListener::bind(SocketAddr::new(bind_ip, 0))?;
    let audio = TcpListener::bind(SocketAddr::new(bind_ip, 0))?;
    let video_port = video.local_addr()?.port();
    let audio_port = audio.local_addr()?.port();
    video.set_nonblocking(true)?;
    audio.set_nonblocking(true)?;

    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();

    for listener in [video, audio] {
        let shared = Arc::clone(shared);
        let stop = Arc::clone(&stop);
        threads.push(
            thread::Builder::new()
                .name("nct-multitcp-accept".into())
                .spawn(move || {
                    let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, peer)) => {
                                if peer.ip() != peer_ip || served.load(Ordering::Relaxed) >= 4 {
                                    continue;
                                }
                                let shared = Arc::clone(&shared);
                                let stop = Arc::clone(&stop);
                                let served = Arc::clone(&served);
                                served.fetch_add(1, Ordering::Relaxed);
                                let _ = thread::Builder::new()
                                    .name("nct-multitcp-pair".into())
                                    .spawn(move || {
                                        serve_multi_tcp_pair(stream, peer, shared, stop);
                                        served.fetch_sub(1, Ordering::Relaxed);
                                    });
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(20));
                            }
                            Err(error) => {
                                log::warn!("multi-TCP accept failed: {error}");
                                thread::sleep(Duration::from_millis(20));
                            }
                        }
                    }
                })?,
        );
    }

    Ok((video_port, audio_port, MediaEndpoints { stop, threads }))
}

static NEXT_UDP_ID: AtomicU64 = AtomicU64::new(0x9e37_79b9);

fn next_udp_stream_id() -> u32 {
    let counter = NEXT_UDP_ID.fetch_add(0x9e37_79b9, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    ((counter ^ now.rotate_left(17)) as u32) | 1
}

/// Binds the video and audio UDP unicast sockets for one session and returns the
/// ports and stream identifiers with the endpoint handle.
type UdpStreams = ((u16, u32), (u16, u32));

fn start_udp_unicast(
    shared: &Arc<Shared>,
    config: &ReceiverConfig,
) -> std::io::Result<(UdpStreams, MediaEndpoints)> {
    let bind_ip = config
        .interface
        .map(IpAddr::V4)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    let mut streams = Vec::new();

    for _ in 0..2 {
        let socket = UdpSocket::bind(SocketAddr::new(bind_ip, 0))?;
        let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
        let port = socket.local_addr()?.port();
        let id = next_udp_stream_id();
        streams.push((port, id));

        let shared = Arc::clone(shared);
        let stop = Arc::clone(&stop);
        threads.push(
            thread::Builder::new()
                .name("nct-udp-in".into())
                .spawn(move || {
                    receive_udp_stream(socket, id, shared, stop, true);
                })?,
        );
    }

    Ok(((streams[0], streams[1]), MediaEndpoints { stop, threads }))
}

/// Answers probes and reassembles one UDP media stream into frames.
fn receive_udp_stream(
    socket: UdpSocket,
    id: u32,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    answer_probes: bool,
) {
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    let mut reassembler = UdpReassembler::new(id, Limits::DEFAULT);
    let mut buffer = vec![0u8; 65_536];
    let mut out = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                let datagram = &buffer[..length];
                if answer_probes && is_probe(datagram, &[id]) {
                    if let Ok(probe) = <&[u8; 7]>::try_from(datagram) {
                        let _ = socket.send_to(&probe_reply(probe), from);
                    }
                    continue;
                }

                reassembler.push(datagram, &mut out);
                for frame in out.drain(..) {
                    match frame {
                        Ok(frame) => {
                            let _ = handle_frame(frame, &shared);
                        }
                        Err(error) => {
                            log::warn!("ignoring a malformed UDP media message: {error}");
                        }
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                log::debug!("UDP receive failed: {error}");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Joins the announced multicast streams and starts one receive thread per stream.
fn start_multicast_endpoints(
    shared: &Arc<Shared>,
    streams: &[MulticastStream],
    config: &ReceiverConfig,
) {
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    let (mut have_video, mut have_audio) = (false, false);

    for stream in streams {
        let is_video = match stream.kind.as_str() {
            names::STREAM_TYPE_FULL if !have_video => {
                have_video = true;
                true
            }
            names::STREAM_TYPE_AUDIO if !have_audio => {
                have_audio = true;
                false
            }
            _ => continue,
        };
        let _ = is_video;

        match multicast::join_stream(stream, config.interface) {
            Ok(socket) => {
                let shared = Arc::clone(shared);
                let stop = Arc::clone(&stop);
                let id = stream.id;
                match thread::Builder::new()
                    .name("nct-multicast-in".into())
                    .spawn(move || receive_udp_stream(socket, id, shared, stop, false))
                {
                    Ok(thread) => threads.push(thread),
                    Err(error) => log::warn!("multicast receive thread failed: {error}"),
                }
            }
            Err(error) => log::warn!("multicast join for {} failed: {error}", stream.address),
        }
    }

    *lock(&shared.multicast_media) = if threads.is_empty() {
        None
    } else {
        Some(MediaEndpoints { stop, threads })
    };
}

/// Serves one accepted sender connection: dial back to its source port, write the
/// tick on the accepted connection, and merge both chunk streams into one reassembler.
fn serve_multi_tcp_pair(
    mut accepted: TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    let callback = match TcpStream::connect_timeout(&peer, Duration::from_secs(3)) {
        Ok(stream) => stream,
        Err(error) => {
            log::debug!("multi-TCP callback to {peer} failed: {error}");
            return;
        }
    };

    if let Err(error) = accepted.write_all(&TICK) {
        log::debug!("multi-TCP tick write to {peer} failed: {error}");
        return;
    }

    for stream in [&accepted, &callback] {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    }

    let done = Arc::new(AtomicBool::new(false));
    let reassembler = Arc::new(Mutex::new(TcpReassembler::new(Limits::DEFAULT)));

    let first_done = Arc::clone(&done);
    let first_reassembler = Arc::clone(&reassembler);
    let first_shared = Arc::clone(&shared);
    let first_stop = Arc::clone(&stop);
    let reader = thread::Builder::new()
        .name("nct-multitcp-reader".into())
        .spawn(move || {
            read_multi_tcp_stream(
                accepted,
                first_shared,
                first_stop,
                first_done,
                first_reassembler,
            );
        });

    read_multi_tcp_stream(callback, shared, stop, done, reassembler);

    if let Ok(handle) = reader {
        let _ = handle.join();
    }
}

/// Reads chunks from one of the two connections of a multi-TCP pair and feeds the
/// shared reassembler. A read timeout resumes the same chunk.
fn read_multi_tcp_stream(
    stream: TcpStream,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    reassembler: Arc<Mutex<TcpReassembler>>,
) {
    let mut reader = ChunkReader::new(stream);

    while !stop.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed) {
        let chunk = match reader.read_chunk() {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => {
                log::debug!("multi-TCP read failed: {error}");
                break;
            }
        };

        let mut frames = Vec::new();
        let result = {
            let mut guard = lock(&reassembler);
            guard.push(chunk, &mut frames)
        };
        if let Err(error) = result {
            log::warn!("multi-TCP reassembly failed: {error}");
            break;
        }
        for frame in frames {
            match frame {
                Ok(frame) => {
                    let _ = handle_frame(frame, &shared);
                }
                Err(error) => log::warn!("ignoring a malformed multi-TCP message: {error}"),
            }
        }
    }

    done.store(true, Ordering::Relaxed);
}

/// Reads frames, follows a routing redirect, and reconnects with a backoff when the
/// session ends (§4.4).
///
/// A redirect and a lost source both leave the same inner loop and enter the same
/// reconnect code; the only difference is that a redirect changes the address and
/// opens the new session at once, while a lost source keeps the address and waits out
/// its backoff.
fn read_loop(
    mut connection: Connection,
    shared: Arc<Shared>,
    mut target: String,
    config: ReceiverConfig,
) {
    let mut attempt: u32 = 0;

    'session: loop {
        loop {
            if shared.closed.load(Ordering::Relaxed) {
                break 'session;
            }

            match connection.read_frame_within(SESSION_POLL) {
                Ok(Wait::Frame(frame)) => {
                    let step = handle_frame(frame, &shared);
                    if let Some(streams) = lock(&shared.pending_multicast).take() {
                        start_multicast_endpoints(&shared, &streams, &config);
                    }
                    match step {
                        Step::Continue => {}
                        Step::Redirect => break,
                        Step::Stop => break 'session,
                    }
                }
                Ok(Wait::Idle) => {}
                Ok(Wait::End) => {
                    // End of stream at a frame boundary is a clean end (§4.4), not an
                    // error, and still a reason to look for the source again.
                    log::debug!("source closed the session at a frame boundary");
                    break;
                }
                Err(error) => {
                    if !shared.closed.load(Ordering::Relaxed) {
                        log::warn!("session read failed: {error}");
                    }

                    break;
                }
            }
        }

        // A routing message asked this receiver to move. The old session is shut down
        // after the all-false enabled-streams element was written on it (§3.7), and the
        // new one is opened on the address the message named, immediately and through
        // the same opening sequence and reconnect loop as any other session.
        if let Some(next) = shared.take_redirect() {
            if shared.closed.load(Ordering::Relaxed) {
                break;
            }

            target = next;
            attempt = 0;

            if let Some(old) = lock(&shared.writer).take() {
                old.shutdown();
            }

            push_event(&shared, Event::State(State::Connecting));
            log::debug!("opening the routing target {target}");

            match open_session(&target, &config, &shared) {
                Ok(next) => {
                    connection = next;
                    push_event(&shared, Event::State(State::Connected));

                    continue 'session;
                }
                Err(error) => {
                    log::warn!("cannot open the routing target {target}: {error}");
                    // Fall through to the ordinary policy: a reconnect, when the
                    // caller asked for one, retries the routing target rather than the
                    // router it came from.
                }
            }
        }

        let (min, max) = match config.reconnect {
            ReconnectPolicy::None => break,
            ReconnectPolicy::Always { min, max } => (min, max),
        };

        attempt = attempt.saturating_add(1);
        push_event(&shared, Event::State(State::Reconnecting { attempt }));

        let delay = backoff(min, max, attempt);
        log::debug!("reconnecting in {delay:?} (attempt {attempt})");

        if !sleep_until(delay, &shared) {
            break;
        }

        match open_session(&target, &config, &shared) {
            Ok(next) => {
                connection = next;
                attempt = 0;
                push_event(&shared, Event::State(State::Connected));
            }
            Err(error) => {
                log::debug!("reconnect failed: {error}");
            }
        }
    }

    *lock(&shared.media) = None;
    *lock(&shared.udp_media) = None;
    *lock(&shared.multicast_media) = None;
    *lock(&shared.pending_multicast) = None;

    if !shared.closed.swap(true, Ordering::Relaxed) {
        push_event(&shared, Event::State(State::Disconnected));
    }

    shared.events.close();
}

impl Shared {
    /// Takes the address a routing message asked this receiver to open next.
    fn take_redirect(&self) -> Option<String> {
        lock(&self.routing).pending.take()
    }
}

/// The delay before attempt `attempt`: doubling from `min`, never past `max`.
fn backoff(min: Duration, max: Duration, attempt: u32) -> Duration {
    let factor = 1u32
        .checked_shl(attempt.saturating_sub(1).min(16))
        .unwrap_or(u32::MAX);

    min.saturating_mul(factor).min(max)
}

/// Sleeps in short steps so that a caller's `close` is noticed promptly.
///
/// Returns whether the session should carry on; `false` means it was closed while
/// waiting.
fn sleep_until(delay: Duration, shared: &Shared) -> bool {
    let deadline = Instant::now() + delay;

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            return false;
        }

        let now = Instant::now();

        if now >= deadline {
            return true;
        }

        thread::sleep(SESSION_POLL.min(deadline - now));
    }
}

/// What the reading loop does after one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Stay on this session and read the next frame.
    Continue,

    /// Leave this session and open the address a routing message named.
    Redirect,

    /// End the receiver for good: the source refused it, or it followed as many
    /// routing hops as [`MAX_ROUTING_HOPS`] allows.
    Stop,
}

/// Handles one frame; the return value says what happens to the session next.
fn handle_frame(frame: Frame, shared: &Shared) -> Step {
    match frame.kind {
        Kind::Control | Kind::Metadata => match frame.text() {
            Ok(text) => {
                // Kind 3 carries both this protocol's own documents (the tally echo,
                // capabilities) and free-form per-frame metadata from the sender. A
                // document named like a control message is handled; anything else is
                // what the caller asked for and is delivered to it (`control.md` §3.2,
                // §3.7).
                let is_control = Element::parse(text.as_bytes())
                    .ok()
                    .is_some_and(|element| names_a_control_message(element.name()));

                if is_control {
                    match Element::parse(text.as_bytes()) {
                        Ok(element) if element.name() == names::MULTICAST_ANNOUNCEMENT => {
                            *lock(&shared.pending_multicast) =
                                Some(multicast::parse_announcement(text));

                            Step::Continue
                        }
                        Ok(element) => handle_text(&element, shared),
                        Err(error) => {
                            log::warn!("ignoring a malformed text message: {error}");

                            Step::Continue
                        }
                    }
                } else {
                    if push_event(shared, Event::Metadata(Metadata::new(text))) {
                        log::debug!("dropped a metadata document: the caller is behind");
                    }

                    Step::Continue
                }
            }
            Err(error) => {
                log::warn!("ignoring a text frame without valid text: {error}");

                Step::Continue
            }
        },
        Kind::Video => {
            handle_picture(frame, shared);

            Step::Continue
        }
        Kind::Audio => {
            handle_audio(frame, shared);

            Step::Continue
        }
    }
}

/// Turns one audio container into an [`Event::Audio`] or an [`Event::EncodedAudio`]
/// (`audio.md` §3.2, §3.3, §3.4).
fn handle_audio(frame: Frame, shared: &Shared) {
    let header = match audio::AudioHeader::parse(&frame.extension) {
        Ok(header) => header,
        Err(error) => {
            log::warn!("ignoring an audio block with a bad header: {error}");
            shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return;
        }
    };

    let codec = match audio::codec_from_tag(header.fourcc) {
        Some(codec) => codec,
        None => {
            log::debug!("ignoring an audio block in a format this build does not know");
            shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return;
        }
    };

    match codec {
        AudioCodec::BlockScaled => {
            match audio::decode_block_scaled(
                &frame.payload,
                header.channels as usize,
                header.samples as usize,
            ) {
                Ok(floats) => deliver_audio(&header, floats, shared),
                Err(error) => {
                    log::warn!("ignoring an audio block the decoder rejected: {error}");
                    shared.audio_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        AudioCodec::Float => {
            // The lossless payload of §3.4: every sample comes back exactly as it
            // was sent, `-0.0` and NaN included. A payload whose length disagrees
            // with its own bitmap is refused here and counted as dropped.
            match audio::decode_lossless(
                &frame.payload,
                header.channels as usize,
                header.samples as usize,
            ) {
                Ok(floats) => deliver_audio(&header, floats, shared),
                Err(error) => {
                    log::warn!("ignoring a lossless audio block the decoder rejected: {error}");
                    shared.audio_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        AudioCodec::Aac => {
            // The caller encoded these bytes; this build only names the codec and the
            // geometry in the header and hands the access unit back untouched.
            let data: Arc<[u8]> = Arc::from(frame.payload.into_boxed_slice());
            let mut unit = EncodedAudio::new(
                AudioCodec::Aac,
                header.samples,
                header.channels,
                header.rate,
                data,
            );

            if let Some(pts) = wire_time(header.timestamp) {
                unit = unit.with_pts(pts);
            }

            shared.audio_frames.fetch_add(1, Ordering::Relaxed);
            shared
                .audio_bytes
                .fetch_add(unit.data.len() as u64, Ordering::Relaxed);

            if push_event(shared, Event::EncodedAudio(unit)) {
                shared.audio_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Wraps decoded floats as an [`Event::Audio`] and offers it to the caller.
///
/// Both float payloads of §3.3 and §3.4 deliver through here, so a caller sees one
/// shape whether the source sent the block-scaled or the lossless format.
fn deliver_audio(header: &audio::AudioHeader, floats: Vec<f32>, shared: &Shared) {
    let block = match audio::floats_to_frame(floats, header.channels, header.rate) {
        Ok(block) => block,
        Err(error) => {
            log::warn!("ignoring an audio block that cannot be wrapped: {error}");
            shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return;
        }
    };

    // A zero stamp means the source did not put this block on the clock. Reporting
    // it as 1970 would make a synchroniser treat the block as decades old and
    // discard it, so an unstamped block is reported as "unknown" instead.
    let block = match wire_time(header.timestamp) {
        Some(pts) => block.with_pts(pts),
        None => block,
    };

    shared.audio_frames.fetch_add(1, Ordering::Relaxed);
    shared
        .audio_bytes
        .fetch_add(block.data().len() as u64, Ordering::Relaxed);

    if push_event(shared, Event::Audio(block)) {
        shared.audio_dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether an element name is one of this layer's own control messages.
///
/// The protocol gives its own elements the control prefix; the extensions this build
/// does not implement use the extension prefix. Everything else on kind 3 is the
/// sender's metadata (`control.md` §3.7).
fn names_a_control_message(name: &str) -> bool {
    name.starts_with(names::CONTROL_PREFIX) || name.starts_with(names::EXTENSION_PREFIX)
}

/// Applies one text message to the session state.
fn handle_text(element: &Element, shared: &Shared) -> Step {
    match element.name() {
        names::CAPABILITIES => {
            // §3.7: the source may advertise what it can do, one attribute per capability.
            let mut peer = lock(&shared.peer);

            for (key, value) in element.attributes() {
                if !peer.capabilities.iter().any(|(known, _)| known == key) {
                    peer.capabilities.push((key.clone(), value.clone()));
                }
            }

            Step::Continue
        }
        names::IDENTIFY => {
            lock(&shared.peer).name = element.attribute(names::NAME).map(ToOwned::to_owned);

            Step::Continue
        }
        names::VERSION => {
            // sdk, platform and any extension tokens are informational here. No
            // extension is advertised by this side, so every extension message is
            // ignored (§4.6).
            log::debug!(
                "source advertises sdk {:?} on {:?}",
                element.attribute(names::SDK),
                element.attribute(names::PLATFORM)
            );

            Step::Continue
        }
        names::TALLY_ECHO => {
            let mut peer = lock(&shared.peer);
            peer.on_program = element.flag(names::ON_PROGRAM).unwrap_or(false);
            peer.on_preview = element.flag(names::ON_PREVIEW).unwrap_or(false);

            Step::Continue
        }
        names::KVM => remote_input(element, shared),
        names::REFUSED => {
            log::warn!(
                "source refused the session: {}",
                element
                    .attribute(names::REASON)
                    .unwrap_or("no reason given")
            );

            Step::Stop
        }
        names::ROUTING => routing(element, shared),
        other => {
            log::debug!("ignoring control message <{other}/>");

            Step::Continue
        }
    }
}

/// Applies one remote-input element from the source (`kvm.md` §1.2).
///
/// The source's address is kept on the peer, where [`MediaSource::peer_info`]
/// exposes it. When the caller configured an address of its own, the receiver answers
/// with it once per session; a caller that configured none sends nothing at all,
/// because the library does not invent an address. The library does not connect to
/// either address: the event framing on it is not known yet.
fn remote_input(element: &Element, shared: &Shared) -> Step {
    let Some(address) = element
        .attribute(names::KVM_SOURCE)
        .filter(|address| !address.is_empty())
    else {
        log::debug!("ignoring a remote-input element with no source address");

        return Step::Continue;
    };

    lock(&shared.peer).remote_input = Some(address.to_owned());

    let Some(own) = shared.own_remote_input.as_deref() else {
        // The default: no answer is sent, and no address is made up for it
        // (`kvm.md` §1.2).
        return Step::Continue;
    };

    if shared.remote_input_answered.swap(true, Ordering::Relaxed) {
        // A source that repeats its element within one session gets one answer.
        return Step::Continue;
    }

    let document = xml::remote_input_receiver(own);
    let mut writer = lock(&shared.writer);

    if let Some(connection) = writer.as_mut()
        && let Err(error) = connection.write_text(Kind::Metadata, &document)
    {
        log::warn!("cannot answer the source's remote-input element: {error}");
    }

    log::debug!("named this receiver's remote-input endpoint at {own}");

    Step::Continue
}

/// Applies one routing message: follow it, or keep the caller's choice
/// (`control.md` §3.7).
///
/// The message must come from the session's own source, which is where it arrived;
/// it is the router's declaration that it forwards receivers rather than carrying
/// media. The receiver answers with the all-false enabled-streams element the chapter
/// asks for, then leaves the rest of the move to the reading loop, which owns the
/// connection and the target address.
fn routing(element: &Element, shared: &Shared) -> Step {
    let Some(ip) = element.attribute(names::IP) else {
        log::warn!("ignoring a routing message with no {} attribute", names::IP);

        return Step::Continue;
    };
    let ip = ip.to_owned();
    let name = element.attribute(names::NAME).map(ToOwned::to_owned);
    let offered = {
        let routing = lock(&shared.routing);

        routing.hops.saturating_add(1)
    };

    if !shared.follow_routing {
        lock(&shared.routing).last = Some(RoutingRedirect {
            ip: ip.clone(),
            name,
            hop: offered,
            followed: false,
        });
        log::info!(
            "not following the routing message for {ip} (hop {offered}): this receiver \
             keeps the source it chose"
        );

        return Step::Continue;
    }

    if offered > MAX_ROUTING_HOPS {
        lock(&shared.routing).last = Some(RoutingRedirect {
            ip: ip.clone(),
            name,
            hop: offered,
            followed: false,
        });
        log::error!(
            "routing stopped at {ip}: hop {offered} is past the limit of {MAX_ROUTING_HOPS}; \
             the source is not followed further"
        );

        return Step::Stop;
    }

    {
        let mut routing = lock(&shared.routing);

        routing.hops = offered;
        routing.last = Some(RoutingRedirect {
            ip: ip.clone(),
            name,
            hop: offered,
            followed: true,
        });
        routing.pending = Some(ip.clone());
    }

    // §3.7: the receiver stops the streams on the routing connection. The element is
    // sent back before the session is left; a failed write changes nothing, because
    // the connection is about to be closed anyway.
    if let Some(connection) = lock(&shared.writer).as_mut()
        && let Err(error) =
            connection.write_text(Kind::Control, &xml::enabled_streams(false, false, false))
    {
        log::debug!("cannot stop the streams on the routing connection: {error}");
    }

    log::info!("following the routing message for {ip} at hop {offered} of {MAX_ROUTING_HOPS}");

    Step::Redirect
}

/// Decodes one kind-7 frame and offers it to the caller.
fn handle_picture(frame: Frame, shared: &Shared) {
    let header = match PictureHeader::parse(&frame.extension) {
        Ok(header) => header,
        Err(error) => {
            log::warn!("ignoring a picture with a bad extension header: {error}");

            return;
        }
    };

    #[cfg(test)]
    {
        *lock(&shared.last_header) = Some(header.clone());
    }

    if header.layout.is_decoded_picture() {
        let picture = match codec::decode(
            &frame.payload,
            header.layout,
            header.width,
            header.height,
            header.field,
        ) {
            Ok(picture) => picture,
            Err(error) => {
                log::warn!("ignoring a picture the codec rejected: {error}");
                shared.video_dropped.fetch_add(1, Ordering::Relaxed);

                return;
            }
        };

        // The source's own place on the clock (`video.md` §3.2). Zero is "the peer
        // did not stamp this picture", which must not become 1970. The stamp travels
        // beside the planes so that both delivery paths report it.
        //
        // The colour description and the source depth come out of the same extension
        // header's metadata (§2.3, §2.4). A missing or unreadable one is the documented
        // default; the parse logs the unreadable case and never refuses the picture.
        let described = crate::wire::color::parse_description(&header.metadata);
        let decoded = Decoded {
            picture,
            pts: wire_time(header.timestamp),
            color: described.color,
            depth: described.depth,
        };

        shared.video_frames.fetch_add(1, Ordering::Relaxed);
        shared
            .video_bytes
            .fetch_add(frame.payload.len() as u64, Ordering::Relaxed);

        // The picture is converted on the caller's thread: a caller that lends a
        // buffer has it written straight into that memory, and one that calls `recv`
        // gets the same frame it always did.
        if shared.events.push(Delivery::Picture(decoded)) {
            shared.video_dropped.fetch_add(1, Ordering::Relaxed);
        }

        return;
    }

    match header.layout {
        Layout::H264 | Layout::Hevc => {
            let codec = if header.layout == Layout::H264 {
                Codec::H264
            } else {
                Codec::H265
            };

            // UNVERIFIED: the video extension header of video.md §3.2 carries no
            // keyframe flag. Every access unit is reported as a keyframe, which is
            // true for an intra-only sender and only a hint otherwise.
            let data: Arc<[u8]> = Arc::from(frame.payload.into_boxed_slice());
            let encoded = EncodedFrame {
                codec,
                keyframe: true,
                width: header.width,
                height: header.height,
                data,
                pts: wire_time(header.timestamp),
            };

            shared.video_frames.fetch_add(1, Ordering::Relaxed);
            shared
                .video_bytes
                .fetch_add(encoded.data.len() as u64, Ordering::Relaxed);

            if push_event(shared, Event::Encoded(encoded)) {
                shared.video_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        other => {
            log::debug!("ignoring a {other:?} payload: this build does not decode it");
        }
    }
}

/// Converts a wire timestamp to a duration.
///
/// The picture and audio extension headers carry their timestamp in 100 ns units
/// since the Unix epoch. A stamp of zero, or one before the epoch, means the source
/// did not place the media on the clock; it is reported as unknown rather than as
/// 1970, which a synchroniser would discard as decades old.
fn wire_time(stamp: i64) -> Option<Duration> {
    if stamp <= 0 {
        return None;
    }

    let hundred_ns = u64::try_from(stamp).ok()?;

    Some(Duration::from_nanos(hundred_ns.checked_mul(100)?))
}

/// Offers an event that needs no conversion to the caller.
///
/// Returns whether the queue had to drop the oldest item to make room.
fn push_event(shared: &Shared, event: Event) -> bool {
    shared.events.push(Delivery::Event(event))
}

/// Converts a decoded picture to one RGBA frame, allocating its buffer.
///
/// The conversion uses the matrix and range of the description the picture's metadata
/// carried; a picture that carried none is converted with the documented Rec. 709,
/// limited-range default (`video.md` §2.4). The frame also carries the source depth the
/// metadata stated, or the documented 8-bit default when it stated none (§2.3).
fn to_video(decoded: &Decoded) -> Result<VideoFrame, ConduitError> {
    let planar = planar(&decoded.picture);
    let width = planar.luma.width;
    let height = planar.luma.height;
    let needed = rgba_bytes(width, height)?;
    let color = decoded.color.unwrap_or_default();
    let (matrix, range) = color.coefficients();
    let mut rgba = vec![0u8; needed];

    planes_to_rgba8(&planar, &mut rgba, matrix, range)?;

    let frame = VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(rgba.into_boxed_slice()),
    )?;

    // Keep whether the source actually claimed a description apart from the effective
    // one: a caller can then tell "this picture says Rec. 601" from "this picture says
    // nothing and Rec. 709 is assumed".
    let frame = match decoded.color {
        Some(declared) => frame.with_color(declared),
        None => frame,
    };

    // The same distinction for the depth of §2.3: a source that stated ten bits is not
    // the same as one that stated nothing, even though both were converted to RGBA8.
    let frame = match decoded.depth {
        Some(declared) => frame.with_bit_depth(declared),
        None => frame,
    };

    Ok(match decoded.pts {
        Some(pts) => frame.with_pts(pts),
        None => frame,
    })
}

/// Converts a decoded picture into the caller's own slice.
///
/// Nothing is allocated: the planes the decoder produced are borrowed and the kernel
/// writes RGBA straight into `out`. A slice that cannot hold the whole picture is
/// refused before a single byte is written, so the caller's memory is never cropped
/// into or overrun. The matrix and range come from the picture's own description, on
/// the same terms as [`to_video`], and so does the reported source depth.
fn picture_into(decoded: &Decoded, out: &mut [u8]) -> Result<PictureInfo, ConduitError> {
    let planar = planar(&decoded.picture);
    let width = planar.luma.width;
    let height = planar.luma.height;
    let needed = rgba_bytes(width, height)?;
    let color = decoded.color.unwrap_or_default();
    let (matrix, range) = color.coefficients();

    let available = out.len();

    // `get_mut` is both the size check and the slice that the kernel may write; it
    // cannot reach past the end of what the caller lent.
    let target = out
        .get_mut(..needed)
        .ok_or(ConduitError::BufferTooSmall { needed, available })?;

    planes_to_rgba8(&planar, target, matrix, range)?;

    Ok(PictureInfo {
        format: PixelFormat::Rgba8,
        width,
        height,
        stride: width as usize * PixelFormat::Rgba8.bytes_per_pixel(),
        pts: decoded.pts,
        color,
        bit_depth: decoded.depth.unwrap_or_default(),
        declared_bit_depth: decoded.depth,
    })
}

/// Borrows the planes of one decoded picture.
fn planar(picture: &Picture) -> PlanarPicture<'_> {
    let planes = &picture.planes;

    PlanarPicture {
        luma: view(&planes[0]),
        cb: view(&planes[1]),
        cr: view(&planes[2]),
        alpha: if planes[3].width == 0 {
            None
        } else {
            Some(view(&planes[3]))
        },
    }
}

/// The bytes one tightly packed RGBA8 picture of this geometry needs.
fn rgba_bytes(width: u32, height: u32) -> Result<usize, ConduitError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(PixelFormat::Rgba8.bytes_per_pixel()))
        .ok_or(ConduitError::Invalid("picture size overflows"))
}

/// Borrows one decoded plane.
fn view(plane: &Plane) -> PlaneView<'_> {
    PlaneView {
        data: &plane.data,
        width: plane.width,
        height: plane.height,
        stride: plane.stride,
    }
}

/// Locks a mutex, recovering from a poisoned lock rather than panicking.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A receiver's shared state, with no socket and no reading thread.
    fn detached() -> Shared {
        Shared {
            writer: Mutex::new(None),
            events: Queue::new(EVENT_QUEUE),
            closed: AtomicBool::new(false),
            media: Mutex::new(None),
            udp_media: Mutex::new(None),
            multicast_media: Mutex::new(None),
            pending_multicast: Mutex::new(None),
            peer: Mutex::new(Peer::default()),
            requested_quality: Mutex::new(StreamQuality::Full),
            own_remote_input: None,
            remote_input_answered: AtomicBool::new(false),
            follow_routing: true,
            routing: Mutex::new(Routing::default()),
            last_header: Mutex::new(None),
            video_frames: AtomicU64::new(0),
            video_bytes: AtomicU64::new(0),
            video_dropped: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_bytes: AtomicU64::new(0),
            audio_dropped: AtomicU64::new(0),
        }
    }

    /// One audio container carrying `header` and `payload`.
    fn audio_frame(header: &audio::AudioHeader, payload: Vec<u8>) -> Frame {
        Frame {
            kind: Kind::Audio,
            version: 0,
            extension: header.encode(),
            payload,
        }
    }

    /// One kind-7 frame carrying a flat 64 × 16 picture and `metadata`.
    fn picture_frame(metadata: &str) -> Frame {
        let pixels = vec![128u8; 64 * 16 * 4];
        let picture =
            crate::codec::picture_from_rgba(64, 16, Layout::Shq2, &pixels).expect("planes");
        let payload = crate::codec::encode(&picture, 98).expect("payload");
        let header = PictureHeader {
            layout: Layout::Shq2,
            width: 64,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 64.0 / 16.0,
            field: crate::wire::Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: metadata.to_owned(),
        };

        Frame {
            kind: Kind::Video,
            version: 0,
            extension: header.encode(),
            payload,
        }
    }

    /// The delivered picture and its description, for the metadata tests below.
    fn deliver(metadata: &str) -> VideoFrame {
        let shared = detached();

        handle_picture(picture_frame(metadata), &shared);

        assert_eq!(
            shared.video_frames.load(Ordering::Relaxed),
            1,
            "the picture was not accepted"
        );
        assert_eq!(shared.video_dropped.load(Ordering::Relaxed), 0);

        match shared.events.try_pop() {
            Some(Delivery::Picture(decoded)) => {
                to_video(&decoded).expect("the picture is still converted")
            }
            _ => panic!("the picture was not delivered"),
        }
    }

    /// The samples of `block` as their wire bit patterns.
    fn bits(block: &avconduit_core::AudioFrame) -> Vec<u32> {
        block
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| u32::from_le_bytes(*bytes))
            .collect()
    }

    /// One synthetic text container carrying `document`, as a peer would send it.
    fn control_frame(document: &str) -> Frame {
        let mut payload = document.as_bytes().to_vec();

        payload.push(0);

        Frame {
            kind: Kind::Control,
            version: crate::session::frame::TEXT_VERSION,
            extension: Vec::new(),
            payload,
        }
    }

    /// The source's remote-input element is parsed out of a control frame and its
    /// address survives on the peer (`kvm.md` §1.2).
    #[test]
    fn a_source_remote_input_element_is_parsed_and_kept() {
        let shared = detached();
        let address = "192.0.2.10:5960";
        let document = xml::remote_input_source(address);

        assert_eq!(
            handle_frame(control_frame(&document), &shared),
            Step::Continue
        );
        assert_eq!(
            lock(&shared.peer).remote_input.as_deref(),
            Some(address),
            "the address the source named was not kept"
        );
    }

    /// No element, an element without the attribute, and an empty attribute are all
    /// `None`; none of them becomes an empty string that looks like an address
    /// (`kvm.md` §1.2).
    #[test]
    fn an_absent_remote_input_address_is_none_not_an_empty_string() {
        let shared = detached();

        handle_frame(control_frame(&xml::identify("Peer")), &shared);
        assert_eq!(lock(&shared.peer).remote_input, None);

        handle_frame(control_frame(&format!("<{}/>", names::KVM)), &shared);
        assert_eq!(lock(&shared.peer).remote_input, None);

        handle_frame(control_frame(&xml::remote_input_source("")), &shared);
        assert_eq!(lock(&shared.peer).remote_input, None);
    }

    /// A peer's remote-input element is recorded, but a receiver that configured no
    /// endpoint of its own invents no answer (`kvm.md` §1.2).
    #[test]
    fn a_peer_element_is_kept_and_no_answer_is_made_up() {
        let shared = detached();
        let address = "192.0.2.10:5960";

        handle_frame(control_frame(&xml::remote_input_source(address)), &shared);

        assert_eq!(lock(&shared.peer).remote_input.as_deref(), Some(address));
        assert!(
            !shared.remote_input_answered.load(Ordering::Relaxed),
            "a receiver with no endpoint of its own answered a peer's element"
        );
    }

    /// A receiver that configured an endpoint answers a peer's element once, and a
    /// repeated element does not make it answer again (`kvm.md` §1.2).
    #[test]
    fn a_configured_endpoint_answers_a_peers_element_once() {
        let mut shared = detached();
        shared.own_remote_input = Some("192.0.2.11:5961".to_owned());
        let document = xml::remote_input_source("192.0.2.10:5960");

        handle_frame(control_frame(&document), &shared);

        assert!(
            shared.remote_input_answered.load(Ordering::Relaxed),
            "a configured endpoint did not answer a peer's element"
        );

        // The flag stays set, which is what suppresses the second answer.
        handle_frame(control_frame(&document), &shared);

        assert!(shared.remote_input_answered.load(Ordering::Relaxed));
    }

    #[test]
    fn a_zero_wire_timestamp_is_unknown_not_1970() {
        // A peer that does not stamp its media writes zero; reporting it as 1970
        // would make every block look decades old to a synchroniser.
        assert_eq!(wire_time(0), None);
        assert_eq!(wire_time(-1), None);
        assert_eq!(wire_time(10_000_000), Some(Duration::from_secs(1)));
    }

    #[test]
    fn a_lossless_block_reaches_the_caller_bit_for_bit() {
        let shared = detached();
        let header = audio::AudioHeader {
            fourcc: audio::FOURCC_IDF3,
            timestamp: 10_000_000,
            ..audio::AudioHeader::fowt(4, 2, 48_000)
        };

        // `-0.0` and a NaN have bit patterns of their own, so they must survive the
        // wire exactly as they were handed in.
        let floats = [
            0.5f32,
            -0.0,
            f32::from_bits(0x7fc0_1234),
            -1.5,
            0.25,
            -0.0,
            -0.0,
            -0.0,
        ];
        let payload = audio::encode_lossless(&floats, 2, 4).expect("encode");

        handle_audio(audio_frame(&header, payload), &shared);

        assert_eq!(shared.audio_frames.load(Ordering::Relaxed), 1);
        assert_eq!(shared.audio_dropped.load(Ordering::Relaxed), 0);

        match shared.events.try_pop() {
            Some(Delivery::Event(Event::Audio(block))) => {
                let sent: Vec<u32> = floats.iter().map(|sample| sample.to_bits()).collect();

                assert_eq!(block.channels(), 2);
                assert_eq!(block.samples(), 4);
                assert_eq!(bits(&block), sent);
                assert!(block.pts().is_some());
            }
            _ => panic!("the lossless block was not delivered as an audio event"),
        }
    }

    /// An unknown value in a colour description is the documented default, and the
    /// picture is still delivered (`video.md` §2.4).
    #[test]
    fn an_unknown_colour_description_falls_back_without_failing_the_picture() {
        let metadata = format!(
            "<{group}><{info} {primaries}=\"bt_999\" {transfer}=\"bt_999\" \
             {matrix}=\"bt_999\"/><{companion} {range}=\"sideways\"/></{group}>",
            group = names::METADATA_GROUP,
            info = names::COLOR_INFO,
            primaries = names::COLOR_PRIMARIES,
            transfer = names::COLOR_TRANSFER,
            matrix = names::COLOR_MATRIX,
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
        );

        let frame = deliver(&metadata);

        assert_eq!(frame.color(), ColorDescription::DEFAULT);
        assert_eq!(frame.declared_color(), Some(ColorDescription::DEFAULT));
    }

    /// The source depth is read from the same element as the range: a picture that states
    /// it reports it, and one that states nothing reports the documented default without
    /// a claim (`video.md` §2.3).
    #[test]
    fn a_stated_depth_reaches_the_delivered_picture_and_an_absent_one_is_the_default() {
        let stated = format!(
            "<{group}><{companion} {range}=\"full\" {bits}=\"10\"/></{group}>",
            group = names::METADATA_GROUP,
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
            bits = names::COLOR_BITS,
        );

        let frame = deliver(&stated);

        assert_eq!(frame.bit_depth(), BitDepth::Ten);
        assert_eq!(frame.declared_bit_depth(), Some(BitDepth::Ten));

        let frame = deliver("<title>no depth here</title>");

        assert_eq!(frame.bit_depth(), BitDepth::Eight);
        assert_eq!(frame.declared_bit_depth(), None);
    }

    /// An unknown depth is the documented 8-bit default with a log line; the rest of the
    /// description arrives and the picture is still delivered (`video.md` §2.3).
    #[test]
    fn an_unknown_depth_falls_back_without_failing_the_picture() {
        let metadata = format!(
            "<{group}><{info} {matrix}=\"bt_601\"/><{companion} {range}=\"full\" \
             {bits}=\"18\"/></{group}>",
            group = names::METADATA_GROUP,
            info = names::COLOR_INFO,
            matrix = names::COLOR_MATRIX,
            companion = names::COLOR_COMPANION,
            range = names::COLOR_RANGE,
            bits = names::COLOR_BITS,
        );

        let frame = deliver(&metadata);

        assert_eq!(frame.bit_depth(), BitDepth::Eight);
        assert_eq!(frame.declared_bit_depth(), Some(BitDepth::Eight));
        assert_eq!(
            frame.color().matrix,
            avconduit_core::ColorMatrixKind::Bt601,
            "the colour description must still arrive"
        );
    }

    /// A description that cannot be read at all is logged and treated as absent; it
    /// must not cost the caller the picture.
    #[test]
    fn a_malformed_colour_description_is_read_as_absent() {
        let metadata = format!(
            "<{info} {matrix}=\"bt_601\"",
            info = names::COLOR_INFO,
            matrix = names::COLOR_MATRIX,
        );

        let frame = deliver(&metadata);

        assert_eq!(frame.color(), ColorDescription::DEFAULT);
        assert_eq!(frame.declared_color(), None);
    }

    #[test]
    fn a_lossless_block_that_disagrees_with_its_bitmap_is_counted_as_dropped() {
        let shared = detached();
        let header = audio::AudioHeader {
            fourcc: audio::FOURCC_IDF3,
            ..audio::AudioHeader::fowt(4, 2, 48_000)
        };

        // The bitmap marks both channels present, but only one channel's samples
        // follow, so the length is one channel short of what the bitmap claims.
        let mut payload = vec![0b11u8, 0, 0, 0];
        payload.extend_from_slice(&[0u8; 4 * 4]);

        handle_audio(audio_frame(&header, payload), &shared);

        assert_eq!(shared.audio_frames.load(Ordering::Relaxed), 0);
        assert_eq!(shared.audio_dropped.load(Ordering::Relaxed), 1);
        assert!(shared.events.is_empty());
    }
}
