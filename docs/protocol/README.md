# Protocol specifications

These documents describe the wire formats `avconduit` implements. They are written
in-house from three kinds of evidence, and every section states which one it
rests on:

1. **Packet captures** of commercial peers — the strongest evidence, because it
   is what actually goes over the wire.
2. **Public standards** — DNS-SD (RFC 6763), RTP/SDP (RFC 3550, RFC 4566),
   PTP (IEEE 1588), AES67.
3. **Observed behaviour** of a reference implementation, used to decide what to
   try next, never copied as text or as code.

The rule that keeps this useful: a claim that is not confirmed is written in the
**Open questions** section of its document, not guessed into the main text. A
wrong specification costs more than a marked gap.

## Documents

| Document | Covers | State |
|---|---|---|
| [discovery.md](discovery.md) | How a source is announced and found without configuration | draft, 10 open questions |
| [control.md](control.md) | Opening a session: handshake, metadata, tally, teardown | draft, 8 open questions |
| [transport.md](transport.md) | How media bytes are carried: framing, splitting, loss, multicast | draft, 9 open questions |
| [video.md](video.md) | The intra picture codec and the colour path | draft, 12 open questions |
| [audio.md](audio.md) | Audio inside the video transport: format, blocks, sync | draft, 6 open questions |
| [clock.md](clock.md) | How devices agree on time | draft, 7 open questions |
| [kvm.md](kvm.md) | Remote input: the capability, the endpoint element, the event model | capability and the two captured event kinds implemented, with the receiving direction verified against a real peer; the source advertises only the capability and sends no endpoint element, and events travel on the existing control connection; a live capture of a real client settles the pointer layout — timestamp at bytes 2–3, x at 4–5, y at 6–7 over the full 0–65535 range, bytes 8–9 unmodelled; whether a composed event moves a real pointer is still unverified; the timestamp's unit, bytes 8–9, non-ASCII keys, wheel/touch/clipboard still open |
| [media-network.md](media-network.md) | Announcing an endpoint and exchanging audio on an audio network | draft, 8 open questions |

Every document ends with what is still unresolved and the capture that would
settle it. The tables that could be checked mechanically were: the intra
codec's AC table and the scrambling key reproduce the hashes the source's own
tests assert, so those two are transcribed correctly rather than merely
plausible.

## What the documents changed about the plan

- The discovery service is not HTTP-shaped: plain TCP with NUL-terminated XML
  fragments, three protocols multiplexed on one port.
- DNS records are the one big-endian part of the stack; everything else is
  little-endian.
- There is no media ring buffer on the network path; the ring in the sources is
  a local shared-memory audio ring between processes on one machine.
- The intra codec's tables are complete enough to write a decoder from, which
  was the gate for starting the codec work.


## Conventions

- Byte order and field widths are stated for every field. Where a value is
  signed, the encoding is stated.
- Literals that must match the wire exactly — service types, ports, message
  codes, tag values, element names — are reproduced verbatim. They are data, not
  branding, and the implementations keep them together in a `wire` module.
- Each document ends with a verification plan: the concrete test that would move
  its open questions into confirmed facts.
