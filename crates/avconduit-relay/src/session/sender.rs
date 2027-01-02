//! A session that behaves as a source.
//!
//! The source is the TCP listener (`control.md` §2.1). [`Sender::bind`] listens on a
//! local port and accepts receivers continuously: every accepted connection becomes
//! one session on its own thread, with its own sending half and its own "this
//! session has built the media path" flag. Each session follows §4.3 in order: it
//! writes its own version element immediately, waits up to ten seconds for the
//! receiver's first frame, answers the identify element, and builds the media path
//! when the enabled-streams element arrives.
//!
//! §2.2 allows 64 concurrent sessions and 16 from one peer address. A connection
//! beyond either limit is closed without a message: this side advertises no
//! extension token, and a receiver that did not announce the extension tokens must
//! not be sent an element it does not understand.
//!
//! The path this layer builds is the inline one of `transport.md` §4.5: a kind-7
//! frame written whole on the session's own TCP connection, one frame at a time
//! under that session's writer lock, and scrambled by version 0's scheme B over the
//! extension header only. [`MediaSink::send_video`] encodes one picture and offers
//! the same bytes to every session that has built the path; when none has, the call
//! fails instead of blocking the caller. A write that fails retires only the
//! session it was written to: a source outlives its receivers and the other
//! receivers never notice (§4.4).
//!
//! A receiver can change the stream it gets while the session is open: the quality
//! request element of `control.md` §3.7 arrives on this same connection and updates
//! that session's choice. Because one encode serves every session, the source encodes
//! the lowest quality any active session asked for — one [`StreamQuality::Reduced`]
//! request gives every receiver the reduced picture until that session leaves — and
//! [`Sender::stream_quality`] reports the choice. See [`StreamQuality`] for the policy.
//!
//! A router is the same source with a target instead of media
//! ([`Sender::bind_router`]). It writes its version, then the routing message of §3.7
//! naming the target, and keeps the session open: §3.7 has the receiver stop its
//! streams on that connection before it opens the new one, so closing immediately
//! would race the receiver's work. A router never marks a session active, so no
//! picture or block is ever written on it.
//!
//! A caller that turns remote input on ([`Sender::bind_named_accepting_input`], or
//! [`avconduit_core::SenderConfig::accepts_input`] through the facade) makes the source
//! add the remote-input capability to its capability element and accept the input
//! events of `kvm.md` §5 and §6. It sends no source-to-receiver remote-input element:
//! the real source observed in `kvm.md` §1.2 sends none, and the client's events are
//! the value of the element on the control connection, which is what this source
//! reads. A receiver that answers with an endpoint of its own is still understood;
//! those answers are exposed by [`Sender::remote_input_answers`]. A receiver that
//! sends an event as the `u` attribute of a kind-3 remote-input element is decoded and
//! queued for the caller, in arrival order, through [`Sender::recv_event`]. Only a
//! source that advertised the capability accepts events: one with input turned off
//! discards them and counts the drop, so what the source advertises and what it
//! accepts are the same setting.

use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs,
    UdpSocket,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::{
    AudioCodec, AudioFrame, Codec, ConduitError, EncodedAudio, EncodedFrame, Event, KvmEvent,
    MediaSink, Metadata, RelayCarriers, RoutingTarget, Statistics, StreamQuality, StreamStats,
    TallyState, VideoFrame,
};
use avconduit_net::Queue;
use socket2::{Domain, Socket, Type};

use super::audio;
use super::carrier::{Carrier, TransportOffer, carrier_order};
use super::encoder::{EncodedPicture, PictureEncoder, ShqEncoder};
use super::frame::{
    Connection, Frame, Limits, SESSION_POLL, Wait, audio_message, audio_message_plain,
    picture_message, picture_message_plain,
};
use super::media::multi_tcp::write_striped;
use super::media::multicast::{self, MulticastOffer};
use super::media::udp::{Packets, probe, probe_reply};
use super::xml::{self, Element};
use crate::wire::names;
use crate::wire::{Field, Kind, Layout, PictureHeader, color, kvm};

/// The source's budget to read the receiver's first frame (`control.md` §2.2, §4.3, §5.3).
pub const FIRST_FRAME_DEADLINE: Duration = Duration::from_secs(10);

/// The most sessions one source serves at once (`control.md` §2.2).
pub(crate) const MAX_SESSIONS: usize = 64;

/// The most sessions one peer address may hold at once (`control.md` §2.2).
pub(crate) const MAX_SESSIONS_PER_ADDRESS: usize = 16;

/// How often the non-blocking accept loop checks for a shutdown.
const ACCEPT_POLL: Duration = Duration::from_millis(20);

/// How many remote-input events a source holds for a caller that is briefly late.
///
/// Input is small and interactive, so this is deeper than the eight pictures the
/// receiver keeps; an event that still overruns it is dropped and counted, because a
/// source must never stall its reading thread on a slow caller.
const KVM_QUEUE: usize = 64;

/// The name reported in the identify element when the caller gives none (`control.md`
/// §3.7).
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

/// A source that a caller publishes to, as a [`MediaSink`].
pub struct Sender {
    /// The bound address, for a caller that has to tell its receiver where to dial.
    local: SocketAddr,

    /// Session state shared with the accepting thread.
    shared: Arc<Shared>,

    /// The accepting thread, joined on shutdown.
    session: Mutex<Option<JoinHandle<()>>>,
}

/// Everything the accept loop, the session threads and the caller share.
struct Shared {
    /// The name to report in the identify element.
    name: String,

    /// Which media carriers this source may open.
    carriers: RelayCarriers,

    /// Whether this source advertises the remote-input capability and accepts
    /// events.
    ///
    /// `false` sends the capability element without a remote-input attribute and
    /// discards every event, which is what every source sent before this setting
    /// existed (`kvm.md` §1.1, §1.2). There is no endpoint address to report: this
    /// library neither opens nor serves one.
    accepts_input: bool,

    /// Where this source forwards receivers, when it is a router (`control.md` §3.7).
    ///
    /// A router carries no media: every receiver that connects is sent the routing
    /// message and the source never builds a media path. Held behind a mutex so a
    /// router can be pointed at a new target while it is running.
    routing: Mutex<Option<RoutingTarget>>,

    /// The picture encoder in use.
    encoder: Arc<dyn PictureEncoder>,

    /// Every accepted session, in arrival order (§2.1, §2.2).
    sessions: Mutex<Vec<Arc<Session>>>,

    /// The combined tally last echoed to the sessions (§3.7).
    ///
    /// The echo is pushed only when the combination changes, so the value the
    /// receivers last saw has to be remembered; comparing the combination with it
    /// is what keeps a receiver that repeats its tally from causing a storm.
    echoed: Mutex<Tally>,

    /// Held for one whole media send.
    ///
    /// It makes "encode once, then write to every session" one step, so the
    /// sessions cannot receive two pictures interleaved and the counters stay a
    /// count of pictures rather than of racing calls.
    media: Mutex<()>,

    /// Set by [`Sender::close`] and by the accept loop when it ends.
    closed: AtomicBool,

    /// Pictures written to at least one session.
    video_frames: AtomicU64,

    /// Payload bytes actually written, one payload per session that received it.
    video_bytes: AtomicU64,

    /// Pictures refused because no session had a path or every write failed.
    video_dropped: AtomicU64,

    /// Pictures offered so far, used to advance the timecode.
    frame_index: AtomicU64,

    /// Audio blocks written to at least one session.
    audio_frames: AtomicU64,

    /// Audio payload bytes actually written, one payload per session that received
    /// it.
    audio_bytes: AtomicU64,

    /// Audio blocks refused because no session had a path or every write failed.
    audio_dropped: AtomicU64,

    /// Keyframe requests accepted. The session's encoder is intra-only, so every
    /// picture already is a keyframe and each request is satisfied by the next one.
    keyframe_requests: AtomicU64,

    /// Remote-input events decoded and waiting for the caller (`kvm.md` §5, §6).
    ///
    /// Kept here rather than per session because [`Sender::recv_event`] reports one
    /// stream: input from every receiver arrives in the order the reading threads
    /// decode it.
    kvm_events: Queue<KvmEvent>,

    /// Remote-input events dropped: malformed, sent to a source that does not accept
    /// input, or dropped because the caller was behind.
    kvm_dropped: AtomicU64,
}

/// One accepted connection and the state that belongs to it alone.
struct Session {
    /// The peer's socket address, for the per-address limit (§2.2).
    peer: SocketAddr,

    /// The sending half of this session's connection, once it is configured.
    writer: Mutex<Option<Connection>>,

    /// Whether this session has built the inline media path (§4.3, step 6).
    active: AtomicBool,

    /// The tally this receiver last asked for.
    tally: Mutex<Tally>,

    /// The multi-TCP media path, when this session selected it.
    multi_tcp: Mutex<Option<MultiTcpPath>>,

    /// The UDP unicast media path, when this session selected it.
    udp: Mutex<Option<UdpPath>>,

    /// The multicast media path, when this session selected it.
    multicast: Mutex<Option<MulticastPath>>,

    /// The stream this receiver last asked for (`control.md` §3.7).
    quality: Mutex<StreamQuality>,

    /// The address this receiver answered with in its remote-input element
    /// (`kvm.md` §1.2), when it named one.
    remote_input: Mutex<Option<String>>,
}

impl Session {
    /// The stream this session last asked for.
    fn quality(&self) -> StreamQuality {
        *lock(&self.quality)
    }
}

/// One receiver's tally state (`control.md` §3.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tally {
    /// The program tally.
    on_program: bool,

    /// The preview tally.
    on_preview: bool,
}

impl Tally {
    /// Whether either tally is on.
    ///
    /// §3.7 withholds the echo after a receiver's identify while both are
    /// false; a change of the combination is echoed even when it turns everything
    /// off again.
    fn any(self) -> bool {
        self.on_program || self.on_preview
    }
}

impl From<Tally> for TallyState {
    fn from(tally: Tally) -> Self {
        Self::new(tally.on_program, tally.on_preview)
    }
}

impl Session {
    /// A session whose sending half has not been stored yet.
    fn new(peer: SocketAddr) -> Self {
        Self {
            peer,
            writer: Mutex::new(None),
            active: AtomicBool::new(false),
            tally: Mutex::new(Tally::default()),
            multi_tcp: Mutex::new(None),
            udp: Mutex::new(None),
            multicast: Mutex::new(None),
            quality: Mutex::new(StreamQuality::Full),
            remote_input: Mutex::new(None),
        }
    }
}

/// The two connections of one multi-TCP media type and its running sequence number.
struct MultiTcpPath {
    video: [TcpStream; 2],
    audio: [TcpStream; 2],
    video_seq: u32,
    audio_seq: u32,
}

impl MultiTcpPath {
    fn connect(ip: IpAddr, video_port: u16, audio_port: u16) -> io::Result<Self> {
        Ok(Self {
            video: tcp_pair(ip, video_port)?,
            audio: tcp_pair(ip, audio_port)?,
            video_seq: 0,
            audio_seq: 0,
        })
    }

    fn send_video(&mut self, message: &[u8]) -> io::Result<()> {
        write_striped(&mut self.video, message, &mut self.video_seq)
    }

    fn send_audio(&mut self, message: &[u8]) -> io::Result<()> {
        write_striped(&mut self.audio, message, &mut self.audio_seq)
    }
}

/// Opens the two connections of one multi-TCP media type: connect to the receiver
/// from a local port this side also listens on, then accept the receiver's callback
/// to that port.
fn tcp_pair(ip: IpAddr, port: u16) -> io::Result<[TcpStream; 2]> {
    let make = || -> io::Result<Socket> {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(socket2::Protocol::TCP))?;
        socket.set_reuse_address(true)?;
        Ok(socket)
    };

    let listener = make()?;
    listener.bind(&SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0).into())?;
    let local = listener
        .local_addr()?
        .as_socket()
        .ok_or_else(|| io::Error::other("multi-TCP local address is not IP"))?;
    let connector = make()?;

    if cfg!(target_os = "linux") {
        connector.bind(&local.into())?;
        listener.listen(4)?;
    } else {
        listener.listen(4)?;
        connector.bind(&local.into())?;
    }

    connector.connect_timeout(&SocketAddr::new(ip, port).into(), Duration::from_secs(5))?;
    let first: TcpStream = connector.into();
    let listener: TcpListener = listener.into();
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);

    let second = loop {
        match listener.accept() {
            Ok((stream, from)) if from.ip() == ip => break stream,
            Ok(_) if Instant::now() < deadline => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "multi-TCP: the receiver did not connect back",
                ));
            }
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    };

    second.set_nonblocking(false)?;
    for stream in [&first, &second] {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    }

    Ok([first, second])
}

/// The UDP unicast sockets, peer addresses and running packet sequence numbers.
struct UdpPath {
    video: UdpSocket,
    audio: UdpSocket,
    video_to: SocketAddr,
    audio_to: SocketAddr,
    video_id: u32,
    audio_id: u32,
    video_seq: u16,
    audio_seq: u16,
    video_packets: Packets,
    audio_packets: Packets,
}

impl UdpPath {
    fn connect(
        ip: IpAddr,
        (video_port, video_id): (u16, u32),
        (audio_port, audio_id): (u16, u32),
    ) -> io::Result<Self> {
        probe_udp(ip, video_port, video_id)?;
        probe_udp(ip, audio_port, audio_id)?;

        let video = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        let audio = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        let _ = socket2::SockRef::from(&video).set_send_buffer_size(8 << 20);
        let _ = socket2::SockRef::from(&audio).set_send_buffer_size(8 << 20);

        Ok(Self {
            video,
            audio,
            video_to: SocketAddr::new(ip, video_port),
            audio_to: SocketAddr::new(ip, audio_port),
            video_id,
            audio_id,
            video_seq: 0,
            audio_seq: 0,
            video_packets: Packets::default(),
            audio_packets: Packets::default(),
        })
    }

    fn send_video(&mut self, message: &[u8]) -> io::Result<()> {
        self.video_packets.send_message(
            &self.video,
            self.video_to,
            message,
            self.video_id,
            &mut self.video_seq,
        )
    }

    fn send_audio(&mut self, message: &[u8]) -> io::Result<()> {
        self.audio_packets.send_message(
            &self.audio,
            self.audio_to,
            message,
            self.audio_id,
            &mut self.audio_seq,
        )
    }
}

/// Probes one UDP port twice and waits for the XOR reply.
fn probe_udp(ip: IpAddr, port: u16, id: u32) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let request = probe(id);
    let expected = probe_reply(&request);
    let mut answered = false;

    for _ in 0..2 {
        socket.send_to(&request, SocketAddr::new(ip, port))?;
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            socket.set_read_timeout(Some(left))?;
            let mut buffer = [0u8; 16];
            match socket.recv_from(&mut buffer) {
                Ok((length, _)) if buffer[..length] == expected[..] => {
                    answered = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if answered {
            break;
        }
    }

    if answered {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("no reply to the probes of UDP port {port}"),
        ))
    }
}

/// The multicast send sockets, groups and packet sequence numbers for one session.
struct MulticastPath {
    video: UdpSocket,
    audio: UdpSocket,
    video_to: SocketAddr,
    audio_to: SocketAddr,
    video_id: u32,
    audio_id: u32,
    video_seq: u16,
    audio_seq: u16,
    video_packets: Packets,
    audio_packets: Packets,
}

impl MulticastPath {
    fn connect() -> io::Result<(Self, MulticastOffer)> {
        let video_group = multicast::random_group();
        let audio_group = multicast::random_group();
        let video_address = SocketAddrV4::new(video_group, multicast::VIDEO_PORT);
        let audio_address = SocketAddrV4::new(audio_group, multicast::AUDIO_PORT);
        let video_id = 1;
        let audio_id = 2;

        let video = multicast::send_socket()?;
        let audio = multicast::send_socket()?;

        Ok((
            Self {
                video,
                audio,
                video_to: SocketAddr::V4(video_address),
                audio_to: SocketAddr::V4(audio_address),
                video_id,
                audio_id,
                video_seq: 0,
                audio_seq: 0,
                video_packets: Packets::default(),
                audio_packets: Packets::default(),
            },
            MulticastOffer {
                // The proxy entry points at the same group and port as the full
                // stream: this implementation does not encode a separate proxy.
                proxy: video_address,
                video: video_address,
                audio: audio_address,
                proxy_id: video_id,
                video_id,
                audio_id,
            },
        ))
    }

    fn send_video(&mut self, message: &[u8]) -> io::Result<()> {
        self.video_packets.send_message(
            &self.video,
            self.video_to,
            message,
            self.video_id,
            &mut self.video_seq,
        )
    }

    fn send_audio(&mut self, message: &[u8]) -> io::Result<()> {
        self.audio_packets.send_message(
            &self.audio,
            self.audio_to,
            message,
            self.audio_id,
            &mut self.audio_seq,
        )
    }
}

impl Sender {
    /// Listens on `addr` and serves the receivers that connect, using the default
    /// name and encoder.
    ///
    /// # Errors
    ///
    /// Returns the operating-system error when the address cannot be bound or the
    /// listener cannot be configured.
    pub fn bind(addr: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        Self::bind_with(addr, SOURCE_NAME, Arc::new(ShqEncoder))
    }

    /// Listens on `addr`, reporting `name` in the identify element.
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
        Self::bind_routing(addr, name, encoder, None, false, RelayCarriers::default())
    }

    /// Listens on `addr`, reporting `name`, and accepts remote input.
    ///
    /// The source advertises the remote-input capability in its capability element and
    /// accepts the keyboard and pointer events of `kvm.md` §5 and §6 through
    /// [`Sender::recv_event`]. It deliberately sends no source-to-receiver
    /// remote-input element: the real source observed in §1.2 sends none, and the
    /// client's events arrive as the value of that element on the control connection.
    /// This library neither opens nor serves an input endpoint, so there is no
    /// address to configure.
    ///
    /// # Errors
    ///
    /// The same errors as [`Sender::bind`].
    pub fn bind_named_accepting_input(
        addr: impl ToSocketAddrs,
        name: &str,
    ) -> Result<Self, ConduitError> {
        Self::bind_routing(
            addr,
            name,
            Arc::new(ShqEncoder),
            None,
            true,
            RelayCarriers::default(),
        )
    }

    /// Listens on `addr` as a routing source that points every receiver at `target`
    /// (`control.md` §3.7).
    ///
    /// Such a source carries no media of its own. Every receiver that connects is
    /// sent the routing message naming `target`, and every enabled-streams element it
    /// sends back leaves the media path idle. The session is kept open after the
    /// message, because the receiver still has to stop the streams on that connection
    /// before it opens the new session; the source itself never writes media on it.
    ///
    /// # Errors
    ///
    /// The same errors as [`Sender::bind`], and [`ConduitError::Config`] when the
    /// target's address is empty.
    pub fn bind_router(
        addr: impl ToSocketAddrs,
        target: RoutingTarget,
    ) -> Result<Self, ConduitError> {
        Self::bind_router_named(addr, SOURCE_NAME, target)
    }

    /// The named form of [`Sender::bind_router`].
    ///
    /// # Errors
    ///
    /// The same errors as [`Sender::bind_router`].
    pub fn bind_router_named(
        addr: impl ToSocketAddrs,
        name: &str,
        target: RoutingTarget,
    ) -> Result<Self, ConduitError> {
        if target.address.trim().is_empty() {
            return Err(ConduitError::Config(
                "a routing source needs a target address".to_owned(),
            ));
        }

        Self::bind_routing(
            addr,
            name,
            Arc::new(ShqEncoder),
            Some(target),
            false,
            RelayCarriers::default(),
        )
    }

    /// The facade's constructor: a source with the configured carrier set.
    pub(crate) fn bind_configured(
        addr: impl ToSocketAddrs,
        name: &str,
        routing: Option<RoutingTarget>,
        accepts_input: bool,
        carriers: RelayCarriers,
    ) -> Result<Self, ConduitError> {
        Self::bind_routing(
            addr,
            name,
            Arc::new(ShqEncoder),
            routing,
            accepts_input,
            carriers,
        )
    }

    /// The one constructor: a source, optionally a router.
    fn bind_routing(
        addr: impl ToSocketAddrs,
        name: &str,
        encoder: Arc<dyn PictureEncoder>,
        routing: Option<RoutingTarget>,
        accepts_input: bool,
        carriers: RelayCarriers,
    ) -> Result<Self, ConduitError> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let shared = Arc::new(Shared {
            name: name.to_owned(),
            carriers,
            accepts_input,
            routing: Mutex::new(routing),
            encoder,
            sessions: Mutex::new(Vec::new()),
            echoed: Mutex::new(Tally::default()),
            media: Mutex::new(()),
            closed: AtomicBool::new(false),
            video_frames: AtomicU64::new(0),
            video_bytes: AtomicU64::new(0),
            video_dropped: AtomicU64::new(0),
            frame_index: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_bytes: AtomicU64::new(0),
            audio_dropped: AtomicU64::new(0),
            keyframe_requests: AtomicU64::new(0),
            kvm_events: Queue::new(KVM_QUEUE),
            kvm_dropped: AtomicU64::new(0),
        });

        let session_shared = Arc::clone(&shared);
        let session = thread::spawn(move || accept_loop(listener, session_shared));

        Ok(Self {
            local,
            shared,
            session: Mutex::new(Some(session)),
        })
    }

    /// Whether this source is a router that forwards receivers instead of carrying
    /// media.
    pub fn is_router(&self) -> bool {
        self.shared.is_router()
    }

    /// The source this router points its receivers at, if it is a router.
    pub fn routing_target(&self) -> Option<RoutingTarget> {
        self.shared.routing_target()
    }

    /// Points an existing router at another source.
    ///
    /// Sessions that are already open keep the target they were told about; every
    /// receiver that connects from now on is sent the new one.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when the target's address is empty, and when
    /// this source was not created as a router.
    pub fn set_routing_target(&self, target: RoutingTarget) -> Result<(), ConduitError> {
        if target.address.trim().is_empty() {
            return Err(ConduitError::Config(
                "a routing source needs a target address".to_owned(),
            ));
        }

        let mut routing = lock(&self.shared.routing);

        if routing.is_none() {
            return Err(ConduitError::Config(
                "this source was not created as a router".to_owned(),
            ));
        }

        *routing = Some(target);

        Ok(())
    }

    /// The address the source is listening on.
    ///
    /// A caller that bound port 0 learns the port here; with discovery out of scope,
    /// this is also how a test or an embedding host finds the source.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Whether this source advertises the remote-input capability and accepts events.
    ///
    /// There is no endpoint address to report: this library neither opens nor serves
    /// one, and sends no source-to-receiver remote-input element (`kvm.md` §1.2).
    pub fn accepts_input(&self) -> bool {
        self.shared.accepts_input
    }

    /// The addresses receivers have answered with their own remote-input element.
    ///
    /// One entry per session that named one, in arrival order; a receiver that sent no
    /// element, or an element with no address, contributes nothing. The library does
    /// not connect to these addresses: it only observes what the other side named
    /// (`kvm.md` §1.2, §2).
    pub fn remote_input_answers(&self) -> Vec<String> {
        self.shared
            .snapshot()
            .iter()
            .filter_map(|session| lock(&session.remote_input).clone())
            .collect()
    }

    /// Whether at least one receiver has built the inline media path.
    ///
    /// This is the OR across sessions: a source with several receivers is active
    /// while any one of them can take media (§4.3, step 6).
    pub fn is_active(&self) -> bool {
        self.shared.is_active()
    }

    /// The stream the source is encoding right now.
    ///
    /// A source serves the lowest quality any of its receivers asked for, because one
    /// encode serves every session. This returns [`StreamQuality::Full`] when no
    /// receiver asked for the reduced stream, including once the one that did has
    /// left.
    pub fn stream_quality(&self) -> StreamQuality {
        self.shared.stream_quality()
    }

    /// The combined tally of every connected receiver (`control.md` §3.7).
    ///
    /// Each flag is the logical OR of that flag across the source's sessions: the
    /// same combination the source echoes back to its receivers. A receiver that
    /// leaves stops contributing, and [`TallyState::OFF`] is reported while no
    /// receiver has set a tally.
    pub fn tally_state(&self) -> TallyState {
        self.shared.combined_tally().into()
    }

    /// How many keyframe requests the source has accepted.
    ///
    /// The encoder is intra-only (`video.md` §2.1), so every picture already is a
    /// keyframe: the source accepts a request and leaves the next picture to satisfy
    /// it, which is why the count, not any extra work, is what this reports.
    pub fn keyframe_requests(&self) -> u64 {
        self.shared.keyframe_requests.load(Ordering::Relaxed)
    }

    /// Waits up to `timeout` for the next remote-input event from a receiver.
    ///
    /// The event is delivered as [`Event::Kvm`], in the order the receivers' frames
    /// arrived. It is queued by the session's reading thread, so waiting here never
    /// holds up the media path; a caller that is slower than its receivers loses the
    /// oldest event once the queue is full, and the drop is counted by
    /// [`Sender::dropped_input_events`].
    ///
    /// Only a source with remote input turned on accepts events: a source that
    /// advertises no `ntk_kvm` capability drops them instead of reporting them.
    ///
    /// The library does not synthesise the releases the reference binding's API
    /// warns about: a caller that presses a key or a button is responsible for
    /// sending the release.
    pub fn recv_event(&self, timeout: Duration) -> Option<Event> {
        self.shared.kvm_events.pop_timeout(timeout).map(Event::Kvm)
    }

    /// How many remote-input events were dropped.
    ///
    /// An event is dropped when it is malformed, when it reaches a source that did
    /// not advertise remote input, or when the caller let the queue overflow. A
    /// malformed event never ends the session; it is counted here and the source
    /// carries on with the next one.
    pub fn dropped_input_events(&self) -> u64 {
        self.shared.kvm_dropped.load(Ordering::Relaxed)
    }

    /// The number of sessions that have built the inline media path.
    ///
    /// `is_active` is true as soon as one session is ready, so a test that wants to
    /// know when every receiver is ready counts them here.
    #[cfg(test)]
    pub(crate) fn active_sessions(&self) -> usize {
        self.shared.active_sessions().len()
    }

    /// Ends every session and stops accepting.
    ///
    /// Idempotent; also called when the value is dropped. The session threads are
    /// not joined: a thread already inside a partially received frame cannot be
    /// interrupted without violating §5.3, and shutdown has already closed its
    /// socket, so it ends on its own at the next frame boundary.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);

        // Every session goes down before the accept loop is joined: until the loop
        // next looks at the flag it may still accept a connection, and joining it
        // first would leave that connection's session running.
        self.shared.shutdown_sessions();
        self.shared.kvm_events.close();

        if let Some(session) = lock(&self.session).take() {
            let _ = session.join();
        }
    }
}

impl Shared {
    /// The target this source forwards receivers to, when it is a router.
    fn routing_target(&self) -> Option<RoutingTarget> {
        lock(&self.routing).clone()
    }

    /// Whether this source is a router.
    fn is_router(&self) -> bool {
        lock(&self.routing).is_some()
    }

    /// Registers one session unless a limit of §2.2 has been reached.
    ///
    /// The check and the insertion happen under one lock, so a burst of connections
    /// cannot slip a session past either limit.
    fn admit(&self, session: &Arc<Session>) -> bool {
        let mut sessions = lock(&self.sessions);

        if sessions.len() >= MAX_SESSIONS {
            return false;
        }

        let peer_ip = session.peer.ip();
        let from_peer = sessions
            .iter()
            .filter(|other| other.peer.ip() == peer_ip)
            .count();

        if from_peer >= MAX_SESSIONS_PER_ADDRESS {
            return false;
        }

        sessions.push(Arc::clone(session));

        true
    }

    /// Every accepted session, in arrival order.
    fn snapshot(&self) -> Vec<Arc<Session>> {
        lock(&self.sessions).clone()
    }

    /// The sessions that have built the inline media path (§4.3, step 6).
    fn active_sessions(&self) -> Vec<Arc<Session>> {
        self.snapshot()
            .into_iter()
            .filter(|session| session.active.load(Ordering::Relaxed))
            .collect()
    }

    /// Whether at least one session has built the inline media path.
    fn is_active(&self) -> bool {
        lock(&self.sessions)
            .iter()
            .any(|session| session.active.load(Ordering::Relaxed))
    }

    /// The stream the source is encoding right now.
    ///
    /// One encode serves every session, so this is the lowest quality any session with
    /// a media path asked for: [`StreamQuality::Reduced`] as soon as one of them did,
    /// and [`StreamQuality::Full`] when none has, including after the reduced session
    /// left.
    fn stream_quality(&self) -> StreamQuality {
        self.active_sessions()
            .iter()
            .map(|session| session.quality())
            .min()
            .unwrap_or(StreamQuality::Full)
    }

    /// Queues one decoded remote-input event for the caller, without blocking.
    ///
    /// A full queue drops its oldest event; either drop is counted, so a caller can
    /// tell that it is behind.
    fn deliver_kvm(&self, event: KvmEvent) {
        if self.kvm_events.push(event) {
            self.kvm_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Counts one remote-input event the source refused to accept.
    fn drop_kvm(&self) {
        self.kvm_dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// The OR of every session's tally (`control.md` §3.7).
    fn combined_tally(&self) -> Tally {
        let mut combined = Tally::default();

        for session in self.snapshot() {
            let tally = *lock(&session.tally);

            combined.on_program |= tally.on_program;
            combined.on_preview |= tally.on_preview;
        }

        combined
    }

    /// Recomputes the combined tally and echoes it when it changed (§3.7).
    ///
    /// A change in any session updates the combination; the echo goes to every
    /// session, not only to the one whose tally moved. Because a departed receiver's
    /// tally stops counting (§4.4), this is also called when a session is retired.
    fn echo_tally(&self) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }

        let combined = self.combined_tally();
        let changed = {
            let mut echoed = lock(&self.echoed);
            let changed = *echoed != combined;

            if changed {
                *echoed = combined;
            }

            changed
        };

        if changed {
            // §3.7 pushes the combination when it changes, which includes the
            // change back to all-false; §8.3 step 4 checks exactly that on two
            // connections.
            send_tally_echo(self, combined.on_program, combined.on_preview);
        }
    }

    /// Writes one text document to every session (§3.7's echo is a broadcast).
    ///
    /// A write that fails retires only that session: the source and the other
    /// receivers carry on.
    fn broadcast_text(&self, kind: Kind, document: &str) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }

        for session in self.snapshot() {
            // A session whose sending half is not stored yet, or which was retired
            // between the snapshot and this lock, is skipped: there is nothing to
            // write and the session is not to be blamed for it.
            let failure = lock(&session.writer)
                .as_mut()
                .and_then(|connection| connection.write_text(kind, document).err());

            if let Some(error) = failure {
                log::debug!(
                    "a text write ended the session with {}: {error}",
                    session.peer
                );

                self.retire(&session);
            }
        }
    }

    /// Ends one session without touching the source or any other session.
    ///
    /// A receiver that stopped reading or closed its connection is retired here
    /// (§2.2, §4.4); the listener stays up, which is the difference between "a
    /// source outlives its receivers" and "the first departure takes the source
    /// down". Idempotent, because a failure can be seen from both the sending and
    /// the reading side.
    fn retire(&self, session: &Arc<Session>) {
        session.active.store(false, Ordering::Relaxed);
        *lock(&session.multi_tcp) = None;
        *lock(&session.udp) = None;
        *lock(&session.multicast) = None;

        if let Some(connection) = lock(&session.writer).take() {
            // §4.4: never write on after a partial write; shutting the socket down
            // wakes both directions.
            connection.shutdown();
        }

        let removed = {
            let mut sessions = lock(&self.sessions);
            let before = sessions.len();

            sessions.retain(|other| !Arc::ptr_eq(other, session));

            sessions.len() != before
        };

        if removed {
            // A receiver's tally stops counting when it leaves (§4.4), so the
            // combination can change with no message at all and the receivers that
            // remain still need the echo.
            self.echo_tally();
        }
    }

    /// Shuts every session down, leaving the listener to the accept loop.
    fn shutdown_sessions(&self) {
        for session in self.snapshot() {
            session.active.store(false, Ordering::Relaxed);
            *lock(&session.multi_tcp) = None;
            *lock(&session.udp) = None;
            *lock(&session.multicast) = None;

            if let Some(connection) = lock(&session.writer).take() {
                connection.shutdown();
            }
        }
    }
}

impl Sender {
    /// Encodes one audio block in the payload `codec` selects and writes it to every
    /// session that has built the media path.
    ///
    /// The block-scaled payload of `audio.md` §3.3 is the default; the lossless float
    /// payload of §3.4 is written when the caller asks for it. Only the tag in the
    /// extension header and the payload bytes differ, so the two paths share
    /// everything else.
    fn write_audio_block(&self, frame: &AudioFrame, codec: AudioCodec) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let _sending = lock(&self.shared.media);
        let sessions = self.shared.active_sessions();

        if sessions.is_empty() {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        let floats = audio::frame_to_floats(frame)?;
        let channels = usize::from(frame.channels());
        let samples = frame.samples();
        let payload = match codec {
            AudioCodec::BlockScaled => audio::encode_block_scaled(&floats, channels, samples)?,
            AudioCodec::Float => audio::encode_lossless(&floats, channels, samples)?,
            // A compressed access unit is the caller's own bytes and has its own path
            // (`send_encoded_audio`); nothing here may encode it as float samples.
            AudioCodec::Aac => {
                return Err(ConduitError::Unsupported(
                    "a compressed access unit as a float block",
                ));
            }
        };
        // The header carries the block's place on the clock: the reference source puts
        // the frame's timecode and timestamp here, and a peer pairs audio to video by
        // them. All-zeroes reads as epoch-old audio, which a receiver discards as stale
        // rather than playing.
        let now = stamp_for(frame.pts());
        let header = audio::AudioHeader {
            fourcc: audio::tag_for(codec),
            timecode: now,
            timestamp: now,
            ..audio::AudioHeader::fowt(samples as u32, u32::from(frame.channels()), frame.rate())
        };
        let mut written = 0u64;
        let any_out_of_band = sessions
            .iter()
            .any(|session| lock(&session.multi_tcp).is_some() || lock(&session.udp).is_some());
        let any_multicast = sessions
            .iter()
            .any(|session| lock(&session.multicast).is_some());
        let message = if any_out_of_band {
            Some(audio_message(&header, &payload)?)
        } else {
            None
        };
        let plain_message = if any_multicast {
            Some(audio_message_plain(&header, &payload)?)
        } else {
            None
        };

        for session in sessions {
            if !session.active.load(Ordering::Relaxed) {
                continue;
            }

            let result = if let Some(path) = lock(&session.multi_tcp).as_mut() {
                Some(
                    path.send_audio(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.udp).as_mut() {
                Some(
                    path.send_audio(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.multicast).as_mut() {
                Some(
                    path.send_audio(
                        plain_message
                            .as_deref()
                            .expect("built for a multicast session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else {
                lock(&session.writer)
                    .as_mut()
                    .map(|connection| connection.write_audio(&header, &payload))
            };

            match result {
                Some(Ok(())) => written += 1,
                Some(Err(error)) => {
                    log::debug!(
                        "an audio write ended the session with {}: {error}",
                        session.peer
                    );

                    self.shared.retire(&session);
                }
                None => {}
            }
        }

        if written == 0 {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        self.shared.audio_frames.fetch_add(1, Ordering::Relaxed);
        self.shared.audio_bytes.fetch_add(
            (payload.len() as u64).saturating_mul(written),
            Ordering::Relaxed,
        );

        Ok(())
    }
}

impl MediaSink for Sender {
    fn send_video(&self, frame: &VideoFrame) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let _sending = lock(&self.shared.media);
        let sessions = self.shared.active_sessions();

        if sessions.is_empty() {
            // No receiver has built the media path yet (§4.3, step 6); the caller can
            // try again once one connects.
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        // One encoding for every receiver: the picture is not re-encoded per
        // session, only its bytes are written more than once. Because there is one
        // picture for all of them, it carries the lowest quality any of them asked
        // for (`control.md` §3.7's quality request, `video.md` §3.2's `stream`).
        let quality = sessions
            .iter()
            .map(|session| session.quality())
            .min()
            .unwrap_or(StreamQuality::Full);
        let encoded = self.shared.encoder.encode_stream(frame, quality)?;
        let index = self.shared.frame_index.fetch_add(1, Ordering::Relaxed);
        let header = picture_header(frame, &encoded, index, quality);
        let mut written = 0u64;
        let any_out_of_band = sessions
            .iter()
            .any(|session| lock(&session.multi_tcp).is_some() || lock(&session.udp).is_some());
        let any_multicast = sessions
            .iter()
            .any(|session| lock(&session.multicast).is_some());
        let message = if any_out_of_band {
            Some(picture_message(&header, &encoded.payload)?)
        } else {
            None
        };
        let plain_message = if any_multicast {
            Some(picture_message_plain(&header, &encoded.payload)?)
        } else {
            None
        };

        for session in sessions {
            if !session.active.load(Ordering::Relaxed) {
                // Retired between the snapshot and now; nothing to write.
                continue;
            }

            let result = if let Some(path) = lock(&session.multi_tcp).as_mut() {
                Some(
                    path.send_video(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.udp).as_mut() {
                Some(
                    path.send_video(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.multicast).as_mut() {
                Some(
                    path.send_video(
                        plain_message
                            .as_deref()
                            .expect("built for a multicast session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else {
                lock(&session.writer)
                    .as_mut()
                    .map(|connection| connection.write_picture(&header, &encoded.payload))
            };

            match result {
                Some(Ok(())) => written += 1,
                Some(Err(error)) => {
                    // The peer stopped reading (§4.4). Retire this session and keep
                    // the source and the other receivers: a picture the caller
                    // offered to one slow receiver must not take the source down.
                    log::debug!(
                        "a picture write ended the session with {}: {error}",
                        session.peer
                    );

                    self.shared.retire(&session);
                }
                None => {}
            }
        }

        if written == 0 {
            // Nothing went out anywhere, so this is the same backpressure the caller
            // sees when no path exists at all.
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        // One picture is counted once, however many sessions received it; the byte
        // count is what actually went out, one payload per session.
        self.shared.video_frames.fetch_add(1, Ordering::Relaxed);
        self.shared.video_bytes.fetch_add(
            (encoded.payload.len() as u64).saturating_mul(written),
            Ordering::Relaxed,
        );

        Ok(())
    }

    fn send_encoded(&self, frame: &EncodedFrame) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        let _sending = lock(&self.shared.media);
        let sessions = self.shared.active_sessions();

        if sessions.is_empty() {
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        // The caller encoded the picture; the transport names its codec and its size in
        // the header and writes the bytes unchanged.
        let layout = match frame.codec {
            Codec::H264 => Layout::H264,
            Codec::H265 => Layout::Hevc,
        };
        let index = self.shared.frame_index.fetch_add(1, Ordering::Relaxed);
        let header = PictureHeader {
            layout,
            width: frame.width,
            height: frame.height,
            fps_numerator: FPS_NUMERATOR,
            fps_denominator: FPS_DENOMINATOR,
            display_aspect: if frame.height == 0 {
                0.0
            } else {
                frame.width as f32 / frame.height as f32
            },
            field: Field::Progressive,
            // The caller encoded these bytes; the transport cannot halve or re-encode
            // them, so a compressed picture is always offered as the full stream.
            stream: StreamQuality::Full.stream_code(),
            timecode: match frame.pts {
                Some(_) => stamp_for(frame.pts),
                None => i64::try_from(index)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(TIMECODE_STEP),
            },
            timestamp: stamp_for(frame.pts),
            metadata: String::new(),
        };
        let mut written = 0u64;
        let any_out_of_band = sessions
            .iter()
            .any(|session| lock(&session.multi_tcp).is_some() || lock(&session.udp).is_some());
        let any_multicast = sessions
            .iter()
            .any(|session| lock(&session.multicast).is_some());
        let message = if any_out_of_band {
            Some(picture_message(&header, &frame.data)?)
        } else {
            None
        };
        let plain_message = if any_multicast {
            Some(picture_message_plain(&header, &frame.data)?)
        } else {
            None
        };

        for session in sessions {
            if !session.active.load(Ordering::Relaxed) {
                continue;
            }

            let result = if let Some(path) = lock(&session.multi_tcp).as_mut() {
                Some(
                    path.send_video(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.udp).as_mut() {
                Some(
                    path.send_video(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.multicast).as_mut() {
                Some(
                    path.send_video(
                        plain_message
                            .as_deref()
                            .expect("built for a multicast session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else {
                lock(&session.writer)
                    .as_mut()
                    .map(|connection| connection.write_picture(&header, &frame.data))
            };

            match result {
                Some(Ok(())) => written += 1,
                Some(Err(error)) => {
                    log::debug!(
                        "a compressed picture ended the session with {}: {error}",
                        session.peer
                    );

                    self.shared.retire(&session);
                }
                None => {}
            }
        }

        if written == 0 {
            self.shared.video_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        self.shared.video_frames.fetch_add(1, Ordering::Relaxed);
        self.shared.video_bytes.fetch_add(
            (frame.data.len() as u64).saturating_mul(written),
            Ordering::Relaxed,
        );

        Ok(())
    }

    fn send_encoded_audio(&self, unit: &EncodedAudio) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        // The caller named the codec and the geometry; the transport only tags the
        // payload and writes the bytes. The limits of `audio.md` §3.5 apply to every
        // audio header, so a geometry the receiver would refuse is refused here rather
        // than written and counted as sent.
        let stamp = unit.pts.map_or_else(wall_clock, stamp_of);
        let header = audio::AudioHeader {
            fourcc: audio::tag_for(unit.codec),
            samples: unit.samples,
            channels: unit.channels,
            rate: unit.rate,
            timecode: stamp,
            timestamp: stamp,
            metadata: String::new(),
        };

        if let Err(error) = header.check() {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(error);
        }

        let _sending = lock(&self.shared.media);
        let sessions = self.shared.active_sessions();

        if sessions.is_empty() {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        let mut written = 0u64;
        let any_out_of_band = sessions
            .iter()
            .any(|session| lock(&session.multi_tcp).is_some() || lock(&session.udp).is_some());
        let any_multicast = sessions
            .iter()
            .any(|session| lock(&session.multicast).is_some());
        let message = if any_out_of_band {
            Some(audio_message(&header, &unit.data)?)
        } else {
            None
        };
        let plain_message = if any_multicast {
            Some(audio_message_plain(&header, &unit.data)?)
        } else {
            None
        };

        for session in sessions {
            if !session.active.load(Ordering::Relaxed) {
                continue;
            }

            let result = if let Some(path) = lock(&session.multi_tcp).as_mut() {
                Some(
                    path.send_audio(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.udp).as_mut() {
                Some(
                    path.send_audio(
                        message
                            .as_deref()
                            .expect("built for an out-of-band session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else if let Some(path) = lock(&session.multicast).as_mut() {
                Some(
                    path.send_audio(
                        plain_message
                            .as_deref()
                            .expect("built for a multicast session"),
                    )
                    .map_err(ConduitError::Io),
                )
            } else {
                lock(&session.writer)
                    .as_mut()
                    .map(|connection| connection.write_audio(&header, &unit.data))
            };

            match result {
                Some(Ok(())) => written += 1,
                Some(Err(error)) => {
                    log::debug!(
                        "a compressed audio write ended the session with {}: {error}",
                        session.peer
                    );

                    self.shared.retire(&session);
                }
                None => {}
            }
        }

        if written == 0 {
            self.shared.audio_dropped.fetch_add(1, Ordering::Relaxed);

            return Err(ConduitError::Backpressure);
        }

        self.shared.audio_frames.fetch_add(1, Ordering::Relaxed);
        self.shared.audio_bytes.fetch_add(
            (unit.data.len() as u64).saturating_mul(written),
            Ordering::Relaxed,
        );

        Ok(())
    }

    fn send_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        self.write_audio_block(frame, AudioCodec::BlockScaled)
    }

    fn send_lossless_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        self.write_audio_block(frame, AudioCodec::Float)
    }

    fn set_metadata(&self, metadata: &Metadata) -> Result<(), ConduitError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(ConduitError::Disconnected);
        }

        // A metadata document is a kind-3 text frame (`control.md` §3.2), so it goes to
        // every connected session once, like the tally echo.
        self.shared.broadcast_text(Kind::Metadata, &metadata.text);

        Ok(())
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

    fn stream_quality(&self) -> StreamQuality {
        self.shared.stream_quality()
    }

    fn tally_state(&self) -> TallyState {
        Sender::tally_state(self)
    }

    fn recv_event(&self, timeout: Duration) -> Option<Event> {
        Sender::recv_event(self, timeout)
    }

    fn dropped_input_events(&self) -> u64 {
        Sender::dropped_input_events(self)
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

/// Accepts receivers continuously and runs each session on its own thread.
///
/// The listener is non-blocking so that a shutdown is noticed within
/// [`ACCEPT_POLL`]; a connection the limits of §2.2 refuse is closed without a
/// message, because no extension hint was advertised.
fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    while !shared.closed.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if let Err(error) = stream.set_nonblocking(false) {
                    log::warn!("cannot make the accepted connection blocking: {error}");

                    continue;
                }

                let session = Arc::new(Session::new(peer));

                if !shared.admit(&session) {
                    // §2.2: beyond 64 sessions, or beyond 16 from one address, the
                    // connection is refused. This side implements no extension token,
                    // so the documented refusal for a receiver that did not offer the
                    // extension tokens is a plain close; the refusal element is never
                    // sent.
                    log::warn!(
                        "refusing a session from {peer}: the limits of control.md §2.2 are reached"
                    );
                    let _ = stream.shutdown(Shutdown::Both);

                    continue;
                }

                let thread_shared = Arc::clone(&shared);
                let thread_session = Arc::clone(&session);

                // The handle is dropped on purpose: a session thread that is already
                // inside a partially received frame cannot be interrupted without
                // breaking §5.3, so shutdown closes its socket and lets it end at the
                // next frame boundary instead of making `close` wait for the peer.
                let _session = thread::spawn(move || {
                    run_session(stream, &thread_shared, &thread_session);
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(error) => {
                log::warn!("accept failed: {error}");

                break;
            }
        }
    }

    shared.closed.store(true, Ordering::Relaxed);
    shared.shutdown_sessions();
}

/// Runs the source's side of one accepted connection (§4.3).
///
/// The session is retired on every exit path, which ends it alone: the source keeps
/// listening and the other receivers keep their sessions (§4.4).
fn run_session(stream: TcpStream, shared: &Arc<Shared>, session: &Arc<Session>) {
    serve(stream, shared, session);
    shared.retire(session);
}

/// The body of one session, up to the point where it ends.
fn serve(stream: TcpStream, shared: &Shared, session: &Arc<Session>) {
    if shared.closed.load(Ordering::Relaxed) {
        return;
    }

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

    // The sending half becomes visible to `send_video`, `send_audio` and the tally
    // echo here. A session that was accepted just before a shutdown stores it anyway
    // and is closed by `retire` below.
    *lock(&session.writer) = Some(writer);

    if shared.closed.load(Ordering::Relaxed) {
        return;
    }

    // Step 2 of §4.3: the source writes its version before reading anything.
    if let Err(error) = write_text(session, Kind::Control, &xml::version()) {
        log::warn!("cannot write the source version: {error}");

        return;
    }

    // A router says where the real source is before it reads the receiver's opening
    // sequence, so every receiver that connects gets the message even if it never
    // gets as far as its identify element. §3.7 carries the redirect as a kind-3
    // frame. The session is deliberately kept open afterwards: the receiver has to
    // stop its streams on this connection before it moves.
    if let Some(target) = shared.routing_target() {
        let document = xml::routing(&target.address, target.name.as_deref());

        if let Err(error) = write_text(session, Kind::Metadata, &document) {
            log::warn!("cannot point a receiver at {}: {error}", target.address);

            return;
        }

        log::debug!(
            "pointed the receiver at {} ({})",
            target.address,
            target.name.as_deref().unwrap_or("no name")
        );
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

        if !handle_frame(frame, shared, session) {
            break;
        }
    }
}

/// Handles one frame from the receiver; the return value says whether to continue.
fn handle_frame(frame: Frame, shared: &Shared, session: &Arc<Session>) -> bool {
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
                names::IDENTIFY => {
                    // Step 4 of §4.3: answer with the source's own identity.
                    let document = xml::identify(&shared.name);

                    if let Err(error) = write_text(session, Kind::Control, &document) {
                        log::warn!("cannot answer {}: {error}", names::IDENTIFY);

                        return false;
                    }

                    if shared.is_router() {
                        // A router has no media and no quality to change, so it has no
                        // capabilities to advertise and no tally to echo. It has already
                        // sent the routing message that is the whole of its business.
                        return true;
                    }

                    // Step 4 of §4.3 also allows the source to say what it can do.
                    // This one changes quality slowly and nothing else, which is what a
                    // receiver needs before asking for a lower bitrate. Accepting
                    // remote input is the one other capability it states (`kvm.md`
                    // §1.1).
                    let mut advertised = vec![(names::QUALITY_CHANGE_SLOW, "true")];

                    if shared.accepts_input {
                        advertised.push((names::KVM_CAPABILITY, "true"));
                    }

                    let capabilities = xml::capabilities(&advertised);

                    if let Err(error) = write_text(session, Kind::Metadata, &capabilities) {
                        log::warn!("cannot advertise capabilities: {error}");

                        return false;
                    }

                    // `kvm.md` §1.2: the source sends no source-to-receiver
                    // remote-input element, only the capability above. The real
                    // source that accepts pointer events was observed sending none;
                    // the client's events are the value of the element on the control
                    // connection, which is the shape this source reads. A peer's
                    // element is still parsed when one arrives, so its endpoint
                    // answer can be recorded, but this library has no endpoint to
                    // name and opens none.

                    // §3.7 sends the echo to a receiver that joins while the
                    // combination is not all-false, even though nothing changed; it
                    // goes to the joining receiver, which is the one that has not
                    // seen the current value yet.
                    let combined = shared.combined_tally();

                    if combined.any() {
                        let document = xml::tally_echo(combined.on_program, combined.on_preview);

                        if let Err(error) = write_text(session, Kind::Metadata, &document) {
                            log::warn!(
                                "cannot send the tally echo after {}: {error}",
                                names::IDENTIFY
                            );

                            return false;
                        }
                    }

                    true
                }
                names::VERSION => {
                    // Extension tokens are ignored: this side advertises none, so no
                    // extension is active (§4.6).
                    log::debug!(
                        "receiver advertises sdk {:?} on {:?}",
                        element.attribute(names::SDK),
                        element.attribute(names::PLATFORM)
                    );

                    true
                }
                names::KVM => {
                    handle_remote_input(&element, shared, session);

                    true
                }
                names::VIDEO_REQUEST => {
                    // §3.7 gives the quality request and the keyframe request the
                    // same element; a keyframe request carries no `quality`.
                    if let Some(value) = element.attribute(names::QUALITY) {
                        match StreamQuality::from_wire(value) {
                            Some(quality) => {
                                *lock(&session.quality) = quality;
                                log::debug!("receiver asked for the {quality} stream");
                            }
                            None => {
                                log::warn!("ignoring a quality request for {value:?}");
                            }
                        }
                    } else if element.flag(names::REQUEST_KEYFRAME) == Some(true) {
                        // Every picture this encoder writes is intra-only
                        // (`video.md` §2.1), so every picture already is a keyframe:
                        // the request is satisfied by the next picture, and it is
                        // recorded as accepted rather than by re-encoding anything.
                        shared.keyframe_requests.fetch_add(1, Ordering::Relaxed);
                    } else {
                        log::warn!(
                            "ignoring a video request with neither a quality nor a keyframe"
                        );
                    }

                    true
                }
                names::TALLY => {
                    let on_program = element.flag(names::ON_PROGRAM).unwrap_or(false);
                    let on_preview = element.flag(names::ON_PREVIEW).unwrap_or(false);

                    {
                        let mut tally = lock(&session.tally);

                        tally.on_program = on_program;
                        tally.on_preview = on_preview;
                    }

                    // §3.7: the echo carries the logical OR of every session's tally
                    // and is pushed to all of them when that combination changes. A
                    // change that leaves the combination where it was echoes nothing.
                    shared.echo_tally();

                    true
                }
                names::ENABLED_STREAMS => {
                    if shared.is_router() {
                        // §3.7: a routing source carries no media. The receiver's
                        // all-false element after the redirect lands here, and so would
                        // an element that asked for media before it processed the
                        // redirect: neither may build a path on a router.
                        session.active.store(false, Ordering::Relaxed);

                        return true;
                    }

                    // Step 6 of §4.3: with no transport attributes this is the inline
                    // path. §3.7 lets a receiver decline one kind; this layer keeps
                    // one "built the path" flag per session (§2.2) and writes both
                    // kinds to an active session, so a receiver that asks for audio
                    // only is served its audio. A session that declines both stays
                    // idle.
                    let video = element.flag(names::VIDEO).unwrap_or(false);
                    let audio = element.flag(names::AUDIO).unwrap_or(false);
                    let offer = TransportOffer::parse(&element);
                    let order = carrier_order(&offer, shared.carriers);

                    if offer.is_inline_only() {
                        log::debug!("receiver offered only the inline carrier");
                    }

                    let mut selected = Carrier::Inline;
                    let mut built = false;

                    for carrier in order.iter().copied() {
                        match carrier {
                            Carrier::Multicast => match MulticastPath::connect() {
                                Ok((path, offer)) => {
                                    if let Err(error) = write_text(
                                        session,
                                        Kind::Control,
                                        &multicast::announcement(&offer),
                                    ) {
                                        log::debug!(
                                            "multicast announcement to {} failed: {error}",
                                            session.peer
                                        );
                                        continue;
                                    }
                                    *lock(&session.multicast) = Some(path);
                                    *lock(&session.multi_tcp) = None;
                                    *lock(&session.udp) = None;
                                    selected = Carrier::Multicast;
                                    built = true;
                                    break;
                                }
                                Err(error) => log::debug!(
                                    "multicast to {} failed: {error}; trying the next carrier",
                                    session.peer
                                ),
                            },
                            Carrier::MultiTcp => {
                                let Some((video_port, audio_port)) = offer.tcp else {
                                    continue;
                                };

                                match MultiTcpPath::connect(
                                    session.peer.ip(),
                                    video_port,
                                    audio_port,
                                ) {
                                    Ok(path) => {
                                        *lock(&session.multi_tcp) = Some(path);
                                        *lock(&session.udp) = None;
                                        *lock(&session.multicast) = None;
                                        selected = Carrier::MultiTcp;
                                        built = true;
                                        break;
                                    }
                                    Err(error) => log::debug!(
                                        "multi-TCP to {} failed: {error}; trying the next carrier",
                                        session.peer
                                    ),
                                }
                            }
                            Carrier::UdpUnicast => {
                                let Some((video, audio)) = offer.udp else {
                                    continue;
                                };

                                match UdpPath::connect(session.peer.ip(), video, audio) {
                                    Ok(path) => {
                                        *lock(&session.udp) = Some(path);
                                        *lock(&session.multi_tcp) = None;
                                        *lock(&session.multicast) = None;
                                        selected = Carrier::UdpUnicast;
                                        built = true;
                                        break;
                                    }
                                    Err(error) => log::debug!(
                                        "UDP unicast to {} failed: {error}; trying the next carrier",
                                        session.peer
                                    ),
                                }
                            }
                            Carrier::Inline => {
                                *lock(&session.multi_tcp) = None;
                                *lock(&session.udp) = None;
                                *lock(&session.multicast) = None;
                                selected = Carrier::Inline;
                                built = true;
                                break;
                            }
                            other => log::debug!(
                                "receiver offered {}; that carrier is not built yet, trying the next",
                                other.label()
                            ),
                        }
                    }

                    log::debug!(
                        "receiver {} selected the {} carrier",
                        session.peer,
                        selected.label()
                    );

                    if !video && !audio {
                        log::warn!(
                            "receiver asked for neither video nor audio; its media path stays idle"
                        );
                    }

                    session
                        .active
                        .store((video || audio) && built, Ordering::Relaxed);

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

/// Handles one remote-input element from a receiver (`kvm.md` §1.2, §5, §6).
///
/// The `u` attribute carries either an encoded input event — one base64 value, as
/// §5 and §6 captured — or, from a receiver that answered the source's own endpoint,
/// the plain `d`-style address of §1.2. A base64-shaped value is treated as an event;
/// anything else is recorded as the receiver's endpoint answer, exactly as before
/// events were implemented. That distinction is what keeps the two uses of the
/// attribute apart without a second element.
///
/// Only a source that advertised the capability accepts an event: the setting that
/// makes it advertise is the same one that enables this branch. A source with input
/// turned off counts the event as dropped and carries on. A malformed event is
/// dropped and counted too; it never ends the session.
fn handle_remote_input(element: &Element, shared: &Shared, session: &Arc<Session>) {
    let Some(value) = element.attribute(names::KVM_RECEIVER) else {
        if element.attribute(names::KVM_SOURCE).is_some() {
            log::debug!("ignoring a source-side remote-input element from a receiver");
        } else {
            log::debug!("ignoring a remote-input element with no receiver value");
        }

        return;
    };

    if kvm::is_event_value(value) {
        if !shared.accepts_input {
            // The source does not advertise remote input, so it accepts nothing. What
            // it advertises and what it accepts are the same configuration.
            log::debug!("dropping a remote-input event: this source does not accept input");

            shared.drop_kvm();

            return;
        }

        match kvm::decode_value(value) {
            Ok(event) => shared.deliver_kvm(event),
            Err(error) => {
                log::warn!("dropping a malformed remote-input event: {error}");

                shared.drop_kvm();
            }
        }

        return;
    }

    if value.is_empty() {
        log::debug!("ignoring a remote-input element with no receiver address");

        return;
    }

    // `kvm.md` §1.2: the receiver answers with its own endpoint. This library only
    // records it; the caller serves that endpoint itself.
    *lock(&session.remote_input) = Some(value.to_owned());
    log::debug!("receiver named its remote-input endpoint at {value}");
}

/// Writes one text document through one session's sending half.
fn write_text(session: &Session, kind: Kind, document: &str) -> Result<(), ConduitError> {
    let mut writer = lock(&session.writer);
    let connection = writer.as_mut().ok_or(ConduitError::Disconnected)?;

    connection.write_text(kind, document)
}

/// Sends the source-to-receiver tally echo as a kind-3 frame to every session (§3.7).
///
/// The document carries the combined tally, which is the OR of every receiver's;
/// §3.7 pushes it to all receivers, not only to the one whose change produced it.
fn send_tally_echo(shared: &Shared, on_program: bool, on_preview: bool) {
    let document = xml::tally_echo(on_program, on_preview);

    shared.broadcast_text(Kind::Metadata, &document);
}

/// Builds the extension header for one encoded picture.
// UNVERIFIED: the frame rate, aspect, field, timecode and timestamp are local
// choices; video.md §3.2 gives examples, not sender policy. The size and the `stream`
// field follow the quality the source chose, which `control.md` §3.7 lets a receiver
// ask for.
/// The caller's own stamp in the wire's unit, or the source's clock when it gave none.
///
/// A caller that takes its timing from an external clock must be able to say so; the
/// source's wall clock is right only when the caller has no timeline of its own.
fn stamp_for(frame_pts: Option<std::time::Duration>) -> i64 {
    match frame_pts {
        Some(pts) => i64::try_from(pts.as_nanos() / 100).unwrap_or(i64::MAX),
        None => wall_clock(),
    }
}

fn picture_header(
    frame: &VideoFrame,
    encoded: &EncodedPicture,
    index: u64,
    quality: StreamQuality,
) -> PictureHeader {
    // The reduced stream is exactly half the caller's frame; the same rule the
    // encoder uses to build its pixels, so the header cannot describe a size the
    // payload does not have.
    let (width, height) = quality.size_for(frame.width(), frame.height());
    let display_aspect = if frame.height() == 0 {
        0.0
    } else {
        frame.width() as f32 / frame.height() as f32
    };
    // A stamp the caller supplied is used for both the media timecode and the wall
    // stamp: it is the caller's timeline, not the source's, and mixing the two would
    // make the pair disagree.
    let timecode = match frame.pts() {
        Some(_) => stamp_for(frame.pts()),
        None => i64::try_from(index)
            .unwrap_or(i64::MAX)
            .saturating_mul(TIMECODE_STEP),
    };

    PictureHeader {
        layout: encoded.layout,
        width,
        height,
        fps_numerator: FPS_NUMERATOR,
        fps_denominator: FPS_DENOMINATOR,
        display_aspect,
        field: Field::Progressive,
        stream: quality.stream_code(),
        timecode,
        // A receiver lines sources up by this, and an all-zero timestamp reads as
        // epoch-old media. The reference source sends the frame's own timestamp here.
        timestamp: stamp_for(frame.pts()),
        // The caller's own description of its pictures and the depth it stated, when it
        // stated either. A caller that never called `VideoFrame::with_color` or
        // `VideoFrame::with_bit_depth` sends no element, exactly as before, and the
        // receiver reads that as the documented defaults (§2.3, §2.4).
        metadata: color::metadata_for(frame.declared_color(), frame.declared_bit_depth()),
    }
}

/// The current time in 100 ns units since the Unix epoch, or zero when the clock is
/// before it.
fn wall_clock() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| {
            let nanos = since.as_nanos();

            i64::try_from(nanos / 100).unwrap_or(i64::MAX)
        })
        .unwrap_or(0)
}

/// Converts a duration since the Unix epoch to the wire's 100 ns unit.
fn stamp_of(since: Duration) -> i64 {
    let nanos = since.as_nanos();

    i64::try_from(nanos / 100).unwrap_or(i64::MAX)
}

/// Locks a mutex, recovering from a poisoned lock rather than panicking.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
