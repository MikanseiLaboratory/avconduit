//! The set of media kinds a source or destination carries.

use core::fmt;
use core::ops::{BitAnd, BitOr, BitOrAssign};

/// Which media a source or destination carries.
///
/// A small bitset, so it stays `Copy` and can be stored in plain fields.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Kinds(u8);

impl Kinds {
    /// Video.
    pub const VIDEO: Self = Self(0b001);
    /// Audio.
    pub const AUDIO: Self = Self(0b010);
    /// Metadata such as tally and titles.
    pub const METADATA: Self = Self(0b100);

    /// No media at all.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Video only.
    pub const fn video() -> Self {
        Self::VIDEO
    }

    /// Builds a value from raw bits; unknown bits are dropped.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 0b111)
    }

    /// The raw bits.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether no kind is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether any kind is shared.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Whether every kind of `other` is included.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union of both sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for Kinds {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Kinds {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Kinds {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl fmt::Debug for Kinds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Kinds({self})")
    }
}

impl fmt::Display for Kinds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }

        let mut first = true;
        for (kind, name) in [
            (Self::VIDEO, "video"),
            (Self::AUDIO, "audio"),
            (Self::METADATA, "metadata"),
        ] {
            if self.intersects(kind) {
                if !first {
                    f.write_str("|")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Kinds;

    #[test]
    fn combines_and_reports() {
        let kinds = Kinds::VIDEO | Kinds::AUDIO;

        assert!(kinds.contains(Kinds::VIDEO));
        assert!(kinds.intersects(Kinds::AUDIO));
        assert!(!kinds.contains(Kinds::METADATA));
        assert_eq!(kinds.to_string(), "video|audio");
        assert_eq!(Kinds::empty().to_string(), "none");
    }
}
