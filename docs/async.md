# Runtimes

`avconduit` is built so that the choice of runtime does not reach the wire: the
same transport code serves a blocking loop and an async task, and the timing
cannot fork between them.

## Three layers, three answers

| Layer | Runtime | What it needs |
|---|---|---|
| `avconduit-core` | none | `no_std` + an allocator; no thread, no socket, no clock |
| `avconduit-net`, `avconduit-relay`, `avconduit-endpoint` | `std` | threads and blocking sockets |
| `avconduit` | `std` | plus, with the `async` feature, task wakeups on any executor |

### Blocking (`std`)

The default. Every transport runs its own threads; `recv` waits with a timeout,
`sends` never block the caller. This is the shape the design was drawn for, and
it is what the transports implement.

### Any executor: `async`, `tokio`, `async-std`, `smol`

The wrappers are written against `std::future` and `std::task::Waker`, not
against a particular runtime. The same `AsyncDiscovery`, `AsyncSender` and
`AsyncReceiver` run under `tokio`, `async-std`, `smol`, or any other executor
that polls `std` futures; the type names and method signatures do not change
with the runtime.

`async` is the implementation and the two small pieces it needs. The three
runtime features are conveniences that enable `async` and also make the
matching crate available, which is what the examples and the tests use:

```toml
avconduit = { path = "…", features = ["async"] }      # the wrappers, runtime-agnostic
avconduit = { path = "…", features = ["tokio"] }      # plus the tokio crate
avconduit = { path = "…", features = ["async-std"] }  # plus the async-std crate
avconduit = { path = "…", features = ["smol"] }       # plus the smol crate
```

An existing user of the `tokio` feature needs no change.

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

#### How a wakeup works

The wrappers never poll. A transport that can wake a waiter reports
`supports_notifier()`, the wrapper hands it a `Notifier`, and the transport
calls it from its own thread the moment an event is ready or a full send queue
has room. The `Notifier` implementation keeps a *notification flag* and the
waiting tasks' `Waker`s under one mutex. `notify()` sets the flag and wakes
every parked task; the waiter checks its queue and then parks by registering its
waker. Because both sides take the same lock, a notification that lands between
"check" and "park" is never lost: the waiter either sees the flag on its next
poll and checks again, or it registered first and is woken. There is no spin and
no polling interval, so a receiver parked on a quiet source costs nothing.

A transport that cannot wake a waiter still works: the wrapper falls back to
running the blocking call on a thread of its own. That costs a thread hop per
call, which is why the transports are expected to implement the notifier.

#### How a timeout works

Timeouts use the executor-agnostic timer from `futures-timer`, which sleeps on a
thread it owns and wakes the task waiting on it. `AsyncReceiver::recv`, the
typed receive helpers and the backpressure wait race their data future against
that timer, so a quiet source or a wedged send queue becomes a returned value
instead of a hang. No clock is read in a loop.

#### Blocking work

Work that is not on the media path — opening a session, sweeping for sources,
and the no-notifier fallback — runs on a plain `std::thread` started for that
call, and its result comes back over a one-slot channel. A panic inside that
thread closes the channel and is reported as `ConduitError::Transport` rather
than poisoning the executor.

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
2. **The async wrappers are `std`-based too.** They use `std::thread` for
   blocking work, `std::time`-backed timers and a channel; none of those is
   available on bare metal. The wrappers name no executor, but they do name
   `std`. An `embassy` build would need a second set of wrappers or a small
   `Waiter`/timer trait the wrappers are generic over.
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
`embassy` feature with wrappers that reuse `Notifier` instead of a `Waker`.
