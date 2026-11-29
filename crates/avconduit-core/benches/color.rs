//! Baseline timings for the colour kernels.
//!
//! Run with `cargo bench -p avconduit-core`. The numbers here are the scalar
//! reference; every vector path added later is compared against these, and a
//! change that moves them in the wrong direction is a regression.

use std::hint::black_box;

use avconduit_core::{ColorMatrix, ColorRange, rgba_to_yuv422p10, yuv422p10_to_rgba};
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

fn decode(c: &mut Criterion) {
    let mut group = c.benchmark_group("decode");

    for (width, height) in [(1280, 720), (1920, 1080)] {
        let pixels = (width * height) as usize;
        let source = vec![0x40u8; pixels * 4];
        let mut destination = vec![0u8; pixels * 4];

        group.throughput(Throughput::Bytes(pixels as u64 * 4));
        group.bench_with_input(
            BenchmarkId::from_parameter(format!("{width}x{height}")),
            &(),
            |bencher, ()| {
                bencher.iter(|| {
                    yuv422p10_to_rgba(
                        black_box(&source),
                        black_box(&mut destination),
                        width,
                        height,
                        ColorMatrix::BT709,
                        ColorRange::Limited,
                    )
                    .expect("decode");
                });
            },
        );
    }

    group.finish();
}

fn encode(c: &mut Criterion) {
    let mut group = c.benchmark_group("encode");

    for (width, height) in [(1280, 720), (1920, 1080)] {
        let pixels = (width * height) as usize;
        let source = vec![0x80u8; pixels * 4];
        let mut destination = vec![0u8; pixels * 4];

        group.throughput(Throughput::Bytes(pixels as u64 * 4));
        group.bench_with_input(
            BenchmarkId::from_parameter(format!("{width}x{height}")),
            &(),
            |bencher, ()| {
                bencher.iter(|| {
                    rgba_to_yuv422p10(
                        black_box(&source),
                        black_box(&mut destination),
                        width,
                        height,
                        ColorMatrix::BT709,
                        ColorRange::Limited,
                    )
                    .expect("encode");
                });
            },
        );
    }

    group.finish();
}

criterion_group!(benches, decode, encode);
criterion_main!(benches);
