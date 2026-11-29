//! Sending from a thread that cannot wait for the network.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{
    AudioCodec, Completion, ConduitError, EncodedAudio, Event, Kinds, PixelFormat, QueuedSender,
    Receiver, ReceiverConfig, Sender, SenderConfig, VideoFrame,
};

fn grey(width: u32, height: u32) -> VideoFrame {
    let data: Arc<[u8]> = vec![128u8; (width * height * 4) as usize].into();

    VideoFrame::new(PixelFormat::Rgba8, width, height, data).expect("a well formed frame")
}

/// Frames handed to a queued sender are confirmed only once they are on the wire, and
/// the far side receives all of them in order.
#[test]
fn queued_frames_are_confirmed_and_delivered() {
    let source =
        Sender::create("Queued", Kinds::video(), SenderConfig::default()).expect("a source");
    let port = source.port().expect("a port");
    let receiver = Receiver::open_at(&format!("127.0.0.1:{port}"), ReceiverConfig::default())
        .expect("a receiver");

    let mut queued = QueuedSender::new(source, 8);

    // Until the receiver's opening sequence has arrived there is no path, and the
    // submission is refused rather than queued forever.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut submissions = Vec::new();

    while submissions.len() < 3 {
        match queued.submit_video(grey(64, 16)) {
            Ok(submission) => submissions.push(submission),
            Err(ConduitError::Backpressure) => {
                assert!(Instant::now() < deadline, "the source never accepted work");

                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the queued sender refused the frame: {error}"),
        }
    }

    for submission in &submissions {
        let completion = queued
            .wait(*submission, Duration::from_secs(10))
            .expect("the sender is open");

        assert_eq!(
            completion,
            Some(Completion::Sent),
            "a queued frame was not confirmed"
        );
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pictures = 0;

    while pictures < submissions.len() {
        assert!(
            Instant::now() < deadline,
            "the receiver saw {pictures} of {} queued frames",
            submissions.len()
        );

        if let Some(avconduit::Event::Video(frame)) = receiver.recv(Duration::from_millis(100)) {
            assert_eq!((frame.width(), frame.height()), (64, 16));
            pictures += 1;
        }
    }

    // Every submission number is distinct and increasing.
    for pair in submissions.windows(2) {
        assert!(pair[0] < pair[1], "submission numbers must increase");
    }

    queued.close();
}
/// A compressed audio unit can be queued, confirmed and delivered the same way.
#[test]
fn a_queued_audio_unit_is_confirmed_and_delivered() {
    let source = Sender::create(
        "Queued audio",
        Kinds::video() | Kinds::AUDIO,
        SenderConfig::default(),
    )
    .expect("a source");
    let port = source.port().expect("a port");
    let receiver = Receiver::open_at(&format!("127.0.0.1:{port}"), ReceiverConfig::default())
        .expect("a receiver");

    let queued = QueuedSender::new(source, 8);

    let bytes: Arc<[u8]> = vec![0x21, 0x10, 0x05, 0x44].into();
    let unit = EncodedAudio::new(AudioCodec::Aac, 1024, 2, 48_000, Arc::clone(&bytes));

    let deadline = Instant::now() + Duration::from_secs(10);
    let submission = loop {
        match queued.submit_encoded_audio(unit.clone()) {
            Ok(submission) => break submission,
            Err(ConduitError::Backpressure) => {
                assert!(Instant::now() < deadline, "the source never accepted work");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the queued sender refused the unit: {error}"),
        }
    };

    assert_eq!(
        queued
            .wait(submission, Duration::from_secs(10))
            .expect("open"),
        Some(Completion::Sent)
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut received = None;

    while received.is_none() {
        assert!(Instant::now() < deadline, "nothing arrived");

        if let Some(Event::EncodedAudio(unit)) = receiver.recv(Duration::from_millis(50)) {
            received = Some(unit);
        }
    }

    let unit = received.expect("a unit");

    assert_eq!(unit.codec, AudioCodec::Aac);
    assert_eq!((unit.samples, unit.channels, unit.rate), (1024, 2, 48_000));
    assert_eq!(unit.data.as_ref(), bytes.as_ref());
}
