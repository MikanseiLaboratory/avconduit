//! The 12-byte container header.
//!
//! One container carries control, metadata, audio or video; the kind word says
//! which. See `docs/protocol/control.md` §3 and `docs/protocol/video.md` §3.1.

use avconduit_core::ConduitError;

use super::{read_u16, read_u32};

/// Length of the fixed container header.
pub const HEADER_LEN: usize = 12;

/// Set in the kind word when the body has been scrambled in place.
pub const SCRAMBLED: u16 = 0x8000;

/// The bits of the kind word that hold the kind.
pub const KIND_MASK: u16 = 0x7FFF;

/// What one container carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Session control messages.
    Control,
    /// Metadata such as tally and titles.
    Metadata,
    /// A block of audio.
    Audio,
    /// One coded picture.
    Video,
}

impl Kind {
    /// The value carried in the kind word.
    pub const fn code(self) -> u16 {
        match self {
            Self::Control => 1,
            Self::Metadata => 3,
            Self::Audio => 5,
            Self::Video => 7,
        }
    }

    /// Reads a kind from the low bits of the kind word.
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::Control),
            3 => Some(Self::Metadata),
            5 => Some(Self::Audio),
            7 => Some(Self::Video),
            _ => None,
        }
    }
}

/// The fixed part of every container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// What the body carries.
    pub kind: Kind,
    /// Container format version.
    pub version: u16,
    /// Whether the body was scrambled before it was sent.
    pub scrambled: bool,
    /// Length of the extension header that follows this one.
    pub header_len: u32,
    /// Length of the payload that follows the extension header.
    pub data_len: u32,
}

impl FrameHeader {
    /// Parses the fixed header from the first twelve bytes of a container.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the buffer is shorter than twelve
    /// bytes or the kind word names no kind this crate handles.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConduitError> {
        if bytes.len() < HEADER_LEN {
            return Err(ConduitError::Invalid(
                "container is shorter than its header",
            ));
        }

        let raw = read_u16(bytes, 0);
        let kind = Kind::from_code(raw & KIND_MASK).ok_or(ConduitError::Invalid(
            "container kind is not one this build handles",
        ))?;

        Ok(Self {
            kind,
            version: read_u16(bytes, 2),
            scrambled: raw & SCRAMBLED != 0,
            header_len: read_u32(bytes, 4),
            data_len: read_u32(bytes, 8),
        })
    }

    /// Writes the fixed header.
    #[must_use]
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        let kind = self.kind.code() | if self.scrambled { SCRAMBLED } else { 0 };

        out[0..2].copy_from_slice(&kind.to_le_bytes());
        out[2..4].copy_from_slice(&self.version.to_le_bytes());
        out[4..8].copy_from_slice(&self.header_len.to_le_bytes());
        out[8..12].copy_from_slice(&self.data_len.to_le_bytes());

        out
    }

    /// The whole container's length, when it fits in memory.
    pub fn total_len(&self) -> Option<usize> {
        HEADER_LEN
            .checked_add(self.header_len as usize)?
            .checked_add(self.data_len as usize)
    }

    /// The range of the extension header inside a container of this shape.
    pub fn header_range(&self) -> Option<core::ops::Range<usize>> {
        let start = HEADER_LEN;
        let end = start.checked_add(self.header_len as usize)?;

        Some(start..end)
    }

    /// The range of the payload inside a container of this shape.
    pub fn payload_range(&self) -> Option<core::ops::Range<usize>> {
        let start = HEADER_LEN.checked_add(self.header_len as usize)?;
        let end = start.checked_add(self.data_len as usize)?;

        Some(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: Kind, header_len: u32, data_len: u32) -> FrameHeader {
        FrameHeader {
            kind,
            version: 2,
            scrambled: false,
            header_len,
            data_len,
        }
    }

    #[test]
    fn kinds_have_the_documented_codes() {
        assert_eq!(Kind::Control.code(), 1);
        assert_eq!(Kind::Metadata.code(), 3);
        assert_eq!(Kind::Audio.code(), 5);
        assert_eq!(Kind::Video.code(), 7);
    }

    #[test]
    fn encodes_the_documented_offsets() {
        let bytes = header(Kind::Video, 0x40, 0x1234).encode();

        assert_eq!(&bytes[0..2], &7u16.to_le_bytes());
        assert_eq!(&bytes[2..4], &2u16.to_le_bytes());
        assert_eq!(&bytes[4..8], &0x40u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &0x1234u32.to_le_bytes());
    }

    #[test]
    fn round_trips_every_kind() {
        for kind in [Kind::Control, Kind::Metadata, Kind::Audio, Kind::Video] {
            let original = FrameHeader {
                scrambled: true,
                ..header(kind, 56, 1000)
            };

            let parsed = FrameHeader::parse(&original.encode()).expect("parse");

            assert_eq!(parsed, original);
        }
    }

    #[test]
    fn scrambles_only_the_high_bit_of_the_kind_word() {
        let bytes = FrameHeader {
            scrambled: true,
            ..header(Kind::Audio, 0, 0)
        }
        .encode();

        assert_eq!(read_u16(&bytes, 0), 0x8005);
        assert!(FrameHeader::parse(&bytes).expect("parse").scrambled);
    }

    #[test]
    fn rejects_short_and_unknown() {
        assert!(FrameHeader::parse(&[0u8; 11]).is_err());

        let mut bytes = header(Kind::Video, 0, 0).encode();
        bytes[0..2].copy_from_slice(&9u16.to_le_bytes());

        assert!(FrameHeader::parse(&bytes).is_err());
    }

    #[test]
    fn computes_the_container_ranges() {
        let header = header(Kind::Video, 56, 100);

        assert_eq!(header.total_len(), Some(12 + 56 + 100));
        assert_eq!(header.header_range(), Some(12..68));
        assert_eq!(header.payload_range(), Some(68..168));
    }
}
