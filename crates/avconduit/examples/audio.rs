//! Receives audio from the first source that carries it.
//!
//! Run with `cargo run -p avconduit --example audio`.

use std::time::{Duration, Instant};

use avconduit::{Discovery, DiscoveryConfig, Receiver, ReceiverConfig};

fn main() -> Result<(), avconduit::ConduitError> {
    let discovery = Discovery::new(DiscoveryConfig::default())?;

    let source = loop {
        discovery.refresh()?;

        if let Some(source) = discovery
            .sources()
            .into_iter()
            .find(|source| source.has_audio())
        {
            break source;
        }

        std::thread::sleep(Duration::from_millis(500));
    };

    println!("opening {}", source.name);

    let receiver = Receiver::open(source.id, ReceiverConfig::default())?;
    let started = Instant::now();

    while started.elapsed() < Duration::from_secs(10) {
        if let Some(frame) = receiver.recv_audio_timeout(Duration::from_millis(100)) {
            let peak = peak_sample(frame.data());

            println!(
                "{} Hz, {} channels, {} samples, peak {peak}",
                frame.rate(),
                frame.channels(),
                frame.samples()
            );
        }
    }

    Ok(())
}

fn peak_sample(bytes: &[u8]) -> i16 {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .map(i16::unsigned_abs)
        .max()
        .unwrap_or(0) as i16
}
