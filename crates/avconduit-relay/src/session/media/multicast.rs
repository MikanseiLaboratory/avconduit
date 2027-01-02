//! UDP multicast announcement and socket setup (`transport.md` §3.9, §4.2).
//!
//! The source announces one stream of each kind in the multicast announcement
//! document on the control connection. The receiver joins only the streams it
//! wants. Media on a multicast group is not scrambled.

#![allow(dead_code)] // used by the sender/receiver integration in the next step

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::xml::Element;
use crate::wire::names;

/// One stream listed in a multicast announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MulticastStream {
    pub(crate) kind: String,
    pub(crate) address: SocketAddrV4,
    pub(crate) id: u32,
}

/// The three streams a source announces for one multicast session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MulticastOffer {
    pub(crate) proxy: SocketAddrV4,
    pub(crate) video: SocketAddrV4,
    pub(crate) audio: SocketAddrV4,
    pub(crate) proxy_id: u32,
    pub(crate) video_id: u32,
    pub(crate) audio_id: u32,
}

/// Fixed multicast ports for the proxy video, full video and audio streams.
pub(crate) const PROXY_PORT: u16 = 29_250;
pub(crate) const VIDEO_PORT: u16 = 29_251;
pub(crate) const AUDIO_PORT: u16 = 29_252;

static GROUP_COUNTER: AtomicU64 = AtomicU64::new(0x51ed_270b);

/// A fresh multicast group in 239.255.0.0/16 with both host octets non-zero.
pub(crate) fn random_group() -> Ipv4Addr {
    let value = GROUP_COUNTER.fetch_add(0x9e37_79b9, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    let mixed = value ^ now.rotate_left(21);
    let third = ((mixed >> 8) as u8).max(1);
    let fourth = (mixed as u8).max(1);
    Ipv4Addr::new(239, 255, third, fourth)
}

/// Builds the multicast announcement document for `offer`.
pub(crate) fn announcement(offer: &MulticastOffer) -> String {
    let stream = |kind: &str, address: SocketAddrV4, id: u32| {
        format!(
            "<{} {}=\"{}\" {}=\"{}\" {}=\"{}\"/>",
            names::STREAM,
            names::TYPE,
            kind,
            names::ADDRESS,
            address,
            names::ID,
            id
        )
    };

    format!(
        "<{}>{}{}{}</{}>",
        names::MULTICAST_ANNOUNCEMENT,
        stream(names::STREAM_TYPE_PROXY, offer.proxy, offer.proxy_id),
        stream(names::STREAM_TYPE_FULL, offer.video, offer.video_id),
        stream(names::STREAM_TYPE_AUDIO, offer.audio, offer.audio_id),
        names::MULTICAST_ANNOUNCEMENT
    )
}

/// Parses the `stream` children of a multicast announcement document.
///
/// The general XML reader keeps only the root element's attributes, so this scans
/// for each `<stream` start tag and reads that tag with the same reader.
pub(crate) fn parse_announcement(xml: &str) -> Vec<MulticastStream> {
    let mut streams = Vec::new();
    let mut rest = xml;

    while let Some(index) = rest.find("<stream") {
        rest = &rest[index..];
        if let Ok(element) = Element::parse(rest.as_bytes())
            && element.name() == names::STREAM
            && let (Some(kind), Some(address), Some(id)) = (
                element.attribute(names::TYPE),
                element
                    .attribute(names::ADDRESS)
                    .and_then(|value| value.parse::<SocketAddrV4>().ok()),
                element
                    .attribute(names::ID)
                    .and_then(|value| value.parse::<u32>().ok()),
            )
        {
            streams.push(MulticastStream {
                kind: kind.to_owned(),
                address,
                id,
            });
        }
        rest = &rest[1..];
    }

    streams
}

/// Binds a multicast receive socket for `stream` and joins its group.
pub(crate) fn join_stream(
    stream: &MulticastStream,
    interface: Option<Ipv4Addr>,
) -> std::io::Result<UdpSocket> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = socket.set_reuse_port(true);
    #[cfg(target_os = "linux")]
    let _ = socket.set_multicast_all_v4(false);

    let port = stream.address.port();
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    let _ = socket.set_recv_buffer_size(8 << 20);

    let group = *stream.address.ip();
    let interface = interface.unwrap_or(Ipv4Addr::UNSPECIFIED);
    socket.join_multicast_v4(&group, &interface)?;

    Ok(socket.into())
}

/// Binds a multicast send socket with TTL 1 and loopback enabled for local tests.
pub(crate) fn send_socket() -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_multicast_ttl_v4(1)?;
    let _ = socket.set_multicast_loop_v4(true);
    let _ = socket2::SockRef::from(&socket).set_send_buffer_size(8 << 20);
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> MulticastOffer {
        MulticastOffer {
            proxy: "239.255.1.2:29250".parse().expect("address"),
            video: "239.255.3.4:29251".parse().expect("address"),
            audio: "239.255.5.6:29252".parse().expect("address"),
            proxy_id: 10,
            video_id: 11,
            audio_id: 12,
        }
    }

    #[test]
    fn an_announcement_round_trips_through_the_parser() {
        let offer = offer();
        let xml = announcement(&offer);
        let streams = parse_announcement(&xml);

        assert_eq!(streams.len(), 3);
        assert_eq!(streams[0].kind, names::STREAM_TYPE_PROXY);
        assert_eq!(streams[0].address, offer.proxy);
        assert_eq!(streams[0].id, offer.proxy_id);
        assert_eq!(streams[1].kind, names::STREAM_TYPE_FULL);
        assert_eq!(streams[1].address, offer.video);
        assert_eq!(streams[2].kind, names::STREAM_TYPE_AUDIO);
        assert_eq!(streams[2].address, offer.audio);
    }

    #[test]
    fn malformed_stream_children_are_ignored() {
        let xml = format!(
            "<{}><{} {}=\"vmchq\" {}=\"nope\" {}=\"1\"/></{}>",
            names::MULTICAST_ANNOUNCEMENT,
            names::STREAM,
            names::TYPE,
            names::ADDRESS,
            names::ID,
            names::MULTICAST_ANNOUNCEMENT
        );

        assert!(parse_announcement(&xml).is_empty());
    }
}
