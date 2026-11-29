//! The 32-byte audio extension header and the limits of `audio.md` §3.5.
//!
//! See `docs/protocol/audio.md` §3.2 and §3.5. The codec tag in this header, not
//! anything in the payload, selects the format of the bytes that follow; the
//! compressed tag is a four-byte code rather than printable text.

use avconduit_core::ConduitError;

use super::{read_i64, read_u32};

/// Length of the fixed part of the audio extension header (§3.2).
pub const FIXED_LEN: usize = 32;

/// The codec tag of the standard block-scaled payload (§3.2).
pub const FOURCC_FOWT: [u8; 4] = *b"fowt";

/// The codec tag of the lossless float payload (§3.2).
pub const FOURCC_IDF3: [u8; 4] = *b"IDF3";

/// The codec tag of a compressed AAC payload (§3.2).
pub const FOURCC_AAC: [u8; 4] = [0xFF, 0x00, 0x00, 0x00];

/// Samples per channel allowed in one block (§3.5).
pub const MAX_SAMPLES: u32 = 1 << 18;

/// Samples in one block across every channel (§3.5).
pub const MAX_TOTAL: u32 = 1 << 22;

/// Channels allowed before any allocation (§3.5).
pub const MAX_CHANNELS: u32 = 1024;

/// Lowest accepted sample rate (§3.5).
pub const MIN_RATE: u32 = 8_000;

/// Highest accepted sample rate (§3.5).
pub const MAX_RATE: u32 = 384_000;

/// The extension header that precedes one audio payload (§3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioHeader {
    /// The codec tag selecting the payload format.
    pub fourcc: [u8; 4],
    /// Sample frames in this block, per channel.
    pub samples: u32,
    /// Channels carried.
    pub channels: u32,
    /// Sample rate in hertz.
    pub rate: u32,
    /// Source timecode in units of 100 ns.
    pub timecode: i64,
    /// Source timestamp in units of 100 ns since the Unix epoch.
    pub timestamp: i64,
    /// Optional per-block metadata, up to the first NUL.
    pub metadata: String,
}

impl AudioHeader {
    /// The header for a standard block-scaled block.
    pub fn fowt(samples: u32, channels: u32, rate: u32) -> Self {
        Self {
            fourcc: FOURCC_FOWT,
            samples,
            channels,
            rate,
            timecode: 0,
            timestamp: 0,
            metadata: String::new(),
        }
    }

    /// Whether the payload is the standard block-scaled format.
    pub fn is_block_scaled(&self) -> bool {
        self.fourcc == FOURCC_FOWT
    }

    /// Reads an extension header.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the buffer is shorter than the fixed
    /// part, the geometry breaks the limits of §3.5, or the metadata is not UTF-8.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConduitError> {
        if bytes.len() < FIXED_LEN {
            return Err(ConduitError::Invalid(
                "audio header is shorter than its fixed part (audio.md §3.2)",
            ));
        }

        let mut fourcc = [0u8; 4];
        fourcc.copy_from_slice(&bytes[0..4]);

        let header = Self {
            fourcc,
            samples: read_u32(bytes, 4),
            channels: read_u32(bytes, 8),
            rate: read_u32(bytes, 12),
            timecode: read_i64(bytes, 16),
            timestamp: read_i64(bytes, 24),
            metadata: String::new(),
        };

        header.check()?;

        let tail = &bytes[FIXED_LEN..];
        let end = tail
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(tail.len());
        let metadata = core::str::from_utf8(&tail[..end])
            .map_err(|_| ConduitError::Invalid("audio metadata is not UTF-8 (audio.md §3.2)"))?;

        Ok(Self {
            metadata: metadata.into(),
            ..header
        })
    }

    /// Writes the header, metadata included, with a terminating NUL.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0u8; FIXED_LEN + self.metadata.len() + 1];

        out[0..4].copy_from_slice(&self.fourcc);
        out[4..8].copy_from_slice(&self.samples.to_le_bytes());
        out[8..12].copy_from_slice(&self.channels.to_le_bytes());
        out[12..16].copy_from_slice(&self.rate.to_le_bytes());
        out[16..24].copy_from_slice(&self.timecode.to_le_bytes());
        out[24..32].copy_from_slice(&self.timestamp.to_le_bytes());
        out[FIXED_LEN..FIXED_LEN + self.metadata.len()].copy_from_slice(self.metadata.as_bytes());

        out
    }

    /// Rejects a geometry the decoder must not allocate for (§3.5).
    ///
    /// The sender calls this before it writes a header, so a block the receiver would
    /// refuse never reaches the wire.
    pub(crate) fn check(&self) -> Result<(), ConduitError> {
        if self.channels == 0 || self.channels > MAX_CHANNELS {
            return Err(ConduitError::Invalid(
                "audio channel count is outside the allowed range (audio.md §3.5)",
            ));
        }

        if self.samples > MAX_SAMPLES {
            return Err(ConduitError::Invalid(
                "audio block has more samples per channel than allowed (audio.md §3.5)",
            ));
        }

        if u64::from(self.channels) * u64::from(self.samples) > u64::from(MAX_TOTAL) {
            return Err(ConduitError::Invalid(
                "audio block has more samples in total than allowed (audio.md §3.5)",
            ));
        }

        if !(MIN_RATE..=MAX_RATE).contains(&self.rate) {
            return Err(ConduitError::Invalid(
                "audio sample rate is outside the allowed range (audio.md §3.5)",
            ));
        }

        Ok(())
    }
}
