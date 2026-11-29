//! Lists every source visible on the network.
//!
//! Run with `cargo run -p avconduit --example discover`.

use std::time::Duration;

use avconduit::{Discovery, DiscoveryConfig};

fn main() -> Result<(), avconduit::ConduitError> {
    let discovery = Discovery::new(DiscoveryConfig::default())?;

    println!("transports: {:?}", discovery.transports());
    println!("vector path: {}", avconduit::simd_capabilities().name());

    for round in 0..5 {
        discovery.refresh()?;

        if round == 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    let sources = discovery.sources();

    if sources.is_empty() {
        println!("no sources answered");
    }

    for source in sources {
        println!(
            "{:<40} {:<16} {}",
            source.name,
            source.kinds.to_string(),
            source.id.transport().label()
        );
    }

    Ok(())
}
