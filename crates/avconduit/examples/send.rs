//! Publishes a test pattern.
//!
//! Run with `cargo run -p avconduit --example send`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{Kinds, PixelFormat, Sender, SenderConfig, VideoFrame};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;

fn main() -> Result<(), avconduit::ConduitError> {
    let sender = Sender::create("Test Pattern", Kinds::video(), SenderConfig::default())?;

    println!(
        "publishing {} on {}",
        sender.name(),
        sender.transport().label()
    );

    let frame_rate = Duration::from_millis(33);
    let started = Instant::now();
    let mut sent = 0u64;

    while started.elapsed() < Duration::from_secs(10) {
        let tick = started.elapsed().as_secs_f32();

        match sender.send_video(pattern(tick)) {
            Ok(()) => sent += 1,
            Err(avconduit::ConduitError::Backpressure) => {}
            Err(error) => return Err(error),
        }

        std::thread::sleep(frame_rate);
    }

    println!("sent {sent} pictures");

    Ok(())
}

fn pattern(tick: f32) -> VideoFrame {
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
