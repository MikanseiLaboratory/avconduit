//! Clock synchronisation for the audio-network transport.
//!
//! Audio across a network is only as good as the clock behind it: every device
//! has to agree on what "now" means to a few microseconds. This crate wraps the
//! protocol that carries that agreement.
//!
//! The implementation is wired up in M4. The interface is kept here so that the
//! audio transport can be written against it.

#![warn(missing_docs)]

/// The state of the shared clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockState {
    /// Nothing has been heard from a clock master yet.
    Searching,
    /// A master has been found and the local clock is being steered towards it.
    Locking,
    /// The local clock is following the master.
    Locked,
}

/// What the audio transport can ask of the clock.
pub trait Clock: Send + Sync {
    /// The current state.
    fn state(&self) -> ClockState;

    /// The offset from the master, in nanoseconds, when locked.
    fn offset_nanos(&self) -> Option<i64>;
}
