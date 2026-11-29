//! The two client halves of the discovery server protocol (`discovery.md` §4.3,
//! §4.4).
//!
//! A source registers with [`Registration`] and withdraws itself by dropping it: the
//! server keeps a registration for exactly as long as its connection is open
//! (§3.10). A browser asks for the current list with [`query`], or keeps a live view
//! through [`ServerBrowser`], which the facade's discovery drives.
//!
//! [`Advertisement`] and [`Monitor`] speak the obfuscated form of `discovery.md` §3.12
//! (see [`crate::wire::obfuscate`]): their messages are XORed and base64-encoded before
//! the NUL, an acceptance must carry `<compatible/>`, and a monitor's listener
//! identifier must be exactly the documented 63 characters. The finder and
//! registration roles stay plain.
//!
//! Neither half reconnects on its own. §4.3 and §4.4 have both clients loop forever
//! with a two-second retry; this layer reports the failure to the caller instead, so
//! an application decides when a source is re-registered and a refresh decides when a
//! server is asked again. The facade's refresh-driven discovery is what makes that
//! workable: there is no hidden timer between the caller and the network.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::{
    BackendSource, Capabilities, ConduitError, Kinds, SourceBrowser, SourceEvent, Transport,
};

use super::clock::{Clock, SystemClock};
use super::device::{Device, DeviceInfo, DeviceKind};
use super::message::{self, MonitorRequest, Progress, SourceEntry};
use super::{locator_of, lock, registry};
use crate::wire::{names, obfuscate};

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

/// The period after which a source counter may be reported again
/// (`discovery.md` §3.13).
const COUNTER_PERIOD: Duration = Duration::from_secs(5);

/// A device advertisement kept open on a discovery server (`discovery.md` §3.13).
///
/// The advertisement is held for as long as this value lives: dropping it closes
/// the connection and the server withdraws the device. Properties are reported to
/// every monitor that asked for them; the six source counters of §3.13 are only
/// reported to a monitor that named them, and then at most once every five
/// seconds.
///
/// # Example
///
/// ```
/// # use avconduit_core::ConduitError;
/// use avconduit_relay::discovery::{Advertisement, Monitor, Server};
///
/// # fn run() -> Result<(), ConduitError> {
/// let server = Server::bind("127.0.0.1:0")?;
/// let source = Advertisement::source(server.local_addr(), "STUDIO (Main)", 5961)?;
///
/// let monitor = Monitor::sources(server.local_addr())?;
/// let listed = monitor.list()?;
///
/// assert_eq!(listed.len(), 1);
/// assert_eq!(listed[0].id(), source.id());
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
pub struct Advertisement {
    /// The device, the connection and everything the reader thread shares.
    shared: Arc<AdvertisementState>,

    /// The thread reading subscription requests and control commands.
    reader: Mutex<Option<JoinHandle<()>>>,
}

/// The shared state of one advertisement.
struct AdvertisementState {
    /// What the advertisement says, and what its events are about.
    device: Device,

    /// The server the advertisement is held on.
    server: SocketAddr,

    /// The clock the counter period is measured on (§3.13).
    clock: Arc<dyn Clock>,

    /// Set when the value is dropped, so the reader thread can stop.
    closed: AtomicBool,

    /// The connection the advertisement was announced on. It never reads.
    writer: Mutex<Option<TcpStream>>,

    /// Every subscribed monitor, by its listener id.
    listeners: Mutex<BTreeMap<String, ListenerState>>,

    /// The latest value of every property that was set.
    values: Mutex<BTreeMap<String, String>>,

    /// Control commands the server forwarded verbatim.
    controls: Mutex<Vec<String>>,
}

/// What one subscribed monitor asked for and when its counters last went out.
#[derive(Default)]
struct ListenerState {
    /// The property names the monitor asked for.
    properties: Vec<String>,

    /// When each counter property was last reported to this monitor.
    sent_counters: BTreeMap<String, Duration>,
}

impl Advertisement {
    /// A source advertisement with the documented source property list.
    ///
    /// # Errors
    ///
    /// The same errors as [`Advertisement::connect`].
    pub fn source(server: impl ToSocketAddrs, name: &str, port: u16) -> Result<Self, ConduitError> {
        Self::connect(server, Device::source(name, port))
    }

    /// A receiver advertisement with the documented receiver property list.
    ///
    /// # Errors
    ///
    /// The same errors as [`Advertisement::connect`].
    pub fn receiver(server: impl ToSocketAddrs, name: &str) -> Result<Self, ConduitError> {
        Self::connect(server, Device::receiver(name))
    }

    /// Announces `device` and keeps the advertisement open.
    ///
    /// Returns only once the server accepted the connection with
    /// `<compatible/>` and the advertisement itself was written; the server
    /// holds it from then on.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when `server` resolves to no address,
    /// [`ConduitError::Invalid`] for an advertisement with no name or a source
    /// with no control port, and [`ConduitError::Io`] or
    /// [`ConduitError::Transport`] when the server cannot be reached, refuses
    /// the connection or answers with no acceptance.
    pub fn connect(server: impl ToSocketAddrs, device: Device) -> Result<Self, ConduitError> {
        Self::connect_with_clock(server, device, Arc::new(SystemClock::new()))
    }

    /// [`Advertisement::connect`] on a clock the caller supplies, for a test that
    /// drives the counter period instead of sleeping through it.
    pub(crate) fn connect_with_clock(
        server: impl ToSocketAddrs,
        device: Device,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConduitError> {
        if device.name().is_empty() {
            return Err(ConduitError::Invalid(
                "a device advertisement needs a name (discovery.md §3.13)",
            ));
        }

        if device.kind() == DeviceKind::Source && device.port == 0 {
            return Err(ConduitError::Invalid(
                "a source advertisement needs a control port (discovery.md §3.13)",
            ));
        }

        let server = resolve(server)?;
        let mut stream = connect(server)?;

        write_obfuscated(&mut stream, &message::advertiser_hello(device.kind()))?;
        accept_advertisement(&mut stream)?;
        write_obfuscated(&mut stream, &message::advertisement(&device))?;

        let reader = stream.try_clone()?;
        let shared = Arc::new(AdvertisementState {
            device,
            server,
            clock,
            closed: AtomicBool::new(false),
            writer: Mutex::new(Some(stream)),
            listeners: Mutex::new(BTreeMap::new()),
            values: Mutex::new(BTreeMap::new()),
            controls: Mutex::new(Vec::new()),
        });

        let thread_shared = Arc::clone(&shared);
        let reader = thread::spawn(move || advertisement_reader(reader, &thread_shared));

        Ok(Self {
            shared,
            reader: Mutex::new(Some(reader)),
        })
    }

    /// The advertisement's identifier.
    pub fn id(&self) -> &str {
        self.shared.device.id()
    }

    /// The device's human-readable name.
    pub fn name(&self) -> &str {
        self.shared.device.name()
    }

    /// Whether this is a source or a receiver advertisement.
    pub fn kind(&self) -> DeviceKind {
        self.shared.device.kind()
    }

    /// The server the advertisement is held on.
    pub fn server_addr(&self) -> SocketAddr {
        self.shared.server
    }

    /// Records a property value and reports it to the monitors that asked.
    ///
    /// A source counter of §3.13 goes out only to a monitor that named it in a
    /// subscription, and no more often than once every five seconds.
    pub fn set_property(&self, name: &str, value: &str) {
        lock(&self.shared.values).insert(name.to_owned(), value.to_owned());

        self.shared.broadcast(name, value);
    }

    /// The listener ids of the monitors currently subscribed.
    pub fn listener_ids(&self) -> Vec<String> {
        lock(&self.shared.listeners).keys().cloned().collect()
    }

    /// Takes the control commands the server forwarded verbatim since the last
    /// call.
    pub fn poll_controls(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.shared.controls))
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);

        if let Some(stream) = lock(&self.shared.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }

        if let Some(reader) = lock(&self.reader).take() {
            let _ = reader.join();
        }
    }
}

impl AdvertisementState {
    /// Writes one document in the obfuscated form and its NUL terminator (§3.8,
    /// §3.12).
    fn write(&self, document: &str) -> bool {
        let mut writer = lock(&self.writer);
        let Some(stream) = writer.as_mut() else {
            return false;
        };

        let encoded = obfuscate::encode(document);

        stream
            .write_all(encoded.as_bytes())
            .and_then(|()| stream.write_all(&[0]))
            .is_ok()
    }

    /// Adds or turns off one monitor's subscription (§3.14).
    fn subscribed(&self, request: MonitorRequest) {
        if request.kind != self.device.kind() {
            return;
        }

        let Some(listener_id) = request.listener_id else {
            return;
        };

        if request.unsubscribe {
            lock(&self.listeners).remove(&listener_id);

            return;
        }

        {
            let mut listeners = lock(&self.listeners);
            let listener = listeners.entry(listener_id.clone()).or_default();

            for property in request.properties {
                if !listener.properties.contains(&property) {
                    listener.properties.push(property);
                }
            }
        }

        self.snapshot(&listener_id);
    }

    /// Reports every current value one monitor asked for, subject to the counter
    /// period.
    fn snapshot(&self, listener_id: &str) {
        let now = self.clock.now();
        let requested = lock(&self.listeners)
            .get(listener_id)
            .map(|listener| listener.properties.clone())
            .unwrap_or_default();
        let values = lock(&self.values).clone();
        let mut properties = Vec::new();

        {
            let mut listeners = lock(&self.listeners);
            let Some(listener) = listeners.get_mut(listener_id) else {
                return;
            };

            for name in requested {
                let Some(value) = values.get(&name) else {
                    continue;
                };

                if is_counter(&name) {
                    if let Some(last) = listener.sent_counters.get(&name)
                        && now.saturating_sub(*last) < COUNTER_PERIOD
                    {
                        continue;
                    }

                    listener.sent_counters.insert(name.clone(), now);
                }

                properties.push((name, value.clone()));
            }
        }

        if properties.is_empty() {
            return;
        }

        let document = message::monitor_events(
            self.device.kind(),
            listener_id,
            self.device.id(),
            &properties,
        );

        self.write(&document);
    }

    /// Reports one changed property to every monitor that asked for it.
    fn broadcast(&self, name: &str, value: &str) {
        let now = self.clock.now();
        let counter = is_counter(name);
        let mut messages: Vec<(String, Vec<(String, String)>)> = Vec::new();

        {
            let mut listeners = lock(&self.listeners);

            for (listener_id, listener) in listeners.iter_mut() {
                if !listener.properties.iter().any(|property| property == name) {
                    continue;
                }

                if counter {
                    if let Some(last) = listener.sent_counters.get(name)
                        && now.saturating_sub(*last) < COUNTER_PERIOD
                    {
                        continue;
                    }

                    listener.sent_counters.insert(name.to_owned(), now);
                }

                messages.push((
                    listener_id.clone(),
                    vec![(name.to_owned(), value.to_owned())],
                ));
            }
        }

        for (listener_id, properties) in messages {
            let document = message::monitor_events(
                self.device.kind(),
                &listener_id,
                self.device.id(),
                &properties,
            );

            self.write(&document);
        }
    }
}

/// Whether one of the six source counters of §3.13 was named.
fn is_counter(name: &str) -> bool {
    names::COUNTER_PROPERTIES.contains(&name)
}

/// Waits for the server to accept an advertisement with `<compatible/>` (§3.12).
fn accept_advertisement(stream: &mut TcpStream) -> Result<(), ConduitError> {
    let (nodes, _) = accept_first(stream)?;

    if nodes.iter().any(|node| node.name() == names::COMPATIBLE) {
        return Ok(());
    }

    log::debug!(
        "a discovery server answered an advertisement without <{}/>; treating it as a refusal",
        names::COMPATIBLE
    );

    Err(ConduitError::Transport(
        "a discovery server refused a device advertisement (discovery.md §3.12)".to_owned(),
    ))
}

/// Waits for the server to accept a monitor and to name its listener (§3.12).
fn accept_monitor(stream: &mut TcpStream) -> Result<String, ConduitError> {
    let (nodes, _) = accept_first(stream)?;

    if !nodes.iter().any(|node| node.name() == names::COMPATIBLE) {
        log::debug!(
            "a discovery server answered a monitor without <{}/>; treating it as a refusal",
            names::COMPATIBLE
        );

        return Err(ConduitError::Transport(
            "a discovery server refused a device monitor (discovery.md §3.12)".to_owned(),
        ));
    }

    let listener_id = nodes
        .iter()
        .find(|node| node.name() == names::LISTENER_ID)
        .map(|node| node.text().trim())
        .unwrap_or("");

    if listener_id.len() != names::LISTENER_ID_LENGTH {
        log::warn!(
            "a discovery server named a listener of {} character(s); exactly {} are required, so \
             the monitor is refused (discovery.md §3.12)",
            listener_id.len(),
            names::LISTENER_ID_LENGTH
        );

        return Err(ConduitError::Invalid(
            "a discovery server named no usable listener (discovery.md §3.12)",
        ));
    }

    if !listener_id
        .bytes()
        .all(|byte| names::LISTENER_ID_ALPHABET.contains(&byte))
    {
        log::warn!(
            "a discovery server named a listener outside the documented alphabet A-Z a-z 0-9, so \
             the monitor is refused (discovery.md §3.12)"
        );

        return Err(ConduitError::Invalid(
            "a discovery server named no usable listener (discovery.md §3.12)",
        ));
    }

    Ok(listener_id.to_owned())
}

/// Reads one obfuscated message and parses it as the sibling elements of §3.9.
fn accept_first(stream: &mut TcpStream) -> Result<(Vec<message::Node>, Vec<u8>), ConduitError> {
    let mut pending = Vec::new();
    let deadline = Instant::now() + QUERY_TIMEOUT;

    loop {
        match message::poll(stream, &mut pending)? {
            Progress::Message(document) => {
                let text = match obfuscate::decode(&document) {
                    Ok(text) => text,
                    Err(error) => {
                        log::debug!(
                            "a discovery server sent an acceptance this client cannot decode: \
                             {error}"
                        );

                        return Err(error);
                    }
                };
                let nodes = message::parse_fragment(text.as_bytes())?;

                return Ok((nodes, pending));
            }
            Progress::Idle => {
                if Instant::now() >= deadline {
                    return Err(ConduitError::Transport(
                        "a discovery server did not accept a device connection in time".to_owned(),
                    ));
                }
            }
            Progress::End => {
                return Err(ConduitError::Transport(
                    "a discovery server closed before accepting a device connection".to_owned(),
                ));
            }
        }
    }
}

/// Reads what the server sends an advertisement until the connection ends.
fn advertisement_reader(mut stream: TcpStream, shared: &Arc<AdvertisementState>) {
    let mut pending = Vec::new();

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(document)) => {
                let text = match obfuscate::decode(&document) {
                    Ok(text) => text,
                    Err(error) => {
                        log::debug!("an advertisement received a document it cannot read: {error}");

                        break;
                    }
                };
                let nodes = match message::parse_fragment(text.as_bytes()) {
                    Ok(nodes) => nodes,
                    Err(error) => {
                        log::debug!("an advertisement received a document it cannot read: {error}");

                        break;
                    }
                };

                for node in &nodes {
                    if let Some(request) = message::monitor_request_fields(node) {
                        shared.subscribed(request);
                    } else if let Some(listener_id) = message::removed_listener(node) {
                        lock(&shared.listeners).remove(listener_id);
                    } else if node.name() == names::CONTROL_RECEIVER {
                        lock(&shared.controls).push(text.clone());
                    }
                }
            }
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("an advertisement connection ended: {error}");

                break;
            }
        }
    }
}

/// A live list of the devices one discovery server advertises
/// (`discovery.md` §3.14).
///
/// A monitor lists the advertisements of one subject, asks for one device's
/// properties, and receives every later change. Dropping it tells each
/// advertiser that its listener is gone.
///
/// # Example
///
/// ```
/// # use avconduit_core::ConduitError;
/// use avconduit_relay::discovery::{Advertisement, Monitor, Server};
///
/// # fn run() -> Result<(), ConduitError> {
/// let server = Server::bind("127.0.0.1:0")?;
/// let _source = Advertisement::source(server.local_addr(), "STUDIO (Main)", 5961)?;
///
/// let monitor = Monitor::sources(server.local_addr())?;
/// let listed = monitor.list()?;
///
/// assert_eq!(listed[0].name(), "STUDIO (Main)");
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
pub struct Monitor {
    /// The connection and the queues the reader thread fills.
    shared: Arc<MonitorState>,

    /// The thread reading lists, events and removals.
    reader: Mutex<Option<JoinHandle<()>>>,

    /// The identifier the server named for this connection (§3.12).
    listener_id: String,

    /// The subject this monitor asks about.
    kind: DeviceKind,

    /// The server this monitor is connected to.
    server: SocketAddr,
}

/// One list request waiting for its answer.
type ListWaiter = mpsc::Sender<Result<Vec<DeviceInfo>, ConduitError>>;

/// The shared state of one monitor connection.
struct MonitorState {
    /// The connection the requests are written on.
    writer: Mutex<Option<TcpStream>>,

    /// Set when the value is dropped, so the reader thread can stop.
    closed: AtomicBool,

    /// Distinguishes two list requests waiting at the same time.
    next_wait: AtomicU64,

    /// The list requests that have not been answered yet.
    pending: Mutex<Vec<(u64, ListWaiter)>>,

    /// Property changes and removals the server pushed.
    events: Mutex<Vec<MonitorEvent>>,
}

/// One change a monitor was pushed (`discovery.md` §3.14).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MonitorEvent {
    /// A property of one device changed.
    Property {
        /// The advertisement's identifier.
        device_id: String,

        /// The property's name.
        name: String,

        /// The property's new value.
        value: String,
    },

    /// An advertisement the monitor was subscribed to went away.
    Removed {
        /// The advertisement's identifier.
        device_id: String,
    },
}

impl Monitor {
    /// Connects to `server` and watches source advertisements.
    ///
    /// # Errors
    ///
    /// The same errors as [`Monitor::connect`].
    pub fn sources(server: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        Self::connect(server, DeviceKind::Source)
    }

    /// Connects to `server` and watches receiver advertisements.
    ///
    /// # Errors
    ///
    /// The same errors as [`Monitor::connect`].
    pub fn receivers(server: impl ToSocketAddrs) -> Result<Self, ConduitError> {
        Self::connect(server, DeviceKind::Receiver)
    }

    /// Connects to `server` and watches advertisements of `kind`.
    ///
    /// Returns only once the server answered with `<compatible/>` and a listener
    /// id of the documented shape (§3.12).
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when `server` resolves to no address,
    /// [`ConduitError::Io`] or [`ConduitError::Transport`] when it cannot be
    /// reached or refuses the connection, and [`ConduitError::Invalid`] when the
    /// acceptance names no usable listener.
    pub fn connect(server: impl ToSocketAddrs, kind: DeviceKind) -> Result<Self, ConduitError> {
        let server = resolve(server)?;
        let mut stream = connect(server)?;

        write_obfuscated(&mut stream, &message::monitor_hello(kind))?;

        let listener_id = accept_monitor(&mut stream)?;

        let reader = stream.try_clone()?;
        let shared = Arc::new(MonitorState {
            writer: Mutex::new(Some(stream)),
            closed: AtomicBool::new(false),
            next_wait: AtomicU64::new(0),
            pending: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
        });

        let thread_shared = Arc::clone(&shared);
        let reader = thread::spawn(move || monitor_reader(reader, &thread_shared));

        Ok(Self {
            shared,
            reader: Mutex::new(Some(reader)),
            listener_id,
            kind,
            server,
        })
    }

    /// The listener id the server gave this connection.
    pub fn listener_id(&self) -> &str {
        &self.listener_id
    }

    /// The subject this monitor watches.
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// The server this monitor is connected to.
    pub fn server_addr(&self) -> SocketAddr {
        self.server
    }

    /// Asks the server for every advertisement of this monitor's subject
    /// (§3.14).
    ///
    /// The answer is the list as the server held it when the request arrived. A
    /// server answers at most once per second per connection, so a second call
    /// inside that second may time out rather than answer.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the connection is closed, and
    /// [`ConduitError::Transport`] when no answer arrives in time.
    pub fn list(&self) -> Result<Vec<DeviceInfo>, ConduitError> {
        let (sender, receiver) = mpsc::channel();
        let token = self.shared.next_wait.fetch_add(1, Ordering::Relaxed);

        lock(&self.shared.pending).push((token, sender));

        self.write(&message::query_subject(self.kind))?;

        match receiver.recv_timeout(QUERY_TIMEOUT) {
            Ok(result) => result,
            Err(_) => {
                lock(&self.shared.pending).retain(|(other, _)| *other != token);

                Err(ConduitError::Transport(
                    "a discovery server did not answer a monitor in time".to_owned(),
                ))
            }
        }
    }

    /// Subscribes to the properties of one device (§3.14).
    ///
    /// `properties` is the list of property names wanted; the server replaces the
    /// listener id in the request with this connection's own before forwarding
    /// it, so a monitor cannot name another connection.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] when the connection is closed, and
    /// [`ConduitError::Io`] when the request cannot be written.
    pub fn subscribe(&self, device_id: &str, properties: &[&str]) -> Result<(), ConduitError> {
        let properties: Vec<String> = properties
            .iter()
            .map(|property| (*property).to_owned())
            .collect();

        self.write(&message::monitor_request(
            self.kind,
            device_id,
            false,
            &self.listener_id,
            &properties,
        ))
    }

    /// Turns off one subscription (§3.14).
    ///
    /// # Errors
    ///
    /// The same errors as [`Monitor::subscribe`].
    pub fn unsubscribe(&self, device_id: &str) -> Result<(), ConduitError> {
        self.write(&message::monitor_request(
            self.kind,
            device_id,
            true,
            &self.listener_id,
            &[],
        ))
    }

    /// Asks a receiver to connect to a source, as the control command of §3.14.
    ///
    /// # Errors
    ///
    /// The same errors as [`Monitor::subscribe`].
    pub fn request_connect(
        &self,
        receiver_id: &str,
        source_name: &str,
    ) -> Result<(), ConduitError> {
        self.write(&message::control_connect(receiver_id, source_name))
    }

    /// Takes the events the server pushed since the last call.
    pub fn poll_events(&self) -> Vec<MonitorEvent> {
        std::mem::take(&mut *lock(&self.shared.events))
    }

    /// Writes one document in the obfuscated form and its NUL terminator (§3.8,
    /// §3.12).
    fn write(&self, document: &str) -> Result<(), ConduitError> {
        let mut writer = lock(&self.shared.writer);
        let stream = writer.as_mut().ok_or(ConduitError::Disconnected)?;

        stream.write_all(obfuscate::encode(document).as_bytes())?;
        stream.write_all(&[0])?;

        Ok(())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);

        if let Some(stream) = lock(&self.shared.writer).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }

        if let Some(reader) = lock(&self.reader).take() {
            let _ = reader.join();
        }
    }
}

/// Reads what the server pushes a monitor until the connection ends.
fn monitor_reader(mut stream: TcpStream, shared: &Arc<MonitorState>) {
    let mut pending = Vec::new();

    loop {
        if shared.closed.load(Ordering::Relaxed) {
            break;
        }

        match message::poll(&mut stream, &mut pending) {
            Ok(Progress::Message(document)) => {
                let text = match obfuscate::decode(&document) {
                    Ok(text) => text,
                    Err(error) => {
                        log::debug!("a monitor received a document it cannot read: {error}");

                        continue;
                    }
                };
                let nodes = match message::parse_fragment(text.as_bytes()) {
                    Ok(nodes) => nodes,
                    Err(error) => {
                        log::debug!("a monitor received a document it cannot read: {error}");

                        continue;
                    }
                };
                let mut listed: Option<Vec<DeviceInfo>> = None;

                for node in &nodes {
                    if node.name() == names::SOURCES || node.name() == names::RECEIVERS {
                        listed = Some(message::listed_devices(node));
                    } else if node.name() == names::REMOVE_SOURCES
                        || node.name() == names::REMOVE_RECEIVERS
                    {
                        let removed: Vec<MonitorEvent> = message::listed_devices(node)
                            .into_iter()
                            .map(|device| MonitorEvent::Removed {
                                device_id: device.id().to_owned(),
                            })
                            .collect();

                        lock(&shared.events).extend(removed);
                    } else if node.name() == names::MONITOR_EVENTS {
                        let changed: Vec<MonitorEvent> = message::event_values(node)
                            .into_iter()
                            .map(|value| MonitorEvent::Property {
                                device_id: value.device_id,
                                name: value.name,
                                value: value.value,
                            })
                            .collect();

                        lock(&shared.events).extend(changed);
                    }
                }

                if let Some(devices) = listed {
                    let mut waiting = lock(&shared.pending);

                    if let Some((_, sender)) = waiting.first() {
                        let _ = sender.send(Ok(devices));
                        waiting.remove(0);
                    }
                }
            }
            Ok(Progress::Idle) => {}
            Ok(Progress::End) => break,
            Err(error) => {
                log::debug!("a monitor connection ended: {error}");

                break;
            }
        }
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

/// Writes one plain document and its NUL terminator (§3.8).
///
/// The finder and registration roles on this port are plain; the device roles use
/// [`write_obfuscated`] instead (§3.12).
fn write_message(stream: &mut TcpStream, document: &str) -> Result<(), ConduitError> {
    stream.write_all(document.as_bytes())?;
    stream.write_all(&[0])?;

    Ok(())
}

/// Writes one obfuscated document and its NUL terminator (§3.8, §3.12).
fn write_obfuscated(stream: &mut TcpStream, document: &str) -> Result<(), ConduitError> {
    stream.write_all(obfuscate::encode(document).as_bytes())?;
    stream.write_all(&[0])?;

    Ok(())
}
