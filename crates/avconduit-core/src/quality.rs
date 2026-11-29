//! Which of the two video streams a receiver asks a source for.

use core::cmp::Ordering;
use core::fmt;

/// One of the two streams a source can encode.
///
/// `control.md` §3.7 names them `high`, the full-resolution stream, and `low`, the
/// proxy; the video extension header of `video.md` §3.2 carries the same distinction
/// in its `stream` field, one for the full stream and zero for the reduced one.
///
/// A source has one encoder and writes one picture to every session, so a source
/// serving several receivers cannot give each the stream it asked for: it serves the
/// **lowest** quality any of its sessions requested. One `Reduced` request therefore
/// switches every session to the reduced stream, and the source returns to `Full`
/// when the last session that asked for `Reduced` leaves. [`Ord`] spells the order
/// out: `Reduced` is lower than `Full`.
///
/// A source that does not change quality simply leaves every session on `Full`, which
/// is also the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StreamQuality {
    /// The full-resolution stream: quality name `high`, header `stream` one.
    #[default]
    Full,
    /// The reduced stream: half the width and half the height of the caller's frame,
    /// encoded at a lower quality: quality name `low`, header `stream` zero.
    Reduced,
}

impl StreamQuality {
    /// The `quality` attribute value a request carries (`control.md` §3.7).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "high",
            Self::Reduced => "low",
        }
    }

    /// Reads a `quality` attribute value; anything else is not a stream this layer
    /// knows (`control.md` §3.7).
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "high" => Some(Self::Full),
            "low" => Some(Self::Reduced),
            _ => None,
        }
    }

    /// The value of the picture extension header's `stream` field (`video.md` §3.2).
    ///
    /// One is the full-quality stream and zero the reduced one.
    #[must_use]
    pub const fn stream_code(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Reduced => 0,
        }
    }

    /// Whether this is the full-resolution stream.
    #[must_use]
    pub const fn is_full(self) -> bool {
        matches!(self, Self::Full)
    }

    /// The picture size this stream carries for a caller's `width` × `height` frame.
    ///
    /// The full stream keeps the caller's size; the reduced stream is exactly half the
    /// width and half the height, rounded down. A frame smaller than two pixels in
    /// either direction therefore has no reduced form and its reduced size is zero in
    /// that direction.
    #[must_use]
    pub const fn size_for(self, width: u32, height: u32) -> (u32, u32) {
        match self {
            Self::Full => (width, height),
            Self::Reduced => (width / 2, height / 2),
        }
    }

    /// Where this quality sits in the order the source's policy uses.
    const fn rank(self) -> u8 {
        match self {
            Self::Reduced => 0,
            Self::Full => 1,
        }
    }
}

impl PartialOrd for StreamQuality {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for StreamQuality {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl fmt::Display for StreamQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_names_round_trip() {
        assert_eq!(StreamQuality::Full.as_str(), "high");
        assert_eq!(StreamQuality::Reduced.as_str(), "low");
        assert_eq!(StreamQuality::from_wire("high"), Some(StreamQuality::Full));
        assert_eq!(
            StreamQuality::from_wire("low"),
            Some(StreamQuality::Reduced)
        );
        assert_eq!(StreamQuality::from_wire("medium"), None);
    }

    #[test]
    fn the_header_code_is_the_documented_one() {
        assert_eq!(StreamQuality::Full.stream_code(), 1);
        assert_eq!(StreamQuality::Reduced.stream_code(), 0);
        assert!(StreamQuality::Full.is_full());
        assert!(!StreamQuality::Reduced.is_full());
    }

    #[test]
    fn the_reduced_stream_is_half_the_caller_size() {
        assert_eq!(StreamQuality::Full.size_for(1280, 720), (1280, 720));
        assert_eq!(StreamQuality::Reduced.size_for(1280, 720), (640, 360));
        assert_eq!(StreamQuality::Reduced.size_for(65, 17), (32, 8));
        assert_eq!(StreamQuality::Reduced.size_for(1, 1), (0, 0));
    }

    #[test]
    fn reduced_is_the_lower_quality() {
        assert!(StreamQuality::Reduced < StreamQuality::Full);
        assert_eq!(
            [StreamQuality::Full, StreamQuality::Reduced]
                .into_iter()
                .min(),
            Some(StreamQuality::Reduced)
        );
        assert_eq!(StreamQuality::default(), StreamQuality::Full);
    }
}
