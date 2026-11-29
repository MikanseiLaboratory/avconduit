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

        Ok(Self {
            browsers,
            known: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(Vec::new()),
            started: AtomicBool::new(false),
            interface: config.interface,
        })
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
