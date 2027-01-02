//! Out-of-band media carrier framing.
//!
//! Each carrier turns the same media message (fixed header, extension header and
//! payload) into its own envelopes and reassembles it on the other side. The
//! session layer selects a carrier; this module owns the framing details.

pub(crate) mod multi_tcp;
