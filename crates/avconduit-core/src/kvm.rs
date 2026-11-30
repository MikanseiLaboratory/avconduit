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
//!   capture has not separated the pointer event's sixth and seventh bytes from the
//!   position, so this model has no wheel field and sends no scroll semantics.
//! - **ASCII key codes only.** A captured key event carries the ASCII code of the
//!   character in one byte. Modifiers and arrows were not captured and are not
//!   represented.
//!
//! Those three gaps are recorded as open in `docs/protocol/kvm.md` §2.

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
        /// The horizontal position, normalised to `0..=65535`.
        x: u16,

        /// The vertical position, normalised to `0..=65535`.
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
    /// Builds a pointer event at a normalised position with the buttons held there.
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
    fn an_event_reports_its_own_kind() {
        let pointer = KvmEvent::pointer(1, 2, KvmButtons::BOTH);
        let key = KvmEvent::key(0x61, true);

        assert_eq!(pointer.as_pointer(), Some((1, 2, KvmButtons::BOTH)));
        assert_eq!(pointer.as_key(), None);
        assert_eq!(key.as_key(), Some((0x61, true)));
        assert_eq!(key.as_pointer(), None);
    }
}
