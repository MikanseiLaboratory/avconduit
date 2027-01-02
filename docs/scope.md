# Scope: what this library must offer

The target is not "as good as the reference bindings". It is: everything those
bindings offer, verified against real peers, plus the properties they do not
have.

The measure is behaviour, not lines of code. Every row below has a definition of
done; a row without a passing test is not done, however complete the code looks.

## 1. Discovery

| Capability | Definition of done | State |
|---|---|---|
| Browse the local network | A peer published by any implementation appears within one refresh, with its name, address and port | done |
| Watch for changes | Added and removed sources are reported without polling by the caller | done (`Discovery::subscribe`, checked through a registry where the order is the test's) |
| Announce a source | Our published source is visible to every peer implementation in the matrix | done |
| Resolve a name to an address | Name → host:port, including a source that restarted on a new port | done |
| Interface selection | Works on a host with four interfaces, including virtual ones | done |
| Discovery server: run | Peers register with us and find each other through us | done (registration and finder roles of §3.8–3.11 over one TCP port; the monitoring roles of §3.13–3.14 share the port, see the monitor row. The trust handshake that shares the port is **not implemented, and cannot be from the documents here**: discovery.md §7 item 10 says that protocol 'is documented elsewhere and is not described here', so there is nothing to implement from. What it would take: that document, or a capture of an authenticated connection being established) |
| Discovery server: join | We register with a peer's server and browse through it | done (a registration withdraws itself on drop; `Discovery::through_server` and `avconduit::server_sources` browse a server) |
| Discovery server: monitor | Live per-source status (receivers, rate, tally) | done at the protocol level (`Advertisement`/`Monitor` in `avconduit-relay`, re-exported by the facade): §3.13 advertisements are held and listed, §3.14 subscriptions are forwarded with the connection's own listener id, property events and `<control_receiver>` are relayed, disconnects are announced both ways, and the six source counters are sent only to a monitor that asked and at most once every five seconds. §3.12's obfuscation is implemented on both sides: each device-role document is XORed with the shared key table (index wrapping at 125), base64-encoded and NUL-terminated, the server tells the plain finder/registration messages from the obfuscated device messages by the first byte (`<` is never base64) and answers each connection in the form it used, and a client checks for the obfuscated `<compatible/>` and for the exactly 63-character listener identifier. This is obfuscation, not authentication: the key is in this repository's source. The trust handshake is not implemented, and the documents here say it is described elsewhere — see the run row for what that means for this table. One gap remains and is named in [verification.md](verification.md): the relay sender does not yet publish its session counters through an advertisement, so an application fills the properties it cares about |
| Address-direct sessions | `ip:port` reaches a peer without any discovery | done |
| Group filtering | Sources are only listed to receivers in a matching group | done (`DiscoveryConfig::groups`: no requested group lists every source, otherwise a source is listed when it shares at least one requested group, compared with leading and trailing whitespace removed and ASCII case folded, over both multicast and `Discovery::through_server`; `source::tests::group_membership_ignores_surrounding_whitespace_and_ascii_case`, `discovery::tests::txt_group_defaults_are_public_and_none`, `tests/facade.rs::browsing_one_group_lists_only_its_sources_through_a_server`) |

## 2. Sending

| Capability | Definition of done | State |
|---|---|---|
| Publish named sources, many per process | Two sources from one process are both visible and independent | done |
| Video, 8-bit 4:4:4 RGB orders | RGBA, BGRA, RGBX, BGRX accepted and converted without a visible colour error | done: the source accepts all four and converts them to RGBA before the codec (`VideoFrame::to_rgba`, `rgbx8_to_rgba`, `bgrx8_to_rgba`). `RGBX`/`BGRX` ignore their padding fourth byte and are opaque; a received picture agrees with the same picture sent as RGBA byte for byte, because the conversion only reorders channels. `session::tests::rgbx_reaches_the_codec_as_the_rgba_picture`, `session::tests::bgrx_reaches_the_codec_as_the_rgba_picture`, `session::encoder::tests::converts_a_bgra_frame_to_the_same_picture_as_its_rgba_equivalent`, `color::layout_tests::rgbx_copies_the_channels_and_ignores_the_padding_byte`, `color::layout_tests::bgrx_swaps_red_and_blue_and_ignores_the_padding_byte` |
| Video, 8-bit 4:2:2 and 4:2:0 | UYVY, UYVA, P216, PA16 | done for the four 4:2:2 layouts: `UYVY` (packed `U0 Y0 V0 Y1`), `UYVA` (the same colour plane followed by an 8-bit alpha plane), `P216` (a 16-bit Y plane then interleaved U,V pairs) and `PA16` (`P216` followed by a 16-bit alpha plane). The 16-bit samples carry the 8-bit code `v` as `v << 8`, the packing `protocol/video.md` §2.3 describes, so the high byte is the code; conversion uses the matrix and range the frame carries, and a received picture agrees with the same picture sent as RGBA within the input conversion's own error (`session::tests::{uyvy,uyva,p216,pa16}_reaches_the_codec_as_the_rgba_picture`; byte order and chroma pairing pinned by `color::layout_tests::*`). The alpha plane of `UYVA`/`PA16` is converted into the RGBA picture, and the session codec (SHQ2) then drops it exactly as it drops the alpha of an RGBA frame. 4:2:0 is still receive-only: a caller with YV12/I420/NV12 converts once, because no 4:2:0 input layout is in `PixelFormat`. The receive side does accept planar 4:2:0, 4:2:2 and 4:4:4 |
| Alpha | Keyed layouts carry alpha end to end | codec done in the separate [`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate, transport planned |
| Frame rate, aspect, timecode, scan | Carried in the header and visible to a peer | header done, transport planned |
| Interlace | A field picture is accepted by a peer | header done, transport planned |
| 10-bit and HDR signalling | Colour description and source depth sent and understood by a peer that supports it | done in-library, peer path open: a caller states the colour space of the pictures it sends with `VideoFrame::with_color` (`ColorDescription`: primaries, transfer function, matrix and range) and the depth its source works in with `VideoFrame::with_bit_depth` (`BitDepth`: 8, 10, 12 or 16, with 8 the documented default of §2.3). The source writes the `ndi_color_info` element and the `x_idn_color` companion, which carries the range and — only when the caller stated one — the depth's `bits` attribute, into the picture's XML metadata (`protocol/video.md` §2.2–§2.4); a receiver parses them, exposes both on the delivered picture (`VideoFrame::color`, `VideoFrame::declared_color`, `VideoFrame::bit_depth`, `VideoFrame::declared_bit_depth`, and the same pair on `PictureInfo`) and converts with the matrix and range it names. A caller that states nothing sends no element, exactly as before, and is converted with the documented Rec. 709, limited-range, 8-bit defaults; an unknown or malformed description or depth falls back to that default with a log line and the picture is still delivered. `session::tests::a_colour_description_arrives_intact_and_guides_the_conversion`, `session::tests::a_source_depth_arrives_intact_and_is_readable_on_the_other_side`, `session::tests::a_picture_without_a_depth_reports_the_documented_eight_bit_default`, `session::tests::a_rec_601_picture_is_converted_with_rec_601_coefficients`, `session::tests::a_picture_without_a_description_uses_the_documented_defaults`, `color::tests::rec_601_is_converted_with_rec_601_coefficients`. The transfer function is carried and exposed but not applied (this library performs no tone mapping), and the depth is a statement about the source: every picture is reconstructed at 8 bits (§2.3), so the delivered bytes are still 8-bit RGBA |
| Audio, float and 16-bit | Sample-accurate round trip, with channel count and rate | done (both directions, verified against a peer) |
| Audio, lossless float payload | A caller can ask for the bit-exact float payload instead of the block-scaled one, and the samples cross the wire unchanged | done (`MediaSink::send_lossless_audio` and `Sender::send_lossless_audio` select the `audio.md` §3.4 payload through the header's tag; a channel of pure `+0.0` costs no sample bytes and everything else, `-0.0` and NaN included, comes back bit for bit; `wire::audio::tests::the_lossless_payload_round_trips_bit_for_bit`, `session::tests::loopback_carries_a_lossless_audio_block_bit_for_bit`) |
| Per-frame metadata | A peer receives the XML we attach | done in-library; peer path open |
| Connection metadata | A peer's connection metadata reaches us and ours reaches it | done (`PeerInfo`: the name, the advertised capabilities and the tally a source sends while opening, read through `Receiver::peer_info`) |
| Tally aggregation | Tally from every receiver is combined and echoed | done (`Sender::tally_state` reports the combined `TallyState`; program and preview are combined independently, and `AsyncSender::tally_state` exposes the same value) |
| Zero-copy send | A frame is sent without a copy of the picture bytes | done (the header, the extension and the caller's buffer are written in sequence; the payload is no longer staged in a `Vec` first. The encoding itself still produces its own bytes, which is the codec's cost, not the transport's) |
| Queued send | A full queue reports backpressure instead of blocking | done (`QueuedSender`: bounded queue, a submission number per frame, `wait` reporting whether it reached the wire, covering pictures, compressed pictures and both audio payloads) |
| PTZ | Pan/tilt/zoom commands reach a camera and its position comes back | **not implemented, and cannot be from the documents this repository has.** The protocol documents here were written from captures, public standards and observed behaviour; none of them describes a pan/tilt/zoom message, its element name, its attribute names or its units. Writing one would be invention, and a peer would not understand it. What it would take: a capture of a real camera being moved, and the same for the position it reports back |
| Routing | A receiver follows the source a router switches it to | done (a source configured with `SenderConfig::routing`, or `session::Sender::bind_router`, carries no media and sends the `ndi_routing` message of `control.md` §3.7 to every receiver; the receiver answers with the all-false enabled-streams element, shuts that session down and opens the one the message names through the connection loop that already reconnects. Hops are bounded by `session::MAX_ROUTING_HOPS` (8, a local choice the documents do not fix) and every redirect is logged; a receiver configured with `ReceiverConfig::follow_routing = false` records the message in `Receiver::last_routing` and stays where it is, which is the documented choice of a receiver that does not follow routing. A router's TXT record carries the bare `routing` key and a browser exposes it as `SourceInfo::routing`/`is_router`. `session::tests::a_receiver_follows_a_router_to_the_real_source`, `session::tests::a_chain_of_two_routers_ends_at_the_real_source`, `session::tests::two_routers_that_point_at_each_other_stop_at_the_hop_limit`, `session::tests::a_receiver_that_does_not_follow_routing_keeps_the_router`, `discovery::tests::a_routing_source_advertises_the_bare_routing_key`, `discovery::tests::the_browser_keeps_the_groups_and_attributes_of_a_txt_record`, `tests/facade.rs::a_facade_router_points_at_a_real_source`) |
| Genlock | Frames carry a shared timestamp a peer can align to | done (a stamp the caller supplies is written into both the timecode and the timestamp, for pictures, compressed pictures and audio; `session::tests::a_caller_supplied_stamp_is_what_the_peer_sees`) |
| KVM | Keyboard and mouse events cross the connection | done in **both directions for pointer events, verified against a real peer**: a real reference client's pointer events arrived as `Pointer { x, y, buttons }`, in order, through `Sender::recv_event`, and pointer events this library composed through `Receiver::send_kvm` moved that peer's real pointer to the positions they named — `(0,0)` to `(0,0)`, `(32767,32767)` and `(65535,65535)` to the far corner of a 1920×1080 display, saturating. A raw-field run put x at `[4..6]` and y at `[8..10]`, so the earlier reading of a live capture that put y at `[6..8]` is wrong: that pair moves with x and is unmodelled. The scale saturates at `0x7fff`; `KvmEvent::pointer` clamps above it, and the decoder reports what the wire carried. The timestamp at `[2..4]` advances in a capture but is not required to change; the encoder writes zero there. A key event from a real peer is not verified, in either direction: no real peer's key event has been observed, and no key event this library sends has been shown to type anywhere; `verification.md` records the evidence. Remote input crosses the control connection the session already has. A source configured with `SenderConfig::accepts_input` adds `ntk_kvm="true"` to its capability element and is the only kind of source that accepts events; it sends **no** `<ndi_kvm d="ADDRESS"/>` element, because the real source observed sends none and the client's events are the value of that element on the control connection. With input off it sends exactly the documents it sent before (byte for byte) and accepts nothing. `Receiver::send_kvm` writes one event as a kind-3 `<ndi_kvm u="…"/>` document on that same connection; the source decodes it and reports `Event::Kvm` in arrival order through `Sender::recv_event`, from a bounded queue fed by the reading thread so the media path never waits. The wire is `wire::kvm` from verified real-peer traffic (`protocol/kvm.md` §5, §6, §12): a pointer is ten bytes, `[0]=03`, `[1]` the two observed button bits, `[2..4]` a timestamp that may hold a constant, `[4..6]` x and `[8..10]` y as little-endian `u16` on a saturating 0–32767 scale, `[6..8]` unmodelled and written as zero; a key is nine bytes, `[0]=0c`, `[1]` the ASCII code and `[5]` held/released. A wrong length, an unknown first byte, unobserved button bits or bad key padding is refused by the decoder and, on the source, counted by `Sender::dropped_input_events` and dropped without ending the session. A peer's endpoint element is still parsed when one arrives: a `u` value that is not base64 is recorded as the receiver's endpoint answer, reported by `session::Sender::remote_input_answers`, and nothing dials it. Not implemented: the third pointer button, the wheel, touch, clipboard, keys outside ASCII, the meaning of pointer bytes 6–7 and the timestamp's unit, and the separate `control + 2` connection `protocol/kvm.md` §5 observed — this library keeps every event on the control connection. Tests: `wire::kvm::tests::*` (captured samples, round trips, malformed refusal), `tests/properties.rs::a_remote_input_event_round_trips` and the two never-panic properties, `tests/fuzz_corpus.rs::mutated_remote_input_events_never_panic`, `session::tests::loopback_carries_remote_input_events_in_order`, `session::tests::a_malformed_remote_input_event_is_counted_and_the_session_carries_on`, `session::tests::a_source_that_does_not_advertise_remote_input_accepts_no_event`, `tests/facade.rs::the_facade_carries_remote_input_events`, plus the document-stream and peer-element tests (`session::tests::a_source_with_input_advertises_only_the_capability`, `session::tests::a_source_with_input_disabled_sends_its_documents_unchanged`, `session::tests::a_peer_remote_input_endpoint_is_still_recorded`, `session::tests::a_source_names_no_endpoint_so_a_configured_receiver_sends_no_answer`, `session::tests::an_empty_receiver_remote_input_address_is_refused`, `session::receiver::tests::a_source_remote_input_element_is_parsed_and_kept`, `tests/facade.rs::the_facade_advertises_remote_input_without_naming_an_endpoint`) |
| Passthrough | A received frame is re-sent without re-encoding | done (`forward_one` passes a compressed picture or audio unit on as it arrived; a decoded picture is re-encoded because nothing else can be done with it) |

## 3. Receiving

| Capability | Definition of done | State |
|---|---|---|
| Video | Pictures from every sender in the matrix decode to the right size and content | decoder done, transport in progress. The codec implementation itself lives in the separate [`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate, pinned to the exact commit in `crates/avconduit-relay/Cargo.toml`; what remains here is the wire framing (the container and picture headers in `avconduit-relay/src/wire`) and the integration (the `codec` compatibility module and its error mapping, the colour conversion and the session encode/decode path) |
| Audio | Blocks arrive with the right rate and channel count | done (peer to us verified; both float payloads decode to the same caller block — block-scaled and lossless — and a lossless payload whose length disagrees with its own bitmap is dropped and counted, `session::receiver::tests::a_lossless_block_that_disagrees_with_its_bitmap_is_counted_as_dropped`) |
| Metadata | Per-frame XML reaches the caller | done in-library |
| Tally to the source | The sender sees our tally | done: `Receiver::set_tally_state` and `AsyncReceiver::set_tally_state` set the program and preview flags independently, the source reads each receiver's tally, combines them, and pushes the result back to every receiver (`Receiver::peer_info` and `Receiver::tally_state` read the echo) |
| Frame sync | Video and audio are presented aligned, with a bounded queue and drop policy | done (a `SyncedReceiver` holds each picture for a target latency and pairs it with the audio at or before the next picture's timestamp; pictures and audio are each capped, and the oldest is dropped and counted; a stream that sends no picture has each block released alone once it has waited its latency, so an audio-only source is delivered instead of waiting forever; `tests/sync.rs`) |
| Audio conversion | float ↔ 16-bit, and resampling to the device rate | float ↔ 16-bit is done (`AudioFrame::to_i16`/`to_f32`, saturating rather than wrapping). Resampling is not: a caller whose device runs at another rate converts itself |
| Video conversion | Any supported input layout to RGBA, on request | done for every layout `PixelFormat` offers: `VideoFrame::to_rgba` converts RGBA, BGRA, 10-bit 4:2:2, RGBX, BGRX, UYVY, UYVA, P216 and PA16, with padded rows tightened (`frame::tests::to_rgba_tightens_padded_rows_and_reorders_the_other_444_layouts`, `frame::tests::to_rgba_converts_the_ten_bit_layout_that_has_always_been_accepted`, `color::layout_tests::*`) |
| Status | Per-connection counters and state, without polling races | statistics type done |
| Capabilities | What the source says it can do, exposed to the caller | done (name, capabilities, tally and the remote-input endpoint named by the source) |
| Concurrent receivers | Many receivers in one process, each independent | done (64 sessions, 16 per address) |
| Reconnection | A source that restarts is found again and the session resumes | done (by address, with backoff) |
| PTZ receive | A camera's position and status arrive | **not implemented**; see the sending row for why |

## 4. Runtimes

| Capability | Definition of done | State |
|---|---|---|
| Blocking | The default; own threads, caller never blocks | done |
| tokio | Async wrappers with wakeup, no polling, backpressure aware | done |
| async-std | Same wrappers over that runtime | done (one implementation for every executor; `cargo test -p avconduit --features async-std`) |
| smol | Same wrappers over that runtime | done (same implementation; `cargo test -p avconduit --features smol`) |
| `no_std` core | Types build with `--no-default-features`; documented what an embedded host must supply | done |
| Embedded path | A transport over a bare-metal network stack, using the same wakeup seam | designed, not built |


## 4b. The extended feature set

The reference bindings expose a second tier of operations that the base SDK does not
have. The list below is taken from that API surface, not from licensed material; each
row is implemented from public documentation and observed behaviour, the same way as
everything else here.

| Feature | Definition of done | State |
|---|---|---|
| Compressed picture, send | A caller-encoded H.264/HEVC access unit goes on the wire unchanged | done |
| Compressed picture, receive | An access unit arrives without being decoded, with geometry and codec | done |
| Compressed audio, send/receive | AAC access units passed through the same way | done (a caller-encoded access unit is tagged with the compressed codec in the audio header and handed back with its geometry and timestamp; the `audio.md` §3.5 bounds are enforced on both sides; `session::tests::loopback_carries_a_compressed_audio_unit`, `session::tests::compressed_audio_outside_the_geometry_bounds_is_refused`, `tests/forward.rs::a_compressed_audio_unit_crosses_a_relay_unchanged`) |
| Caller-provided receive buffers | The caller lends one slice; each picture is converted straight into it and only its geometry and timestamp come back, so a loop that reuses the buffer allocates nothing per picture for the delivery. The decoder's own plane scratch is still allocated per picture, and the ordinary `recv` path still builds its own frame buffer | done (relay transport and facade: `MediaSource::recv_video_into`, `Receiver::recv_video_into`; a slice too small for the picture is refused with `ConduitError::BufferTooSmall` and nothing is written, so a size the caller did not expect is reported rather than truncated; `session::tests::several_pictures_are_delivered_into_one_reused_buffer`, `session::tests::a_receive_buffer_too_small_is_refused_and_the_receiver_carries_on`, `session::tests::a_picture_larger_than_the_buffer_is_reported_not_truncated`, `tests/facade.rs::the_facade_delivers_pictures_into_a_reused_buffer`) |
| Dynamic quality control | A receiver changes its requested quality mid-session and the source follows | done (the receiver asks with a control message; the source switches mid-session, serves the lowest quality any session asked for, and returns to the full stream when the reduced session leaves; `session::tests::a_receiver_asks_for_the_reduced_stream_and_gets_it`, `session::tests::two_receivers_share_the_lowest_requested_stream`) |
| Queued send with completion | A submission is acknowledged when its bytes reached the wire | done |
| Passthrough | A received compressed stream is re-sent without decoding or re-encoding | done |
| Audio/video sync | The caller receives audio and video paired on one clock, with a bounded queue | done (`SyncedReceiver` in the facade: pictures and blocks carry the source's 100 ns timestamp, audio is paired by that clock, and the buffer reports delivered pairs and dropped media; with no picture at all, a block that has waited its latency is delivered alone as `SyncedFrame::AudioOnly`, and the pairing rule returns as soon as a picture arrives; `tests/sync.rs`) |
| Extended source information | Discovery results carry more than a name and an address | done (`SourceInfo` carries the source's groups and every attribute its record advertised, key and value exactly as they arrived; `source::tests::advertised_attributes_are_kept_as_they_arrived`, `discovery::tests::the_browser_keeps_the_groups_and_attributes_of_a_txt_record`) |
| KVM input | Keyboard and wheel/mouse events cross the connection | done for the keyboard's frame and the two observed pointer buttons; pointer events are verified in both directions against a real peer (`Receiver::send_kvm`, `Sender::recv_event`, `Event::Kvm`, `protocol/kvm.md` §12), while a key event from a real peer is still unobserved and no key this library sends has been shown to type anywhere. The wheel is still out of the model because no field of the pointer event has been identified as one. See the sending row for the wire, the tests and the open gaps |

Some of these are already covered by work recorded above: the compressed picture and
audio paths in both directions, and the tally and capability exchange of section 3.
## 4c. Media carriers

`RelayCarriers` on `SenderConfig` / `ReceiverConfig` selects the carriers a source
may open and a receiver offers. The default remains `INLINE`; enabling another
carrier is opt-in.

| Carrier | Definition of done | State |
|---|---|---|
| Inline | Media on the control connection, the compatibility fallback | done; default |
| multi-TCP | Two TCP connections per media type, striped chunks, ticks and reassembly | done in-library; loopback tests `session::tests::a_multi_tcp_session_carries_a_picture_and_audio`, `two_multi_tcp_receivers_get_the_same_picture`, `a_multi_tcp_offer_falls_back_to_inline_when_the_source_does_not_allow_it`; vMix Pro 30.0.0.25 source delivered 1920x1080 video + 48 kHz stereo when TCP+UDP were offered |
| UDP unicast + FEC (RUDP) | probe/reply, 15+1 FEC, sequence resync and fallback | done in-library; loopback test `session::tests::a_udp_unicast_session_carries_a_picture_and_audio`; unit tests `session::media::udp::tests::*`; vMix Pro 30.0.0.25 source delivered 1920x1080 video + 48 kHz stereo with UDP only offered |
| UDP multicast | announcement, group join/send, TTL 1 and FEC | done in-library; loopback test `session::tests::a_multicast_session_carries_a_picture_and_audio`; a vMix multicast-only offer delivered video+audio, though that probe does not distinguish multicast from inline fallback; the proxy entry shares the full video stream |
| QUIC link | Stream-based QUIC media carrier | **not implemented**; tracked separately |
| Selection | multicast when both sides allow it, then QUIC, multi-TCP, UDP unicast, inline | `session::carrier::tests::*`; QUIC is skipped until built, and multi-TCP can be selected from a TCP-only offer |

## 5. Interoperability matrix

Senders × receivers, run as one script. "Address" means the receiver was given
`ip:port`; "discovery" means it found the source through mDNS.

| Sender \ Receiver | Reference implementation | Reference bindings | This library |
|---|---|---|---|
| Reference implementation | address ✓ 435 pictures | **discovery ✓ 1280×720** | address ✓ 433 |
| Reference bindings | address ✓ 361 | discovery ✓ | address ✓ 366 |
| This library | address ✓ 98 | **discovery ✓ 1280×720** | address ✓ 101 |

**All nine cells pass.** Every cell carried video at 1280×720; runs were repeated
to confirm the numbers are stable, not lucky.

What it took, and what is worth remembering:

- **A receiver must ask for the current picture format.** Without the two format
  flags in `ndi_enabled_streams` a source answers in an older form, every frame is
  dropped, and the session still looks healthy. `protocol/control.md` §3.7.
- **An announcement must carry every usable local address.** Publishing only the
  address of the default route leaves a peer that hears the announcement on
  another link unable to resolve it. On a multi-homed host that is the difference
  between "discovered" and "not found".
- **A source outlives its receivers.** Closing the source when a frame write
  failed retired the listener and withdrew the announcement after the first
  receiver left; a source now drops the frame and keeps serving.
- The peer's finder sometimes listens on a different link on each run, so the
  discovery cells are retried in the harness rather than judged on one attempt.
- **Audio is paired by the clock.** A header whose timecode and timestamp are zero
  is epoch-old media to a receiver, which discards it rather than plays it; the
  picture and the block both carry their place on the clock now. This cost a round to
  find because the session looked healthy: pictures arrived and only the audio was
  silently dropped.



## 6. Beyond parity

These are the reasons to prefer this library even where the reference bindings
would do:

| Property | Why it matters | State |
|---|---|---|
| Opaque identifiers | The public API names no protocol; a source is a value, not a vendor string | done |
| `no_std` core | The same frame types work on a host with no operating system | done |
| Fixed-point colour path | Two independent renderers agree bit for bit | done |
| Vector colour conversion | The hot path is vectorised, with a scalar path proven equal | done (AVX2; 6 geometries × 2 matrices × 2 ranges byte-identical) |
| Capture-driven conformance | Every protocol claim has a committed capture or a marked gap | harness runs on two checked-in synthetic fixtures (`fixtures/captures/gradient` and `fixtures/captures/flat-colour`), written by `cargo run -p xtask -- fixture <name>`. They prove the container assembly, the decoder and the harness wiring on a known stream, but their reference is the picture that was encoded, not an independently produced one, so they are not evidence of compatibility with a peer. The row still waits for a container captured from a real stream, the reference picture it must decode to, and a measured PSNR floor |
| Decoder fuzzing | A malformed stream is an error, never a panic | done (portable corpus; coverage-guided targets in CI) |
| Compatibility is a test, not a claim | Both directions against the reference bindings, runnable by anyone with the runtime | done (`interop/`) |
| Verification status in the docs | Each claim says whether it is confirmed, standards-based or unverified | done |
| No hidden timers | `refresh()` and the async wrappers make every wait visible | done |

## 7. Explicitly out of scope

| Thing | Why |
|---|---|
| Encoding to inter-frame codecs | Needs an external codec library; the compressed path is passed through instead |
| A file player and recorder | A different product; the transport is the deliverable |
| GUI tools | Libraries and examples only |
| A bundled installer | Distribution is the application's job |

## 8. How this is verified

1. **Loopback first.** Our own sender and receiver over `127.0.0.1` before any
   peer is involved, so a failure is ours.
2. **Compatibility as a test.** `interop/tests/peer.rs` drives the reference
   bindings in both directions: the peer must find our source by name and decode
   our picture, and we must decode theirs. It skips itself, loudly, when the
   runtime is absent — a skip is not a pass.
3. **Matrix second.** Every cell above, with the addressing mode recorded.
4. **Properties third.** `tests/properties.rs` in `avconduit-relay` and
   `avconduit-core` require that no parser unwinds on arbitrary input and that
   round trips close.
5. **Mutations fourth.** `tests/fuzz_corpus.rs` mutates valid payloads and
   containers and runs anywhere; `fuzz/` adds coverage-guided targets for CI.
6. **Captures last.** Where a peer disagrees, the packet decides.
7. **No claim without a run.** A row moves to "done" only when a command that can
   be re-run proves it, and the command is written next to the row.

What keeps each of these states honest, test by test, is in [erification.md](verification.md).
