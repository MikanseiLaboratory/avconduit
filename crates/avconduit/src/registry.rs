//! The transports this build knows about.

use std::sync::Arc;

use avconduit_core::{BackendFactory, ConduitError, Transport};

/// Every transport compiled in, in preference order.
///
/// The pushes are behind features, so the shape of the list depends on how the
/// crate was built; building it in one expression would read worse than this.
#[allow(clippy::vec_init_then_push)]
pub(crate) fn factories() -> Vec<Arc<dyn BackendFactory>> {
    #[allow(unused_mut)]
    let mut factories: Vec<Arc<dyn BackendFactory>> = Vec::new();

    #[cfg(feature = "relay")]
    factories.push(Arc::new(avconduit_relay::Relay));

    #[cfg(feature = "endpoint")]
    factories.push(Arc::new(avconduit_endpoint::Endpoint));

    factories
}

/// The factory for one transport.
pub(crate) fn factory(transport: Transport) -> Result<Arc<dyn BackendFactory>, ConduitError> {
    factories()
        .into_iter()
        .find(|factory| factory.kind() == transport)
        .ok_or(ConduitError::BackendUnavailable(transport.label()))
}

/// The transports compiled in.
pub(crate) fn available() -> Vec<Transport> {
    factories().iter().map(|factory| factory.kind()).collect()
}
