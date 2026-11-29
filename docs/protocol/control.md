# The Control Channel

Document status: extracted from source, not from a packet capture. Byte layouts and message
strings below were read out of the named files. Where the source leaves a question open, it is
listed in section 7 rather than answered by inference.

## 1. Purpose and scope

Every session between a receiver and a source starts on a TCP connection to the source's
announced port (the SRV record of `_ndi._tcp.local`, see `discovery.md`). That connection
carries:

* a two-way text conversation that exchanges protocol versions, identities, which media the
  receiver wants, and tally state;
* per-frame metadata in both directions;
* optionally the media itself, when no other transport was negotiated.

This document specifies the byte-level framing of every message on that connection, the exact
XML documents exchanged, the order in which they are exchanged, the timers that govern
liveness, and the teardown. The media paths (multi-TCP, UDP unicast, multicast, QUIC) are in
`transport.md`; the scrambling of media frames is specified here because it is a property of
the frame, not of the carrier.

`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/sender/session.rs`
`source: core/idn-open-protocol/src/input/connect.rs`

## 2. Roles and topology

### 2.1 Who connects to whom

The **source is the TCP listener**. Its port is whatever the announcement said; nothing in the
protocol fixes a number for it. The **receiver is the TCP client**. One connection carries one
session; a receiver that wants a second stream opens a second connection.

`source: core/idn-open-protocol/src/input/connect.rs`
`source: core/idn-open-protocol/src/sender.rs`

The port 5960 seen in `discovery.md` is the *listing* service, not the session port. The session
port is per source and typically just above it (a receiver's SRV record might say 5961).

`source: core/idn-open-protocol/src/discovery/mod.rs`

### 2.2 Session limits on the sender

| Limit | Value |
|---|---|
| concurrent receiver sessions | 64 |
| sessions from one address | 16 |
| time allowed to send the first message | 10 s |

Beyond the limits the connection is refused. A receiver that offered the extension hint is told
why with `<x_idn_refused reason="..."/>`; a receiver that did not is simply closed, so that a
plain receiver is never sent an element it does not understand.
`source: core/idn-open-protocol/src/sender.rs`
`source: core/idn-open-protocol/src/sender/receivers.rs`

### 2.3 Two ways to carry a session

The same byte stream can be carried two ways:

* **plain TCP** to the source's port, optionally wrapped in TLS by the security extension;
* **the link**: a QUIC connection to the *same port number* on UDP, in which one bidirectional
  stream is bridged to a loopback TCP socket and the session code runs on a `TcpStream`
  exactly as it does over the network.

Because of that bridge, the framing in this document is identical in both cases. The receiver
prefers the link: it starts the QUIC attempt first and only tries TCP after a 250 ms head
start, taking whichever completes first.
`source: core/idn-open-protocol/src/link.rs`
`source: core/idn-open-protocol/src/link/conn.rs`
`source: core/idn-open-protocol/src/input/connect.rs`

## 3. Wire format

### 3.1 The frame header

Every message on the connection is one frame. All fields are **little-endian**.

| Offset | Size | Type | Field | Meaning |
|---|---|---|---|---|
| 0 | 2 | u16 LE | `type` | low 15 bits: message kind; bit 15: the body is scrambled |
| 2 | 2 | u16 LE | `version` | framing version, `2` for text messages, `0` for media messages |
| 4 | 4 | u32 LE | `hdr_len` | length of the extension header that follows the fixed header |
| 8 | 4 | u32 LE | `data_len` | length of the payload that follows the extension header |
| 12 | `hdr_len` | bytes | extension header | kind-specific; may be scrambled |
| 12 + `hdr_len` | `data_len` | bytes | payload | kind-specific; may be scrambled |

The last byte of the frame is therefore at offset `12 + hdr_len + data_len - 1`. There is no
trailing checksum, no padding and no alignment requirement.
`source: core/idn-open-protocol/src/frame.rs`

### 3.2 Message kinds

| Value of `type & 0x7FFF` | Name | Direction | Payload |
|---|---|---|---|
| 1 | control | both | one XML element, NUL-terminated |
| 3 | metadata | both | one XML element, NUL-terminated; also used for out-of-band text such as the tally echo |
| 5 | audio | source to receiver | one audio block |
| 7 | video | source to receiver | one compressed picture, or one interlace field |

Gaps in the numbering (2, 4, 6) exist because the numbering follows the reference protocol's
message types, where 2/4/6 are other payload kinds. This implementation never sends or accepts
them.
`source: core/idn-open-protocol/src/frame.rs`

Bit 15 (`0x8000`) of `type` means "the body is scrambled"; see 3.4. A frame is never partially
scrambled: either the bit is set and the whole body went through the scheme, or it is clear and
the body is plaintext.

### 3.3 Text payloads

For kinds 1 and 3 the payload is UTF-8 XML followed by a single `0x00` byte, and `data_len`
includes that byte. A reader must:

* take everything up to the **first** `0x00` in the payload and ignore the rest;
* require that NUL to exist (a text payload without it is a message error);
* require the bytes before it to be valid UTF-8.

`source: core/idn-open-protocol/src/frame.rs`

The XML is a single element. The parser reads a root element's name and attributes, resolves
the five predefined entities and numeric character references, and refuses DTDs and external
entities entirely. It does not need to parse children to handle any control message in this
document, but child elements do occur (a multicast announcement, a device advertisement) and
must be parseable.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/xml.rs`

Serialisation rule for anything this implementation writes: no whitespace anywhere, attributes
in insertion order, escapes limited to `&` `&amp;`, `<` `&lt;`, `>` `&gt;`, `"` `&quot;` (and a
NUL character is dropped), and an element with neither children nor text written as `<x/>`.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/xml.rs`

### 3.4 Body scrambling

Two keyless schemes are defined. Which one applies is a function of kind and version; whether
the *payload* is scrambled at all is a function of version alone.

Scheme selection for the extension header:

| `version` | kind 1 or 2 | kind 3 | kinds 4 to 7 |
|---|---|---|---|
| 0 | A | A | B |
| 1 | A | B | B |
| 2 | A | B | B |
| any other value | A | A | A |

Stated as the rule the code implements: if the version is 1 or 2 and the kind is greater than
2, use scheme B; else if the version is 0 and the kind is greater than 3, use scheme B;
otherwise scheme A. The payload is scrambled **only when `version == 2`**.

Consequences for the frames this implementation actually sends:

| Frame | version | Scheme on extension header | Payload scrambled |
|---|---|---|---|
| control (kind 1) | 2 | A | yes |
| metadata (kind 3) | 2 | B | yes |
| video (kind 7) | 0 | B | no |
| audio (kind 5) | 0 | B | no |

`source: core/idn-open-protocol/src/scramble.rs`
`source: core/idn-open-protocol/src/frame.rs`

Both schemes share one seed, computed from the two lengths of the frame:

`S = (hdr_len + data_len) mod 2^32`

**Scheme A** (a 128-bit state generator with plaintext feedback):

1. Expand `S` to 64 bits: `d = (S << 32) | S`.
2. Initialise two 64-bit words: `s0 = d XOR 0xB711674BD24F4B24`, `s1 = d XOR 0xB080D84F1FE3BF44`.
3. Process the buffer in 8-byte little-endian words, the last one zero-padded:
   1. `x = s0 XOR (s0 << 23)`
   2. `t = x XOR s1 XOR (x >> 17) XOR (s1 >> 26)`
   3. `key = t + s1` (wrapping)
   4. for a scrambler: `cipher = plain XOR key`, then `s0 = s1`, `s1 = t XOR plain`
   5. for a descrambler: `plain = cipher XOR key`, then `s0 = s1`, `s1 = t XOR plain`
4. A frame's extension header is processed first and the payload continues in the **same**
   state, aligned to the start of each buffer.

The consequence the source calls out explicitly: if the extension header's length is not a
multiple of 8 and a scrambled payload follows, a descrambler recovers the header correctly but
its state then differs from the scrambler's, and the payload comes out wrong. Senders must
therefore never emit a scheme-A frame whose extension header is not a multiple of 8 when the
payload is scrambled. The divergence does not occur when the partial word is the last word of
the whole frame.
`source: core/idn-open-protocol/src/scramble.rs`

**Scheme B** (a table XOR followed by a multiply-add-xor chain):

1. XOR the buffer with the key table, byte `i` with `K[i]`, for the first `min(len, 128)` bytes.
2. For each complete 8-byte little-endian word `p`, in order:
   1. `c = (p * G + C1) XOR mask(s, len)` (all arithmetic wrapping, 64-bit)
   2. write `c` back little-endian
   3. `s = c AND 0xFFFFFFFF`
   with the initial `s = S`, `len` the buffer's length in bytes,
   `G = 0x9E3779B97F4A7C15`, `C1 = 0xC42BD7DEE6270F1B`,
   `mask(s, len) = ((s * G) * len) + C1`.
3. Descrambling is the exact inverse: `p = ((c XOR mask(s, len)) - C1) * G_INV` with
   `G_INV = 0xF1DE83E19937733D`, which satisfies `G * G_INV = 1` modulo 2^64; then XOR the
   table back at the end.
4. The extension header and the payload are scrambled **independently**, each starting from
   the same seed, and each with its own `len` in the mask.
5. Only complete 8-byte words go through step 2. A trailing remainder shorter than 8 bytes is
   left with the table XOR of step 1 and nothing else; a remainder beyond byte 128 is not
   transformed at all.

`source: core/idn-open-protocol/src/scramble.rs`

**The key table.** 128 bytes, of which only the first 125 are reachable because the discovery
server's obfuscation indexes it modulo 125:

| First byte of row | Bytes `n` to `n+7` | Bytes `n+8` to `n+15` |
|---|---|---|
| 0 | `4e 44 49 ae 2c 20 a9 32` | `30 31 37 20 4e 65 77 54` |
| 16 | `65 6b 2c 20 50 72 6f 70` | `72 69 65 74 79 20 61 6e` |
| 32 | `64 20 43 6f 6e 66 69 64` | `65 6e 74 69 61 6c 2e 20` |
| 48 | `59 6f 75 20 61 72 65 20` | `69 6e 20 76 69 6f 6c 61` |
| 64 | `74 69 6f 6e 20 6f 66 20` | `74 68 65 20 4e 44 49 ae` |
| 80 | `20 53 44 4b 20 6c 69 63` | `65 6e 73 65 20 61 74 20` |
| 96 | `68 74 74 70 3a 2f 2f 6e` | `65 77 2e 74 6b 2f 6e 64` |
| 112 | `69 73 64 6b 5f 6c 69 63` | `65 6e 73 65 2f 00 00 00` |

`source: core/idn-open-protocol/src/scramble.rs`

The table's SHA-256 is
`475ae3fe48ba9e0f9fd99f22e673768d9b8321eb88922318310fdc4f50e8c284`, which is checked by a
test in the repository and is a cheap way to confirm you transcribed it correctly.
`source: core/idn-open-protocol/src/scramble.rs`

### 3.5 Known-good frames

Three complete frames, with their expected wire bytes in hex. They are checked by the
repository's own tests and cover both schemes, both directions of the version rule, and the
"no timecode" marker.
`source: core/idn-open-protocol/src/frame.rs`

| # | Kind / version | Timecode | XML | Wire bytes |
|---|---|---|---|---|
| 1 | 1 / 2 (scheme A, payload scrambled) | 0 | `<ndi_identify name="SND (LAB)"/>` | `018002000800000021000000ed065d6b17747967b2693e7dcbe61489f6c57f392a050cef3bd026c10fee40916aea819fd891bdf4db` |
| 2 | 3 / 2 (scheme B, payload scrambled) | `0x7FFFFFFFFFFFFFFF` | `<lab_reply/>` | `03800200080000000d000000434c30423b98b22ef5f968f3ff1814725c48181e4e` |
| 3 | 3 / 2 (scheme B, payload scrambled) | 0 | `<lab_meta n="90">hello</lab_meta>` | `0380020008000000220000002a9b22e8368f04df4aac5ea6c8834abfbff39c2194aeb62b43005604da24431e68709aee3639c0705a20` |

Reading vector 1: the first two bytes `01 80` are `type = 0x8001`, i.e. kind 1 with the
scrambled bit. Bytes `02 00` are `version = 2`. Bytes `08 00 00 00` are `hdr_len = 8`. Bytes
`21 00 00 00` are `data_len = 33`, which is the 32-byte XML plus the NUL.

### 3.6 The extension header of a text frame

For kinds 1 and 3 as this implementation sends them, the extension header is exactly 8 bytes:
an `i64` little-endian timecode in 100 ns units. The value `0x7FFFFFFFFFFFFFFF`
(`i64::MAX`) means "no timecode, synthesise one"; senders write 0 for control and metadata
messages.
`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/sender.rs`

### 3.7 The XML documents

All of these are kind 1 unless stated otherwise. Attribute order is not significant on receipt.

**Version advertisement, sent by both sides immediately:**

`<ndi_version text="3" video="7" audio="5" sdk="6.3.2.0" platform="OPENSRC"/>`

`text`, `video` and `audio` are the message-kind numbers the author of this element wants the
peer to send: 3 for metadata, 7 for video, 5 for audio. A source that receives `video="0"` sends
no video, which is why the "no media" form of the streams element exists. `sdk` is a dotted quad
whose feature level gates codec choices (HEVC needs at least 4.2.0.0). `platform` is
informational. Extensions append `x_idn_ext="token token ..."` to this element.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/sender/session.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

**Identity, one from each side:**

`<ndi_identify name="HOST (source or receiver name)"/>`

The name is treated as an identity for policy decisions (a receiver that encrypted before must
not be served in clear text now), even though names are not cryptographically unique.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

**Stream quality request (receiver to source):**

`<ndi_video quality="high" quality_timestamp="0"/>`

`quality` is `high` (full-resolution stream) or `low` (proxy). `quality_timestamp` is always
written as `0` by this implementation; its intended unit is not stated in the source. A keyframe
request is the same element with `request_keyframe="true"` and no `quality` attribute; a source
that only passes through pre-encoded video counts such requests but cannot honour them.
`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

**Which media to send (receiver to source):**

`<ndi_enabled_streams video="true" audio="true" text="true"/>`

plus, when applicable, these attributes:

| Attribute | Type | Meaning |
|---|---|---|
| `shq_skip_block` | `true` | ask for the current picture format (see the note below) |
| `shq_short_dc` | `true` | announce the short DC coefficient variant |
| `video_multicast_v2` | `true` | take video from the announced multicast group |
| `audio_multicast_v2` | `true` | take audio from the announced multicast group |
| `video_unicast_port_v2` | u16 | the UDP port this receiver bound for video |
| `video_unicast_id_v2` | u32 | the stream identifier this receiver will accept for video |
| `audio_unicast_port_v2` | u16 | as above for audio |
| `audio_unicast_id_v2` | u32 | as above for audio |
| `video_tcp_port_v1` | u16 | the TCP port this receiver listens on for video chunks |
| `audio_tcp_port_v1` | u16 | as above for audio |
| `video_quic_port_v1`, `video_quic_id_v1` | u16, u32 | QUIC media for video |
| `audio_quic_port_v1`, `audio_quic_id_v1` | u16, u32 | QUIC media for audio |
| `x_idn_*` | text | extension requests, e.g. `x_idn_audio="f32"` |

With no transport attributes the media comes inline on this same TCP connection, which is
exactly what the helper that produces this element without transport attributes does.
`source: core/idn-open-protocol/src/control.rs`

**Tally, receiver to source:**

`<ndi_tally on_program="false" on_preview="false"/>`

The two values are `true` or `false`, lowercase.
`source: core/idn-open-protocol/src/control.rs`

**Tally echo, source to every receiver (kind 3):**

`<ndi_tally_echo on_program="true" on_preview="false"/>`

The value is the logical OR of every connected receiver's tally. It is pushed to all receivers
when it changes, a receiver that has never set a tally included, and sent to a newly connected
receiver right after its `ndi_identify` is handled if it is not all-false. It is not a per
receiver echo.
`source: core/idn-open-protocol/src/sender.rs`
`source: core/idn-open-protocol/src/sender/receivers.rs`

**Capabilities (source to receiver):**

`<ndi_capabilities q_change_slow="true"/>` (kind 3) and, when configured, an element with one
attribute per capability in which the text `%IP%` is replaced by the address the receiver
reached the source on.

`source: core/idn-open-protocol/src/sender/session/reader.rs`

**Multicast announcement (source to receiver):**

`<ndi_multicast_v2><stream type="vmclq" address="239.255.x.y:29250" id="N"/><stream type="vmchq" address="239.255.a.b:29251" id="N"/><stream type="amc" address="239.255.c.d:29252" id="N"/></ndi_multicast_v2>`

`type` is `vmclq` (proxy video), `vmchq` (full video) or `amc` (audio). `address` is a literal
`ip:port`. `id` is a decimal `u32`. The optional attribute `x_idn_mc="1"` marks the streams as
encrypted. The receiver joins the groups for the streams it wants and then selects them
through the multicast attributes on its `ndi_enabled_streams`.
`source: core/idn-open-protocol/src/sender/session/paths.rs`
`source: core/idn-open-protocol/src/transport/receiver.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

**Routing redirect (source to receiver, kind 3):**

`<ndi_routing ip="1.2.3.4:5961" name="OTHER (source)"/>`

A routing source carries no media; it names another source's socket address. The receiver must
stop the streams on the routing connection (it sends an all-false `ndi_enabled_streams` back)
and open a new session to the named address. Only the session's own source may redirect it,
and only a source that was selected as a router may be redirected away from.
`source: core/idn-open-protocol/src/input/messages.rs`

**Refusal (source to receiver):**

`<x_idn_refused reason="too many connections"/>`

Sent only to a receiver whose first message contained `x_idn_ext`, then the socket is shut.
`source: core/idn-open-protocol/src/sender/receivers.rs`

**Clock ping (either side):**

`<x_idn_ping .../>` answered with the matching pong, both as kind 1. Only used when the
`stats/1` extension is active.
`source: core/idn-open-protocol/src/sender/session/reader.rs`

### 3.8 Media frames on this connection

When the receiver's `ndi_enabled_streams` selected no other transport, kinds 5 and 7 travel on
the same connection, interleaved with the text messages by the frame header alone. Their
extension headers are described in `transport.md`; their scrambling follows 3.4 with
`version = 0`, which means scheme B over the extension header and a plaintext payload.
`source: core/idn-open-protocol/src/sender/frames.rs`
`source: core/idn-open-protocol/src/frame.rs`

## 4. Behaviour and state machine

### 4.1 States

```
receiver                                    source
  IDLE
   | connect (TCP, 5 s budget)
   v
  SENT_VERSION  --- <ndi_version/> --------> ACCEPTED (sent its own <ndi_version/> first)
   |                                          |
   | send <ndi_identify/>, <ndi_video/>,      | waits up to 10 s for any frame
   |      <ndi_enabled_streams/>,             |
   |      <ndi_tally/>                        |
   v                                          v
  NEGOTIATED   <-------------------------- <ndi_identify/>, optional <ndi_capabilities/>,
   |                                          <ndi_tally_echo/> if non-zero
   | (media starts once the source has parsed ndi_enabled_streams)
   v
  STREAMING  <=====  kind 5 / 7 frames or an out-of-band transport  =====>
   |  either side: close, EOF, keepalive failure, or an extension's notice
   v
  CLOSED  --> receiver reconnects with backoff, re-resolves the name
```

`source: core/idn-open-protocol/src/input/connect.rs`
`source: core/idn-open-protocol/src/sender/session.rs`

### 4.2 The receiver's opening sequence, in order

1. Connect TCP to the announced address and port within 5 seconds.
2. Set `TCP_NODELAY`, enable TCP keepalive (idle 3 s, interval 1 s, 3 probes) and a 5 s write
   timeout.
3. Send kind 1 with `<ndi_version .../>`, extension tokens appended.
4. Send, in this order, kind 1 with `<ndi_identify name="..."/>`, then kind 1 with
   `<ndi_video quality="..."/>`, then kind 1 with `<ndi_enabled_streams .../>`, then kind 1
   with `<ndi_tally .../>`.
5. Read frames forever with the control-side limits.

Every text frame the receiver sends uses timecode 0 and version 2.
`source: core/idn-open-protocol/src/input/connect.rs`
`source: core/idn-open-protocol/src/sender/receivers.rs`

### 4.3 The source's opening sequence, in order

1. Accept, set `TCP_NODELAY`, enable keepalive (idle 3 s) and a 5 s write timeout.
2. Immediately write kind 1 with its own `<ndi_version .../>` - before reading anything.
3. Wait for the receiver's first frame; a peer that sends nothing for 10 seconds is dropped.
4. On `<ndi_identify>`: reply with its own `<ndi_identify name="SOURCE"/>`; optionally send
   `<ndi_capabilities q_change_slow="true"/>` as kind 3 and a capabilities element as kind 1;
   then send the tally echo if the combined tally is not all-false.
5. On `<ndi_version>`: negotiate the extension list, and if the `color` extension is mutually
   active, send its colour description back as kind 1.
6. On `<ndi_enabled_streams>`: build the media path (inline, multi-TCP, UDP unicast, multicast
   or QUIC) and mark the session active.

`source: core/idn-open-protocol/src/sender/session.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

Both sides therefore send `ndi_version` without waiting for the other. A receiver must not wait
for the source's version before sending its own, and a source must not wait for the receiver's
before sending its own; doing so deadlocks against this implementation.

### 4.4 What ends a session

| Trigger | Observable effect |
|---|---|
| Receiver closes the TCP connection | source's reader sees EOF, session ends, its tally stops counting |
| Source closes | receiver sees EOF at a frame boundary and treats it as a clean end, then reconnects |
| Silence with a dead peer | TCP keepalive gives up: about 6 s after the last traffic on the receiver side, about 13 s on the source side |
| Write to a peer that stopped reading | 5 s write timeout, then the connection is shut, never written on after a partial write |
| Receiver's control frame over the limit | the session ends (see 5.3) |
| Source refuses the session | `<x_idn_refused/>` then close |
| Receiver moves to the QUIC link | a new session starts on the link's control stream, and the old TCP session is retired about 1 s later |

`source: core/idn-open-protocol/src/input/connect.rs`
`source: core/idn-open-protocol/src/sender/session.rs`
`source: core/idn-open-protocol/src/sender/receivers.rs`
`source: core/idn-open-protocol/src/transport/mod.rs`

An important asymmetry: a receiver that loses its source must reconnect **by name**, not by
remembered address, because a source that restarted may have a different port. The receiver
keeps a backoff and re-runs discovery.

### 4.5 Keepalive

There is no application-level heartbeat in the base protocol. Liveness is TCP keepalive only,
tuned per side as above. The `stats/1` extension adds a ping/pong pair of control messages for
round-trip measurement, and the link (QUIC) uses transport-level keepalive at 1 s with a 6 s
idle timeout instead.
`source: core/idn-open-protocol/src/transport/mod.rs`
`source: core/idn-open-protocol/src/link.rs`

### 4.6 Extension negotiation

`x_idn_ext` is a space-separated list of `name/version` tokens attached to `ndi_version`. A
connector activates an extension only when both lists contain the name; the version used is
the highest the two share. Unknown names and malformed tokens are ignored. Every extension
message must be ignored unless its name is active, so a stray `<x_idn_ping/>` in a session
without `stats/1` must have no effect.
`source: core/idn-open-protocol/src/ext.rs`
`source: core/idn-open-protocol/src/sender/session/reader.rs`

## 5. Constants and literals

### 5.1 Frame constants

| Item | Value |
|---|---|
| fixed header length | 12 |
| scrambled bit | `0x8000` in `type` |
| kind: control | 1 |
| kind: metadata | 3 |
| kind: audio | 5 |
| kind: video | 7 |
| version: text frames | 2 |
| version: media frames | 0 |
| "synthesise a timecode" marker | `0x7FFFFFFFFFFFFFFF` (`i64::MAX`) |
| timecode unit | 100 ns |

`source: core/idn-open-protocol/src/frame.rs`

### 5.2 Scrambling constants

| Item | Value |
|---|---|
| scheme A init 0 | `0xB711674BD24F4B24` |
| scheme A init 1 | `0xB080D84F1FE3BF44` |
| scheme B multiplier `G` | `0x9E3779B97F4A7C15` |
| scheme B inverse `G_INV` | `0xF1DE83E19937733D` |
| scheme B constant `C1` | `0xC42BD7DEE6270F1B` |
| scheme B table | 128 bytes, first 125 reachable (3.4) |
| seed | `(hdr_len + data_len) mod 2^32` |

`source: core/idn-open-protocol/src/scramble.rs`

### 5.3 Size limits

| Limit | Value | Applies to |
|---|---|---|
| `max_hdr_len` (default) | 4096 | any frame read |
| `max_data_len` (default) | `64 << 20` = 67108864 | any frame read |
| `max_hdr_len` (control side) | 64 | what a source accepts from a receiver |
| `max_data_len` (control side) | `(1 << 20) + 1` | what a source accepts from a receiver |
| read buffer for the control connection | `1 << 20` = 1 MiB | receiver side |
| write timeout | 5 s | both sides |
| first-message deadline | 10 s | source side |

A frame whose header claims more than the limit is a **fatal** error: the stream cannot be
resynchronised, because the reader has no way to know how many bytes to skip. A frame whose
body has not fully arrived yet is not an error; the reader keeps buffering and returns
"nothing yet".

`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/sender.rs`

### 5.4 Identity strings

| Item | Value |
|---|---|
| SDK version advertised | `6.3.2.0` |
| platform string | `OPENSRC` |
| advertised kinds | `text="3" video="7" audio="5"` |
| link extension token | `link/1` |
| link ALPN (control and media over QUIC) | `idn-link/1` |
| per-frame-stream token | `frames/1` |
| QUIC server name | `idn-link` |

`source: core/idn-open-protocol/src/control.rs`
`source: core/idn-open-protocol/src/link.rs`

## 6. Failure modes and recovery

| Symptom | Cause | Required behaviour |
|---|---|---|
| `data_len` far larger than any real message | corrupt header, or a hostile peer | reject before allocating; close the connection |
| Body ends early although the peer is alive | peer wrote a partial frame and stopped | keep waiting; only EOF before `12 + hdr_len + data_len` bytes is an error |
| Text payload without a NUL | peer bug or corruption | message error; the connection cannot be trusted, so close it |
| Invalid UTF-8 before the NUL | as above | message error |
| Unknown root element | a newer peer, or an extension that is not active | ignore the message silently and continue |
| `ndi_version` never arrives | peer is not a source, or is broken | the receiver keeps waiting until its own timeout and reconnects |
| Receiver never sends anything | port scan, or a broken client | the source drops it after 10 s |
| Tally echo never arrives | nothing is on air | that is normal: the echo is only sent when the combination changes or a new receiver joins while something is on |
| Two receivers, one sets program | tally | both receive the echo with `on_program="true"` |
| Extension message arrives when inactive | peer bug, or an attacker injecting | ignore; never act on it |
| Partial write to a slow receiver | the receiver's socket buffer is full | after 5 s shut the socket down; do not attempt to continue the message, or the peer reads the next message from the middle of this one |

`source: core/idn-open-protocol/src/frame.rs`
`source: core/idn-open-protocol/src/sender/receivers.rs`
`source: core/idn-open-protocol/src/input/connect.rs`

Recovery is always the same: the receiver closes whatever it has, re-resolves the source name
through discovery, and opens a fresh connection with a fresh `ndi_version`. There is no
in-connection reset and no partial-session resume; the `resume/1` extension only shortens the
time a restarted source takes to become re-connectable.
`source: core/idn-open-protocol/src/input/connect.rs`
`source: core/idn-open-protocol/src/ext.rs`

## 7. Open questions

1. **The meaning of `version` 0, 1 and 2.** The values drive both the scheme choice and whether
   the payload is scrambled, and this implementation only ever writes 2 for text and 0 for
   media. Whether a reference sender uses 1 for anything (the repository's own transport tests
   synthesise version-1 audio frames) is unconfirmed. A capture of a real audio frame answers
   it immediately.
2. **Whether the extension header of a control/metadata frame is always 8 bytes.** Here it is
   exactly an `i64` timecode. A reference peer might append per-frame metadata after it, as it
   does for video. A zero-length extension header would also be legal by the framing rules but
   was not observed.
3. **Whether the sender's first frame must be `ndi_version` before anything else.** This
   implementation always sends it first, and expects it eventually, but tolerates other
   messages arriving before it. The reverse tolerance of a reference peer is unverified.
4. **Ordering constraints on the receiver's five opening messages.** The sequence in 4.2 is
   what this implementation does. Whether a reference source requires `ndi_identify` before
   `ndi_video`, or `ndi_enabled_streams` last, is not proven; a sender that answered only after
   a specific order would break a client that reorders.
5. **The departure notice.** A `<x_idn_bye/>` message is referenced by name in the source tree
   and the receiver keeps a `bye` slot for it, but I did not read the element's exact
   attributes. Treat the element name as likely and its shape as unconfirmed.
6. **The exact refusal contract.** `<x_idn_refused reason="..."/>` is this implementation's
   extension. Whether a reference source refuses by silence, by close, or by its own element is
   unconfirmed.
7. **`quality_timestamp`.** Written as `0` always. Its intended unit and semantics (100 ns,
   presumably) are inferred from siblings, not read from a specification.
8. **Text-frame `version` when the peer is a plain receiver.** The test switch that makes this
   implementation act like a plain receiver changes the advertised content but still writes
   version 2, so no evidence exists here for any other value.

## 8. Verification plan

### 8.1 Frame decoder conformance

1. Take the three hex vectors in 3.5.
2. Write a decoder that reads the 12-byte header little-endian, checks the limit, descrambles,
   and prints the XML.
3. Confirm vector 1 prints `<ndi_identify name="SND (LAB)"/>`, vector 2 prints `<lab_reply/>`
   and vector 3 prints `<lab_meta n="90">hello</lab_meta>`. **This confirms the header layout,
   byte order, both scramble schemes, the seed formula and the scheme-selection rule in one
   step.** If vector 1 fails but 2 and 3 pass, the scheme-A state or feedback rule is wrong;
   if 2 and 3 fail but 1 passes, the scheme-B multiply-add constants are wrong.

### 8.2 Handshake capture

1. On the receiver host: `tcpdump -i any -s0 -w ctrl.pcap 'tcp port <source port>'`.
2. Connect a receiver to a source and let it stream for five seconds.
3. In Wireshark, "Follow TCP stream" in the server-to-client direction only.
4. Expect, in order: `<ndi_version ...>`, then nothing until the client's `ndi_identify` has
   been answered, then `<ndi_identify ...>`, then the tally echo if any, then the first media
   frame. **This confirms or refutes sections 4.2 and 4.3, including the "both send first"
   rule** - if the capture shows the source waiting for the client, one of the two sequences is
   wrong.
5. Hex-dump the first 12 bytes of the source's first frame and confirm
   `01 80 02 00 08 00 00 00 xx 00 00 00`, i.e. kind 1, scrambled, version 2, 8-byte extension
   header. **This confirms 3.1 and 3.6.**

### 8.3 Tally behaviour

1. Attach two receivers to one source, capture both connections.
2. Set tally on receiver A.
3. Expect a `<ndi_tally_echo on_program="true" .../>` delivered to **both** connections, as a
   kind-3 frame with timecode 0. **This confirms the OR rule and the broadcast.**
4. Clear A's tally and confirm the echo flips back for both.
5. Attach a third receiver while A is still on program and confirm it gets the echo right after
   its `ndi_identify` exchange, without setting any tally of its own.

### 8.4 Limits and liveness

1. Send a frame header claiming `data_len = 0x00FFFFFF` and nothing else. The peer must close
   the connection without allocating; watch resident memory stay flat. **This confirms the
   fatal-oversize rule.**
2. Send a text frame whose payload has no NUL. The peer must close rather than hang.
3. Open a TCP connection and send nothing; the source must close it after about 10 seconds.
4. Kill the receiver's network interface (not the process) mid-stream and time how long the
   source takes to notice: expect roughly 3 s idle plus three 1 s probes.

### 8.5 Interoperability

1. Point a reference receiver at this source and confirm it gets a picture without any
   out-of-band configuration, which exercises the whole handshake in the reference direction.
2. Point this receiver at a reference source and confirm both the handshake and that media
   arrives inline when no transport is negotiated.

## 9. Sources

* `core/idn-open-protocol/src/control.rs`
* `core/idn-open-protocol/src/frame.rs`
* `core/idn-open-protocol/src/scramble.rs`
* `core/idn-open-protocol/src/xml.rs`
* `core/idn-open-protocol/src/ext.rs`
* `core/idn-open-protocol/src/transport/mod.rs`
* `core/idn-open-protocol/src/input/connect.rs`
* `core/idn-open-protocol/src/input/messages.rs`
* `core/idn-open-protocol/src/sender.rs`
* `core/idn-open-protocol/src/sender/session.rs`
* `core/idn-open-protocol/src/sender/session/reader.rs`
* `core/idn-open-protocol/src/sender/session/paths.rs`
* `core/idn-open-protocol/src/sender/frames.rs`
* `core/idn-open-protocol/src/sender/receivers.rs`
* `core/idn-open-protocol/src/link.rs`
* `core/idn-open-protocol/src/link/conn.rs`
* `core/idn-open-protocol/src/media.rs`
* `core/idn-open-protocol/src/discovery/mod.rs`

> **Confirmed by experiment (2026-11-30).** These two flags are not optional in
> practice: they are what makes a source answer in the current picture format. A
> receiver that omits them opened a session successfully and then every picture
> was rejected as an older, unsupported form. Adding both made 433 consecutive
> pictures arrive from a commercial peer.
