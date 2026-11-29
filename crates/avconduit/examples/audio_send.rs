//! Publishes a source that carries audio and video.
//!
//! Run with `cargo run -p avconduit --example audio_send`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{
    AudioFrame, ConduitError, Kinds, PixelFormat, SampleFormat, Sender, SenderConfig, VideoFrame,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const BLOCK: usize = 480; // ten milliseconds at 48 kHz

fn main() -> Result<(), ConduitError> {
    let sender = Sender::create(
        "Tone",
        Kinds::video() | Kinds::AUDIO,
        SenderConfig::default(),
    )?;

    println!(
        "publishing {} on {} (port {:?})",
        sender.name(),
        sender.transport().label(),
        sender.port()
    );

    let started = Instant::now();
    let mut pictures = 0u64;
    let mut blocks = 0u64;

    while started.elapsed() < Duration::from_secs(30) {
        let tick = started.elapsed().as_secs_f32();

        match sender.send_video(picture(tick)) {
            Ok(()) => pictures += 1,
            Err(ConduitError::Backpressure) => {}
            Err(error) => return Err(error),
        }

        match sender.send_audio(tone(blocks as f32 * 0.01)) {
            Ok(()) => blocks += 1,
            Err(ConduitError::Backpressure) => {}
            Err(error) => return Err(error),
        }

        std::thread::sleep(Duration::from_millis(10));
    }

    println!("sent {pictures} pictures and {blocks} audio blocks");

    Ok(())
}

fn picture(tick: f32) -> VideoFrame {
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    let shift = ((tick * 64.0) as u32) % 256;

    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            pixels.push(((x * 255 / WIDTH) as u8).wrapping_add(shift as u8));
            pixels.push((y * 255 / HEIGHT) as u8);
            pixels.push(128);
            pixels.push(0xFF);
        }
    }

    let data: Arc<[u8]> = pixels.into();

    VideoFrame::new(PixelFormat::Rgba8, WIDTH, HEIGHT, data).expect("a well formed frame")
}

fn tone(seconds: f32) -> AudioFrame {
    let mut bytes = Vec::with_capacity(BLOCK * 2 * 4);
    let mut phase = seconds * 440.0;

    for _ in 0..BLOCK {
        let value = (phase * std::f32::consts::TAU).sin() * 0.2;
        phase += 1.0 / RATE as f32;

        bytes.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    AudioFrame::new(RATE, CHANNELS, SampleFormat::F32, bytes.into()).expect("an audio block")
}
