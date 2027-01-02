//! The control session of `docs/protocol/control.md`.
//!
//! This is the address-direct session layer: a receiver dials an `ip:port` target
//! and a source listens on a local port. Discovery — both mDNS and the discovery
//! server of `discovery.md` — is deliberately not part of this module, because an
//! address-direct session is what can be verified without an external peer.
//!
//! | Module | Role |
//! |---|---|
//! | [`frame`] | one container, read or written on a `TcpStream` (§3.1, §3.3, §5.3) |
//! | [`xml`] | the documents of §3.7, serialised by §3.3 |
//! | [`receiver`] | the TCP client and the receiver's opening sequence and loop (§4.2, §4.4) |
//! | [`sender`] | the TCP listener and the source's opening sequence and inline media path (§4.3, `transport.md` §4.5) |
//! | [`encoder`] | the seam to the picture encoder, joined to `codec::encode` |
//!
//! The body scrambles of §3.4 live in a private `scramble` module; they are not
//! useful on their own and their behaviour is pinned by the three known-good frames
//! of §3.5.
//!
//! # What is still unverified
//!
//! Points where the documents are silent, where the protocol leaves a choice, or
//! where this layer deliberately stops short. Each is also marked with a
//! `UNVERIFIED:` comment at the decision site where there is one.
//!
//! - **TCP keepalive is not applied.** §4.2 asks for keepalive with a 3 s idle
//!   time, a 1 s interval and 3 probes, and §5.5 repeats it. `std::net` exposes no
//!   keepalive option and this crate may not add a dependency for it, so only
//!   `TCP_NODELAY` and the five-second write timeout are set. The constants are kept
//!   in [`frame`] for the socket layer that can apply them.
//! - **Name resolution sits outside the five-second connect budget.** With an
//!   `ip:port` target, which is what this layer is for, there is nothing to resolve;
//!   a `host:port` target pays the platform resolver's own time before the bounded
//!   TCP handshake starts.
//! - **Reconnection goes by address, not by name.** §4.4 has a receiver reconnect
//!   by name with a backoff so that a source which restarted on a new port is found
//!   again. This layer never resolved a name, so it retries the address it was given,
//!   doubling from the configured minimum to its maximum, and reports every attempt as
//!   [`State::Reconnecting`](avconduit_core::State::Reconnecting). A caller that wants
//!   the name behaviour can drive [`crate::discovery`] and open a new receiver.
//! - **Session limits are enforced without the refusal notice.** §2.2 allows 64
//!   concurrent sessions and 16 from one address; beyond them a new connection is
//!   closed. The refusal element is for a receiver that offered the extension tokens,
//!   and this layer advertises no extension tokens, so a plain close is what §2.2
//!   describes for such a receiver.
//! - **Extension negotiation is ignored.** No extension token is advertised, so
//!   every extension message (the clock ping, `stats/1`, `color`, and so on) is
//!   ignored as §4.6 requires when the extension is inactive.
//! - **A router is a source with no media that points elsewhere.** §3.7 describes the
//!   routing message but not how a source becomes a router, so this layer adds
//!   [`sender::Sender::bind_router`]: it keeps the session open after sending the
//!   message, because the receiver still has to stop its streams on it, and it never
//!   builds a media path of its own. §3.7 also fixes no hop bound for a receiver, so
//!   [`receiver::MAX_ROUTING_HOPS`] is a local choice; a receiver follows the target
//!   with the same connection loop it uses to reconnect, reports the hop in the log,
//!   and exposes the message through
//!   [`receiver::Receiver::last_routing`]. [`avconduit_core::ReceiverConfig::follow_routing`] can turn
//!   following off, which is the documented choice of a receiver that keeps its own
//!   source; such a receiver records the message and stays where it is.
//! - **Remote input is carried on the control connection.** `kvm.md` §5 and §6 capture
//!   one event per kind-3 text document, as the base64 value of the remote-input
//!   element's `u` attribute. [`receiver::Receiver::send_kvm`] writes one such document
//!   on the connection the receiver already has, and a source configured with
//!   [`avconduit_core::SenderConfig::accepts_input`] decodes it and queues
//!   [`Event::Kvm`](avconduit_core::Event) for [`sender::Sender::recv_event`], in
//!   arrival order and without blocking the media path. Only that configured source
//!   advertises the capability, so what it advertises and what it accepts are one
//!   setting, and it sends no endpoint element: the real source observed in §1.2 sends
//!   none, and the client's events are the value of the element on the control
//!   connection. A malformed event is counted and dropped, never fatal. A `u` value
//!   that is not base64 is still a receiver's endpoint answer of §1.2, recorded but not
//!   dialled. The capture's separate connection to `control + 2` is recorded but not
//!   dialled, and the pointer's unmodelled `[6..8]` field, the wheel, keys outside
//!   ASCII, touch and clipboard remain open (see `kvm.md` §2). The pointer layout this
//!   writes — x at `[4..6]`, y at `[8..10]`, saturating `0..=0x7fff` — is the one verified
//!   against a real peer in `kvm.md` §12.
//! - **Audio frames carry the clock.** The header's timecode and timestamp are what a
//!   receiver pairs audio to video by; all-zeroes reads as epoch-old media and is
//!   discarded rather than played. Both directions work: a kind-5 frame is decoded and
//!   delivered as [`Event::Audio`](avconduit_core::Event), and a peer accepts ours once
//!   the header is stamped.
//!
//! - **Compressed pictures pass through.** A caller that owns an encoder offers an
//!   access unit with [`MediaSink::send_encoded`](avconduit_core::MediaSink::send_encoded)
//!   and the transport only names its codec and size in the header; a receiver hands
//!   the bytes back as [`Event::Encoded`](avconduit_core::Event). Nothing decodes or
//!   re-encodes them, so the caller keeps control of the codec and the picture type.
//!
//! - **Out-of-band carriers are built; the QUIC link is not.** Inline, multi-TCP, UDP
//!   unicast and UDP multicast (15 + 1 FEC) are implemented and selected from the
//!   enabled-streams offer. The multicast proxy entry shares the full video stream;
//!   a separate reduced proxy is not encoded yet. multi-TCP can be selected from a
//!   TCP offer alone, and a UDP unicast probe must be answered before that path is
//!   used, so a blocked path falls back.
//! - **The encoding policy is a local choice.** [`encoder::ShqEncoder`] encodes the
//!   full stream as SHQ2 at quality 98, the layout and quality of the examples in
//!   `video.md` §3.4 and §3.5, and the reduced stream at quality 70 with both sides
//!   halved by a 2 × 2 box average. The documents leave the encoder's syntax choices
//!   and its quantiser free (§7), and a real source will want rate control. The
//!   [`encoder::PictureEncoder`] trait is the seam for a policy-aware encoder.
//! - **A source follows the lowest quality its receivers ask for.** A receiver asks
//!   with the quality request element of `control.md` §3.7, which
//!   [`receiver::Receiver::request_quality`] writes mid-session on the control
//!   connection. One encode serves every session, so the source picks the lowest
//!   quality any active session asked for and writes that one picture to all of them;
//!   when the session that asked for the reduced stream leaves, the source returns to
//!   the full stream. [`sender::Sender::stream_quality`] reports the current choice.
//! - **A sender's metadata is a kind-3 document.** [`MediaSink::set_metadata`](avconduit_core::MediaSink::set_metadata) writes
//!   the caller's text as a kind-3 text frame to every session, and a receiver hands a
//!   kind-3 document to the caller as [`Event::Metadata`](avconduit_core::Event) unless
//!   its element name carries the protocol's control or extension prefix, which are
//!   handled as control (`control.md` §3.2, §3.7).
//!
//! - **The colour description rides in the frame metadata.** `video.md` §2.4 says
//!   the picture's colour space comes from the colour-info element in the per-frame
//!   XML and defaults to Rec. 709. A caller states it with
//!   [`VideoFrame::with_color`](avconduit_core::VideoFrame::with_color), and the source
//!   writes the colour-info element plus the companion element that carries the range
//!   (`video.md` §2.2) into the metadata; the receiver parses both, exposes
//!   the description on the delivered picture, and converts with the matrix and range
//!   it names. A picture that declares nothing, or one whose description cannot be
//!   read, is converted with the documented Rec. 709, limited-range default and logged.
//!   The transfer function is carried and exposed but is not applied: there is no tone
//!   mapping here.
//! - **The source depth rides beside the colour description.** `video.md` §2.3 fixes the
//!   declared depths and §2.4 gives the depth its own attribute of the same companion
//!   element. A caller states it with
//!   [`VideoFrame::with_bit_depth`](avconduit_core::VideoFrame::with_bit_depth); the
//!   source writes the attribute only when the caller stated one, the receiver reports
//!   it on the delivered picture and on the caller-buffer
//!   [`PictureInfo`](avconduit_core::PictureInfo), and a picture that states none is the
//!   documented 8-bit default with no claim. The depth is a statement about the source:
//!   the delivered bytes remain 8-bit RGBA.
//! - **`Encoded` frames have no keyframe flag.** The video extension header of
//!   `video.md` §3.2 carries none, so every H.264/HEVC access unit is reported with
//!   `keyframe: true`. `AV01` and `IDNR` payloads are not representable in
//!   [`Event`](avconduit_core::Event) and are skipped with a log message.
//! - **Media header fields are sender-side choices.** The frame rate is written as
//!   30000/1001, the aspect ratio as width/height, `field` is progressive, the
//!   timecode advances by 333 333 units of 100 ns per picture and the timestamp is the
//!   source's wall clock. The size and the `stream` field follow the quality the
//!   source is encoding: the caller's size and `stream` 1 for the full stream, half
//!   each side and `stream` 0 for the reduced one. The documents give examples, not
//!   policy (§3.2), and the real encoder may override all of these.
//! - **The source's first-frame deadline runs while no frame has started.** §4.3
//!   says a peer that sends nothing for ten seconds is dropped. This reads that as
//!   "starts no frame within ten seconds"; a frame that has started is allowed to
//!   finish, because a partial frame is not an error (§5.3), and a peer that closes
//!   cleanly at a boundary is simply gone.
//! - **Sessions poll their own socket to notice a local shutdown.** The base protocol
//!   has no application-level heartbeat (§4.5). A session therefore reads with a
//!   250 ms idle budget ([`frame::SESSION_POLL`]) and checks its shutdown flag between
//!   frames; once a frame has started, the read blocks until it is complete.
//! - **A peer that stalls in the middle of a frame cannot be interrupted from
//!   `close`.** §5.3 says a partial frame is not an error and the reader keeps
//!   buffering, so the body read carries no timeout; liveness is TCP keepalive's job,
//!   and that is not applied here. Closing a session therefore stops the wait between
//!   frames promptly, but a thread already inside a partially received frame waits
//!   for that frame or for the peer to disconnect.
//! - **The receiver's event queue is a local choice.** It holds eight events and
//!   drops the oldest when a burst outruns the caller, because inline media is
//!   lossy for a slow consumer (`transport.md` §4.1). The documents give no depth.
//! - **A caller can lend the picture buffer.** [`MediaSource::recv_video_into`](avconduit_core::MediaSource::recv_video_into)
//!   leaves the decoded picture in the codec's planes until the caller asks for it and
//!   converts it straight into the caller's slice, so a loop that reuses one buffer
//!   allocates nothing per picture for the delivery. The decoder's own planes are
//!   still allocated for every picture; they are not pooled. A slice too small for
//!   the picture is refused with [`ConduitError::BufferTooSmall`](avconduit_core::ConduitError::BufferTooSmall)
//!   before anything is written, so the transport never truncates a picture to fit.
//! - **The tally echo is broadcast to every session.** §3.7 has the source push the
//!   combined tally to every receiver; the combination is the OR across sessions, and
//!   a change — including back to all-false — goes to all of them.
//! - **Names are local choices.** A receiver reports `AVCONDUIT (receiver)` and a
//!   source defaults to `AVCONDUIT (source)`; §3.7 gives the shape of the name but
//!   not its value.
//! - **A source bound through the facade gets an ephemeral port.** `SenderConfig`
//!   has no port, and with no announcement there is nothing for a caller to read.
//!   [`sender::Sender::local_addr`] is how a caller, a test or an embedding host
//!   learns the port; the facade's announcement path is the discovery work that is
//!   out of scope here.
//! - **Compressed pictures pass through.** A caller that owns an encoder offers an
//!   access unit with [`MediaSink::send_encoded`](avconduit_core::MediaSink::send_encoded)
//!   and the transport only names its codec and size in the header; a receiver hands
//!   the bytes back as [`Event::Encoded`](avconduit_core::Event). Nothing decodes or
//!   re-encodes them, so the caller keeps control of the codec and the picture type.
//!
//! - **The QUIC link is not built.** Inline, multi-TCP, UDP unicast and UDP multicast
//!   with FEC are implemented; the enabled-streams offer carries their ports and ids.

pub mod audio;
mod carrier;
pub mod encoder;
pub mod frame;
mod media;
pub mod receiver;
pub mod sender;
pub mod xml;

pub(crate) mod scramble;

#[cfg(test)]
mod tests;

pub use encoder::{EncodedPicture, PictureEncoder, ShqEncoder};
pub use frame::{Connection, Frame, Limits};
pub use receiver::{MAX_ROUTING_HOPS, Receiver, RoutingRedirect};
pub use sender::Sender;
