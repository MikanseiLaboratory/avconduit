# Runtimes

`avconduit` is built so that the choice of runtime does not reach the wire: the
same transport code serves a blocking loop and an async task, and the timing
cannot fork between them.

## Three layers, three answers

| Layer | Runtime | What it needs |
|---|---|---|
| `avconduit-core` | none | `no_std` + an allocator; no thread, no socket, no clock |
| `avconduit-net`, `avconduit-relay`, `avconduit-endpoint` | `std` | threads and blocking sockets |
| `avconduit` | `std` | plus, with the `tokio` feature, task wakeups |

### Blocking (`std`)

The default. Every transport runs its own threads; `recv` waits with a timeout,
`sends` never block the caller. This is the shape the design was drawn for, and
it is what the transports implement.

### `tokio`

```toml
avconduit = { path = "…", features = ["tokio"] } # or "relay", "endpoint", "tokio"
```

```rust
use avconduit::{AsyncDiscovery, AsyncReceiver, DiscoveryConfig, ReceiverConfig};
use std::time::Duration;

let mut discovery = AsyncDiscovery::new(DiscoveryConfig::default()).await?;
discovery.refresh().await?;

if let Some(source) = discovery.sources().into_iter().find(|s| s.has_video()) {
    let receiver = AsyncReceiver::open(source.id, ReceiverConfig::default()).await?;

    if let Some(frame) = receiver.recv_video(Duration::from_millis(500)).await {
        println!("{}x{}", frame.width(), frame.height());
    }
}
```

How it stays cheap: the wrappers do not poll. A transport that can wake a waiter
reports `supports_notifier()`, the wrapper hands it a `Notifier`, and the
transport calls it from its own thread the moment an event is ready or a full
send queue has room. `tokio::sync::Notify` turns that into a task wake, so a
receiver parked on a quiet source consumes nothing.

A transport that cannot wake a waiter still works: the wrapper falls back to
running the blocking call on `tokio`'s blocking pool. That costs a thread hop per
call, which is why the transports are expected to implement the notifier.

Blocking work that is not on the media path — opening a session, sweeping for
sources — goes through `spawn_blocking` unconditionally, so a synchronous
discovery library never stalls a worker thread.

Backpressure is the one place where sync and async differ in meaning, and it is
deliberate:

- `Sender::send_video` returns `Backpressure` immediately; the caller decides.
- `AsyncSender::send_video` waits for room, and only gives up — returning
  `Backpressure` — after a few seconds, so a wedged transport becomes an error
  instead of a hang.

### Embassy / bare metal

Not supported today, and this is what stands in the way:

1. **The transports are `std`.** They use `std::net`/`socket2` and one thread per
   source. A bare-metal build needs a different socket layer (`smoltcp`,
   `edge-net`) and a different scheduling story.
2. **The async wrappers name `tokio`.** They use `tokio::sync::Notify` and
   `tokio::time`. An `embassy` build would need either a second set of wrappers
   or a small `Waiter` trait the wrappers are generic over.
3. **Allocation.** Frames are `Arc<[u8]>`. That requires an allocator and
   atomics; most embedded targets have the former but not always the latter.
4. **Discovery.** The mDNS wrapper is `std`-only by construction. A bare-metal
   build would need its own announcement code.

What is already in place, and why the path is not blocked:

- `avconduit-core` compiles with `--no-default-features`: `no_std` + `alloc`, with
  the OS error variant and the run-time vector probe gated behind `std`. Verify
  with `cargo build -p avconduit-core --no-default-features`.
- The wakeup seam (`avconduit_core::Notifier`) names no runtime. It is the one piece
  the async layer needs from a transport, and an `embassy` transport can
  implement it with an interrupt-safe waker.
- The public types are plain data: frames are shared buffers and `SourceId` is
  opaque, so nothing in the API assumes a heap layout beyond `alloc`.

The recommended order if embedded becomes a requirement: extract a socket trait
from `avconduit-net`, implement it over `edge-net` for a `no_std` build, then add an
`embassy` feature with wrappers that reuse `Notifier` instead of `Notify`.
