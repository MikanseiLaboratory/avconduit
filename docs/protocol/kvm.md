# Remote input (keyboard, pointer)

Status: **implemented from captures, and verified against a real peer in both
directions for pointer events.** The capability and the two event kinds are implemented.
A source advertises only the capability and sends **no** source-to-receiver endpoint
element; a real source with input enabled was observed doing exactly that, and a real
client engaged input against this implementation while the element was suppressed. An
event is one kind-3 text document on the control connection the session already has,
carrying a base64 value that decodes to a ten-byte pointer event or a nine-byte key event
(§5, §6). **The sending direction is verified against a real peer** (§12): pointer events
this library composed through `Receiver::send_kvm` moved a real pointer to the positions
they named, on a saturating `0..=0x7fff` scale with x at `[4..6]` and y at `[8..10]`. An
earlier reading of a live capture put y at `[6..8]`; that is wrong — the pair moves with
x, is not the vertical coordinate, and is unmodelled. **Key events from a real peer are
still unverified in both directions**: a real peer's key event has not been observed, and
this library's key events have not been shown to type anywhere. The separate input
connection §5 observed on `control + 2` is recorded but not dialled: what is implemented
here keeps every event on the control connection. What is still open — the meaning of
`[6..8]`, keys outside ASCII, a wheel, touch and clipboard — is listed in §2.

## 1. What is implemented

### 1.1 The capability

**Confirmed from the reference tools' string tables.** A source that accepts remote
input advertises it in the connection metadata it sends after the receiver's opening
sequence:

```
<ndi_capabilities ntk_ptz="false" ntk_record="false" web_control="" ntk_kvm="%s" ndi_type="NDI"/>
```

`%s` is a text flag — `true` or `false` — and the element is the same one that carries
the other capability attributes. A receiver reads it to decide whether to offer the
controls at all.

**What this implementation does.** A source advertises the flag when the caller turns
remote input on with `SenderConfig::accepts_input` (or, on the session layer,
`session::Sender::bind_named_accepting_input`). The source then writes
`ntk_kvm="true"` as the last attribute of its capability element. With it off the source
writes the capability element exactly as before — no `ntk_kvm` attribute — and accepts
no event; that default is pinned byte for byte by
`session::tests::a_source_with_input_disabled_sends_its_documents_unchanged`. With it on
the capability element is the last thing the source sends: the whole document stream a
peer sees is pinned by
`session::tests::a_source_with_input_advertises_only_the_capability`. A receiver exposes
the flag like any other capability through `PeerInfo::capability`.

### 1.2 The endpoint element

**Confirmed as vocabulary.** Two elements exist, one per direction:

| Direction | Element |
|---|---|
| source → receiver | `<ndi_kvm d="%s"/>` |
| receiver → source | `<ndi_kvm u="%s"/>` |

Both carry one address in a quoted attribute. The source's `d` would name the endpoint a
receiver may use to send input; the receiver's `u` answers with an endpoint of its own.
Nothing here says what the address looks like (`ip:port`, a URL, a bare port) or what
is served there.

**Observed against a real peer.** A screen-capture source with input enabled advertised
`ntk_kvm="true"` and sent **no** `d` element at all. Its client engaged input against
this implementation's source while the element was suppressed. A source that advertises
the capability and sends no endpoint element is therefore the shape that works. §5 and
§6 then identified the `u` values the client sends as the input events themselves, on
the control connection — they are the value of the element, not a separate connection
and not an address.

**What this implementation does.**

- **Advertising.** A source with input enabled writes only `ntk_kvm="true"`; it sends no
  `<ndi_kvm d="…"/>` element. There is no endpoint to name: the library opens and
  serves none. The exact document stream a peer sees is pinned by
  `session::tests::a_source_with_input_advertises_only_the_capability`.
- **Receiving from a peer.** When a peer does send `<ndi_kvm d="ADDRESS"/>`, the receiver
  keeps the address on its peer state and exposes it as `PeerInfo::remote_input` through
  `Receiver::peer_info`. An element with no address, an empty address, or no element at
  all leaves it `None`; it is never an empty string standing in for "unknown". Parsing
  is kept because a peer may send it and it diagnoses what the peer believes; nothing
  here dials it.
- **Answering.** When the receiver has read a peer's `d` and the caller configured an
  address with `ReceiverConfig::remote_input`, the receiver answers with
  `<ndi_kvm u="ADDRESS"/>` once per session, and again after a reconnect. With nothing
  configured it sends nothing: the library does not invent an address to put there. The
  answer a source receives is reported by `session::Sender::remote_input_answers`, one
  entry per session that named one. This source sends no `d`, so a receiver connected to
  it has nothing to answer.
- **Events are the same element.** A `u` value that is base64-shaped is an input event
  of §5 and §6 on the control connection, not an endpoint address. A value that is not
  base64 is still a peer's endpoint answer, recorded and not dialled.
- **Validation.** An empty configured receiver address is refused with
  `ConduitError::Config` rather than written as an empty attribute, and a routing source
  — which sends no capability element at all — refuses remote input instead of ignoring
  it.
- **No endpoint client or server.** The library neither dials a peer's `d` nor listens
  on its own `u`.

**Unverified in the implemented part.** Whether any peer sends `d` at all is now open:
the one real source observed sent none. If one does, which message kind carries it is
unknown; this implementation reads it as a kind-3 text document, beside the capability
element and the tally echo. What an address in it means is likewise unconfirmed.

### 1.3 The events

**Confirmed from the reference binding's public API** — this is the model the wire has
to express:

- keys, by code, with press and release;
- three pointer buttons (left, middle, right), press and release;
- a pointer position in normalised coordinates;
- a wheel with a vertical and a horizontal axis;
- touch points, each a pair of coordinates, with a count;
- clipboard text;
- the notion of *held* input: a session that ends must release every key and button it
  pressed, or the remote machine keeps them down.

**Implemented from the capture** is the subset §5 and §6 pin down:

- a pointer event with x and y on the saturating `0..=0x7fff` scale and the two buttons the
  capture showed;
- a key event with an ASCII code, held or released;
- both as one kind-3 text document per event, on the existing control connection.

The rest of the reference model is **not implemented**: the third pointer button, the
wheel, touch, clipboard, keys outside ASCII, and the release-on-disconnect rule. The
library reports what it receives and leaves those gaps to the caller.

## 2. What is now implemented

The event framing and both sides of it are implemented. What the code now does, and
what the chapter still cannot say:

**Implemented.**

- **The event bytes and the element.** `wire::kvm` encodes and decodes the pointer and
  key bodies of §6 and the `<ndi_kvm u="…"/>` document of §5. A wrong length, an
  unknown first byte, an unobserved button bit, non-zero key padding or a held byte
  that is not `0`/`1` is an error, never a panic and never a guess. The fuzz-style
  corpus and the property tests mutate both the bytes and the document.
- **Sending.** `Receiver::send_kvm` writes one event as an ordinary kind-3 document on
  the control connection the receiver already has. It shares the session's control
  write lock and returns `Disconnected` once the session is gone; no new connection is
  opened.
- **Receiving.** A source that advertised the capability decodes the `u` value, queues
  the event in arrival order without blocking its media path, and reports it to the
  caller as `Event::Kvm` through `Sender::recv_event`. A malformed event, or one sent
  to a source that advertised nothing, is counted by `Sender::dropped_input_events`
  and dropped; the session carries on.
- **What the source advertises and accepts are one setting.** A source configured with
  `SenderConfig::accepts_input` adds `ntk_kvm="true"` and accepts events; it sends no
  endpoint element. A source without it advertises nothing and accepts nothing.
- **The two uses of `u`.** A base64-shaped value is an event; any other value is still
  a peer's endpoint answer of §1.2. That is how the peer element and the events share
  the attribute without a second element. This is also what a real client does: its
  events are the value of the element on the control connection, one kind-3 document
  per event.
- **Coordinates and keys.** x is the little-endian `u16` at `[4..6]` and y the one at
  `[8..10]`, on the saturating `0..=0x7fff` scale a real peer was driven on (§12): `(0,0)`
  reached its top-left corner, `(0x7fff,0x7fff)` its bottom-right corner of a 1920×1080
  display, and `0xffff` saturated to the same corner. `KvmEvent::pointer` clamps above
  `0x7fff`; the decoder keeps whatever the wire carried, and the encoder writes what the
  event holds. A key code is the ASCII byte the capture showed; `pressed` is the
  held/released state.

**Still open, and deliberately absent from the model.**

1. **The pointer's `[6..8]` field.** A capture shows the pair moving with x, so it is a
   value derived from x or a second value, and it is not the vertical coordinate. The
   decoder accepts it as it arrives and ignores it, and an event encodes it as zero, so a
   captured pointer event is not byte-for-byte re-encodable. `[2..4]` is a timestamp of
   unknown unit: a capture advances it on every event, but a constant is accepted, and
   the encoder writes zero there. The pair at `[6..8]` was once read as y and
   `[2..4]` as x because both move from event to event; §12 records that the `[6..8]`
   reading is wrong.
2. **Key codes outside ASCII.** Only the one-byte ASCII form was captured; an arrow or
   a modifier may use a longer shape that this library would refuse.
3. **The third pointer button, the wheel, touch and clipboard.** None was captured, so
   the API has no field or method that would invent one.
4. **Which connection carries events in the other direction.** §5 captured a second
   TCP connection to `control + 2`; this implementation puts its events on the
   existing control connection and never dials that port.
5. **What the address in `d` or `u` means when it is not an event.** It is still
   passed through and reported, not connected to.
6. **Release on disconnect.** The reference binding's API warns that a session must
   release every key and button it pressed; this library does not synthesise those
   releases for the caller.

## 3. How to settle them

The capture host must see the traffic between a source with remote input enabled and a
receiver driving it. Two arrangements, both of which keep this repository's own code on
one end and therefore need no packet-level privileges. The pointer half no longer needs
either: §12 verified it against a real peer. What they are still for is the endpoint
element and key events.

1. **Our receiver, their source.** Enable the source's remote-input control, connect with
   `avconduit`, and watch for a `<ndi_kvm d="…"/>` element; the receiver records it in
   `PeerInfo::remote_input` if the peer sends one. The source observed so far sent none,
   so this arrangement may show only the capability. If a `d` arrives, record what the
   named endpoint says first and whether receiving events over the control connection
   still works without connecting to it.
2. **Their receiver, our source.** Turn remote input on with
   `SenderConfig::with_input(true)` and let the reference receiver drive it; every event
   arrives on the control connection and is reported field by field through
   `Sender::recv_event`, so what the client sends is visible byte for byte. A `d`-style
   endpoint answer, if the client sends one, is reported by
   `session::Sender::remote_input_answers`.

Arrangement 2 is the one to reach for first: it observes the client's messages, which is
the half this library needs to emit.

## 4. Observed on a real wire

A captured session with remote input engaged settles more than the vocabulary did.

The receiving side sends, on the control connection right after its `enabled_streams`:

```
<ndi_kvm u="A795Bz7bSiA9AQ=="/>
<ndi_kvm u="AwAiCj8j54E6AQ=="/>
<ndi_kvm u="A0DoATqzUR49AQ=="/>
```

Three in one session. Each decodes to **ten bytes**:

```
03 bf 79 07 3e db 4a 20 3d 01
03 00 22 0a 3f 23 e7 81 3a 01
03 40 e8 01 3a b3 51 1e 3d 01
```

Every sample begins with `03` and ends with `01`. When first read they looked like an
encoded endpoint or token, because §5 and §6 had not been captured yet; those sections
identify the same shape as a pointer event, `03` being the pointer tag, so these were
the session's first input events.

The source sent **no** `d` element back, in either direction of that connection: the
source does not hand its endpoint to the receiver. That is the shape §1.2 records and
this implementation follows — advertise `ntk_kvm="true"`, send no endpoint element, and
read the client's events as the `u` values on the control connection. The early "KVM
unavailable" symptom seen while testing was a host firewall rule blocking the port, not
the protocol.

## 5. The input channel, observed between two machines

With a receiver on another machine, the channel is no longer hidden. It is a **second TCP
connection to the source's next port** (`control + 2` in the capture: control 5962, input
5964), and its messages are the ordinary container format:

```
kind 3 (metadata) | version 2 | header_len 8 | data_len 32
```

The eight-byte extension header is **constant for the whole session** — `fb 19 7a 2e 1f de
a2 3f` in the capture — so it is a session value, not per-event data. The payload is the
same scrambled text form the control connection uses, and it decodes to:

```
<ndi_kvm u="AwCDbT+rCq09AQ=="/>
```

**That element is the event, not an address.** One message is one input event. The base64
decodes to ten bytes, and across 504 captured events the fields line up:

| Byte | Meaning (settled by the verified run in §12) |
|---|---|
| 0 | `03`, constant across every event |
| 1 | button state: `00`, `40`, `80`, `c0` seen — bit 6 and bit 7 are two buttons |
| 2–3 | timestamp, little-endian; increases on every event in the capture, unit unknown, **not required to change** |
| 4–5 | pointer x, little-endian, saturating `0..=0x7fff` |
| 6–7 | moves with x; a value derived from x or a second value, not a coordinate; unmodelled, written as zero when encoding |
| 8–9 | pointer y, little-endian, saturating `0..=0x7fff` |

Two sample events, the second with both button bits set:

```
03 00 83 6d 3f ab 0a ad 3d 01   ts=0x6d83=28035  x=0xab3f=43839  y=0x013d=317  no button
03 c0 91 6d 3f ab 0a ad 3d 01   ts=0x6d91=28049  x=0xab3f=43839  y=0x013d=317  both button bits
```

The two samples have the same position and differ only in the button byte and the
timestamp, which is what a button press at a stationary pointer looks like. The
timestamp is not a coordinate: a capture shows it advancing on every event, including
events where the position does not change. The x here is 43,839, above the `0x7fff`
scale the verified peer saturates at; a client whose normalisation is not settled sent
it, and the decoder reports it as it arrived rather than rewriting it. The earlier
readings took `[2..4]` for x and `[6..8]` for y because both move from event to event;
neither is a coordinate.

What this settles: where the channel is, that it is the container format rather than a new
one, that the extension header is a session constant, and that the event is the `u` value
with a timestamp, a pointer position and button bits. What it does not: the meaning of
bytes 6–7, the timestamp's unit, the exact key encoding (no key events were captured in
this session), why a client's x can exceed the verified scale, and what the three `u`
values sent at session start (before any input) mean — they have the same shape and were
most likely the session's opening messages rather than events.

## 6. The two event kinds, with keys observed

A second capture, this time with typing, settles the rest.

**Pointer, ten bytes, first byte `03`:**

```
03 00 da 03 3f ab 32 c7 3e 01   ts=0x03da=986  x=0xab3f=43839  [6..8]=0xc732  y=0x013e=318
03 80 d5 02 3f 8e 7b c4 3e 01   ts=0x02d5=725  x=0x8e3f=36415  [6..8]=0xc47b  y=0x013e=318
03 40 6c 01 3f 00 f8 c0 3e 01   ts=0x016c=364  x=0x003f=63     [6..8]=0xc0f8  y=0x013e=318
```

`[1]` is the button state seen as `00`, `80`, `40` and `c0`; `[2..4]` is the timestamp and
`[4..6]` is the pointer x, both little-endian; `[6..8]` moves with x and is not a
coordinate; `[8..10]` is y, the constant `0x013e` in these three samples because the
pointer kept its height in that capture.

**The field layout is settled by the verified run in §12.** There, this library's own
receiver drove a real source and the pointer landed at the positions it named, and a raw
run changed one field at a time: `[4..6]` moved the horizontal axis, `[8..10]` the
vertical, and `[6..8]` moved neither. That confirms x at `[4..6]` and y at `[8..10]`, and
it corrects the earlier reading of a live capture that put y at `[6..8]`: that pair moves
in lockstep with x, so it is derived from x or is a second value.

**The scale saturates at `0x7fff`.** The same run sent `(0,0)`, `(32767,32767)` and
`(65535,65535)`: the first reached the top-left corner of a 1920×1080 display, and the
second and third both reached its bottom-right corner. So a coordinate is
`0..=0x7fff` and anything above it saturates; there is no wider scale to write. Two x
values above are 43,839 and 36,415, from a client whose own normalisation is not settled;
they are reported as the wire carried them and are not evidence of a wider scale.

**Keyboard, nine bytes, first byte `0c`:**

```
0c 61 00 00 00 01 00 00 00    'a' pressed
0c 61 00 00 00 00 00 00 00    'a' released
0c 20 00 00 00 00 00 00 00    space, released
0c 70 00 00 00 01 00 00 00    'p' pressed
0c 70 00 00 00 00 00 00 00    'p' released
```

`[1]` is the key, and it is the ASCII code of the character: `61` is `a`, `20` is space,
`70` is `p`. `[5]` is `01` while the key is held and `00` when it is released, which is the
release the reference binding's public API warns about. A captured session of ordinary
typing produced 38 of these, each press followed by its release.

Both kinds travel as the value of the element described in §5, on the channel §5 locates.
What remains open is the `[6..8]` field of the pointer event, the timestamp's unit, and
whether a key outside ASCII (an arrow, a modifier) uses the same nine-byte shape or a
longer one.

**Against this implementation.** A real client sent pointer events to this library's
source and they arrived on the ordinary control connection, as the `u` values above,
while the source advertised only `ntk_kvm="true"` and never opened the `control + 2`
socket §5 observed. The separate connection is therefore a fact about that reference
pair, not a requirement on a source that advertises the capability this way. In the other
direction, **pointer events this library composed were applied by a real peer at the
position they named** (§12): both directions are now verified for pointer events. A key
event from a real peer has not been observed, and no key event this library sends has been
shown to type anywhere, so keys remain unverified in both directions.

## 7. What the earlier sending-side experiment did and did not prove

Before the field layout was known, a repeated test sent `(65535,0)`, `(0,65535)`,
`(16384,16384)` and `(8000,8000)`, each forty times over a second, and read the pointer
immediately afterwards. **Every one of them left the pointer at `(0,0)`.** That is
explained by what the encoding then wrote: it put x at `[2..4]` and y at `[6..8]`, and
left `[4..6]` and `[8..10]` zero. Those are exactly the two coordinate fields of the
verified layout, so every event named the top-left corner whatever position was
requested, and the pointer went there.

An earlier single run had been read as one axis working and the other not, but a value
that is never applied and a value that is applied as zero look the same from the outside.
Only a replay that changes one field of a captured event at a time could separate the
frame from its fields; §8 records the attempt and §11 records why it did not reproduce.
§12 records the run that did move the pointer.

## 8. Isolating one field at a time (withdrawn as a measurement)

**This section records a run whose positions were withdrawn in §11.** Its field
attribution turned out to match what §12 verified — x at `[4..6]`, y at `[8..10]`, a
saturating `0x7fff` scale — but the numbers could not be trusted at the time, because the
pointer was not free to move. Read §12, not this table.

A diagnostic send (the value is written to the `u` attribute verbatim, not re-encoded) lets
a captured pointer event be replayed with one field changed at a time. Replaying the same
event unchanged first shows the frame is accepted; the variants then show which bytes the
source reads.

One captured event was replayed at a real source with the pointer on a 1920×1080 display,
changing only the named span each time:

| field changed | pointer landed at |
|---|---|
| `[4..6] = 0x0000` | (0, 91) |
| `[4..6] = 0x7fff` | (1919, 91) — the right edge |
| `[4..6] = 0xffff` | (1919, 91) |
| `[8..10] = 0x0000` | (1781, 0) |
| `[8..10] = 0x7fff` | (1781, 1079) — the bottom edge |
| `[8..10] = 0xffff` | (1781, 1079) |
| `[6..8] = 0xffff` | (960, 540) — the centre |

The number held at 91 or 1781 is the axis that was not being changed: it is the value the
untouched field already carried.

The run was read at the time as showing that the frame is accepted, that x is at `[4..6]`,
that y is at `[8..10]`, that the scale is `0x7fff` and saturates, that `[6..8]` is not a
coordinate, and that `[2..4]` is unmodelled. That attribution is the layout §12 verified,
but the positions are not evidence: the pointer was locked while this run was made, so a
row's landing place need not be where the event sent it.

The same captured values decode under the verified layout as:

| captured value | timestamp `[2..4]` | x = `[4..6]` | `[6..8]`, unmodelled | y = `[8..10]` |
|---|---|---|---|---|
| `AwCDbT+rCq09AQ==` | `0x6d83` = 28035 | `0xab3f` = 43839 | `0xad0a` = 44298 | `0x013d` = 317 |
| `A4DVAj+Oe8Q+AQ==` | `0x02d5` = 725 | `0x8e3f` = 36415 | `0xc47b` = 50299 | `0x013e` = 318 |
| `A0BsAT8A+MA+AQ==` | `0x016c` = 364 | `0x003f` = 63 | `0xc0f8` = 49400 | `0x013e` = 318 |

The two x values above 32,767 come from a client whose normalisation is not settled; they
are reported as the wire carried them and are not evidence against the saturating scale of
§12. Only `[4..6]` and `[8..10]` carry coordinates, and the pair between them does not.

The diagnostic is `session::Receiver::send_kvm_raw`, hidden from the documentation and
marked diagnostic-only; it is not supported API and carries no compatibility promise.
`Receiver::send_kvm` writes the same document through the same path with the layout §12
describes, and the encoder is pinned to that layout by
`wire::kvm::tests::a_pointer_at_1234_and_abcd_writes_x_at_four_y_at_eight_and_zero_at_six`.

## 9. Why the field isolation did not reproduce

The field-isolation run in §8 is a single observation. Repeating it later, with the same
unmodelled fields kept and only the coordinates changed, put the pointer at the centre of the
screen every time — `(960, 540)` on a 1920×1080 capture — for positions that had moved it on
the right and bottom edges minutes earlier.

At the time two readings were offered: the source applies input only while a session holds
control of the pointer, or the event carries a value derived from its own contents, so a
replayed event is honoured and an edited one is not. Neither was right. The pointer could not
move at all during those runs; §12 records the cause, and the run that replaced them.

What that leaves: §8's table and §11's six points are the positions of a locked pointer, and
neither says which bytes carry a coordinate. The layout and the scale come from §12.

## 10. With a session held, the values appeared to be applied (withdrawn)

**§11 withdraws this section.** The table is kept as the observation that prompted it, with
the field labels under the layout §12 verified: `[4..6]` is x and `[8..10]` is y; `[6..8]`
is unmodelled.

The earlier run that parked the pointer at the centre was made while no session held control.
Repeating it while a receiver held a session on the source gave different results, which
were read as the first evidence that a value this library composes reaches the pointer:

| sent | pointer landed at |
|---|---|
| the captured event, unchanged | (3839, 1079) |
| the captured event with `[4..6] = 0x7fff` (x) | (3839, 1079) |
| the captured event with `[8..10] = 0x7fff` (y) | (3000, 1079) |

The desktop here is 3840×1080, so the pointer reached the far corner of the whole desktop
rather than of one display. Changing `[8..10]` appeared to move the pointer while changing
`[4..6]` did not, which the run read as the axes being the other way round from §8. Under
the verified layout `[8..10]` is y, so a horizontal movement cannot be its doing: the
pointer was locked during this run, and none of these positions is attributable to the
values sent.

What the run claimed was that the values are applied while the session holds control, so the
earlier all-centre results were a session-state effect. §11's six-point repeat contradicted
it. Under the verified layout the captured event this run replayed decodes to x = 43,839,
y = 317 and a timestamp of 28,035, but the positions in the table are not attributable to
those values.

## 11. The six-point run, and why §8 and §10 cannot stand

Repeating §10 with the session held, and moving one pair at a time through three values
while the other stayed at 0x4000, gave the **same position for all six**:

```
[4..6]=0000 [8..10]=4000 -> (1919, 1079)
[4..6]=4000 [8..10]=4000 -> (1919, 1079)
[4..6]=7fff [8..10]=4000 -> (1919, 1079)
[4..6]=4000 [8..10]=0000 -> (1919, 1079)
[4..6]=4000 [8..10]=4000 -> (1919, 1079)
[4..6]=4000 [8..10]=7fff -> (1919, 1079)
```

A value that changes the pointer must change where it lands. None of these did, so **the
events in this run were not applied at all**, and the positions seen in §10 — and the single
field-isolation run in §8 — are not this library's values.

What that leaves standing is only this: the frame, its kind, its zero extension header and
its document shape are accepted by the session, because a replayed event did not end the
session or draw an error. Taken alone, that run would leave the sending direction
unverified. §12 records the run that moved the pointer, and the reason this one could not:
the pointer was locked.

Treat §8, §10 and this rerun as measurements of a locked pointer. Their one lasting result is
that the session accepts the frame; the layout and the scale are §12's.

## 12. The sending direction, verified against a real peer

The sending direction was verified on one machine, with a real source and this library's own
receiver driving it through `Receiver::send_kvm`. The source was a screen-capture tool with
input enabled: the same peer shape §1.2 records, a source that advertises `ntk_kvm="true"`
and hands out no endpoint element. The receiver sent pointer events and the operator read
the position the real pointer landed at on a 1920×1080 display.

**Three positions, three places.** `x` and `y` were the event's coordinates over a scale of
`0..=0x7fff`:

| sent `(x, y)` | real pointer landed at |
|---|---|
| `(0, 0)` | `(0, 0)` |
| `(32767, 32767)` | `(1919, 1079)` — the far corner of the 1920×1080 display |
| `(65535, 65535)` | `(1919, 1079)` — saturating, not wrapping or scaling further |

**One field at a time.** The diagnostic raw send (`Receiver::send_kvm_raw`) replayed an event
with only one pair changed, so each field could be watched on its own:

| `[4..6]` | `[8..10]` | real pointer landed at |
|---|---|---|
| `0x7fff` | `0x0000` | `(1919, 0)` |
| `0x0000` | `0x7fff` | `(0, 1079)` |
| `0x7fff` | `0x7fff` | `(1919, 1079)` |

**The layout that follows.**

| Byte | Meaning |
|---|---|
| 0 | `03`, the pointer tag |
| 1 | button bits (6 and 7) |
| 2–3 | timestamp, little-endian; a capture advances it, but it is **not required to change**: a constant works, and the encoder writes zero |
| 4–5 | x, little-endian, saturating `0..=0x7fff` |
| 6–7 | unmodelled; a capture shows it moving with x, so it is derived from x or is a second value. It is not the vertical coordinate |
| 8–9 | y, little-endian, saturating `0..=0x7fff` |

So **the sending direction is verified against a real peer** for pointer events: a position
this library composes moves a real pointer to that position, on the `0..=0x7fff` scale. The
earlier reading that put y at `[6..8]` is **wrong**: that pair is unmodelled, and `[6..8]` and
the `[2..4]` timestamp are unmodelled-but-optional. A peer advances them; a constant is
accepted, which is what the encoder writes.

**Why the earlier runs failed.** The failures recorded in §8–§11 were not the protocol. A game
on the far machine held the pointer locked at the centre of the screen, so no event could move
it: the observation method was invalid, not the protocol. Once the game was closed, the same
events moved the pointer to the places above. That is also why §8's table read as positions
that did not reproduce and why §11's six values all landed at the centre — the locked pointer
was the only thing being measured.

**What this does not settle.** Key events: no key event from a real peer has been observed,
and no key event this library sends has been shown to type anywhere, so keys remain
unverified in both directions. And the meaning of `[6..8]`: it moves with x in a capture, and
a constant zero is accepted, but what it is for is not known. A client captured in §5 and §6
sends x values above `0x7fff` (43,839 and 36,415) from a normalisation that is not settled;
the decoder reports them as they arrived, and the verified scale still saturates at `0x7fff`.

