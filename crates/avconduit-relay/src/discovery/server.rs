//! The discovery server of `discovery.md` §3.8 to §3.11.
//!
//! This is the central registry a network without multicast can use instead: sources
//! register by holding a TCP connection open, and finders hold another kind of
//! connection and are sent the whole list plus every change to it (§3.11).
//!
//! # Roles
//!
//! The first message on a connection decides its role (§3.9), and the decision is
//! made on the *elements* the message holds, not on any header:
//!
//! | First message | Role |
//! |---|---|
//! | one `<query/>` element | finder |
//! | one `<source>` element | registration |
//! | `<query/>`, `<source/>` or `<receiver/>`, `<advertiser/>` | device advertisement |
//! | `<query/>`, `<source/>` or `<receiver/>`, `<listener/>` | device monitor |
//! | anything else | closed after the first message |
//!
//! A finder is sent one `<sources>` document at once and then pushed `<add_source>`
//! and `<remove_source>`; a re-query is answered at most once per second. A
//! registration keeps its connection open, and the end of that connection withdraws
//! it. The address in a registration is overwritten with the peer's address as this
//! server sees it, and a loopback registration is shown to a finder on another
//! machine as the server's own address on that finder's side of the connection
//! (§3.10).
//!
//! An advertiser is held while its connection stays open; a monitor lists the
//! advertisements of its subject, subscribes to one device and is relayed that
//! device's property events (§3.13, §3.14). The server records the latest value the
//! advertiser reported, rewrites a subscription's listener id to the monitor's own,
//! forwards a control command verbatim, and tells each side when the other goes
//! away.
//!
//! # What is not implemented
//!
//! * The trust handshake that shares this port (§3.9) is not part of this layer. The
//!   §3.12 obfuscation is implemented, but obfuscation is not authentication: a peer
//!   can read the key from this repository and can forge a document as easily as it
//!   can read one.
//! * The device protocol is spoken through the §3.12 obfuscation. The plain roles
//!   stay plain; the first byte of a connection's first message (`<` for plain,
//!   base64 otherwise) says which form the connection speaks, and every answer uses
//!   that form. An old plaintext device client is therefore still answered in
//!   plaintext.
//! * Message framing is bounded at 4 MiB (§3.8). The tighter 64 KiB first-message cap
//!   of §5.4 is not applied separately; the 10 s first-message deadline is.
//! * The connection caps of §4.5 (1024 in total, 128 per address) and the per-client
//!   outbound queue are not implemented. There is no separate writer thread either:
//!   a write blocks the push that is making it, for at most the 10 s write timeout of
//!   §5.4, after which that peer is dropped and the others carry on.
//! * No group filtering happens here: the groups of a registration are stored and
//!   listed exactly as sent (§3.10), which is what §3.11 shows a finder.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::ConduitError;

use super::device::{DeviceInfo, DeviceKind};
use super::message::{self, Node, Progress, SourceEntry};
use crate::wire::{names, obfuscate};

/// The budget for the first message, which decides the connection's role
/// (`discovery.md` §3.8, §3.9).
pub const FIRST_MESSAGE_DEADLINE: Duration = Duration::from_secs(10);

/// The shortest interval between two full source lists on one finder connection
/// (`discovery.md` §3.11).
pub const FULL_LIST_INTERVAL: Duration = Duration::from_secs(1);

/// How often the accept loop checks for a shutdown.
const ACCEPT_POLL: Duration = Duration::from_millis(20);

/// How often a connection re-checks its socket and the server's shutdown flag.
const READ_POLL: Duration = Duration::from_millis(250);

/// The write timeout on an accepted socket (`discovery.md` §4.5, §5.4).
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// The central registry.
///
/// One accept thread serves every connection; each connection runs on its own
/// thread, which is what lets a registration be pushed to the finders while its
/// connection stays open.
///
/// # Example
///
/// ```
/// # use avconduit_core::ConduitError;
/// use avconduit_relay::discovery::{Registration, Server};
///
/// # fn run() -> Result<(), ConduitError> {
/// let server = Server::bind("127.0.0.1:0")?;
/// let registration =
///     Registration::register(server.local_addr(), "STUDIO (Main)", 5961, &["public"])?;
///
/// // Finders see the source while the registration's connection is open.
/// assert_eq!(registration.name(), "STUDIO (Main)");
///
/// drop(registration);
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
pub struct Server {
    /// The address the listener is bound to.
    local: SocketAddr,

    /// The registry and the connections, shared with every thread.
    shared: Arc<Shared>,

    /// The accepting thread, joined when the server closes.
    accept: Mutex<Option<JoinHandle<()>>>,
}

/// Everything the accept loop, the connection threads and the caller share.
struct Shared {
    /// The address the listener is bound to, used when a peer's own address is not
    /// available.
    local: SocketAddr,

    /// Set by [`Server::close`] and by the accept loop when it ends.
    closed: AtomicBool,

    /// Every live registration, in arrival order.
    registrations: Mutex<Vec<Held>>,

    /// Every subscribed finder, in arrival order.
    finders: Mutex<Vec<Arc<Finder>>>,

    /// Every held device advertisement, in arrival order.
    advertisements: Mutex<Vec<Arc<HeldAdvertisement>>>,

    /// Every device monitor, in arrival order.
    monitors: Mutex<Vec<Arc<MonitorConnection>>>,

    /// The identity of the next registration, so that a removal names exactly one
    /// connection even when two of them registered the same source name.
    next: AtomicU64,
}

/// One live registration.
struct Held {
    /// Its identity, used by the connection thread to withdraw exactly itself.
    id: u64,

    /// What finders are shown.
    entry: SourceEntry,

    /// A duplicate of the registration's socket, used only to close it.
    stream: TcpStream,
}

/// One subscribed finder.
struct Finder {
    /// The finder's address, which decides whether the loopback rewrite applies.
    peer: SocketAddr,

    /// The address the finder reached this server on, shown to it instead of a
    /// loopback registration's own address (§3.10).
    local: SocketAddr,

    /// Whether this finder's first message was obfuscated, so that its lists are
    /// answered in the form it used (§3.12). A finder is plain in practice.
    obfuscated: bool,

    /// The finder's socket, held so the finder can be closed from another thread.
    writer: Mutex<Option<TcpStream>>,

    /// When the whole list was last sent, for the once-per-second limit (§3.11).
    last_list: Mutex<Option<Instant>>,
}

/// One held device advertisement (§3.13).
struct HeldAdvertisement {
    /// Whether the advertisement is about a source or a receiver.
    subject: DeviceKind,

    /// The part of the advertisement a monitor lists.
    info: DeviceInfo,

    /// The advertisement document, exactly as the device sent it.
    document: String,

    /// The advertiser's address, kept for logging.
    peer: SocketAddr,

    /// Whether the advertiser's first message was obfuscated, so that everything
    /// sent to it uses the same form (§3.12).
    obfuscated: bool,

    /// The advertiser's socket, used to forward subscriptions, control
    /// commands, removals and events (§3.14).
    writer: Mutex<Option<TcpStream>>,

    /// The monitors subscribed to this advertisement.
    listeners: Mutex<Vec<Arc<MonitorConnection>>>,

    /// The latest property values the advertiser reported (§3.13).
    properties: Mutex<BTreeMap<String, String>>,
}

/// One device monitor connection (§3.14).
struct MonitorConnection {
    /// The monitor's address, kept for logging.
    peer: SocketAddr,

    /// Whether this monitor watches sources or receivers.
    subject: DeviceKind,

    /// The listener id the server named for this connection (§3.12).
    listener_id: String,

    /// Whether the monitor's first message was obfuscated, so that everything sent
    /// to it uses the same form (§3.12).
    obfuscated: bool,

    /// The monitor's socket, used for list replies and relayed events.
    writer: Mutex<Option<TcpStream>>,

    /// When the whole list was last sent, for the once-per-second limit (§3.14).
    last_list: Mutex<Option<Instant>>,
}

impl Server {
    /// Binds the registry to `address` and starts accepting connections.
    ///
    /// An `ip:port` with port 0 lets the kernel choose, and [`Server::local_addr`]
    /// then reports the chosen port. The default port of the protocol is 5959
    /// (`discovery.md` §2.2).
    ///
    /// # Errors
    ///
    /// Returns the operating-system error when the address cannot be bound or the
    /// listener cannot be configured.
    pub fn bind(address: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;

        let local = listener.local_addr()?;
        let shared = Arc::new(Shared {
            local,
            closed: AtomicBool::new(false),
            registrations: Mutex::new(Vec::new()),
            finders: Mutex::new(Vec::new()),
            advertisements: Mutex::new(Vec::new()),
            monitors: Mutex::new(Vec::new()),
            next: AtomicU64::new(0),
        });

        let thread_shared = Arc::clone(&shared);
        let accept = thread::spawn(move || accept_loop(listener, &thread_shared));

        Ok(Self {
            local,
            shared,
            accept: Mutex::new(Some(accept)),
        })
    }

    /// The address the registry is listening on.
    ///
    /// A caller that bound port 0 learns the port here, and a finder or a source
    /// dials this.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Every live registration, sorted by source name.
    ///
    /// This is the monitoring seam: it reports the entries as the server holds them,
    /// with the address it saw each registration from, not the per-finder rewrite of
    /// §3.10.
    pub fn sources(&self) -> Vec<SourceEntry> {
        let mut entries: Vec<SourceEntry> = lock(&self.shared.registrations)
            .iter()
            .map(|held| held.entry.clone())
            .collect();

        entries.sort_by(|left, right| left.name().cmp(right.name()));

        entries
    }

    /// Every held device advertisement, sorted by device name.
    ///
    /// This is the monitoring seam: it reports the advertisements as the server
    /// holds them, so a caller can wait for one without a monitor connection.
    pub fn devices(&self) -> Vec<DeviceInfo> {
        let mut devices: Vec<DeviceInfo> = lock(&self.shared.advertisements)
            .iter()
            .map(|held| held.info.clone())
            .collect();

        devices.sort_by(|left, right| {
            left.name()
                .cmp(right.name())
                .then_with(|| left.id().cmp(right.id()))
        });

        devices
    }

    /// The latest values the advertiser of `id` reported (§3.13, §3.14).
    ///
    /// Empty when no such advertisement is held, including one whose advertiser
    /// disconnected.
    pub fn device_properties(&self, id: &str) -> Vec<(String, String)> {
        let advertisement = lock(&self.shared.advertisements)
            .iter()
            .find(|held| held.info.id() == id)
            .cloned();

        advertisement
            .map(|held| {
                lock(&held.properties)
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ends every connection and stops accepting.
    ///
    /// Idempotent; also called when the value is dropped. The connection threads are
    /// not joined: each notices the closed flag within its next read timeout, and
    /// shutting its socket down is what wakes it.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.shared.close_connections();

        if let Some(accept) = lock(&self.accept).take() {
            let _ = accept.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.close();
    }
}

impl Shared {
    /// Stores one registration and tells every finder it appeared.
    ///
    /// The insertion and the push happen under the registration lock, so a finder
    /// that subscribes meanwhile either sees the entry in its first list or receives
    /// the push after it — never neither.
    fn add(&self, entry: SourceEntry, stream: TcpStream) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut registrations = lock(&self.registrations);

        registrations.push(Held {
            id,
            entry: entry.clone(),
            stream,
        });

        self.tell_finders(|finder| message::add_source(&entry, shown(&entry, finder)));

        id
    }

    /// Withdraws one registration and tells every finder it went away.
    ///
    /// Idempotent: a registration removed by both the connection thread and a
    /// shutdown is announced once. The registration lock is held across the push, so
    /// the finders see the changes in the same order as the list itself.
    fn remove(&self, id: u64) {
        let mut registrations = lock(&self.registrations);
        let Some(index) = registrations.iter().position(|held| held.id == id) else {
            return;
        };
        let entry = registrations.remove(index).entry;

        self.tell_finders(|finder| message::remove_source(&entry, shown(&entry, finder)));
    }

    /// Pushes one document to every finder, dropping any finder its write failed on.
    ///
    /// The caller holds the registration lock, and this takes the finder lock: that
    /// is the one order both a change and a subscription use, so a list can never be
    /// interleaved with a change and no change can slip between the two.
    fn tell_finders(&self, build: impl Fn(&Finder) -> String) {
        let mut finders = lock(&self.finders);
        let mut failed: Vec<Arc<Finder>> = Vec::new();

        for finder in finders.iter() {
            if finder.send(&build(finder)).is_err() {
                failed.push(Arc::clone(finder));
            }
        }

        if failed.is_empty() {
            return;
        }

        finders.retain(|finder| !failed.iter().any(|dead| Arc::ptr_eq(dead, finder)));
        drop(finders);

        for dead in failed {
            log::debug!("a finder at {} stopped reading", dead.peer);

            dead.close();
        }
    }

    /// Drops one finder from the subscription list and closes its socket.
    fn drop_finder(&self, finder: &Arc<Finder>) {
        {
            lock(&self.finders).retain(|other| !Arc::ptr_eq(other, finder));
        }

        finder.close();
    }

    /// Stores one advertisement, refusing a second one with the same id (§4.5).
    fn add_advertisement(&self, advertisement: Arc<HeldAdvertisement>) -> bool {
        let mut advertisements = lock(&self.advertisements);

        if advertisements
            .iter()
            .any(|held| held.info.id() == advertisement.info.id())
        {
            log::debug!(
                "an advertisement from {} repeats a held id; it is ignored",
                advertisement.peer
            );

            return false;
        }

        advertisements.push(advertisement);

        true
    }

    /// Removes one advertisement and hands it back to its connection thread.
    fn remove_advertisement(&self, id: &str) -> Option<Arc<HeldAdvertisement>> {
        let mut advertisements = lock(&self.advertisements);
        let index = advertisements
            .iter()
            .position(|held| held.info.id() == id)?;

        Some(advertisements.remove(index))
    }

    /// Looks one advertisement up by subject and id.
    fn advertisement(&self, id: &str, subject: DeviceKind) -> Option<Arc<HeldAdvertisement>> {
        lock(&self.advertisements)
            .iter()
            .find(|held| held.subject == subject && held.info.id() == id)
            .cloned()
    }

    /// Every advertisement of one subject, as documents a monitor is sent
    /// (§3.14).
    fn advertisement_documents(&self, subject: DeviceKind) -> Vec<String> {
        lock(&self.advertisements)
            .iter()
            .filter(|held| held.subject == subject)
            .map(|held| held.document.clone())
            .collect()
    }

    /// Records one connected monitor so that a shutdown can close it.
    fn add_monitor(&self, monitor: Arc<MonitorConnection>) {
        lock(&self.monitors).push(monitor);
    }

    /// Removes a monitor, telling every advertiser its listener is gone (§3.14).
    ///
    /// Idempotent: a monitor removed by both its own connection thread and a
    /// failed push is announced to each advertiser once.
    fn drop_monitor(&self, monitor: &Arc<MonitorConnection>) {
        lock(&self.monitors).retain(|other| !Arc::ptr_eq(other, monitor));

        let advertisements: Vec<Arc<HeldAdvertisement>> =
            lock(&self.advertisements).iter().cloned().collect();

        for advertisement in advertisements {
            if advertisement.remove_listener(&monitor.listener_id)
                && let Err(error) =
                    advertisement.send(&message::remove_listener(&monitor.listener_id))
            {
                log::debug!(
                    "cannot tell the advertiser at {} that a listener left: {error}",
                    advertisement.peer
                );
            }
        }

        monitor.close();
    }

    /// Tells every monitor of one advertisement that it went away (§3.14).
    fn notify_advertisement_gone(&self, advertisement: &Arc<HeldAdvertisement>) {
        let document = message::remove_advertisements(
            advertisement.subject,
            std::slice::from_ref(&advertisement.document),
        );

        for listener in advertisement.monitors() {
            if let Err(error) = listener.send(&document) {
                log::debug!(
                    "cannot tell the monitor at {} that an advertisement went away: {error}",
                    listener.peer
                );
            }
        }
    }

    /// Closes every accepted socket, leaving the listener to the accept loop.
    fn close_connections(&self) {
        for held in lock(&self.registrations).drain(..) {
            let _ = held.stream.shutdown(Shutdown::Both);
        }

        for advertisement in lock(&self.advertisements).drain(..) {
            advertisement.close();
        }

        let monitors = lock(&self.monitors).drain(..).collect::<Vec<_>>();

        for monitor in monitors {
            monitor.close();
        }

        let finders = lock(&self.finders).drain(..).collect::<Vec<_>>();

        for finder in finders {
            finder.close();
        }
    }
}

impl Finder {
    /// A subscribed finder whose socket is already configured.
    fn new(peer: SocketAddr, local: SocketAddr, writer: TcpStream, obfuscated: bool) -> Self {
        Self {
            peer,
            local,
            obfuscated,
            writer: Mutex::new(Some(writer)),
            last_list: Mutex::new(None),
        }
    }

    /// Whether a re-query may be answered now, and records that it was (§3.11).
    ///
    /// The first full list of a subscription counts as the one that starts the
    /// interval, so a finder cannot get a second list in the same second by asking
    /// straight after it subscribed.
    fn may_send_list(&self) -> bool {
        let mut last = lock(&self.last_list);
        let now = Instant::now();

        match *last {
            Some(at) if now.duration_since(at) < FULL_LIST_INTERVAL => false,
            _ => {
                *last = Some(now);

                true
            }
        }
    }

    /// Records that the subscription's first list was sent.
    fn subscribed(&self) {
        *lock(&self.last_list) = Some(Instant::now());
    }

    /// Writes one document and its NUL terminator in the finder's form (§3.8,
    /// §3.12).
    fn send(&self, document: &str) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        let stream = writer
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;

        write_form(stream, document, self.obfuscated)?;
        stream.write_all(&[0])
    }

    /// Closes the finder's socket, ending its reader thread.
    fn close(&self) {
        if let Some(stream) = lock(&self.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl HeldAdvertisement {
    /// Writes one document and its NUL terminator in the advertiser's form (§3.8,
    /// §3.12).
    fn send(&self, document: &str) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        let stream = writer
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;

        write_form(stream, document, self.obfuscated)?;
        stream.write_all(&[0])
    }

    /// The monitors currently subscribed to this advertisement.
    fn monitors(&self) -> Vec<Arc<MonitorConnection>> {
        lock(&self.listeners).clone()
    }

    /// Adds one monitor's subscription, ignoring a repeat.
    fn add_listener(&self, monitor: Arc<MonitorConnection>) {
        let mut listeners = lock(&self.listeners);

        if listeners
            .iter()
            .any(|other| other.listener_id == monitor.listener_id)
        {
            return;
        }

        listeners.push(monitor);
    }

    /// Removes one listener, reporting whether it was subscribed.
    fn remove_listener(&self, listener_id: &str) -> bool {
        let mut listeners = lock(&self.listeners);
        let before = listeners.len();

        listeners.retain(|monitor| monitor.listener_id != listener_id);

        listeners.len() != before
    }

    /// Closes the advertiser's socket, ending its reader thread.
    fn close(&self) {
        if let Some(stream) = lock(&self.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl MonitorConnection {
    /// A monitor whose socket is already configured.
    fn new(
        peer: SocketAddr,
        subject: DeviceKind,
        listener_id: String,
        writer: TcpStream,
        obfuscated: bool,
    ) -> Self {
        Self {
            peer,
            subject,
            listener_id,
            obfuscated,
            writer: Mutex::new(Some(writer)),
            last_list: Mutex::new(None),
        }
    }

    /// Whether a list request may be answered now, and records that it was
    /// (§3.14).
    fn may_send_list(&self) -> bool {
        let mut last = lock(&self.last_list);
        let now = Instant::now();

        match *last {
            Some(at) if now.duration_since(at) < FULL_LIST_INTERVAL => false,
            _ => {
                *last = Some(now);

                true
            }
        }
    }

    /// Writes one document and its NUL terminator in the monitor's form (§3.8,
    /// §3.12).
    fn send(&self, document: &str) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        let stream = writer
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;

        write_form(stream, document, self.obfuscated)?;
        stream.write_all(&[0])
    }

    /// Closes the monitor's socket, ending its reader thread.
    fn close(&self) {
        if let Some(stream) = lock(&self.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// The address one finder is shown for one entry (`discovery.md` §3.10).///
/// A registration from this machine's loopback address is meaningless to a finder on
/// another machine, so such a finder is shown the address of this server that the
/// finder itself connected to.
fn shown(entry: &SourceEntry, finder: &Finder) -> IpAddr {
    if entry.address().is_loopback() && !finder.peer.ip().is_loopback() {
        finder.local.ip()
    } else {
        entry.address()
    }
}

/// Accepts connections continuously and runs each on its own thread.
fn accept_loop(listener: TcpListener, shared: &Arc<Shared>) {
    while !shared.closed.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if let Err(error) = configure(&stream) {
                    log::warn!("cannot configure the connection from {peer}: {error}");

                    continue;
                }

                let thread_shared = Arc::clone(shared);

                let _connection = thread::spawn(move || connection(stream, peer, &thread_shared));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(error) => {
                log::warn!("the discovery server cannot accept: {error}");

                break;
            }
        }
    }

    shared.closed.store(true, Ordering::Relaxed);
    shared.close_connections();
}

/// Puts an accepted socket into the state every connection handler expects.
fn configure(stream: &TcpStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(READ_POLL))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))
}

/// Reads the first message and hands the connection to the role it names (§3.9).
fn connection(mut stream: TcpStream, peer: SocketAddr, shared: &Arc<Shared>) {
    let mut pending = Vec::new();
    let started = Instant::now();

    let first = loop {
        if shared.closed.load(Ordering::Relaxed) {
            return;
        }

        if started.elapsed() >= FIRST_MESSAGE_DEADLINE {
            log::debug!(
                "a discovery connection from {peer} sent no first message within {FIRST_MESSAGE_DEADLINE:?}"
            );

            return;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(message)) => break message,
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => return,
            Err(error) => {
                log::debug!("a discovery connection from {peer} ended: {error}");

                return;
            }
        }
    };

    // §3.12: the plain roles (finder, registration) start with `<`, while the device
    // protocol is base64 and cannot. The first byte, then, says which form the
    // connection speaks, and every answer is written in that same form.
    let obfuscated = !obfuscate::is_plain(&first);

    let document = match document_text(first, obfuscated) {
        Ok(document) => document,
        Err(error) => {
            log::debug!("a discovery connection from {peer} sent no usable document: {error}");

            return;
        }
    };

    let nodes = match message::parse_fragment(document.as_bytes()) {
        Ok(nodes) => nodes,
        Err(error) => {
            // Anything that is not a readable document is closed after its first
            // message, which is what §3.9 prescribes for every other combination.
            log::debug!("a discovery connection from {peer} sent no usable document: {error}");

            return;
        }
    };

    match nodes.as_slice() {
        [only] if only.name() == names::QUERY => {
            serve_finder(stream, peer, shared, pending, obfuscated);
        }
        [only] if only.name() == names::SOURCE => {
            serve_registration(stream, peer, only, shared);
        }
        [query, subject, role]
            if query.name() == names::QUERY && role.name() == names::ADVERTISER =>
        {
            match DeviceKind::from_element(subject.name()) {
                Some(subject) => {
                    serve_advertiser(stream, peer, shared, pending, subject, obfuscated);
                }
                None => log::debug!(
                    "a discovery connection from {peer} advertises an unknown device; closing it"
                ),
            }
        }
        [query, subject, role]
            if query.name() == names::QUERY && role.name() == names::LISTENER =>
        {
            match DeviceKind::from_element(subject.name()) {
                Some(subject) => serve_monitor(stream, peer, shared, pending, subject, obfuscated),
                None => log::debug!(
                    "a discovery connection from {peer} monitors an unknown device; closing it"
                ),
            }
        }
        _ => log::debug!(
            "a discovery connection from {peer} sent {} element(s) that name no role; closing it",
            nodes.len()
        ),
    }
}

/// Reads one message as a UTF-8 document in the form the connection speaks.
///
/// A plain message is validated as UTF-8 (§3.8); an obfuscated one is decoded from
/// base64 and the same validation falls out of [`obfuscate::decode`] (§3.12).
fn document_text(message: Vec<u8>, obfuscated: bool) -> Result<String, ConduitError> {
    if obfuscated {
        return obfuscate::decode(&message);
    }

    String::from_utf8(message)
        .map_err(|_| ConduitError::Invalid("a discovery message is not UTF-8 (discovery.md §3.8)"))
}

/// Writes one document in the form the peer speaks, without its terminator.
fn write_form(stream: &mut TcpStream, document: &str, obfuscated: bool) -> io::Result<()> {
    if obfuscated {
        stream.write_all(obfuscate::encode(document).as_bytes())
    } else {
        stream.write_all(document.as_bytes())
    }
}

/// Serves a finder: sends the whole list, then pushes changes (§3.11).
fn serve_finder(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: &Arc<Shared>,
    mut pending: Vec<u8>,
    obfuscated: bool,
) {
    // The address the finder reached us on is what a loopback registration is shown
    // as (§3.10); the listener's address is the best fallback there is.
    let local = stream.local_addr().unwrap_or(shared.local);

    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::warn!("cannot split a finder connection: {error}");

            return;
        }
    };

    let finder = Arc::new(Finder::new(peer, local, writer, obfuscated));

    // The subscription and its first list are one step against a registration that
    // arrives now: it is either in the list or pushed afterwards.
    let subscribed = {
        let registrations = lock(&shared.registrations);
        let mut finders = lock(&shared.finders);

        finders.push(Arc::clone(&finder));

        let entries: Vec<SourceEntry> = registrations
            .iter()
            .map(|held| held.entry.clone())
            .collect();
        let document = message::sources(&entries, |entry| shown(entry, &finder));

        finder.subscribed();

        let sent = finder.send(&document).is_ok();

        if !sent {
            finders.retain(|other| !Arc::ptr_eq(other, &finder));
        }

        sent
    };

    if !subscribed {
        finder.close();

        return;
    }

    let query = message::query();

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(document)) => {
                let document = match document_text(document, obfuscated) {
                    Ok(document) => document,
                    Err(error) => {
                        log::debug!("a finder from {peer} sent an unreadable document: {error}");

                        continue;
                    }
                };

                if document.as_bytes() == query.as_bytes() {
                    resend_list(shared, &finder);
                } else {
                    log::debug!("a finder from {peer} sent a document that is not a query");
                }
            }
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("a finder connection from {peer} ended: {error}");

                break;
            }
        }
    }

    shared.drop_finder(&finder);
}

/// Answers a re-query with the whole list, at most once per second (§3.11).
fn resend_list(shared: &Shared, finder: &Arc<Finder>) {
    if !finder.may_send_list() {
        return;
    }

    // The list is built and written under the registration lock, so a change cannot
    // be pushed between the snapshot and the list: a finder never sees a removal
    // followed by a list that still names the removed source.
    let registrations = lock(&shared.registrations);
    let entries: Vec<SourceEntry> = registrations
        .iter()
        .map(|held| held.entry.clone())
        .collect();
    let document = message::sources(&entries, |entry| shown(entry, finder));
    let sent = finder.send(&document).is_ok();

    drop(registrations);

    if !sent {
        // The finder stopped reading; retire only it, exactly as a change push that
        // failed would.
        shared.drop_finder(finder);
    }
}

/// Serves a device advertisement: holds it while the connection is open and
/// relays its events (§3.13, §3.14).
fn serve_advertiser(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: &Arc<Shared>,
    mut pending: Vec<u8>,
    subject: DeviceKind,
    obfuscated: bool,
) {
    if write_document(&mut stream, &message::compatible(), obfuscated).is_err() {
        return;
    }

    let Some(text) = next_message(
        &mut stream,
        &mut pending,
        FIRST_MESSAGE_DEADLINE,
        shared,
        obfuscated,
    ) else {
        log::debug!("an advertiser from {peer} sent no advertisement in time");

        return;
    };
    let nodes = match message::parse_fragment(text.as_bytes()) {
        Ok(nodes) => nodes,
        Err(error) => {
            log::debug!("an advertisement from {peer} is unusable: {error}");

            return;
        }
    };
    let [node] = nodes.as_slice() else {
        return;
    };

    if node.name() != subject.element() {
        return;
    }

    let Some(info) = message::advertisement_info(node) else {
        log::debug!("an advertisement from {peer} has no usable identifier");

        return;
    };

    if info.kind() != subject {
        return;
    }

    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::warn!("cannot split an advertisement connection: {error}");

            return;
        }
    };

    let held = Arc::new(HeldAdvertisement {
        subject,
        info,
        document: text,
        peer,
        obfuscated,
        writer: Mutex::new(Some(writer)),
        listeners: Mutex::new(Vec::new()),
        properties: Mutex::new(BTreeMap::new()),
    });

    let registered = shared.add_advertisement(Arc::clone(&held));
    let id = held.info.id().to_owned();

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(document)) => {
                let text = match document_text(document, obfuscated) {
                    Ok(text) => text,
                    Err(error) => {
                        log::debug!("an advertisement from {peer} is unusable: {error}");

                        break;
                    }
                };
                let nodes = match message::parse_fragment(text.as_bytes()) {
                    Ok(nodes) => nodes,
                    Err(error) => {
                        log::debug!("an advertisement from {peer} is unusable: {error}");

                        break;
                    }
                };

                if registered {
                    relay_events(shared, &held, &text, &nodes);
                }
            }
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("an advertisement connection from {peer} ended: {error}");

                break;
            }
        }
    }

    if registered && let Some(held) = shared.remove_advertisement(&id) {
        shared.notify_advertisement_gone(&held);
    }
}

/// Relays one advertiser document to the monitors it addresses (§3.14).
///
/// An event that names listener ids goes only to those listeners; one that names
/// none is for every monitor subscribed to the advertiser. The document is
/// forwarded exactly as the advertiser wrote it.
fn relay_events(
    shared: &Shared,
    advertisement: &Arc<HeldAdvertisement>,
    text: &str,
    nodes: &[Node],
) {
    let mut addressed: Vec<String> = Vec::new();
    let mut found = false;

    for node in nodes
        .iter()
        .filter(|node| node.name() == names::MONITOR_EVENTS)
    {
        found = true;

        addressed.extend(message::event_listener_ids(node));

        for (name, value) in message::event_properties(node) {
            lock(&advertisement.properties).insert(name, value);
        }
    }

    if !found {
        return;
    }

    let mut failed = Vec::new();

    for monitor in advertisement.monitors() {
        if !addressed.is_empty()
            && !addressed
                .iter()
                .any(|listener_id| *listener_id == monitor.listener_id)
        {
            continue;
        }

        if let Err(error) = monitor.send(text) {
            log::debug!(
                "cannot relay an event to the monitor at {}: {error}",
                monitor.peer
            );

            failed.push(monitor);
        }
    }

    for monitor in failed {
        shared.drop_monitor(&monitor);
    }
}

/// Serves a device monitor: lists advertisements and relays what it subscribed
/// to (§3.14).
fn serve_monitor(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: &Arc<Shared>,
    mut pending: Vec<u8>,
    subject: DeviceKind,
    obfuscated: bool,
) {
    let listener_id = super::entropy::listener_id();
    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::warn!("cannot split a monitor connection: {error}");

            return;
        }
    };

    let monitor = Arc::new(MonitorConnection::new(
        peer,
        subject,
        listener_id.clone(),
        writer,
        obfuscated,
    ));

    shared.add_monitor(Arc::clone(&monitor));

    if write_document(
        &mut stream,
        &message::compatible_with_listener(&listener_id),
        obfuscated,
    )
    .is_err()
    {
        shared.drop_monitor(&monitor);

        return;
    }

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(document)) => {
                let text = match document_text(document, obfuscated) {
                    Ok(text) => text,
                    Err(error) => {
                        log::debug!("a monitor from {peer} sent an unreadable document: {error}");

                        break;
                    }
                };
                let nodes = match message::parse_fragment(text.as_bytes()) {
                    Ok(nodes) => nodes,
                    Err(error) => {
                        log::debug!("a monitor from {peer} sent an unreadable document: {error}");

                        break;
                    }
                };

                for node in &nodes {
                    if node.name() == names::QUERY_SOURCES {
                        reply_advertisement_list(shared, &monitor, DeviceKind::Source);
                    } else if node.name() == names::QUERY_RECEIVERS {
                        reply_advertisement_list(shared, &monitor, DeviceKind::Receiver);
                    } else if let Some(request) = message::monitor_request_fields(node) {
                        forward_subscription(shared, &monitor, request);
                    } else if node.name() == names::CONTROL_RECEIVER {
                        forward_control(shared, &text, node);
                    }
                }
            }
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("a monitor connection from {peer} ended: {error}");

                break;
            }
        }
    }

    shared.drop_monitor(&monitor);
}

/// Answers one monitor list request with every advertisement of `subject`,
/// then the empty events marker, at most once per second (§3.14).
fn reply_advertisement_list(
    shared: &Shared,
    monitor: &Arc<MonitorConnection>,
    subject: DeviceKind,
) {
    if !monitor.may_send_list() {
        return;
    }

    let documents = shared.advertisement_documents(subject);
    let document = message::advertisement_list(subject, &documents);

    if let Err(error) = monitor.send(&document) {
        log::debug!(
            "cannot answer the monitor at {} with a list: {error}",
            monitor.peer
        );

        monitor.close();
    }
}

/// Records a subscription and forwards it with this connection's listener id
/// (§3.14).
fn forward_subscription(
    shared: &Shared,
    monitor: &Arc<MonitorConnection>,
    request: message::MonitorRequest,
) {
    if request.kind != monitor.subject {
        return;
    }

    let Some(advertisement) = shared.advertisement(&request.id, request.kind) else {
        return;
    };

    if request.unsubscribe {
        advertisement.remove_listener(&monitor.listener_id);
    } else {
        advertisement.add_listener(Arc::clone(monitor));
    }

    let forwarded = message::monitor_request(
        request.kind,
        &request.id,
        request.unsubscribe,
        &monitor.listener_id,
        &request.properties,
    );

    if let Err(error) = advertisement.send(&forwarded) {
        log::debug!(
            "cannot forward a subscription to the advertiser at {}: {error}",
            advertisement.peer
        );
    }
}

/// Forwards a control command to the receiver it names, verbatim (§3.14).
fn forward_control(shared: &Shared, text: &str, node: &Node) {
    let Some(target) = message::control_target(node) else {
        return;
    };

    let Some(advertisement) = shared.advertisement(target, DeviceKind::Receiver) else {
        return;
    };

    if let Err(error) = advertisement.send(text) {
        log::debug!(
            "cannot forward a control command to the advertiser at {}: {error}",
            advertisement.peer
        );
    }
}

/// Reads one message within `budget`, so that a device that says hello and then
/// nothing cannot hold a thread forever (§3.8).
fn next_message(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    budget: Duration,
    shared: &Shared,
    obfuscated: bool,
) -> Option<String> {
    let deadline = Instant::now() + budget;

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            return None;
        }

        match message::poll(stream, pending) {
            Ok(Progress::Message(document)) => {
                return match document_text(document, obfuscated) {
                    Ok(document) => Some(document),
                    Err(error) => {
                        log::debug!("a device connection sent an unreadable document: {error}");

                        None
                    }
                };
            }
            Ok(Progress::Idle) => {
                if Instant::now() >= deadline {
                    return None;
                }
            }
            Ok(Progress::End) => return None,
            Err(error) => {
                log::debug!("a device connection ended before its document: {error}");

                return None;
            }
        }
    }
}

/// Writes one document in the peer's form and its NUL terminator on a socket that is
/// not shared.
fn write_document(stream: &mut TcpStream, document: &str, obfuscated: bool) -> io::Result<()> {
    write_form(stream, document, obfuscated)?;
    stream.write_all(&[0])
}

/// Serves a registration: stores it while the connection is open (§3.10).
fn serve_registration(mut stream: TcpStream, peer: SocketAddr, node: &Node, shared: &Arc<Shared>) {
    let entry = match message::registration_entry(node, peer.ip()) {
        Ok(entry) => entry,
        Err(error) => {
            log::debug!("a registration from {peer} is unusable: {error}");

            return;
        }
    };

    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            log::warn!("cannot split a registration connection: {error}");

            return;
        }
    };

    let id = shared.add(entry, writer);
    let mut pending = Vec::new();

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            // §4.4: the server says nothing back on a registration, so any document
            // the source sends after the first is ignored.
            Ok(Progress::Message(_) | Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("a registration connection from {peer} ended: {error}");

                break;
            }
        }
    }

    shared.remove(id);
}

/// Locks a mutex, recovering from a poisoned lock rather than panicking.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
