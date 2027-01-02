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

/// The source a routing source points its receivers at (`control.md` §3.7).
///
/// A routing source carries no media of its own: every receiver that connects is
/// told where the real source is and opens a new session there. The address is the
/// value of the routing message's `ip` attribute; the name is the `name` attribute
/// that describes the target to a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingTarget {
    /// The target's socket address, as a receiver will dial it.
    pub address: String,

    /// The target's display name, when the router knows it.
    pub name: Option<String>,
}

impl RoutingTarget {
    /// A target known by its socket address.
    #[must_use]
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            name: None,
        }
    }

    /// The same target, with the name to put in the routing message's `name`
    /// attribute.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());

        self
    }
}

/// Which relay media carriers a source may open or a receiver may offer.
///
/// The value is a set of bits: combine carriers with [`RelayCarriers::union`]. The
/// default is [`RelayCarriers::INLINE`], which keeps the original control-connection
/// media path. `QUIC` is honoured only by a build that has the relay `quic` feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayCarriers(u8);

impl RelayCarriers {
    /// Media written inline on the control connection.
    pub const INLINE: Self = Self(1 << 0);
    /// Media striped over two TCP connections per media type.
    pub const MULTI_TCP: Self = Self(1 << 1);
    /// Media over UDP unicast with 15 + 1 FEC.
    pub const UDP_UNICAST: Self = Self(1 << 2);
    /// Media over UDP multicast with FEC.
    pub const UDP_MULTICAST: Self = Self(1 << 3);
    /// Media over the QUIC link, when the relay `quic` feature is built.
    pub const QUIC: Self = Self(1 << 4);
    /// No carriers.
    pub const NONE: Self = Self(0);
    /// Every carrier this crate knows.
    pub const ALL: Self = Self(0x1f);

    /// The carriers in either set.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The carriers in both sets.
    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Whether every carrier in `other` is in this set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether this set names no carrier.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Default for RelayCarriers {
    fn default() -> Self {
        Self::INLINE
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
    /// Which relay media carriers this source may open.
    ///
    /// The default is [`RelayCarriers::INLINE`]. A receiver advertises what it is
    /// willing to accept in its enabled-streams element; the source chooses from
    /// the intersection and falls back to the inline carrier when a carrier cannot
    /// be opened.
    pub carriers: RelayCarriers,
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

    /// Makes this source a routing source that points at `RoutingTarget`.
    ///
    /// Such a source carries no media of its own (`control.md` §3.7): a receiver that
    /// connects is sent the routing message, stops the streams on that connection and
    /// opens a new session to the target. Its announcement carries the bare `routing`
    /// key (`discovery.md` §3.4), and its media kinds may therefore be empty.
    pub routing: Option<RoutingTarget>,

    /// Whether this source accepts remote input, advertising only the capability.
    ///
    /// Setting it makes the source write `ntk_kvm="true"` in its capability element
    /// and accept the keyboard and pointer events of `docs/protocol/kvm.md` §5 and §6,
    /// which the caller reads with `Sender::recv_event`. It sends no source-to-receiver
    /// remote-input element, because the real source observed in §1.2 sends none: the
    /// client's events are the value of the element on the control connection, which
    /// is what this implementation reads and writes. This library neither opens nor
    /// serves an input endpoint, so there is no address to configure. `false`, the
    /// default, sends exactly what the source sent before remote input existed: no
    /// capability attribute and no accepted event. A routing source carries no media
    /// and sends no capability element, so setting this together with
    /// [`SenderConfig::routing`] is refused rather than silently ignored.
    pub accepts_input: bool,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            transport: None,
            interface: None,
            carriers: RelayCarriers::default(),
            passphrase: None,
            queue_depth: 4,
            groups: alloc::vec![String::from("public")],
            routing: None,
            accepts_input: false,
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
    /// Which relay media carriers this receiver offers to a source.
    ///
    /// The default is [`RelayCarriers::INLINE`]. Offer other carriers here to have
    /// the receiver bind their media endpoints and advertise them in its
    /// enabled-streams element.
    pub carriers: RelayCarriers,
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

    /// Whether a routing message from the source is followed (`control.md` §3.7).
    ///
    /// The default is `true`: a receiver that connects to a router follows it to the
    /// source the router names. A caller that must keep the endpoint it chose can set
    /// this to `false`; the routing message is then reported and logged, and the
    /// session stays where it is. The documents say a receiver that does not follow
    /// routing keeps its own choice and that the behaviour must be documented.
    pub follow_routing: bool,

    /// The address of this receiver's own remote-input endpoint, when it has one.
    ///
    /// A source that accepts remote input names its endpoint in the
    /// source-to-receiver handshake element of `docs/protocol/kvm.md` §1.2; this
    /// receiver then answers with the receiver-to-source element naming this address.
    /// `None`, the default, sends no answer at all: the library never invents an
    /// address. Events are independent of this setting: `Receiver::send_kvm` writes
    /// them on the control connection whether or not an endpoint was configured.
    pub remote_input: Option<String>,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            kinds: Kinds::VIDEO | Kinds::AUDIO,
            interface: None,
            carriers: RelayCarriers::default(),
            preferred_format: None,
            audio_max_latency: Duration::from_millis(100),
            reconnect: ReconnectPolicy::default(),
            passphrase: None,
            follow_routing: true,
            remote_input: None,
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

    /// Makes this source a routing source pointing at `target`.
    #[must_use]
    pub fn with_routing(mut self, target: RoutingTarget) -> Self {
        self.routing = Some(target);
        self
    }

    /// Chooses whether this source accepts remote input.
    ///
    /// See [`SenderConfig::accepts_input`]: this advertises the capability and enables
    /// the acceptance of input events. No endpoint address is involved; the library
    /// neither opens nor serves one.
    #[must_use]
    pub fn with_input(mut self, accepts: bool) -> Self {
        self.accepts_input = accepts;
        self
    }

    /// Chooses which relay media carriers this source may open.
    #[must_use]
    pub fn with_carriers(mut self, carriers: RelayCarriers) -> Self {
        self.carriers = carriers;
        self
    }
}

impl ReceiverConfig {
    /// Chooses whether a routing message from the source is followed.
    #[must_use]
    pub fn with_follow_routing(mut self, follow: bool) -> Self {
        self.follow_routing = follow;
        self
    }

    /// Names this receiver's own remote-input endpoint.
    ///
    /// See [`ReceiverConfig::remote_input`]: the address is sent back to a source that
    /// names its own endpoint. Event delivery does not depend on it.
    #[must_use]
    pub fn with_remote_input(mut self, address: impl Into<String>) -> Self {
        self.remote_input = Some(address.into());
        self
    }

    /// Chooses which relay media carriers this receiver offers to a source.
    #[must_use]
    pub fn with_carriers(mut self, carriers: RelayCarriers) -> Self {
        self.carriers = carriers;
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

    #[test]
    fn a_receiver_follows_routing_by_default() {
        assert!(ReceiverConfig::default().follow_routing);
        assert!(
            !ReceiverConfig::default()
                .with_follow_routing(false)
                .follow_routing
        );
    }

    #[test]
    fn the_inline_carrier_is_the_default_and_carriers_compose() {
        let carriers = RelayCarriers::INLINE.union(RelayCarriers::MULTI_TCP);

        assert_eq!(RelayCarriers::default(), RelayCarriers::INLINE);
        assert!(carriers.contains(RelayCarriers::INLINE));
        assert!(carriers.contains(RelayCarriers::MULTI_TCP));
        assert!(!carriers.contains(RelayCarriers::UDP_UNICAST));
        assert_eq!(
            carriers.intersection(RelayCarriers::MULTI_TCP),
            RelayCarriers::MULTI_TCP
        );
        assert!(RelayCarriers::NONE.is_empty());
    }

    #[test]
    fn a_routing_target_carries_an_address_and_an_optional_name() {
        let target = RoutingTarget::new("192.0.2.1:5961");

        assert_eq!(target.address, "192.0.2.1:5961");
        assert_eq!(target.name, None);
        assert_eq!(
            target.with_name("STUDIO (Main)").name,
            Some(String::from("STUDIO (Main)"))
        );
        assert!(SenderConfig::default().routing.is_none());
    }
}
