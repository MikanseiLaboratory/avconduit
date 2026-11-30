//! Wire-level constants and structures.
//!
//! Everything here is fixed by the protocol: tag strings, field offsets, sizes
//! and code values. The names in this module are the protocol's data, not our
//! vocabulary — which is why the rest of the crate never spells them out, and
//! why the name guard exempts this directory.
//!
//! Each item cites the chapter of `docs/protocol/video.md` or
//! `docs/protocol/audio.md` that fixes it.

pub mod audio;
pub(crate) mod base64;
pub mod color;
pub mod frame;
pub mod kvm;
pub mod layout;
pub mod names;
pub mod obfuscate;
pub mod picture;

pub use audio::AudioHeader;
pub use frame::{FrameHeader, HEADER_LEN, Kind};
pub use layout::{Layout, Sampling};
pub use picture::{FIXED_LEN, Field, PictureHeader};

/// Reads a little-endian `u16` that the caller has already bounds-checked.
#[inline]
pub(crate) fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// Reads a little-endian `u32` that the caller has already bounds-checked.
#[inline]
pub(crate) fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Reads a little-endian `i64` that the caller has already bounds-checked.
#[inline]
pub(crate) fn read_i64(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ])
}

/// Reads a little-endian `f32` that the caller has already bounds-checked.
#[inline]
pub(crate) fn read_f32(bytes: &[u8], at: usize) -> f32 {
    f32::from_bits(read_u32(bytes, at))
}
