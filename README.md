# avconduit

One library for media that travels over IP.

`avconduit` puts video and audio that are carried on a network behind a single,
small API: find what is out there, publish a named source, read from what you
found. Which transport a source uses is a property of the source, not something
the application has to track.

```rust
use avconduit::{Discovery, DiscoveryConfig, Receiver, ReceiverConfig};

let discovery = Discovery::new(DiscoveryConfig::default())?;
discovery.refresh()?;

for source in discovery.sources() {
    println!("{} ({})", source.name, source.kinds);
}

let source = discovery.sources().into_iter().find(|s| s.has_video()).unwrap();
let receiver = Receiver::open(source.id, ReceiverConfig::default())?;
```

Publishing is the mirror image:

```rust
use avconduit::{Kinds, Sender, SenderConfig, VideoFrame};

let sender = Sender::create("Program", Kinds::video(), SenderConfig::default())?;
sender.send_video(frame)?;
```

## What a source carries

| Piece | How it travels |
|---|---|
| Pictures | Encoded by the transport, or handed over already encoded by the caller |
| Colour and depth | A picture can say which primaries, transfer, matrix, range and bit depth it uses; a receiver converts with them and can tell a stated default from a source that said nothing |
| Audio | Block-scaled 16-bit, or the lossless float payload the caller can ask for; float or 16-bit at the API, one connection with the picture |
| Compressed payloads | Pictures and audio the caller encoded itself are wrapped and delivered untouched, and can be relayed without decoding |
| Metadata | A document per publish, delivered to the receiver's loop |
| Tally | Combined across every receiver and pushed back to all of them |
| Capabilities | The source says what it can do; the receiver's caller can read it |
| Reduced stream | A receiver can ask a running source for the half-size stream and ask for the full one again |

A relay or a gateway does not need to understand the media it carries:
`forward_one` moves the next picture, compressed picture or audio block from a
receiver to a sender, passing compressed payloads on as they arrived.

A source can also be a **pointer**: it answers every receiver with the address of
the source that really carries the media, and the receiver follows it, up to a
bounded number of hops.
## Design

- **One facade.** Applications depend on `avconduit` only. The transports live
  behind it and are selected with Cargo features.
- **Opaque sources.** A `SourceId` carries the transport and its locator
  privately. Nothing in the public API mentions a protocol.
- **No copies in the hot path.** Frames are handed over as `Arc<[u8]>`, and a
  decoded picture is converted exactly once: into the frame the ordinary loop
  receives, or straight into a buffer the caller reuses with
  `Receiver::recv_video_into`. The decoder's own plane scratch is still allocated
  per picture and is not pooled.
- **Errors are values.** Nothing in the library panics on network input, blocks
  the caller's thread, or prints. State changes arrive as `Event::State`.
- **Explicit discovery.** `refresh()` is a call you make, not a hidden timer, so
  the cost of a sweep is visible at the call site. The same API browses a central
  registry when a network has no multicast, and publishes there too.

## Runtimes

The choice of runtime never reaches the wire: the same transport code serves a
blocking loop and an async task.

| Build | What you get |
|---|---|
| default (`std`) | `Discovery`, `Sender`, `Receiver` — own threads, never blocking the caller |
| `async` feature (`tokio`, `async-std` or `smol` for a runtime) | `AsyncDiscovery`, `AsyncSender`, `AsyncReceiver` — the same objects behind futures, on any executor |
| `avconduit-core` with `--no-default-features` | `no_std` + `alloc` types, for an embedded host to build on |

```rust
use avconduit::{AsyncDiscovery, AsyncReceiver, DiscoveryConfig, ReceiverConfig};

let mut discovery = AsyncDiscovery::new(DiscoveryConfig::default()).await?;
discovery.refresh().await?;

let source = discovery.sources().into_iter().find(|s| s.has_video()).unwrap();
let receiver = AsyncReceiver::open(source.id, ReceiverConfig::default()).await?;
let frame = receiver.recv_video(Duration::from_millis(500)).await;
```

The async wrappers do not poll. A transport that can wake a waiter says so, the
wrapper hands it a `Notifier`, and the transport calls it from its own thread the
moment an event is ready — so a receiver parked on a quiet source costs nothing.
A transport that cannot is handled by running the blocking call on a thread of its
own instead. The wrappers name no executor, so the same types run on `tokio`,
`async-std`, `smol` or anything else that polls `std` futures. Bare-metal
(`embassy`) is not supported today; [`docs/async.md`](docs/async.md) states
exactly what stands in the way and what is already in place.

## Crates

| Crate | Role |
|---|---|
| `avconduit` | The facade an application uses |
| `avconduit-core` | Frames, source identity, capabilities, statistics, colour kernels, vector detection, the interfaces the transports implement |
| `avconduit-net` | Service discovery, sockets, the bounded hand-off between threads |
| `avconduit-relay` | The local-network video transport |
| `avconduit-endpoint` | The audio-network transport |
| `avconduit-ptp` | The shared clock the audio transport depends on |

## Status

| Area | State |
|---|---|
| Public API, frames, statistics, configuration | done |
| Colour conversion, 8-bit planar and 10-bit 4:2:2, with tests | done; the vector path is byte-identical to the scalar one |
| Session: discovery, connect, video, audio, metadata, tally, capabilities, reconnection | done |
| Central registry: sources register with it, browsers query it, finders are pushed updates | done |
| Several receivers at once, up to 64 sessions and 16 per address | done |
| Compressed pictures and audio both ways, and relaying them without decoding | done |
| Queued sending that confirms when a frame reaches the wire | done |
| Colour and bit-depth description on the wire, and conversion that honours it | done (the depth is a declaration: pictures are still reconstructed at 8 bits) |
| Reduced stream on request, and the full one back again | done |
| Routing: a source points a receiver at the source that carries the media | done |
| Monitor role: devices advertise their status, monitors subscribe and are pushed changes | done, except the trust layer of the same protocol |
| Capture regression | harness runs on two checked-in synthetic fixtures; it waits for a captured one |
| `no_std` core (`avconduit-core`, no default features) | done |
| Compatibility against the reference bindings, both directions, picture and audio | verified on hardware |
| Audio-network transport | interface only |
| Clock synchronisation | interface only |

The examples compile and run today.
## Building

Rust 1.97 or newer. Nothing outside the standard library is needed on Windows;
the default build pulls no C dependencies.

```sh
cargo build --workspace --all-targets
cargo test --workspace
cargo test --workspace --all-features
cargo run -p avconduit --example discover
cargo run -p avconduit --example send
cargo run -p avconduit --example receive
cargo run -p avconduit --features tokio --example async_receive
```

### The bridge example

`crates/avconduit/examples/bridge.rs` is a runnable tour of the path another
project follows when it replaces its own capture SDK bindings with this library:
discovery, receive (video, audio, peer information), a quality change on a session
that stays open, tally, and a short synthetic send loop that connects a receiver of
its own.

```sh
cargo run -p avconduit --example bridge
cargo run -p avconduit --example bridge -- --quality reduced
cargo run -p avconduit --example bridge -- --quality full --source "STUDIO"
```

Without `--source` it opens the first discovered source that carries video; without
`--quality` it only reports what arrives. With `--quality` it prints the picture
size before and after the request together with the reconnect count, so a source
that honours the change is visible without the session being reopened. The send
half runs even when discovery finds nothing.

## Checks

```sh
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo run -p xtask -- lint-names
cargo build -p avconduit-core --no-default-features
```

`lint-names` walks the shipped surface and fails if a name that identifies the
protocol, its vendor or its origin has crept in. Strings the wire format
requires live in a `wire` module and are exempt.

## Tests

| Command | What it proves |
|---|---|
| `cargo test --workspace --all-features` | The library's own behaviour, including the loopback session |
| `cargo test -p avconduit-relay --lib session::media` | multi-TCP, UDP/FEC and multicast framing primitives |
| `cargo test -p avconduit-relay --lib session::tests` | Session loopback tests, including the opt-in multi-TCP, UDP unicast and multicast carriers |
| `cargo test -p avconduit-relay --test properties` | Parsers never panic on arbitrary input; round trips close |
| `cargo test -p avconduit-relay --test fuzz_corpus` | Mutated streams are refused, never a panic, on every platform |
| `cargo test -p avconduit-core --test properties` | Frame validation and the colour kernel hold on arbitrary input |
| `cargo test -p avconduit-relay --test captures` | A captured picture still decodes to the picture it should, or the run names the fixture and the shortfall |
| `cargo test -p avconduit --test runtimes` | The same async scenario under each of the three executors |
| `cargo test --manifest-path interop/Cargo.toml -- --test-threads=1` | Compatibility with the reference bindings, in both directions |
| see [`fuzz/README.md`](fuzz/README.md) | Coverage-guided fuzzing of the network-facing parsers (Linux, in CI) |

The `interop` package is a separate workspace on purpose: it needs a proprietary
runtime to build, while the library's own suite must build anywhere. Its three tests
skip themselves when the runtime is missing, so a machine without it reports a skip
rather than a pass that proves nothing.


## Performance

The connection's per-frame paths have a benchmark:

```text
cargo bench -p avconduit-relay --bench paths
```

The codec's own benchmarks moved with the implementation to the
[`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate: `cargo bench` there runs
`benches/codec.rs`. The codec rows below were measured before the implementation
moved, and that bench reproduces them.

Measured on one desktop machine (1920×1080, the layout the session encodes unless a caller
asks for another):

| path | before | after |
|---|---|---|
| encode, middle quality | 242 ms | **1.9 ms** |
| encode, high quality | 302 ms | **5.6 ms** |
| decode, middle quality | 18.0 ms | **1.4 ms** |
| decode, high quality | 362 ms | **4.6 ms** |
| RGBA to planes (`picture_from_rgba`) | 25.2 ms | **2.7 ms** |
| colour planes to RGBA, opaque | 1.75 ms | **1.17 ms** |
| colour planes to RGBA, with alpha | 7.99 ms | **1.32 ms** |
| scramble, scheme A | 2.98 ms | **1.05 ms** |
| descramble, scheme A | 3.79 ms | **1.62 ms** |
| audio block encode | 3.65 µs | **2.61 µs** |
| audio block decode | 1.62 µs | **0.79 µs** |

What changed: the variable-length code lookup and the transform basis were precomputed
instead of being searched or computed per coefficient; the plane conversion and the
quantisation run as AVX2 kernels when the machine has them, with the scalar definitions kept
as the reference those kernels are tested against; a picture is split into row bands across up
to sixteen scoped threads, which is skipped for small pictures; and the audio and scrambling
loops no longer copy each word through the stack.

The encoded bitstream and the decoded pictures are unchanged, byte for byte: the tests that
compare each vector kernel against its scalar definition run over odd geometries, borders and
padding, and the checksums of the benchmark payloads were compared against the previous tree.

Threads per picture are a deliberate trade: the bands make a 1080p picture several times
faster while it is large enough to pay for the hand-off, and small pictures stay on one
thread. An application that would rather keep its own thread pool can call the single-band
functions directly.
## Specifications

How each claim in the status table is checked, and which ones are not, is in [docs/verification.md](docs/verification.md).

The wire formats are documented in [`docs/protocol`](docs/protocol/README.md),
written from packet captures, public standards and observed behaviour of
commercial peers. Each document separates what is confirmed from what is still
an open question.

## Licence

MIT OR Apache-2.0, at your option. The full texts are in [`LICENSE-MIT`](LICENSE-MIT) and
[`LICENSE-APACHE`](LICENSE-APACHE).

The intra picture codec is the separate [shq](https://github.com/MikanseiLaboratory/shq-rs) crate
under the same terms; this workspace keeps the wire framing and the transport around it.
