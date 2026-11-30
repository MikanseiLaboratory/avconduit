//! Property tests for the wire parsers and the codec.
//!
//! Two kinds of promise are checked here, and neither can be checked by hand for
//! every input:
//!
//! * **Nothing panics.** A stream arrives from the network, so every parser sees
//!   bytes no encoder would produce. Returning an error is correct; unwinding is a
//!   denial of service.
//! * **Round trips close.** Bytes we write, we read back identically, and pictures
//!   we encode survive a decode within the tolerance the format allows.

use proptest::collection::vec;
use proptest::prelude::*;

use avconduit_core::{KvmButtons, KvmEvent};
use avconduit_relay::codec;
use avconduit_relay::wire::{Field, FrameHeader, Kind, Layout, PictureHeader, kvm};

fn any_kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        Just(Kind::Control),
        Just(Kind::Metadata),
        Just(Kind::Audio),
        Just(Kind::Video),
    ]
}

fn any_field() -> impl Strategy<Value = Field> {
    prop_oneof![
        Just(Field::Progressive),
        Just(Field::First),
        Just(Field::Second),
        Just(Field::Unspecified),
    ]
}

fn any_picture_layout() -> impl Strategy<Value = Layout> {
    prop_oneof![
        Just(Layout::Shq0),
        Just(Layout::Shq2),
        Just(Layout::Shq4),
        Just(Layout::Shq7),
        Just(Layout::Shq9),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// A header we build is read back exactly.
    #[test]
    fn a_frame_header_round_trips(
        kind in any_kind(),
        version in any::<u16>(),
        scrambled in any::<bool>(),
        header_len in any::<u32>(),
        data_len in any::<u32>(),
    ) {
        let header = FrameHeader { kind, version, scrambled, header_len, data_len };
        let parsed = FrameHeader::parse(&header.encode()).expect("its own bytes parse");

        prop_assert_eq!(parsed, header);
    }

    /// Arbitrary bytes are an error at worst.
    #[test]
    fn a_frame_header_never_panics(bytes in vec(any::<u8>(), 0..64)) {
        let _ = FrameHeader::parse(&bytes);
    }

    /// Arbitrary bytes are an error at worst.
    #[test]
    fn a_picture_header_never_panics(bytes in vec(any::<u8>(), 0..600)) {
        let _ = PictureHeader::parse(&bytes);
    }

    /// A picture header we build is read back exactly, metadata included.
    #[test]
    fn a_picture_header_round_trips(
        layout in any_picture_layout(),
        width in 1u32..4096,
        height in 1u32..4096,
        field in any_field(),
        metadata in "[ -~]{0,32}",
        timestamp in any::<i64>(),
    ) {
        let header = PictureHeader {
            layout,
            width,
            height,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field,
            stream: 1,
            timecode: 0,
            timestamp,
            metadata,
        };

        let parsed = PictureHeader::parse(&header.encode()).expect("its own bytes parse");

        prop_assert_eq!(parsed, header);
    }

    /// A payload no encoder would produce is an error at worst, and a picture that
    /// does decode has the geometry that was asked for.
    #[test]
    fn decoding_arbitrary_payloads_never_panics(
        payload in vec(any::<u8>(), 0..1024),
        layout in any_picture_layout(),
        width in 16u32..48,
        height in 16u32..48,
    ) {
        if let Ok(picture) = codec::decode(&payload, layout, width, height, Field::Progressive) {
            prop_assert_eq!(picture.width, width);
            prop_assert_eq!(picture.height, height);
        }
    }
}

/// A small picture with smooth content, varied by `seed`.
///
/// Deliberately smooth: the quality floor in §9.3 describes pictures, not per-pixel
/// white noise, which no lossy intra codec is expected to reproduce. The seed shifts
/// the pattern so the property still sees different content on every case.
fn gradient(width: u32, height: u32, seed: u64) -> Vec<u8> {
    let offset = (seed % 64) as u32;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);

    for y in 0..height {
        for x in 0..width {
            let phase = (x + offset) % width;

            pixels.push((phase * 255 / width) as u8);
            pixels.push((y * 255 / height) as u8);
            pixels.push(((phase + y) * 255 / (width + height)) as u8);
            pixels.push(0xff);
        }
    }

    pixels
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    /// What we encode, we can decode, and the luma stays within the quality the
    /// format promises.
    ///
    /// The bar is the one `video.md` §9.3 states for an encoder at quality 98 —
    /// 45 dB — rather than a made-up maximum error: a single
    /// high-frequency pixel can legitimately be off by more than a smooth picture,
    /// and a peak bound would either be so loose it catches nothing or so tight it
    /// fails on noise. The peak bound below is only there to catch a gross error
    /// that PSNR would average away.
    #[test]
    fn encoding_round_trips_within_tolerance(
        width in (8u32..40).prop_map(|width| width * 2),
        height in 8u32..40,
        seed in any::<u64>(),
        quality in 96u8..100,
    ) {
        let rgba = gradient(width, height, seed);
        let picture = codec::encode::picture_from_rgba(width, height, Layout::Shq2, &rgba)
            .expect("a valid picture");
        let payload = codec::encode::encode(&picture, quality).expect("it encodes");
        let decoded = codec::decode(&payload, Layout::Shq2, width, height, Field::Progressive)
            .expect("our own payload decodes");

        prop_assert_eq!((decoded.width, decoded.height), (width, height));

        let original = &picture.planes[0];
        let back = &decoded.planes[0];
        let mut worst = 0u8;
        let mut squared = 0.0f64;
        let mut samples = 0u64;

        for y in 0..height as usize {
            for x in 0..width as usize {
                let left = original.data[y * original.stride + x];
                let right = back.data[y * back.stride + x];
                let error = f64::from(left.abs_diff(right));

                worst = worst.max(left.abs_diff(right));
                squared += error * error;
                samples += 1;
            }
        }

        let mse = squared / samples as f64;
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        };

        prop_assert!(
            psnr >= 45.0,
            "PSNR {psnr:.1} dB at quality {quality} is below the floor"
        );
        prop_assert!(worst <= 32, "peak luma error {worst} at quality {quality}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// Both remote-input events round trip through their bytes and their element.
    #[test]
    fn a_remote_input_event_round_trips(
        x in any::<u16>(),
        y in any::<u16>(),
        button_bits in 0u8..4,
        code in any::<u8>(),
        pressed in any::<bool>(),
    ) {
        let buttons = KvmButtons {
            first: button_bits & 0b01 != 0,
            second: button_bits & 0b10 != 0,
        };
        let pointer = KvmEvent::pointer(x, y, buttons);
        let key = KvmEvent::key(code, pressed);

        prop_assert_eq!(kvm::decode(&kvm::encode(&pointer)).expect("its own bytes"), pointer);
        prop_assert_eq!(
            kvm::parse_document(&kvm::encode_document(&pointer)).expect("its own element"),
            pointer
        );
        prop_assert_eq!(kvm::decode(&kvm::encode(&key)).expect("its own bytes"), key);
        prop_assert_eq!(
            kvm::parse_document(&kvm::encode_document(&key)).expect("its own element"),
            key
        );
    }

    /// Arbitrary bytes are an error at worst.
    #[test]
    fn remote_input_bytes_never_panic(bytes in vec(any::<u8>(), 0..32)) {
        let _ = kvm::decode(&bytes);
    }

    /// Arbitrary text is an error at worst.
    #[test]
    fn remote_input_documents_never_panic(text in "[ -~]{0,96}") {
        let _ = kvm::parse_document(&text);
    }
}
