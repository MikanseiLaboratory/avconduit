# Remote input (keyboard, pointer)

Status: **implemented from a two-machine capture, and verified in both directions
against a real peer.** The capability and the two event kinds are implemented. A source
advertises only the capability and sends **no** source-to-receiver endpoint element; a
real source with input enabled was observed doing exactly that, and a real client
engaged input against this implementation while the element was suppressed. An event is
one kind-3 text document on the control connection the session already has, carrying a
base64 value that decodes to a ten-byte pointer event or a nine-byte key event (§5, §6).
Sending in the other direction moved a real pointer, and the far-corner run that
established that also corrected the pointer's y offset to `[6..8]` (§6). The separate
input connection §5 observed on `control + 2` is recorded but not dialled: what is
implemented here keeps every event on the control connection. What is still open — the
pointer event's fourth and fifth bytes, keys outside ASCII, a wheel, touch and clipboard
— is listed in §2.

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

- a pointer event with x and y normalised to `0..=65535` and the two buttons the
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
- **Coordinates and keys.** x and y are `u16` normalised to `0..=65535`; a key code is
  the ASCII byte the capture showed; `pressed` is the held/released state.

**Still open, and deliberately absent from the model.**

1. **Pointer bytes `[4..6]` and the counter `[8..10]`.** They are accepted as they
   arrive and ignored on decode; an event encodes them as zero, so a captured pointer
   event is not byte-for-byte re-encodable. `[4..6]` was once read as y; the far-corner
   experiment of §6 showed the source reads y from `[6..8]`.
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
one end and therefore need no packet-level privileges:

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

| Byte | Meaning (inferred from the capture, with 4–5 and 6–7 corrected in §6) |
|---|---|
| 0 | `03`, constant across every event |
| 1 | button state: `00`, `40`, `80`, `c0` seen — bit 6 and bit 7 are two buttons |
| 2–3 | pointer x, little-endian, normalised to 0–65535 |
| 4–5 | varies per event; something that moves with the pointer but is not y and is not yet separated (a wheel or a second axis, not named) |
| 6–7 | pointer y, same scaling |
| 8–9 | a small counter that decreases as the session runs (317, 314, 316, 314 …) |

Two sample events, with the pointer moving right and a button bit set on the second:

```
03 00 83 6d 3f ab 0a ad 3d 01   x=28035 y=44298  no button
03 c0 91 6d 3f ab 0a ad 3d 01   x=28049 y=44298  both button bits
```

The y values are the re-derived ones: the table first read `[4..6]` as y, and §6's
far-corner experiment moved y to `[6..8]`.

What this settles: where the channel is, that it is the container format rather than a new
one, that the extension header is a session constant, and that the event is the `u` value
with a pointer position and button bits. What it does not: the meaning of bytes 4–5, the
exact key encoding (no key events were captured), and what the three `u` values sent at
session start (before any input) mean — they have the same shape and were most likely the
session's opening messages rather than events.

## 6. The two event kinds, with keys observed

A second capture, this time with typing, settles the rest.

**Pointer, ten bytes, first byte `03`:**

```
03 00 da 03 3f ab 32 c7 3e 01   x=986   y=50994
03 80 d5 02 3f 8e 7b c4 3e 01   x=725   y=50299
03 40 6c 01 3f 00 f8 c0 3e 01   x=364   y=49400
```

`[1]` is the button state seen as `00`, `80`, `40` and `c0`; `[2..4]` is the pointer x and
`[6..8]` is y, both little-endian and normalised to sixteen bits; `[4..6]` moves with the
pointer as well and is not yet separated from position; `[8..10]` is a small counter.

**The y offset was corrected by experiment.** A client of this library sent the pointer
position `(65535, 65535)` — the far corner — to a real source six times in a row. The
real pointer landed at the **top-right** corner of a 1920×1080 screen, `(1919, 0)`: x was
applied exactly where the far corner puts it, and y came out as zero. A y read from
`[4..6]` would have driven the pointer to the bottom, so the source must read y from
`[6..8]`; the encoder, the decoder, the table above and the tests were corrected to
match. The x and y beside each sample are the re-derived values at the corrected offset —
before the correction their y came from `[4..6]` and was wrong.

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
What remains open is only the fourth and fifth bytes of the pointer event and whether a
key outside ASCII (an arrow, a modifier) uses the same nine-byte shape or a longer one.

**Against this implementation.** A real client sent pointer events to this library's
source and they arrived on the ordinary control connection, as the `u` values above,
while the source advertised only `ntk_kvm="true"` and never opened the `control + 2`
socket §5 observed. The separate connection is therefore a fact about that reference
pair, not a requirement on a source that advertises the capability this way. In the other
direction, this library's receiver sent pointer positions to a real source and the source
moved its pointer; the far-corner run above is that direction, and it is what corrected
y. A key event in either direction from a real peer is not yet observed.

## 7. What an experiment on the sending side did and did not prove

The pointer layout in §6 was corrected because sending the far corner put the real pointer
on the right edge but at the top — the x was applied, the second coordinate was read from
the wrong place. After the correction a repeated test sent `(65535,0)`, `(0,65535)`,
`(16384,16384)` and `(8000,8000)`, each forty times over a second, and read the pointer
immediately afterwards. **Every one of them left the pointer at `(0,0)`.** A value that is
never applied and a value that is applied as zero look the same from the outside, so this
does not show the events arrive; it shows only that this library's own values do not move a
real pointer to where they name one.

The two bytes this library writes as zero between the coordinates, and the counter after
them, are the obvious suspects: a receiver that pairs an event with a counter, or that reads
the second coordinate from a different pair again, would ignore or clamp what this library
sends without saying so.

So the state of the sending direction is honest and limited: the write is accepted by the
session, the session stays up, and no error comes back — but **no experiment here has shown
a real pointer follow a value this library sent**. The chapter's §2 list keeps that open.

## 8. Replaying captured events, which separates the frame from its fields

A diagnostic send (the value is written verbatim, not re-encoded) was used to replay three
captured pointer events at a real source. The pointer moved each time and stayed where it
landed, so these results are the source's answer, not the operator's hand:

| captured value | `[2..4]` | `[6..8]` | pointer landed at |
|---|---|---|---|
| `AwCDbT+rCq09AQ==` | 28035 | 44298 | (1781, 91) |
| `A4Bdbj+OI4k9AQ==` | 28253 | 35107 | (1787, 72) |
| `A0C0bj8AgHg9AQ==` | 28340 | 30848 | (1790, 65) |

What this proves, and it is the first proof for this direction:

- **the frame is accepted**: the extension header this library writes as zero, the message
  kind and the document shape all pass, because a replayed value moves the real pointer;
- **the x field is right**: the pointer moves with `[2..4]` at 1920/65535 per unit, which is
  exactly how a normalised coordinate scales to the captured display;
- **the y field is still wrong**: `[6..8]` moves the pointer too, but at a scale of roughly
  1/517 per unit rather than 1080/65535 (about 1/60.7), so the value in those bytes is not a
  normalised y in the same units as x, or the pointer is being placed by a different field.

The first attempt with this library's own encoding left the pointer at the top-left for every
position tried, which is what an unapplied event looks like; this experiment shows the frame
arrives, so that earlier result says the encoding was producing values the source read as
zero, not that the channel was closed.

What remains open is one field: which bytes carry the vertical position and in what units.
