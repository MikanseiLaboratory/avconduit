//! Baseline timings for the connection's per-frame hot paths.
//!
//! Run with
//!
//! ```text
//! cargo bench -p avconduit-relay --bench paths -- --warm-up-time 1 --measurement-time 2 --sample-size 10
//! ```
//!
//! The groups are what one picture and one audio block cost once the bytes exist, in
//! the order the session touches them:
//!
//! | Group | Session call | Direction |
//! |---|---|---|
//! | `scramble` / `descramble` | `session::scramble::scramble`, `descramble` | both: §3.4 body scramble |
//! | `scramble/header` | `session::scramble::scramble_header` | send: the video extension header of every media frame (56 bytes plus its colour metadata) |
//! | `color/planes_to_rgba8` | `avconduit_core::planes_to_rgba8` | receive: decoded planes to the caller's RGBA |
//! | `color/metadata_parse` | `wire::color::parse_description` | receive: the picture's colour description out of its XML metadata |
//! | `audio` | `session::audio::frame_to_floats`, `encode_block_scaled`, `decode_block_scaled` | both: one 48 kHz stereo block |
//! | `audio/lossless` | `session::audio::encode_lossless`, `decode_lossless` | both: the same block as the `IDF3` payload |
//!
//! # The scramble module is private
//!
//! `session::scramble` is `pub(crate)` and the crate must not be changed, so this
//! bench compiles the very same source file into its own binary with
//! `#[path = "../src/session/scramble.rs"]`. What is measured is therefore exactly the
//! bytes of `src/session/scramble.rs` — if that file changes, so does this bench —
//! and the two shims below only satisfy the module's own `crate::wire::Kind` import
//! (and the one its `#[cfg(test)]` module makes).
//!
//! # The buffers
//!
//! - the frame body is 1920 × 1080 BGRA, 8 294 400 bytes: the payload a full-stream
//!   picture hands the scramble on a version-2 frame;
//! - the metadata body is 64 KiB, the order of a large kind-3 document;
//! - the audio block is 480 frames of 48 kHz stereo, 10 ms, the block the examples
//!   feed the source.
//!
//! Version 2 is the only framing version whose payload is scrambled at all
//! (`scramble::payload_is_scrambled`), so it is the version both large-payload cases
//! use; the per-frame media case is version 0, which only scrambles the extension
//! header, and that is the `scramble/header` group.

use std::hint::black_box;

use avconduit_core::{
    AudioFrame, ColorDescription, ColorMatrix, ColorRange, ConduitError, PlanarPicture, PlaneView,
    SampleFormat, planes_to_rgba8,
};
use avconduit_relay::codec;
use avconduit_relay::session::audio;
use avconduit_relay::wire::color as wire_color;
use avconduit_relay::wire::{Field, Kind, Layout, PictureHeader};
use criterion::{BenchmarkId, Criterion, Throughput};

/// The session's body scramble, compiled from the crate's own source file.
///
/// `allow(dead_code)` is for the module's `#[cfg(test)]` helpers, which a bench build
/// compiles but never runs.
#[path = "../src/session/scramble.rs"]
#[allow(dead_code)]
mod scramble;

/// `scramble.rs` names the frame kind as `crate::wire::Kind`, and its test module names
/// the other wire types; this module makes those paths resolve in the bench crate.
#[allow(unused_imports)]
mod wire {
    pub use avconduit_relay::wire::{Field, FrameHeader, Kind, Layout, PictureHeader};
}

/// The same shim for the known-good frames in `scramble.rs`'s `#[cfg(test)]` module.
#[allow(unused_imports)]
mod session {
    pub mod xml {
        pub use avconduit_relay::session::xml::identify;
    }
}

/// One 1920 × 1080 BGRA frame body in bytes.
const FRAME_LEN: usize = 1920 * 1080 * 4;

/// One 64 KiB metadata body in bytes.
const METADATA_LEN: usize = 64 * 1024;

/// Sample rate of the audio block the examples send.
const AUDIO_RATE: u32 = 48_000;

/// Channels of the audio block the examples send.
const AUDIO_CHANNELS: usize = 2;

/// Frames in the audio block: 10 ms at 48 kHz.
const AUDIO_FRAMES: usize = 480;

/// A deterministic frame: a two-axis gradient with a little grain, so that the decoded
/// planes the colour kernel sees are not flat.
fn rgba_pattern(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    let mut noise = 0x2545_f491u32;

    for y in 0..height {
        for x in 0..width {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            let grain = (noise >> 27) as u8;

            rgba.push((x * 255 / width) as u8 ^ grain);
            rgba.push((y * 255 / height) as u8 ^ grain);
            rgba.push((x + y) as u8);
            rgba.push(0xFF);
        }
    }

    rgba
}

/// The video extension header a full-stream picture carries, metadata included.
fn picture_header() -> Vec<u8> {
    PictureHeader {
        layout: Layout::Shq2,
        width: 1920,
        height: 1080,
        fps_numerator: 30_000,
        fps_denominator: 1001,
        display_aspect: 1.778,
        field: Field::Progressive,
        stream: 1,
        timecode: 0,
        timestamp: 0,
        metadata: wire_color::metadata(ColorDescription::DEFAULT),
    }
    .encode()
}

/// Scrambling and descrambling a body in place, and the per-frame header.
fn scrambling(criterion: &mut Criterion) {
    let mut header = picture_header();
    let mut frame = vec![0x5Au8; FRAME_LEN];
    let mut metadata = vec![0x3Cu8; METADATA_LEN];

    // Scheme A carries one state across the extension header and then the payload; it
    // is the control frame's scheme (kind 1, version 2).
    let mut group = criterion.benchmark_group("scramble");

    group.throughput(Throughput::Bytes(FRAME_LEN as u64));
    group.bench_function("scheme_a_1080p", |bencher| {
        bencher.iter(|| {
            scramble::scramble(
                Kind::Control,
                2,
                black_box(header.as_mut_slice()),
                black_box(frame.as_mut_slice()),
            );
        });
    });

    // Scheme B restarts from the same seed for the header and the payload, and chains
    // on the cipher word; it is the metadata and media frame's scheme (kind 3,
    // version 2).
    group.bench_function("scheme_b_1080p", |bencher| {
        bencher.iter(|| {
            scramble::scramble(
                Kind::Metadata,
                2,
                black_box(header.as_mut_slice()),
                black_box(frame.as_mut_slice()),
            );
        });
    });

    group.throughput(Throughput::Bytes(METADATA_LEN as u64));
    group.bench_function("scheme_b_metadata_64k", |bencher| {
        bencher.iter(|| {
            scramble::scramble(
                Kind::Metadata,
                2,
                black_box(header.as_mut_slice()),
                black_box(metadata.as_mut_slice()),
            );
        });
    });

    group.finish();

    let mut group = criterion.benchmark_group("descramble");

    group.throughput(Throughput::Bytes(FRAME_LEN as u64));
    group.bench_function("scheme_a_1080p", |bencher| {
        bencher.iter(|| {
            scramble::descramble(
                Kind::Control,
                2,
                black_box(header.as_mut_slice()),
                black_box(frame.as_mut_slice()),
            );
        });
    });

    group.bench_function("scheme_b_1080p", |bencher| {
        bencher.iter(|| {
            scramble::descramble(
                Kind::Metadata,
                2,
                black_box(header.as_mut_slice()),
                black_box(frame.as_mut_slice()),
            );
        });
    });

    group.throughput(Throughput::Bytes(METADATA_LEN as u64));
    group.bench_function("scheme_b_metadata_64k", |bencher| {
        bencher.iter(|| {
            scramble::descramble(
                Kind::Metadata,
                2,
                black_box(header.as_mut_slice()),
                black_box(metadata.as_mut_slice()),
            );
        });
    });

    group.finish();

    // The real per-frame media cost: version 0 scrambles the extension header only,
    // with the payload's length in the seed (transport.md §3.1).
    let mut group = criterion.benchmark_group("scramble/header");

    group.throughput(Throughput::Bytes(header.len() as u64));
    group.bench_function("video_extension_header", |bencher| {
        bencher.iter(|| {
            scramble::scramble_header(
                Kind::Video,
                0,
                black_box(header.as_mut_slice()),
                black_box(FRAME_LEN),
            );
        });
    });

    group.finish();
}

/// Borrows the planes of one decoded picture, as the receiver's delivery path does.
fn planar(picture: &codec::Picture) -> PlanarPicture<'_> {
    PlanarPicture {
        luma: view(&picture.planes[0]),
        cb: view(&picture.planes[1]),
        cr: view(&picture.planes[2]),
        alpha: if picture.planes[3].width == 0 {
            None
        } else {
            Some(view(&picture.planes[3]))
        },
    }
}

/// Borrows one decoded plane.
fn view(plane: &codec::Plane) -> PlaneView<'_> {
    PlaneView {
        data: &plane.data,
        width: plane.width,
        height: plane.height,
        stride: plane.stride,
    }
}

/// The receive path's colour conversion, on the planes the decoder really produces.
///
/// SHQ2 is the layout the session encodes: 4:2:2, no alpha, which is the path the
/// AVX2 kernel covers. SHQ7 is the same chroma geometry with an alpha plane, which is
/// the case the kernel leaves to the scalar loop — the difference between the two
/// timings is one vector path, not one picture.
fn planes(criterion: &mut Criterion) -> Result<(), ConduitError> {
    let width = 1920u32;
    let height = 1080u32;
    let rgba = rgba_pattern(width, height);
    let mut out = vec![0u8; width as usize * height as usize * 4];

    let mut group = criterion.benchmark_group("color/planes_to_rgba8");
    group.throughput(Throughput::Bytes(out.len() as u64));

    for (layout, label) in [(Layout::Shq2, "shq2_1080p"), (Layout::Shq7, "shq7_1080p")] {
        let picture = codec::picture_from_rgba(width, height, layout, &rgba)?;
        let payload = codec::encode(&picture, 98)?;
        let decoded = codec::decode(&payload, layout, width, height, Field::Progressive)?;
        let planar = planar(&decoded);

        group.bench_function(BenchmarkId::from_parameter(label), |bencher| {
            bencher.iter(|| {
                planes_to_rgba8(
                    black_box(&planar),
                    black_box(out.as_mut_slice()),
                    ColorMatrix::BT709,
                    ColorRange::Limited,
                )
            });
        });
    }

    group.finish();

    Ok(())
}

/// The colour description the receiver parses out of every picture's metadata.
fn metadata_parse(criterion: &mut Criterion) {
    let document = wire_color::metadata(ColorDescription::DEFAULT);

    let mut group = criterion.benchmark_group("color/metadata_parse");
    group.throughput(Throughput::Bytes(document.len() as u64));
    group.bench_function("default_description", |bencher| {
        bencher.iter(|| wire_color::parse_description(black_box(&document)));
    });
    group.finish();
}

/// One 48 kHz stereo block through the two codecs of `audio.md` §3.3 and §3.4.
///
/// The session keeps audio interleaved: `frame_to_floats` widens the caller's 16-bit
/// frames and both payloads carry the channels interleaved, so there is no planar
/// step on this path to benchmark.
fn audio_blocks(criterion: &mut Criterion) -> Result<(), ConduitError> {
    let mut samples = Vec::with_capacity(AUDIO_FRAMES * AUDIO_CHANNELS * 2);

    for frame in 0..AUDIO_FRAMES {
        let phase = frame as f32 / AUDIO_FRAMES as f32;

        for channel in 0..AUDIO_CHANNELS {
            let sign = if channel == 0 { 1.0 } else { -1.0 };
            let value = ((phase * 0.75 - 0.375) * sign * f32::from(i16::MAX)) as i16;

            samples.extend_from_slice(&value.to_le_bytes());
        }
    }

    let frame = AudioFrame::new(
        AUDIO_RATE,
        AUDIO_CHANNELS as u16,
        SampleFormat::I16,
        samples.into(),
    )?;
    let floats = audio::frame_to_floats(&frame)?;
    let scaled = audio::encode_block_scaled(&floats, AUDIO_CHANNELS, AUDIO_FRAMES)?;
    let lossless = audio::encode_lossless(&floats, AUDIO_CHANNELS, AUDIO_FRAMES)?;

    let mut group = criterion.benchmark_group("audio");
    group.throughput(Throughput::Bytes(
        (AUDIO_FRAMES * AUDIO_CHANNELS * 4) as u64,
    ));

    group.bench_function("frame_to_floats_480", |bencher| {
        bencher.iter(|| audio::frame_to_floats(black_box(&frame)));
    });

    group.bench_function("encode_block_scaled_480", |bencher| {
        bencher
            .iter(|| audio::encode_block_scaled(black_box(&floats), AUDIO_CHANNELS, AUDIO_FRAMES));
    });

    group.bench_function("decode_block_scaled_480", |bencher| {
        bencher
            .iter(|| audio::decode_block_scaled(black_box(&scaled), AUDIO_CHANNELS, AUDIO_FRAMES));
    });

    group.finish();

    let mut group = criterion.benchmark_group("audio/lossless");
    group.throughput(Throughput::Bytes(
        (AUDIO_FRAMES * AUDIO_CHANNELS * 4) as u64,
    ));

    group.bench_function("encode_lossless_480", |bencher| {
        bencher.iter(|| audio::encode_lossless(black_box(&floats), AUDIO_CHANNELS, AUDIO_FRAMES));
    });

    group.bench_function("decode_lossless_480", |bencher| {
        bencher.iter(|| audio::decode_lossless(black_box(&lossless), AUDIO_CHANNELS, AUDIO_FRAMES));
    });

    group.finish();

    Ok(())
}

fn main() -> Result<(), ConduitError> {
    let mut criterion = Criterion::default().configure_from_args();

    scrambling(&mut criterion);
    planes(&mut criterion)?;
    metadata_parse(&mut criterion);
    audio_blocks(&mut criterion)?;

    criterion.final_summary();

    Ok(())
}
