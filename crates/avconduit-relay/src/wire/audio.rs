//! The 32-byte audio extension header and the limits of `audio.md` §3.5.
//!
//! See `docs/protocol/audio.md` §3.2 and §3.5. The codec tag in this header, not
//! anything in the payload, selects the format of the bytes that follow; the
//! compressed tag is a four-byte code rather than printable text.
//!
//! The lossless float payload of §3.4 is encoded and decoded here, beside the header
//! whose tag selects it: its bitmap is a protocol layout, like the header itself.
//! The block-scaled payload of §3.3 lives in
//! [`session::audio`](crate::session::audio), which re-exports these two functions so
//! that both codecs are reachable from one place.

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

/// Bits in one word of the active-channel bitmap (§3.4).
const BITMAP_BITS: usize = 32;

/// Rejects a geometry the codecs must not allocate for (`audio.md` §3.5).
///
/// Every audio block is bounded by these limits, whichever payload its tag selects,
/// so the block-scaled codec and the lossless one share the check.
pub(crate) fn check_geometry(channels: usize, samples: usize) -> Result<(), ConduitError> {
    if channels == 0 || channels > MAX_CHANNELS as usize {
        return Err(ConduitError::Invalid(
            "audio channel count is outside the allowed range (audio.md §3.5)",
        ));
    }

    if samples > MAX_SAMPLES as usize {
        return Err(ConduitError::Invalid(
            "audio block has more samples per channel than allowed (audio.md §3.5)",
        ));
    }

    // Each factor is within its own limit above, so the product cannot overflow a
    // 32-bit `usize` before it is compared.
    if channels * samples > MAX_TOTAL as usize {
        return Err(ConduitError::Invalid(
            "audio block has more samples in total than allowed (audio.md §3.5)",
        ));
    }

    Ok(())
}

/// Encodes interleaved float samples as the lossless payload (`audio.md` §3.4).
///
/// `interleaved` holds `channels` samples per frame, frame after frame. The payload
/// is:
///
/// 1. `W = ceil(channels / 32)` little-endian 32-bit bitmap words, in which bit
///    `c % 32` of word `c / 32` says that channel `c` is present;
/// 2. every present channel's samples as little-endian 32-bit floats, channel after
///    channel, each channel written in full.
///
/// A channel is present unless **every** one of its samples is exactly `+0.0`.
/// `-0.0` and NaN have bit patterns other than zero, so they are present and are
/// written unchanged — which is what makes the round trip bit-exact. A silent
/// channel therefore costs no sample bytes, and the payload length is
/// `4·W + 4·P·samples` for `P` present channels.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the geometry breaks §3.5 or the buffer does
/// not hold `channels × samples` values.
pub fn encode_lossless(
    interleaved: &[f32],
    channels: usize,
    samples: usize,
) -> Result<Vec<u8>, ConduitError> {
    check_geometry(channels, samples)?;

    let expected = channels
        .checked_mul(samples)
        .ok_or(ConduitError::Invalid("audio block size overflows"))?;

    if interleaved.len() != expected {
        return Err(ConduitError::Invalid(
            "audio block length does not match its geometry",
        ));
    }

    let words = channels.div_ceil(BITMAP_BITS);
    let mut bitmap = vec![0u32; words];

    for channel in 0..channels {
        // Exactly `+0.0` is silent; `-0.0` and every NaN are sent (§3.4).
        let present =
            (0..samples).any(|frame| interleaved[frame * channels + channel].to_bits() != 0);

        if present {
            bitmap[channel / BITMAP_BITS] |= 1u32 << (channel % BITMAP_BITS);
        }
    }

    let present: Vec<usize> = (0..channels)
        .filter(|channel| bitmap[channel / BITMAP_BITS] & (1u32 << (channel % BITMAP_BITS)) != 0)
        .collect();

    // The payload is exactly `bitmap + present × samples` bytes, so it is allocated
    // once and written through fixed-size slots instead of extended sample by sample.
    let bitmap_bytes = 4 * words;
    let mut out = vec![0u8; bitmap_bytes + 4 * present.len() * samples];

    for (slot, word) in out[..bitmap_bytes]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&bitmap)
    {
        *slot = word.to_le_bytes();
    }

    let body = &mut out[bitmap_bytes..];

    if channels == 2 && present.len() == channels {
        // The common block: two present channels, so the interleaved input is two
        // stride-2 streams and the output is those two streams one after the other.
        // Reading whole frames and writing four-byte slots is the de-interleave.
        let (left, right) = body.split_at_mut(4 * samples);

        for ((left, right), frame) in left
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(right.as_chunks_mut::<4>().0.iter_mut())
            .zip(interleaved.as_chunks::<2>().0.iter())
        {
            *left = frame[0].to_le_bytes();
            *right = frame[1].to_le_bytes();
        }
    } else if !present.is_empty() {
        // Channel after channel: the payload is channel-major, so the input is read
        // with a stride and the output is written end to end.
        let slots = body.as_chunks_mut::<4>().0;
        let mut at = 0;

        for &channel in &present {
            for (slot, sample) in slots[at..at + samples]
                .iter_mut()
                .zip(interleaved.iter().skip(channel).step_by(channels))
            {
                *slot = sample.to_le_bytes();
            }

            at += samples;
        }
    }

    Ok(out)
}

/// Decodes the lossless payload back to interleaved float samples (`audio.md` §3.4).
///
/// A channel the bitmap leaves out comes back as `+0.0`; every channel it marks
/// present is read verbatim, so its samples — `-0.0` and NaN included — are the ones
/// the encoder was given.
///
/// The payload length must be exactly `4·W + 4·P·samples` for its own bitmap: the
/// length is content-defined, so a payload that does not match its bitmap is refused
/// rather than guessed at. Bits of the last word above channel `channels - 1` name no
/// channel and are ignored.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the geometry breaks §3.5, the payload is
/// shorter than its bitmap, or its length does not match the bitmap.
pub fn decode_lossless(
    payload: &[u8],
    channels: usize,
    samples: usize,
) -> Result<Vec<f32>, ConduitError> {
    check_geometry(channels, samples)?;

    let words = channels.div_ceil(BITMAP_BITS);
    let bitmap_bytes = words
        .checked_mul(4)
        .ok_or(ConduitError::Invalid("audio bitmap size overflows"))?;

    if payload.len() < bitmap_bytes {
        return Err(ConduitError::Invalid(
            "audio payload is shorter than its active-channel bitmap (audio.md §3.4)",
        ));
    }

    let mut present = Vec::with_capacity(channels);

    for channel in 0..channels {
        let word = read_u32(payload, (channel / BITMAP_BITS) * 4);

        if word & (1u32 << (channel % BITMAP_BITS)) != 0 {
            present.push(channel);
        }
    }

    let expected = bitmap_bytes
        .checked_add(
            present
                .len()
                .checked_mul(samples)
                .and_then(|count| count.checked_mul(4))
                .ok_or(ConduitError::Invalid("audio payload size overflows"))?,
        )
        .ok_or(ConduitError::Invalid("audio payload size overflows"))?;

    if payload.len() != expected {
        return Err(ConduitError::Invalid(
            "audio payload length does not match its active-channel bitmap (audio.md §3.4)",
        ));
    }

    let mut out = vec![0f32; channels * samples];

    // The payload's sample region is exactly `present × samples` four-byte words, so
    // it is read as fixed-size slots rather than assembled byte by byte.
    let body = payload[bitmap_bytes..].as_chunks::<4>().0;

    if channels == 2 && present.len() == channels {
        // The common block: two present channels, stored one after the other in the
        // payload and interleaved in the output.
        let (left, right) = body.split_at(samples);

        for ((left, right), frame) in left
            .iter()
            .zip(right.iter())
            .zip(out.as_chunks_mut::<2>().0.iter_mut())
        {
            frame[0] = f32::from_le_bytes(*left);
            frame[1] = f32::from_le_bytes(*right);
        }
    } else {
        let mut at = 0;

        for channel in &present {
            for frame in 0..samples {
                out[frame * channels + channel] = f32::from_le_bytes(body[at]);
                at += 1;
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The samples of `floats` as their wire bit patterns.
    ///
    /// IEEE equality cannot tell `-0.0` from `+0.0` and never equates a NaN with
    /// itself, so a bit-exact claim has to compare the patterns.
    fn bits(floats: &[f32]) -> Vec<u32> {
        floats.iter().map(|sample| sample.to_bits()).collect()
    }

    #[test]
    fn the_lossless_payload_round_trips_bit_for_bit() {
        let channels = 3;
        let samples = 16;
        let mut floats = Vec::with_capacity(channels * samples);

        for frame in 0..samples {
            // A signal of alternating sign, with a NaN where it can be sent.
            floats.push(if frame % 2 == 0 { 0.5 } else { -0.25 });
            // `-0.0` has a bit pattern, so it is present and must come back as itself.
            floats.push(-0.0);
            // The silent channel: all `+0.0`, so it costs no sample bytes at all.
            floats.push(0.0);
        }

        floats[0] = f32::from_bits(0x7fc0_1234);

        let payload = encode_lossless(&floats, channels, samples).expect("encode");

        // One bitmap word, and two present channels' samples: the silent third
        // channel is one bit in the bitmap and costs nothing else.
        assert_eq!(payload.len(), 4 + 4 * 2 * samples);
        assert_eq!(read_u32(&payload, 0), 0b011);

        let back = decode_lossless(&payload, channels, samples).expect("decode");

        assert_eq!(bits(&back), bits(&floats));
        assert_eq!(back[2].to_bits(), 0);
    }

    #[test]
    fn a_lossless_payload_that_disagrees_with_its_bitmap_is_refused() {
        let channels = 2;
        let samples = 8;
        let floats: Vec<f32> = (0..channels * samples)
            .map(|index| index as f32 / 8.0)
            .collect();

        let payload = encode_lossless(&floats, channels, samples).expect("encode");

        assert_eq!(payload.len(), 4 + 4 * channels * samples);
        assert!(decode_lossless(&payload, channels, samples).is_ok());

        // The same bytes under a bitmap that marks only one channel present: the
        // payload is one channel too long for what its bitmap claims.
        let mut one_present = payload.clone();
        one_present[0] = 0b01;

        assert!(decode_lossless(&one_present, channels, samples).is_err());

        // A bitmap that marks both present but carries one sample fewer.
        assert!(decode_lossless(&payload[..payload.len() - 4], channels, samples).is_err());

        // A payload shorter than the bitmap itself.
        assert!(decode_lossless(&payload[..3], channels, samples).is_err());
    }

    #[test]
    fn the_bitmap_has_one_word_per_thirty_two_channels() {
        let channels = 33;
        let samples = 1;
        let mut floats = vec![0.0f32; channels * samples];

        // Only channel 32 carries a sample, which puts it in the second word.
        floats[32] = 0.75;

        let payload = encode_lossless(&floats, channels, samples).expect("encode");

        assert_eq!(payload.len(), 8 + 4);
        assert_eq!(read_u32(&payload, 0), 0);
        assert_eq!(read_u32(&payload, 4), 1);

        let back = decode_lossless(&payload, channels, samples).expect("decode");

        assert_eq!(back[32].to_bits(), 0.75f32.to_bits());
        assert!(back[..32].iter().all(|sample| sample.to_bits() == 0));
    }

    #[test]
    fn a_lossless_block_outside_the_limits_is_refused() {
        assert!(encode_lossless(&[], 0, 1).is_err());
        assert!(decode_lossless(&[0, 0, 0, 0], 0, 1).is_err());
    }
}
