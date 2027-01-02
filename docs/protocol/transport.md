# The Media Transport

Document status: extracted from source, not from a packet capture. Byte layouts, constants and
state machines were read out of the named files. Points the source does not settle are listed
in section 7.

## 1. Purpose and scope

This document specifies how a compressed picture or a block of audio gets from a source to a
receiver: how a media message is laid out, how it is chopped into packets or chunks, how it is
put back together, what happens when something is lost, and which socket settings are assumed.

Five carriers exist. They all carry the *same* media message; only the envelope differs.

| Carrier | Envelope | Reliability |
|---|---|---|
| inline | none: the message is written straight onto the control TCP connection | stream |
| multi-TCP | 6-byte chunk header per chunk | stream |
| UDP unicast | 7-byte packet header plus 15+1 forward error correction | datagram |
| UDP multicast | identical to UDP unicast, sent to a group with TTL 1 | datagram |
| QUIC (the link) | 4-byte stream type, then 4-byte length, then the message | reliable, ordered per stream |

**Implementation status in avconduit:** inline, multi-TCP, UDP unicast and UDP
multicast with 15 + 1 FEC are implemented (`crates/avconduit-relay/src/session/media/`).
The QUIC link is not built. The multicast proxy entry currently shares the full-video
stream, and the new carriers have loopback coverage but not real-peer interop yet.

`source: core/idn-open-protocol/src/transport/mod.rs`
`source: core/idn-open-protocol/src/transport/udp.rs`
`source: core/idn-open-protocol/src/transport/tcp.rs`
`source: core/idn-open-protocol/src/sender/session/stages.rs`
`source: core/idn-open-protocol/src/link/conn.rs`

A media message is always **one complete frame** as specified in `control.md`: a 12-byte
little-endian header, an extension header, and a payload. Fragmentation never splits at
anything finer than the whole frame: a receiver either reassembles a whole frame or drops it.
`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/transport/udp.rs`

## 2. Roles and topology

### 2.1 Who opens what

| Carrier | Initiator | Listener | Port |
|---|---|---|---|
| inline | - | source | the source's control port |
| multi-TCP | source dials the receiver, then the receiver dials back | receiver listens on the port it advertised | receiver's `video_tcp_port_v1` / `audio_tcp_port_v1`; the sender's local port is in IDN's media range and is also a listener |
| UDP unicast | source | receiver bound to the advertised port | `video_unicast_port_v2` / `audio_unicast_port_v2` |
| UDP multicast | source sends | receiver joins | fixed per stream kind (section 5.4) |
| QUIC | receiver connects | source | the source's control port number, on UDP |

`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/link.rs`

The ports above are not negotiated on the wire as new information: the receiver states them in
its `ndi_enabled_streams` message on the control connection, and the source uses them. A
receiver that sends that element with no transport attributes gets the inline carrier.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`

### 2.2 Transport selection

The receiver offers what it is configured to accept. Multicast is a path of its own: when the
receiver selected the announced multicast streams, that is the path used and the ordered list
below does not apply. Otherwise the source picks, in this order:

1. QUIC, if the receiver offered `video_quic_port_v1` and QUIC to that address has not failed in
   the last 5 minutes;
2. multi-TCP, but **only** when the receiver offered both a TCP port and a UDP port;
3. UDP unicast, if a unicast port was offered;
4. inline.

A transport that cannot be opened is skipped and the next is tried, so a firewall that blocks
UDP costs a delay, not the session.
`source: core/idn-open-protocol/src/sender/session/paths.rs`

### 2.3 Two connections for multi-TCP

The multi-TCP carrier uses two TCP connections between the same pair of addresses for each
media type, deliberately in opposite directions so that a single congestion event does not hit
both:

1. The sender picks a free port in its media range and listens on it.
2. The sender dials the receiver's advertised media port **from** that local port (5 s budget).
3. The receiver, on accepting, dials back to the address and source port the connection came
   from (3 s budget) and immediately writes one tick chunk on the accepted connection.
4. The sender accepts that call-back, but only from the receiver's IP address, within 5 s.
5. Both connections now carry chunks from the sender; the receiver merges them by sequence
   number.

`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`

The receiver serves at most 4 such pairs per media type at once and refuses a connection from
any address other than the current session's sender.
`source: core/idn-open-protocol/src/transport/receiver.rs`

## 3. Wire format

### 3.1 The media message (all carriers)

| Field | Size | Notes |
|---|---|---|
| frame header | 12 bytes | `type` u16 LE, `version` u16 LE, `hdr_len` u32 LE, `data_len` u32 LE |
| extension header | `hdr_len` | kind-specific, see 3.2 and 3.3 |
| payload | `data_len` | codec bytes |

Media frames are built with `version = 0`. That has two consequences, both from `control.md`:

* scheme B is used for the extension header, and the payload is **not** scrambled;
* a receiver must therefore descramble only the extension header.

Multicast frames additionally clear bit 15 of `type` entirely: nothing on a multicast group is
scrambled, not even the extension header.
`source: core/idn-open-protocol/src/sender/frames.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/scramble.rs`

### 3.2 Video extension header (kind 7)

Fixed part: 56 bytes, all little-endian.

| Offset | Size | Type | Field | Meaning |
|---|---|---|---|---|
| 0 | 4 | bytes | `fourcc` | codec tag, e.g. `SHQ2`, `SHQ7`, `H264`, `HEVC` |
| 4 | 4 | u32 LE | `width` | picture width in pixels |
| 8 | 4 | u32 LE | `height` | height of *this* picture: the frame height, or the field height |
| 12 | 4 | u32 LE | `frame_rate_n` | frame rate numerator, e.g. 30000 |
| 16 | 4 | u32 LE | `frame_rate_d` | frame rate denominator, e.g. 1001 |
| 20 | 4 | f32 LE | `aspect_ratio` | display aspect ratio, e.g. 1.7777778 |
| 24 | 4 | u32 LE | `field_id` | 0 progressive, 1 first field (even lines), 2 second field (odd lines) |
| 28 | 4 | u32 LE | `stream` | 1 full quality, 0 low bandwidth (proxy) |
| 32 | 8 | - | reserved | written as eight zero bytes; ignored on read |
| 40 | 8 | i64 LE | `timecode` | the source's timecode, 100 ns units |
| 48 | 8 | i64 LE | `timestamp` | when the source made the picture, 100 ns since the Unix epoch |
| 56 | var | text | `metadata` | optional XML, NUL-terminated |

`source: core/idn-open-protocol/src/media.rs`

Rules a receiver must implement:

* `field_id` above 3 is an error; a progressive frame is one message, an interlaced frame is two
  messages sharing one timecode plus half a frame period on the second.
* An interlaced frame's height is the field height, so the two fields' `height` sum to the frame
  height. Senders round frame height down to an even number.
* Only the first field of a frame carries the frame's `metadata`; the second field's header has
  no metadata.
* Metadata is XML up to the first NUL. A header with no NUL at all is tolerated and the text
  runs to the end of the extension header; zero-length metadata means none.
* The reserved bytes at 32 must not be interpreted; a future version may use them.

`source: core/idn-open-protocol/src/media.rs`
`source: core/idn-open-protocol/src/sender/frames.rs`

### 3.3 Audio extension header (kind 5)

Fixed part: 32 bytes, all little-endian.

| Offset | Size | Type | Field | Meaning |
|---|---|---|---|---|
| 0 | 4 | bytes | `fourcc` | `fowt` standard, `IDF3` lossless, or `ff 00 00 00` for AAC |
| 4 | 4 | u32 LE | `samples` | samples per channel in this block |
| 8 | 4 | u32 LE | `channels` | channel count |
| 12 | 4 | u32 LE | `sample_rate` | samples per second, e.g. 48000; accepted range 8000 to 384000 |
| 16 | 8 | i64 LE | `timecode` | the source's timecode, 100 ns units |
| 24 | 8 | i64 LE | `timestamp` | when the source made the block, 100 ns since the Unix epoch |
| 32 | var | text | `metadata` | optional XML, NUL-terminated |

`source: core/idn-open-protocol/src/media.rs`

### 3.4 The `fowt` payload

Planar float audio, quantised per channel:

1. `channels` little-endian f32 values, one per channel, in channel order: each is the peak
   absolute value of that channel in this block. This is the "scale" table and it comes first.
2. Then, for sample index `t` from 0 to `samples - 1`, and for each **active** channel in
   ascending channel order, one little-endian i16: `trunc(v * 32767 / scale + 0.5)`.
3. A channel whose scale is exactly `0.0` is silent and contributes **no** samples at all; this
   is how a 16-channel block with one live microphone stays small.
4. Decoding is `value = i16_value * (scale / 32767)`. A scale that is zero, negative, NaN or
   infinite marks the channel active (its samples are present) but the channel decodes as
   silence.

The payload length must be exactly `4 * channels + 2 * active_channels * samples`; anything
else is an error. Decoders must also bound `channels` (1024), `samples` (262144) and their
product (4194304) before allocating, because the length check alone does not bound a header
that claims vast silence.
`source: core/idn-open-protocol/src/media.rs`

### 3.5 Multi-TCP chunk header

| Offset | Size | Type | Field | Meaning |
|---|---|---|---|---|
| 0 | 2 | u16 LE | `chunk_len` | total chunk length including this 6-byte header; below 6 is a protocol error |
| 2 | 3 | 3 bytes | `seq` | the low 24 bits of a 32-bit little-endian sequence number |
| 5 | 1 | u8 | `flags` | `0x01` first chunk of a message, `0x02` last chunk, `0x04` tick |
| 6 | `chunk_len - 6` | bytes | data | message bytes |

The maximum chunk is 16384 bytes including the header, so a chunk carries at most 16378 bytes
of message. The sequence counts chunks, not messages, wraps modulo 2^24, and is **shared across
both connections** of a media type: chunk number `n` of a message goes to connection
`(first + n) mod 2`, where `first` is the sequence value before the message's first chunk, so a
single-chunk message alternates too. After each media message the sender writes one tick on
**each** connection.
`source: core/idn-open-protocol/src/transport/tcp.rs`
`source: core/idn-open-protocol/src/sender/session/stages.rs`

A tick is the six bytes `06 00 00 00 00 04`: length 6 (header only), sequence 0, flag tick. It
carries no data and is ignored by the reassembler. Its purpose is to keep an otherwise idle
connection warm and to let either side notice a dead peer.
`source: core/idn-open-protocol/src/transport/tcp.rs`

### 3.6 UDP packet header

| Offset | Size | Type | Field | Meaning |
|---|---|---|---|---|
| 0 | 2 | u16 LE | `seq` | packet sequence within the stream |
| 2 | 1 | u8 | `flags` | `0x01` first packet of a message, `0x02` last packet, `0x04` probe |
| 3 | 4 | u32 LE | `id` | stream identifier, chosen by the receiver |

`source: core/idn-open-protocol/src/transport/udp.rs`

A datagram longer than 1500 bytes is dropped. Media packets carry at most 1445 bytes in total
(header plus data), which with UDP and IPv4 headers stays under a 1500-byte Ethernet MTU and is
what a reference sender was observed to use. The largest parity packet observed is 1456 bytes
(7 + 1445 + 4).
`source: core/idn-open-protocol/src/transport/udp.rs`

### 3.7 Forward error correction: the 15+1 group

The sender splits one media message into a multiple of 15 data packets of nearly equal size:
with `n = 15 * groups`, packet `k` carries `len / n` bytes plus one extra byte when
`k < len mod n`. Packet 0 of the message sets the first flag, packet `n - 1` sets the last. After
each group of 15 the sender emits one parity packet; the sequence number therefore advances by
16 per group and a group is identified by `seq / 16`.

The parity packet's layout:

| Offset | Size | Contents |
|---|---|---|
| 0 | 7 | its own packet header, with `flags` = XOR of the 15 data packets' flag bytes |
| 7 | `M` | XOR of the 15 whole data packets (headers included), each zero-padded to `M` bytes, where `M` is the largest data packet of the group |
| 7 + `M` | 4 | u32 LE sum of the 15 data packets' *data* lengths (each packet length minus 7) |

Because the whole packets including headers are XORed, the first seven bytes of the XOR body
also equal the XOR of the headers and can be used to validate the parity packet against the
sequence numbers.

Recovery of one lost data packet in a group: take the parity body, XOR in every data packet
that did arrive, and the remainder's first seven bytes must be a valid header for the missing
sequence number; the total length is `sum - (sum of the arrived packets' data lengths)`. If two
or more packets of a group are missing, nothing is recoverable and the whole message that
spanned that group is dropped.
`source: core/idn-open-protocol/src/transport/udp.rs`

### 3.8 The probe and its reply

Before sending media to a unicast port the sender probes it, twice, from a throwaway socket
with a 300 ms read timeout; media then leaves from a different socket with an 8 MiB send
buffer. The probe is exactly 7 bytes:

| Offset | Size | Value |
|---|---|---|
| 0 | 2 | `0x8000` as u16 little-endian (`00 80`) |
| 2 | 1 | `0x04` |
| 3 | 4 | the stream `id`, u32 LE |

The receiver answers by XORing those seven bytes with the first seven bytes of the key table,
in place, and sending the seven bytes back from the media socket. A receiver that does not
answer is not a receiver.
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/udp.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`

### 3.9 Multicast announcement and framing

The stream description is carried on the control connection:

`<ndi_multicast_v2><stream type="vmclq" address="239.255.x.y:29250" id="N"/><stream type="vmchq" address="239.255.a.b:29251" id="N"/><stream type="amc" address="239.255.c.d:29252" id="N"/></ndi_multicast_v2>`

* `type` is `vmclq` (proxy video), `vmchq` (full video) or `amc` (audio).
* `address` is a literal IPv4 address and port.
* `id` is a decimal u32, also the packet header's `id`.
* The optional attribute `x_idn_mc="1"` marks the streams as encrypted; each datagram is then a
  sealed blob and only datagrams that open are packets.

Group addresses are drawn at random from `239.255.0.0/16` (the third and fourth octets are
random, each forced non-zero), one distinct group per stream, with `IP_MULTICAST_TTL` set to 1
so the stream never leaves the local link. The port is fixed per stream kind, not random.
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`

A receiver joins only the groups of the streams it wants, and on Linux must disable
`IP_MULTICAST_ALL` first, otherwise it receives every group any process on the machine joined.
A receiver takes at most one stream of each kind regardless of how many the announcement lists.
`source: core/idn-open-protocol/src/transport/receiver.rs`

### 3.10 The QUIC carrier

Media on the link travels on QUIC unidirectional streams, not on the control stream. Each
stream begins with a 4-byte header whose first byte is the stream type and whose remaining
three bytes are zero:

| First byte | Stream | Contents |
|---|---|---|
| 1 | video | a sequence of `u32 LE length` + one media message |
| 2 | audio | as above |
| 3 | one video message | a single `u32 LE length` + one media message, then the stream ends |
| 4 | repair | a sequence of `u32 LE length` + (one stream byte + one multicast message with its trailer) |

Stream priorities as this implementation sets them: control stream 2, audio 1, video 0, repair
10, and per-frame streams start at 2 and increase by one per frame so the newest frame wins.
The numbers are passed straight to the QUIC stream-priority API, so whichever convention that
API uses applies; the implementation clearly intends a higher number to mean more urgent.
`source: core/idn-open-protocol/src/link.rs`
`source: core/idn-open-protocol/src/link/media.rs`
`source: core/idn-open-protocol/src/link/conn.rs`

A per-frame stream is abandoned by resetting it when a deadline passes; the default deadline is
66667 microseconds, floored at four measured round trips, because on a wide-area path two frame
periods are less than the time one lost packet takes to repair. A frame that is delivered after
a newer one has already been shown is counted as late and dropped.
`source: core/idn-open-protocol/src/link/media.rs`
`source: core/idn-open-protocol/src/link/conn.rs`

## 4. Behaviour and state machine

### 4.1 Sender

States: `no path` -> `negotiated` -> `sending` -> `torn down`.

* The path is built when the receiver's `ndi_enabled_streams` arrives, and is replaced only by
  starting a new session.
* Each media message is turned into one or more carrier units per 4.2 and written. On
  multi-TCP, a write error ends the session immediately, because a stream cannot be
  resynchronised. On UDP, an error only ends the session once it has persisted for 2 seconds;
  shorter failures lose packets that FEC or the next frame covers.
* Video and audio keep independent sequence counters, one per stream.
* On QUIC, video and audio also keep independent queues and independent drop rules, so audio is
  never held up by video: video is skipped while roughly two frames are waiting (at least
  512 KiB, at most 16 MiB of backlog), and audio only past 2 MiB of backlog or half a second of
  queueing delay. Between those bounds video is skipped **in proportion** to the measured
  queueing delay above a 150 ms allowance, and at least one frame every 500 ms still goes out so
  a receiver that fell behind sees the picture move.
* On UDP and multi-TCP every message produced is written; those paths have no skip rule of their
  own and rely on the socket buffers. A receiver that cannot keep up there loses messages rather
  than making the sender skip them.

`source: core/idn-open-protocol/src/sender/session/stages.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/link/media.rs`

### 4.2 Fragmentation rules, per carrier

| Carrier | Unit | Rule |
|---|---|---|
| inline | the message itself | written whole, in one `write_all` |
| multi-TCP | chunk of at most 16384 bytes | split into `ceil(len / 16378)` chunks, first flag on the first, last flag on the last, then one tick on each of the two connections |
| UDP | 15 data packets per group plus parity | always a multiple of 15 data packets, of nearly equal size: the first `len mod n` of the `n = 15 * groups` packets carry one extra byte |
| QUIC | one message per length prefix | never split; a message is atomic within the stream |

The 15-packet rule for UDP means a 259-byte message still becomes 15 data packets plus one
parity packet: the sender pads the split rather than sending a short group. That is the
observed reference behaviour and it is what the reassembler expects.
`source: core/idn-open-protocol/src/transport/udp.rs`

### 4.3 Reassembly, UDP

Sequence handling is the delicate part. The 16-bit wire sequence is extended to 64 bits against
a running `highest` value: the candidate is `(highest AND NOT 0xFFFF) OR seq`, and it is
adjusted by +65536 or -65536 when it falls more than 32768 behind or ahead of `highest`.

The first packet accepted defines the start: the reassembler sets its next expected sequence to
the start of that packet's group (`s - s mod 16`).

Then, per packet:

* more than **256** behind the next expected value, or more than **4096** ahead: the packet is
  held in a "jump" list rather than processed. Once **3** packets agree on a jump (all within
  **64** of each other) the stream is believed to have restarted or jumped: the message in
  progress is dropped, the group table is cleared, the new start becomes `first - first mod 16`,
  skipped groups are counted as lost, and the held packets are processed. One stale, duplicated
  or forged packet therefore costs nothing.
* otherwise, at or behind the next expected value: a late duplicate, discarded.
* otherwise inserted into its group at slot `seq mod 16`; slot 15 of each group is the parity
  slot.

Draining: if the next expected slot is missing, the reassembler tries single-loss recovery from
parity. If that fails, it waits, but only until either the group after next is already populated
by **8** slots of reordering (`highest >= (group + 1) * 16 + 8`) or the stream has advanced
**64** packets past the gap. Then the packet is declared lost and the message in progress is
dropped whole and counted.

A message is accumulated from the first-flagged packet until the last-flagged one. A first flag
while a message is in progress drops the older message. A message that grows past the configured
payload limit plus 4096 bytes is dropped.
`source: core/idn-open-protocol/src/transport/udp.rs`

### 4.4 Reassembly, multi-TCP

Chunks from both connections are merged by extended sequence (24-bit, extended with the same
plus-or-minus scheme around a running highest). At the start the reassembler does not assume the
first chunk it sees is the first chunk of a message: it waits until at least one first-flagged
chunk has arrived, drops everything numbered below the lowest such chunk, and starts there. This
matters because the two connections race and the second chunk of a message may win.

A repeated sequence number replaces the chunk already held. Bounds: 4096 pending chunks, or
`max_data_len + 1 MiB` of pending bytes, beyond which the stream cannot be trusted any more and
the caller is told to tear the session down. A message that grows past `max_data_len + 4096` is
also fatal.
`source: core/idn-open-protocol/src/transport/tcp.rs`

Both connections are read on their own threads, but each reassembled message is handed to the
session under one lock, so a message that finished on the other connection a moment later cannot
overtake it. Either connection ending ends both.
`source: core/idn-open-protocol/src/transport/receiver.rs`

### 4.5 Inline media

Written straight onto the control socket as whole frames. Only the frame header separates a
media frame from a control message; the reassembler is the frame reader described in
`control.md`, so a partially received frame simply means "not yet".
`source: core/idn-open-protocol/src/sender/session/stages.rs`
`source: core/idn-open-protocol/src/frame.rs`

### 4.6 A new session resets the streams

The receiver renews its UDP stream identifiers before each session and bumps a generation
counter. Every media loop checks that counter and, on a change, throws away its reassembler
together with any half-reassembled message, because the new session's sequence numbers start
again from the beginning and the old session's groups must not mix in. This is the reason a
receiver must not carry reassembly state across a control-session boundary.
`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/input/connect.rs`

## 5. Constants and literals

### 5.1 Message kinds and versions

| Item | Value |
|---|---|
| video kind | 7 |
| audio kind | 5 |
| media frame `version` | 0 (payload therefore never scrambled) |
| multicast frames | bit 15 of `type` cleared |

`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/sender/frames.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`

### 5.2 UDP

| Item | Value |
|---|---|
| packet header length | 7 |
| first flag | `0x01` |
| last flag | `0x02` |
| probe flag | `0x04` |
| probe sequence magic | `0x8000` |
| data packets per group | 15 |
| group period (data + parity) | 16 |
| largest datagram accepted | 1500 |
| data packet size used | 1445 |
| largest parity packet | 1456 (7 + 1445 + 4) |
| loss horizon | 64 packets |
| reorder tolerance past a group | 8 |
| maximum ahead | 4096 |
| maximum behind | 256 |
| jump confirmation count | 3 |
| jump spread | 64 |
| message size slack | limit + 4096 |

`source: core/idn-open-protocol/src/transport/udp.rs`

### 5.3 Multi-TCP

| Item | Value |
|---|---|
| chunk header length | 6 |
| maximum chunk | 16384 |
| maximum data per chunk | 16378 |
| sequence modulus | 2^24 |
| tick chunk | `06 00 00 00 00 04` |
| pending chunk cap | 4096 chunks |
| pending byte cap | `max_data_len + 1 MiB` |
| message size slack | limit + 4096 |
| pairs served per media type | 4 |
| sender connect budget | 5 s |
| receiver call-back budget | 3 s |

`source: core/idn-open-protocol/src/transport/tcp.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`

### 5.4 Ports

| Stream | Port |
|---|---|
| multicast proxy video (`vmclq`) | 29250 |
| multicast full video (`vmchq`) | 29251 |
| multicast audio (`amc`) | 29252 |
| multicast IEM audio | 29253 |
| media range, one port per connection | 29300 to 29499 inclusive |

The media range is tried from a rotating start point so two programs on one machine do not
collide, and falls back to an ephemeral port when the range is exhausted or disabled. The whole
block 29200 to 29499 is deliberately outside the ranges used by the reference protocol, by
AES67/Dante, and by the operating systems' ephemeral ranges.
`source: core/idn-common/src/ports.rs`

### 5.5 Socket options and buffers

| Where | Option | Value |
|---|---|---|
| UDP media socket (receiver) | receive buffer | 8 MiB |
| UDP media socket (sender) | send buffer | 8 MiB |
| UDP probe socket (sender) | read timeout | 300 ms |
| multicast socket (receiver) | `SO_REUSEADDR`, `SO_REUSEPORT` (Unix) | on |
| multicast socket (receiver) | `IP_MULTICAST_ALL` (Linux) | off |
| multicast socket (sender) | `IP_MULTICAST_TTL` | 1 |
| media loops (receiver) | read timeout | 100 ms |
| multi-TCP connections | `TCP_NODELAY`, keepalive 3 s idle | on |
| multi-TCP connections | write timeout | 5 s |
| multi-TCP reader | buffered reader | 256 KiB |
| QUIC endpoint (link) | send and receive buffers | 8 MiB each |
| QUIC (link) | unacknowledged send window | 2 MiB |
| QUIC (link) | keepalive / idle timeout | 1 s / 6 s |
| QUIC (link) | handshake / control-stream budget | 10 s / 5 s |
| QUIC (link) | concurrent handshakes | 64 |
| control connection (receiver side) | read buffer | 1 MiB |
| frame reader (default) | `max_hdr_len` 4096, `max_data_len` 64 MiB | |

`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/mod.rs`
`source: core/idn-open-protocol/src/link.rs`
`source: core/idn-open-protocol/src/frame.rs`

### 5.6 Batching

On Linux the sender pushes up to 64 datagrams per `sendmmsg` call, which turns a 1 MB video
message of roughly 800 packets into about 13 system calls. Elsewhere it sends one datagram per
call. A failed datagram is counted and skipped rather than aborting the batch; the first error
is returned after the rest were attempted.
`source: core/idn-open-protocol/src/transport/mod.rs`

## 6. Failure modes and recovery

| Symptom | Cause | Required behaviour |
|---|---|---|
| One lost UDP data packet in a group | ordinary loss | recover from parity, count it, deliver the message intact |
| Two or more lost in one group | burst loss | drop the whole message, count it, continue with the next |
| A packet far behind (sender restarted) | restart, or a duplicate | hold it until 3 packets agree, then resynchronise |
| A single forged packet far ahead | hostile or corrupt | ignore it; one packet never resets the stream |
| Datagram longer than 1500 | wrong MTU, or not our stream | drop silently |
| Packet with a foreign `id` | another stream on the same socket | drop silently |
| Probe datagram arriving at a media socket | a sender testing the path | answer with the XOR reply and do not treat it as media |
| A message whose last packet never arrives | loss | drop when the loss horizon passes, count one dropped message |
| Chunk with `chunk_len < 6` | corrupt stream | fatal: close the connection, the stream cannot be resynchronised |
| Sequence gap that never fills | loss | fatal at the pending bounds: close rather than buffer forever |
| Either multi-TCP connection closes | peer gone, or the pair is done | end both, end the session |
| Peer stops reading a TCP media connection | slow receiver | 5 s write timeout, then end the session; do not keep writing |
| UDP send errors | `ENOBUFS`, brief route loss | lose packets, keep the session; end it only after 2 s of continuous failure |
| QUIC frame misses its deadline | path slower than the frame period | reset that stream, count it as abandoned, keep the connection |
| QUIC per-frame stream delivers late | reordering across streams | drop it, count it as late |
| New control session starts | receiver renewed its stream ids | discard reassembly state entirely |

`source: core/idn-open-protocol/src/transport/udp.rs`
`source: core/idn-open-protocol/src/transport/tcp.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/sender/session/stages.rs`
`source: core/idn-open-protocol/src/link/conn.rs`

### 6.1 What happens to a partially received frame

This is worth stating precisely because the answer differs per carrier:

* **Inline / any stream of frames.** A partial frame is not an error. The reader buffers and
  returns "nothing yet" until `12 + hdr_len + data_len` bytes are present. A header that
  declares a length beyond the configured limit is a *fatal* error and the connection must be
  closed, because the reader cannot know how many bytes to skip to find the next frame. EOF
  before the body is complete is also an error.
  `source: core/idn-open-protocol/src/frame.rs`
* **UDP.** A datagram cannot be partial. A reassembled message that is shorter than its own
  frame header claims is rejected as a bad message and the whole message is dropped; a
  reassembled buffer longer than the header says is likewise rejected.
  `source: core/idn-open-protocol/src/transport/udp.rs`
* **Multi-TCP.** A chunk can be partial in the socket, and the chunk reader is written to resume
  across read timeouts without losing the bytes already read. A chunk that is truncated by EOF
  is fatal. A reassembled message whose frame header disagrees with its length is rejected as a
  whole.
  `source: core/idn-open-protocol/src/transport/tcp.rs`
* **QUIC.** Streams are reliable and ordered, so a partial message only means the stream has not
  finished. A reset stream is abandoned; a message whose declared length disagrees with its
  frame header is reported as a bad message.
  `source: core/idn-open-protocol/src/link/conn.rs`

## 7. Open questions

1. **The 1445-byte data packet size and the 15+1 group.** Both are asserted as observed
   reference behaviour, but no capture is included. If the reference uses a different group
   size, `seq / 16` group identification and the parity layout both break. A capture of a few
   hundred UDP packets from a reference sender settles it: look at the distance between
   sequence-number gaps and at packet sizes.
2. **Whether the parity packet's body really includes the data packets' headers.** It does here
   and the repository's tests check byte-for-byte that the XOR body's first seven bytes equal
   the XOR of the headers. A reference implementation that XORed only the data parts would put
   different bytes at those offsets; that is directly visible in a capture.
3. **Whether the 15-packet padding is required or merely observed.** A reference sender might
   send fewer data packets for a short message. A receiver must handle any packet count between
   first and last flags either way, so this is a sender-side risk only.
4. **The exact multi-TCP handshake.** The dial-then-dial-back pairing is what this
   implementation does, with the sender's local port reused as the listener's port. Whether a
   reference implementation dials twice from the sender, or accepts the call-back on a
   different port, is unconfirmed. A capture of one multi-TCP media type shows it at once: count
   the TCP handshakes and note which side initiates each.
5. **The tick chunk's purpose and required cadence.** One tick per media message on each
   connection is what this implementation emits; a reference peer might use it as a heartbeat
   with its own period, or require it before the first chunk.
6. **Stream priority numbering on the QUIC carrier.** The values are 0, 1, 2, 10 and an
   increasing per-frame counter. Whether the underlying QUIC API treats a larger number as more
   urgent is stated only by the intent in the code, not by a test that measures scheduling.
7. **IPv4 only.** The media carriers are IPv4: multicast groups are chosen from `239.255.0.0/16`
   and the socket code is IPv4 throughout. Whether IPv6 media is in scope is not stated.
8. **Encrypted multicast.** The `x_idn_mc="1"` marker means each datagram is sealed and a
   receiver hands unopened messages on as a different internal kind. The sealing format itself
   lives in a file outside the set read for this document, so it is not specified here.
9. **Ring buffers.** The only shared-memory ring in the read sources is an audio ring between a
   desk and a network-audio device on the same machine: a 4096-byte header page, 65536 samples
   per channel (about 1.4 s at 48 kHz), up to 512 channels each way, samples stored as
   left-justified `i32`. That is a local inter-process structure, not a wire format, and no
   ring buffer of that kind exists on the network path; the network path uses the socket
   buffers listed in 5.5.
   `source: core/idn-common/src/netrings.rs`

## 8. Verification plan

### 8.1 UDP unicast, end to end

1. Force the session onto UDP unicast (offer only `video_unicast_port_v2` and
   `audio_unicast_port_v2`, no TCP and no QUIC port).
2. Capture on the receiver: `tcpdump -i any -s0 -w udp.pcap 'udp and host <sender>'`.
3. Verify the probe: two 7-byte datagrams `00 80 04 <id little-endian>` from a throwaway port,
   followed by a 7-byte reply that is those bytes XOR the first seven key-table bytes
   (`4e 44 49 ae 2c 20 a9`). Then media from a *different* source port. **This confirms 3.8
   and the two-socket design.**
4. For one message, list the packet lengths and sequence numbers. Expect groups of 16 with
   lengths within one byte of each other, a parity packet 11 bytes longer than the largest data
   packet, and `seq mod 16 == 15` for every parity packet. **This confirms 3.7.**
5. XOR the parity body with the 15 data packets and check the residue is zero apart from the
   four trailing sum bytes. **This confirms the parity layout including the header-inclusive
   XOR.**
6. Drop one data packet and confirm the receiver still delivers the frame, then drop two in one
   group and confirm exactly one frame is lost and the next frame is unaffected.

### 8.2 Sequence resynchronisation

1. Restart the source while the receiver keeps its socket open.
2. Confirm the new session's identifiers differ (the receiver renews them, so the old `id`'s
   packets must be ignored) and that the first frame after the restart is delivered rather than
   dropped by the jump logic. **This confirms 4.6 and the jump rule.**
3. Inject a single datagram with a sequence number 10000 ahead and confirm the stream is not
   disturbed, then inject three datagrams that agree on a jump and confirm the stream follows
   them. **This confirms the "3 packets must agree" rule.**

### 8.3 Multi-TCP

1. Force multi-TCP by offering both a TCP and a UDP port and no QUIC port.
2. Capture both flows (`tcp port <receiver port> or tcp port <sender local port>`).
3. Confirm two connections between the same pair, in opposite directions, and that the first
   bytes after the handshake from the receiver are `06 00 00 00 00 04`. **This confirms 2.3 and
   the tick.**
4. For one media message, confirm the chunks alternate between the two connections and that a
   tick follows the message on **both**. **This confirms the striping rule.**
5. Confirm the 3-byte sequence continues across messages rather than restarting. **This
   confirms the shared counter.**

### 8.4 Header decode

1. Take one video frame from any carrier, descramble the extension header with scheme B
   (version 0, seed `hdr_len + data_len`), and decode the 56-byte table.
2. Confirm the fourcc matches the payload's codec, `width * height` matches the picture, and the
   `timecode` field advances by one frame period per frame. **This confirms 3.2 and the fact that
   the payload is plaintext for version 0.**
3. Do the same for one audio frame; then decode its `fowt` payload and confirm the sample count,
   channel count and that silent channels contribute no bytes. **This confirms 3.3 and 3.4.**

### 8.5 Multicast

1. Start a source with a receiver that joins the multicast streams.
2. Capture `udp port 29250 or udp port 29251 or udp port 29252` and confirm: destination is in
   `239.255.0.0/16`, TTL is 1, no `x_idn_mc` streams are readable as plaintext, and the payload
   is a complete frame with bit 15 of `type` **clear**. **This confirms 3.9 and the "never
   scrambled" rule.**
3. Confirm the announced `id` matches the packet header's `id` for each stream.

### 8.6 Interoperability

1. Send a stream to a reference receiver on each carrier in turn and confirm it accepts the
   probe reply (or not), the group structure, and the tick cadence.
2. Receive from a reference sender and confirm that at least one frame in ten survives a 1%
   packet loss with FEC alone.

## 9. Sources

* `core/idn-open-protocol/src/frame.rs`
* `core/idn-open-protocol/src/media.rs`
* `core/idn-open-protocol/src/control.rs`
* `core/idn-open-protocol/src/transport/mod.rs`
* `core/idn-open-protocol/src/transport/udp.rs`
* `core/idn-open-protocol/src/transport/tcp.rs`
* `core/idn-open-protocol/src/transport/receiver.rs`
* `core/idn-open-protocol/src/sender/session/paths.rs`
* `core/idn-open-protocol/src/sender/session/stages.rs`
* `core/idn-open-protocol/src/sender/frames.rs`
* `core/idn-open-protocol/src/input/connect.rs`
* `core/idn-open-protocol/src/link.rs`
* `core/idn-open-protocol/src/link/conn.rs`
* `core/idn-open-protocol/src/link/media.rs`
* `core/idn-open-protocol/src/discovery/ifaces.rs`
* `core/idn-common/src/ports.rs`
* `core/idn-common/src/netrings.rs`
* `core/idn-common/src/net.rs`
