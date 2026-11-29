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
