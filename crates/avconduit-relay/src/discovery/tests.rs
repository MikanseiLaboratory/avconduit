//! End-to-end tests for the discovery server, over loopback only.
//!
//! The server binds a kernel-chosen port on `127.0.0.1`, our own client registers a
//! source with it, and a finder connection — our own [`client`] or raw bytes where a
//! test is about the wire — asks for the list. No external peer is involved, so a
//! failure is ours.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use super::client::{self, Registration};
use super::message;
use super::server::Server;
use super::{SERVICE_TYPE, groups_from_txt, host_name, locator_of};
use crate::wire::names;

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

/// Connects a finder and reads its first, full list.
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
