//! The local-network video transport.
//!
//! The wire format is documented in `docs/protocol/`: [`wire`] holds the
//! container and picture headers, [`codec`] the intra picture decoder and
//! [`container`] joins them into a frame.
//!
//! The session, discovery and socket layers land next. Until they do, the
//! transport entry points report [`ConduitError::Unsupported`], which lets callers
//! be written against the real interface today.

#![warn(missing_docs)]

pub mod codec;
pub mod container;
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
        _name: &str,
        _kinds: Kinds,
        _config: &SenderConfig,
    ) -> Result<Arc<dyn MediaSink>, ConduitError> {
        Err(ConduitError::Unsupported("sending over this transport"))
    }

    fn open_source(
        &self,
        _id: &SourceId,
        _config: &ReceiverConfig,
    ) -> Result<Arc<dyn MediaSource>, ConduitError> {
        Err(ConduitError::Unsupported("receiving over this transport"))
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
