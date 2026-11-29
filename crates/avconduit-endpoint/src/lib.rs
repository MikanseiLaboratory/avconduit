//! The audio-network transport.
//!
//! The wire format and the clock synchronisation land in M4. Until then every
//! entry point reports [`ConduitError::Unsupported`].

#![warn(missing_docs)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use avconduit_core::{
    BackendFactory, BackendSource, ConduitError, Kinds, MediaSink, MediaSource, ReceiverConfig,
    SenderConfig, SourceBrowser, SourceEvent, SourceId, Transport,
};

/// The audio-network transport.
#[derive(Clone, Copy, Debug, Default)]
pub struct Endpoint;

impl BackendFactory for Endpoint {
    fn kind(&self) -> Transport {
        Transport::Endpoint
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
        Transport::Endpoint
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
