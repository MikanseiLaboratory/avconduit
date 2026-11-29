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
//! # What is not implemented
//!
//! * The trust handshake that shares this port (§3.9, §3.12) and the monitor roles of
//!   §3.14 are not part of this layer; a first message that is not a lone query or a
//!   lone registration is closed, which is what §3.9 prescribes for any other
//!   combination.
//! * Message framing is bounded at 4 MiB (§3.8). The tighter 64 KiB first-message cap
//!   of §5.4 is not applied separately; the 10 s first-message deadline is.
//! * The connection caps of §4.5 (1024 in total, 128 per address) and the per-client
//!   outbound queue are not implemented. There is no separate writer thread either:
//!   a write blocks the push that is making it, for at most the 10 s write timeout of
//!   §5.4, after which that finder is dropped and the other finders carry on.
//! * No group filtering happens here: the groups of a registration are stored and
//!   listed exactly as sent (§3.10), which is what §3.11 shows a finder.

use std::io::{self, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::ConduitError;

use super::message::{self, Node, Progress, SourceEntry};
use crate::wire::names;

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

    /// The finder's socket, held so the finder can be closed from another thread.
    writer: Mutex<Option<TcpStream>>,

    /// When the whole list was last sent, for the once-per-second limit (§3.11).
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

    /// Closes every accepted socket, leaving the listener to the accept loop.
    fn close_connections(&self) {
        for held in lock(&self.registrations).drain(..) {
            let _ = held.stream.shutdown(Shutdown::Both);
        }

        let finders = lock(&self.finders).drain(..).collect::<Vec<_>>();

        for finder in finders {
            finder.close();
        }
    }
}

impl Finder {
    /// A subscribed finder whose socket is already configured.
    fn new(peer: SocketAddr, local: SocketAddr, writer: TcpStream) -> Self {
        Self {
            peer,
            local,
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

    /// Writes one document and its NUL terminator (§3.8).
    fn send(&self, document: &str) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        let stream = writer
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;

        stream.write_all(document.as_bytes())?;
        stream.write_all(&[0])
    }

    /// Closes the finder's socket, ending its reader thread.
    fn close(&self) {
        if let Some(stream) = lock(&self.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// The address one finder is shown for one entry (`discovery.md` §3.10).
///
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

    let nodes = match message::parse_fragment(&first) {
        Ok(nodes) => nodes,
        Err(error) => {
            // Anything that is not a readable document is closed after its first
            // message, which is what §3.9 prescribes for every other combination.
            log::debug!("a discovery connection from {peer} sent no usable document: {error}");

            return;
        }
    };

    match nodes.as_slice() {
        [only] if only.name() == names::QUERY => serve_finder(stream, peer, shared, pending),
        [only] if only.name() == names::SOURCE => {
            serve_registration(stream, peer, only, shared);
        }
        _ => log::debug!(
            "a discovery connection from {peer} sent {} element(s) that name no role; closing it",
            nodes.len()
        ),
    }
}

/// Serves a finder: sends the whole list, then pushes changes (§3.11).
fn serve_finder(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: &Arc<Shared>,
    mut pending: Vec<u8>,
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

    let finder = Arc::new(Finder::new(peer, local, writer));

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
                if document == query.as_bytes() {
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
