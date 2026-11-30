//! The remote-input event bytes and their element (`docs/protocol/kvm.md` §5, §6).
//!
//! One event is one text document whose root is [`names::KVM`] and whose
//! [`names::KVM_RECEIVER`] attribute is base64. The base64 decodes to one of two
//! binary forms:
//!
//! - **pointer, ten bytes** — `[0]` is `0x03`, `[1]` carries the two observed button
//!   bits (6 and 7), `[2..4]` carries something unmodelled, `[4..6]` is x and
//!   `[8..10]` is y as little-endian `u16` on the wire scale `0..=32767`, and
//!   `[6..8]` carries a second unmodelled field.
//! - **key, nine bytes** — `[0]` is `0x0c`, `[1]` is the key's ASCII code, `[2..5]`
//!   are zero, `[5]` is `1` while the key is held and `0` on release, and `[6..9]`
//!   are zero.
//!
//! **The layout was settled by isolating one field at a time.** A diagnostic path
//! (`session::Receiver::send_kvm_raw`) writes a captured value verbatim to a real
//! source. Replaying one captured pointer event while changing a single field, with
//! the pointer on a 1920×1080 display, gave: `[4..6] = 0x7fff` landed on the right
//! edge, `[8..10] = 0x7fff` on the bottom edge, and `[6..8] = 0xffff` left the pointer
//! at the centre. So x is at `[4..6]` and y at `[8..10]`, both little-endian; `[2..4]`
//! and `[6..8]` are not coordinates. The full scale is `0x7fff`, and the source
//! saturates above it: `0xffff` lands at the same edge as `0x7fff`. The experiment is
//! recorded in `kvm.md` §8.
//!
//! A captured pointer event can carry an x or y above `0x7fff` — the §5 sample's x is
//! `0xab3f` — which is what made earlier field guesses wrong. The decoder keeps the raw
//! value and says the scale saturates; [`KvmEvent::pointer`] is the constructor that
//! clamps a caller's coordinate to the scale.
//!
//! The two unmodelled fields are not part of [`KvmEvent`], so encoding an event writes
//! zero there. A captured event therefore decodes to the documented position and
//! buttons, but is not byte-for-byte re-encodable; the chapter records that as open.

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

/// The index of the x field in a pointer event (`kvm.md` §5, §6).
const POINTER_X: usize = 4;

/// The index of the y field in a pointer event (`kvm.md` §5, §6).
///
/// Settled by the field-isolation experiment: changing only `[8..10]` moved the real
/// pointer from the top edge to the bottom edge.
const POINTER_Y: usize = 8;

/// The end of the first unmodelled field, `[2..4]` (`kvm.md` §5, §6).
const POINTER_UNMODELLED_LEADING: usize = 2;

/// The start of the second unmodelled field, `[6..8]` (`kvm.md` §5, §6).
///
/// Changing only this span in a captured event left the real pointer at the centre,
/// so it is not a coordinate. Encoding writes zero here.
const POINTER_UNMODELLED_TRAILING: usize = 6;

/// The index of the key's ASCII code (`kvm.md` §6).
const KEY_CODE: usize = 1;

/// The index of the held/released byte (`kvm.md` §6).
const KEY_HELD: usize = 5;

/// The bits of the button byte that the capture showed as buttons (`kvm.md` §5).
const BUTTON_MASK: u8 = 0xc0;

/// Encodes one event as its ten- or nine-byte binary form (`kvm.md` §6).
///
/// A pointer's x and y are written little-endian at `[4..6]` and `[8..10]` exactly as
/// the event holds them. The value is not clamped here: [`KvmEvent::pointer`] already
/// clamps a caller's coordinate to the wire scale, and a decoded event's raw value
/// above the scale is written back unchanged (the real scale saturates, so it lands at
/// the far edge either way). The two unmodelled pointer fields, `[2..4]` and `[6..8]`,
/// are written as zero: [`KvmEvent`] has no field for them.
pub fn encode(event: &KvmEvent) -> Vec<u8> {
    match event {
        KvmEvent::Pointer { x, y, buttons } => {
            let mut bytes = vec![0u8; POINTER_LEN];

            bytes[0] = POINTER_TAG;
            bytes[POINTER_BUTTONS] = buttons.bits();
            bytes[POINTER_X..POINTER_X + 2].copy_from_slice(&x.to_le_bytes());
            bytes[POINTER_Y..POINTER_Y + 2].copy_from_slice(&y.to_le_bytes());
            // `[2..4]` and `[6..8]` carry something this model does not name; the
            // buffer is already zero, and filling the spans states the layout beside
            // the two coordinates this model does write.
            bytes[POINTER_UNMODELLED_LEADING..POINTER_X].fill(0);
            bytes[POINTER_UNMODELLED_TRAILING..POINTER_Y].fill(0);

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
/// A pointer event's unmodelled `[2..4]` and `[6..8]` are accepted as they arrive, and
/// its x and y are returned exactly as the wire carries them — a captured value can
/// exceed the `0..=32767` scale, and the scale saturates rather than wrapping, so the
/// raw value is kept. Its button byte must carry only the two observed button bits, and
/// a key event's padding bytes must all be zero, so a body that cannot be the
/// documented shape is an error rather than a guess.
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

/// Decodes the ten-byte pointer form (`kvm.md` §6).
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
        // §6, the three pointer samples, decoded at the layout §8's field-isolation
        // experiment settled: x at `[4..6]`, y at `[8..10]`. The x values exceed the
        // 0..=32767 scale and a decoded event keeps them; only a constructor clamps.
        let samples = [
            (
                "03 00 da 03 3f ab 32 c7 3e 01",
                0xab3f,
                0x013e,
                KvmButtons::NONE,
            ),
            (
                "03 80 d5 02 3f 8e 7b c4 3e 01",
                0x8e3f,
                0x013e,
                KvmButtons {
                    first: false,
                    second: true,
                },
            ),
            (
                "03 40 6c 01 3f 00 f8 c0 3e 01",
                0x003f,
                0x013e,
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

    /// The pointer bytes are pinned exactly: nothing modelled at `[2..4]`, x at
    /// `[4..6]`, nothing modelled at `[6..8]` and y at `[8..10]`.
    ///
    /// x and y differ, and neither is the other with its bytes swapped or shifted, so
    /// an encoder that swapped them, or that wrote them at the old `[2..4]`/`[6..8]`
    /// offsets, cannot pass. The event is built through the variant rather than
    /// [`KvmEvent::pointer`], because y = `0xabcd` is a raw wire value above the
    /// constructor's saturating scale and the encoder must pass it through unchanged.
    #[test]
    fn the_pointer_bytes_put_x_at_four_and_y_at_eight() {
        let event = KvmEvent::Pointer {
            x: 0x1234,
            y: 0xabcd,
            buttons: KvmButtons::NONE,
        };

        assert_eq!(encode(&event), from_hex("03 00 00 00 34 12 00 00 cd ab"));
    }

    /// A decoded-then-encoded pointer event keeps x and y where the wire puts them.
    ///
    /// The captured sample's unmodelled `[2..4]` and `[6..8]` have no field, so they
    /// come back as zero; x and y must still land at `[4..6]` and `[8..10]`. Its x is
    /// `0xab3f`, above the scale, so this also shows a raw wire value survives a
    /// re-encode instead of being clamped away.
    #[test]
    fn a_decoded_pointer_event_is_encoded_with_x_and_y_where_the_wire_puts_them() {
        let captured = from_hex("03 00 83 6d 3f ab 0a ad 3d 01");
        let event = decode(&captured).expect("the captured pointer event");
        let encoded = encode(&event);

        assert_eq!(encoded, from_hex("03 00 00 00 3f ab 00 00 3d 01"));
        assert_eq!(u16::from_le_bytes([encoded[4], encoded[5]]), 0xab3f);
        assert_eq!(u16::from_le_bytes([encoded[8], encoded[9]]), 0x013d);
        assert_eq!(decode(&encoded).expect("its own bytes"), event);
    }

    /// The wire scale is `0..=32767`, and the scale saturates: a larger coordinate
    /// handed to [`KvmEvent::pointer`] becomes the scale's maximum, so the encoder
    /// writes `0x7fff` and the far edge is where it lands.
    #[test]
    fn a_coordinate_above_the_wire_scale_saturates_at_the_far_edge() {
        let clamped = KvmEvent::pointer(u16::MAX, 0x8000, KvmButtons::NONE);

        assert_eq!(encode(&clamped), from_hex("03 00 00 00 ff 7f 00 00 ff 7f"));
        assert_eq!(decode(&encode(&clamped)).expect("its own bytes"), clamped);

        // A captured value above the scale is a raw wire value, not a caller's
        // coordinate, so it is kept rather than clamped on decode or re-encode.
        let raw = KvmEvent::Pointer {
            x: 0xab3f,
            y: 0x013d,
            buttons: KvmButtons::NONE,
        };

        assert_eq!(decode(&encode(&raw)).expect("its own bytes"), raw);
        assert!(
            raw.as_pointer().expect("a pointer").0 > KvmEvent::MAX_POINTER_COORDINATE,
            "the captured value must be above the scale for this test to mean anything"
        );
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
        // are exact. §6's pointer samples carry two unmodelled fields (`[2..4]` and
        // `[6..8]`), which no event encodes, so no pointer sample is pinned as a
        // re-encoding.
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
        // layout §8's field-isolation run settled: x = 0xab3f = 43_839, above the wire
        // scale and therefore saturating, and y = 0x013d = 317.
        let event = decode_value("AwCDbT+rCq09AQ==").expect("the captured event value");

        assert_eq!(
            event,
            KvmEvent::Pointer {
                x: 43_839,
                y: 317,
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
