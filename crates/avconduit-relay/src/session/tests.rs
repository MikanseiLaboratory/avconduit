//! End-to-end tests that need no external peer.
//!
//! The loopback test binds our own source to a kernel-chosen port on the loopback
//! interface, connects our own receiver to it, sends one picture and checks that it
//! comes back through the codec. It is the only test in this crate that exercises
//! the handshake in both directions at once.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit_core::{
    AudioFrame, ConduitError, Event, MediaSink, MediaSource, PixelFormat, SampleFormat, State,
    VideoFrame,
};

use super::receiver::Receiver;
use super::sender::Sender;

/// How long the test waits for each stage of the session.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How often the test re-checks a stage that has not finished yet.
const POLL: Duration = Duration::from_millis(5);

/// A mid-grey RGBA frame of `width` × `height`.
fn mid_grey(width: u32, height: u32) -> VideoFrame {
    let pixels = vec![128u8; (width as usize) * (height as usize) * 4];

    VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(pixels.into_boxed_slice()),
    )
    .expect("a well formed frame")
}

#[test]
fn loopback_sends_and_receives_one_mid_grey_picture() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver =
        Receiver::connect(&sender.local_addr().to_string()).expect("connect the receiver");

    // The media path exists once the source has parsed the receiver's
    // ndi_enabled_streams (§4.3, step 6).
    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let frame = mid_grey(64, 16);
    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_video(&frame) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the picture"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send: {error}"),
        }
    }

    let deadline = Instant::now() + TIMEOUT;
    let mut picture = None;

    while picture.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(!remaining.is_zero(), "no picture arrived");

        match receiver.recv(remaining) {
            Some(Event::Video(frame)) => picture = Some(frame),
            Some(Event::State(state)) => {
                assert_ne!(
                    state,
                    State::Disconnected,
                    "the session ended before a picture arrived"
                );
            }
            Some(other) => {
                let _ = other;
            }
            None => {}
        }
    }

    let picture = picture.expect("a picture");
    let width = picture.width();
    let height = picture.height();

    assert_eq!(width, 64);
    assert_eq!(height, 16);
    assert_eq!(picture.format(), PixelFormat::Rgba8);

    // The codec's encoder turns 128 in every channel into limited-range luma 126
    // (`video.md` §2.2), and converting that back to RGB gives 128 again. SHQ2 has
    // no alpha plane, so the receiver's frame is opaque.
    for pixel in picture.data().as_chunks::<4>().0 {
        assert_eq!(pixel, &[128, 128, 128, 0xFF]);
    }

    let statistics = receiver.statistics();

    assert_eq!(statistics.video.frames, 1);
    assert_eq!(statistics.video.dropped, 0);
    assert_eq!(sender.statistics().video.frames, 1);
}

#[test]
fn a_source_with_no_receiver_reports_backpressure() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");

    assert!(matches!(
        sender.send_video(&mid_grey(64, 16)),
        Err(ConduitError::Backpressure)
    ));
}

#[test]
fn a_closed_source_is_reported_as_a_clean_end() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver =
        Receiver::connect(&sender.local_addr().to_string()).expect("connect the receiver");
    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    // Closing the source shuts its socket down between frames, which is the clean
    // end of control.md §4.4.
    sender.close();

    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never reported the clean end"
        );

        match receiver.recv(remaining) {
            Some(Event::State(State::Disconnected)) => break,
            Some(_) => {}
            None => panic!("the receiver ended without reporting a disconnected state"),
        }
    }
}

/// Sends one audio block over the same connection and reads it back.
///
/// The block deliberately mixes an active channel with a silent one: the silent
/// channel must occupy no payload bytes and come back as silence, which is the rule
/// that makes an audio block's length depend on its content (`audio.md` §3.3).
#[test]
fn loopback_carries_audio_alongside_the_picture() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver =
        Receiver::connect(&sender.local_addr().to_string()).expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let samples = 96usize;
    let mut data = Vec::with_capacity(samples * 8);

    for frame in 0..samples {
        let left = (frame as f32 / samples as f32) * 0.5;

        data.extend_from_slice(&left.to_le_bytes());
        data.extend_from_slice(&0.0f32.to_le_bytes());
    }

    let block = AudioFrame::new(48_000, 2, SampleFormat::F32, data.into()).expect("an audio block");

    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_audio(&block) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the audio block"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send audio: {error}"),
        }
    }

    let deadline = Instant::now() + TIMEOUT;
    let mut block = None;

    while block.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered the audio block"
        );

        if let Some(Event::Audio(received)) = receiver.recv(remaining) {
            block = Some(received);
        }
    }

    let received = block.expect("an audio block");

    assert_eq!(received.rate(), 48_000);
    assert_eq!(received.channels(), 2);
    assert_eq!(received.samples(), samples);
    assert_eq!(received.sample_format(), SampleFormat::F32);

    let floats: Vec<f32> = received
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();

    // The silent channel stays silent, byte for byte.
    for frame in floats.as_chunks::<2>().0 {
        assert_eq!(frame[1], 0.0);
    }

    // The signal channel comes back within one 16-bit step of where it started.
    for (frame, pair) in floats.as_chunks::<2>().0.iter().enumerate() {
        let sent = (frame as f32 / samples as f32) * 0.5;

        assert!(
            (pair[0] - sent).abs() < 1.0 / 16_000.0,
            "sample {frame} is {} but should be {sent}",
            pair[0]
        );
    }
}
