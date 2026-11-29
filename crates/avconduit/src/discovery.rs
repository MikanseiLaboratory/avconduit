//! Finding sources across every transport.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver as Subscription, Sender as Subscriber};
use std::sync::{Arc, Mutex, MutexGuard};

use avconduit_core::{
    BackendSource, ConduitError, DiscoveryConfig, SourceBrowser, SourceEvent, SourceId, SourceInfo,
    Transport,
};

/// A change in the set of visible sources.
#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    /// A source appeared.
    Added(SourceInfo),
    /// A source disappeared.
    Removed(SourceId),
}

/// Watches every source visible on the transports in this build.
///
/// Refreshing is explicit: call [`Discovery::refresh`] from whatever cadence
/// suits the application, and read the result with [`Discovery::sources`]. That
/// keeps the library free of a hidden timer and makes the cost of a sweep
/// obvious.
pub struct Discovery {
    browsers: Vec<Arc<dyn SourceBrowser>>,
    known: Mutex<HashMap<SourceId, SourceInfo>>,
    subscribers: Mutex<Vec<Subscriber<DiscoveryEvent>>>,
    started: AtomicBool,
    interface: Option<Ipv4Addr>,
}

impl Discovery {
    /// Starts watching the transports named in the configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when a transport fails to bring up its discovery socket.
    pub fn new(config: DiscoveryConfig) -> Result<Self, ConduitError> {
        let mut browsers = Vec::new();

        for factory in crate::registry::factories() {
            let wanted = match factory.kind() {
                Transport::Relay => config.relay,
                Transport::Endpoint => config.endpoint,
            };

            if wanted {
                browsers.push(factory.browser()?);
            }
        }

        Ok(Self::assemble(browsers, config.interface))
    }

    /// Watches the sources a discovery server holds instead of the multicast group.
    ///
    /// This is the browse path for a network where multicast is unavailable or not
    /// wanted: every [`refresh`](Discovery::refresh) asks `address` for the list it
    /// holds, and the sources come back with the same identifiers a multicast sweep
    /// would give them. Multicast remains the default; this constructor is the
    /// deliberate alternative.
    ///
    /// The configuration's transport switches are not consulted, because a discovery
    /// server belongs to the local-network transport; its `interface` is recorded but
    /// not used, since the server is reached by address.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Config`] when `address` resolves to no socket address,
    /// and the transport error of the first refresh that cannot reach the server.
    #[cfg(feature = "relay")]
    pub fn through_server(
        config: DiscoveryConfig,
        address: impl std::net::ToSocketAddrs,
    ) -> Result<Self, ConduitError> {
        let browser: Arc<dyn SourceBrowser> =
            Arc::new(avconduit_relay::discovery::ServerBrowser::new(address)?);

        Ok(Self::assemble(vec![browser], config.interface))
    }

    /// The state every constructor shares.
    fn assemble(browsers: Vec<Arc<dyn SourceBrowser>>, interface: Option<Ipv4Addr>) -> Self {
        Self {
            browsers,
            known: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(Vec::new()),
            started: AtomicBool::new(false),
            interface,
        }
    }

    /// The transports this discovery watches.
    pub fn transports(&self) -> Vec<Transport> {
        self.browsers.iter().map(|browser| browser.kind()).collect()
    }

    /// Asks every transport for a fresh sweep and folds the answers in.
    ///
    /// # Errors
    ///
    /// Returns the first transport error; sources already collected are kept.
    pub fn refresh(&self) -> Result<(), ConduitError> {
        self.start()?;

        for browser in &self.browsers {
            browser.refresh()?;
        }

        self.drain();

        Ok(())
    }

    /// The sources visible after the last refresh, sorted by name.
    pub fn sources(&self) -> Vec<SourceInfo> {
        let mut sources: Vec<SourceInfo> = lock(&self.known).values().cloned().collect();
        sources.sort_by(|left, right| left.name.cmp(&right.name));

        sources
    }

    /// Looks one source up by identifier.
    pub fn source(&self, id: &SourceId) -> Option<SourceInfo> {
        lock(&self.known).get(id).cloned()
    }

    /// Subscribes to changes.
    ///
    /// The returned channel ends when the discovery is dropped.
    pub fn subscribe(&self) -> Subscription<DiscoveryEvent> {
        let (sender, receiver) = mpsc::channel();
        lock(&self.subscribers).push(sender);

        receiver
    }

    fn start(&self) -> Result<(), ConduitError> {
        if self.started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }

        for browser in &self.browsers {
            if let Err(error) = browser.start(self.interface) {
                self.started.store(false, Ordering::Relaxed);
                return Err(error);
            }
        }

        Ok(())
    }

    fn drain(&self) {
        for browser in &self.browsers {
            for event in browser.poll() {
                let Some(event) = self.apply(browser.kind(), event) else {
                    continue;
                };

                let mut subscribers = lock(&self.subscribers);
                subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
            }
        }
    }

    fn apply(&self, transport: Transport, event: SourceEvent) -> Option<DiscoveryEvent> {
        match event {
            SourceEvent::Added(source) => {
                let info = wrap(transport, source);
                lock(&self.known).insert(info.id.clone(), info.clone());

                Some(DiscoveryEvent::Added(info))
            }
            SourceEvent::Removed(locator) => {
                let mut known = lock(&self.known);

                let id = known
                    .values()
                    .find(|source| {
                        source.id.transport() == transport && source.id.locator() == Some(locator)
                    })
                    .map(|source| source.id.clone())?;

                known.remove(&id);

                Some(DiscoveryEvent::Removed(id))
            }
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        for browser in &self.browsers {
            browser.stop();
        }
    }
}

fn wrap(transport: Transport, source: BackendSource) -> SourceInfo {
    SourceInfo {
        id: SourceId::new(transport, source.locator, source.label.clone()),
        name: source.label,
        kinds: source.kinds,
        caps: source.caps,
    }
}

/// The sources a discovery server lists right now.
///
/// This is a one-shot browse for a caller that does not want a live [`Discovery`]: it
/// connects, sends one query, reads the list and closes. The identifiers are the ones
/// [`Discovery`] would produce for the same sources, so a
/// [`Receiver`](crate::Receiver) can be opened on a result directly.
///
/// # Errors
///
/// Returns the transport error when the server cannot be reached, does not answer, or
/// answers with a document this implementation cannot read.
#[cfg(feature = "relay")]
pub fn server_sources(
    address: impl std::net::ToSocketAddrs,
) -> Result<Vec<SourceInfo>, ConduitError> {
    let browser = avconduit_relay::discovery::ServerBrowser::new(address)?;

    browser.start(None)?;
    browser.refresh()?;

    let mut sources: Vec<SourceInfo> = browser
        .sources()
        .into_iter()
        .map(|source| wrap(Transport::Relay, source))
        .collect();

    sources.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(sources)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
