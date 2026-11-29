//! Identifiers the monitoring protocol draws at random (`discovery.md` §3.12,
//! §3.13).
//!
//! The listener identifier is 63 characters from a 62-character alphabet, and a
//! device identifier is a canonical version-4 UUID. Neither value has to be
//! unpredictable to keep the protocol working — the identifiers only separate
//! connections and devices — so this is a small seeded mixer rather than a
//! cryptographic source, and it needs no dependency.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::wire::names;

/// Distinguishes two calls that happen in the same clock tick.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A splitmix64 step: one multiply and two shifts, with no memory.
fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);

    value ^ (value >> 31)
}

/// A fresh mixed value, seeded from the clock, the process and a counter.
fn next() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);

    mix(now ^ u64::from(std::process::id()).rotate_left(32) ^ mix(counter))
}

/// A canonical version-4 UUID (`discovery.md` §3.13).
pub(crate) fn uuid_v4() -> String {
    let high = next();
    let low = next();

    // The version nibble is 4, and the variant bits are the RFC 4122 `10`.
    let versioned = (high & 0xffff_ffff_ffff_0fff) | 0x0000_0000_0000_4000;
    let variant = (low & 0x3fff_ffff_ffff_ffff) | 0x8000_0000_0000_0000;

    let mut bytes = [0u8; 16];

    bytes[..8].copy_from_slice(&versioned.to_be_bytes());
    bytes[8..].copy_from_slice(&variant.to_be_bytes());

    let mut id = String::with_capacity(36);

    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            id.push('-');
        }

        id.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        id.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }

    id
}

/// A 63-character listener identifier from the documented alphabet
/// (`discovery.md` §3.12).
pub(crate) fn listener_id() -> String {
    let alphabet = names::LISTENER_ID_ALPHABET;
    let mut id = String::with_capacity(names::LISTENER_ID_LENGTH);

    while id.len() < names::LISTENER_ID_LENGTH {
        let mut value = next();

        // Six bits choose one of the 62 characters; the modulo bias is
        // irrelevant for an identifier that only has to be distinct.
        for _ in 0..10 {
            if id.len() == names::LISTENER_ID_LENGTH {
                break;
            }

            let index = (value % alphabet.len() as u64) as usize;

            if let Some(character) = alphabet.get(index) {
                id.push(char::from(*character));
            }

            value /= alphabet.len() as u64;
        }
    }

    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_identifier_has_the_documented_shape() {
        let first = listener_id();
        let second = listener_id();

        assert_eq!(first.len(), names::LISTENER_ID_LENGTH);
        assert!(
            first
                .bytes()
                .all(|byte| names::LISTENER_ID_ALPHABET.contains(&byte))
        );
        assert_ne!(first, second);
    }

    #[test]
    fn identifiers_are_distinct() {
        assert_ne!(uuid_v4(), uuid_v4());
    }
}
