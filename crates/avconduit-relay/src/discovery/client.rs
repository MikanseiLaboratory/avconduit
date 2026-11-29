//! The two client halves of the discovery server protocol (`discovery.md` §4.3,
//! §4.4).
//!
//! A source registers with [`Registration`] and withdraws itself by dropping it: the
//! server keeps a registration for exactly as long as its connection is open
//! (§3.10). A browser asks for the current list with [`query`], or keeps a live view
//! through [`ServerBrowser`], which the facade's discovery drives.
//!
//! Neither half reconnects on its own. §4.3 and §4.4 have both clients loop forever
//! with a two-second retry; this layer reports the failure to the caller instead, so
//! an application decides when a source is re-registered and a refresh decides when a
//! server is asked again. The facade's refresh-driven discovery is what makes that
//! workable: there is no hidden timer between the caller and the network.

use std::collections::HashMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use avconduit_core::{
    BackendSource, Capabilities, ConduitError, Kinds, SourceBrowser, SourceEvent, Transport,
};

use super::message::{self, Progress, SourceEntry};
use super::{locator_of, lock, registry};
use crate::wire::names;

/// How long a connection to a server may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a one-shot query waits for the list after the connection is open.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// How often a read re-checks the socket so that a server that went away is noticed.
const READ_POLL: Duration = Duration::from_millis(250);

/// The write timeout on a client socket.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A source's presence on a discovery server.
///
/// The server lists the source for as long as this value's connection is open, so
/// dropping the value withdraws it (`discovery.md` §3.10). The connection carries no
/// further traffic in either direction (§4.4), which is why this value never reads
/// from it.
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
/// assert_eq!(registration.name(), "STUDIO (Main)");
///
/// // Dropping it withdraws the source (§3.10).
/// drop(registration);
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
pub struct Registration {
    /// The connection whose lifetime is the registration.
    stream: TcpStream,

    /// The server the source is registered with.
    server: SocketAddr,

    /// The full name the server lists.
    name: String,
}

impl Registration {
    /// Registers `name` on `server`, with no metadata hint.
    ///
    /// `groups` is written as the registration's group list; an empty slice writes an
    /// empty `<groups/>`, which is a source in no group at all, not the `public`
    /// default of a TXT record without the key (§3.4).
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when `server` resolves to no address,
    /// [`ConduitError::Io`] when the connection cannot be opened or the registration
    /// cannot be written, and [`ConduitError::Invalid`] for an empty name or port 0.
    pub fn register(
        server: impl ToSocketAddrs,
        name: &str,
        port: u16,
        groups: &[&str],
    ) -> Result<Self, ConduitError> {
        Self::register_with(server, name, port, groups, "")
    }

    /// Registers `name` on `server`, with `metadata` as the hint text.
    ///
    /// The hint is the text of the registration's metadata element and must be text,
    /// never a child element (§3.10).
    ///
    /// # Errors
    ///
    /// The same errors as [`Registration::register`].
    pub fn register_with(
        server: impl ToSocketAddrs,
        name: &str,
        port: u16,
        groups: &[&str],
        metadata: &str,
    ) -> Result<Self, ConduitError> {
        if name.is_empty() {
            return Err(ConduitError::Invalid(
                "a source registration needs a name (discovery.md §3.10)",
            ));
        }

        if port == 0 {
            return Err(ConduitError::Invalid(
                "a source registration needs a control port (discovery.md §3.10)",
            ));
        }

        let server = resolve(server)?;
        let entry = SourceEntry::new(
            name.to_owned(),
            metadata.to_owned(),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port,
            groups.iter().map(|group| (*group).to_owned()).collect(),
        );
        let mut stream = connect(server)?;

        write_message(&mut stream, &message::registration(&entry))?;

        Ok(Self {
            stream,
            server,
            name: name.to_owned(),
        })
    }

    /// The full name the server lists.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The server this source is registered with.
    pub fn server_addr(&self) -> SocketAddr {
        self.server
    }

    /// Withdraws the source now rather than when the value is dropped.
    ///
    /// Consuming, because a registration cannot be resumed: registering again is
    /// [`Registration::register`].
    pub fn withdraw(self) {
        drop(self);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // §3.10: closing the connection is the withdrawal. The server tells the
        // finders as soon as it sees the end of stream.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Asks a discovery server for the list it holds right now.
///
/// This is the one-shot finder of §4.6 step 7 and of §3.11: connect, send one
/// `<query/>`, read the first `<sources>` document and close. It does not stay
/// subscribed, so [`ServerBrowser`] is the live variant.
///
/// The entries come back sorted by source name.
///
/// # Errors
///
/// Returns [`ConduitError::Config`] when `server` resolves to no address, and
/// [`ConduitError::Io`] or [`ConduitError::Transport`] when the server cannot be
/// reached or does not answer with a list, including when it answers with a document
/// this layer cannot read.
pub fn query(server: impl ToSocketAddrs) -> Result<Vec<SourceEntry>, ConduitError> {
    query_at(resolve(server)?)
}

/// [`query`] for an address that is already resolved.
pub(crate) fn query_at(server: SocketAddr) -> Result<Vec<SourceEntry>, ConduitError> {
    let mut stream = connect(server)?;

    write_message(&mut stream, &message::query())?;

    let mut pending = Vec::new();
    let deadline = Instant::now() + QUERY_TIMEOUT;

    let first = loop {
        match message::poll(&mut stream, &mut pending)? {
            Progress::Message(document) => break document,
            Progress::Idle => {
                if Instant::now() >= deadline {
                    return Err(ConduitError::Transport(
                        "a discovery server did not answer a query in time".to_owned(),
                    ));
                }
            }
            Progress::End => {
                return Err(ConduitError::Transport(
                    "a discovery server closed before answering a query".to_owned(),
                ));
            }
        }
    };

    let nodes = message::parse_fragment(&first)?;
    let root = nodes.first().ok_or(ConduitError::Invalid(
        "a discovery server answered with no document (discovery.md §3.11)",
    ))?;

    if root.name() != names::SOURCES {
        return Err(ConduitError::Invalid(
            "a discovery server answered a query with something other than a source list",
        ));
    }

    let mut entries = Vec::with_capacity(root.children().len());

    for child in root.children() {
        if child.name() == names::SOURCE {
            entries.push(message::listed_entry(child)?);
        }
    }

    entries.sort_by(|left, right| left.name().cmp(right.name()));

    Ok(entries)
}

/// A browser that reads the source list from one discovery server.
///
/// Unlike the multicast [`Browser`](super::Browser), it holds no socket between
/// refreshes: [`refresh`](SourceBrowser::refresh) asks the server for the whole list
/// and folds it into the same registry the multicast path fills, so a receiver opened
/// on a source found here works the same way. The server's own push stream is not
/// kept, which is why a refresh is the only thing that touches the network — the
/// crate's no-hidden-timers rule.
pub struct ServerBrowser {
    /// The server every refresh asks.
    server: SocketAddr,

    /// Set by the first start and cleared by [`SourceBrowser::stop`].
    started: AtomicBool,

    /// The sources of the last successful refresh, by locator.
    known: Mutex<HashMap<u64, BackendSource>>,

    /// Changes not handed to the caller yet.
    pending: Mutex<Vec<SourceEvent>>,
}

impl ServerBrowser {
    /// A browser pointed at one discovery server.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when `server` resolves to no address.
    pub fn new(server: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        Ok(Self {
            server: resolve(server)?,
            started: AtomicBool::new(false),
            known: Mutex::new(HashMap::new()),
            pending: Mutex::new(Vec::new()),
        })
    }

    /// The server this browser asks.
    pub fn server_addr(&self) -> SocketAddr {
        self.server
    }

    /// Folds one list into the known set and the shared address registry.
    fn merge(&self, entries: Vec<SourceEntry>) {
        let mut present = HashMap::with_capacity(entries.len());
        let mut targets = Vec::with_capacity(entries.len());

        for entry in entries {
            let locator = locator_of(entry.name());

            targets.push((locator, SocketAddr::new(entry.address(), entry.port())));

            present.insert(
                locator,
                BackendSource::new(
                    locator,
                    entry.name().to_owned(),
                    Kinds::VIDEO | Kinds::AUDIO,
                    Capabilities::default(),
                )
                // §3.10: a registration carries one `<group>` per name, so the
                // server path has the groups in a different shape and no TXT
                // attributes at all.
                .with_groups(entry.groups().to_vec()),
            );
        }

        let mut events = Vec::new();
        let gone: Vec<u64>;

        {
            let mut known = lock(&self.known);

            for (locator, source) in &present {
                if !known.contains_key(locator) {
                    events.push(SourceEvent::Added(source.clone()));
                }
            }

            gone = known
                .keys()
                .filter(|locator| !present.contains_key(*locator))
                .copied()
                .collect();
            *known = present;
        }

        for (locator, target) in targets {
            lock(registry()).insert(locator, target);
        }

        for locator in gone {
            lock(registry()).remove(&locator);
            events.push(SourceEvent::Removed(locator));
        }

        lock(&self.pending).extend(events);
    }
}

impl SourceBrowser for ServerBrowser {
    fn kind(&self) -> Transport {
        Transport::Relay
    }

    fn start(&self, interface: Option<Ipv4Addr>) -> Result<(), ConduitError> {
        if self.started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }

        if let Some(interface) = interface {
            // The server decides which interfaces it serves; asking on one here has
            // no meaning, so the setting is only recorded.
            log::debug!(
                "browsing through the discovery server {}; {interface} is not used for it",
                self.server
            );
        }

        Ok(())
    }

    fn refresh(&self) -> Result<(), ConduitError> {
        if !self.started.load(Ordering::Relaxed) {
            self.start(None)?;
        }

        self.merge(query_at(self.server)?);

        Ok(())
    }

    fn sources(&self) -> Vec<BackendSource> {
        lock(&self.known).values().cloned().collect()
    }

    fn poll(&self) -> Vec<SourceEvent> {
        std::mem::take(&mut *lock(&self.pending))
    }

    fn stop(&self) {
        self.started.store(false, Ordering::Relaxed);
        lock(&self.known).clear();
    }
}

/// Resolves a server address, refusing the empty answer.
fn resolve(server: impl ToSocketAddrs) -> Result<SocketAddr, ConduitError> {
    server.to_socket_addrs()?.next().ok_or_else(|| {
        ConduitError::Config("a discovery server address resolved to nothing".to_owned())
    })
}

/// Opens one client connection with the timeouts every half uses.
fn connect(server: SocketAddr) -> Result<TcpStream, ConduitError> {
    let stream = TcpStream::connect_timeout(&server, CONNECT_TIMEOUT)?;

    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(READ_POLL))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    Ok(stream)
}

/// Writes one document and its NUL terminator (§3.8).
fn write_message(stream: &mut TcpStream, document: &str) -> Result<(), ConduitError> {
    stream.write_all(document.as_bytes())?;
    stream.write_all(&[0])?;

    Ok(())
}
