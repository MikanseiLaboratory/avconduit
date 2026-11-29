//! Local-network service discovery.
//!
//! A thin wrapper over the mDNS/DNS-SD library. The wrapper keeps the discovery
//! crate out of the transports' dependency lists and gives the rest of the stack
//! a neutral event vocabulary.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

use avconduit_core::ConduitError;
use mdns_sd::{ResolvedService as MdnsResolved, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::queue::Queue;

/// A service to announce on the local network.
#[derive(Clone, Debug)]
pub struct ServiceSpec {
    /// The service type, for example `_example._tcp.local.`.
    pub service_type: String,
    /// The instance name; this is what a person sees in a list.
    pub instance: String,
    /// The port the service listens on.
    pub port: u16,
    /// Key/value pairs carried in the TXT record.
    pub txt: Vec<(String, String)>,
    /// The addresses to publish.
    pub addresses: Vec<IpAddr>,
}

/// A service found on the local network.
#[derive(Clone, Debug)]
pub struct ResolvedService {
    /// The full service name, used to withdraw or re-resolve it.
    pub fullname: String,
    /// The instance name.
    pub instance: String,
    /// The host that owns the service.
    pub host: String,
    /// The addresses the service can be reached on.
    pub addresses: Vec<IpAddr>,
    /// The port.
    pub port: u16,
    /// The TXT record.
    pub txt: Vec<(String, String)>,
}

impl ResolvedService {
    /// Looks up one TXT value.
    pub fn txt_value(&self, key: &str) -> Option<&str> {
        self.txt
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    }
}

/// A change on the local network.
#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    /// A service was resolved to an address and a port.
    Resolved(ResolvedService),
    /// A service went away; the payload is its full name.
    Removed(String),
}

/// The discovery daemon.
///
/// One per process is plenty; the underlying library runs its own threads.
pub struct Mdns {
    daemon: ServiceDaemon,
}

impl Mdns {
    /// Starts the daemon.
    pub fn new() -> Result<Self, ConduitError> {
        let daemon = ServiceDaemon::new().map_err(transport_error)?;

        Ok(Self { daemon })
    }

    /// Announces a service.
    ///
    /// Returns the full service name, which is what [`Mdns::withdraw`] and the
    /// browser both key on.
    pub fn announce(&self, spec: &ServiceSpec) -> Result<String, ConduitError> {
        let host = format!("{}.local.", local_hostname());
        let text: HashMap<String, String> = spec.txt.iter().cloned().collect();
        let addresses = spec
            .addresses
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");

        let info = ServiceInfo::new(
            &spec.service_type,
            &spec.instance,
            &host,
            addresses.as_str(),
            spec.port,
            text,
        )
        .map_err(transport_error)?;

        let fullname = info.get_fullname().to_owned();

        self.daemon.register(info).map_err(transport_error)?;

        Ok(fullname)
    }

    /// Withdraws a service that was announced.
    pub fn withdraw(&self, fullname: &str) -> Result<(), ConduitError> {
        self.daemon
            .unregister(fullname)
            .map(|_| ())
            .map_err(transport_error)
    }

    /// Watches a service type.
    ///
    /// Events land in the returned queue, which drops the oldest if the consumer
    /// falls behind. The watching thread ends when the daemon is dropped.
    pub fn browse(&self, service_type: &str) -> Result<Arc<Queue<DiscoveryEvent>>, ConduitError> {
        let receiver = self.daemon.browse(service_type).map_err(transport_error)?;
        let queue = Arc::new(Queue::new(256));
        let sink = Arc::clone(&queue);

        std::thread::Builder::new()
            .name("avconduit-discovery".to_owned())
            .spawn(move || {
                while let Ok(event) = receiver.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(info) => {
                            sink.push(DiscoveryEvent::Resolved(convert(*info)));
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            sink.push(DiscoveryEvent::Removed(fullname));
                        }
                        _ => {}
                    }
                }
            })
            .map_err(ConduitError::Io)?;

        Ok(queue)
    }

    /// The daemon's own name for the host, once it is running.
    pub fn shutdown(self) {
        let _ = self.daemon.shutdown();
    }
}

fn convert(info: MdnsResolved) -> ResolvedService {
    let fullname = info.get_fullname().to_owned();

    let txt = info
        .get_properties()
        .iter()
        .map(|property| (property.key().to_owned(), property.val_str().to_owned()))
        .collect();

    let mut addresses: Vec<IpAddr> = info
        .get_addresses_v4()
        .into_iter()
        .map(IpAddr::V4)
        .collect();
    addresses.sort();

    ResolvedService {
        instance: mdns_sd::instance_name_unescaped(&fullname),
        fullname,
        host: info.get_hostname().to_owned(),
        addresses,
        port: info.get_port(),
        txt,
    }
}

fn transport_error(error: impl std::fmt::Display) -> ConduitError {
    ConduitError::Transport(format!("discovery: {error}"))
}

/// A host name that other machines can resolve back to this one.
fn local_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".to_owned())
        .to_lowercase()
}
