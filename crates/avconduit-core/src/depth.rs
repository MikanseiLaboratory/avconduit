//! The source depth a picture declares (`video.md` §2.3, §2.4).
//!
//! A picture is reconstructed at eight bits per sample whether or not its source had
//! more, so the depth a source worked in cannot be read back out of the samples. It is
//! stated beside the colour space instead: §2.3 fixes the four declared depths, and
//! §2.4 gives the attribute of the colour description's companion element that carries
//! the chosen one. [`BitDepth`] is that value.
//!
//! The depth is a statement about the source, not a change to the picture here: this
//! library converts every picture to 8-bit RGBA, so a picture whose source was 10-bit
//! arrives with the depth its source declared and the bytes the conversion produces.

use core::fmt;

/// How many bits per sample a picture's source declared (`video.md` §2.3).
///
/// Only these four depths are declared on the wire. A description that says nothing
/// means [`BitDepth::Eight`], the depth a reconstructed picture always has, and a value
/// the documents do not list is read as that default too, so an unfamiliar peer never
/// costs a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BitDepth {
    /// Eight bits per sample; the documented default.
    #[default]
    Eight,
    /// Ten bits per sample.
    Ten,
    /// Twelve bits per sample.
    Twelve,
    /// Sixteen bits per sample.
    Sixteen,
}

impl BitDepth {
    /// The depth a picture has when its metadata states none (`video.md` §2.3).
    pub const DEFAULT: Self = Self::Eight;

    /// The number of bits per sample.
    pub const fn bits(self) -> u32 {
        match self {
            Self::Eight => 8,
            Self::Ten => 10,
            Self::Twelve => 12,
            Self::Sixteen => 16,
        }
    }

    /// The value this depth has on the wire.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Eight => "8",
            Self::Ten => "10",
            Self::Twelve => "12",
            Self::Sixteen => "16",
        }
    }

    /// Reads a wire value, or `None` when the documents do not list it.
    ///
    /// The reader turns `None` into the documented [`BitDepth::DEFAULT`] and logs it, the
    /// same way it reads a description that states no depth at all, so an unknown value
    /// never fails the picture (`video.md` §2.3, §2.4).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "8" => Some(Self::Eight),
            "10" => Some(Self::Ten),
            "12" => Some(Self::Twelve),
            "16" => Some(Self::Sixteen),
            _ => None,
        }
    }
}

impl fmt::Display for BitDepth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str((*self).wire_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four depths of §2.3, with the decimal value the wire carries.
    #[test]
    fn the_documented_depths_have_the_documented_values_and_names() {
        let depths = [
            (BitDepth::Eight, 8, "8"),
            (BitDepth::Ten, 10, "10"),
            (BitDepth::Twelve, 12, "12"),
            (BitDepth::Sixteen, 16, "16"),
        ];

        for (depth, bits, name) in depths {
            assert_eq!(depth.bits(), bits);
            assert_eq!(depth.wire_name(), name);
            assert_eq!(BitDepth::from_name(name), Some(depth));
        }
    }

    /// `video.md` §2.3: 8 is the default, and a picture that states nothing has it.
    #[test]
    fn the_documented_default_is_eight_bits() {
        assert_eq!(BitDepth::default(), BitDepth::Eight);
        assert_eq!(BitDepth::DEFAULT, BitDepth::Eight);
        assert_eq!(BitDepth::DEFAULT.bits(), 8);
    }

    /// A value the documents do not list is refused, which is what lets the reader fall
    /// back to the documented default and say so rather than failing the picture.
    #[test]
    fn an_unknown_depth_is_not_accepted() {
        for name in ["", "9", "24", "8.0", "eight", " 10", "16 "] {
            assert_eq!(BitDepth::from_name(name), None, "{name:?}");
        }
    }
}
