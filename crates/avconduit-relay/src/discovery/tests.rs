//! End-to-end tests for the discovery server, over loopback only.
//!
//! The server binds a kernel-chosen port on `127.0.0.1`, our own client registers a
//! source with it, and a finder connection — our own [`client`] or raw bytes where a
//! test is about the wire — asks for the list. No external peer is involved, so a
//! failure is ours.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::client::{self, Registration};
use super::clock::ManualClock;
use super::device::{Device, DeviceKind};
use super::message;
use super::server::Server;
use super::{
    Advertisement, Monitor, MonitorEvent, SERVICE_TYPE, groups_from_txt, host_name, locator_of,
};
use crate::wire::{names, obfuscate};

/// A locator is stable across calls and distinct between names.
#[test]
fn a_locator_is_stable_and_distinct() {
    let first = locator_of(&format!("HOST (Camera 1).{SERVICE_TYPE}"));
    let again = locator_of(&format!("HOST (Camera 1).{SERVICE_TYPE}"));
    let other = locator_of(&format!("HOST (Camera 2).{SERVICE_TYPE}"));

    assert_eq!(first, again);
    assert_ne!(first, other);
}

/// The group key's defaults are the documented ones: absent is `public`, an empty
/// value is no group, and a name keeps its whitespace for the comparison to trim
/// (`discovery.md` §3.4).
#[test]
fn txt_group_defaults_are_public_and_none() {
    assert_eq!(groups_from_txt(None), [names::GROUP_PUBLIC.to_owned()]);

    assert!(groups_from_txt(Some("")).is_empty());
    assert!(groups_from_txt(Some(" , ")).is_empty());

    assert_eq!(
        groups_from_txt(Some(" Green , Public ")),
        [" Green ".to_owned(), " Public ".to_owned()]
    );
}

/// The multicast browser reports the whole TXT record, not only the fields this
/// library interprets (`discovery.md` §3.4).
#[test]
fn the_browser_keeps_the_groups_and_attributes_of_a_txt_record() {
    use std::sync::Arc;

    use avconduit_core::SourceBrowser;
    use avconduit_net::Queue;
    use avconduit_net::mdns::{DiscoveryEvent, ResolvedService};

    use super::Browser;

    let browser = Browser::default();
    let queue = Arc::new(Queue::new(8));

    *super::lock(&browser.queue) = Some(Arc::clone(&queue));

    queue.push(DiscoveryEvent::Resolved(ResolvedService {
        fullname: format!("STUDIO (Main).{SERVICE_TYPE}"),
        instance: "STUDIO (Main)".to_owned(),
        host: "studio.local.".to_owned(),
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        port: 5961,
        txt: vec![
            (names::TXT_GROUPS.to_owned(), " Green , Studio ".to_owned()),
            ("routing".to_owned(), String::new()),
            (names::EXTENSION_TOKENS.to_owned(), "resume/1".to_owned()),
        ],
    }));

    assert_eq!(browser.poll().len(), 1);

    let sources = browser.sources();

    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].label, "STUDIO (Main)");
    assert_eq!(
        sources[0].groups.as_slice(),
        [" Green ".to_owned(), " Studio ".to_owned()]
    );
    assert_eq!(
        sources[0].attributes.as_slice(),
        [
            (names::TXT_GROUPS.to_owned(), " Green , Studio ".to_owned()),
            (names::TXT_ROUTING.to_owned(), String::new()),
            (names::EXTENSION_TOKENS.to_owned(), "resume/1".to_owned()),
        ]
    );
    assert!(
        sources[0].routing,
        "the bare routing key is not a first-class answer"
    );
}

/// A routing source advertises the bare `routing` key and nothing carries a value for
/// it (`discovery.md` §3.4).
#[test]
fn a_routing_source_advertises_the_bare_routing_key() {
    assert!(super::routing_txt(false).is_empty());
    assert_eq!(
        super::routing_txt(true),
        [(names::TXT_ROUTING.to_owned(), String::new())]
    );

    let mut txt = super::group_txt(&["public".to_owned()]);

    txt.extend(super::routing_txt(true));

    assert_eq!(txt[0].0, names::TXT_GROUPS);
    assert_eq!(
        txt[1],
        (names::TXT_ROUTING.to_owned(), String::new()),
        "the routing key must be bare, with an empty value"
    );
}

/// The name a source publishes reads like a source and names one machine.
#[test]
fn the_published_name_reads_like_a_source() {
    let host = host_name();

    assert!(!host.is_empty());
    assert!(!host.contains(' '));
}

/// How long a test waits for each stage.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How often a test re-checks a stage that has not finished yet.
const POLL: Duration = Duration::from_millis(5);

/// A server on a kernel-chosen loopback port.
fn server() -> Server {
    Server::bind("127.0.0.1:0").expect("bind the discovery server")
}

/// Waits until `condition` holds, failing the test when it never does.
fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;

    while !condition() {
        assert!(Instant::now() < deadline, "the condition never became true");

        thread::sleep(POLL);
    }
}

/// Sends one document with its NUL terminator.
fn send(stream: &mut TcpStream, document: &str) {
    stream
        .write_all(document.as_bytes())
        .expect("write the document");
    stream.write_all(&[0]).expect("write the terminator");
}

/// Sends one document in the §3.12 obfuscated form with its NUL terminator.
fn send_obfuscated(stream: &mut TcpStream, document: &str) {
    stream
        .write_all(obfuscate::encode(document).as_bytes())
        .expect("write the obfuscated document");
    stream.write_all(&[0]).expect("write the terminator");
}

/// Reads one message and decodes it from the §3.12 obfuscated form.
fn read_obfuscated(stream: &mut TcpStream) -> String {
    let message = read_message(stream);

    assert!(
        !message.starts_with(b"<"),
        "the reply is plain XML, not obfuscated: {}",
        String::from_utf8_lossy(&message)
    );

    obfuscate::decode(&message).expect("decode the obfuscated reply")
}

/// Reads one message, terminator removed.
fn read_message(stream: &mut TcpStream) -> Vec<u8> {
    let mut message = Vec::new();
    let mut byte = [0u8; 1];

    loop {
        match stream.read(&mut byte) {
            Ok(0) => panic!("the connection closed in the middle of a message"),
            Ok(_) if byte[0] == 0 => return message,
            Ok(_) => message.push(byte[0]),
            Err(error) => panic!("reading a message failed: {error}"),
        }
    }
}

/// Waits until the monitor reports an event matching `wanted`, failing when none
/// ever arrives.
fn wait_for_event(monitor: &Monitor, mut wanted: impl FnMut(&MonitorEvent) -> bool) {
    wait_until(|| monitor.poll_events().iter().any(&mut wanted));
}

/// Fails when the monitor reports any event within a short window.
///
/// The window is deliberately short: the test asserts that nothing was sent, so a
/// late event is what matters, and a quiet loopback connection has nothing to
/// deliver.
fn expect_no_event(monitor: &Monitor) {
    let deadline = Instant::now() + Duration::from_millis(250);

    while Instant::now() < deadline {
        let events = monitor.poll_events();

        assert!(events.is_empty(), "an unexpected event arrived: {events:?}");

        thread::sleep(POLL);
    }
}

/// A source advertisement on `server`, waited for until the server holds it.
fn source_advertisement(server: &Server, name: &str, port: u16) -> Advertisement {
    let advertisement =
        Advertisement::source(server.local_addr(), name, port).expect("announce the source");
    let id = advertisement.id().to_owned();

    wait_until(|| server.devices().iter().any(|device| device.id() == id));

    advertisement
}

/// A monitor that is subscribed to `id` and whose subscription the advertiser has
/// noticed, so a later property change cannot race the subscription.
fn subscribed_monitor(
    server: &Server,
    advertisement: &Advertisement,
    properties: &[&str],
) -> Monitor {
    let monitor = Monitor::sources(server.local_addr()).expect("connect the monitor");
    let id = advertisement.id().to_owned();

    monitor
        .subscribe(&id, properties)
        .expect("subscribe the monitor");

    let listener_id = monitor.listener_id().to_owned();

    wait_until(|| advertisement.listener_ids().contains(&listener_id));

    monitor
}

fn finder(server: &Server) -> TcpStream {
    let mut stream = TcpStream::connect(server.local_addr()).expect("connect the finder");
    stream
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");

    send(&mut stream, &format!("<{}/>", names::QUERY));

    let first = read_message(&mut stream);

    assert!(
        first.starts_with(format!("<{}>", names::SOURCES).as_bytes()),
        "the finder's first message is not a source list: {}",
        String::from_utf8_lossy(&first)
    );

    stream
}

/// Whether `document` is a change wrapper of `root` around a source element.
fn is_wrapped(document: &[u8], root: &str) -> bool {
    let text = String::from_utf8_lossy(document);

    text.starts_with(&format!("<{root}>"))
        && text.ends_with(&format!("</{root}>"))
        && text.contains(&format!("<{}>", names::SOURCE))
}

/// A source registers, and a browser querying the server sees it in full.
#[test]
fn a_browser_sees_a_registered_source() {
    let server = server();

    let registration = Registration::register(
        server.local_addr(),
        "STUDIO (Main)",
        5961,
        &["public", "green"],
    )
    .expect("register the source");

    wait_until(|| server.sources().len() == 1);

    let listed = client::query(server.local_addr()).expect("query the server");

    assert_eq!(listed.len(), 1);

    let entry = &listed[0];

    assert_eq!(entry.name(), "STUDIO (Main)");
    assert_eq!(entry.port(), 5961);
    assert_eq!(entry.groups(), ["public", "green"]);
    // §3.10: the server overwrites the address with the one it saw the registration
    // from, which over loopback is the loopback address rather than the client's
    // 0.0.0.0.
    assert_eq!(entry.address(), IpAddr::V4(Ipv4Addr::LOCALHOST));

    assert_eq!(registration.name(), "STUDIO (Main)");
}

/// Dropping the registration withdraws it, and a finder that is already subscribed is
/// told (§3.10, §3.11).
#[test]
fn dropping_a_registration_removes_it_and_tells_the_finder() {
    let server = server();
    let mut finder = finder(&server);

    let registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    let added = read_message(&mut finder);

    assert!(
        is_wrapped(&added, names::ADD_SOURCE),
        "the finder was not told about the source: {}",
        String::from_utf8_lossy(&added)
    );
    assert!(
        String::from_utf8_lossy(&added).contains("STUDIO (Main)"),
        "the push does not name the source"
    );

    drop(registration);

    let removed = read_message(&mut finder);

    assert!(
        is_wrapped(&removed, names::REMOVE_SOURCE),
        "the finder was not told the source went away: {}",
        String::from_utf8_lossy(&removed)
    );

    wait_until(|| server.sources().is_empty());
    assert!(
        client::query(server.local_addr())
            .expect("query the server")
            .is_empty()
    );
}

/// Two finders that connected before the registration both see the source appear.
#[test]
fn two_finders_both_see_a_source_registered_after_they_connected() {
    let server = server();
    let mut first = finder(&server);
    let mut second = finder(&server);

    let _registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    for stream in [&mut first, &mut second] {
        let added = read_message(stream);

        assert!(
            is_wrapped(&added, names::ADD_SOURCE),
            "a finder was not told about the source: {}",
            String::from_utf8_lossy(&added)
        );
    }
}

/// A first message that is malformed, empty, or names no role closes only its own
/// connection; the server keeps serving afterwards (§3.9).
#[test]
fn a_bad_first_message_closes_only_that_connection() {
    let server = server();

    for message in [
        // An empty document.
        String::new(),
        // Not XML at all.
        "not a document".to_owned(),
        // A registration with no control port.
        format!(
            "<{source}><{name}>STUDIO (Main)</{name}></{source}>",
            source = names::SOURCE,
            name = names::SOURCE_NAME
        ),
        // A role the server does not serve.
        format!("<{}/>", names::SOURCES),
        // A monitoring-looking message that names no role.
        format!("<{}/><{}/>", names::QUERY, names::RECEIVER),
        // Two roles at once.
        format!(
            "<{}/><{}/><{}/><{}/>",
            names::QUERY,
            names::SOURCE,
            names::ADVERTISER,
            names::LISTENER
        ),
    ] {
        let mut stream = TcpStream::connect(server.local_addr()).expect("connect the bad client");
        stream
            .set_read_timeout(Some(TIMEOUT))
            .expect("set the read timeout");

        send(&mut stream, &message);

        // The server closes the connection after the first message without answering.
        let mut byte = [0u8; 1];

        match stream.read(&mut byte) {
            Ok(0) => {}
            Ok(read) => panic!("the server answered a bad first message with {read} byte(s)"),
            Err(error) => assert!(
                matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ),
                "the connection stayed open: {error}"
            ),
        }
    }

    // A connection that is closed before it says anything is just as harmless.
    let silent = TcpStream::connect(server.local_addr()).expect("connect the silent client");
    drop(silent);

    // The server still serves: a source registers and a browser finds it.
    let _registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    wait_until(|| server.sources().len() == 1);
    assert_eq!(
        client::query(server.local_addr())
            .expect("query the server")
            .len(),
        1
    );
}

/// A first message larger than the 4 MiB bound of §3.8 is refused instead of buffered
/// without end, and the server keeps serving afterwards.
#[test]
fn an_oversized_message_is_refused() {
    let server = server();
    let mut stream = TcpStream::connect(server.local_addr()).expect("connect the oversized client");

    stream
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");
    stream
        .set_write_timeout(Some(TIMEOUT))
        .expect("set the write timeout");

    // One unfinished document: no NUL terminator ever arrives, so the whole write is
    // one message as far as §3.8 is concerned.
    let block = vec![b'a'; 64 * 1024];
    let mut written = 0usize;

    while written <= message::MAX_MESSAGE {
        if stream.write_all(&block).is_err() {
            // The server closed while this test was still writing, which is the
            // refusal; the read below then sees the end of the stream.
            break;
        }

        written += block.len();
    }

    assert!(
        written > message::MAX_MESSAGE,
        "the test never offered more than the bound"
    );

    let mut byte = [0u8; 1];

    match stream.read(&mut byte) {
        Ok(0) => {}
        Ok(read) => panic!("the server answered an oversized message with {read} byte(s)"),
        Err(error) => assert!(
            matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ),
            "the connection stayed open: {error}"
        ),
    }

    // The server is unharmed.
    let _registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    wait_until(|| server.sources().len() == 1);
}

/// A second query on one finder connection is answered, but only once per second
/// (§3.11).
#[test]
fn a_requery_is_answered_once_per_second() {
    let server = server();
    let mut finder = finder(&server);

    let query = format!("<{}/>", names::QUERY);

    // The first re-query is within the second that started with the subscription, so
    // it gets no answer; the wait below is the second.
    send(&mut finder, &query);

    finder
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("set the short read timeout");

    let mut byte = [0u8; 1];

    assert!(
        finder.read(&mut byte).is_err(),
        "the server answered two queries within one second"
    );

    thread::sleep(Duration::from_millis(1_050));

    finder
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");
    send(&mut finder, &query);

    let again = read_message(&mut finder);

    assert!(
        again.starts_with(format!("<{}>", names::SOURCES).as_bytes()),
        "the second query was not answered with a list: {}",
        String::from_utf8_lossy(&again)
    );
}
/// A published source advertises the groups it was configured with.
///
/// An empty list is not the same as the absent key: it advertises the key with an empty
/// value, which a browser reads as "belongs to no group" (`discovery.md` §3.4).
#[test]
fn a_source_advertises_the_groups_it_publishes_into() {
    assert_eq!(super::group_txt(&[])[0].1, "");
    assert_eq!(super::group_txt(&["studio".to_owned()])[0].1, "studio");
    assert_eq!(
        super::group_txt(&["studio".to_owned(), " green ".to_owned()])[0].1,
        "studio,green"
    );
    assert_eq!(super::group_txt(&["  ".to_owned()])[0].1, "");
}

/// A source advertises itself, a monitor lists it, subscribes to one property and
/// receives its change (`discovery.md` §3.13, §3.14).
#[test]
fn a_source_advertises_and_a_monitor_lists_and_watches_it() {
    let server = server();
    let source = source_advertisement(&server, "STUDIO (Main)", 5961);
    let id = source.id().to_owned();

    let monitor = Monitor::sources(server.local_addr()).expect("connect the monitor");

    assert_eq!(monitor.listener_id().len(), names::LISTENER_ID_LENGTH);
    assert!(
        monitor
            .listener_id()
            .bytes()
            .all(|byte| names::LISTENER_ID_ALPHABET.contains(&byte)),
        "the listener id is outside the documented alphabet"
    );

    let listed = monitor.list().expect("list the advertisements");

    assert!(
        listed
            .iter()
            .any(|device| device.id() == id && device.name() == "STUDIO (Main)"),
        "the monitor's list does not name the advertisement: {listed:?}"
    );
    assert!(
        listed
            .iter()
            .all(|device| device.kind() == DeviceKind::Source),
        "a source monitor listed another subject"
    );

    monitor
        .subscribe(&id, &["connected-receivers"])
        .expect("subscribe to one property");

    let listener_id = monitor.listener_id().to_owned();

    wait_until(|| source.listener_ids().contains(&listener_id));

    source.set_property("connected-receivers", "1");

    wait_for_event(&monitor, |event| {
        matches!(
            event,
            MonitorEvent::Property { device_id, name, value }
                if device_id == &id && name == "connected-receivers" && value == "1"
        )
    });
}

/// Two monitors subscribed to one device both receive the same property change
/// (`discovery.md` §3.14).
#[test]
fn two_monitors_both_receive_a_property_change() {
    let server = server();
    let source = source_advertisement(&server, "STUDIO (Main)", 5961);
    let id = source.id().to_owned();

    let first = subscribed_monitor(&server, &source, &["video-codec"]);
    let second = subscribed_monitor(&server, &source, &["video-codec"]);

    wait_until(|| source.listener_ids().len() == 2);

    source.set_property("video-codec", "h264");

    for monitor in [&first, &second] {
        wait_for_event(monitor, |event| {
            matches!(
                event,
                MonitorEvent::Property { device_id, name, value }
                    if device_id == &id && name == "video-codec" && value == "h264"
            )
        });
    }
}

/// Dropping an advertisement tells its subscribed monitors that it went away
/// (`discovery.md` §3.14).
#[test]
fn dropping_an_advertisement_tells_its_monitors() {
    let server = server();
    let source = source_advertisement(&server, "STUDIO (Main)", 5961);
    let id = source.id().to_owned();
    let monitor = subscribed_monitor(&server, &source, &["connection-state"]);

    drop(source);

    wait_for_event(
        &monitor,
        |event| matches!(event, MonitorEvent::Removed { device_id } if device_id == &id),
    );

    wait_until(|| server.devices().is_empty());
}

/// Dropping a monitor tells its advertisers that the listener is gone
/// (`discovery.md` §3.14).
#[test]
fn dropping_a_monitor_tells_its_advertisers() {
    let server = server();
    let source = source_advertisement(&server, "STUDIO (Main)", 5961);
    let monitor = subscribed_monitor(&server, &source, &["connection-state"]);

    assert_eq!(source.listener_ids(), [monitor.listener_id().to_owned()]);

    drop(monitor);

    wait_until(|| source.listener_ids().is_empty());
}

/// The six source counters are only reported to a monitor that asked for them by
/// name, and then not more often than once every five seconds (`discovery.md`
/// §3.13).
///
/// The five-second period is driven by a manual clock, not slept through.
#[test]
fn a_counter_is_sent_only_when_asked_and_at_most_once_every_five_seconds() {
    let server = server();
    let clock = Arc::new(ManualClock::new());
    let driven: Arc<dyn super::clock::Clock> = clock.clone();
    let source = Advertisement::connect_with_clock(
        server.local_addr(),
        Device::source("STUDIO (Main)", 5961),
        driven,
    )
    .expect("announce the source");
    let id = source.id().to_owned();

    wait_until(|| server.devices().iter().any(|device| device.id() == id));

    let monitor = subscribed_monitor(&server, &source, &["audio-present"]);

    // The counter was not asked for, so a change is not sent.
    source.set_property("video-frames-sent", "5");
    expect_no_event(&monitor);

    // Once it is asked for, the current value is reported at once.
    monitor
        .subscribe(&id, &["video-frames-sent"])
        .expect("ask for the counter");

    wait_for_event(&monitor, |event| {
        matches!(
            event,
            MonitorEvent::Property { device_id, name, value }
                if device_id == &id && name == "video-frames-sent" && value == "5"
        )
    });

    // A second change inside the five seconds is not sent.
    source.set_property("video-frames-sent", "6");
    expect_no_event(&monitor);

    // Driving the clock past the period lets the next one through.
    clock.advance(Duration::from_secs(5));
    source.set_property("video-frames-sent", "7");

    wait_for_event(&monitor, |event| {
        matches!(
            event,
            MonitorEvent::Property { device_id, name, value }
                if device_id == &id && name == "video-frames-sent" && value == "7"
        )
    });
}

/// A control command reaches the advertiser byte for byte (`discovery.md` §3.14).
#[test]
fn a_control_receiver_reaches_the_advertiser_unchanged() {
    let server = server();
    let receiver =
        Advertisement::receiver(server.local_addr(), "VIEW").expect("announce the receiver");
    let id = receiver.id().to_owned();

    wait_until(|| server.devices().iter().any(|device| device.id() == id));

    let monitor = Monitor::receivers(server.local_addr()).expect("connect the monitor");

    monitor
        .request_connect(&id, "STUDIO (Main)")
        .expect("ask the receiver to connect");

    let mut controls = Vec::new();

    wait_until(|| {
        controls = receiver.poll_controls();

        !controls.is_empty()
    });

    let expected = format!(
        "<{control}><{id_element}>{id}</{id_element}><{command} {name}=\"{connect}\">\
         <{arg} {name}=\"{source_name}\" {type}=\"{string}\">STUDIO (Main)</{arg}>\
         </{command}></{control}>",
        control = names::CONTROL_RECEIVER,
        id_element = names::RECEIVER_ID,
        command = names::COMMAND,
        arg = names::ARG,
        name = names::NAME,
        connect = names::CONNECT,
        source_name = names::SOURCE_NAME,
        type = names::TYPE,
        string = names::PROPERTY_STRING,
    );

    assert_eq!(controls, [expected]);
}

/// A first message that names a monitoring role but whose next message is
/// malformed closes only that connection; the server keeps serving afterward
/// (`discovery.md` §3.9).
#[test]
fn a_malformed_advertisement_closes_only_its_connection() {
    let server = server();
    let mut advertiser = TcpStream::connect(server.local_addr()).expect("connect the advertiser");
    advertiser
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");

    send(
        &mut advertiser,
        &format!(
            "<{}/><{}/><{}/>",
            names::QUERY,
            names::RECEIVER,
            names::ADVERTISER
        ),
    );

    let accepted = read_message(&mut advertiser);

    assert!(
        accepted.starts_with(format!("<{}/>", names::COMPATIBLE).as_bytes()),
        "the advertiser was not accepted: {}",
        String::from_utf8_lossy(&accepted)
    );

    send(&mut advertiser, "not a document");

    let mut byte = [0u8; 1];

    match advertiser.read(&mut byte) {
        Ok(0) => {}
        Ok(read) => panic!("the server answered a malformed advertisement with {read} byte(s)"),
        Err(error) => assert!(
            matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ),
            "the connection stayed open: {error}"
        ),
    }

    // The server is unharmed.
    let _registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    wait_until(|| server.sources().len() == 1);
}

/// An obfuscated advertisement hello is accepted with an obfuscated `<compatible/>`,
/// and the advertisement that follows it is held (`discovery.md` §3.12, §3.13).
#[test]
fn an_obfuscated_advertisement_is_accepted_in_the_obfuscated_form() {
    let server = server();
    let mut advertiser = TcpStream::connect(server.local_addr()).expect("connect the advertiser");
    advertiser
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");

    send_obfuscated(
        &mut advertiser,
        &message::advertiser_hello(DeviceKind::Source),
    );

    let accepted = read_message(&mut advertiser);

    assert!(
        !accepted.starts_with(b"<"),
        "the acceptance is plain text: {}",
        String::from_utf8_lossy(&accepted)
    );
    assert_eq!(
        obfuscate::decode(&accepted).expect("decode the acceptance"),
        message::compatible(),
        "the server did not accept the advertisement"
    );

    let device = Device::source("STUDIO (Main)", 5961);
    let id = device.id().to_owned();

    send_obfuscated(&mut advertiser, &message::advertisement(&device));

    wait_until(|| server.devices().iter().any(|held| held.id() == id));
}

/// An obfuscated monitor hello is answered in the obfuscated form with the documented
/// 63-character listener identifier (`discovery.md` §3.12).
#[test]
fn an_obfuscated_monitor_hello_gets_a_documented_listener_identifier() {
    let server = server();
    let mut monitor = TcpStream::connect(server.local_addr()).expect("connect the monitor");
    monitor
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");

    send_obfuscated(&mut monitor, &message::monitor_hello(DeviceKind::Source));

    let accepted = read_obfuscated(&mut monitor);
    let nodes = message::parse_fragment(accepted.as_bytes()).expect("parse the acceptance");

    assert!(
        nodes.iter().any(|node| node.name() == names::COMPATIBLE),
        "the monitor was not accepted: {accepted}"
    );

    let listener_id = nodes
        .iter()
        .find(|node| node.name() == names::LISTENER_ID)
        .map(|node| node.text().trim())
        .expect("the acceptance names no listener");

    assert_eq!(listener_id.len(), names::LISTENER_ID_LENGTH);
    assert!(
        listener_id
            .bytes()
            .all(|byte| names::LISTENER_ID_ALPHABET.contains(&byte)),
        "the listener id is outside the documented alphabet"
    );
}

/// A monitor refuses an obfuscated acceptance whose listener identifier is not the
/// documented 63 characters (`discovery.md` §3.12).
#[test]
fn a_hostile_servers_short_listener_identifier_is_refused() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the hostile server");
    let address = listener.local_addr().expect("the hostile address");

    let hostile = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept the monitor");

        stream
            .set_read_timeout(Some(TIMEOUT))
            .expect("set the read timeout");

        let hello = read_message(&mut stream);

        assert!(
            !hello.starts_with(b"<"),
            "the client's monitor hello is plain text"
        );
        assert_eq!(
            obfuscate::decode(&hello).expect("decode the hello"),
            message::monitor_hello(DeviceKind::Source)
        );

        send(
            &mut stream,
            &obfuscate::encode(&message::compatible_with_listener("SHORT")),
        );

        // The refused client closes its end; this read just lets the thread finish.
        let mut byte = [0u8; 1];

        let _ = stream.read(&mut byte);
    });

    let refused = Monitor::connect(address, DeviceKind::Source);

    match refused {
        Err(avconduit_core::ConduitError::Invalid(reason)) => {
            assert!(
                reason.contains("listener"),
                "the refusal does not say why: {reason}"
            );
        }
        _ => panic!("a hostile server's short listener id was not refused"),
    }

    hostile.join().expect("the hostile server thread");
}

/// The plain finder role still speaks plain XML on the same server that answers the
/// obfuscated device roles (`discovery.md` §3.9, §3.12).
#[test]
fn a_plain_finder_works_beside_the_obfuscated_roles() {
    let server = server();
    let mut finder = finder(&server);

    let mut advertiser = TcpStream::connect(server.local_addr()).expect("connect the advertiser");
    advertiser
        .set_read_timeout(Some(TIMEOUT))
        .expect("set the read timeout");

    send_obfuscated(
        &mut advertiser,
        &message::advertiser_hello(DeviceKind::Source),
    );
    assert!(!read_message(&mut advertiser).starts_with(b"<"));

    let _registration =
        Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])
            .expect("register the source");

    let added = read_message(&mut finder);

    assert!(
        added.starts_with(b"<"),
        "the plain finder was answered in the obfuscated form: {}",
        String::from_utf8_lossy(&added)
    );
    assert!(
        is_wrapped(&added, names::ADD_SOURCE),
        "the finder was not told about the source: {}",
        String::from_utf8_lossy(&added)
    );
}
