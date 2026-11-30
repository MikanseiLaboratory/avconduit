//! Audio carried alongside the picture on the same connection.
//!
//! See `docs/protocol/audio.md`: the extension header of §3.2, the block-scaled
//! payload of §3.3, the lossless float payload of §3.4 and the limits of §3.5.
//!
//! The wire format is channel-interleaved after a per-channel scale factor. A
//! silent channel is marked by a scale of exactly `+0.0` and then occupies no
//! payload bytes at all, so a block's length depends on its content: a receiver
//! must compute the expected length from the scales and reject anything else.
//!
//! The lossless payload follows the same shape for a different reason: an
//! active-channel bitmap marks a channel present unless all its samples are exactly
//! `+0.0`, and only present channels carry bytes. Its codec lives beside the header
//! in [`crate::wire::audio`] and is re-exported here, so a caller reaches both codecs
//! from this module.

use avconduit_core::{AudioCodec, AudioFrame, ConduitError, SampleFormat};

pub use crate::wire::audio::{
    AudioHeader, FIXED_LEN, FOURCC_AAC, FOURCC_FOWT, FOURCC_IDF3, MAX_CHANNELS, MAX_RATE,
    MAX_SAMPLES, MAX_TOTAL, MIN_RATE, decode_lossless, encode_lossless,
};

use crate::wire::audio::check_geometry;

/// The codec an extension header's tag selects, when this build knows it.
pub fn codec_from_tag(tag: [u8; 4]) -> Option<AudioCodec> {
    match tag {
        FOURCC_FOWT => Some(AudioCodec::BlockScaled),
        FOURCC_IDF3 => Some(AudioCodec::Float),
        FOURCC_AAC => Some(AudioCodec::Aac),
        _ => None,
    }
}

/// The tag that selects `codec`.
pub const fn tag_for(codec: AudioCodec) -> [u8; 4] {
    match codec {
        AudioCodec::BlockScaled => FOURCC_FOWT,
        AudioCodec::Float => FOURCC_IDF3,
        AudioCodec::Aac => FOURCC_AAC,
    }
}

/// Encodes interleaved float samples as the block-scaled payload (§3.3).
///
/// `interleaved` holds `channels` samples per frame, frame after frame. Each
/// channel gets one scale: its peak, so the loudest sample quantises to the full
/// 16-bit range. A channel that is silent over the whole block gets a scale of
/// exactly zero and contributes no bytes.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the geometry breaks §3.5 or the buffer
/// does not hold `channels × samples` values.
pub fn encode_block_scaled(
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

    // One contiguous pass: a frame is exactly `channels` values long, so the channel a
    // value belongs to is its offset within the frame. The peak has to be complete
    // before any sample can be quantised, so this pass cannot be merged with the next
    // one — but neither pass has to stride over the buffer.
    let mut peaks = vec![0f32; channels];

    for frame in interleaved.chunks_exact(channels) {
        for (peak, &value) in peaks.iter_mut().zip(frame) {
            // A NaN sample never defines the peak; an all-NaN channel is silent.
            if !value.is_nan() {
                *peak = peak.max(value.abs());
            }
        }
    }

    let scales: Vec<f32> = peaks
        .iter()
        .map(|&peak| if peak > 0.0 { peak } else { 0.0 })
        .collect();

    // Active exactly when the scale is not `+0.0` — `-0.0` and NaN count as active,
    // because the length rule is about the bit pattern (§3.3). The scale factor is one
    // division per active channel rather than one per sample.
    let active: Vec<(usize, f32)> = scales
        .iter()
        .enumerate()
        .filter(|(_, scale)| scale.to_bits() != 0)
        .map(|(channel, &scale)| (channel, 32_767.0 / scale))
        .collect();

    let payload_len = active
        .len()
        .checked_mul(samples)
        .and_then(|count| count.checked_mul(2))
        .and_then(|bytes| bytes.checked_add(4 * channels))
        .ok_or(ConduitError::Invalid("audio payload size overflows"))?;

    let mut out = vec![0u8; payload_len];
    let (head, body) = out.split_at_mut(4 * channels);

    for (slot, scale) in head.as_chunks_mut::<4>().0.iter_mut().zip(&scales) {
        *slot = scale.to_le_bytes();
    }

    if !active.is_empty() {
        if active.len() == channels {
            // Every channel carries samples, so the payload's sample region is the
            // interleaved block in exactly its own order: the frame's scale factors
            // repeat per channel and nothing has to be looked up per sample.
            let factors = active.iter().map(|&(_, factor)| factor).cycle();

            for (slot, (&value, factor)) in body
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(interleaved.iter().zip(factors))
            {
                *slot = quantise_block_scaled(value, factor).to_le_bytes();
            }
        } else {
            let per_frame = 2 * active.len();

            for (frame_out, frame_in) in body
                .chunks_exact_mut(per_frame)
                .zip(interleaved.chunks_exact(channels))
            {
                for (slot, &(channel, factor)) in
                    frame_out.as_chunks_mut::<2>().0.iter_mut().zip(&active)
                {
                    let value = frame_in[channel];

                    *slot = quantise_block_scaled(value, factor).to_le_bytes();
                }
            }
        }
    }

    Ok(out)
}

/// One sample of §3.3: scale it by its channel's factor, add the half step that makes
/// the cast round rather than truncate, and clamp to the 16-bit range.
///
/// A NaN sample quantises to zero: §3.3's peak rule ignores NaN, and a channel that is
/// all NaN is silent, so no scale in the payload can represent it.
#[inline]
fn quantise_block_scaled(value: f32, factor: f32) -> i16 {
    let scaled = if value.is_nan() {
        0.0
    } else {
        value * factor + 0.5
    };

    scaled.clamp(-32_768.0, 32_767.0) as i16
}

/// Decodes the block-scaled payload back to interleaved float samples (§3.3).
///
/// A silent channel comes back as zeros. A scale that is not a usable number
/// decodes its samples as silence, but still occupies its bytes: the length check
/// counts it.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the geometry breaks §3.5 or the payload
/// length is not exactly `4·channels + 2·active·samples`.
pub fn decode_block_scaled(
    payload: &[u8],
    channels: usize,
    samples: usize,
) -> Result<Vec<f32>, ConduitError> {
    check_geometry(channels, samples)?;

    let scale_bytes = channels
        .checked_mul(4)
        .ok_or(ConduitError::Invalid("audio scale region overflows"))?;

    if payload.len() < scale_bytes {
        return Err(ConduitError::Invalid(
            "audio payload is shorter than its channel scales (audio.md §3.3)",
        ));
    }

    let scales: Vec<f32> = (0..channels)
        .map(|channel| {
            let at = channel * 4;

            f32::from_le_bytes([
                payload[at],
                payload[at + 1],
                payload[at + 2],
                payload[at + 3],
            ])
        })
        .collect();

    let active: Vec<usize> = (0..channels)
        .filter(|channel| scales[*channel].to_bits() != 0)
        .collect();

    let expected = scale_bytes
        .checked_add(
            active
                .len()
                .checked_mul(samples)
                .and_then(|count| count.checked_mul(2))
                .ok_or(ConduitError::Invalid("audio payload size overflows"))?,
        )
        .ok_or(ConduitError::Invalid("audio payload size overflows"))?;

    if payload.len() != expected {
        return Err(ConduitError::Invalid(
            "audio payload length does not match its active channels (audio.md §3.3)",
        ));
    }

    // One gain per active channel, so the division happens once per channel instead of
    // once per sample. A scale that is not a usable number decodes its samples as
    // silence.
    let gains: Vec<(usize, Option<f32>)> = active
        .iter()
        .map(|&channel| {
            let scale = scales[channel];
            let usable = scale.is_finite() && scale > 0.0;

            (channel, usable.then(|| scale / 32_767.0))
        })
        .collect();

    let mut out = vec![0f32; channels * samples];

    if !gains.is_empty() {
        let per_frame = 2 * gains.len();

        for (frame_out, words) in out
            .chunks_exact_mut(channels)
            .zip(payload[scale_bytes..].chunks_exact(per_frame))
        {
            for (word, &(channel, gain)) in words.as_chunks::<2>().0.iter().zip(&gains) {
                frame_out[channel] = match gain {
                    Some(gain) => f32::from(i16::from_le_bytes(*word)) * gain,
                    None => 0.0,
                };
            }
        }
    }

    Ok(out)
}

/// Turns a frame the caller handed us into interleaved floats for the wire.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] for a frame whose geometry breaks §3.5.
pub fn frame_to_floats(frame: &AudioFrame) -> Result<Vec<f32>, ConduitError> {
    let channels = usize::from(frame.channels());
    let samples = frame.samples();
    check_geometry(channels, samples)?;

    let data = frame.data();

    let floats = match frame.sample_format() {
        SampleFormat::F32 => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect(),
        SampleFormat::I16 => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| f32::from(i16::from_le_bytes(*bytes)) / 32_768.0)
            .collect(),
    };

    Ok(floats)
}

/// Wraps decoded floats as a frame for the caller.
///
/// The wire format carries floats, so this is the representation that loses
/// nothing; [`AudioFrame`] also carries 16-bit if the caller prefers it.
pub fn floats_to_frame(
    interleaved: Vec<f32>,
    channels: u32,
    rate: u32,
) -> Result<AudioFrame, ConduitError> {
    let channels = u16::try_from(channels)
        .map_err(|_| ConduitError::Invalid("audio channel count overflows u16"))?;

    let mut bytes = Vec::with_capacity(interleaved.len() * 4);

    for sample in interleaved {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }

    AudioFrame::new(rate, channels, SampleFormat::F32, bytes.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_tags_are_the_documented_ones() {
        assert_eq!(tag_for(AudioCodec::BlockScaled), *b"fowt");
        assert_eq!(tag_for(AudioCodec::Float), *b"IDF3");
        assert_eq!(tag_for(AudioCodec::Aac), [0xFF, 0x00, 0x00, 0x00]);

        for codec in [AudioCodec::BlockScaled, AudioCodec::Float, AudioCodec::Aac] {
            assert_eq!(codec_from_tag(tag_for(codec)), Some(codec));
        }

        assert_eq!(codec_from_tag(*b"XXXX"), None);
    }

    #[test]
    fn a_header_round_trips() {
        let header = AudioHeader {
            metadata: "<x/>".to_owned(),
            ..AudioHeader::fowt(480, 2, 48_000)
        };

        assert_eq!(AudioHeader::parse(&header.encode()).expect("parse"), header);
    }

    #[test]
    fn a_header_without_metadata_runs_to_the_end() {
        let mut bytes = AudioHeader::fowt(480, 2, 48_000).encode();
        bytes.pop();

        assert_eq!(AudioHeader::parse(&bytes).expect("parse").metadata, "");
    }

    #[test]
    fn a_block_round_trips() {
        let channels = 2;
        let samples = 96;
        let mut floats = Vec::new();

        for frame in 0..samples {
            floats.push((frame as f32 / samples as f32) * 0.75);
            floats.push(-((frame as f32 / samples as f32) * 0.5));
        }

        let payload = encode_block_scaled(&floats, channels, samples).expect("encode");
        let back = decode_block_scaled(&payload, channels, samples).expect("decode");

        assert_eq!(back.len(), floats.len());

        for (left, right) in floats.iter().zip(back.iter()) {
            assert!(
                (left - right).abs() < 1.0 / 16_000.0,
                "{left} and {right} differ by more than one 16-bit step"
            );
        }
    }

    #[test]
    fn a_silent_channel_costs_nothing() {
        let channels = 2;
        let samples = 8;
        let mut floats = Vec::new();

        // Left is silent throughout; right carries a signal.
        for frame in 0..samples {
            floats.push(0.0);
            floats.push(frame as f32 / 8.0);
        }

        let payload = encode_block_scaled(&floats, channels, samples).expect("encode");

        // 4 bytes of scale per channel, then one channel's samples.
        assert_eq!(payload.len(), 4 * channels + 2 * samples);
        assert_eq!(
            decode_block_scaled(&payload, channels, samples).expect("decode")[0],
            0.0
        );
    }

    #[test]
    fn a_payload_of_the_wrong_length_is_refused() {
        let payload = encode_block_scaled(&[0.5f32; 8], 1, 8).expect("encode");

        assert!(decode_block_scaled(&payload[..payload.len() - 1], 1, 8).is_err());
        assert!(decode_block_scaled(&payload, 1, 8).is_ok());
    }

    #[test]
    fn limits_are_enforced() {
        assert!(
            AudioHeader::parse(
                &AudioHeader {
                    rate: 1_000,
                    ..AudioHeader::fowt(480, 2, 48_000)
                }
                .encode()
            )
            .is_err()
        );

        assert!(encode_block_scaled(&[0.0; 4], 0, 4).is_err());
    }

    #[test]
    fn an_i16_frame_becomes_floats() {
        // One frame of two 16-bit channels: two values, interleaved.
        let frame =
            AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0u8; 4].into()).expect("frame");

        assert_eq!(frame.samples(), 1);
        assert_eq!(frame_to_floats(&frame).expect("floats").len(), 2);
    }
}
