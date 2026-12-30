//! The local-network video transport.
//!
//! The wire format is documented in `docs/protocol/`: [`wire`] holds the
//! container and picture headers, [`codec`] the intra picture decoder and
//! [`container`] joins them into a frame. [`session`] carries them over one TCP
//! connection: a receiver dials an `ip:port` target and a source listens on a local
//! port, with the opening sequences, framing and inline media of `control.md` and
//! `transport.md`. [`discovery`] makes a published source findable and keeps a
//! browser's resolved addresses; [`discovery::server`] is the central registry a
//! network without multicast can use instead, with its client next to it.
//!
//! The out-of-band media carriers and the link are not written yet; the gaps are
//! listed in [`session`].

#![warn(missing_docs)]

pub mod codec;
pub mod container;
pub mod discovery;
pub mod session;
pub mod wire;

use std::sync::Arc;
use std::time::Duration;

use avconduit_core::{
    AudioFrame, BackendFactory, ConduitError, EncodedAudio, EncodedFrame, Event, Kinds, MediaSink,
    MediaSource, Metadata, ReceiverConfig, SenderConfig, SourceBrowser, SourceId, Statistics,
    StreamQuality, TallyState, Transport, VideoFrame,
};

/// The local-network video transport.
#[derive(Clone, Copy, Debug, Default)]
pub struct Relay;

impl BackendFactory for Relay {
    fn kind(&self) -> Transport {
        Transport::Relay
    }

    fn browser(&self) -> Result<Arc<dyn SourceBrowser>, ConduitError> {
        Ok(Arc::new(discovery::Browser::default()))
    }

    fn create_sink(
        &self,
        name: &str,
        kinds: Kinds,
        config: &SenderConfig,
    ) -> Result<Arc<dyn MediaSink>, ConduitError> {
        if kinds.is_empty() && config.routing.is_none() {
            return Err(ConduitError::Invalid(
                "a source must carry video, audio or both, or route to one that does \
                 (control.md §3.2, §3.7)",
            ));
        }

        if config.routing.is_some() && config.accepts_input {
            // A router never sends a capability element: the routing message is the
            // whole of its business, so a capability it advertised would never reach
            // anyone.
            return Err(ConduitError::Config(
                "a routing source cannot accept remote input".to_owned(),
            ));
        }

        let interface = config.interface.unwrap_or(std::net::Ipv4Addr::UNSPECIFIED);
        let address = std::net::SocketAddr::new(std::net::IpAddr::V4(interface), 0);
        // UNVERIFIED: SenderConfig has no port and this layer does not announce, so
        // the source takes an ephemeral port and a caller reads `local_addr`.
        let sender = match &config.routing {
            Some(target) => session::Sender::bind_router_named(address, name, target.clone())?,
            None if config.accepts_input => {
                session::Sender::bind_named_accepting_input(address, name)?
            }
            None => session::Sender::bind_named(address, name)?,
        };

        // Announce only once the port is known: the record carries it, and a source
        // nobody can resolve is the same as no source.
        let announcement = match discovery::Announcement::publish_with_routing(
            name,
            sender.local_addr().port(),
            &config.groups,
            config.interface,
            config.routing.is_some(),
        ) {
            Ok(announcement) => Some(announcement),
            Err(error) => {
                log::warn!("source {name:?} is reachable by address only: {error}");

                None
            }
        };

        log::info!(
            "relay source {name:?} listening for receivers on {}",
            sender.local_addr()
        );

        Ok(Arc::new(Announced {
            sender,
            announcement,
        }))
    }

    fn open_source(
        &self,
        id: &SourceId,
        config: &ReceiverConfig,
    ) -> Result<Arc<dyn MediaSource>, ConduitError> {
        let target = match id.target() {
            Some(target) => target.to_owned(),
            None => {
                let locator = id
                    .locator()
                    .ok_or(ConduitError::Unsupported("a source with no address"))?;

                discovery::address_for(locator)
                    .ok_or(ConduitError::NotFound)?
                    .to_string()
            }
        };

        Ok(Arc::new(session::Receiver::connect_with(&target, config)?))
    }
}

/// A published source: the session plus the announcement that makes it findable.
struct Announced {
    sender: session::Sender,
    announcement: Option<discovery::Announcement>,
}

impl MediaSink for Announced {
    fn send_video(&self, frame: &VideoFrame) -> Result<(), ConduitError> {
        self.sender.send_video(frame)
    }

    fn send_encoded(&self, frame: &EncodedFrame) -> Result<(), ConduitError> {
        self.sender.send_encoded(frame)
    }

    fn send_encoded_audio(&self, unit: &EncodedAudio) -> Result<(), ConduitError> {
        self.sender.send_encoded_audio(unit)
    }

    fn send_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        self.sender.send_audio(frame)
    }

    fn send_lossless_audio(&self, frame: &AudioFrame) -> Result<(), ConduitError> {
        self.sender.send_lossless_audio(frame)
    }

    fn set_metadata(&self, metadata: &Metadata) -> Result<(), ConduitError> {
        self.sender.set_metadata(metadata)
    }

    fn statistics(&self) -> Statistics {
        self.sender.statistics()
    }

    fn port(&self) -> Option<u16> {
        self.sender.port()
    }

    fn stream_quality(&self) -> StreamQuality {
        self.sender.stream_quality()
    }

    fn tally_state(&self) -> TallyState {
        self.sender.tally_state()
    }

    fn recv_event(&self, timeout: Duration) -> Option<Event> {
        self.sender.recv_event(timeout)
    }

    fn dropped_input_events(&self) -> u64 {
        self.sender.dropped_input_events()
    }

    fn shutdown(&self) {
        self.sender.shutdown();

        // The announcement withdraws itself when the sink goes away, which is the
        // same moment receivers should stop seeing it.
        let _ = &self.announcement;
    }
}
