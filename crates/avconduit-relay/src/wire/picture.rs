//! The 56-byte video extension header, plus per-frame metadata.
//!
//! See `docs/protocol/video.md` §3.2. The tag in this header, not anything in the
//! payload, decides the layout and whether the payload is a picture at all.

use avconduit_core::ConduitError;

use super::layout::Layout;
use super::{read_f32, read_i64, read_u32};

/// Length of the fixed part of the video extension header.
pub const FIXED_LEN: usize = 56;

/// Offset of the metadata inside the header.
pub const METADATA_OFFSET: usize = FIXED_LEN;

/// Which lines of the frame a picture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    /// A whole frame.
    Progressive,
    /// The even lines of a frame.
    First,
    /// The odd lines of a frame.
    Second,
    /// Accepted by the header but refused for coded pictures.
    Unspecified,
}

impl Field {
    /// The value on the wire.
    pub const fn code(self) -> u32 {
        match self {
            Self::Progressive => 0,
            Self::First => 1,
            Self::Second => 2,
            Self::Unspecified => 3,
        }
    }

    /// Reads a value; anything above three is not a field position.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Progressive),
            1 => Some(Self::First),
            2 => Some(Self::Second),
            3 => Some(Self::Unspecified),
            _ => None,
        }
    }

    /// Whether this is a whole frame.
    pub const fn is_progressive(self) -> bool {
        matches!(self, Self::Progressive)
    }
}

/// The extension header of a picture container.
#[derive(Clone, Debug, PartialEq)]
pub struct PictureHeader {
    /// The layout the payload uses.
    pub layout: Layout,
    /// Width in pixels.
    pub width: u32,
    /// Height of this picture: the frame height, or the field height.
    pub height: u32,
    /// Frame-rate numerator.
    pub fps_numerator: u32,
    /// Frame-rate denominator.
    pub fps_denominator: u32,
    /// Display aspect ratio.
    pub display_aspect: f32,
    /// Which lines this picture holds.
    pub field: Field,
    /// One for the full-quality stream, zero for the reduced one.
    pub stream: u32,
    /// Source timecode in units of 100 ns.
    pub timecode: i64,
    /// Source timestamp in units of 100 ns since the Unix epoch.
    pub timestamp: i64,
    /// Per-frame metadata; empty when the sender supplies none.
    pub metadata: String,
}

impl PictureHeader {
    /// Parses an extension header.
    ///
    /// The metadata runs from byte 56 to the first NUL, or to the end of the
    /// buffer when no NUL is present.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the buffer is shorter than the fixed
    /// header, the tag names no layout this crate handles, a dimension is zero,
    /// the field value is above three, or the metadata is not UTF-8.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConduitError> {
        if bytes.len() < FIXED_LEN {
            return Err(ConduitError::Invalid(
                "picture header is shorter than its fixed part",
            ));
        }

        let layout = Layout::from_tag(&bytes[0..4]).ok_or(ConduitError::Invalid(
            "picture tag is not one this build handles",
        ))?;

        let width = read_u32(bytes, 4);
        let height = read_u32(bytes, 8);

        if width == 0 || height == 0 {
            return Err(ConduitError::Invalid("picture has a zero dimension"));
        }

        let field = Field::from_code(read_u32(bytes, 24)).ok_or(ConduitError::Invalid(
            "picture field position is out of range",
        ))?;

        let tail = &bytes[METADATA_OFFSET..];
        let end = tail
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(tail.len());
        let metadata = core::str::from_utf8(&tail[..end])
            .map_err(|_| ConduitError::Invalid("picture metadata is not UTF-8"))?;

        Ok(Self {
            layout,
            width,
            height,
            fps_numerator: read_u32(bytes, 12),
            fps_denominator: read_u32(bytes, 16),
            display_aspect: read_f32(bytes, 20),
            field,
            stream: read_u32(bytes, 28),
            timecode: read_i64(bytes, 40),
            timestamp: read_i64(bytes, 48),
            metadata: metadata.into(),
        })
    }

    /// Writes the header, metadata included, with a terminating NUL.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0u8; FIXED_LEN + self.metadata.len() + 1];

        out[0..4].copy_from_slice(&self.layout.tag());
        out[4..8].copy_from_slice(&self.width.to_le_bytes());
        out[8..12].copy_from_slice(&self.height.to_le_bytes());
        out[12..16].copy_from_slice(&self.fps_numerator.to_le_bytes());
        out[16..20].copy_from_slice(&self.fps_denominator.to_le_bytes());
        out[20..24].copy_from_slice(&self.display_aspect.to_le_bytes());
        out[24..28].copy_from_slice(&self.field.code().to_le_bytes());
        out[28..32].copy_from_slice(&self.stream.to_le_bytes());
        // Bytes 32..40 are reserved: they are written as zeros and ignored.
        out[40..48].copy_from_slice(&self.timecode.to_le_bytes());
        out[48..56].copy_from_slice(&self.timestamp.to_le_bytes());
        out[METADATA_OFFSET..METADATA_OFFSET + self.metadata.len()]
            .copy_from_slice(self.metadata.as_bytes());

        out
    }

    /// Frames per second as a float, when the denominator is usable.
    pub fn frame_rate(&self) -> Option<f32> {
        if self.fps_denominator == 0 {
            return None;
        }

        Some(self.fps_numerator as f32 / self.fps_denominator as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> PictureHeader {
        PictureHeader {
            layout: Layout::Shq2,
            width: 1280,
            height: 720,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field: Field::Progressive,
            stream: 1,
            timecode: 3_600_000_000,
            timestamp: 1_700_000_000_000_000,
            metadata: String::new(),
        }
    }

    #[test]
    fn round_trips_with_metadata() {
        let original = PictureHeader {
            metadata: "<ndi_color_info transfer=\"bt_709\"/>".to_owned(),
            ..header()
        };

        let parsed = PictureHeader::parse(&original.encode()).expect("parse");

        assert_eq!(parsed, original);
    }

    #[test]
    fn writes_the_documented_offsets() {
        let bytes = header().encode();

        assert_eq!(&bytes[0..4], b"SHQ2");
        assert_eq!(&bytes[4..8], &1280u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &720u32.to_le_bytes());
        assert_eq!(&bytes[12..16], &30_000u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &1001u32.to_le_bytes());
        assert_eq!(&bytes[24..28], &0u32.to_le_bytes());
        assert_eq!(&bytes[28..32], &1u32.to_le_bytes());
        assert_eq!(&bytes[40..48], &3_600_000_000i64.to_le_bytes());
        assert_eq!(&bytes[48..56], &1_700_000_000_000_000i64.to_le_bytes());
    }

    #[test]
    fn metadata_may_run_to_the_end() {
        let mut bytes = header().encode();
        bytes.pop(); // lose the NUL
        bytes.extend_from_slice(b"<tally/>");

        assert_eq!(
            PictureHeader::parse(&bytes).expect("parse").metadata,
            "<tally/>"
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert!(PictureHeader::parse(&[0u8; 55]).is_err());

        let mut bytes = header().encode();
        bytes[0..4].copy_from_slice(b"XXXX");

        assert!(PictureHeader::parse(&bytes).is_err());

        let mut bytes = header().encode();
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());

        assert!(PictureHeader::parse(&bytes).is_err());

        let mut bytes = header().encode();
        bytes[24..28].copy_from_slice(&4u32.to_le_bytes());

        assert!(PictureHeader::parse(&bytes).is_err());
    }

    #[test]
    fn reports_the_frame_rate() {
        assert!((header().frame_rate().expect("rate") - 29.97).abs() < 0.01);

        assert_eq!(
            PictureHeader {
                fps_denominator: 0,
                ..header()
            }
            .frame_rate(),
            None
        );
    }
}
