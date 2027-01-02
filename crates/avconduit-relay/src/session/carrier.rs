//! The media carriers a receiver offers and the order a source tries them in.
//!
//! The attributes of the enabled-streams element are the receiver's offer. A source picks
//! from the intersection of that offer and its own configured
//! [`avconduit_core::RelayCarriers`] in the order `transport.md` §2.2 gives, with
//! multicast preferred when both sides allow it. Inline is always the final
//! fallback: a receiver that offers a carrier accepts inline as well.

use avconduit_core::RelayCarriers;

use super::xml::Element;
use crate::wire::names;

/// What a receiver offers in its enabled-streams element.
///
/// A carrier is `None` when its required port or identifier is missing, zero or
/// out of range. Unknown attributes are ignored, matching `parse_wants` in the
/// reference implementation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TransportOffer {
    /// `(UDP port, video stream id, audio stream id)`.
    pub quic: Option<(u16, u32, u32)>,
    /// `((video port, video id), (audio port, audio id))`.
    pub udp: Option<((u16, u32), (u16, u32))>,
    /// `(video port, audio port)`.
    pub tcp: Option<(u16, u16)>,
    /// Whether the receiver asked for multicast media.
    pub multicast: bool,
}

impl TransportOffer {
    /// Reads the offer from one enabled-streams element.
    pub(crate) fn parse(element: &Element) -> Self {
        let port = |name: &str| {
            element
                .attribute(name)
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port != 0)
        };
        let id = |name: &str| {
            element
                .attribute(name)
                .and_then(|value| value.parse::<u32>().ok())
        };

        let quic = match (
            port(names::VIDEO_QUIC_PORT),
            id(names::VIDEO_QUIC_ID),
            id(names::AUDIO_QUIC_ID),
        ) {
            (Some(port), Some(video), Some(audio)) => Some((port, video, audio)),
            _ => None,
        };

        let udp = match (
            port(names::VIDEO_UNICAST_PORT),
            id(names::VIDEO_UNICAST_ID),
            port(names::AUDIO_UNICAST_PORT),
            id(names::AUDIO_UNICAST_ID),
        ) {
            (Some(video_port), Some(video_id), Some(audio_port), Some(audio_id)) => {
                Some(((video_port, video_id), (audio_port, audio_id)))
            }
            _ => None,
        };

        let tcp = match (port(names::VIDEO_TCP_PORT), port(names::AUDIO_TCP_PORT)) {
            (Some(video), Some(audio)) => Some((video, audio)),
            _ => None,
        };

        let multicast = element.flag(names::VIDEO_MULTICAST).unwrap_or(false)
            || element.flag(names::AUDIO_MULTICAST).unwrap_or(false);

        Self {
            quic,
            udp,
            tcp,
            multicast,
        }
    }

    /// Whether the offer names no out-of-band carrier.
    pub(crate) fn is_inline_only(&self) -> bool {
        self.quic.is_none() && self.udp.is_none() && self.tcp.is_none() && !self.multicast
    }
}

/// One media carrier in the order a source may try it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Carrier {
    /// Media written inline on the control connection.
    Inline,
    /// Two TCP connections per media type.
    MultiTcp,
    /// UDP unicast with 15 + 1 FEC.
    UdpUnicast,
    /// UDP multicast with FEC.
    Multicast,
    /// The QUIC link.
    Quic,
}

impl Carrier {
    /// The name used in logs and test messages.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::MultiTcp => "multi-TCP",
            Self::UdpUnicast => "UDP unicast",
            Self::Multicast => "multicast",
            Self::Quic => "QUIC",
        }
    }
}

/// The carriers to try, in order, for one offer and one source's configuration.
///
/// Multicast is preferred when both sides allow it, then QUIC, multi-TCP (only
/// when both TCP and UDP were offered), UDP unicast, and finally inline. A
/// carrier that cannot be opened is skipped by the caller; inline is always
/// appended as the last resort.
pub(crate) fn carrier_order(offer: &TransportOffer, allowed: RelayCarriers) -> Vec<Carrier> {
    let mut order = Vec::new();

    if offer.multicast && allowed.contains(RelayCarriers::UDP_MULTICAST) {
        order.push(Carrier::Multicast);
    }
    if offer.quic.is_some() && allowed.contains(RelayCarriers::QUIC) {
        order.push(Carrier::Quic);
    }
    // The reference sender also requires a UDP offer before trying multi-TCP.
    // avconduit accepts a TCP offer on its own so a receiver that only enables
    // MULTI_TCP can use it; a real peer that offers both still gets the same
    // order.
    if offer.tcp.is_some() && allowed.contains(RelayCarriers::MULTI_TCP) {
        order.push(Carrier::MultiTcp);
    }
    if offer.udp.is_some() && allowed.contains(RelayCarriers::UDP_UNICAST) {
        order.push(Carrier::UdpUnicast);
    }

    if !order.contains(&Carrier::Inline) {
        order.push(Carrier::Inline);
    }

    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(attributes: &str) -> TransportOffer {
        let document = format!("<{} {attributes}/>", names::ENABLED_STREAMS);
        TransportOffer::parse(&Element::parse(document.as_bytes()).expect("well-formed element"))
    }

    #[test]
    fn no_transport_attributes_is_inline_only() {
        let parsed = offer(r#"video="true" audio="true" text="true""#);

        assert!(parsed.is_inline_only());
        assert_eq!(
            carrier_order(&parsed, RelayCarriers::ALL),
            vec![Carrier::Inline]
        );
    }

    #[test]
    fn the_selection_order_matches_the_documented_priority() {
        let parsed = offer(
            r#"video="true" audio="true"
                video_quic_port_v1="5990" video_quic_id_v1="7" audio_quic_id_v1="8"
                video_tcp_port_v1="6000" audio_tcp_port_v1="6001"
                video_unicast_port_v2="6100" video_unicast_id_v2="9"
                audio_unicast_port_v2="6101" audio_unicast_id_v2="10"
                video_multicast_v2="true""#,
        );

        assert_eq!(
            carrier_order(&parsed, RelayCarriers::ALL),
            vec![
                Carrier::Multicast,
                Carrier::Quic,
                Carrier::MultiTcp,
                Carrier::UdpUnicast,
                Carrier::Inline,
            ]
        );
    }

    #[test]
    fn multi_tcp_needs_a_tcp_offer() {
        let tcp_only = offer(r#"video_tcp_port_v1="6000" audio_tcp_port_v1="6001""#);

        assert_eq!(tcp_only.tcp, Some((6000, 6001)));
        assert_eq!(tcp_only.udp, None);
        assert_eq!(
            carrier_order(&tcp_only, RelayCarriers::ALL),
            vec![Carrier::MultiTcp, Carrier::Inline]
        );

        let tcp_and_udp = offer(
            r#"video_tcp_port_v1="6000" audio_tcp_port_v1="6001"
                video_unicast_port_v2="6100" video_unicast_id_v2="9"
                audio_unicast_port_v2="6101" audio_unicast_id_v2="10""#,
        );

        assert_eq!(
            carrier_order(&tcp_and_udp, RelayCarriers::ALL),
            vec![Carrier::MultiTcp, Carrier::UdpUnicast, Carrier::Inline]
        );
    }

    #[test]
    fn zero_ports_missing_ids_and_bad_numbers_are_not_offered() {
        let parsed = offer(
            r#"video_tcp_port_v1="0" audio_tcp_port_v1="6001"
                video_unicast_port_v2="6100" video_unicast_id_v2="nope"
                audio_unicast_port_v2="6101" audio_unicast_id_v2="10"
                video_quic_port_v1="70000" video_quic_id_v1="7" audio_quic_id_v1="8""#,
        );

        assert_eq!(parsed.tcp, None);
        assert_eq!(parsed.udp, None);
        assert_eq!(parsed.quic, None);
        assert!(parsed.is_inline_only());
    }

    #[test]
    fn the_sources_configuration_narrows_the_offer() {
        let parsed = offer(
            r#"video_tcp_port_v1="6000" audio_tcp_port_v1="6001"
                video_unicast_port_v2="6100" video_unicast_id_v2="9"
                audio_unicast_port_v2="6101" audio_unicast_id_v2="10""#,
        );

        let allowed = RelayCarriers::UDP_UNICAST.union(RelayCarriers::INLINE);
        assert_eq!(
            carrier_order(&parsed, allowed),
            vec![Carrier::UdpUnicast, Carrier::Inline]
        );

        assert_eq!(
            carrier_order(&parsed, RelayCarriers::INLINE),
            vec![Carrier::Inline]
        );
    }
}
