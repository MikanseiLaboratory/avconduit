//! One end-to-end scenario, run on every executor this crate knows about.
//!
//! The scenario is written once, as a plain `async fn`, and each runtime only
//! supplies the entry point that drives it. If a wrapper ever grew a
//! runtime-specific assumption, one of these tests would stop compiling or stop
//! finishing; that is the point of writing the scenario once.

#![cfg(any(feature = "tokio", feature = "async-std", feature = "smol"))]

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use avconduit::{
    AsyncDiscovery, AsyncReceiver, AsyncSender, DiscoveryConfig, DiscoveryEvent, Kinds,
    PixelFormat, ReceiverConfig, SenderConfig, VideoFrame,
};
use futures_timer::Delay;

/// How long a freshly announced source may take to show up in the browser.
const DISCOVERY_BUDGET: Duration = Duration::from_secs(15);

/// How long the picture may take to come back through the session.
const PICTURE_BUDGET: Duration = Duration::from_secs(5);

/// Whether a scenario currently holds the process-wide turnstile.
static BUSY: AtomicBool = AtomicBool::new(false);

/// A picture small enough that the transport never has to split it.
fn picture() -> VideoFrame {
    VideoFrame::new(PixelFormat::Rgba8, 2, 2, vec![0u8; 16].into()).expect("a frame")
}

/// Takes the process-wide turnstile, sleeping rather than spinning when another
/// scenario has it.
///
/// `cargo test` may run the three entry points at the same time in one process,
/// and the discovery machinery underneath is one responder per process; letting
/// the scenarios overlap makes the browser drop announcements. Taking turns is a
/// property of the test harness, not of the library.
async fn take_turn() -> Turn {
    while BUSY.swap(true, Ordering::Acquire) {
        Delay::new(Duration::from_millis(10)).await;
    }

    Turn
}

/// Releases the turnstile when the scenario ends.
struct Turn;

impl Drop for Turn {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

/// Races `work` against a clock that names no executor.
async fn with_timeout<F>(limit: Duration, work: F) -> Option<F::Output>
where
    F: Future,
{
    let mut work = pin!(work);
    let mut timer = pin!(Delay::new(limit));

    poll_fn(|cx| {
        if let Poll::Ready(value) = work.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }

        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Publishes a source, finds it through discovery, reads a picture back and sees
/// the discovery stream report it.
async fn the_scenario(runtime: &str) {
    let _turn = take_turn().await;

    // The name is unique per process and per runtime: the three entry points may
    // run at the same time in one test binary, and every discovery sees every
    // announcement on the machine, including the other tests'.
    let name = format!("Async Probe {runtime} {}", std::process::id());

    let mut discovery = AsyncDiscovery::new(DiscoveryConfig {
        endpoint: false,
        ..DiscoveryConfig::default()
    })
    .await
    .expect("discovery starts");

    let sender = AsyncSender::create(name.clone(), Kinds::video(), SenderConfig::default())
        .await
        .expect("the source is published");

    // The browser resolves on its own schedule, so sweep until our own
    // announcement comes back. The pause is executor-agnostic and does not block
    // a worker thread.
    let started = Instant::now();

    let source = loop {
        discovery.refresh().await.expect("a sweep succeeds");

        if let Some(source) = discovery
            .sources()
            .into_iter()
            .find(|source| source.name.contains(&name))
        {
            break source;
        }

        assert!(
            started.elapsed() < DISCOVERY_BUDGET,
            "the source did not appear in discovery"
        );

        Delay::new(Duration::from_millis(50)).await;
    };

    let receiver = AsyncReceiver::open(source.id.clone(), ReceiverConfig::default())
        .await
        .expect("the receiver connects");

    sender
        .send_video(picture())
        .await
        .expect("the picture is accepted");

    let frame = receiver
        .recv_video(PICTURE_BUDGET)
        .await
        .expect("the picture arrives");

    assert_eq!((frame.width(), frame.height()), (2, 2));

    // The stream is fed by a thread of its own, so the event may lag the sweep
    // that produced it; there is nothing left to poll for, only to await.
    let appeared = with_timeout(DISCOVERY_BUDGET, async {
        loop {
            match discovery
                .next_event()
                .await
                .expect("the discovery stream stays open")
            {
                DiscoveryEvent::Added(seen) if seen.id == source.id => break seen,
                _ => {}
            }
        }
    })
    .await
    .expect("the discovery stream reports our source");

    assert_eq!(appeared.name, source.name);
    assert_eq!(appeared.id, source.id);
}

#[cfg(feature = "tokio")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_scenario_runs_on_tokio() {
    the_scenario("tokio").await;
}

#[cfg(feature = "async-std")]
#[async_std::test]
async fn the_scenario_runs_on_async_std() {
    the_scenario("async-std").await;
}

#[cfg(feature = "smol")]
#[test]
fn the_scenario_runs_on_smol() {
    smol::block_on(the_scenario("smol"));
}
