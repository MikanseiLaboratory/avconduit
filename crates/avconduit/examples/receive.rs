//! Receives the first video source it finds and reports frames.
//!
//! Run with `cargo run -p avconduit --example receive`.

use std::time::{Duration, Instant};

use avconduit::{Discovery, DiscoveryConfig, Event, Receiver, ReceiverConfig};

fn main() -> Result<(), avconduit::ConduitError> {
    let discovery = Discovery::new(DiscoveryConfig::default())?;

    let source = loop {
        discovery.refresh()?;

        if let Some(source) = discovery
            .sources()
            .into_iter()
            .find(|source| source.has_video())
        {
            break source;
        }

        std::thread::sleep(Duration::from_millis(500));
    };

    println!("opening {}", source.name);

    let receiver = Receiver::open(source.id, ReceiverConfig::default())?;
    let started = Instant::now();
    let mut pictures = 0u64;

    while started.elapsed() < Duration::from_secs(10) {
        match receiver.recv(Duration::from_millis(200)) {
            Some(Event::Video(frame)) => {
                pictures += 1;

                if pictures % 30 == 1 {
                    println!(
                        "{}x{} {} ({} pictures)",
                        frame.width(),
                        frame.height(),
                        frame.format(),
                        pictures
                    );
                }
            }
            Some(Event::State(state)) => println!("state: {state:?}"),
            Some(_) => {}
            None => {}
        }
    }

    let stats = receiver.statistics();

    println!(
        "{} pictures, {} bytes, {} dropped, {} reconnects",
        stats.video.frames, stats.video.bytes, stats.video.dropped, stats.reconnects
    );

    Ok(())
}
