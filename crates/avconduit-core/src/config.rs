//! Configuration for discovery, sending and receiving.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::time::Duration;

use crate::backend::Transport;
use crate::frame::PixelFormat;
use crate::kinds::Kinds;

/// How discovery behaves.
#[derive(Clone, Debug)]
pub struct DiscoveryConfig {
    /// Whether to look for sources on the local-network transport.
    pub relay: bool,
    /// Whether to look for sources on the audio-network transport.
    pub endpoint: bool,
    /// How often a background refresh runs.
    pub interval: Duration,
    /// The local IPv4 address to discover on.
    ///
    /// `None` lets the system choose, which is unreliable on a machine with
    /// several interfaces — a virtual adapter, a VPN or a container bridge can
    /// win the choice and then no peer is reachable. Set this whenever the host
    /// has more than one network.
    pub interface: Option<Ipv4Addr>,
    /// The groups to list sources from (`discovery.md` §3.4).
    ///
    /// Empty lists every source, which is the default. Otherwise a source is listed
    /// when it advertises at least one of these groups; names are compared with
    /// leading and trailing whitespace removed and ASCII case folded. A source that
    /// advertises no group matches nothing, even for an empty name. The same
    /// configuration drives both the multicast browser and a browse through a
    /// discovery server.
    pub groups: Vec<String>,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            relay: true,
            endpoint: true,
            interval: Duration::from_secs(1),
            interface: None,
            groups: Vec::new(),
        }
    }
}

/// How a sender behaves.
#[derive(Clone, Debug)]
pub struct SenderConfig {
    /// Which transport to publish on. Defaults to the local-network video
    /// transport.
    pub transport: Option<Transport>,
    /// The local IPv4 address to announce and carry media on.
    ///
    /// See [`DiscoveryConfig::interface`]; the same warning applies.
    pub interface: Option<Ipv4Addr>,
    /// Protects the session when the transport supports it.
    pub passphrase: Option<Arc<str>>,
    /// How many frames may wait for the network before sends fail with
    /// [`crate::ConduitError::Backpressure`].
    pub queue_depth: usize,

    /// The groups this source publishes into.
    ///
    /// A browser that asks for one of these finds the source; one that asks for a group
    /// the source is not in does not. Empty means the source belongs to no group, which
    /// is not the same as the default.
    pub groups: Vec<String>,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            transport: None,
            interface: None,
            passphrase: None,
            queue_depth: 4,
            groups: alloc::vec![String::from("public")],
        }
    }
}

/// What a receiver should do when the session drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectPolicy {
    /// Give up when the session ends.
    None,
    /// Retry with exponential backoff between the two bounds.
    Always {
        /// The first delay.
        min: Duration,
        /// The longest delay.
        max: Duration,
    },
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::Always {
            min: Duration::from_millis(200),
            max: Duration::from_secs(5),
        }
    }
}

/// How a receiver behaves.
#[derive(Clone, Debug)]
pub struct ReceiverConfig {
    /// Which media to accept.
    pub kinds: Kinds,
    /// The local IPv4 address to discover and receive on.
    ///
    /// See [`DiscoveryConfig::interface`]; the same warning applies.
    pub interface: Option<Ipv4Addr>,
    /// Requests a pixel layout. When set, the transport converts; when unset,
    /// frames arrive in whatever layout the transport decodes natively.
    pub preferred_format: Option<PixelFormat>,
    /// The largest amount of audio that may be queued before old blocks are
    /// dropped.
    pub audio_max_latency: Duration,
    /// What to do when the session drops.
    pub reconnect: ReconnectPolicy,
    /// Opens a protected session when the transport supports it.
    pub passphrase: Option<Arc<str>>,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            kinds: Kinds::VIDEO | Kinds::AUDIO,
            interface: None,
            preferred_format: None,
            audio_max_latency: Duration::from_millis(100),
            reconnect: ReconnectPolicy::default(),
            passphrase: None,
        }
    }
}

impl SenderConfig {
    /// Publishes the source into these groups instead of the public one.
    #[must_use]
    pub fn with_groups<I, S>(mut self, groups: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.groups = groups.into_iter().map(Into::into).collect();
        self
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_defaults_accept_both_media() {
        let config = ReceiverConfig::default();

        assert!(config.kinds.contains(Kinds::VIDEO));
        assert!(config.kinds.contains(Kinds::AUDIO));
        assert!(!config.kinds.contains(Kinds::METADATA));
    }

    #[test]
    fn audio_budget_is_a_useful_default() {
        assert_eq!(
            ReceiverConfig::default().audio_max_latency,
            Duration::from_millis(100)
        );
    }
}
