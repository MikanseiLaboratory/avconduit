//! Audio carried alongside the picture on the same connection.
//!
//! See `docs/protocol/audio.md`: the extension header of §3.2, the block-scaled
//! payload of §3.3 and the limits of §3.5.
//!
//! The wire format is channel-interleaved after a per-channel scale factor. A
//! silent channel is marked by a scale of exactly `+0.0` and then occupies no
//! payload bytes at all, so a block's length depends on its content: a receiver
//! must compute the expected length from the scales and reject anything else.

use avconduit_core::{AudioCodec, AudioFrame, ConduitError, SampleFormat};

pub use crate::wire::audio::{
    AudioHeader, FIXED_LEN, FOURCC_AAC, FOURCC_FOWT, FOURCC_IDF3, MAX_CHANNELS, MAX_RATE,
    MAX_SAMPLES, MAX_TOTAL, MIN_RATE,
};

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

    let mut scales = vec![0f32; channels];

    for (channel, scale) in scales.iter_mut().enumerate() {
        let mut peak = 0f32;

        for frame in 0..samples {
            let value = interleaved[frame * channels + channel];

            // A NaN sample never defines the peak; an all-NaN channel is silent.
            if !value.is_nan() {
                peak = peak.max(value.abs());
            }
        }

        *scale = if peak > 0.0 { peak } else { 0.0 };
    }

    // Active exactly when the scale is not `+0.0` — `-0.0` and NaN count as active,
    // because the length rule is about the bit pattern (§3.3).
    let active: Vec<usize> = (0..channels)
        .filter(|channel| scales[*channel].to_bits() != 0)
        .collect();

    let mut out = Vec::with_capacity(4 * channels + 2 * active.len() * samples);

    for scale in &scales {
        out.extend_from_slice(&scale.to_le_bytes());
    }

    for frame in 0..samples {
        for channel in &active {
            let scale = scales[*channel];
            let value = interleaved[frame * channels + channel];
            let scaled = if value.is_nan() {
                0.0
            } else {
                value * (32_767.0 / scale) + 0.5
            };

            let quantised = scaled.clamp(-32_768.0, 32_767.0);

            out.extend_from_slice(&(quantised as i16).to_le_bytes());
        }
    }

    Ok(out)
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

    let mut out = vec![0f32; channels * samples];
    let mut at = scale_bytes;

    for frame in 0..samples {
        for channel in &active {
            let raw = i16::from_le_bytes([payload[at], payload[at + 1]]);
            at += 2;

            let scale = scales[*channel];
            let usable = scale.is_finite() && scale > 0.0;

            out[frame * channels + channel] = if usable {
                f32::from(raw) * (scale / 32_767.0)
            } else {
                0.0
            };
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

fn check_geometry(channels: usize, samples: usize) -> Result<(), ConduitError> {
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

    if channels * samples > MAX_TOTAL as usize {
        return Err(ConduitError::Invalid(
            "audio block has more samples in total than allowed (audio.md §3.5)",
        ));
    }

    Ok(())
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
