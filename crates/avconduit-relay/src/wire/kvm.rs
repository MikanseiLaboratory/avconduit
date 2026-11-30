//! The remote-input event bytes and their element (`docs/protocol/kvm.md` §5, §6).
//!
//! One event is one text document whose root is [`names::KVM`] and whose
//! [`names::KVM_RECEIVER`] attribute is base64. The base64 decodes to one of two
//! binary forms:
//!
//! - **pointer, ten bytes** — `[0]` is `0x03`, `[1]` carries the two observed button
//!   bits (6 and 7), `[2..4]` is a timestamp, `[4..6]` is x and `[6..8]` is y as
//!   little-endian `u16`, and `[8..10]` carries a field this model does not name and
//!   that [`encode`] writes as zero.
//! - **key, nine bytes** — `[0]` is `0x0c`, `[1]` is the key's ASCII code, `[2..5]`
//!   are zero, `[5]` is `1` while the key is held and `0` on release, and `[6..9]`
//!   are zero.
//!
//! **The pointer layout comes from a live capture of a real client** (`kvm.md` §12).
//! Across consecutive events the client kept `[2..4]` increasing by a constant step
//! on every event while `[4..6]` and `[6..8]` changed as the pointer moved, and it
//! left `[8..10]` constant. A captured x reaches 58,428, so the coordinates cover the
//! full `0..=65535` range rather than a `0..=32767` scale that saturates. That
//! capture supersedes the earlier field-isolation readings in `kvm.md` §8 and §10,
//! which §11 withdraws.
//!
//! The timestamp increases on every pointer event the library sends. The capture
//! shows a constant step, not a known rate, so the unit is unknown: this is a
//! monotonic counter, not a clock. The core has no clock, so the process-wide
//! counter lives here and is advanced once per encoded pointer event; it is the
//! wire's little-endian `u16` and wraps.
//!
//! Neither `[2..4]` nor `[8..10]` is part of [`KvmEvent`], so decoding ignores them.
//! A captured pointer event therefore decodes to its position and buttons but is not
//! byte-for-byte re-encodable, because encoding writes a fresh timestamp and zero at
//! `[8..10]`; the chapter records that as open.

use std::sync::atomic::{AtomicU16, Ordering};

use avconduit_core::{ConduitError, KvmButtons, KvmEvent};

use crate::wire::base64;
use crate::wire::names;

/// The length of a pointer event (`kvm.md` §6).
pub const POINTER_LEN: usize = 10;

/// The length of a key event (`kvm.md` §6).
pub const KEY_LEN: usize = 9;

/// The first byte of a pointer event (`kvm.md` §5, §6).
pub const POINTER_TAG: u8 = 0x03;

/// The first byte of a key event (`kvm.md` §6).
pub const KEY_TAG: u8 = 0x0c;

/// The index of the button byte in a pointer event (`kvm.md` §5, §6).
const POINTER_BUTTONS: usize = 1;

/// The start of the timestamp, `[2..4]`, in a pointer event (`kvm.md` §12).
const POINTER_TIMESTAMP: usize = 2;

/// The index of the x field in a pointer event (`kvm.md` §12).
const POINTER_X: usize = 4;

/// The index of the y field in a pointer event (`kvm.md` §12).
const POINTER_Y: usize = 6;

/// The start of the unmodelled field, `[8..10]`, in a pointer event (`kvm.md` §12).
///
/// The live capture leaves this pair constant while the pointer moves, so it is not
/// a coordinate; encoding writes zero there.
const POINTER_UNMODELLED: usize = 8;

/// The index of the key's ASCII code (`kvm.md` §6).
const KEY_CODE: usize = 1;

/// The index of the held/released byte (`kvm.md` §6).
const KEY_HELD: usize = 5;

/// The bits of the button byte that the capture showed as buttons (`kvm.md` §5).
const BUTTON_MASK: u8 = 0xc0;

/// The process-wide source of a pointer event's `[2..4]` timestamp (`kvm.md` §12).
///
/// A live capture of a real client shows the field increasing by a constant step on
/// every event, so it is a timestamp or sequence. The step's unit is not known, so
/// this is a monotonic counter of unknown unit rather than a clock; it is
/// process-wide because the core has no clock, advances once per encoded pointer
/// event, and wraps because the wire field is two bytes.
static POINTER_TIMESTAMP_COUNTER: AtomicU16 = AtomicU16::new(0);

/// The timestamp the next encoded pointer event carries.
fn next_pointer_timestamp() -> u16 {
    POINTER_TIMESTAMP_COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// Encodes one event as its ten- or nine-byte binary form (`kvm.md` §6, §12).
///
/// A pointer's timestamp is the next value of the process-wide counter, and its x
/// and y are written little-endian at `[4..6]` and `[6..8]` exactly as the event
/// holds them; the full `u16` range is a valid coordinate, so nothing is clamped.
/// The unmodelled `[8..10]` is written as zero because [`KvmEvent`] has no value for
/// it. A key event carries no timestamp and is encoded exactly as §6 describes.
pub fn encode(event: &KvmEvent) -> Vec<u8> {
    match event {
        KvmEvent::Pointer { x, y, buttons } => {
            let mut bytes = vec![0u8; POINTER_LEN];

            bytes[0] = POINTER_TAG;
            bytes[POINTER_BUTTONS] = buttons.bits();
            bytes[POINTER_TIMESTAMP..POINTER_TIMESTAMP + 2]
                .copy_from_slice(&next_pointer_timestamp().to_le_bytes());
            bytes[POINTER_X..POINTER_X + 2].copy_from_slice(&x.to_le_bytes());
            bytes[POINTER_Y..POINTER_Y + 2].copy_from_slice(&y.to_le_bytes());
            // `[8..10]` is the field the live capture leaves constant while the
            // pointer moves; the buffer is already zero, and filling the span states
            // the layout beside the fields this model does write.
            bytes[POINTER_UNMODELLED..POINTER_UNMODELLED + 2].fill(0);

            bytes
        }
        KvmEvent::Key { code, pressed } => {
            let mut bytes = vec![0u8; KEY_LEN];

            bytes[0] = KEY_TAG;
            bytes[KEY_CODE] = *code;
            bytes[KEY_HELD] = u8::from(*pressed);

            bytes
        }
    }
}

/// Decodes one event body, refusing a wrong length or an unknown kind
/// (`kvm.md` §5, §6).
///
/// A pointer event's timestamp `[2..4]` and unmodelled `[8..10]` are accepted as
/// they arrive and are not part of [`KvmEvent`]. Its x and y are read from `[4..6]`
/// and `[6..8]` and returned exactly as the wire carries them, over the full `u16`
/// range. Its button byte must carry only the two observed button bits, and a key
/// event's padding bytes must all be zero, so a body that cannot be the documented
/// shape is an error rather than a guess.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] for an empty body, an unknown first byte, the
/// wrong length for the kind, a button byte with unobserved bits set, a held byte
/// that is neither zero nor one, or non-zero key padding.
pub fn decode(bytes: &[u8]) -> Result<KvmEvent, ConduitError> {
    match bytes.first() {
        Some(&POINTER_TAG) => decode_pointer(bytes),
        Some(&KEY_TAG) => decode_key(bytes),
        Some(_) => Err(ConduitError::Invalid(
            "a remote-input event has an unknown first byte (kvm.md §5, §6)",
        )),
        None => Err(ConduitError::Invalid(
            "a remote-input event is empty (kvm.md §5, §6)",
        )),
    }
}

/// Decodes the ten-byte pointer form (`kvm.md` §6, §12).
fn decode_pointer(bytes: &[u8]) -> Result<KvmEvent, ConduitError> {
    if bytes.len() != POINTER_LEN {
        return Err(ConduitError::Invalid(
            "a pointer event is ten bytes (kvm.md §6)",
        ));
    }

    let button_bits = bytes[POINTER_BUTTONS];

    if button_bits & !BUTTON_MASK != 0 {
        return Err(ConduitError::Invalid(
            "a pointer event has unobserved button bits set (kvm.md §5)",
        ));
    }

    Ok(KvmEvent::Pointer {
        x: u16::from_le_bytes([bytes[POINTER_X], bytes[POINTER_X + 1]]),
        y: u16::from_le_bytes([bytes[POINTER_Y], bytes[POINTER_Y + 1]]),
        buttons: KvmButtons::from_bits(button_bits),
    })
}

/// Decodes the nine-byte key form (`kvm.md` §6).
fn decode_key(bytes: &[u8]) -> Result<KvmEvent, ConduitError> {
    if bytes.len() != KEY_LEN {
        return Err(ConduitError::Invalid(
            "a key event is nine bytes (kvm.md §6)",
        ));
    }

    // §6 fixes these six bytes at zero; anything else is not the captured shape.
    if bytes[2] != 0
        || bytes[3] != 0
        || bytes[4] != 0
        || bytes[6] != 0
        || bytes[7] != 0
        || bytes[8] != 0
    {
        return Err(ConduitError::Invalid(
            "a key event has non-zero padding (kvm.md §6)",
        ));
    }

    let pressed = match bytes[KEY_HELD] {
        0 => false,
        1 => true,
        _ => {
            return Err(ConduitError::Invalid(
                "a key event's held byte is neither zero nor one (kvm.md §6)",
            ));
        }
    };

    Ok(KvmEvent::Key {
        code: bytes[KEY_CODE],
        pressed,
    })
}

/// Encodes one event as the base64 value of the element's `u` attribute
/// (`kvm.md` §5).
pub fn encode_value(event: &KvmEvent) -> String {
    base64::encode(&encode(event))
}

/// Decodes the base64 value of the element's `u` attribute (`kvm.md` §5).
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the value is not padded standard base64 or
/// when the decoded body is not one of [`decode`]'s two forms.
pub fn decode_value(value: &str) -> Result<KvmEvent, ConduitError> {
    let bytes = base64::decode(value.as_bytes()).map_err(|_| {
        ConduitError::Invalid("a remote-input event value is not padded base64 (kvm.md §5, §6)")
    })?;

    decode(&bytes)
}

/// Whether a `u` attribute value has the shape of an encoded event rather than a
/// plain endpoint address.
///
/// A plain `ip:port` address contains characters base64 never carries, so the two
/// uses of the attribute can be told apart. The test is only a shape test: a value
/// this accepts can still be refused by [`decode_value`].
pub fn is_event_value(value: &str) -> bool {
    base64::is_shaped(value.as_bytes())
}

/// Writes one event as the complete `<ndi_kvm u="…"/>` document (`kvm.md` §5).
pub fn encode_document(event: &KvmEvent) -> String {
    let mut out = String::with_capacity(32);

    out.push('<');
    out.push_str(names::KVM);
    out.push(' ');
    out.push_str(names::KVM_RECEIVER);
    out.push_str("=\"");
    out.push_str(&encode_value(event));
    out.push_str("\"/>");

    out
}

/// Parses one complete `<ndi_kvm u="…"/>` document (`kvm.md` §5).
///
/// The parser is deliberately small and strict: it accepts the root element with
/// the one attribute the protocol fixes, optional ASCII whitespace around the
/// attribute and the closing `/>`, and nothing else after it.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the document is not that element, has no
/// `u` attribute, or when its value is not an event (see [`decode_value`]).
pub fn parse_document(text: &str) -> Result<KvmEvent, ConduitError> {
    let document = text.trim_matches(|character: char| character.is_ascii_whitespace());
    let rest = document.strip_prefix('<').ok_or(ConduitError::Invalid(
        "a remote-input event is not an element (kvm.md §5)",
    ))?;
    let rest = rest.strip_prefix(names::KVM).ok_or(ConduitError::Invalid(
        "a remote-input event is not a remote-input element (kvm.md §5)",
    ))?;
    let rest = rest
        .strip_prefix(|character: char| character.is_ascii_whitespace())
        .ok_or(ConduitError::Invalid(
            "a remote-input element has no attributes (kvm.md §5)",
        ))?;
    let rest = rest.trim_start_matches(|character: char| character.is_ascii_whitespace());
    let rest = rest
        .strip_prefix(names::KVM_RECEIVER)
        .ok_or(ConduitError::Invalid(
            "a remote-input element has no event value (kvm.md §5)",
        ))?;
    let rest = rest
        .trim_start_matches(|character: char| character.is_ascii_whitespace())
        .strip_prefix('=')
        .ok_or(ConduitError::Invalid(
            "a remote-input event attribute has no value (kvm.md §5)",
        ))?
        .trim_start_matches(|character: char| character.is_ascii_whitespace())
        .strip_prefix('"')
        .ok_or(ConduitError::Invalid(
            "a remote-input event value is not quoted (kvm.md §5)",
        ))?;
    let end = rest.find('"').ok_or(ConduitError::Invalid(
        "a remote-input event value is not terminated (kvm.md §5)",
    ))?;
    let (value, rest) = rest.split_at(end);
    let rest = rest[1..].trim_start_matches(|character: char| character.is_ascii_whitespace());

    if rest != "/>" {
        return Err(ConduitError::Invalid(
            "a remote-input event element is not self-closing (kvm.md §5)",
        ));
    }

    decode_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes a captured event is written as in `kvm.md` §6.
    fn from_hex(text: &str) -> Vec<u8> {
        let digits: String = text
            .chars()
            .filter(|character| !character.is_ascii_whitespace())
            .collect();

        (0..digits.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&digits[index..index + 2], 16).expect("hex digit"))
            .collect()
    }

    #[test]
    fn the_captured_pointer_events_decode_to_the_documented_fields() {
        // §6, the three pointer samples, decoded at the layout the live capture in
        // §12 settled: x at `[4..6]` and y at `[6..8]`. The y values are large
        // because the wire's range is the whole `u16` span, not a 0..=32767 scale.
        let samples = [
            (
                "03 00 da 03 3f ab 32 c7 3e 01",
                0xab3f,
                0xc732,
                KvmButtons::NONE,
            ),
            (
                "03 80 d5 02 3f 8e 7b c4 3e 01",
                0x8e3f,
                0xc47b,
                KvmButtons {
                    first: false,
                    second: true,
                },
            ),
            (
                "03 40 6c 01 3f 00 f8 c0 3e 01",
                0x003f,
                0xc0f8,
                KvmButtons {
                    first: true,
                    second: false,
                },
            ),
        ];

        for (hex, x, y, buttons) in samples {
            assert_eq!(
                decode(&from_hex(hex)).expect("the captured pointer event"),
                KvmEvent::Pointer { x, y, buttons },
                "{hex}"
            );
        }
    }

    /// The pointer bytes put the timestamp at `[2..4]`, x at `[4..6]`, y at
    /// `[6..8]` and zero at the unmodelled `[8..10]`, and the timestamp advances
    /// between two encodes.
    ///
    /// Two events with different x and y are encoded: neither value is the other
    /// with its bytes swapped or shifted, so an encoder that swapped the axes, or
    /// that still wrote a coordinate at `[8..10]`, cannot pass. The timestamp is a
    /// process-wide counter that other tests may also advance, so this test pins
    /// that it moves forward between two encodes, not an exact step.
    #[test]
    fn the_pointer_bytes_put_the_timestamp_at_two_x_at_four_and_y_at_six() {
        let first = KvmEvent::Pointer {
            x: 0x1234,
            y: 0xabcd,
            buttons: KvmButtons::NONE,
        };
        let second = KvmEvent::Pointer {
            x: 0x5678,
            y: 0x9abc,
            buttons: KvmButtons::BOTH,
        };

        let first_bytes = encode(&first);
        let second_bytes = encode(&second);

        assert_eq!(first_bytes.len(), POINTER_LEN);
        assert_eq!(first_bytes[0], POINTER_TAG);
        assert_eq!(first_bytes[1], KvmButtons::NONE.bits());
        assert_eq!(&first_bytes[4..6], &0x1234u16.to_le_bytes());
        assert_eq!(&first_bytes[6..8], &0xabcdu16.to_le_bytes());
        assert_eq!(&first_bytes[8..10], &[0, 0]);

        assert_eq!(second_bytes[0], POINTER_TAG);
        assert_eq!(second_bytes[1], KvmButtons::BOTH.bits());
        assert_eq!(&second_bytes[4..6], &0x5678u16.to_le_bytes());
        assert_eq!(&second_bytes[6..8], &0x9abcu16.to_le_bytes());
        assert_eq!(&second_bytes[8..10], &[0, 0]);

        let first_timestamp = u16::from_le_bytes([first_bytes[2], first_bytes[3]]);
        let second_timestamp = u16::from_le_bytes([second_bytes[2], second_bytes[3]]);
        let advance = second_timestamp.wrapping_sub(first_timestamp);

        assert!(
            advance >= 1,
            "the timestamp must advance between two encodes, but {first_timestamp} became \
             {second_timestamp}"
        );
    }

    /// A decoded-then-encoded pointer event keeps x and y where the capture puts them.
    ///
    /// The captured timestamp and unmodelled `[8..10]` have no field, so the re-encode
    /// carries a fresh timestamp and zero there; x and y must still land at `[4..6]`
    /// and `[6..8]`. Its y is `0xad0a`, above the old 0..=32767 reading, which shows a
    /// wire coordinate survives a re-encode unchanged.
    #[test]
    fn a_decoded_pointer_event_is_encoded_with_x_and_y_where_the_capture_puts_them() {
        let captured = from_hex("03 00 83 6d 3f ab 0a ad 3d 01");
        let event = decode(&captured).expect("the captured pointer event");
        let encoded = encode(&event);

        assert_eq!(&encoded[4..6], &0xab3fu16.to_le_bytes());
        assert_eq!(&encoded[6..8], &0xad0au16.to_le_bytes());
        assert_eq!(&encoded[8..10], &[0, 0]);
        assert_eq!(decode(&encoded).expect("its own bytes"), event);
    }

    /// The encoder writes the whole sixteen-bit range unchanged, because the live
    /// capture shows coordinates up to 58,428 and there is no saturating scale.
    #[test]
    fn the_encoder_writes_the_full_sixteen_bit_range_unchanged() {
        for (x, y) in [(u16::MAX, 0x8000), (58_428, 0)] {
            let event = KvmEvent::pointer(x, y, KvmButtons::NONE);
            let encoded = encode(&event);

            assert_eq!(&encoded[4..6], &x.to_le_bytes());
            assert_eq!(&encoded[6..8], &y.to_le_bytes());
            assert_eq!(decode(&encoded).expect("its own bytes"), event);
        }
    }

    #[test]
    fn the_captured_key_events_decode_to_the_documented_fields() {
        // §6, the five key samples.
        let samples = [
            ("0c 61 00 00 00 01 00 00 00", b'a', true),
            ("0c 61 00 00 00 00 00 00 00", b'a', false),
            ("0c 20 00 00 00 00 00 00 00", b' ', false),
            ("0c 70 00 00 00 01 00 00 00", b'p', true),
            ("0c 70 00 00 00 00 00 00 00", b'p', false),
        ];

        for (hex, code, pressed) in samples {
            assert_eq!(
                decode(&from_hex(hex)).expect("the captured key event"),
                KvmEvent::Key { code, pressed },
                "{hex}"
            );
        }
    }

    #[test]
    fn both_kinds_round_trip() {
        let positions = [
            (0, 0),
            (1, KvmEvent::MAX_POINTER_COORDINATE),
            (28_035, 32_000),
            (0x1234, 0x4abc),
        ];
        let buttons = [
            KvmButtons::NONE,
            KvmButtons {
                first: true,
                second: false,
            },
            KvmButtons {
                first: false,
                second: true,
            },
            KvmButtons::BOTH,
        ];

        for (x, y) in positions {
            for buttons in buttons {
                let event = KvmEvent::pointer(x, y, buttons);

                assert_eq!(encode(&event).len(), POINTER_LEN);
                assert_eq!(decode(&encode(&event)).expect("its own bytes"), event);
                assert_eq!(
                    decode_value(&encode_value(&event)).expect("its own value"),
                    event
                );
                assert_eq!(
                    parse_document(&encode_document(&event)).expect("its own document"),
                    event
                );
            }
        }

        for code in [0u8, b'a', b'p', b' ', 0x7f, 0xff] {
            for pressed in [true, false] {
                let event = KvmEvent::key(code, pressed);

                assert_eq!(encode(&event).len(), KEY_LEN);
                assert_eq!(decode(&encode(&event)).expect("its own bytes"), event);
                assert_eq!(
                    parse_document(&encode_document(&event)).expect("its own document"),
                    event
                );
            }
        }
    }

    #[test]
    fn the_documented_value_and_element_are_pinned() {
        // A key event is fully described by the model, so its bytes and its base64
        // are exact. §6's pointer samples carry a timestamp (`[2..4]`) and an
        // unmodelled `[8..10]`, neither of which an event encodes, so no pointer
        // sample is pinned as a re-encoding.
        let pressed_a = KvmEvent::key(b'a', true);

        assert_eq!(encode(&pressed_a), from_hex("0c 61 00 00 00 01 00 00 00"));
        assert_eq!(encode_value(&pressed_a), "DGEAAAABAAAA");
        assert_eq!(encode_document(&pressed_a), "<ndi_kvm u=\"DGEAAAABAAAA\"/>");
        assert_eq!(
            parse_document("<ndi_kvm u=\"DGEAAAABAAAA\"/>").expect("the documented element"),
            pressed_a
        );
    }

    #[test]
    fn the_captured_element_value_decodes() {
        // §5: one captured event's value and the pointer position it carries under the
        // layout the live capture in §12 settled: x = 0xab3f = 43_839 and
        // y = 0xad0a = 44_298, both inside the full u16 range.
        let event = decode_value("AwCDbT+rCq09AQ==").expect("the captured event value");

        assert_eq!(
            event,
            KvmEvent::Pointer {
                x: 43_839,
                y: 44_298,
                buttons: KvmButtons::NONE,
            }
        );
        assert!(is_event_value("AwCDbT+rCq09AQ=="));
        assert!(!is_event_value("192.0.2.10:5960"));
    }

    #[test]
    fn malformed_events_are_refused_without_panicking() {
        for bytes in [
            // Empty and an unknown first byte.
            Vec::new(),
            vec![0x00; 10],
            vec![0x02; 10],
            // The wrong length for each known kind.
            vec![0x03; 9],
            vec![0x03; 11],
            vec![0x0c; 10],
            vec![0x0c; 8],
            // A button byte with bits the capture never showed.
            from_hex("03 01 00 00 00 00 00 00 00 00"),
            // Key padding that is not zero.
            from_hex("0c 61 01 00 00 00 00 00 00"),
            from_hex("0c 61 00 00 00 00 00 01 00"),
            // A held byte that is neither zero nor one.
            from_hex("0c 61 00 00 00 02 00 00 00"),
        ] {
            assert!(decode(&bytes).is_err(), "{bytes:02x?} must be refused");
        }

        for value in ["", "not base64!", "AwCDbT+rCq09AQ", "BwAAAAAAAAAAAA=="] {
            assert!(decode_value(value).is_err(), "{value:?} must be refused");
        }

        for document in [
            "",
            "<ndi_kvm/>",
            "<ndi_kvm u=\"\"/>",
            "<ndi_kvm d=\"AwCDbT+rCq09AQ==\"/>",
            "<ndi_kvm u=\"AwCDbT+rCq09AQ==\">",
            "<ndi_kvm u=\"AwCDbT+rCq09AQ==\"/><extra/>",
            "garbage",
        ] {
            assert!(
                parse_document(document).is_err(),
                "{document:?} must be refused"
            );
        }
    }
}
