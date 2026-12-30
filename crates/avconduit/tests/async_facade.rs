//! The async wrappers wake up when a transport has news, keep events of other
//! kinds, and give up rather than hang when nothing arrives.

#![cfg(feature = "tokio")]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use avconduit::{
    AsyncReceiver, AsyncSender, ConduitError, Event, Kinds, PixelFormat, SampleFormat, SourceId,
    Statistics, Transport, VideoFrame,
};
use avconduit_core::{AudioFrame, MediaSink, MediaSource, Metadata, Notifier};

fn picture() -> VideoFrame {
    VideoFrame::new(PixelFormat::Rgba8, 2, 2, vec![0u8; 16].into()).expect("a frame")
}

fn audio() -> AudioFrame {
    AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0u8; 8].into()).expect("audio")
}

#[derive(Default)]
struct FakeSource {
    events: Mutex<VecDeque<Event>>,
    wake: Mutex<Option<Arc<dyn Notifier>>>,
}

impl FakeSource {
    fn push(&self, event: Event) {
        self.events.lock().expect("events").push_back(event);

        if let Some(wake) = self.wake.lock().expect("wake").as_ref() {
            wake.notify();
        }
    }
}

impl MediaSource for FakeSource {
    fn recv(&self, _timeout: Duration) -> Option<Event> {
        self.events.lock().expect("events").pop_front()
    }

    fn set_tally(&self, _on: bool) -> Result<(), ConduitError> {
        Ok(())
    }

    fn statistics(&self) -> Statistics {
        Statistics::default()
    }

    fn supports_notifier(&self) -> bool {
        true
    }

    fn set_notifier(&self, notifier: Arc<dyn Notifier>) {
        *self.wake.lock().expect("wake") = Some(notifier);
    }
}

#[derive(Default)]
struct FakeSink {
    open: Mutex<bool>,
    sent: Mutex<u32>,
    wake: Mutex<Option<Arc<dyn Notifier>>>,
}

impl MediaSink for FakeSink {
    fn send_video(&self, _frame: &VideoFrame) -> Result<(), ConduitError> {
        if *self.open.lock().expect("open") {
            *self.sent.lock().expect("sent") += 1;

            Ok(())
        } else {
            Err(ConduitError::Backpressure)
        }
    }

    fn send_audio(&self, _frame: &AudioFrame) -> Result<(), ConduitError> {
        Err(ConduitError::Unsupported("audio"))
    }

    fn set_metadata(&self, _metadata: &Metadata) -> Result<(), ConduitError> {
        Ok(())
    }

    fn statistics(&self) -> Statistics {
        Statistics::default()
    }

    fn supports_notifier(&self) -> bool {
        true
    }

    fn set_notifier(&self, notifier: Arc<dyn Notifier>) {
        *self.wake.lock().expect("wake") = Some(notifier);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_receiver_is_woken() {
    let source = Arc::new(FakeSource::default());
    let receiver = AsyncReceiver::from_source(
        Arc::clone(&source) as Arc<dyn MediaSource>,
        SourceId::new(Transport::Relay, 1, "test source"),
    );

    let producer = tokio::spawn({
        let source = Arc::clone(&source);

        async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            source.push(Event::Video(picture()));
        }
    });

    let event = receiver.recv(Duration::from_secs(2)).await;

    assert!(matches!(event, Some(Event::Video(_))));
    producer.await.expect("producer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quiet_receiver_gives_up() {
    let source = Arc::new(FakeSource::default());
    let receiver = AsyncReceiver::from_source(
        Arc::clone(&source) as Arc<dyn MediaSource>,
        SourceId::new(Transport::Relay, 2, "quiet source"),
    );

    assert!(receiver.recv(Duration::from_millis(50)).await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn asking_for_video_keeps_audio() {
    let source = Arc::new(FakeSource::default());
    let receiver = AsyncReceiver::from_source(
        Arc::clone(&source) as Arc<dyn MediaSource>,
        SourceId::new(Transport::Relay, 3, "both"),
    );

    source.push(Event::Audio(audio()));

    assert!(
        receiver
            .recv_video(Duration::from_millis(30))
            .await
            .is_none()
    );
    assert!(matches!(
        receiver.recv(Duration::from_millis(30)).await,
        Some(Event::Audio(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sender_waits_out_backpressure() {
    let sink = Arc::new(FakeSink::default());
    let sender = AsyncSender::from_sink(
        Arc::clone(&sink) as Arc<dyn MediaSink>,
        "test source",
        Kinds::video(),
        Transport::Relay,
    );

    let opener = tokio::spawn({
        let sink = Arc::clone(&sink);

        async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            *sink.open.lock().expect("open") = true;

            if let Some(wake) = sink.wake.lock().expect("wake").as_ref() {
                wake.notify();
            }
        }
    });

    sender.send_video(picture()).await.expect("accepted");
    opener.await.expect("opener");

    assert_eq!(*sink.sent.lock().expect("sent"), 1);
}

/// Waits until the async source reports `expected` and the async receiver has
/// read the same tally echo through both `PeerInfo` and `AsyncReceiver::tally_state`.
#[cfg(feature = "relay")]
async fn wait_for_async_tally(
    sender: &AsyncSender,
    receiver: &AsyncReceiver,
    expected: avconduit::TallyState,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

    loop {
        let peer = receiver.peer_info();

        if sender.tally_state() == expected
            && peer.as_ref().is_some_and(|info| {
                info.on_program == expected.program && info.on_preview == expected.preview
            })
        {
            assert_eq!(receiver.tally_state(), expected);

            return;
        }

        assert!(
            tokio::time::Instant::now() < deadline,
            "the async facade never saw the tally {expected:?}: source {:?}, peer {peer:?}",
            sender.tally_state()
        );

        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The async wrappers expose the same independent program and preview tally as
/// the blocking facade (`control.md` §3.7).
#[cfg(feature = "relay")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_async_facade_sets_and_reads_program_and_preview_tally() {
    use avconduit::{ReceiverConfig, ReconnectPolicy, SenderConfig, TallyState};

    let sender = AsyncSender::create(
        "Async Tally Source",
        Kinds::video(),
        SenderConfig::default(),
    )
    .await
    .expect("create the async source");
    let port = sender.sender().port().expect("the source listens");
    let receiver = AsyncReceiver::open(
        SourceId::address(Transport::Relay, format!("127.0.0.1:{port}")),
        ReceiverConfig {
            reconnect: ReconnectPolicy::None,
            ..ReceiverConfig::default()
        },
    )
    .await
    .expect("connect the async receiver");

    assert_eq!(sender.tally_state(), TallyState::OFF);
    assert_eq!(receiver.tally_state(), TallyState::OFF);

    receiver
        .set_tally_state(false, true)
        .expect("set the preview tally");
    wait_for_async_tally(&sender, &receiver, TallyState::new(false, true)).await;

    receiver
        .set_tally_state(true, true)
        .expect("set both tallies");
    wait_for_async_tally(&sender, &receiver, TallyState::new(true, true)).await;

    // The existing one-flag call still means program on and preview off.
    receiver.set_tally(true).expect("set the program tally");
    wait_for_async_tally(&sender, &receiver, TallyState::new(true, false)).await;

    receiver.set_tally(false).expect("clear the program tally");
    wait_for_async_tally(&sender, &receiver, TallyState::OFF).await;
}
