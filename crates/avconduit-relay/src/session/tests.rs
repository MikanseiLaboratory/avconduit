//! End-to-end tests that need no external peer.
//!
//! The loopback tests bind our own source to a kernel-chosen port on the loopback
//! interface, connect one or more of our own receivers to it, and check that the
//! opening sequence, the media fan-out and the session limits of `control.md` §2.2
//! behave as documented. They are the only tests in this crate that exercise the
//! handshake in both directions at once.

use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit_core::{
    AudioCodec, AudioFrame, BitDepth, Codec, ColorDescription, ColorMatrix, ColorMatrixKind,
    ColorPrimaries, ColorRange, ColorTransfer, ConduitError, EncodedAudio, EncodedFrame, Event,
    Kinds, KvmButtons, KvmEvent, MediaSink, MediaSource, Metadata, PictureInfo, PixelFormat,
    PlanarPicture, PlaneView, ReceiverConfig, ReconnectPolicy, RoutingTarget, SampleFormat, State,
    StreamQuality, TallyState, VideoFrame, planes_to_rgba8,
};

use super::encoder::{PictureEncoder, ShqEncoder};
use super::frame::{Connection, Limits, Wait};
use super::receiver::{MAX_ROUTING_HOPS, Receiver, RoutingRedirect};
use super::sender::{MAX_SESSIONS_PER_ADDRESS, Sender};
use super::xml;
use crate::wire::names;
use crate::wire::{Kind, kvm};

/// How long the test waits for each stage of the session.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How often the test re-checks a stage that has not finished yet.
const POLL: Duration = Duration::from_millis(5);

/// The largest channel difference allowed between the same picture sent as RGBA and in
/// one of the Y′CbCr input layouts.
///
/// The worst measured on the test pattern is 2 per channel: the input codes take an
/// 8-bit limited-range round trip before the codec sees them, so a code can land one
/// step either way, and the two encodes then differ by the codec's own rounding. Eight
/// leaves room on both sides and is still under 4% of the 0–255 range. The RGB orders
/// are compared at zero because their conversion only reorders channels.
const LAYOUT_TOLERANCE: u8 = 8;

/// A configuration that gives up when the session ends.
///
/// The default asks the receiver to reconnect, which is right for a product and wrong
/// for a test that asserts a terminal state.
fn no_reconnect() -> ReceiverConfig {
    ReceiverConfig {
        reconnect: ReconnectPolicy::None,
        ..ReceiverConfig::default()
    }
}

/// Builds the exact bytes of one empty element from the protocol's vocabulary.
///
/// The expected documents are spelled outside the writer under test, so a change to
/// the serialisation or to an attribute would be caught byte for byte.
fn documented_element(name: &str, attributes: &[(&str, &str)]) -> String {
    let mut out = format!("<{name}");

    for (key, value) in attributes {
        out.push_str(&format!(" {key}=\"{value}\""));
    }

    out.push_str("/>");
    out
}

/// The payload a text writer produces for `document`: the bytes and the terminating
/// NUL (`control.md` §3.3).
fn text_payload(document: &str) -> Vec<u8> {
    let mut payload = document.as_bytes().to_vec();

    payload.push(0);
    payload
}

/// Connects a bare receiver to `sender` and sends its identify element.
fn raw_peer(sender: &Sender) -> Connection {
    let stream = TcpStream::connect(sender.local_addr()).expect("connect a bare receiver");
    let mut connection =
        Connection::new(stream, Limits::DEFAULT).expect("configure the connection");

    connection
        .write_text(Kind::Control, &xml::identify("Raw receiver"))
        .expect("send the identify element");

    connection
}

/// Reads the next text container's payload, failing on any other outcome.
fn next_text_payload(connection: &mut Connection) -> Vec<u8> {
    match connection
        .read_frame_within(TIMEOUT)
        .expect("read a source frame")
    {
        Wait::Frame(frame) if frame.is_text() => frame.payload,
        other => panic!("expected a text frame, got {other:?}"),
    }
}

/// A source that does not accept remote input sends exactly the documents it sent
/// before that capability existed, byte for byte, and nothing extra (`kvm.md` §1.1).
#[test]
fn a_source_with_input_disabled_sends_its_documents_unchanged() {
    let sender = Sender::bind_named("127.0.0.1:0", "Probe Source").expect("bind the source");
    let mut peer = raw_peer(&sender);
    let expected = vec![
        text_payload(&documented_element(
            names::VERSION,
            &[
                (names::TEXT, "3"),
                (names::VIDEO, "7"),
                (names::AUDIO, "5"),
                (names::SDK, "6.3.2.0"),
                (names::PLATFORM, "OPENSRC"),
            ],
        )),
        text_payload(&documented_element(
            names::IDENTIFY,
            &[(names::NAME, "Probe Source")],
        )),
        text_payload(&documented_element(
            names::CAPABILITIES,
            &[(names::QUALITY_CHANGE_SLOW, "true")],
        )),
    ];
    let actual: Vec<Vec<u8>> = (0..expected.len())
        .map(|_| next_text_payload(&mut peer))
        .collect();

    assert_eq!(actual, expected, "the source's documents changed");

    assert_eq!(
        peer.read_frame_within(Duration::from_millis(150))
            .expect("an idle read after the opening sequence"),
        Wait::Idle,
        "a source without input sent an extra frame"
    );
}

/// A source that accepts remote input advertises only the capability: its document
/// stream is exactly the version, identify and capability elements a peer sees, with
/// no source-to-receiver remote-input element (`kvm.md` §1.1, §1.2).
#[test]
fn a_source_with_input_advertises_only_the_capability() {
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Probe Source").expect("bind the source");
    let mut peer = raw_peer(&sender);
    let expected = vec![
        text_payload(&documented_element(
            names::VERSION,
            &[
                (names::TEXT, "3"),
                (names::VIDEO, "7"),
                (names::AUDIO, "5"),
                (names::SDK, "6.3.2.0"),
                (names::PLATFORM, "OPENSRC"),
            ],
        )),
        text_payload(&documented_element(
            names::IDENTIFY,
            &[(names::NAME, "Probe Source")],
        )),
        text_payload(&documented_element(
            names::CAPABILITIES,
            &[
                (names::QUALITY_CHANGE_SLOW, "true"),
                (names::KVM_CAPABILITY, "true"),
            ],
        )),
    ];
    let actual: Vec<Vec<u8>> = (0..expected.len())
        .map(|_| next_text_payload(&mut peer))
        .collect();

    assert_eq!(
        actual, expected,
        "the source's documents are not exactly the capability-bearing opening sequence"
    );

    assert_eq!(
        peer.read_frame_within(Duration::from_millis(150))
            .expect("an idle read after the opening sequence"),
        Wait::Idle,
        "the source named a remote-input endpoint instead of only advertising it"
    );
}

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

/// Binds a source on the loopback interface and returns it with its dial target.
fn source() -> (Sender, String) {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let target = sender.local_addr().to_string();

    (sender, target)
}

/// Waits until exactly `count` sessions have built the inline media path.
///
/// `Sender::is_active` is true as soon as one session is ready (§4.3, step 6), so a
/// test that wants one picture to reach every receiver has to count them.
fn wait_for_sessions(sender: &Sender, count: usize) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let active = sender.active_sessions();

        if active == count {
            return;
        }

        assert!(
            Instant::now() < deadline,
            "{active} receivers built the media path, expected {count}"
        );

        std::thread::sleep(POLL);
    }
}

/// Waits until the source has taken up `expected` as the stream it encodes.
///
/// A quality request travels on the control connection while the media path keeps
/// running, so a test that offers the next picture immediately can beat the source's
/// reading thread to it. Waiting on the source's own choice is the documented state to
/// synchronise with.
fn wait_for_source_quality(sender: &Sender, expected: StreamQuality) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let quality = sender.stream_quality();

        if quality == expected {
            return;
        }

        assert!(
            Instant::now() < deadline,
            "the source is encoding {quality}, expected {expected}"
        );

        std::thread::sleep(POLL);
    }
}

/// Waits for the next picture, ignoring state and metadata events.
fn next_picture(receiver: &Receiver) -> VideoFrame {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered a picture"
        );

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::Video(frame)) => return frame,
            Some(Event::State(State::Disconnected)) => {
                panic!("the session ended before a picture arrived")
            }
            Some(_) => {}
            None => {}
        }
    }
}

/// Waits for the next picture delivered into `out`, ignoring other events.
fn next_into(receiver: &Receiver, out: &mut [u8]) -> PictureInfo {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered a picture into the buffer"
        );

        match receiver.recv_video_into(remaining.min(POLL), out) {
            Ok(Some(info)) => return info,
            Ok(None) => {}
            Err(error) => panic!("the receiver refused a picture that fits: {error}"),
        }
    }
}

/// Waits for a picture call to report the buffer as too small, ignoring other events.
fn refused_into(receiver: &Receiver, out: &mut [u8]) -> ConduitError {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never reported the buffer as too small"
        );

        match receiver.recv_video_into(remaining.min(POLL), out) {
            Ok(Some(info)) => panic!("the picture fitted a buffer that is too small: {info:?}"),
            Ok(None) => {}
            Err(error) => return error,
        }
    }
}

/// An RGBA gradient of `width` × `height`, shifted by `seed` so pictures differ.
fn gradient(width: u32, height: u32, seed: u8) -> VideoFrame {
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);

    for y in 0..height {
        for x in 0..width {
            pixels.push((x * 255 / width.max(1)) as u8);
            pixels.push((y * 255 / height.max(1)) as u8);
            pixels.push(seed);
            pixels.push(0xFF);
        }
    }

    VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(pixels.into_boxed_slice()),
    )
    .expect("a well formed frame")
}

/// The RGBA a decoded picture must become when converted with `matrix` and `range`.
///
/// The test encodes the caller's frame with the same encoder the session uses and runs
/// the core conversion over the planes, so it can state what the receiver's answer has
/// to be without trusting the receiver to work it out.
fn expected_rgba(frame: &VideoFrame, matrix: ColorMatrix, range: ColorRange) -> Vec<u8> {
    let encoded = ShqEncoder
        .encode(frame)
        .expect("encode the reference picture");
    let picture = crate::codec::decode(
        &encoded.payload,
        encoded.layout,
        frame.width(),
        frame.height(),
        crate::wire::Field::Progressive,
    )
    .expect("decode the reference picture");
    let planes = &picture.planes;
    let planar = PlanarPicture {
        luma: PlaneView {
            data: &planes[0].data,
            width: planes[0].width,
            height: planes[0].height,
            stride: planes[0].stride,
        },
        cb: PlaneView {
            data: &planes[1].data,
            width: planes[1].width,
            height: planes[1].height,
            stride: planes[1].stride,
        },
        cr: PlaneView {
            data: &planes[2].data,
            width: planes[2].width,
            height: planes[2].height,
            stride: planes[2].stride,
        },
        alpha: if planes[3].width == 0 {
            None
        } else {
            Some(PlaneView {
                data: &planes[3].data,
                width: planes[3].width,
                height: planes[3].height,
                stride: planes[3].stride,
            })
        },
    };
    let mut rgba = vec![0u8; frame.width() as usize * frame.height() as usize * 4];

    planes_to_rgba8(&planar, &mut rgba, matrix, range).expect("convert the reference picture");

    rgba
}

/// A uniformly coloured RGBA frame.
///
/// A flat colour keeps every pixel on the same side of neutral chroma, so a test that
/// predicts the direction of a coefficient difference does not have to contend with the
/// two sides of the gradient.
fn flat_colour(width: u32, height: u32, [red, green, blue]: [u8; 3]) -> VideoFrame {
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);

    for _ in 0..width * height {
        pixels.extend_from_slice(&[red, green, blue, 0xFF]);
    }

    VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(pixels.into_boxed_slice()),
    )
    .expect("a well formed frame")
}

/// Waits for the next audio block, ignoring state and metadata events.
fn next_audio(receiver: &Receiver) -> AudioFrame {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered an audio block"
        );

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::Audio(block)) => return block,
            Some(Event::State(State::Disconnected)) => {
                panic!("the session ended before an audio block arrived")
            }
            Some(_) => {}
            None => {}
        }
    }
}

/// Offers one picture, waiting out the moment before any session has a path.
fn send_picture(sender: &Sender, frame: &VideoFrame) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_video(frame) {
            Ok(()) => return,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the picture"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send a picture: {error}"),
        }
    }
}

/// Offers one audio block, waiting out the moment before any session has a path.
fn send_audio_block(sender: &Sender, frame: &AudioFrame) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_audio(frame) {
            Ok(()) => return,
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
}

/// Offers one lossless audio block, waiting out the moment before any session has a
/// path.
fn send_lossless_block(sender: &Sender, frame: &AudioFrame) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_lossless_audio(frame) {
            Ok(()) => return,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the lossless audio block"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send lossless audio: {error}"),
        }
    }
}

/// Waits for the next compressed audio access unit, ignoring other events.
fn next_encoded_audio(receiver: &Receiver) -> EncodedAudio {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered a compressed audio unit"
        );

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::EncodedAudio(unit)) => return unit,
            Some(Event::State(State::Disconnected)) => {
                panic!("the session ended before a compressed audio unit arrived")
            }
            Some(_) => {}
            None => {}
        }
    }
}

/// Offers one compressed audio access unit, waiting out the moment before any session
/// has a path.
fn send_compressed_audio(sender: &Sender, unit: &EncodedAudio) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_encoded_audio(unit) {
            Ok(()) => return,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the compressed audio unit"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send compressed audio: {error}"),
        }
    }
}

/// Requires `receiver` to be closed without ever reaching the media path.
fn assert_closed_without_media(receiver: &Receiver) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(!remaining.is_zero(), "the refused session was never closed");

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::Video(_) | Event::Audio(_)) => {
                panic!("a refused session reached the media path")
            }
            Some(Event::State(State::Disconnected)) => return,
            Some(_) | None => {}
        }
    }
}

/// A two-channel audio block of `samples` frames with a silent right channel.
///
/// The silent channel is useful for the checks in
/// [`loopback_carries_audio_alongside_the_picture`]: it must occupy no payload bytes
/// and come back as silence, which is the rule that makes an audio block's length
/// depend on its content (`audio.md` §3.3).
fn audio_block(samples: usize) -> AudioFrame {
    let mut data = Vec::with_capacity(samples * 8);

    for frame in 0..samples {
        let left = (frame as f32 / samples as f32) * 0.5;

        data.extend_from_slice(&left.to_le_bytes());
        data.extend_from_slice(&0.0f32.to_le_bytes());
    }

    AudioFrame::new(48_000, 2, SampleFormat::F32, data.into()).expect("an audio block")
}

#[test]
fn loopback_sends_and_receives_one_mid_grey_picture() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver =
        Receiver::connect(&sender.local_addr().to_string()).expect("connect the receiver");

    // The media path exists once the source has parsed the receiver's
    // enabled-streams element (§4.3, step 6).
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

    // The source stamps the picture with its own place on the clock, and the
    // receiver carries that stamp to the caller so two streams can be ordered.
    assert!(
        picture.pts().is_some(),
        "the picture lost the source's timestamp on the way to the caller"
    );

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

/// A description the caller states crosses the wire field for field, and the receiver
/// converts with it (`video.md` §2.2, §2.4).
#[test]
fn a_colour_description_arrives_intact_and_guides_the_conversion() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    let description = ColorDescription {
        primaries: ColorPrimaries::Bt2020,
        transfer: ColorTransfer::Bt2100Pq,
        matrix: ColorMatrixKind::Bt2020,
        range: ColorRange::Full,
    };
    let base = gradient(64, 32, 40);
    let sent = base.clone().with_color(description);

    send_picture(&sender, &sent);

    let delivered = next_picture(&receiver);

    assert_eq!(delivered.color(), description);
    assert_eq!(delivered.declared_color(), Some(description));

    // Full range and the Rec. 2020 matrix, not the Rec. 709 limited default.
    assert_eq!(
        delivered.data().as_ref(),
        expected_rgba(&base, ColorMatrix::BT2020, ColorRange::Full).as_slice()
    );

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert!(
        header.metadata.contains(names::COLOR_INFO),
        "the description did not ride in the picture metadata: {:?}",
        header.metadata
    );
    assert!(
        header.metadata.contains(names::COLOR_COMPANION),
        "the range is carried by the companion element: {:?}",
        header.metadata
    );
}

/// A depth the caller states rides in the same document as the colour description and
/// arrives on both delivery paths, without changing the 8-bit bytes this library
/// delivers (`video.md` §2.3, §2.4).
#[test]
fn a_source_depth_arrives_intact_and_is_readable_on_the_other_side() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    let description = ColorDescription {
        primaries: ColorPrimaries::Bt2020,
        matrix: ColorMatrixKind::Bt2020,
        ..ColorDescription::DEFAULT
    };
    let base = gradient(64, 32, 50);
    let sent = base
        .clone()
        .with_color(description)
        .with_bit_depth(BitDepth::Ten);

    send_picture(&sender, &sent);

    let delivered = next_picture(&receiver);

    assert_eq!(delivered.declared_color(), Some(description));
    assert_eq!(delivered.bit_depth(), BitDepth::Ten);
    assert_eq!(
        delivered.declared_bit_depth(),
        Some(BitDepth::Ten),
        "the source stated ten bits and the delivered picture must say so"
    );

    // The depth describes the source; the delivered pixels are still the 8-bit
    // conversion, with the matrix the description named.
    assert_eq!(
        delivered.data().as_ref(),
        expected_rgba(&base, ColorMatrix::BT2020, ColorRange::Limited).as_slice()
    );

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert_eq!(
        header.metadata,
        crate::wire::color::metadata_with_depth(description, Some(BitDepth::Ten)),
        "the depth must ride in the metadata document beside the colour description"
    );

    // The caller-buffer path reports the same claim.
    send_picture(&sender, &sent);

    let mut buffer = vec![0u8; 64 * 32 * 4];
    let info = next_into(&receiver, &mut buffer);

    assert_eq!(info.color, description);
    assert_eq!(info.bit_depth, BitDepth::Ten);
    assert_eq!(info.declared_bit_depth, Some(BitDepth::Ten));
}

/// A caller that never states a depth sends exactly the metadata it always sent, and the
/// receiver reports the documented 8-bit default without pretending the source claimed
/// it (`video.md` §2.3).
#[test]
fn a_picture_without_a_depth_reports_the_documented_eight_bit_default() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    let description = ColorDescription {
        range: ColorRange::Full,
        ..ColorDescription::DEFAULT
    };
    let frame = gradient(64, 32, 60);
    let sent = frame.clone().with_color(description);

    send_picture(&sender, &sent);

    let delivered = next_picture(&receiver);

    assert_eq!(delivered.declared_color(), Some(description));
    assert_eq!(delivered.bit_depth(), BitDepth::Eight);
    assert_eq!(delivered.declared_bit_depth(), None);

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    // Byte for byte what the writer produced before the depth was carried at all.
    assert_eq!(header.metadata, crate::wire::color::metadata(description));
    assert!(
        !header.metadata.contains(names::COLOR_BITS),
        "a caller that says nothing about the depth must not write one: {:?}",
        header.metadata
    );
}

/// The same picture sent twice with different matrices decodes differently, and the
/// difference is exactly the one the coefficients predict: the receiver uses Rec. 601
/// coefficients for a picture whose description says Rec. 601, not the Rec. 709 default.
#[test]
fn a_rec_601_picture_is_converted_with_rec_601_coefficients() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    // A saturated colour with Cr well above neutral, so that a different matrix really
    // moves a channel without either result clamping at an end.
    let base = flat_colour(64, 32, [200, 60, 40]);
    let rec709 = ColorDescription {
        matrix: ColorMatrixKind::Bt709,
        ..ColorDescription::DEFAULT
    };
    let rec601 = ColorDescription {
        matrix: ColorMatrixKind::Bt601,
        ..ColorDescription::DEFAULT
    };

    send_picture(&sender, &base.clone().with_color(rec709));

    let delivered709 = next_picture(&receiver);

    send_picture(&sender, &base.clone().with_color(rec601));

    let delivered601 = next_picture(&receiver);

    // Byte-for-byte the core kernel's answer for the matrix each description named.
    assert_eq!(
        delivered709.data().as_ref(),
        expected_rgba(&base, ColorMatrix::BT709, ColorRange::Limited).as_slice()
    );
    assert_eq!(
        delivered601.data().as_ref(),
        expected_rgba(&base, ColorMatrix::BT601, ColorRange::Limited).as_slice()
    );

    assert_ne!(
        delivered709.data().as_ref(),
        delivered601.data().as_ref(),
        "the two matrices produced the same picture"
    );

    // And the difference points the way the coefficients do: where the picture's Cr is
    // above neutral, Rec. 601's smaller red-from-Cr weight leaves red lower.
    let mut compared = 0usize;

    for (rec709, rec601) in delivered709
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(delivered601.data().as_chunks::<4>().0)
    {
        if rec709[0] != rec601[0] {
            assert!(
                rec601[0] < rec709[0],
                "Rec. 601 red {} is not below Rec. 709 red {}",
                rec601[0],
                rec709[0]
            );

            compared += 1;
        }
    }

    assert!(compared > 0, "no pixel changed with the matrix");
}

/// A caller that never states a description sends no element at all, and the receiver
/// converts with the documented Rec. 709, limited-range default (`video.md` §2.4).
#[test]
fn a_picture_without_a_description_uses_the_documented_defaults() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    let frame = gradient(64, 32, 20);

    send_picture(&sender, &frame);

    let delivered = next_picture(&receiver);

    assert_eq!(delivered.declared_color(), None);
    assert_eq!(delivered.color(), ColorDescription::DEFAULT);
    assert_eq!(delivered.bit_depth(), BitDepth::Eight);
    assert_eq!(
        delivered.declared_bit_depth(),
        None,
        "a caller that says nothing must not look like a source that said eight"
    );
    assert_eq!(
        delivered.data().as_ref(),
        expected_rgba(&frame, ColorMatrix::BT709, ColorRange::Limited).as_slice()
    );

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert!(
        header.metadata.is_empty(),
        "a caller that says nothing must send no metadata, got {:?}",
        header.metadata
    );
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
    // Explicitly no reconnection: this test is about the end of a session, not about
    // what happens next.
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");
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
    let block = audio_block(samples);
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

    // Audio is stamped by the same clock as the picture; without it nothing can pair
    // the two streams.
    assert!(
        received.pts().is_some(),
        "the audio block lost the source's timestamp on the way to the caller"
    );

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

/// A caller that asks for the lossless payload gets its samples back bit for bit.
///
/// The block-scaled payload of `audio.md` §3.3 is lossy, so this is the path a caller
/// with a bit-exactness requirement takes: the tag in the header selects the lossless
/// float payload of §3.4, and both sides agree on the bytes.
#[test]
fn loopback_carries_a_lossless_audio_block_bit_for_bit() {
    let (sender, target) = source();
    let receiver = Receiver::connect(&target).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    // Three channels: a signal, a channel that is entirely `-0.0` (which is sent,
    // unlike `+0.0`), and a truly silent channel that costs no sample bytes.
    let samples = 24usize;
    let mut data = Vec::with_capacity(samples * 12);

    for frame in 0..samples {
        let signal = if frame % 2 == 0 { 0.5f32 } else { -0.25f32 };

        data.extend_from_slice(&signal.to_le_bytes());
        data.extend_from_slice(&(-0.0f32).to_le_bytes());
        data.extend_from_slice(&0.0f32.to_le_bytes());
    }

    // A NaN whose own bits are part of what has to survive the round trip.
    data[0..4].copy_from_slice(&f32::from_bits(0x7fc0_1234).to_le_bytes());

    let block = AudioFrame::new(48_000, 3, SampleFormat::F32, data.into()).expect("an audio block");
    let sent: Vec<u32> = block
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect();

    send_lossless_block(&sender, &block);

    let received = next_audio(&receiver);

    assert_eq!(received.rate(), 48_000);
    assert_eq!(received.channels(), 3);
    assert_eq!(received.samples(), samples);
    assert_eq!(received.sample_format(), SampleFormat::F32);

    let got: Vec<u32> = received
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect();

    assert_eq!(
        got, sent,
        "the lossless block did not come back bit for bit"
    );

    // One block was written and one delivered; neither side lost anything.
    let sent_stats = sender.statistics();
    assert_eq!(sent_stats.audio.frames, 1);
    assert_eq!(sent_stats.audio.dropped, 0);

    let received_stats = receiver.statistics();
    assert_eq!(received_stats.audio.frames, 1);
    assert_eq!(received_stats.audio.dropped, 0);
}

/// Two receivers connect at the same time and a single picture reaches both.
#[test]
fn two_receivers_receive_the_same_picture() {
    let (sender, target) = source();
    let first = Receiver::connect(&target).expect("connect the first receiver");
    let second = Receiver::connect(&target).expect("connect the second receiver");

    wait_for_sessions(&sender, 2);

    let frame = mid_grey(64, 16);

    send_picture(&sender, &frame);

    let first = next_picture(&first);
    let second = next_picture(&second);

    // One encoding, one picture on both connections: the decoded pixels are the
    // same bytes.
    assert_eq!(first.width(), 64);
    assert_eq!(first.height(), 16);
    assert_eq!(first.data(), second.data());

    // One picture, even though two sessions were written (§3.8).
    let statistics = sender.statistics();

    assert_eq!(statistics.video.frames, 1);
    assert_eq!(statistics.video.dropped, 0);
    assert_eq!(sender.active_sessions(), 2);
}

/// A receiver leaving retires only its own session; the other one is served on and a
/// new receiver can join the same source.
#[test]
fn a_source_keeps_serving_after_one_receiver_leaves() {
    let (sender, target) = source();
    let leaving = Receiver::connect(&target).expect("connect the leaving receiver");
    let staying = Receiver::connect(&target).expect("connect the staying receiver");

    wait_for_sessions(&sender, 2);

    // One picture to both proves both paths are live before the departure.
    send_picture(&sender, &mid_grey(64, 16));
    let _ = next_picture(&leaving);
    let _ = next_picture(&staying);

    // A receiver that leaves ends only its own session (§4.4); the count of media
    // paths drops back to one and the source stays active.
    leaving.close();
    wait_for_sessions(&sender, 1);
    assert!(sender.is_active());

    // The source still serves the receiver that stayed.
    send_picture(&sender, &mid_grey(64, 16));
    assert_eq!(next_picture(&staying).width(), 64);

    // And a receiver that arrives afterwards joins the same source.
    let joining = Receiver::connect(&target).expect("connect a new receiver");
    wait_for_sessions(&sender, 2);

    send_picture(&sender, &mid_grey(64, 16));
    assert_eq!(next_picture(&staying).width(), 64);
    assert_eq!(next_picture(&joining).width(), 64);

    // Three pictures were offered and delivered; the retirement took none of the
    // source's counters with it.
    let statistics = sender.statistics();

    assert_eq!(statistics.video.frames, 3);
    assert_eq!(statistics.video.dropped, 0);
}

/// A seventeenth receiver from one address is closed while the first sixteen keep
/// receiving.
#[test]
fn the_seventeenth_receiver_from_one_address_is_closed() {
    let (sender, target) = source();

    // §2.2 allows sixteen sessions from one address. All these connections come from
    // 127.0.0.1 and differ only in their ephemeral ports.
    let limit = MAX_SESSIONS_PER_ADDRESS;
    let mut receivers = Vec::with_capacity(limit);

    for _ in 0..limit {
        receivers.push(Receiver::connect(&target).expect("connect a receiver within the limit"));
    }

    wait_for_sessions(&sender, limit);

    // The extra connection is refused by a plain close: this source advertises no
    // extension token, so §2.2 forbids sending it the refusal element. It never reaches
    // the media path, whether the refusal arrives before or after its opening sequence.
    let refused = Receiver::connect_with(&target, &no_reconnect());

    send_picture(&sender, &mid_grey(64, 16));

    for receiver in &receivers {
        assert_eq!(next_picture(receiver).width(), 64);
    }

    match refused {
        Ok(receiver) => assert_closed_without_media(&receiver),
        Err(error) => assert!(
            matches!(error, ConduitError::Io(_) | ConduitError::Transport(_)),
            "the seventeenth connection was refused with {error}, which is not a close"
        ),
    }

    // The refused connection did not take a slot from the receivers inside the
    // limit, and the source is still active.
    assert_eq!(sender.active_sessions(), limit);
    assert!(sender.is_active());
}

/// One picture and one audio block reach two receivers in the same send.
#[test]
fn two_receivers_each_get_the_picture_and_an_audio_block() {
    let (sender, target) = source();
    let left = Receiver::connect(&target).expect("connect the first receiver");
    let right = Receiver::connect(&target).expect("connect the second receiver");

    wait_for_sessions(&sender, 2);

    send_picture(&sender, &mid_grey(64, 16));
    send_audio_block(&sender, &audio_block(96));

    for receiver in [&left, &right] {
        let picture = next_picture(receiver);

        assert_eq!(picture.width(), 64);
        assert_eq!(picture.height(), 16);

        let audio = next_audio(receiver);

        assert_eq!(audio.rate(), 48_000);
        assert_eq!(audio.channels(), 2);
        assert_eq!(audio.samples(), 96);
        assert_eq!(audio.sample_format(), SampleFormat::F32);
    }

    // Both kinds are counted once each, not once per receiver.
    let statistics = sender.statistics();

    assert_eq!(statistics.video.frames, 1);
    assert_eq!(statistics.audio.frames, 1);
    assert_eq!(statistics.video.dropped, 0);
    assert_eq!(statistics.audio.dropped, 0);
}

/// Waits for the receiver's tally echo to become `expected`.
fn wait_for_tally(receiver: &Receiver, expected: (bool, bool)) -> (bool, bool) {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let tally = receiver.tally();

        if tally == expected {
            return tally;
        }

        assert!(
            Instant::now() < deadline,
            "the tally echo stayed {tally:?}, expected {expected:?}"
        );

        std::thread::sleep(POLL);
    }
}

/// The tally is the OR across receivers, and a change of that OR reaches every
/// receiver (`control.md` §3.7, §8.3).
#[test]
fn tally_is_the_or_across_receivers_and_echoed_to_all() {
    let (sender, target) = source();
    let first = Receiver::connect(&target).expect("connect the first receiver");
    let second = Receiver::connect(&target).expect("connect the second receiver");

    wait_for_sessions(&sender, 2);

    // A change in one session reaches every session, not only its own.
    first.set_tally(true).expect("set the tally");
    assert_eq!(wait_for_tally(&first, (true, false)), (true, false));
    assert_eq!(wait_for_tally(&second, (true, false)), (true, false));

    // The second receiver joins the program group, so the combination is unchanged.
    second.set_tally(true).expect("set the tally");

    // The first clears its tally, but the OR is still on. A receiver that joins now
    // is told so right after its identify, without setting a tally of its own.
    first.set_tally(false).expect("clear the tally");

    let third = Receiver::connect(&target).expect("connect a third receiver");
    assert_eq!(wait_for_tally(&third, (true, false)), (true, false));

    // Clearing the last tally changes the combination, so the echo flips back for
    // every session, the newcomer included.
    second.set_tally(false).expect("clear the tally");
    assert_eq!(wait_for_tally(&first, (false, false)), (false, false));
    assert_eq!(wait_for_tally(&second, (false, false)), (false, false));
    assert_eq!(wait_for_tally(&third, (false, false)), (false, false));
}

/// Program and preview are combined independently, and the source reports the
/// same combination through `Sender::tally_state` (`control.md` §3.7).
#[test]
fn program_and_preview_are_combined_independently_and_reported() {
    let (sender, target) = source();
    let first = Receiver::connect(&target).expect("connect the first receiver");
    let second = Receiver::connect(&target).expect("connect the second receiver");

    wait_for_sessions(&sender, 2);

    assert_eq!(sender.tally_state(), TallyState::OFF);

    // Preview alone: program stays off, and every receiver hears the echo.
    first
        .set_tally_state(false, true)
        .expect("set the preview tally");
    assert_eq!(wait_for_tally(&first, (false, true)), (false, true));
    assert_eq!(wait_for_tally(&second, (false, true)), (false, true));
    assert_eq!(sender.tally_state(), TallyState::new(false, true));

    // The second receiver joins program while the first keeps preview: the two
    // flags are ORed separately.
    second
        .set_tally_state(true, false)
        .expect("set the program tally");
    assert_eq!(wait_for_tally(&first, (true, true)), (true, true));
    assert_eq!(wait_for_tally(&second, (true, true)), (true, true));
    assert_eq!(sender.tally_state(), TallyState::new(true, true));

    // The legacy call is still program on and preview off, so it clears the
    // first receiver's preview.
    first.set_tally(true).expect("set the program tally");
    assert_eq!(wait_for_tally(&first, (true, false)), (true, false));
    assert_eq!(wait_for_tally(&second, (true, false)), (true, false));
    assert_eq!(sender.tally_state(), TallyState::new(true, false));

    // Clearing both flags on the first receiver leaves the second's program on,
    // and clearing the last program tally turns the combination off again.
    first
        .set_tally_state(false, false)
        .expect("clear both tallies");
    second.set_tally(false).expect("clear the program tally");
    assert_eq!(wait_for_tally(&first, (false, false)), (false, false));
    assert_eq!(wait_for_tally(&second, (false, false)), (false, false));
    assert_eq!(sender.tally_state(), TallyState::OFF);
}
/// Sends a metadata document and reads it back on the other side.
///
/// A sender's metadata travels as a kind-3 text frame; the receiver must hand it to
/// the caller rather than mistake it for one of the protocol's own documents
/// (`control.md` §3.2).
#[test]
fn loopback_carries_a_metadata_document() {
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

    let document = "<title>Hello</title>";

    sender
        .set_metadata(&Metadata::new(document))
        .expect("the source accepts metadata");

    let deadline = Instant::now() + TIMEOUT;
    let mut received = None;

    while received.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered the metadata"
        );

        if let Some(Event::Metadata(metadata)) = receiver.recv(remaining) {
            received = Some(metadata);
        }
    }

    assert_eq!(received.expect("a document").text.as_ref(), document);
}
/// A receiver asks for the source again after it goes away, and rejoins it when it
/// comes back (§4.4: reconnection with a backoff).
#[test]
fn a_receiver_reconnects_when_the_source_returns() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let address = sender.local_addr().to_string();

    let receiver = Receiver::connect_with(
        &address,
        &ReceiverConfig {
            reconnect: ReconnectPolicy::Always {
                min: Duration::from_millis(50),
                max: Duration::from_millis(200),
            },
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    drop(sender);

    // The end of the session is reported as an attempt to reconnect, not a dead end.
    let deadline = Instant::now() + TIMEOUT;
    let mut announced = false;

    while !announced {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never reported a reconnect attempt"
        );

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::State(State::Reconnecting { attempt })) => {
                assert!(attempt >= 1, "the attempt counter starts at one");
                announced = true;
            }
            Some(_) => {}
            None => panic!("the receiver ended without trying to reconnect"),
        }
    }

    // The same address, again.
    let sender = Sender::bind(address.as_str()).expect("rebind the source");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the receiver never rejoined the returning source"
        );

        std::thread::sleep(POLL);
    }

    send_picture(&sender, &mid_grey(64, 16));
    assert_eq!(next_picture(&receiver).width(), 64);
}
/// The receiver learns who the source is and what it says it can do.
#[test]
fn loopback_learns_the_peer_name_and_capabilities() {
    let sender = Sender::bind_named("127.0.0.1:0", "Probe Source").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let deadline = Instant::now() + TIMEOUT;

    loop {
        if let Some(info) = receiver.peer_info()
            && info.name.as_deref() == Some("Probe Source")
            && info.capability(names::QUALITY_CHANGE_SLOW) == Some("true")
        {
            // Neither side enabled remote input: no capability, no address and no
            // answer (`kvm.md` §1.1, §1.2).
            assert_eq!(info.remote_input, None);
            assert_eq!(info.capability(names::KVM_CAPABILITY), None);
            assert!(sender.remote_input_answers().is_empty());

            return;
        }

        assert!(
            Instant::now() < deadline,
            "the receiver never learned the source's name and capabilities: {:?}",
            receiver.peer_info()
        );

        std::thread::sleep(POLL);
    }
}

/// A peer's remote-input element is still parsed: this source sends no endpoint
/// element of its own, but a receiver's answer is recorded and exposed (`kvm.md`
/// §1.2). Keeping the reader is harmless and useful for diagnosing a peer.
#[test]
fn a_peer_remote_input_endpoint_is_still_recorded() {
    let receiver_address = "192.0.2.11:5961";
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Input Source").expect("bind the source");
    let mut peer = raw_peer(&sender);

    peer.write_text(Kind::Control, &xml::remote_input_receiver(receiver_address))
        .expect("send a peer's remote-input element");

    let deadline = Instant::now() + TIMEOUT;

    loop {
        let answers = sender.remote_input_answers();

        if answers.iter().any(|answer| answer == receiver_address) {
            return;
        }

        assert!(
            Instant::now() < deadline,
            "the source did not record the peer's element: {answers:?}"
        );

        std::thread::sleep(POLL);
    }
}

/// A source that accepts remote input still names no endpoint, so a receiver that
/// configured one of its own has nothing to answer and stays silent (`kvm.md` §1.2).
#[test]
fn a_source_names_no_endpoint_so_a_configured_receiver_sends_no_answer() {
    let receiver_address = "192.0.2.11:5961";
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Input Source").expect("bind the source");
    let config = ReceiverConfig {
        remote_input: Some(receiver_address.to_owned()),
        ..no_reconnect()
    };
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &config)
        .expect("connect the receiver");
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let advertised = receiver
            .peer_info()
            .is_some_and(|info| info.capability(names::KVM_CAPABILITY) == Some("true"));

        if advertised {
            break;
        }

        assert!(
            Instant::now() < deadline,
            "the source never advertised remote input: {:?}",
            receiver.peer_info()
        );

        std::thread::sleep(POLL);
    }

    // An endpoint element, were one sent, would follow the capability element; give it
    // time to arrive and be answered before asserting that neither happened.
    std::thread::sleep(Duration::from_millis(150));

    let info = receiver.peer_info().expect("the peer info is present");

    assert_eq!(
        info.remote_input, None,
        "the source named an endpoint although it accepts input without one"
    );

    assert!(
        sender.remote_input_answers().is_empty(),
        "a receiver answered an element the source never sent"
    );
}

/// An empty configured receiver address is refused rather than written as an empty
/// attribute (`kvm.md` §1.2).
#[test]
fn an_empty_receiver_remote_input_address_is_refused() {
    let config = ReceiverConfig {
        remote_input: Some(String::new()),
        ..no_reconnect()
    };

    assert!(matches!(
        Receiver::connect_with("127.0.0.1:1", &config),
        Err(ConduitError::Config(_))
    ));
}

/// Remote input crosses the control connection in order: a pointer move, a button
/// press at the same position, and a key press followed by its release
/// (`kvm.md` §5, §6).
#[test]
fn loopback_carries_remote_input_events_in_order() {
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Input Source").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");
    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let events = [
        KvmEvent::pointer(0x1234, 0x4abc, KvmButtons::NONE),
        KvmEvent::pointer(
            0x1234,
            0x4abc,
            KvmButtons {
                first: true,
                second: false,
            },
        ),
        KvmEvent::key(b'a', true),
        KvmEvent::key(b'a', false),
    ];

    for event in events {
        receiver
            .send_kvm(&event)
            .expect("send a remote-input event");
    }

    for expected in events {
        let deadline = Instant::now() + TIMEOUT;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());

            assert!(
                !remaining.is_zero(),
                "the source never delivered remote-input event {expected:?}"
            );

            match sender.recv_event(remaining.min(POLL)) {
                Some(Event::Kvm(event)) => {
                    assert_eq!(event, expected, "an event arrived out of order");

                    break;
                }
                Some(other) => panic!("the source reported {other:?} instead of an input event"),
                None => {}
            }
        }
    }

    assert_eq!(sender.dropped_input_events(), 0);
}

/// A source that did not advertise remote input accepts nothing: the event is
/// dropped and counted, and no event reaches the caller.
#[test]
fn a_source_that_does_not_advertise_remote_input_accepts_no_event() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");
    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    receiver
        .send_kvm(&KvmEvent::pointer(1, 2, KvmButtons::NONE))
        .expect("the receiver can still write the event");

    let deadline = Instant::now() + TIMEOUT;

    while sender.dropped_input_events() == 0 {
        assert!(
            Instant::now() < deadline,
            "the source never reported the refused event"
        );

        std::thread::sleep(POLL);
    }

    assert_eq!(sender.dropped_input_events(), 1);
    assert!(
        sender.recv_event(Duration::from_millis(50)).is_none(),
        "a source without the capability delivered an input event"
    );
}

/// An event written after the session ended reports the session as gone rather than
/// succeeding silently (`kvm.md` §5).
#[test]
fn sending_an_event_after_close_reports_the_session_gone() {
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Input Source").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    receiver.close();

    assert!(matches!(
        receiver.send_kvm(&KvmEvent::key(b'a', true)),
        Err(ConduitError::Disconnected)
    ));
}

/// A malformed event is dropped and counted, and the next well-formed event still
/// arrives (`kvm.md` §5, §6).
#[test]
fn a_malformed_remote_input_event_is_counted_and_the_session_carries_on() {
    let sender =
        Sender::bind_named_accepting_input("127.0.0.1:0", "Input Source").expect("bind the source");
    let mut peer = raw_peer(&sender);

    // Ten bytes with an unknown first byte: the right length for a pointer event,
    // but not a shape §5 or §6 documents.
    let malformed = format!(
        "<{} {}=\"BwAAAAAAAAAAAA==\"/>",
        names::KVM,
        names::KVM_RECEIVER
    );

    peer.write_text(Kind::Metadata, &malformed)
        .expect("send a malformed event");

    let deadline = Instant::now() + TIMEOUT;

    while sender.dropped_input_events() == 0 {
        assert!(
            Instant::now() < deadline,
            "the source never counted the malformed event"
        );

        std::thread::sleep(POLL);
    }

    assert_eq!(sender.dropped_input_events(), 1);

    let expected = KvmEvent::key(b'p', true);

    peer.write_text(Kind::Metadata, &kvm::encode_document(&expected))
        .expect("send a well-formed event");

    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the source stopped delivering after a malformed event"
        );

        match sender.recv_event(remaining.min(POLL)) {
            Some(Event::Kvm(event)) => {
                assert_eq!(event, expected);

                break;
            }
            Some(other) => panic!("the source reported {other:?} instead of an input event"),
            None => {}
        }
    }

    assert_eq!(sender.dropped_input_events(), 1);
}

/// A picture the caller encoded travels unchanged, and comes back as compressed bytes.
#[test]
fn loopback_carries_a_compressed_picture() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    // Not a real access unit: the transport must not care what the bytes mean.
    let bytes: Arc<[u8]> = vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f].into();
    let encoded = EncodedFrame::new(Codec::H264, true, 640, 360, Arc::clone(&bytes));

    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_encoded(&encoded) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the compressed picture"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send: {error}"),
        }
    }

    let deadline = Instant::now() + TIMEOUT;
    let mut received = None;

    while received.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never delivered the compressed picture"
        );

        if let Some(Event::Encoded(frame)) = receiver.recv(remaining.min(POLL)) {
            received = Some(frame);
        }
    }

    let frame = received.expect("a compressed picture");

    assert_eq!(frame.codec, Codec::H264);
    assert_eq!((frame.width, frame.height), (640, 360));
    assert_eq!(frame.data.as_ref(), bytes.as_ref());
}

/// Audio the caller encoded travels unchanged, tagged with its codec and carrying the
/// geometry and timestamp the caller gave (`audio.md` §3.2).
#[test]
fn loopback_carries_a_compressed_audio_unit() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    // Not a real access unit: the transport must not care what the bytes mean.
    let bytes: Arc<[u8]> = vec![0x21, 0x10, 0x05, 0xFF, 0x00, 0x80].into();
    let sent = EncodedAudio::new(AudioCodec::Aac, 1024, 2, 48_000, Arc::clone(&bytes))
        .with_pts(Duration::from_millis(1_700_000_000_000));

    send_compressed_audio(&sender, &sent);

    let unit = next_encoded_audio(&receiver);

    assert_eq!(unit.codec, AudioCodec::Aac);
    assert_eq!((unit.samples, unit.channels, unit.rate), (1024, 2, 48_000));
    assert_eq!(unit.data.as_ref(), bytes.as_ref());
    assert_eq!(unit.pts, sent.pts, "the timestamp changed in transit");
}

/// The geometry bounds of `audio.md` §3.5 apply to a compressed unit on the sending
/// side too: a zero channel count or an out-of-range rate is refused, not written.
#[test]
fn compressed_audio_outside_the_geometry_bounds_is_refused() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let bytes: Arc<[u8]> = vec![0u8; 16].into();
    let no_channels = EncodedAudio::new(AudioCodec::Aac, 480, 0, 48_000, Arc::clone(&bytes));

    assert!(
        matches!(
            sender.send_encoded_audio(&no_channels),
            Err(ConduitError::Invalid(_))
        ),
        "a zero channel count was not refused"
    );

    let bad_rate = EncodedAudio::new(AudioCodec::Aac, 480, 2, 1_000, Arc::clone(&bytes));

    assert!(
        matches!(
            sender.send_encoded_audio(&bad_rate),
            Err(ConduitError::Invalid(_))
        ),
        "an out-of-range sample rate was not refused"
    );

    // Neither unit was written, and neither counted as sent.
    let stats = sender.statistics();

    assert_eq!(stats.audio.frames, 0);
    assert_eq!(stats.audio.dropped, 2);

    // The session is still healthy: a valid unit crosses.
    let valid = EncodedAudio::new(AudioCodec::Aac, 480, 2, 48_000, bytes);

    send_compressed_audio(&sender, &valid);

    let unit = next_encoded_audio(&receiver);

    assert_eq!(unit.data.as_ref(), valid.data.as_ref());
}

/// A receiver asks for the reduced stream mid-session, the next pictures are half the
/// size with header `stream` zero, and asking for the full stream restores the size
/// (`control.md` §3.7, `video.md` §3.2).
#[test]
fn a_receiver_asks_for_the_reduced_stream_and_gets_it() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    // The stream starts full: the caller's size and header `stream` one.
    send_picture(&sender, &mid_grey(64, 16));

    let full = next_picture(&receiver);

    assert_eq!((full.width(), full.height()), (64, 16));

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert_eq!(header.stream, 1);
    assert_eq!((header.width, header.height), (64, 16));
    assert_eq!(sender.stream_quality(), StreamQuality::Full);
    assert_eq!(receiver.requested_quality(), StreamQuality::Full);

    // The request is one control document; the media path is not disturbed.
    receiver
        .request_quality(StreamQuality::Reduced)
        .expect("ask for the reduced stream");

    assert_eq!(receiver.requested_quality(), StreamQuality::Reduced);
    wait_for_source_quality(&sender, StreamQuality::Reduced);

    send_picture(&sender, &mid_grey(64, 16));

    let reduced = next_picture(&receiver);

    assert_eq!((reduced.width(), reduced.height()), (32, 8));

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert_eq!(header.stream, 0, "the reduced stream is header stream zero");
    assert_eq!((header.width, header.height), (32, 8));

    // Asking for the full stream again restores the original size and stream code.
    receiver
        .request_quality(StreamQuality::Full)
        .expect("ask for the full stream");
    wait_for_source_quality(&sender, StreamQuality::Full);

    send_picture(&sender, &mid_grey(64, 16));

    let restored = next_picture(&receiver);

    assert_eq!((restored.width(), restored.height()), (64, 16));

    let header = receiver
        .last_picture_header()
        .expect("the source sent a picture header");

    assert_eq!(header.stream, 1);
    assert_eq!((header.width, header.height), (64, 16));
}

/// One encode serves every session, so the lowest request wins: while the receiver that
/// asked for the reduced stream is open both receivers get the reduced stream, and the
/// full stream returns when that session leaves.
#[test]
fn two_receivers_share_the_lowest_requested_stream() {
    let (sender, target) = source();
    let full = Receiver::connect_with(&target, &no_reconnect()).expect("connect the full receiver");
    let reduced =
        Receiver::connect_with(&target, &no_reconnect()).expect("connect the reduced receiver");

    wait_for_sessions(&sender, 2);

    send_picture(&sender, &mid_grey(64, 16));

    assert_eq!(next_picture(&full).width(), 64);
    assert_eq!(next_picture(&reduced).width(), 64);

    // Only one of the two asks for the reduced stream.
    reduced
        .request_quality(StreamQuality::Reduced)
        .expect("ask for the reduced stream");
    wait_for_source_quality(&sender, StreamQuality::Reduced);

    send_picture(&sender, &mid_grey(64, 16));

    let full_picture = next_picture(&full);
    let reduced_picture = next_picture(&reduced);

    // Both sessions receive the one reduced picture: 32 x 8, header stream zero.
    assert_eq!((full_picture.width(), full_picture.height()), (32, 8));
    assert_eq!((reduced_picture.width(), reduced_picture.height()), (32, 8));
    assert_eq!(reduced.last_picture_header().expect("a header").stream, 0);

    // The reduced session leaves, and the source returns to the full stream for the
    // session that stayed.
    reduced.close();
    wait_for_sessions(&sender, 1);
    wait_for_source_quality(&sender, StreamQuality::Full);

    send_picture(&sender, &mid_grey(64, 16));

    let restored = next_picture(&full);

    assert_eq!((restored.width(), restored.height()), (64, 16));
    assert_eq!(full.last_picture_header().expect("a header").stream, 1);
}

/// A keyframe request is accepted and changes nothing: every picture this encoder
/// writes is intra-only, so the next picture already satisfies it.
#[test]
fn a_keyframe_request_is_accepted_and_changes_nothing() {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    send_picture(&sender, &mid_grey(64, 16));
    assert_eq!(next_picture(&receiver).width(), 64);
    assert_eq!(sender.keyframe_requests(), 0);

    receiver.request_keyframe().expect("ask for a keyframe");

    let deadline = Instant::now() + TIMEOUT;

    while sender.keyframe_requests() == 0 {
        assert!(
            Instant::now() < deadline,
            "the source never accepted the keyframe request"
        );

        std::thread::sleep(POLL);
    }

    // The request did not move the stream or the receiver's remembered quality.
    assert_eq!(sender.stream_quality(), StreamQuality::Full);
    assert_eq!(receiver.requested_quality(), StreamQuality::Full);

    send_picture(&sender, &mid_grey(64, 16));

    let picture = next_picture(&receiver);

    assert_eq!((picture.width(), picture.height()), (64, 16));
    assert_eq!(receiver.last_picture_header().expect("a header").stream, 1);
    assert_eq!(sender.keyframe_requests(), 1);
}

/// The quality a receiver asked for survives a reconnect: the opening sequence of the
/// new session asks for it again (`control.md` §4.4).
#[test]
fn the_requested_quality_survives_a_reconnect() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let address = sender.local_addr().to_string();
    let receiver = Receiver::connect_with(
        &address,
        &ReceiverConfig {
            reconnect: ReconnectPolicy::Always {
                min: Duration::from_millis(50),
                max: Duration::from_millis(200),
            },
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    receiver
        .request_quality(StreamQuality::Reduced)
        .expect("ask for the reduced stream");
    wait_for_source_quality(&sender, StreamQuality::Reduced);

    drop(sender);

    let deadline = Instant::now() + TIMEOUT;
    let mut reconnecting = false;

    while !reconnecting {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "the receiver never reported a reconnect attempt"
        );

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::State(State::Reconnecting { .. })) => reconnecting = true,
            Some(_) => {}
            None => panic!("the receiver ended without trying to reconnect"),
        }
    }

    // The same address again. Its opening sequence asks for the reduced stream because
    // the receiver remembered the request.
    let sender = Sender::bind(address.as_str()).expect("rebind the source");

    wait_for_sessions(&sender, 1);
    wait_for_source_quality(&sender, StreamQuality::Reduced);

    send_picture(&sender, &mid_grey(64, 16));

    let picture = next_picture(&receiver);

    assert_eq!((picture.width(), picture.height()), (32, 8));
    assert_eq!(receiver.requested_quality(), StreamQuality::Reduced);
}

/// Several pictures arrive one after another into the same buffer, and each byte the
/// transport writes there is the byte the ordinary frame path hands back for the same
/// picture.
#[test]
fn several_pictures_are_delivered_into_one_reused_buffer() {
    let (sender, target) = source();
    let buffer_receiver = Receiver::connect(&target).expect("connect the buffer receiver");
    let frame_receiver = Receiver::connect(&target).expect("connect the frame receiver");
    wait_for_sessions(&sender, 2);

    let (width, height) = (64, 16);
    let stride = width as usize * PixelFormat::Rgba8.bytes_per_pixel();
    let needed = stride * height as usize;

    // One allocation for the whole run: every picture below is written into this same
    // buffer and nothing in the loop replaces it.
    let mut buffer = vec![0xAAu8; needed];
    let address = buffer.as_ptr();

    for seed in 0..4u8 {
        send_picture(&sender, &gradient(width, height, seed));

        let info = next_into(&buffer_receiver, &mut buffer);
        let reference = next_picture(&frame_receiver);

        assert_eq!(info.format, PixelFormat::Rgba8);
        assert_eq!((info.width, info.height), (width, height));
        assert_eq!(info.stride, stride);
        assert_eq!(
            info.pts,
            reference.pts(),
            "the buffer path lost the source's timestamp"
        );

        assert_eq!(reference.data().len(), needed);

        for (written, expected) in buffer
            .as_chunks::<4>()
            .0
            .iter()
            .zip(reference.data().as_chunks::<4>().0.iter())
        {
            assert_eq!(
                written, expected,
                "pixel {seed} differs from the frame path"
            );
        }

        assert_eq!(
            buffer.as_ptr(),
            address,
            "the caller's buffer was replaced between pictures"
        );
    }
}

/// A slice that cannot hold the picture is refused without a byte written, and the
/// receiver keeps working for the next picture.
#[test]
fn a_receive_buffer_too_small_is_refused_and_the_receiver_carries_on() {
    let (sender, target) = source();
    let receiver = Receiver::connect(&target).expect("connect the receiver");
    wait_for_sessions(&sender, 1);

    let (width, height) = (64, 16);
    let needed = width as usize * PixelFormat::Rgba8.bytes_per_pixel() * height as usize;
    let mut short = vec![0xAAu8; needed - 1];

    send_picture(&sender, &gradient(width, height, 1));

    match refused_into(&receiver, &mut short) {
        ConduitError::BufferTooSmall {
            needed: reported,
            available,
        } => {
            assert_eq!(
                reported, needed,
                "the refusal did not report the required size"
            );
            assert_eq!(
                available,
                needed - 1,
                "the refusal did not report what was lent"
            );
        }
        other => panic!("a picture that does not fit was not refused: {other}"),
    }

    // The conversion never started: the caller's bytes are untouched.
    assert!(
        short.iter().all(|&byte| byte == 0xAA),
        "the refused picture was partially written into the short buffer"
    );

    // The receiver carried on: the next picture, with a buffer that fits, arrives.
    let mut full = vec![0u8; needed];
    send_picture(&sender, &gradient(width, height, 2));

    let info = next_into(&receiver, &mut full);

    assert_eq!((info.width, info.height), (width, height));
    assert_eq!(
        info.stride,
        width as usize * PixelFormat::Rgba8.bytes_per_pixel()
    );
}

/// A picture larger than the size the caller planned for is reported with its size
/// instead of being truncated into the buffer.
#[test]
fn a_picture_larger_than_the_buffer_is_reported_not_truncated() {
    let (sender, target) = source();
    let receiver = Receiver::connect(&target).expect("connect the receiver");
    wait_for_sessions(&sender, 1);

    let (width, height) = (64, 16);
    let planned = width as usize * PixelFormat::Rgba8.bytes_per_pixel() * height as usize;
    let mut buffer = vec![0xAAu8; planned];

    // A picture four times the size the caller planned for arrives.
    let (unexpected_width, unexpected_height) = (128, 32);
    send_picture(&sender, &gradient(unexpected_width, unexpected_height, 3));

    let required = unexpected_width as usize
        * PixelFormat::Rgba8.bytes_per_pixel()
        * unexpected_height as usize;

    match refused_into(&receiver, &mut buffer) {
        ConduitError::BufferTooSmall {
            needed: reported,
            available,
        } => {
            assert_eq!(
                reported, required,
                "the larger picture's size was not reported"
            );
            assert_eq!(available, planned);
        }
        other => panic!("a picture of an unexpected size was not reported: {other}"),
    }

    // Not one byte of the larger picture was cropped into the caller's buffer.
    assert!(
        buffer.iter().all(|&byte| byte == 0xAA),
        "the larger picture was truncated into the buffer"
    );

    // And the receiver still delivers a picture of the size the caller planned for.
    send_picture(&sender, &gradient(width, height, 4));

    let info = next_into(&receiver, &mut buffer);

    assert_eq!((info.width, info.height), (width, height));
}
/// A stamp the caller supplies is the stamp the peer sees.
///
/// A caller whose timing comes from an external clock must be able to say so; the
/// source's own wall clock is only right when the caller has no timeline of its own.
#[test]
fn a_caller_supplied_stamp_is_what_the_peer_sees() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(&sender.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    // Whole seconds survive the 100 ns unit exactly, so the comparison is exact.
    let stamp = Duration::from_secs(1_700_000_000);

    send_picture(&sender, &mid_grey(64, 16).with_pts(stamp));

    assert_eq!(next_picture(&receiver).pts(), Some(stamp));
}
/// A source that carries audio and nothing else still works.
#[test]
fn a_source_may_carry_audio_only() {
    let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
    let receiver = Receiver::connect_with(
        &sender.local_addr().to_string(),
        &ReceiverConfig {
            kinds: Kinds::AUDIO,
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the receiver");

    let deadline = Instant::now() + TIMEOUT;

    while !sender.is_active() {
        assert!(
            Instant::now() < deadline,
            "the source never built the inline media path"
        );

        std::thread::sleep(POLL);
    }

    let mut data = Vec::new();

    for frame in 0..48usize {
        let value = (frame as f32 / 48.0) * 0.5;

        data.extend_from_slice(&value.to_le_bytes());
        data.extend_from_slice(&value.to_le_bytes());
    }

    let block = AudioFrame::new(48_000, 2, SampleFormat::F32, data.into()).expect("an audio block");

    let deadline = Instant::now() + TIMEOUT;

    loop {
        match sender.send_audio(&block) {
            Ok(()) => break,
            Err(ConduitError::Backpressure) => {
                assert!(
                    Instant::now() < deadline,
                    "the source never accepted the block"
                );

                std::thread::sleep(POLL);
            }
            Err(error) => panic!("the source could not send: {error}"),
        }
    }

    let deadline = Instant::now() + TIMEOUT;
    let mut received = false;

    while !received {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(!remaining.is_zero(), "no audio arrived without a picture");

        if let Some(Event::Audio(block)) = receiver.recv(remaining.min(POLL)) {
            assert_eq!(block.samples(), 48);
            received = true;
        }
    }
}

/// Waits until the receiver has seen a routing message, and returns it.
fn next_routing(receiver: &Receiver) -> RoutingRedirect {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        if let Some(routing) = receiver.last_routing() {
            return routing;
        }

        assert!(
            Instant::now() < deadline,
            "the receiver never saw a routing message"
        );

        std::thread::sleep(POLL);
    }
}

/// Waits until the receiver reports that it is gone, and returns the routing message
/// behind that end.
fn disconnected_after_routing(receiver: &Receiver) -> RoutingRedirect {
    let deadline = Instant::now() + TIMEOUT;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(!remaining.is_zero(), "the receiver never stopped");

        match receiver.recv(remaining.min(POLL)) {
            Some(Event::State(State::Disconnected)) => {
                return receiver
                    .last_routing()
                    .expect("a receiver that stops on routing saw a routing message");
            }
            Some(Event::Video(_)) => panic!("a looping router delivered a picture"),
            Some(_) | None => {}
        }
    }
}

/// One router that points at a real source: the receiver connecting to the router
/// ends up receiving the real source's picture (`control.md` §3.7).
#[test]
fn a_receiver_follows_a_router_to_the_real_source() {
    let (source, source_target) = source();
    let router = Sender::bind_router(
        "127.0.0.1:0",
        RoutingTarget::new(source_target.clone()).with_name("REAL (source)"),
    )
    .expect("bind the router");

    let receiver = Receiver::connect_with(&router.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver to the router");

    send_picture(&source, &mid_grey(64, 16));

    let picture = next_picture(&receiver);

    assert_eq!((picture.width(), picture.height()), (64, 16));

    let routing = next_routing(&receiver);

    assert_eq!(routing.ip, source_target);
    assert_eq!(routing.name.as_deref(), Some("REAL (source)"));
    assert!(routing.followed);
    assert_eq!(routing.hop, 1);
    assert_eq!(receiver.routing_hops(), 1);
    assert!(!router.is_active(), "a router carried media of its own");
}

/// A chain of two routers ends at the real source, and both hops are counted.
#[test]
fn a_chain_of_two_routers_ends_at_the_real_source() {
    let (source, source_target) = source();
    let second = Sender::bind_router("127.0.0.1:0", RoutingTarget::new(source_target.clone()))
        .expect("bind the second router");
    let first = Sender::bind_router(
        "127.0.0.1:0",
        RoutingTarget::new(second.local_addr().to_string()),
    )
    .expect("bind the first router");

    let receiver = Receiver::connect_with(&first.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver to the first router");

    send_picture(&source, &mid_grey(64, 16));

    let picture = next_picture(&receiver);

    assert_eq!((picture.width(), picture.height()), (64, 16));
    assert_eq!(receiver.routing_hops(), 2);

    let routing = next_routing(&receiver);

    assert_eq!(routing.ip, source_target);
    assert!(routing.followed);
    assert_eq!(routing.hop, 2);
}

/// Two routers that point at each other stop after the hop limit and report the
/// failure instead of looping.
#[test]
fn two_routers_that_point_at_each_other_stop_at_the_hop_limit() {
    // The first router cannot name the second before the second has a port, so it is
    // pointed at a dead address and corrected once both exist. The message a receiver
    // gets is always the current target, which is what this test exercises.
    let first = Sender::bind_router("127.0.0.1:0", RoutingTarget::new("127.0.0.1:9"))
        .expect("bind the first router");
    let second = Sender::bind_router(
        "127.0.0.1:0",
        RoutingTarget::new(first.local_addr().to_string()),
    )
    .expect("bind the second router");

    first
        .set_routing_target(RoutingTarget::new(second.local_addr().to_string()))
        .expect("point the first router at the second");

    let receiver = Receiver::connect_with(&first.local_addr().to_string(), &no_reconnect())
        .expect("connect the receiver to the loop");

    let stopped = disconnected_after_routing(&receiver);

    assert_eq!(
        receiver.routing_hops(),
        MAX_ROUTING_HOPS,
        "the receiver did not follow exactly the allowed number of hops"
    );
    assert_eq!(
        stopped.hop,
        MAX_ROUTING_HOPS + 1,
        "the failure was not reported at the hop after the limit"
    );
    assert!(
        !stopped.followed,
        "the receiver followed the message that exceeded the hop limit"
    );
    assert!(
        !first.is_active() && !second.is_active(),
        "a router in the loop built a media path"
    );
}

/// A receiver told not to follow routing stays on the router and reports what it was
/// offered (`control.md` §3.7).
#[test]
fn a_receiver_that_does_not_follow_routing_keeps_the_router() {
    let target = "127.0.0.1:9";
    let router = Sender::bind_router_named(
        "127.0.0.1:0",
        "ROUTER (source)",
        RoutingTarget::new(target).with_name("OTHER (source)"),
    )
    .expect("bind the router");

    let config = ReceiverConfig {
        follow_routing: false,
        ..no_reconnect()
    };
    let receiver = Receiver::connect_with(&router.local_addr().to_string(), &config)
        .expect("connect the receiver to the router");

    let routing = next_routing(&receiver);

    assert_eq!(routing.ip, target);
    assert_eq!(routing.name.as_deref(), Some("OTHER (source)"));
    assert_eq!(routing.hop, 1);
    assert!(
        !routing.followed,
        "a receiver configured to keep its own choice followed the message"
    );
    assert_eq!(receiver.routing_hops(), 0);

    // It stayed on the router: the router's identify element is what the session
    // carries, and nothing moved it to the (dead) target.
    let deadline = Instant::now() + TIMEOUT;

    while receiver.peer_name().as_deref() != Some("ROUTER (source)") {
        assert!(
            Instant::now() < deadline,
            "the receiver left the router instead of keeping its own choice"
        );

        std::thread::sleep(POLL);
    }

    assert_eq!(
        receiver.peer_name().as_deref(),
        Some("ROUTER (source)"),
        "the receiver is no longer on the router"
    );
    assert_eq!(receiver.routing_hops(), 0);
}

/// A 64 × 32 picture with a gradient and two saturated patches.
///
/// The patches make a channel swap or a chroma shift impossible to miss: red stays
/// clearly red and blue clearly blue, and the gradient between them means a
/// one-pixel chroma misalignment changes the bytes the receiver returns.
fn patterned_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);

    for y in 0..height {
        for x in 0..width {
            let pixel = match (x, y) {
                (8..=15, 8..=15) => [230, 20, 30, 0xFF],
                (40..=47, 16..=23) => [20, 30, 230, 0xFF],
                _ => [
                    (x * 255 / width) as u8,
                    (y * 255 / height) as u8,
                    (255 - x * 255 / width) as u8,
                    0xFF,
                ],
            };

            pixels.extend_from_slice(&pixel);
        }
    }

    pixels
}

/// The same picture in `format`, built from the codes the codec's own conversion
/// derives, so a layout that decodes differently from the equal RGBA picture fails
/// instead of being excused.
fn picture_in(format: PixelFormat, width: u32, height: u32, rgba: &[u8]) -> VideoFrame {
    let bytes = match format {
        PixelFormat::Rgbx8 => rgba.to_vec(),
        PixelFormat::Bgrx8 => rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 0xFF])
            .collect(),
        PixelFormat::Uyvy8 => packed_422(width, height, rgba, false, false),
        PixelFormat::Uyva8 => packed_422(width, height, rgba, false, true),
        PixelFormat::P216 => packed_422(width, height, rgba, true, false),
        PixelFormat::Pa16 => packed_422(width, height, rgba, true, true),
        _ => rgba.to_vec(),
    };

    VideoFrame::new(format, width, height, Arc::from(bytes.into_boxed_slice()))
        .expect("a frame in the layout")
}

/// Packs the Y′CbCr codes `picture_from_rgba` derives into one of the 4:2:2 layouts.
///
/// The 8-bit layouts take one byte per code; the 16-bit layouts carry each 8-bit code
/// `v` as `v << 8` in a little-endian word, the packing `video.md` §2.3 describes.
fn packed_422(width: u32, height: u32, rgba: &[u8], sixteen_bit: bool, alpha: bool) -> Vec<u8> {
    let picture = crate::codec::picture_from_rgba(width, height, crate::wire::Layout::Shq2, rgba)
        .expect("the codec's own planes");
    let [luma, cb, cr, _] = &picture.planes;
    let rows = height as usize;
    let columns = width as usize;
    let mut bytes = Vec::new();

    if sixteen_bit {
        for row in 0..rows {
            for x in 0..columns {
                let sample = u16::from(luma.data[row * luma.stride + x]) << 8;
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }

        for row in 0..rows {
            for pair in 0..columns / 2 {
                let u = u16::from(cb.data[row * cb.stride + pair]) << 8;
                let v = u16::from(cr.data[row * cr.stride + pair]) << 8;

                bytes.extend_from_slice(&u.to_le_bytes());
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
    } else {
        for row in 0..rows {
            for pair in 0..columns / 2 {
                bytes.push(cb.data[row * cb.stride + pair]);
                bytes.push(luma.data[row * luma.stride + pair * 2]);
                bytes.push(cr.data[row * cr.stride + pair]);
                bytes.push(luma.data[row * luma.stride + pair * 2 + 1]);
            }
        }

        if alpha {
            for row in 0..rows {
                for x in 0..columns {
                    bytes.push(rgba[(row * columns + x) * 4 + 3]);
                }
            }
        }

        return bytes;
    }

    if alpha {
        for row in 0..rows {
            for x in 0..columns {
                let sample = u16::from(rgba[(row * columns + x) * 4 + 3]) << 8;

                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
    }

    bytes
}

/// Requires the receiver to see a picture sent in `format` as the picture sent in RGBA.
///
/// Both pictures are offered over the same loopback session and both answers come back
/// from the same codec at the same quality, so the only permitted difference is the
/// input conversion's own error. The exact channel relationships make a red/blue swap
/// or a chroma one sample out fail even where a tolerance would have hidden it.
fn a_layout_reaches_the_codec_as_the_rgba_picture(format: PixelFormat, tolerance: u8) {
    let (sender, target) = source();
    let receiver = Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

    wait_for_sessions(&sender, 1);

    let (width, height) = (64, 32);
    let pattern = patterned_rgba(width, height);
    let reference = VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(pattern.clone().into_boxed_slice()),
    )
    .expect("the RGBA reference");
    let converted = picture_in(format, width, height, &pattern);

    send_picture(&sender, &reference);
    let from_rgba = next_picture(&receiver);
    send_picture(&sender, &converted);
    let from_layout = next_picture(&receiver);

    assert_eq!(from_layout.format(), PixelFormat::Rgba8, "{format}");
    assert_eq!(
        (from_layout.width(), from_layout.height()),
        (width, height),
        "{format}"
    );

    let mut worst = 0u8;

    for (reference, converted) in from_rgba
        .data()
        .as_ref()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(from_layout.data().as_ref().as_chunks::<4>().0.iter())
    {
        for channel in 0..3 {
            worst = worst.max(reference[channel].abs_diff(converted[channel]));
        }

        // SHQ2 has no alpha plane, so the answer is opaque whatever the source said.
        assert_eq!(converted[3], 0xFF, "{format}");
    }

    assert!(
        worst <= tolerance,
        "{format} differs from the same picture sent as RGBA by up to {worst}"
    );

    let pixel = |x: u32, y: u32| {
        let at = ((y * width + x) * 4) as usize;
        let data = from_layout.data();

        [data[at], data[at + 1], data[at + 2]]
    };

    let red = pixel(12, 12);

    assert!(
        red[0] > red[1] + 100 && red[0] > red[2] + 100,
        "{format} did not keep the red patch red: {red:?}"
    );

    let blue = pixel(44, 20);

    assert!(
        blue[2] > blue[0] + 100 && blue[2] > blue[1] + 100,
        "{format} did not keep the blue patch blue: {blue:?}"
    );

    // The gradient's green grows downwards and its red grows to the right; a channel
    // swap would break both even away from the patches.
    let low_left = pixel(2, 2);
    let low_right = pixel(60, 2);
    let high_left = pixel(2, 30);

    assert!(
        low_right[0] > low_left[0] + 100,
        "{format} lost the horizontal gradient: {low_left:?} → {low_right:?}"
    );
    assert!(
        high_left[1] > low_left[1] + 100,
        "{format} lost the vertical gradient: {low_left:?} → {high_left:?}"
    );
}

/// `RGBX` is the same picture as RGBA with an ignored padding byte, so the two codec
/// answers must be byte-identical.
#[test]
fn rgbx_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::Rgbx8, 0);
}

/// `BGRX` reorders red and blue; a swap that is not undone shows up at once.
#[test]
fn bgrx_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::Bgrx8, 0);
}

/// Packed 4:2:2 crosses the wire as the same picture the 8-bit RGBA one does.
#[test]
fn uyvy_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::Uyvy8, LAYOUT_TOLERANCE);
}

/// The alpha plane of `UYVA` is dropped by SHQ2, as it is for every input layout.
#[test]
fn uyva_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::Uyva8, LAYOUT_TOLERANCE);
}

/// `P216` carries the same codes as `UYVY` in 16-bit words; it must decode the same.
#[test]
fn p216_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::P216, LAYOUT_TOLERANCE);
}

/// `PA16` adds a 16-bit alpha plane, which the codec drops like the 8-bit one.
#[test]
fn pa16_reaches_the_codec_as_the_rgba_picture() {
    a_layout_reaches_the_codec_as_the_rgba_picture(PixelFormat::Pa16, LAYOUT_TOLERANCE);
}

/// A one-pixel-wide picture cannot be a 4:2:2 frame, and the sender says why.
#[test]
fn a_one_pixel_wide_422_frame_is_refused_by_the_sender() {
    for format in [
        PixelFormat::Uyvy8,
        PixelFormat::Uyva8,
        PixelFormat::P216,
        PixelFormat::Pa16,
    ] {
        let error = VideoFrame::new(format, 1, 2, vec![0u8; 64].into())
            .expect_err("a one-pixel-wide picture");

        match error {
            ConduitError::Invalid(reason) => {
                assert!(reason.contains("even width"), "{format}: {reason}");
            }
            other => panic!("{format} was refused for the wrong reason: {other:?}"),
        }
    }
}

mod properties {
    //! Property tests for live sessions.
    //!
    //! The wire and codec properties live in `tests/properties.rs`. These drive
    //! real sources and receivers over loopback and vary what a session cannot
    //! control: the pictures, how many receivers are connected, which of them
    //! leave, and what unexpected bytes arrive on other connections. Every
    //! property is a statement about the source staying healthy, not about the
    //! particular timing of one run.
    //!
    //! Only the inline carrier exists today (`transport.md` §4.5), so these
    //! exercise that path. Multi-TCP, UDP unicast/multicast and QUIC would have
    //! to satisfy the same fan-out, churn and admission properties when built.

    use std::io::Write;
    use std::sync::Mutex;

    use proptest::prelude::*;

    use super::*;
    use crate::wire::FrameHeader;

    /// Runs one session property at a time.
    ///
    /// Each case opens several loopback TCP connections. Letting all four
    /// properties hammer the loopback stack at once exhausts the Windows
    /// ephemeral-port and socket-buffer budget long before the properties have
    /// found anything about the source. Serialising them keeps the test about
    /// the session, not about the host's TCP stack.
    static SESSION_PROPERTY_LOCK: Mutex<()> = Mutex::new(());

    /// A small RGBA picture with geometry and content that vary per case.
    fn generated(width: u32, height: u32, seed: u8) -> VideoFrame {
        gradient(width, height, seed)
    }

    /// Waits until the source holds exactly `expected` sessions, active or not.
    fn wait_for_session_count(sender: &Sender, expected: usize) {
        let deadline = Instant::now() + TIMEOUT;

        loop {
            let count = sender.session_count();

            if count == expected {
                return;
            }

            assert!(
                Instant::now() < deadline,
                "{count} sessions were accepted, expected {expected}"
            );

            std::thread::sleep(POLL);
        }
    }

    /// Waits until the source and every connected receiver agree on the OR of
    /// the tallies the receivers asked for.
    fn wait_for_tally_agreement(sender: &Sender, clients: &[(Receiver, (bool, bool))]) {
        let expected = TallyState::new(
            clients.iter().any(|(_, (program, _))| *program),
            clients.iter().any(|(_, (_, preview))| *preview),
        );
        let deadline = Instant::now() + TIMEOUT;

        loop {
            let combined = sender.tally_state();
            let receivers_agree = clients
                .iter()
                .all(|(receiver, _)| receiver.tally() == (expected.program, expected.preview));

            if combined == expected && receivers_agree {
                return;
            }

            assert!(
                Instant::now() < deadline,
                "tally did not converge: source {combined:?}, expected {expected:?}, receivers {:?}",
                clients
                    .iter()
                    .map(|(receiver, _)| receiver.tally())
                    .collect::<Vec<_>>()
            );

            std::thread::sleep(POLL);
        }
    }

    #[derive(Clone, Debug)]
    enum TallyOp {
        Add {
            program: bool,
            preview: bool,
        },
        Set {
            index: usize,
            program: bool,
            preview: bool,
        },
        Remove {
            index: usize,
        },
    }

    fn tally_op() -> impl Strategy<Value = TallyOp> {
        prop_oneof![
            (any::<bool>(), any::<bool>())
                .prop_map(|(program, preview)| TallyOp::Add { program, preview }),
            (0usize..8, any::<bool>(), any::<bool>()).prop_map(|(index, program, preview)| {
                TallyOp::Set {
                    index,
                    program,
                    preview,
                }
            }),
            (0usize..8).prop_map(|index| TallyOp::Remove { index }),
        ]
    }

    #[derive(Clone, Debug)]
    enum QualityOp {
        Add { reduced: bool },
        Set { index: usize, reduced: bool },
        Remove { index: usize },
    }

    fn quality_op() -> impl Strategy<Value = QualityOp> {
        prop_oneof![
            any::<bool>().prop_map(|reduced| QualityOp::Add { reduced }),
            (0usize..8, any::<bool>())
                .prop_map(|(index, reduced)| QualityOp::Set { index, reduced }),
            (0usize..8).prop_map(|index| QualityOp::Remove { index }),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 24,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// A picture of any generated geometry reaches every connected receiver,
        /// and every receiver gets the same decoded bytes from one encode.
        #[test]
        fn a_generated_picture_reaches_every_receiver(
            width in (8u32..=32).prop_map(|width| width * 2),
            height in 8u32..=32,
            seed in any::<u8>(),
            receivers in 1usize..=6,
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let clients: Vec<Receiver> = (0..receivers)
                .map(|_| Receiver::connect(&target).expect("connect a receiver"))
                .collect();

            wait_for_sessions(&sender, receivers);

            let frame = generated(width, height, seed);
            let expected = expected_rgba(&frame, ColorMatrix::BT709, ColorRange::Limited);

            send_picture(&sender, &frame);

            let first = next_picture(&clients[0]);

            prop_assert_eq!((first.width(), first.height()), (width, height));
            prop_assert_eq!(first.data().as_ref(), expected.as_slice());

            for client in &clients[1..] {
                let picture = next_picture(client);

                prop_assert_eq!((picture.width(), picture.height()), (width, height));
                prop_assert_eq!(picture.data().as_ref(), expected.as_slice());
            }

            let statistics = sender.statistics();

            prop_assert_eq!(statistics.video.frames, 1);
            prop_assert_eq!(statistics.video.dropped, 0);
            prop_assert_eq!(sender.active_sessions(), receivers);
        }

        /// Receivers leaving and joining in any combination leave the source
        /// serving every receiver that is still connected.
        #[test]
        fn a_source_keeps_serving_through_client_churn(
            receivers in 1usize..=6,
            leave_mask in any::<u8>(),
            joiners in 0usize..=3,
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let clients: Vec<Receiver> = (0..receivers)
                .map(|_| Receiver::connect(&target).expect("connect a receiver"))
                .collect();

            wait_for_sessions(&sender, receivers);

            let frame = generated(64, 16, seed);

            send_picture(&sender, &frame);

            for client in &clients {
                prop_assert_eq!(next_picture(client).width(), 64);
            }

            let mut staying = Vec::new();
            let mut leaving = Vec::new();

            for (index, client) in clients.into_iter().enumerate() {
                // The last receiver always stays, so there is always a receiver
                // left to observe after the departures.
                if index + 1 == receivers || (leave_mask >> index) & 1 == 0 {
                    staying.push(client);
                } else {
                    leaving.push(client);
                }
            }

            prop_assert!(!staying.is_empty());

            drop(leaving);
            wait_for_sessions(&sender, staying.len());

            send_picture(&sender, &frame);

            for client in &staying {
                prop_assert_eq!(next_picture(client).width(), 64);
            }

            let joining: Vec<Receiver> = (0..joiners)
                .map(|_| Receiver::connect(&target).expect("connect a joining receiver"))
                .collect();

            wait_for_sessions(&sender, staying.len() + joiners);

            send_picture(&sender, &frame);

            for client in staying.iter().chain(joining.iter()) {
                prop_assert_eq!(next_picture(client).width(), 64);
            }

            let statistics = sender.statistics();

            prop_assert_eq!(statistics.video.frames, 3);
            prop_assert_eq!(statistics.video.dropped, 0);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 8,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Concurrent send calls are serialised for every receiver: both receive
        /// the same sequence of generated pictures, and the source counts each
        /// picture once.
        #[test]
        fn concurrent_senders_serialise_frames_for_every_receiver(
            threads in 2usize..=3,
            per_thread in 1usize..=2,
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let receivers: Vec<Receiver> = (0..2)
                .map(|_| {
                    Receiver::connect_with(&target, &no_reconnect())
                        .expect("connect a receiver for concurrent send")
                })
                .collect();

            wait_for_sessions(&sender, 2);

            std::thread::scope(|scope| {
                for thread in 0..threads {
                    let sender = &sender;

                    scope.spawn(move || {
                        for index in 0..per_thread {
                            let frame = generated(
                                32 + thread as u32 * 2,
                                16,
                                seed.wrapping_add(index as u8),
                            );

                            send_picture(sender, &frame);
                        }
                    });
                }
            });

            let total = threads * per_thread;
            let mut sequences: Vec<Vec<u32>> = Vec::new();

            for receiver in &receivers {
                let mut widths = Vec::with_capacity(total);

                for _ in 0..total {
                    widths.push(next_picture(receiver).width());
                }

                sequences.push(widths);
            }

            prop_assert_eq!(&sequences[0], &sequences[1]);
            prop_assert_eq!(sequences[0].len(), total);

            let statistics = sender.statistics();

            prop_assert_eq!(statistics.video.frames, total as u64);
            prop_assert_eq!(statistics.video.dropped, 0);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 10,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Any sequence of tally changes, joins and departures leaves the source
        /// and every connected receiver agreeing on the OR of the requested
        /// program and preview flags.
        #[test]
        fn tally_agrees_through_generated_changes(
            operations in proptest::collection::vec(tally_op(), 1..=10),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let mut clients: Vec<(Receiver, (bool, bool))> = Vec::new();

            for operation in operations {
                match operation {
                    TallyOp::Add { program, preview } => {
                        let receiver =
                            Receiver::connect(&target).expect("connect a receiver for tally");
                        wait_for_sessions(&sender, clients.len() + 1);
                        receiver
                            .set_tally_state(program, preview)
                            .expect("set the new receiver's tally");
                        clients.push((receiver, (program, preview)));
                    }
                    TallyOp::Set {
                        index,
                        program,
                        preview,
                    } => {
                        if clients.is_empty() {
                            continue;
                        }
                        let index = index % clients.len();
                        clients[index]
                            .0
                            .set_tally_state(program, preview)
                            .expect("set the receiver's tally");
                        clients[index].1 = (program, preview);
                    }
                    TallyOp::Remove { index } => {
                        if clients.is_empty() {
                            continue;
                        }
                        let index = index % clients.len();
                        let _ = clients.remove(index);
                        wait_for_sessions(&sender, clients.len());
                    }
                }

                wait_for_tally_agreement(&sender, &clients);
            }

            clients.clear();
            wait_for_sessions(&sender, 0);
            wait_for_tally_agreement(&sender, &[]);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 8,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Any sequence of quality requests, joins and departures leaves the
        /// source encoding the lowest quality any active receiver asked for,
        /// and every receiver gets a picture of that stream's size.
        #[test]
        fn quality_choice_agrees_through_generated_changes(
            operations in proptest::collection::vec(quality_op(), 1..=8),
            width in (16u32..=64).prop_map(|width| width * 2),
            height in (8u32..=32).prop_map(|height| height * 2),
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let mut clients: Vec<(Receiver, StreamQuality)> = Vec::new();
            let frame = generated(width, height, seed);

            for operation in operations {
                match operation {
                    QualityOp::Add { reduced } => {
                        let receiver = Receiver::connect_with(&target, &no_reconnect())
                            .expect("connect a receiver for quality");
                        wait_for_sessions(&sender, clients.len() + 1);
                        let quality = if reduced {
                            StreamQuality::Reduced
                        } else {
                            StreamQuality::Full
                        };
                        receiver
                            .request_quality(quality)
                            .expect("set the new receiver's quality");
                        clients.push((receiver, quality));
                    }
                    QualityOp::Set { index, reduced } => {
                        if clients.is_empty() {
                            continue;
                        }
                        let index = index % clients.len();
                        let quality = if reduced {
                            StreamQuality::Reduced
                        } else {
                            StreamQuality::Full
                        };
                        clients[index]
                            .0
                            .request_quality(quality)
                            .expect("set the receiver's quality");
                        clients[index].1 = quality;
                    }
                    QualityOp::Remove { index } => {
                        if clients.is_empty() {
                            continue;
                        }
                        let index = index % clients.len();
                        let _ = clients.remove(index);
                        wait_for_sessions(&sender, clients.len());
                    }
                }

                let expected = clients
                    .iter()
                    .map(|(_, quality)| *quality)
                    .min()
                    .unwrap_or(StreamQuality::Full);

                wait_for_source_quality(&sender, expected);

                if !clients.is_empty() {
                    send_picture(&sender, &frame);

                    let (expected_width, expected_height) = match expected {
                        StreamQuality::Full => (width, height),
                        StreamQuality::Reduced => (width / 2, height / 2),
                    };

                    for (receiver, _) in &clients {
                        let picture = next_picture(receiver);

                        prop_assert_eq!(
                            (picture.width(), picture.height()),
                            (expected_width, expected_height)
                        );
                    }
                }
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 4,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// A receiver rejoins a source that restarts at the same address, for
        /// any generated number of restarts and frames per cycle.
        #[test]
        fn a_receiver_rejoins_after_generated_source_restarts(
            cycles in 1usize..=3,
            frames in 1usize..=3,
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let sender = Sender::bind("127.0.0.1:0").expect("bind the source");
            let address = sender.local_addr().to_string();
            let receiver = Receiver::connect_with(
                &address,
                &ReceiverConfig {
                    reconnect: ReconnectPolicy::Always {
                        min: Duration::from_millis(20),
                        max: Duration::from_millis(80),
                    },
                    ..ReceiverConfig::default()
                },
            )
            .expect("connect the receiver");

            wait_for_sessions(&sender, 1);
            let mut sender = Some(sender);

            for cycle in 0..cycles {
                let current = sender.as_ref().expect("a bound source");

                for index in 0..frames {
                    let frame = generated(
                        64,
                        16,
                        seed.wrapping_add((cycle * frames + index) as u8),
                    );

                    send_picture(current, &frame);
                }

                for _ in 0..frames {
                    prop_assert_eq!(next_picture(&receiver).width(), 64);
                }

                drop(sender.take());

                let deadline = Instant::now() + TIMEOUT;

                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());

                    prop_assert!(!remaining.is_zero(), "the receiver never reported a reconnect");

                    if let Some(Event::State(State::Reconnecting { .. })) =
                        receiver.recv(remaining.min(POLL))
                    {
                        break;
                    }
                }

                let next = Sender::bind(address.as_str()).expect("rebind the source");

                wait_for_sessions(&next, 1);
                sender = Some(next);
            }

            let current = sender.as_ref().expect("a bound source");
            send_picture(current, &generated(64, 16, seed));
            prop_assert_eq!(next_picture(&receiver).width(), 64);
        }
    }

    /// One connection that is not a well-behaved receiver.
    #[derive(Clone, Debug)]
    enum Unexpected {
        RawBytes(Vec<u8>),
        OversizedPayload,
        OversizedExtension,
        TruncatedFrame(u32),
        MalformedDocument(String),
        UnknownDocument(String),
        Idle,
    }

    fn unexpected_connection() -> impl Strategy<Value = Unexpected> {
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..=128).prop_map(Unexpected::RawBytes),
            Just(Unexpected::OversizedPayload),
            Just(Unexpected::OversizedExtension),
            (32u32..=256).prop_map(Unexpected::TruncatedFrame),
            "[ -~]{0,120}"
                .prop_map(|text| Unexpected::MalformedDocument(format!("<hostile>{text}"))),
            "[a-zA-Z0-9 _.-]{0,120}".prop_map(|value| {
                Unexpected::UnknownDocument(format!("<hostile value=\"{value}\"/>"))
            }),
            Just(Unexpected::Idle),
        ]
    }

    /// Connects once, writes the unexpected payload and drops the socket.
    fn inject_unexpected(sender: &Sender, unexpected: Unexpected) {
        let mut stream =
            TcpStream::connect(sender.local_addr()).expect("connect an unexpected peer");

        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .expect("set a write timeout");

        match unexpected {
            Unexpected::RawBytes(bytes) => {
                let _ = stream.write_all(&bytes);
            }
            Unexpected::OversizedPayload => {
                let header = FrameHeader {
                    kind: Kind::Control,
                    version: 2,
                    scrambled: false,
                    header_len: 8,
                    data_len: (1 << 20) + 2,
                };

                let _ = stream.write_all(&header.encode());
            }
            Unexpected::OversizedExtension => {
                let header = FrameHeader {
                    kind: Kind::Control,
                    version: 2,
                    scrambled: false,
                    header_len: 65,
                    data_len: 0,
                };

                let _ = stream.write_all(&header.encode());
            }
            Unexpected::TruncatedFrame(data_len) => {
                let header = FrameHeader {
                    kind: Kind::Control,
                    version: 2,
                    scrambled: false,
                    header_len: 8,
                    data_len,
                };

                let _ = stream.write_all(&header.encode());
                let _ = stream.write_all(&[0u8; 4]);
            }
            Unexpected::MalformedDocument(text) | Unexpected::UnknownDocument(text) => {
                let mut connection =
                    Connection::new(stream, Limits::DEFAULT).expect("configure the peer");

                let _ = connection.write_text(Kind::Control, &text);
            }
            Unexpected::Idle => {}
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 16,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Garbage, truncated frames, oversized headers and unknown documents
        /// on other connections do not stop a live receiver or a receiver that
        /// joins afterwards.
        #[test]
        fn unexpected_connections_do_not_disturb_a_media_session(
            unexpected in proptest::collection::vec(unexpected_connection(), 1..=4),
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let receiver =
                Receiver::connect(&target).expect("connect the legitimate receiver");

            wait_for_sessions(&sender, 1);

            for hostile in unexpected {
                inject_unexpected(&sender, hostile);
            }

            wait_for_sessions(&sender, 1);

            let frame = generated(64, 16, seed);

            send_picture(&sender, &frame);
            prop_assert_eq!(next_picture(&receiver).width(), 64);

            let late =
                Receiver::connect(&target).expect("connect after the unexpected traffic");

            wait_for_sessions(&sender, 2);
            send_picture(&sender, &frame);

            prop_assert_eq!(next_picture(&receiver).width(), 64);
            prop_assert_eq!(next_picture(&late).width(), 64);

            let statistics = sender.statistics();

            prop_assert_eq!(statistics.video.frames, 2);
            prop_assert_eq!(statistics.video.dropped, 0);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 12,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// With the caller behind, the receiver's counters account for every
        /// picture and audio block exactly once: what was received is either
        /// delivered or counted as dropped, never both and never neither.
        #[test]
        fn receiver_counters_account_for_a_burst(
            pictures in 8usize..=24,
            audio_blocks in 0usize..=8,
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let receiver =
                Receiver::connect_with(&target, &no_reconnect()).expect("connect the receiver");

            wait_for_sessions(&sender, 1);

            for index in 0..pictures {
                send_picture(&sender, &generated(64, 16, seed.wrapping_add(index as u8)));
            }
            for _ in 0..audio_blocks {
                send_audio_block(&sender, &audio_block(96));
            }

            // Wait until the receiver has decoded every media item that was sent.
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let statistics = receiver.statistics();

                if statistics.video.frames == pictures as u64
                    && statistics.audio.frames == audio_blocks as u64
                {
                    break;
                }

                prop_assert!(Instant::now() < deadline, "the receiver did not decode the burst");
                std::thread::sleep(POLL);
            }

            let mut delivered_video = 0u64;
            let mut delivered_audio = 0u64;

            loop {
                match receiver.recv(Duration::from_millis(200)) {
                    Some(Event::Video(_)) => delivered_video += 1,
                    Some(Event::Audio(_)) => delivered_audio += 1,
                    Some(_) => {}
                    None => break,
                }
            }

            let statistics = receiver.statistics();

            prop_assert_eq!(
                statistics.video.frames,
                delivered_video + statistics.video.dropped
            );
            prop_assert_eq!(
                statistics.audio.frames,
                delivered_audio + statistics.audio.dropped
            );
        }

        /// Idle peers are admitted up to the per-address limit; below the limit
        /// a real receiver still works, at the limit it is refused, and after
        /// the idle peers leave the source accepts and serves a new receiver.
        #[test]
        fn the_source_recovers_after_many_idle_connections(
            idle_connections in 1usize..=20,
            seed in any::<u8>(),
        ) {
            let _serial = SESSION_PROPERTY_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (sender, target) = source();
            let mut idle = Vec::with_capacity(idle_connections);

            for _ in 0..idle_connections {
                idle.push(TcpStream::connect(sender.local_addr()).expect("connect an idle peer"));
            }

            let admitted = idle_connections.min(MAX_SESSIONS_PER_ADDRESS);

            wait_for_session_count(&sender, admitted);

            let receiver = Receiver::connect_with(&target, &no_reconnect());

            if idle_connections < MAX_SESSIONS_PER_ADDRESS {
                let receiver = receiver.expect("connect within the per-address limit");

                wait_for_sessions(&sender, 1);
                send_picture(&sender, &generated(64, 16, seed));
                prop_assert_eq!(next_picture(&receiver).width(), 64);
                prop_assert_eq!(sender.session_count(), idle_connections + 1);
            } else {
                match receiver {
                    Ok(receiver) => assert_closed_without_media(&receiver),
                    Err(error) => prop_assert!(matches!(
                        error,
                        ConduitError::Io(_) | ConduitError::Transport(_)
                    )),
                }

                prop_assert_eq!(sender.session_count(), admitted);
            }

            drop(idle);
            wait_for_session_count(&sender, 0);

            let receiver = Receiver::connect_with(&target, &no_reconnect())
                .expect("connect after the idle peers leave");

            wait_for_sessions(&sender, 1);
            send_picture(&sender, &generated(64, 16, seed));
            prop_assert_eq!(next_picture(&receiver).width(), 64);
        }
    }
}
