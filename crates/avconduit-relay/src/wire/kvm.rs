//! The remote-input event bytes and their element (`docs/protocol/kvm.md` §5, §6, §12).
//!
//! One event is one text document whose root is [`names::KVM`] and whose
//! [`names::KVM_RECEIVER`] attribute is base64. The base64 decodes to one of two
//! binary forms:
//!
//! - **pointer, ten bytes** — `[0]` is `0x03`, `[1]` carries the two observed button
//!   bits (6 and 7), `[2..4]` is a timestamp, `[4..6]` is x, `[6..8]` is a field this
//!   model does not name and that [`encode`] writes as zero, and `[8..10]` is y. Both
//!   coordinates are little-endian `u16` on a **saturating `0..=0x7fff` scale**.
//! - **key, nine bytes** — `[0]` is `0x0c`, `[1]` is the key's ASCII code, `[2..5]`
//!   are zero, `[5]` is `1` while the key is held and `0` on release, and `[6..9]`
//!   are zero.
//!
//! **The pointer layout is verified against a real peer** (`kvm.md` §12): driving a
//! real source with this library's own receiver put the pointer at the named corner
//! for `(0, 0)`, `(0x7fff, 0x7fff)` and `(0xffff, 0xffff)`, and a raw-field run showed
//! `[4..6]` moving the horizontal axis and `[8..10]` the vertical one. It supersedes the
//! earlier field-isolation readings in `kvm.md` §8 and §10, which §11 withdrew.
//!
//! `[2..4]` and `[6..8]` are not part of [`KvmEvent`], so decoding ignores them. The
//! live capture shows `[2..4]` advancing on every event, so it is a timestamp or a
//! sequence, but it is **not required to change**: a constant is accepted, and the
//! encoder writes zero there. `[6..8]` moves with x in a capture, so it is derived from
//! x or is a second value rather than the vertical coordinate the earlier round took it
//! for; it is unmodelled and written as zero. A captured pointer event therefore does not
//! re-encode to its own bytes, because the timestamp and `[6..8]` are replaced; the
//! chapter records that as open.
//!
//! A coordinate above the scale is still written exactly as given, because
//! [`KvmEvent`] carries a raw `u16`: [`KvmEvent::pointer`] clamps, while the enum's own
//! variant does not. Only the decoder meets such values in practice, from a peer whose
//! normalisation is not settled, and it reports them unchanged.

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

/// The index of the x field, `[4..6]`, in a pointer event (`kvm.md` §12).
const POINTER_X: usize = 4;

/// The start of the unmodelled field, `[6..8]`, in a pointer event (`kvm.md` §12).
///
/// A capture shows this pair moving with x, so it is derived from x or is a second
/// value; it is not the vertical coordinate, which is at [`POINTER_Y`]. Encoding
/// writes zero there.
const POINTER_UNMODELLED: usize = 6;

/// The index of the y field, `[8..10]`, in a pointer event (`kvm.md` §12).
const POINTER_Y: usize = 8;

/// The value the encoder writes into the pointer's `[2..4]` timestamp field.
///
/// The live capture shows the field advancing on every event, so it is a timestamp or
/// a sequence, and its unit is unknown. Nothing depends on it: a constant is accepted,
/// and the verified run in `kvm.md` §12 sent one. The encoder writes zero.
const POINTER_TIMESTAMP_VALUE: u16 = 0;

/// The index of the key's ASCII code (`kvm.md` §6).
const KEY_CODE: usize = 1;

/// The index of the held/released byte (`kvm.md` §6).
const KEY_HELD: usize = 5;

/// The bits of the button byte that the capture showed as buttons (`kvm.md` §5).
const BUTTON_MASK: u8 = 0xc0;

/// Encodes one event as its ten- or nine-byte binary form (`kvm.md` §6, §12).
///
/// A pointer's `[2..4]` is the constant `POINTER_TIMESTAMP_VALUE` (zero); a capture
/// advances that field, but a constant is accepted. Its x is written little-endian at
/// `[4..6]`, its y at `[8..10]` exactly as the event holds them, and the unmodelled
/// `[6..8]` is written as zero because [`KvmEvent`] has no value for it. A key event
/// carries no timestamp and is encoded exactly as §6 describes.
pub fn encode(event: &KvmEvent) -> Vec<u8> {
    match event {
        KvmEvent::Pointer { x, y, buttons } => {
            let mut bytes = vec![0u8; POINTER_LEN];

            bytes[0] = POINTER_TAG;
            bytes[POINTER_BUTTONS] = buttons.bits();
            bytes[POINTER_TIMESTAMP..POINTER_TIMESTAMP + 2]
                .copy_from_slice(&POINTER_TIMESTAMP_VALUE.to_le_bytes());
            bytes[POINTER_X..POINTER_X + 2].copy_from_slice(&x.to_le_bytes());
            // `[6..8]` is the field a capture shows moving with x; the buffer is
            // already zero, and filling the span states the layout beside the fields
            // this model does write.
            bytes[POINTER_UNMODELLED..POINTER_UNMODELLED + 2].fill(0);
            bytes[POINTER_Y..POINTER_Y + 2].copy_from_slice(&y.to_le_bytes());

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
/// A pointer event's timestamp `[2..4]` and unmodelled `[6..8]` are accepted as they
/// arrive and are not part of [`KvmEvent`]. Its x is read from `[4..6]` and its y from
/// `[8..10]` and returned exactly as the wire carries them, so a value above the
/// `0x7fff` scale is reported unchanged rather than rewritten. Its button byte must
/// carry only the two observed button bits, and a key event's padding bytes must all be
/// zero, so a body that cannot be the documented shape is an error rather than a guess.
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
        // §6's three pointer samples, decoded at the layout §12 verifies: x at
        // `[4..6]` and y at `[8..10]`. The y values are 318 in all three, because the
        // pointer kept its height in that capture; `[6..8]` is not part of the event
        // and is ignored.
        //
        // The two x values above 0x7fff come from a client whose normalisation is not
        // settled: the decoder reports what the wire carried rather than clamping, so
        // 0xab3f stays 43,839. The scale the sending direction was verified on
        // saturates at 0x7fff, which is what `KvmEvent::pointer` writes.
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

    /// The pointer bytes put the timestamp at `[2..4]`, x at `[4..6]`, zero at
    /// `[6..8]` and y at `[8..10]`.
    ///
    /// The event is built with the enum's raw variant rather than with
    /// [`KvmEvent::pointer`], because `0xabcd` is above the saturating `0x7fff` scale:
    /// the constructor would clamp it, and this test pins the encoder's offsets, which
    /// writes whatever it is given. The whole ten bytes are pinned, so an encoder that
    /// swapped the axes, moved y to `[6..8]`, wrote a coordinate at `[6..8]`, or
    /// advanced the timestamp between encodes cannot pass.
    #[test]
    fn a_pointer_at_1234_and_abcd_writes_x_at_four_y_at_eight_and_zero_at_six() {
        let event = KvmEvent::Pointer {
            x: 0x1234,
            y: 0xabcd,
            buttons: KvmButtons::NONE,
        };
        let bytes = encode(&event);

        assert_eq!(bytes.len(), POINTER_LEN);
        assert_eq!(bytes[0], POINTER_TAG);
        assert_eq!(bytes[1], KvmButtons::NONE.bits());
        assert_eq!(&bytes[2..4], &POINTER_TIMESTAMP_VALUE.to_le_bytes());
        assert_eq!(&bytes[4..6], &[0x34, 0x12]);
        assert_eq!(&bytes[6..8], &[0x00, 0x00]);
        assert_eq!(&bytes[8..10], &[0xcd, 0xab]);
        assert_eq!(bytes, from_hex("03 00 00 00 34 12 00 00 cd ab"));

        // A constant timestamp means the encoding is deterministic: the same event
        // twice is the same ten bytes.
        assert_eq!(encode(&event), bytes);

        // The constructor clamps the same position to the verified scale, and the
        // encoder then writes the clamped value.
        let clamped = KvmEvent::pointer(0x1234, 0xabcd, KvmButtons::NONE);

        assert_eq!(
            clamped.as_pointer(),
            Some((0x1234, KvmEvent::MAX_POINTER_COORDINATE, KvmButtons::NONE))
        );
        assert_eq!(&encode(&clamped)[8..10], &[0xff, 0x7f]);
    }

    /// A decoded-then-encoded pointer event keeps x at `[4..6]` and y at `[8..10]`.
    ///
    /// The captured timestamp and `[6..8]` have no field, so the re-encode carries the
    /// constant timestamp and zero there; x and y must still land at their offsets. The
    /// captured x is 0xab3f, above the 0x7fff scale, and survives unchanged because the
    /// encoder writes what the event holds.
    #[test]
    fn a_decoded_pointer_event_is_encoded_with_x_and_y_where_the_capture_puts_them() {
        let captured = from_hex("03 00 83 6d 3f ab 0a ad 3d 01");
        let event = decode(&captured).expect("the captured pointer event");
        let encoded = encode(&event);

        assert_eq!(&encoded[4..6], &0xab3fu16.to_le_bytes());
        assert_eq!(&encoded[6..8], &[0, 0]);
        assert_eq!(&encoded[8..10], &0x013du16.to_le_bytes());
        assert_eq!(&encoded[2..4], &POINTER_TIMESTAMP_VALUE.to_le_bytes());
        assert_eq!(decode(&encoded).expect("its own bytes"), event);
    }

    /// The encoder writes an out-of-range coordinate exactly as the event holds it:
    /// clamping belongs to [`KvmEvent::pointer`], not to the bytes.
    #[test]
    fn a_coordinate_above_the_scale_is_written_as_given() {
        let event = KvmEvent::Pointer {
            x: 0x8000,
            y: u16::MAX,
            buttons: KvmButtons::NONE,
        };
        let encoded = encode(&event);

        assert_eq!(&encoded[4..6], &0x8000u16.to_le_bytes());
        assert_eq!(&encoded[8..10], &u16::MAX.to_le_bytes());
        assert_eq!(&encoded[6..8], &[0, 0]);
        assert_eq!(decode(&encoded).expect("its own bytes"), event);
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
        // layout §12 verifies: x = 0xab3f = 43,839 at `[4..6]` and y = 0x013d = 317 at
        // `[8..10]`. The x is above the 0x7fff scale and is reported as it arrived.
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
