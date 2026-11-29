//! Publishes a source for the compatibility checks.
//!
//! Run as a child process: a process that also loads the reference runtime ends up
//! with two responders answering for the same host name, and the peer's finder then
//! cannot resolve what we announce. Real deployments keep the library in its own
//! process too, so this is also the faithful arrangement.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{AudioFrame, Kinds, PixelFormat, SampleFormat, Sender, SenderConfig, VideoFrame};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sender = Sender::create(
        "avconduit probe",
        Kinds::VIDEO | Kinds::AUDIO,
        SenderConfig::default(),
    )?;

    println!("port: {:?}", sender.port());
    use std::io::Write;
    std::io::stdout().flush().ok();

    let pixels: Arc<[u8]> = vec![128u8; (WIDTH * HEIGHT * 4) as usize].into();
    let frame = VideoFrame::new(PixelFormat::Rgba8, WIDTH, HEIGHT, pixels)?;

    let samples = 480usize;
    let mut data = Vec::with_capacity(samples * 8);

    for sample in 0..samples {
        let value = ((sample as f32) * 0.05).sin() * 0.25;

        data.extend_from_slice(&value.to_le_bytes());
        data.extend_from_slice(&value.to_le_bytes());
    }

    let block = AudioFrame::new(48_000, 2, SampleFormat::F32, data.into())?;

    let started = Instant::now();

    while started.elapsed() < Duration::from_secs(120) {
        let _ = sender.send_video(frame.clone());
        let _ = sender.send_audio(block.clone());

        std::thread::sleep(Duration::from_millis(33));
    }

    Ok(())
}
