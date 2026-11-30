//! Remote keyboard and pointer input.
//!
//! These are the values a source receives from a receiver that is driving its
//! keyboard or pointer. They are transport-agnostic: the protocol that carries them
//! fixes their wire form, and this module only names what an event is.
//!
//! The pointer layout is the one verified against a real peer (`docs/protocol/kvm.md`
//! §12): x is the little-endian `u16` at `[4..6]` and y the one at `[8..10]`, on a
//! saturating `0..=0x7fff` scale. The `[6..8]` pair and the `[2..4]` timestamp are not
//! part of this model; a peer advances them and accepts a constant, and the encoder
//! writes constants there.
//!
//! What this model does **not** carry is as deliberate as what it does:
//!
//! - **Two pointer buttons, not three.** The observed pointer event has two button
//!   bits, six and seven of its second byte. The reference binding's public API names
//!   three buttons, but the third has never been seen on a wire, so no field here
//!   pretends to know it. Which physical button each observed bit is cannot be told
//!   from the capture either.
//! - **No wheel.** The reference API has a vertical and a horizontal wheel, and the
//!   pointer event has no field this model can identify as one: `[6..8]` is
//!   unmodelled, so this model has no wheel field and sends no scroll semantics.
//! - **Coordinates saturate at `0x7fff`.** A real peer maps `(0, 0)` to the top-left
//!   corner of a 1920×1080 display and both `0x7fff` and `0xffff` to its bottom-right
//!   corner, so [`KvmEvent::pointer`] clamps above
//!   [`KvmEvent::MAX_POINTER_COORDINATE`]. A decoded event keeps whatever the wire
//!   carried, above the scale included.
//! - **ASCII key codes only.** A captured key event carries the ASCII code of the
//!   character in one byte. Modifiers and arrows were not captured and are not
//!   represented.
//!
//! Those gaps are recorded as open in `docs/protocol/kvm.md` §2.

/// The pointer buttons a remote-input pointer event reports.
///
/// The two booleans are the two button bits of the event's second byte, in bit
/// order: [`KvmButtons::first`] is bit 6 (`0x40`) and [`KvmButtons::second`] is bit
/// 7 (`0x80`). The capture shows only those two bits and cannot say which physical
/// button either one is, so the fields are named for the observed bits rather than
/// for guesses about the hardware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KvmButtons {
    /// The button carried by bit 6 of the event's button byte (`0x40`).
    pub first: bool,

    /// The button carried by bit 7 of the event's button byte (`0x80`).
    pub second: bool,
}

impl KvmButtons {
    /// Neither button held.
    pub const NONE: Self = Self {
        first: false,
        second: false,
    };

    /// Both observed buttons held.
    pub const BOTH: Self = Self {
        first: true,
        second: true,
    };

    /// The buttons in the wire's button byte: bit 6 is [`KvmButtons::first`] and bit
    /// 7 is [`KvmButtons::second`].
    ///
    /// Bits other than the two the capture showed are not represented by this type
    /// and are reported as zero.
    pub const fn bits(self) -> u8 {
        let mut bits = 0u8;

        if self.first {
            bits |= 0x40;
        }

        if self.second {
            bits |= 0x80;
        }

        bits
    }

    /// The two observed buttons of one button byte. Bits the capture did not show
    /// are ignored.
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            first: bits & 0x40 != 0,
            second: bits & 0x80 != 0,
        }
    }

    /// Whether either observed button is held.
    pub const fn is_empty(self) -> bool {
        !self.first && !self.second
    }
}

/// One remote keyboard or pointer event.
///
/// The wire form of each variant is fixed by `docs/protocol/kvm.md` §6: a pointer
/// event is ten bytes and a key event is nine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KvmEvent {
    /// The pointer moved, with the buttons it reports at the same time.
    Pointer {
        /// The horizontal position on the wire's scale, `0..=0x7fff`.
        ///
        /// The wire carries it as a little-endian `u16` at `[4..6]`; a verified real
        /// peer maps `0` to the left edge of its display and saturates at `0x7fff` on
        /// the right edge (`docs/protocol/kvm.md` §12). [`KvmEvent::pointer`] clamps a
        /// larger value to [`KvmEvent::MAX_POINTER_COORDINATE`]; a decoded event keeps
        /// every `u16` the wire carried.
        x: u16,

        /// The vertical position on the wire's scale, `0..=0x7fff`.
        ///
        /// The wire carries it as a little-endian `u16` at `[8..10]`, not at `[6..8]`:
        /// the earlier reading that put y at `[6..8]` is wrong, and `[6..8]` is
        /// unmodelled. The range and the saturation are the same as x's.
        y: u16,

        /// The buttons held while the pointer is at this position.
        buttons: KvmButtons,
    },

    /// A key was pressed or released.
    Key {
        /// The key's ASCII code, such as `0x61` for `a` and `0x20` for space.
        ///
        /// Only ASCII codes have been observed; a non-ASCII key would be reported
        /// with whatever byte the wire carried, but its meaning is not known.
        code: u8,

        /// `true` while the key is held, `false` on its release.
        pressed: bool,
    },
}

impl KvmEvent {
    /// The largest coordinate a pointer event can carry: `0x7fff` (`32767`).
    ///
    /// This is the wire's own saturating maximum, not a `u16` limit. A verified real
    /// peer put the pointer at the bottom-right corner of a 1920×1080 display for
    /// `(0x7fff, 0x7fff)` and left it there for `(0xffff, 0xffff)`
    /// (`docs/protocol/kvm.md` §12), so [`KvmEvent::pointer`] clamps to this value and
    /// nothing above it means anything further.
    pub const MAX_POINTER_COORDINATE: u16 = 0x7fff;

    /// One coordinate clamped to the wire's saturating scale.
    const fn clamp_coordinate(value: u16) -> u16 {
        if value > Self::MAX_POINTER_COORDINATE {
            Self::MAX_POINTER_COORDINATE
        } else {
            value
        }
    }

    /// Builds a pointer event at a position with the buttons held there.
    ///
    /// `x` and `y` are clamped to `0..=0x7fff`, because the verified wire scale
    /// saturates at [`KvmEvent::MAX_POINTER_COORDINATE`]; a value inside the range is
    /// kept unchanged.
    pub const fn pointer(x: u16, y: u16, buttons: KvmButtons) -> Self {
        Self::Pointer {
            x: Self::clamp_coordinate(x),
            y: Self::clamp_coordinate(y),
            buttons,
        }
    }

    /// Builds a key press or release.
    pub const fn key(code: u8, pressed: bool) -> Self {
        Self::Key { code, pressed }
    }

    /// The position and buttons, when this is a pointer event.
    pub const fn as_pointer(&self) -> Option<(u16, u16, KvmButtons)> {
        match self {
            Self::Pointer { x, y, buttons } => Some((*x, *y, *buttons)),
            Self::Key { .. } => None,
        }
    }

    /// The key and whether it is held, when this is a key event.
    pub const fn as_key(&self) -> Option<(u8, bool)> {
        match self {
            Self::Key { code, pressed } => Some((*code, *pressed)),
            Self::Pointer { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_bits_are_the_two_the_capture_showed() {
        assert_eq!(KvmButtons::NONE.bits(), 0x00);
        assert_eq!(KvmButtons::from_bits(0x40).bits(), 0x40);
        assert_eq!(KvmButtons::from_bits(0x80).bits(), 0x80);
        assert_eq!(KvmButtons::from_bits(0xc0).bits(), 0xc0);
        assert_eq!(KvmButtons::BOTH.bits(), 0xc0);
        assert!(KvmButtons::from_bits(0xc0).first);
        assert!(KvmButtons::from_bits(0xc0).second);
        assert!(KvmButtons::NONE.is_empty());
        assert!(!KvmButtons::BOTH.is_empty());

        // Bits outside the observed pair are not part of this model.
        assert_eq!(KvmButtons::from_bits(0xff).bits(), 0xc0);
    }

    #[test]
    fn the_pointer_constructor_clamps_to_the_saturating_scale() {
        assert_eq!(KvmEvent::MAX_POINTER_COORDINATE, 0x7fff);

        // Both endpoints and an ordinary position are kept exactly.
        for (x, y) in [(0, 0), (0x7fff, 0x7fff), (1_234, 4_567), (0x1234, 0x4abc)] {
            let event = KvmEvent::pointer(x, y, KvmButtons::NONE);

            assert_eq!(event.as_pointer(), Some((x, y, KvmButtons::NONE)));
        }

        // Above the scale both axes saturate, which is what a verified real peer does
        // with (0xffff, 0xffff); the raw variant still holds what it is given.
        let clamped = KvmEvent::pointer(0x8000, u16::MAX, KvmButtons::NONE);

        assert_eq!(
            clamped.as_pointer(),
            Some((0x7fff, 0x7fff, KvmButtons::NONE))
        );
        assert_eq!(
            KvmEvent::pointer(0x1234, 0xabcd, KvmButtons::NONE).as_pointer(),
            Some((0x1234, 0x7fff, KvmButtons::NONE))
        );
    }

    #[test]
    fn an_event_reports_its_own_kind() {
        let pointer = KvmEvent::pointer(1, 2, KvmButtons::BOTH);
        let key = KvmEvent::key(0x61, true);

        assert_eq!(pointer.as_pointer(), Some((1, 2, KvmButtons::BOTH)));
        assert_eq!(pointer.as_key(), None);
        assert_eq!(key.as_key(), Some((0x61, true)));
        assert_eq!(key.as_pointer(), None);
    }
}
