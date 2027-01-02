//! Out-of-band media carrier framing.
//!
//! Each carrier turns the same media message (fixed header, extension header and
//! payload) into its own envelopes and reassembles it on the other side. The
//! session layer selects a carrier; this module owns the framing details.

use avconduit_core::ConduitError;

use crate::session::frame::{Frame, Limits, decode_message};

pub(crate) mod multi_tcp;
pub(crate) mod multicast;
pub(crate) mod udp;

/// Accumulates one media message from carrier packets and decodes it into a `Frame`.
#[derive(Default)]
pub(crate) struct MessageAssembly {
    bytes: Vec<u8>,
}

impl MessageAssembly {
    pub(crate) fn start(&mut self) {
        self.bytes.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.bytes.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    pub(crate) fn finish(&mut self, limits: Limits) -> Result<Frame, ConduitError> {
        let result = decode_message(&self.bytes, limits);
        self.bytes.clear();
        result
    }
}
