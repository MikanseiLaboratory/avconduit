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
    encode_block_scaled_with(interleaved, channels, samples, true)
}

/// The encoder itself, with the choice of path exposed so that the vector kernels and
/// the scalar definitions they replace can be compared against each other.
fn encode_block_scaled_with(
    interleaved: &[f32],
    channels: usize,
    samples: usize,
    vector: bool,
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
    let stereo = if channels == 2 {
        stereo_peaks(interleaved, samples, vector)
    } else {
        None
    };

    match stereo {
        Some((left, right)) => {
            peaks[0] = left;
            peaks[1] = right;
        }
        None => {
            for frame in interleaved.chunks_exact(channels) {
                for (peak, &value) in peaks.iter_mut().zip(frame) {
                    // A NaN sample never defines the peak; an all-NaN channel is silent.
                    if !value.is_nan() {
                        *peak = peak.max(value.abs());
                    }
                }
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
            if channels == 2 && quantise_stereo(interleaved, body, active[0].1, active[1].1, vector)
            {
                return Ok(out);
            }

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
    decode_block_scaled_with(payload, channels, samples, true)
}

/// The decoder itself, with the choice of path exposed so that the vector kernels and
/// the scalar definitions they replace can be compared against each other.
fn decode_block_scaled_with(
    payload: &[u8],
    channels: usize,
    samples: usize,
    vector: bool,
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

            (channel, usable.then_some(scale / 32_767.0))
        })
        .collect();

    let mut out = vec![0f32; channels * samples];

    if !gains.is_empty() {
        if channels == 2
            && gains.len() == 2
            && let (Some(left), Some(right)) = (gains[0].1, gains[1].1)
            && decode_stereo(
                &payload[scale_bytes..],
                &mut out,
                samples,
                left,
                right,
                vector,
            )
        {
            return Ok(out);
        }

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

/// The two channel peaks of a stereo block, eight samples at a time.
///
/// Returns `None` when the block is not stereo or the AVX2 kernel cannot run, which
/// leaves the caller's scalar loop — the definition this is checked against — in
/// charge.
fn stereo_peaks(interleaved: &[f32], samples: usize, vector: bool) -> Option<(f32, f32)> {
    #[cfg(target_arch = "x86_64")]
    if vector && avconduit_core::simd_capabilities().avx2 {
        // SAFETY: the caller checked the geometry and the CPU reports AVX2.
        return Some(unsafe { stereo_peaks_avx2(interleaved, samples) });
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = (interleaved, samples, vector);

    None
}

/// The AVX2 peak pass: the largest magnitude of each channel, `NaN` ignored.
///
/// The scalar definition is the frame loop in [`encode_block_scaled_with`]. A sample
/// lane is its own channel because a stereo block's lane parity is the channel index,
/// so each lane keeps its running maximum and the eight are folded to two at the end.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn stereo_peaks_avx2(interleaved: &[f32], samples: usize) -> (f32, f32) {
    use core::arch::x86_64::*;

    let mut peak = _mm256_setzero_ps();
    let sign = _mm256_set1_ps(-0.0);
    let zero = _mm256_setzero_ps();
    let values = 2 * samples;
    let mut index = 0;

    while index + 8 <= values {
        let block = _mm256_loadu_ps(interleaved.as_ptr().add(index));
        let magnitude = _mm256_andnot_ps(sign, block);
        let nan = _mm256_cmp_ps(block, block, _CMP_UNORD_Q);

        peak = _mm256_max_ps(peak, _mm256_blendv_ps(magnitude, zero, nan));
        index += 8;
    }

    // Lane `k` holds the maximum of every sample of channel `k % 2`; fold the two
    // halves and then the even and odd lanes.
    let low = _mm256_castps256_ps128(peak);
    let high = _mm256_extractf128_ps(peak, 1);
    let both = _mm_max_ps(low, high);
    let swapped = _mm_shuffle_ps(both, both, 0b01_00_11_10);
    let folded = _mm_max_ps(both, swapped);
    let mut left = _mm_cvtss_f32(folded);
    let mut right = _mm_cvtss_f32(_mm_shuffle_ps(folded, folded, 0b00_00_00_01));

    // A block whose sample count is not a multiple of four frames.
    while index < values {
        let value = *interleaved.get_unchecked(index);

        if !value.is_nan() {
            let magnitude = value.abs();

            if index % 2 == 0 {
                left = left.max(magnitude);
            } else {
                right = right.max(magnitude);
            }
        }

        index += 1;
    }

    (left, right)
}

/// Quantises a whole stereo block, eight samples at a time.
///
/// Returns whether the AVX2 kernel ran; when it did it wrote every sample byte of
/// `out`, whose length is exactly `interleaved.len() × 2`.
fn quantise_stereo(
    interleaved: &[f32],
    out: &mut [u8],
    left: f32,
    right: f32,
    vector: bool,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    if vector && avconduit_core::simd_capabilities().avx2 {
        // SAFETY: the caller passes two bytes of output per sample and the CPU
        // reports AVX2.
        unsafe { quantise_stereo_avx2(interleaved, out, left, right) };

        return true;
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = (interleaved, out, left, right, vector);

    false
}

/// The AVX2 quantiser: the scalar [`quantise_block_scaled`] eight samples at a time.
///
/// The scale factors alternate because the block is interleaved. A lane whose scaled
/// value is `NaN` becomes `+0.0` before the clamp, which is what the scalar form does
/// for a `NaN` sample and for a product that overflows to one.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn quantise_stereo_avx2(interleaved: &[f32], out: &mut [u8], left: f32, right: f32) {
    use core::arch::x86_64::*;

    let factors = _mm256_setr_ps(left, right, left, right, left, right, left, right);
    let half = _mm256_set1_ps(0.5);
    let zero = _mm256_setzero_ps();
    let low = _mm256_set1_ps(-32_768.0);
    let high = _mm256_set1_ps(32_767.0);
    let mut index = 0;

    while index + 8 <= interleaved.len() {
        let block = _mm256_loadu_ps(interleaved.as_ptr().add(index));
        let scaled = _mm256_add_ps(_mm256_mul_ps(block, factors), half);
        let nan = _mm256_cmp_ps(scaled, scaled, _CMP_UNORD_Q);
        let scaled = _mm256_blendv_ps(scaled, zero, nan);
        let scaled = _mm256_max_ps(scaled, low);
        let scaled = _mm256_min_ps(scaled, high);
        let integers = _mm256_cvttps_epi32(scaled);
        let packed = _mm_packs_epi32(
            _mm256_castsi256_si128(integers),
            _mm256_extracti128_si256(integers, 1),
        );

        _mm_storeu_si128(out.as_mut_ptr().add(2 * index).cast::<__m128i>(), packed);
        index += 8;
    }

    while index < interleaved.len() {
        let factor = if index % 2 == 0 { left } else { right };
        let sample = quantise_block_scaled(*interleaved.get_unchecked(index), factor);

        out.as_mut_ptr()
            .add(2 * index)
            .cast::<i16>()
            .write_unaligned(sample.to_le());
        index += 1;
    }
}

/// Decodes a whole stereo block whose two channels both have a usable gain, eight
/// samples at a time.
///
/// Returns whether the AVX2 kernel ran.
fn decode_stereo(
    payload: &[u8],
    out: &mut [f32],
    samples: usize,
    left: f32,
    right: f32,
    vector: bool,
) -> bool {
    #[cfg(target_arch = "x86_64")]
    if vector && avconduit_core::simd_capabilities().avx2 {
        // SAFETY: the caller passes exactly `2 × samples` payload bytes and as many
        // output samples, and the CPU reports AVX2.
        unsafe { decode_stereo_avx2(payload, out, samples, left, right) };

        return true;
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = (payload, out, samples, left, right, vector);

    false
}

/// The AVX2 decoder: the scalar loop eight samples at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn decode_stereo_avx2(
    payload: &[u8],
    out: &mut [f32],
    samples: usize,
    left: f32,
    right: f32,
) {
    use core::arch::x86_64::*;

    let gains = _mm256_setr_ps(left, right, left, right, left, right, left, right);
    let values = 2 * samples;
    let mut index = 0;

    while index + 8 <= values {
        let words = _mm_loadu_si128(payload.as_ptr().add(2 * index).cast::<__m128i>());
        let samples_f32 = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi16_epi32(words)), gains);

        _mm256_storeu_ps(out.as_mut_ptr().add(index), samples_f32);
        index += 8;
    }

    while index < values {
        let at = 2 * index;
        let word = i16::from_le_bytes([*payload.get_unchecked(at), *payload.get_unchecked(at + 1)]);

        *out.get_unchecked_mut(index) = f32::from(word) * if index % 2 == 0 { left } else { right };
        index += 1;
    }
}

/// Turns a frame the caller handed us into interleaved floats for the wire.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] for a frame whose geometry breaks §3.5.
pub fn frame_to_floats(frame: &AudioFrame) -> Result<Vec<f32>, ConduitError> {
    frame_to_floats_with(frame, true)
}

/// The widening itself, with the choice of path exposed so that the vector kernel and
/// the scalar definition it replaces can be compared against each other.
fn frame_to_floats_with(frame: &AudioFrame, vector: bool) -> Result<Vec<f32>, ConduitError> {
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
        SampleFormat::I16 => {
            let mut floats = vec![0f32; data.len() / 2];

            if !widen_i16(data, &mut floats, vector) {
                return Ok(data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|bytes| f32::from(i16::from_le_bytes(*bytes)) / 32_768.0)
                    .collect());
            }

            floats
        }
    };

    Ok(floats)
}

/// Widens one 16-bit frame's samples to floats, eight at a time.
///
/// Returns whether the AVX2 kernel ran; `out` must hold one float for every complete
/// two-byte sample of `data`.
fn widen_i16(data: &[u8], out: &mut [f32], vector: bool) -> bool {
    #[cfg(target_arch = "x86_64")]
    if vector && avconduit_core::simd_capabilities().avx2 {
        // SAFETY: `out` was allocated with one entry per complete sample of `data`,
        // and the CPU reports AVX2.
        unsafe { widen_i16_avx2(data, out) };

        return true;
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = (data, out, vector);

    false
}

/// The AVX2 widening: `f32::from(sample) / 32_768.0` eight samples at a time.
///
/// The divisor is a power of two, so multiplying by its exact reciprocal is the same
/// real operation and the same bits; every 16-bit value is exactly representable
/// scaled by it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn widen_i16_avx2(data: &[u8], out: &mut [f32]) {
    use core::arch::x86_64::*;

    let scale = _mm256_set1_ps(1.0 / 32_768.0);
    let mut index = 0;

    while index + 8 <= out.len() {
        let words = _mm_loadu_si128(data.as_ptr().add(2 * index).cast::<__m128i>());
        let values = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi16_epi32(words)), scale);

        _mm256_storeu_ps(out.as_mut_ptr().add(index), values);
        index += 8;
    }

    while index < out.len() {
        let at = 2 * index;
        let word = i16::from_le_bytes([*data.get_unchecked(at), *data.get_unchecked(at + 1)]);

        *out.get_unchecked_mut(index) = f32::from(word) / 32_768.0;
        index += 1;
    }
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

    /// The vector kernels must produce exactly what the scalar definitions produce.
    ///
    /// The scalar loops are the ones the rest of the suite pins, so "close" is not
    /// enough: the encoded payloads have to be the same bytes and the decoded
    /// samples the same bit patterns — `-0.0` and `NaN` included. The geometries
    /// include lengths that are not a multiple of the eight samples a vector takes.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_vector_path_matches_the_scalar_path() {
        use avconduit_core::simd_capabilities;

        if !simd_capabilities().avx2 {
            return;
        }

        let geometries = [
            (2usize, 0usize),
            (2, 1),
            (2, 2),
            (2, 3),
            (2, 4),
            (2, 7),
            (2, 8),
            (2, 9),
            (2, 15),
            (2, 16),
            (2, 17),
            (2, 31),
            (2, 63),
            (2, 480),
            // Not stereo: the scalar path has to stay in charge and still agree.
            (1, 17),
            (3, 5),
            (4, 9),
        ];

        let mut seed = 0x1234_5678u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            seed
        };

        for (channels, samples) in geometries {
            for shape in 0..4 {
                let interleaved: Vec<f32> = (0..channels * samples)
                    .map(|index| {
                        let bits = noise();

                        match shape {
                            0 => (bits as f32 / 2_147_483_648.0) - 0.5,
                            1 => match index % 11 {
                                0 => 0.0,
                                7 => -0.0,
                                _ => ((bits >> 8) as i32 - 8_388_608) as f32 / 8_388_608.0,
                            },
                            2 => match index % 13 {
                                0 => f32::from_bits(0x7fc0_1234),
                                5 => f32::INFINITY,
                                _ => ((bits >> 8) as i32 - 8_388_608) as f32 / 8_388_608.0,
                            },
                            _ => 0.0,
                        }
                    })
                    .collect();

                let scalar = encode_block_scaled_with(&interleaved, channels, samples, false)
                    .expect("scalar encode");
                let vector = encode_block_scaled_with(&interleaved, channels, samples, true)
                    .expect("vector encode");

                assert_eq!(
                    scalar, vector,
                    "{channels} channels, {samples} samples, shape {shape}: encoded bytes"
                );

                let from_scalar = decode_block_scaled_with(&scalar, channels, samples, false)
                    .expect("scalar decode");
                let from_vector = decode_block_scaled_with(&scalar, channels, samples, true)
                    .expect("vector decode");

                assert!(
                    from_scalar
                        .iter()
                        .zip(&from_vector)
                        .all(|(left, right)| left.to_bits() == right.to_bits()),
                    "{channels} channels, {samples} samples, shape {shape}: decoded bits"
                );

                if channels == 2 {
                    // The comparison is only worth something when the vector path is
                    // the one under test rather than the scalar loop run twice.
                    assert!(
                        stereo_peaks(&interleaved, samples, true).is_some(),
                        "{samples} samples: the peak kernel must handle a stereo block"
                    );
                }
            }
        }

        // Both the quantiser and the decoder report whether they ran, so the shape
        // that reaches them has to be one they accept.
        let mut bytes = [0u8; 16];
        let mut floats = [0f32; 8];

        assert!(quantise_stereo(&[0.5f32; 8], &mut bytes, 1.0, 2.0, true));
        assert!(decode_stereo(&[0u8; 16], &mut floats, 4, 1.0, 2.0, true));

        // The widening from 16-bit frames, including sample counts that are not a
        // multiple of the eight samples a vector takes.
        for samples in [0usize, 1, 2, 3, 7, 8, 9, 15, 16, 17, 480] {
            let mut data = Vec::with_capacity(4 * samples);

            for _ in 0..2 * samples {
                data.extend_from_slice(&((noise() >> 16) as i16).to_le_bytes());
            }

            let frame = AudioFrame::new(48_000, 2, SampleFormat::I16, data.into()).expect("frame");
            let scalar = frame_to_floats_with(&frame, false).expect("scalar widening");
            let vector = frame_to_floats_with(&frame, true).expect("vector widening");

            assert!(
                scalar
                    .iter()
                    .zip(&vector)
                    .all(|(left, right)| left.to_bits() == right.to_bits()),
                "{samples} samples: widened bits"
            );

            let mut widened = vec![0f32; frame.data().len() / 2];

            assert!(
                widen_i16(frame.data(), &mut widened, true),
                "{samples} samples: the widening kernel must handle a 16-bit frame"
            );
        }
    }
}
