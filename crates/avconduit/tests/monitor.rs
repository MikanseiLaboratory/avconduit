//! Watching the source list go up and down.

use std::time::{Duration, Instant};

use avconduit::{
    Discovery, DiscoveryConfig, DiscoveryEvent, Kinds, Receiver, ReceiverConfig, Registration,
    Sender, SenderConfig, Server,
};

/// A subscriber is told when a source registers and when it withdraws.
///
/// The registry is used instead of multicast because the order is then the test's, not
/// the network's: no browser has to guess whether a packet was lost.
#[test]
fn a_subscriber_is_told_when_a_source_appears_and_leaves() {
    let server = Server::bind("127.0.0.1:0").expect("a registry");
    let address = server.local_addr().to_string();

    let discovery =
        Discovery::through_server(DiscoveryConfig::default(), &address).expect("a browser");
    let events = discovery.subscribe();

    // A source that really exists, so the registered port is one a receiver could use.
    let source =
        Sender::create("Watched", Kinds::video(), SenderConfig::default()).expect("a source");
    let port = source.port().expect("a port");

    discovery.refresh().expect("the browser starts");

    let registration = Registration::register(&address, "HOST (Watched)", port, &["public"])
        .expect("a registration");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut appeared = false;

    while !appeared {
        assert!(Instant::now() < deadline, "no source appeared");
        discovery.refresh().expect("a sweep");

        while let Ok(event) = events.try_recv() {
            if let DiscoveryEvent::Added(info) = event {
                assert!(
                    info.name.contains("Watched"),
                    "the event named {}",
                    info.name
                );
                assert!(info.has_video(), "the entry says what it carries");

                appeared = true;
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    // The caller can open it, which is the point of knowing about it.
    let receiver = Receiver::open_at(&format!("127.0.0.1:{port}"), ReceiverConfig::default())
        .expect("a receiver");
    drop(receiver);

    // Withdrawing is what dropping the registration does.
    drop(registration);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut vanished = false;

    while !vanished {
        assert!(Instant::now() < deadline, "no source left");
        discovery.refresh().expect("a sweep");

        while let Ok(event) = events.try_recv() {
            if let DiscoveryEvent::Removed(_) = event {
                vanished = true;
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }
}
