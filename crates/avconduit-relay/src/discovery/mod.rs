//! Finding sources, and letting them be found.
//!
//! One responder serves the whole process: the browser reads from it, and every
//! published source announces through it. The addresses learned here are kept in a
//! process-wide table keyed by the locator the facade sees, which is how a receiver
//! opened on a discovered source ends up with a socket without the caller ever
//! holding an address.
//!
//! [`server`] is the central registry of `discovery.md` §3.8 to §3.11, for networks
//! where multicast is unavailable or unwanted. [`client`] is its other side: a source
//! registers with [`Registration`] and withdraws itself by dropping it, while a
//! browser asks for the current list with [`client::query`] or keeps a live view
//! through [`ServerBrowser`]. The monitoring roles of §3.13 and §3.14 are next to
//! them: [`Advertisement`] keeps a device and its status visible, and [`Monitor`]
//! lists the devices out there and watches one of them.
//!
//! See `docs/protocol/discovery.md`: the service type of §2 and the TXT keys of §3.4.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use avconduit_core::{
    BackendSource, Capabilities, ConduitError, Kinds, SourceBrowser, SourceEvent, Transport,
};
use avconduit_net::Queue;
use avconduit_net::mdns::{DiscoveryEvent as MdnsEvent, Mdns, ServiceSpec};

use crate::wire::names::{GROUP_PUBLIC, TXT_GROUPS, TXT_ROUTING};

pub mod client;
pub mod server;

mod clock;
mod device;
mod entropy;
mod message;

#[cfg(test)]
mod tests;

pub use client::{Advertisement, Monitor, MonitorEvent, Registration, ServerBrowser};
pub use device::{Device, DeviceInfo, DeviceKind};
pub use message::SourceEntry;
pub use server::Server;

// The service type belongs to the wire definition; re-exported so that
// `discovery::SERVICE_TYPE` stays the path a caller uses.
pub use crate::wire::names::SERVICE_TYPE;

/// How long the responder is kept alive.
fn daemon() -> Result<Arc<Mdns>, ConduitError> {
    static DAEMON: OnceLock<Mutex<Option<Arc<Mdns>>>> = OnceLock::new();

    let slot = DAEMON.get_or_init(|| Mutex::new(None));
    let mut guard = lock(slot);

    if let Some(daemon) = guard.as_ref() {
        return Ok(Arc::clone(daemon));
    }

    let daemon = Arc::new(Mdns::new()?);
    *guard = Some(Arc::clone(&daemon));

    Ok(daemon)
}

/// Resolved addresses, keyed by the locator the facade stores in a source.
fn registry() -> &'static Mutex<HashMap<u64, SocketAddr>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u64, SocketAddr>>> = OnceLock::new();

    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The socket a discovered source answers on, if it is known right now.
pub(crate) fn address_for(locator: u64) -> Option<SocketAddr> {
    lock(registry()).get(&locator).copied()
}

/// A stable handle for a service name.
///
/// FNV-1a: the same name has to hash the same way across processes, and this is
/// one multiply per byte with no dependency.
fn locator_of(fullname: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;

    for byte in fullname.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    hash
}

/// The group names a TXT record advertises (`discovery.md` §3.4).
///
/// The key's absence is the single group `public`; an empty value is no group at
/// all. A name keeps the whitespace it arrived with, because the protocol trims it
/// for comparison rather than for publication; a name that is only whitespace can
/// never match and is dropped.
fn groups_from_txt(value: Option<&str>) -> Vec<String> {
    match value {
        None => vec![GROUP_PUBLIC.to_owned()],
        Some(value) => value
            .split(',')
            .filter(|group| !group.trim().is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

/// The browser half of discovery.
#[derive(Default)]
pub struct Browser {
    started: AtomicBool,
    queue: Mutex<Option<Arc<Queue<MdnsEvent>>>>,
    known: Mutex<HashMap<u64, BackendSource>>,
    pending: Mutex<Vec<SourceEvent>>,
}

impl Browser {
    fn drain(&self) {
        let Some(queue) = lock(&self.queue).clone() else {
            return;
        };

        while let Some(event) = queue.try_pop() {
            match event {
                MdnsEvent::Resolved(service) => {
                    let Some(address) = service.addresses.first().copied() else {
                        continue;
                    };

                    let locator = locator_of(&service.fullname);
                    let target = SocketAddr::new(address, service.port);

                    lock(registry()).insert(locator, target);

                    // `discovery.md` §3.4: the same TXT record that carries the
                    // groups also carries every other attribute the source chose
                    // to advertise. Keep them all, exactly as they arrived.
                    let source = BackendSource::new(
                        locator,
                        service.instance.clone(),
                        Kinds::VIDEO | Kinds::AUDIO,
                        Capabilities::default(),
                    )
                    .with_groups(groups_from_txt(service.txt_value(TXT_GROUPS)))
                    // `discovery.md` §3.4: the bare `routing` key is the source's
                    // declaration that it forwards receivers instead of carrying
                    // media. It stays in the raw attributes too.
                    .with_routing(service.txt_value(TXT_ROUTING).is_some())
                    .with_attributes(service.txt);

                    let added = lock(&self.known).insert(locator, source.clone()).is_none();

                    if added {
                        lock(&self.pending).push(SourceEvent::Added(source));
                    }
                }
                MdnsEvent::Removed(fullname) => {
                    let locator = locator_of(&fullname);

                    lock(registry()).remove(&locator);

                    if lock(&self.known).remove(&locator).is_some() {
                        lock(&self.pending).push(SourceEvent::Removed(locator));
                    }
                }
            }
        }
    }
}

impl SourceBrowser for Browser {
    fn kind(&self) -> Transport {
        Transport::Relay
    }

    fn start(&self, interface: Option<Ipv4Addr>) -> Result<(), ConduitError> {
        if self.started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }

        if let Err(error) = self.begin() {
            self.started.store(false, Ordering::Relaxed);
            log::warn!("cannot start the browser: {error}");

            return Err(error);
        }

        if let Some(interface) = interface {
            // The wrapper browses on every interface it can; the setting is recorded
            // so that a later session can pin its announcements to the same link.
            log::debug!("browsing; announcements will prefer {interface}");
        }

        Ok(())
    }

    fn refresh(&self) -> Result<(), ConduitError> {
        if !self.started.load(Ordering::Relaxed) {
            self.start(None)?;
        }

        self.drain();

        Ok(())
    }

    fn sources(&self) -> Vec<BackendSource> {
        lock(&self.known).values().cloned().collect()
    }

    fn poll(&self) -> Vec<SourceEvent> {
        self.drain();

        std::mem::take(&mut *lock(&self.pending))
    }

    fn stop(&self) {
        self.started.store(false, Ordering::Relaxed);
        lock(&self.queue).take();
        lock(&self.known).clear();
    }
}

impl Browser {
    fn begin(&self) -> Result<(), ConduitError> {
        let daemon = daemon()?;
        let queue = daemon.browse(SERVICE_TYPE)?;
        *lock(&self.queue) = Some(queue);

        Ok(())
    }
}

/// A source that withdraws itself from the network when it goes away.
pub struct Announcement {
    daemon: Arc<Mdns>,
    fullname: String,
}

impl Announcement {
    /// Publishes a source and returns the handle that keeps it published.
    ///
    /// # Errors
    ///
    /// Returns the discovery error when the responder cannot be started or the
    /// service cannot be registered.
    pub fn publish(
        name: &str,
        port: u16,
        groups: &[String],
        interface: Option<Ipv4Addr>,
    ) -> Result<Self, ConduitError> {
        Self::publish_with_routing(name, port, groups, interface, false)
    }

    /// Publishes a source, adding the bare `routing` key when it forwards receivers
    /// instead of carrying media (`discovery.md` §3.4).
    ///
    /// # Errors
    ///
    /// The same errors as [`Announcement::publish`].
    pub fn publish_with_routing(
        name: &str,
        port: u16,
        groups: &[String],
        interface: Option<Ipv4Addr>,
        routing: bool,
    ) -> Result<Self, ConduitError> {
        let daemon = daemon()?;
        let mut txt = group_txt(groups);

        txt.extend(routing_txt(routing));

        let spec = ServiceSpec {
            service_type: SERVICE_TYPE.to_owned(),
            // A source is listed as `HOST (name)` (`discovery.md` §2).
            instance: format!("{} ({name})", host_name()),
            port,
            // `discovery.md` §3.4: the group a receiver must share, the listing
            // service this process does not run, and the routing marker.
            txt,
            addresses: local_addresses(interface),
        };

        let fullname = daemon.announce(&spec)?;
        log::info!("announced {fullname} on port {port}");

        Ok(Self { daemon, fullname })
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        if let Err(error) = self.daemon.withdraw(&self.fullname) {
            log::warn!("cannot withdraw {}: {error}", self.fullname);
        }
    }
}

/// This machine's name, as other machines will see it in a source listing.
fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".to_owned())
}

/// The addresses to publish.
///
/// The protocol wants the announcement to carry the address of the link it went out
/// on (`discovery.md` §3.3). Publishing every usable address is the simple, safe
/// reading: whichever link a peer hears us on, one of the published addresses is
/// reachable from it.
fn local_addresses(interface: Option<Ipv4Addr>) -> Vec<IpAddr> {
    if let Some(interface) = interface {
        return vec![IpAddr::V4(interface)];
    }

    let mut addresses = Vec::new();

    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for entry in interfaces {
            match entry.ip() {
                IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
                    addresses.push(IpAddr::V4(ip));
                }
                _ => {}
            }
        }
    }

    addresses.sort();
    addresses.dedup();

    if addresses.is_empty() {
        log::warn!("no usable local address found; the announcement may not be reachable");
    }

    addresses
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
/// The TXT pair that advertises a source's groups (`discovery.md` §3.4).
///
/// A source with no groups advertises the key with an empty value, which a browser
/// reads as "in none" — not as the absent key, which means the public group.
fn group_txt(groups: &[String]) -> Vec<(String, String)> {
    let joined = groups
        .iter()
        .map(|group| group.trim())
        .filter(|group| !group.is_empty())
        .collect::<Vec<_>>()
        .join(",");

    vec![(TXT_GROUPS.to_owned(), joined)]
}

/// The TXT pair that marks a source as a routing source (`discovery.md` §3.4).
///
/// The key is bare: no `=`, no value. Its presence is the whole declaration, and a
/// browser turns it into [`BackendSource::routing`] while keeping the raw pair in the
/// attributes as well.
fn routing_txt(routing: bool) -> Vec<(String, String)> {
    if routing {
        vec![(TXT_ROUTING.to_owned(), String::new())]
    } else {
        Vec::new()
    }
}
