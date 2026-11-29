//! Receives the first video source it finds, from a `tokio` task.
//!
//! Run with `cargo run -p avconduit --features tokio --example async_receive`.

use std::time::{Duration, Instant};

use avconduit::{AsyncDiscovery, AsyncReceiver, DiscoveryConfig, Event, ReceiverConfig};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), avconduit::ConduitError> {
    let discovery = AsyncDiscovery::new(DiscoveryConfig::default()).await?;

    let source = loop {
        discovery.refresh().await?;

        if let Some(source) = discovery
            .sources()
            .into_iter()
            .find(|source| source.has_video())
        {
            break source;
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    };

    println!("opening {}", source.name);

    let receiver = AsyncReceiver::open(source.id, ReceiverConfig::default()).await?;
    let started = Instant::now();
    let mut pictures = 0u64;

    while started.elapsed() < Duration::from_secs(10) {
        match receiver.recv(Duration::from_millis(200)).await {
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
            Some(_) | None => {}
        }
    }

    let stats = receiver.statistics();

    println!(
        "{} pictures, {} bytes, {} dropped",
        stats.video.frames, stats.video.bytes, stats.video.dropped
    );

    Ok(())
}
