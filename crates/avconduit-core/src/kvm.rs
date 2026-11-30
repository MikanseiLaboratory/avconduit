//! Remote keyboard and pointer input.
//!
//! These are the values a source receives from a receiver that is driving its
//! keyboard or pointer. They are transport-agnostic: the protocol that carries them
//! fixes their wire form, and this module only names what an event is.
//!
//! What this model does **not** carry is as deliberate as what it does:
//!
//! - **Two pointer buttons, not three.** The observed pointer event has two button
//!   bits, six and seven of its second byte. The reference binding's public API names
//!   three buttons, but the third has never been seen on a wire, so no field here
//!   pretends to know it. Which physical button each observed bit is cannot be told
//!   from the capture either.
//! - **No wheel.** The reference API has a vertical and a horizontal wheel; the
//!   pointer event's `[8..10]` field is constant in the live capture and could be a
//!   wheel, but its meaning is unknown, so this model has no wheel field and sends
//!   no scroll semantics.
//! - **Coordinates span the full sixteen-bit range.** A pointer position is
//!   `0..=65535` per axis. The live capture of a real client carries an x of 58,428,
//!   so there is no evidence of a narrower scale and nothing has to saturate.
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
        /// The horizontal position on the wire's scale, `0..=65535`.
        ///
        /// The wire carries a little-endian `u16`, and the live capture of a real
        /// client reaches 58,428 on this axis, so the whole sixteen-bit range is
        /// valid. [`KvmEvent::pointer`] and a decoded event both keep the value
        /// unchanged.
        x: u16,

        /// The vertical position on the wire's scale, `0..=65535`.
        ///
        /// The same range as the horizontal position: a decoded event keeps every
        /// `u16` exactly as the wire carried it.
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
    /// The largest coordinate a pointer event can carry: `u16::MAX` (`65535`).
    ///
    /// The live capture of a real client shows values across the sixteen-bit range
    /// (an x of 58,428 appears), so every `u16` is a valid wire coordinate and
    /// [`KvmEvent::pointer`] does not clamp. The constant names the wire's own
    /// maximum for callers that normalise a position themselves.
    pub const MAX_POINTER_COORDINATE: u16 = u16::MAX;

    /// Builds a pointer event at a position with the buttons held there.
    ///
    /// `x` and `y` are the wire's own little-endian `u16` coordinates; the capture
    /// shows the full `0..=65535` range, so every `u16` passes through unchanged.
    pub const fn pointer(x: u16, y: u16, buttons: KvmButtons) -> Self {
        Self::Pointer { x, y, buttons }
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
    fn the_pointer_constructor_keeps_the_full_sixteen_bit_range() {
        assert_eq!(KvmEvent::MAX_POINTER_COORDINATE, u16::MAX);

        // Both endpoints and the 58,428 a live capture reaches are valid wire
        // coordinates, so the constructor changes none of them.
        for (x, y) in [(0, 0), (0x7fff, 0x8000), (58_428, u16::MAX), (1_234, 4_567)] {
            let event = KvmEvent::pointer(x, y, KvmButtons::NONE);

            assert_eq!(event.as_pointer(), Some((x, y, KvmButtons::NONE)));
        }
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
