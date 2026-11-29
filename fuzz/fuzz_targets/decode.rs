//! Feed arbitrary bytes to the picture decoder.
//!
//! The decoder is the one parser that runs on data from the network before anything
//! has vouched for it, so this is the target that matters most: a panic here ends
//! the process of whoever is showing a stream.

#![no_main]

use avconduit_relay::codec;
use avconduit_relay::wire::{Field, Layout};
use libfuzzer_sys::fuzz_target;

const LAYOUTS: [Layout; 5] = [
    Layout::Shq0,
    Layout::Shq2,
    Layout::Shq4,
    Layout::Shq7,
    Layout::Shq9,
];

fuzz_target!(|data: &[u8]| {
    // Three bytes select the layout and the geometry; anything shorter has nothing to
    // slice.
    if data.len() < 3 {
        return;
    }

    // The first byte picks the layout and the next two pick a small geometry, so
    // the fuzzer can reach every combination without needing three inputs.
    let layout = LAYOUTS[usize::from(data[0]) % LAYOUTS.len()];
    let width = 16 + u32::from(data.get(1).copied().unwrap_or(0)) % 64;
    let height = 16 + u32::from(data.get(2).copied().unwrap_or(0)) % 64;
    let payload = &data[3..];

    let _ = codec::decode(payload, layout, width, height, Field::Progressive);
});
