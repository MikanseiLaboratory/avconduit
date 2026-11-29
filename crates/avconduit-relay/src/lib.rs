//! The local-network video transport.
//!
//! The wire format is documented in `docs/protocol/`: [`wire`] holds the
//! container and picture headers, [`codec`] the intra picture decoder and
//! [`container`] joins them into a frame. [`session`] carries them over one TCP
//! connection: a receiver dials an `ip:port` target and a source listens on a local
//! port, with the opening sequences, framing and inline media of `control.md` and
//! `transport.md`.
//!
//! Discovery, the out-of-band media carriers and the link are not written yet; the
//! gaps are listed in [`session`].

#![warn(missing_docs)]

pub mod codec;
pub mod container;
pub mod session;
pub mod wire;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use avconduit_core::{
    BackendFactory, BackendSource, ConduitError, Kinds, MediaSink, MediaSource, ReceiverConfig,
    SenderConfig, SourceBrowser, SourceEvent, SourceId, Transport,
};

/// The local-network video transport.
#[derive(Clone, Copy, Debug, Default)]
pub struct Relay;

impl BackendFactory for Relay {
    fn kind(&self) -> Transport {
        Transport::Relay
    }

    fn browser(&self) -> Result<Arc<dyn SourceBrowser>, ConduitError> {
        Ok(Arc::new(Browser::default()))
    }

    fn create_sink(
        &self,
        name: &str,
        kinds: Kinds,
        config: &SenderConfig,
    ) -> Result<Arc<dyn MediaSink>, ConduitError> {
        if !kinds.contains(Kinds::VIDEO) {
            return Err(ConduitError::Unsupported("sources without video"));
        }

        let interface = config.interface.unwrap_or(std::net::Ipv4Addr::UNSPECIFIED);
        // UNVERIFIED: SenderConfig has no port and this layer does not announce, so
        // the source takes an ephemeral port and a caller reads `local_addr`.
        let sender = session::Sender::bind_named(
            std::net::SocketAddr::new(std::net::IpAddr::V4(interface), 0),
            name,
        )?;

        log::info!(
            "relay source {name:?} listening for one receiver on {}",
            sender.local_addr()
        );

        Ok(Arc::new(sender))
    }

    fn open_source(
        &self,
        id: &SourceId,
        config: &ReceiverConfig,
    ) -> Result<Arc<dyn MediaSource>, ConduitError> {
        let target = id
            .target()
            .ok_or(ConduitError::Unsupported("sources found by discovery"))?;

        Ok(Arc::new(session::Receiver::connect_with(target, config)?))
    }
}

#[derive(Default)]
struct Browser {
    started: AtomicBool,
}

impl SourceBrowser for Browser {
    fn kind(&self) -> Transport {
        Transport::Relay
    }

    fn start(&self, _interface: Option<std::net::Ipv4Addr>) -> Result<(), ConduitError> {
        self.started.store(true, Ordering::Relaxed);

        Ok(())
    }

    fn refresh(&self) -> Result<(), ConduitError> {
        Ok(())
    }

    fn sources(&self) -> Vec<BackendSource> {
        Vec::new()
    }

    fn poll(&self) -> Vec<SourceEvent> {
        Vec::new()
    }

    fn stop(&self) {
        self.started.store(false, Ordering::Relaxed);
    }
}
