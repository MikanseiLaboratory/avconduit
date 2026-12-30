//! What the facade promises regardless of which transports are built in.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{
    AudioFrame, BitDepth, ColorDescription, ColorMatrixKind, ConduitError, Discovery,
    DiscoveryConfig, Event, Kinds, KvmButtons, KvmEvent, PictureInfo, PixelFormat, Receiver,
    ReceiverConfig, ReconnectPolicy, RoutingTarget, SampleFormat, Sender, SenderConfig,
    StreamQuality, TallyState, Transport, VideoFrame, available_transports,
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
fn a_routing_source_cannot_accept_remote_input() {
    let config = SenderConfig::default()
        .with_routing(RoutingTarget::new("192.0.2.1:5961"))
        .with_input(true);
    let error =
        Sender::create("Router", Kinds::empty(), config).expect_err("a router sends no caps");

    assert!(matches!(error, ConduitError::Config(_)));
}

#[test]
fn a_video_source_binds_a_listening_port() {
    let sender = Sender::create("Program", Kinds::video(), SenderConfig::default())
        .expect("a video source opens a listener");

    let port = sender.port().expect("the local transport listens");

    assert_ne!(port, 0);
}

/// The facade turns remote input on, and the source advertises only the capability:
/// it names no endpoint, so `PeerInfo::remote_input` stays `None` (`kvm.md` §1.1,
/// §1.2).
#[test]
fn the_facade_advertises_remote_input_without_naming_an_endpoint() {
    let sender = Sender::create(
        "Input Source",
        Kinds::video(),
        SenderConfig::default().with_input(true),
    )
    .expect("a source that accepts remote input");
    let port = sender.port().expect("the local transport listens");
    let receiver = Receiver::open_at(&format!("127.0.0.1:{port}"), ReceiverConfig::default())
        .expect("open the source");
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        let advertised = receiver
            .peer_info()
            .is_some_and(|info| info.capability("ntk_kvm") == Some("true"));

        if advertised {
            let info = receiver.peer_info().expect("the peer info is present");

            assert_eq!(
                info.remote_input, None,
                "the source named a remote-input endpoint instead of only advertising it"
            );
            receiver.close();

            return;
        }

        assert!(
            Instant::now() < deadline,
            "the source never advertised remote input: {:?}",
            receiver.peer_info()
        );

        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The facade exposes both halves of remote input: the receiver sends events and the
/// source's caller reads them, in order, with the fields it sent
/// (`docs/protocol/kvm.md` §5, §6).
#[test]
fn the_facade_carries_remote_input_events() {
    let sender = Sender::create(
        "Input Source",
        Kinds::video(),
        SenderConfig::default().with_input(true),
    )
    .expect("a source that accepts remote input");
    let port = sender.port().expect("the local transport listens");
    let receiver = Receiver::open_at(
        &format!("127.0.0.1:{port}"),
        ReceiverConfig {
            reconnect: ReconnectPolicy::None,
            ..ReceiverConfig::default()
        },
    )
    .expect("open the source");

    let events = [
        KvmEvent::pointer(1_000, 2_000, KvmButtons::NONE),
        KvmEvent::key(b'p', true),
        KvmEvent::key(b'p', false),
    ];

    for event in events {
        receiver.send_kvm(event).expect("send a remote-input event");
    }

    for expected in events {
        let deadline = Instant::now() + Duration::from_secs(10);

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());

            assert!(
                !remaining.is_zero(),
                "the facade never delivered remote-input event {expected:?}"
            );

            match sender.recv_event(remaining.min(Duration::from_millis(5))) {
                Some(Event::Kvm(event)) => {
                    assert_eq!(event, expected);

                    break;
                }
                Some(other) => panic!("the source reported {other:?} instead of an input event"),
                None => {}
            }
        }
    }

    receiver.close();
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

/// A loopback source and receiver over the facade, for the tests that need media.
#[cfg(feature = "relay")]
fn loopback_source() -> (Sender, Receiver) {
    let sender = Sender::create("Quality Source", Kinds::video(), SenderConfig::default())
        .expect("a video source");
    let port = sender.port().expect("the source listens");
    let receiver = Receiver::open_at(
        &format!("127.0.0.1:{port}"),
        ReceiverConfig {
            reconnect: ReconnectPolicy::None,
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the receiver");

    (sender, receiver)
}

/// Waits until `receiver` has read the tally echo `expected` through both
/// `PeerInfo` and `Receiver::tally_state`.
#[cfg(feature = "relay")]
fn wait_for_peer_tally(receiver: &Receiver, expected: TallyState) {
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        let info = receiver.peer_info();

        if let Some(info) = &info
            && info.on_program == expected.program
            && info.on_preview == expected.preview
        {
            assert_eq!(receiver.tally_state(), expected);

            return;
        }

        assert!(
            Instant::now() < deadline,
            "the receiver never saw the tally echo {expected:?}: {info:?}"
        );

        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The facade exposes program and preview independently, reports the combined
/// tally at the source, and updates the `PeerInfo` each receiver reads from the
/// echo (`control.md` §3.7).
#[cfg(feature = "relay")]
#[test]
fn the_facade_exposes_program_and_preview_tally_independently() {
    let (sender, first) = loopback_source();
    let port = sender.port().expect("the source listens");
    let second = Receiver::open_at(
        &format!("127.0.0.1:{port}"),
        ReceiverConfig {
            reconnect: ReconnectPolicy::None,
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the second receiver");

    assert_eq!(sender.tally_state(), TallyState::OFF);
    assert_eq!(first.tally_state(), TallyState::OFF);
    assert_eq!(second.tally_state(), TallyState::OFF);

    // Preview alone reaches both receivers as preview, with program off.
    first
        .set_tally_state(false, true)
        .expect("set the preview tally");
    wait_for_peer_tally(&first, TallyState::new(false, true));
    wait_for_peer_tally(&second, TallyState::new(false, true));
    assert_eq!(sender.tally_state(), TallyState::new(false, true));

    // Program from the second receiver joins the first receiver's preview.
    second
        .set_tally_state(true, false)
        .expect("set the program tally");
    wait_for_peer_tally(&first, TallyState::new(true, true));
    wait_for_peer_tally(&second, TallyState::new(true, true));
    assert_eq!(sender.tally_state(), TallyState::new(true, true));

    // The existing one-flag call still means program on and preview off.
    first.set_tally(true).expect("set the program tally");
    wait_for_peer_tally(&first, TallyState::new(true, false));
    wait_for_peer_tally(&second, TallyState::new(true, false));
    assert_eq!(sender.tally_state(), TallyState::new(true, false));

    // Clearing both flags on one receiver leaves the other's program tally on;
    // the legacy clear on the last receiver turns the combination off.
    first
        .set_tally_state(false, false)
        .expect("clear both tallies");
    second.set_tally(false).expect("clear the program tally");
    wait_for_peer_tally(&first, TallyState::OFF);
    wait_for_peer_tally(&second, TallyState::OFF);
    assert_eq!(sender.tally_state(), TallyState::OFF);
}

/// A mid-grey RGBA picture.
#[cfg(feature = "relay")]
fn grey(width: u32, height: u32) -> VideoFrame {
    let pixels = vec![128u8; (width as usize) * (height as usize) * 4];

    VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(pixels.into_boxed_slice()),
    )
    .expect("a well formed frame")
}

/// Offers pictures until one of the expected size reaches the receiver.
///
/// Pictures from before a quality change may still be queued, so this reads until the
/// size that belongs to the stream under test arrives rather than trusting the first
/// one. Offering the frame repeatedly is what waits out the moment before the receiver
/// has built its media path.
#[cfg(feature = "relay")]
fn round_trip(
    sender: &Sender,
    receiver: &Receiver,
    frame: &VideoFrame,
    expected: (u32, u32),
) -> VideoFrame {
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        assert!(
            Instant::now() < deadline,
            "the receiver never delivered a {expected:?} picture"
        );

        match sender.send_video(frame.clone()) {
            Ok(()) | Err(ConduitError::Backpressure) => {}
            Err(error) => panic!("the source could not send a picture: {error}"),
        }

        let poll = Instant::now() + Duration::from_millis(50);

        while Instant::now() < poll {
            let Some(picture) = receiver.recv_video(Duration::from_millis(10)) else {
                continue;
            };

            if (picture.width(), picture.height()) == expected {
                return picture;
            }
        }
    }
}

/// Offers pictures until one arrives into the caller's own buffer.
///
/// Like [`round_trip`], the first offers wait out the moment before the receiver has
/// built its media path.
#[cfg(feature = "relay")]
fn round_trip_into(
    sender: &Sender,
    receiver: &Receiver,
    frame: &VideoFrame,
    out: &mut [u8],
) -> PictureInfo {
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        assert!(
            Instant::now() < deadline,
            "the receiver never delivered a picture into the buffer"
        );

        match sender.send_video(frame.clone()) {
            Ok(()) | Err(ConduitError::Backpressure) => {}
            Err(error) => panic!("the source could not send a picture: {error}"),
        }

        let poll = Instant::now() + Duration::from_millis(50);

        while Instant::now() < poll {
            match receiver.recv_video_into(Duration::from_millis(10), out) {
                Ok(Some(info)) => return info,
                Ok(None) => continue,
                Err(error) => panic!("the receiver refused a picture that fits: {error}"),
            }
        }
    }
}

/// The facade exposes the caller's-buffer path and writes the same picture into one
/// buffer over and over.
#[cfg(feature = "relay")]
#[test]
fn the_facade_delivers_pictures_into_a_reused_buffer() {
    let (sender, receiver) = loopback_source();

    let (width, height) = (64, 16);
    let needed = width as usize * PixelFormat::Rgba8.bytes_per_pixel() * height as usize;

    // One buffer for the whole run: the delivery writes into it and nothing here
    // replaces it.
    let mut buffer = vec![0xAAu8; needed];
    let address = buffer.as_ptr();

    for round in 0..3 {
        let info = round_trip_into(&sender, &receiver, &grey(width, height), &mut buffer);

        assert_eq!(info.format, PixelFormat::Rgba8, "round {round}");
        assert_eq!((info.width, info.height), (width, height), "round {round}");
        assert_eq!(
            info.stride,
            width as usize * PixelFormat::Rgba8.bytes_per_pixel()
        );
        assert!(
            info.pts.is_some(),
            "round {round} lost the source's timestamp"
        );

        // The source encoded mid-grey, so every delivered pixel is still mid-grey.
        for pixel in buffer.as_chunks::<4>().0 {
            assert_eq!(pixel, &[128, 128, 128, 0xFF], "round {round}");
        }

        assert_eq!(
            buffer.as_ptr(),
            address,
            "the caller's buffer was replaced between pictures"
        );
    }
}

/// The facade's caller-buffer path reports the depth and the colour description the
/// source stated (`video.md` §2.3, §2.4).
#[cfg(feature = "relay")]
#[test]
fn the_facade_reports_the_depth_and_colour_the_source_stated() {
    let (sender, receiver) = loopback_source();

    let (width, height) = (64, 16);
    let needed = width as usize * PixelFormat::Rgba8.bytes_per_pixel() * height as usize;
    let mut buffer = vec![0u8; needed];

    let description = ColorDescription {
        matrix: ColorMatrixKind::Bt601,
        ..ColorDescription::DEFAULT
    };
    let frame = grey(width, height)
        .with_color(description)
        .with_bit_depth(BitDepth::Ten);

    let info = round_trip_into(&sender, &receiver, &frame, &mut buffer);

    assert_eq!(info.color, description);
    assert_eq!(info.bit_depth, BitDepth::Ten);
    assert_eq!(info.declared_bit_depth, Some(BitDepth::Ten));
}

/// The facade exposes the quality request, the source follows it, and the pictures come
/// back at the reduced size (`control.md` §3.7).
#[cfg(feature = "relay")]
#[test]
fn a_receiver_can_ask_for_the_reduced_stream_over_the_facade() {
    let (sender, receiver) = loopback_source();

    let full = round_trip(&sender, &receiver, &grey(64, 16), (64, 16));

    assert_eq!(full.width(), 64);
    assert_eq!(sender.stream_quality(), StreamQuality::Full);
    assert_eq!(receiver.requested_quality(), StreamQuality::Full);

    receiver
        .request_quality(StreamQuality::Reduced)
        .expect("ask the source for the reduced stream");

    assert_eq!(receiver.requested_quality(), StreamQuality::Reduced);

    // The request travels on the control connection; wait until the source has taken
    // it up before offering the picture whose size is under test.
    let deadline = Instant::now() + Duration::from_secs(10);

    while sender.stream_quality() != StreamQuality::Reduced {
        assert!(
            Instant::now() < deadline,
            "the source did not switch to the reduced stream"
        );

        std::thread::sleep(Duration::from_millis(5));
    }

    let reduced = round_trip(&sender, &receiver, &grey(64, 16), (32, 8));

    assert_eq!(reduced.width(), 32);

    // And the full stream comes back on request.
    receiver
        .request_quality(StreamQuality::Full)
        .expect("ask the source for the full stream");

    while sender.stream_quality() != StreamQuality::Full {
        assert!(
            Instant::now() < deadline,
            "the source did not return to the full stream"
        );

        std::thread::sleep(Duration::from_millis(5));
    }

    let restored = round_trip(&sender, &receiver, &grey(64, 16), (64, 16));

    assert_eq!(restored.height(), 16);
}

/// A facade source configured as a router points a receiver at the real source, which
/// is how `SenderConfig::routing` and `ReceiverConfig::follow_routing` meet.
#[cfg(feature = "relay")]
#[test]
fn a_facade_router_points_at_a_real_source() {
    let source = Sender::create("Quality Source", Kinds::video(), SenderConfig::default())
        .expect("a video source");
    let source_port = source.port().expect("the source listens");

    let router = Sender::create(
        "Router",
        Kinds::empty(),
        SenderConfig::default().with_routing(
            RoutingTarget::new(format!("127.0.0.1:{source_port}")).with_name("Quality Source"),
        ),
    )
    .expect("a routing source");
    let router_port = router.port().expect("the router listens");

    assert!(
        router.kinds().is_empty(),
        "a routing source must not report media of its own"
    );

    let receiver = Receiver::open_at(
        &format!("127.0.0.1:{router_port}"),
        ReceiverConfig {
            reconnect: ReconnectPolicy::None,
            ..ReceiverConfig::default()
        },
    )
    .expect("connect the receiver to the router");

    let picture = round_trip(&source, &receiver, &grey(64, 16), (64, 16));

    assert_eq!((picture.width(), picture.height()), (64, 16));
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

/// A group request narrows the list, and no request lists everything
/// (`discovery.md` §3.4). The registry is deterministic: two registrations, two
/// queries.
#[cfg(feature = "relay")]
#[test]
fn browsing_one_group_lists_only_its_sources_through_a_server() {
    let server = avconduit::Server::bind("127.0.0.1:0").expect("bind the server");
    let _public = avconduit::Registration::register(
        server.local_addr(),
        "STUDIO (Public)",
        5961,
        &["public"],
    )
    .expect("register the public source");
    let _green =
        avconduit::Registration::register(server.local_addr(), "STUDIO (Green)", 5962, &["green"])
            .expect("register the green source");

    let deadline = Instant::now() + Duration::from_secs(5);

    while server.sources().len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the server never listed both registered sources"
        );

        std::thread::sleep(Duration::from_millis(5));
    }

    let green = Discovery::through_server(
        DiscoveryConfig {
            groups: vec!["green".to_owned()],
            ..DiscoveryConfig::default()
        },
        server.local_addr(),
    )
    .expect("browse one group");
    green.refresh().expect("a refresh through the server");

    let green_sources = green.sources();

    assert_eq!(green_sources.len(), 1);
    assert_eq!(green_sources[0].name, "STUDIO (Green)");
    assert_eq!(green_sources[0].groups.as_slice(), ["green".to_owned()]);
    // A registration carries groups only, so the server path advertises no TXT
    // attributes (`discovery.md` §3.10).
    assert!(green_sources[0].attributes().is_empty());

    let all = Discovery::through_server(DiscoveryConfig::default(), server.local_addr())
        .expect("browse every group");
    all.refresh().expect("a refresh through the server");

    let listed = all.sources();
    let names: Vec<&str> = listed.iter().map(|source| source.name.as_str()).collect();

    assert_eq!(names, ["STUDIO (Green)", "STUDIO (Public)"]);
}
