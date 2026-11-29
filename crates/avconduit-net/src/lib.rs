//! Sockets, discovery and queues shared by the transports.
//!
//! Nothing here knows what any protocol looks like; it is the plumbing that
//! every transport needs: a bounded hand-off for frames, multicast-aware
//! sockets, and a thin wrapper over the local-network service discovery used to
//! announce and find sources.

#![warn(missing_docs)]

pub mod mdns;
pub mod queue;
pub mod sock;

pub use queue::Queue;
