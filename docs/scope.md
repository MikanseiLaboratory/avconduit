# Scope: what this library must offer

The target is not "as good as the reference bindings". It is: everything those
bindings offer, verified against real peers, plus the properties they do not
have.

The measure is behaviour, not lines of code. Every row below has a definition of
done; a row without a passing test is not done, however complete the code looks.

## 1. Discovery

| Capability | Definition of done | State |
|---|---|---|
| Browse the local network | A peer published by any implementation appears within one refresh, with its name, address and port | planned |
| Watch for changes | Added and removed sources are reported without polling by the caller | planned |
| Announce a source | Our published source is visible to every peer implementation in the matrix | planned |
| Resolve a name to an address | Name → host:port, including a source that restarted on a new port | planned |
| Interface selection | Works on a host with four interfaces, including virtual ones | config in place, transport planned |
| Discovery server: run | Peers register with us and find each other through us | planned |
| Discovery server: join | We register with a peer's server and browse through it | planned |
| Discovery server: monitor | Live per-source status (receivers, rate, tally) | planned |
| Address-direct sessions | `ip:port` reaches a peer without any discovery | done (API), transport in progress |
| Group filtering | Sources are only listed to receivers in a matching group | planned |

## 2. Sending

| Capability | Definition of done | State |
|---|---|---|
| Publish named sources, many per process | Two sources from one process are both visible and independent | planned |
| Video, 8-bit 4:4:4 RGB orders | RGBA, BGRA, RGBX, BGRX accepted and converted without a visible colour error | picture conversion done, transport planned |
| Video, 8-bit 4:2:2 and 4:2:0 | UYVY, UYVA, P216, PA16 | planned |
| Alpha | Keyed layouts carry alpha end to end | codec done, transport planned |
| Frame rate, aspect, timecode, scan | Carried in the header and visible to a peer | header done, transport planned |
| Interlace | A field picture is accepted by a peer | header done, transport planned |
| 10-bit and HDR signalling | Colour description sent and understood by a peer that supports it | planned |
| Audio, float and 16-bit | Sample-accurate round trip, with channel count and rate | planned |
| Per-frame metadata | A peer receives the XML we attach | planned |
| Connection metadata | A peer's connection metadata reaches us and ours reaches it | planned |
| Tally aggregation | Tally from every receiver is combined and echoed | planned |
| Zero-copy send | A frame is sent without a copy of the picture bytes | planned |
| Queued send | A full queue reports backpressure instead of blocking | planned |
| PTZ | Pan/tilt/zoom commands reach a camera and its position comes back | planned |
| Routing | A receiver follows the source a router switches it to | planned |
| Genlock | Frames carry a shared timestamp a peer can align to | planned |
| KVM | Keyboard and mouse events cross the connection | planned |
| Passthrough | A received frame is re-sent without re-encoding | planned |

## 3. Receiving

| Capability | Definition of done | State |
|---|---|---|
| Video | Pictures from every sender in the matrix decode to the right size and content | decoder done, transport in progress |
| Audio | Blocks arrive with the right rate and channel count | planned |
| Metadata | Per-frame XML reaches the caller | planned |
| Tally to the source | The sender sees our tally | planned |
| Frame sync | Video and audio are presented aligned, with a bounded queue and drop policy | planned |
| Audio conversion | float ↔ 16-bit, and resampling to the device rate | planned |
| Video conversion | Any supported input layout to RGBA, on request | 8-bit planar done |
| Status | Per-connection counters and state, without polling races | statistics type done |
| Capabilities | What the source says it can do, exposed to the caller | type done, transport planned |
| Concurrent receivers | Many receivers in one process, each independent | planned |
| Reconnection | A source that restarts is found again and the session resumes | planned |
| PTZ receive | A camera's position and status arrive | planned |

## 4. Runtimes

| Capability | Definition of done | State |
|---|---|---|
| Blocking | The default; own threads, caller never blocks | done |
| tokio | Async wrappers with wakeup, no polling, backpressure aware | done |
| async-std | Same wrappers over that runtime | planned |
| smol | Same wrappers over that runtime | planned |
| `no_std` core | Types build with `--no-default-features`; documented what an embedded host must supply | done |
| Embedded path | A transport over a bare-metal network stack, using the same wakeup seam | designed, not built |

## 5. Interoperability matrix

Senders × receivers. "Address" means the receiver was given `ip:port`; "discovery"
means it found the source through mDNS.

| Sender \ Receiver | Reference implementation | Reference bindings | This library |
|---|---|---|---|
| Reference implementation | address ✓ (433 pictures) | discovery — not this run | **address ✓ (433 pictures)** |
| Reference bindings | address ✓ (362) | discovery ✓ | **address ✓ (366)** |
| This library | **address ✓ (98)** | — needs announcement | **address ✓ (100)** |

Two cells are open, and both are about discovery rather than media:

- **This library → reference bindings:** needs mDNS announcement, which this
  library does not do yet.
- **Reference implementation → reference bindings:** intermittent in this
  environment. It has passed in earlier runs; the reference implementation's
  own browse fails here even source-to-source, while the other peer resolves its
  announcements. Recorded as a property of the environment, not of this library.

What the matrix proved so far:

- The picture codec is correct against a real peer: a peer decodes our stream and
  we decode theirs, at 1280×720, hundreds of frames per run.
- The session handshake is accepted by the reference implementation, and we
  accept theirs.
- The one detail that mattered: a receiver must announce the current picture
  format in `ndi_enabled_streams` (`shq_skip_block` and `shq_short_dc`); without
  them a source answers in an older form and every frame is dropped. See
  `protocol/control.md` §3.7.


## 6. Beyond parity

These are the reasons to prefer this library even where the reference bindings
would do:

| Property | Why it matters | State |
|---|---|---|
| Opaque identifiers | The public API names no protocol; a source is a value, not a vendor string | done |
| `no_std` core | The same frame types work on a host with no operating system | done |
| Fixed-point colour path | Two independent renderers agree bit for bit | done |
| Vector colour conversion | The hot path is vectorised, with a scalar path proven equal | planned |
| Capture-driven conformance | Every protocol claim has a committed capture or a marked gap | workflow in place |
| Decoder fuzzing | A malformed stream is an error, never a panic | planned |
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
2. **Matrix second.** Every cell above, with the addressing mode recorded.
3. **Captures third.** Where a peer disagrees, the packet decides.
4. **No claim without a run.** A row moves to "done" only when a command that can
   be re-run proves it, and the command is written next to the row.
