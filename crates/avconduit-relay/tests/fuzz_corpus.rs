//! A deterministic corpus fuzzer that runs everywhere.
//!
//! Coverage-guided fuzzing lives in `fuzz/` and needs a sanitizer runtime, so it runs
//! on Linux. This file is the part that runs on any machine, in an ordinary
//! `cargo test`: it mutates valid streams the way a network or a broken encoder would
//! and insists that every parser answers with a value instead of unwinding.

use proptest::prelude::*;

use avconduit_core::{KvmButtons, KvmEvent};
use avconduit_relay::codec;
use avconduit_relay::container;
use avconduit_relay::wire::{Field, FrameHeader, Kind, Layout, PictureHeader, kvm};

/// How many mutations each property drives.
const ROUNDS: usize = 512;

/// Deterministic bytes, so a failure can be replayed.
fn noise(state: &mut u64) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;

    *state as u8
}

/// A valid small payload of the current picture format.
fn valid_payload(layout: Layout) -> Vec<u8> {
    let width = 32u32;
    let height = 16u32;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);

    for y in 0..height {
        for x in 0..width {
            rgba.push((x * 255 / width) as u8);
            rgba.push((y * 255 / height) as u8);
            rgba.push(64);
            rgba.push(255);
        }
    }

    let picture =
        codec::encode::picture_from_rgba(width, height, layout, &rgba).expect("a picture");
    codec::encode::encode(&picture, 90).expect("it encodes")
}

/// Applies one mutation to a valid payload.
fn mutate(payload: &mut Vec<u8>, state: &mut u64) {
    if payload.is_empty() {
        payload.push(noise(state));

        return;
    }

    match noise(state) % 4 {
        0 => {
            let index = usize::from(noise(state)) % payload.len();
            payload[index] ^= 1 << (noise(state) % 8);
        }
        1 => {
            let keep = usize::from(noise(state)) % payload.len();
            payload.truncate(keep);
        }
        2 => payload.push(noise(state)),
        _ => {
            let index = usize::from(noise(state)) % payload.len();
            let length = usize::from(noise(state)) % 4;

            payload.splice(index..index, std::iter::repeat_n(noise(state), length));
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]

    /// Mutated payloads are an error at worst.
    #[test]
    fn mutated_payloads_never_panic(layout in prop_oneof![
        Just(Layout::Shq0),
        Just(Layout::Shq2),
        Just(Layout::Shq4),
        Just(Layout::Shq7),
        Just(Layout::Shq9),
    ], seed in any::<u64>()) {
        let mut state = seed | 1;
        let original = valid_payload(layout);

        for _ in 0..ROUNDS {
            let mut payload = original.clone();

            // One to three mutations per round: single-bit flips rarely reach the
            // interesting states on their own.
            for _ in 0..=(noise(&mut state) % 3) {
                mutate(&mut payload, &mut state);
            }

            if let Ok(picture) = codec::decode(&payload, layout, 32, 16, Field::Progressive) {
                prop_assert_eq!((picture.width, picture.height), (32, 16));
            }
        }
    }

    /// Mutated containers are an error at worst.
    #[test]
    fn mutated_containers_never_panic(seed in any::<u64>()) {
        let mut state = seed | 1;

        let header = PictureHeader {
            layout: Layout::Shq2,
            width: 32,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 16.0 / 9.0,
            field: Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: String::new(),
        }
        .encode();
        let payload = valid_payload(Layout::Shq2);

        let mut container = FrameHeader {
            kind: Kind::Video,
            version: 0,
            scrambled: false,
            header_len: header.len() as u32,
            data_len: payload.len() as u32,
        }
        .encode()
        .to_vec();
        container.extend_from_slice(&header);
        container.extend_from_slice(&payload);

        for _ in 0..ROUNDS {
            let mut bytes = container.clone();

            for _ in 0..=(noise(&mut state) % 3) {
                mutate(&mut bytes, &mut state);
            }

            let _ = container::split_picture(&bytes);
        }
    }

    /// Mutated remote-input event bodies and documents are an error at worst.
    #[test]
    fn mutated_remote_input_events_never_panic(seed in any::<u64>()) {
        let mut state = seed | 1;
        let events = [
            KvmEvent::pointer(0x1234, 0xabcd, KvmButtons::BOTH),
            KvmEvent::key(b'a', true),
        ];

        for _ in 0..ROUNDS {
            for event in events {
                let mut bytes = kvm::encode(&event);

                for _ in 0..=(noise(&mut state) % 3) {
                    mutate(&mut bytes, &mut state);
                }

                let _ = kvm::decode(&bytes);

                let mut document = kvm::encode_document(&event).into_bytes();

                for _ in 0..=(noise(&mut state) % 3) {
                    mutate(&mut document, &mut state);
                }

                let _ = kvm::parse_document(&String::from_utf8_lossy(&document));
            }
        }
    }
}
