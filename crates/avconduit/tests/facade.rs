//! What the facade promises regardless of which transports are built in.

use avconduit::{
    AudioFrame, ConduitError, Discovery, DiscoveryConfig, Kinds, ReceiverConfig, SampleFormat,
    Sender, SenderConfig, Transport, available_transports,
};

#[test]
fn every_built_in_transport_is_listed_once() {
    let transports = available_transports();

    assert!(transports.contains(&Transport::Relay));
    assert!(transports.contains(&Transport::Endpoint));
    assert_eq!(transports.len(), 2);
}

#[test]
fn discovery_watches_the_transports_it_is_told_to() {
    let only_video = Discovery::new(DiscoveryConfig {
        endpoint: false,
        ..DiscoveryConfig::default()
    })
    .expect("discovery");

    assert_eq!(only_video.transports(), vec![Transport::Relay]);
}

#[test]
fn discovery_with_no_transport_is_quiet() {
    let discovery = Discovery::new(DiscoveryConfig {
        relay: false,
        endpoint: false,
        ..DiscoveryConfig::default()
    })
    .expect("discovery");

    assert!(discovery.transports().is_empty());
    assert!(discovery.sources().is_empty());
    discovery.refresh().expect("an empty sweep succeeds");
}

#[test]
fn a_source_needs_a_name() {
    let error = Sender::create("", Kinds::video(), SenderConfig::default()).expect_err("no name");

    assert!(matches!(error, ConduitError::Config(_)));
}

#[test]
fn a_source_carries_at_least_one_kind() {
    let error =
        Sender::create("Program", Kinds::empty(), SenderConfig::default()).expect_err("no kinds");

    assert!(matches!(error, ConduitError::Config(_)));
}

#[test]
fn a_video_source_binds_a_listening_port() {
    let sender = Sender::create("Program", Kinds::video(), SenderConfig::default())
        .expect("a video source opens a listener");

    let port = sender.port().expect("the local transport listens");

    assert_ne!(port, 0);
}

#[test]
fn audio_is_accepted_by_the_local_transport() {
    let sender = Sender::create(
        "Program",
        Kinds::video() | Kinds::AUDIO,
        SenderConfig::default(),
    )
    .expect("a source");

    let frame = AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0u8; 8].into()).expect("audio");

    // With no receiver connected the source reports backpressure; what matters is
    // that audio is no longer refused as unsupported.
    assert!(!matches!(
        sender.send_audio(frame),
        Err(ConduitError::Unsupported(_))
    ));
}

#[test]
fn receiver_defaults_exclude_metadata() {
    let config = ReceiverConfig::default();

    assert!(config.kinds.contains(Kinds::VIDEO));
    assert!(config.kinds.contains(Kinds::AUDIO));
    assert!(!config.kinds.contains(Kinds::METADATA));
}

/// A discovery server with one registered source, and the registration that keeps it.
#[cfg(feature = "relay")]
fn server_with_a_source() -> (avconduit::Server, avconduit::Registration) {
    use std::time::{Duration, Instant};

    let server = avconduit::Server::bind("127.0.0.1:0").expect("bind the server");
    let registration = avconduit::Registration::register(
        server.local_addr(),
        "STUDIO (Main)",
        5961,
        &["public", "green"],
    )
    .expect("register the source");

    // The server handles the registration on its own thread; wait until it is
    // listed so a test never depends on that timing.
    let deadline = Instant::now() + Duration::from_secs(5);

    while server.sources().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the server never listed the registered source"
        );

        std::thread::sleep(Duration::from_millis(5));
    }

    (server, registration)
}

#[cfg(feature = "relay")]
#[test]
fn a_server_source_is_listed_with_name_port_and_groups() {
    let (server, _registration) = server_with_a_source();
    let sources = avconduit::server_sources(server.local_addr()).expect("query the server");

    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "STUDIO (Main)");
    assert_eq!(sources[0].id.transport(), Transport::Relay);

    let listed = server.sources();

    assert_eq!(listed[0].port(), 5961);
    assert_eq!(listed[0].groups(), ["public", "green"]);
}

#[cfg(feature = "relay")]
#[test]
fn discovery_can_browse_through_a_server_instead_of_multicast() {
    let (server, _registration) = server_with_a_source();
    let discovery = Discovery::through_server(DiscoveryConfig::default(), server.local_addr())
        .expect("browse through the server");

    assert_eq!(discovery.transports(), vec![Transport::Relay]);
    discovery.refresh().expect("a refresh through the server");

    assert_eq!(discovery.sources().len(), 1);
    assert_eq!(discovery.sources()[0].name, "STUDIO (Main)");
}
