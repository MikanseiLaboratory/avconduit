//! Passing media through a relay without decoding it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{
    AudioCodec, Codec, ConduitError, EncodedAudio, EncodedFrame, Event, Forwarded, Kinds, Receiver,
    ReceiverConfig, Sender, SenderConfig, forward_one,
};

/// A compressed picture crosses two sources and arrives byte for byte.
///
/// The bytes are deliberately not a valid access unit: a relay must not care what they
/// mean, and this proves it does not look.
#[test]
fn a_compressed_picture_crosses_a_relay_unchanged() {
    let upstream_source = Sender::create("Relay Upstream", Kinds::video(), SenderConfig::default())
        .expect("an upstream source");
    let upstream_port = upstream_source.port().expect("a port");
    let upstream = Receiver::open_at(
        &format!("127.0.0.1:{upstream_port}"),
        ReceiverConfig::default(),
    )
    .expect("an upstream receiver");

    let downstream_source =
        Sender::create("Relay Downstream", Kinds::video(), SenderConfig::default())
            .expect("a downstream source");
    let downstream_port = downstream_source.port().expect("a port");
    let downstream = Receiver::open_at(
        &format!("127.0.0.1:{downstream_port}"),
        ReceiverConfig::default(),
    )
    .expect("a downstream receiver");

    let bytes: Arc<[u8]> = vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f, 0x8b].into();
    let frame = EncodedFrame::new(Codec::H264, true, 640, 360, Arc::clone(&bytes));

    // The source has a media path once the receiver's opening sequence has arrived.
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        match upstream_source.send_encoded(frame.clone()) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the upstream source never became ready"
                );

                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the upstream source refused the picture: {error}"),
        }
    }

    let forwarded = forward_one(&upstream, &downstream_source, Duration::from_secs(10))
        .expect("the relay runs");

    assert_eq!(
        forwarded,
        Some(Forwarded::Encoded),
        "a compressed picture must be passed on, not decoded"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut received = None;

    while received.is_none() {
        assert!(
            Instant::now() < deadline,
            "nothing arrived on the far side of the relay"
        );

        if let Some(Event::Encoded(event)) = downstream.recv(Duration::from_millis(50)) {
            received = Some(event);
        }
    }

    let event = received.expect("an access unit");

    assert_eq!((event.width, event.height), (640, 360));
    assert_eq!(event.codec, Codec::H264);
    assert_eq!(
        event.data.as_ref(),
        bytes.as_ref(),
        "the bytes changed in transit"
    );
}

/// A compressed audio access unit crosses two sources without being decoded.
///
/// The bytes are deliberately not a valid AAC access unit: a relay must not care what
/// they mean, and this proves it does not look.
#[test]
fn a_compressed_audio_unit_crosses_a_relay_unchanged() {
    let kinds = Kinds::VIDEO | Kinds::AUDIO;
    let upstream_source = Sender::create("Audio Relay Upstream", kinds, SenderConfig::default())
        .expect("an upstream source");
    let upstream_port = upstream_source.port().expect("a port");
    let upstream = Receiver::open_at(
        &format!("127.0.0.1:{upstream_port}"),
        ReceiverConfig::default(),
    )
    .expect("an upstream receiver");

    let downstream_source =
        Sender::create("Audio Relay Downstream", kinds, SenderConfig::default())
            .expect("a downstream source");
    let downstream_port = downstream_source.port().expect("a port");
    let downstream = Receiver::open_at(
        &format!("127.0.0.1:{downstream_port}"),
        ReceiverConfig::default(),
    )
    .expect("a downstream receiver");

    let bytes: Arc<[u8]> = vec![0x21, 0x10, 0x05, 0xFF, 0x00, 0x80, 0x00].into();
    let unit = EncodedAudio::new(AudioCodec::Aac, 1024, 2, 48_000, Arc::clone(&bytes))
        .with_pts(Duration::from_millis(1_700_000_000_000));

    // The source has a media path once the receiver's opening sequence has arrived.
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        match upstream_source.send_encoded_audio(unit.clone()) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the upstream source never became ready"
                );

                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("the upstream source refused the audio: {error}"),
        }
    }

    let forwarded = forward_one(&upstream, &downstream_source, Duration::from_secs(10))
        .expect("the relay runs");

    assert_eq!(
        forwarded,
        Some(Forwarded::EncodedAudio),
        "a compressed audio unit must be passed on, not decoded"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut received = None;

    while received.is_none() {
        assert!(
            Instant::now() < deadline,
            "nothing arrived on the far side of the relay"
        );

        if let Some(Event::EncodedAudio(event)) = downstream.recv(Duration::from_millis(50)) {
            received = Some(event);
        }
    }

    let event = received.expect("an audio access unit");

    assert_eq!(event.codec, AudioCodec::Aac);
    assert_eq!(
        (event.samples, event.channels, event.rate),
        (1024, 2, 48_000)
    );
    assert_eq!(
        event.data.as_ref(),
        bytes.as_ref(),
        "the bytes changed in transit"
    );
    assert_eq!(event.pts, unit.pts, "the timestamp changed in transit");
}
