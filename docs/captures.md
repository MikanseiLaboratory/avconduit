# Capture workflow

The specifications in [`protocol/`](protocol/README.md) rest on packet captures.
This page is how those captures are made, named and turned into tests.

## What to capture

Each row is one scenario, one directory. Capture the whole scenario — from the
first announcement to teardown — because the interesting part is usually the
transition.

| Directory | What to do | What it answers |
|---|---|---|
| `discovery-browse` | Start one sender on a peer; capture while a receiver machine sits idle and then opens its source list | Service type and TXT contents, announcement cadence, what a browse looks like |
| `discovery-open` | Capture from a cold start with a peer that is already sending | Whether a late joiner gets an answer without waiting for the next announcement |
| `session-open` | Connect a receiver to the sender | Handshake bytes, version exchange, first metadata, which side opens which socket |
| `session-close` | Disconnect, then reconnect | Goodbye message, how quickly the source disappears, what happens to the source list |
| `video-static` | Sender showing a still image | Frame header layout, constant frame rate, smallest payload |
| `video-motion` | Sender with moving content | Frame splitting, sequence numbers, what varies with bitrate |
| `video-alpha` | Sender with an alpha channel, if the peer supports it | How alpha is signalled and carried |
| `audio-tone` | Sender with a test tone | Audio block framing, timestamps, how audio rides alongside video |
| `tally` | Toggle tally from the receiver | The back-channel message and its rate |
| `net-announce` | An audio endpoint joins the audio network | Announcement contents, channel map |
| `net-stream` | Audio flowing on the audio network | RTP payload, SDP, packet timing |
| `net-clock` | Endpoint running idle on the network | Clock messages, rate, what a follower echoes |

## How

Wireshark or `tshark`. Capture on every interface that carries the traffic:
these transports are commonly deployed with two or three network cards, and a
capture on the wrong one looks like "the protocol does not work".

```sh
# Everything that is normally involved.
tshark -i <interface> -f "udp port 5353 or tcp" -w capture.pcapng

# One scenario, bounded in time, to keep files small.
tshark -i <interface> -a duration:sig:60 -w capture.pcapng
```

Notes:

- Turn off promiscuous filtering that would drop multicast, and do not capture
  on a Wi-Fi adapter if the traffic is on a wired switch.
- Keep captures short (under 20 s of video unless the scenario needs more). The
  interesting bytes are in the first few frames.
- Video captures contain picture content. If that content is not yours to
  archive, replace the sender with a test pattern before capturing.

## Where they go

```
fixtures/scenarios/<scenario>/
  capture.pcapng      # the capture, kept as small as the scenario allows
  notes.md            # peer name and version, OS, interface, what was clicked, what was on screen
  packets.json        # generated, see below
```

Whole-scenario captures live here, not in `fixtures/captures/`. That directory is for
**single-picture regression fixtures** with a different and much smaller shape — one
container, one expected line, one reference image — which is what
`crates/avconduit-relay/tests/captures.rs` walks and checks; see
[`fixtures/captures/README.md`](../fixtures/captures/README.md). The two are kept apart on
purpose: a scenario is a story to read, a fixture is a number that must not move.

`notes.md` is not optional. A capture without knowing which peer produced it
cannot settle an open question, and a capture whose peer version is unknown
cannot be used as a regression test.

## From capture to test

Extract the decoded view that the tests read, so the tests do not need a pcap
parser:

```sh
tshark -r capture.pcapng -T json -n \
  -e frame.number -e frame.time_relative \
  -e ip.src -e ip.dst -e udp.srcport -e udp.dstport -e tcp.srcport -e tcp.dstport \
  -e udp.length -e tcp.len -e data.data \
  > packets.json
```

The result is a list of packets with timestamps, endpoints and payload bytes.
Tests parse it, run the same code the live path runs, and compare the produced
messages field by field. That is what turns a document's "open question" into a
"confirmed" with a name attached.

## Using captures to settle open questions

Every document in `protocol/` ends with a verification plan. When a capture
answers one of those questions:

1. Change the claim in the document from *Open question* to a statement.
2. Cite the capture directory.
3. Add or update the regression test that reads `packets.json`.

A claim that has no capture and no standard behind it does not belong in the
main text.
