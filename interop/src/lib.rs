//! Mechanical compatibility checks against the reference bindings.
//!
//! This package is deliberately outside the main workspace: the reference bindings
//! need a proprietary runtime to build, and the library's own test suite must stay
//! runnable anywhere. See `tests/peer.rs`.

/// Nothing to export; the checks are integration tests.
pub fn placeholder() {}
