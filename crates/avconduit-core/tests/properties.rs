//! Property tests for the frame types and the colour kernels.
//!
//! The frame types are the boundary callers hand data to: a buffer that is too
//! small must be refused rather than read past, and the colour kernel must never
//! unwind on any well-formed picture.

use std::sync::Arc;

use proptest::prelude::*;

use avconduit_core::{
    ColorMatrix, ColorRange, PixelFormat, PlanarPicture, PlaneView, VideoFrame, planes_to_rgba8,
};

fn any_matrix() -> impl Strategy<Value = ColorMatrix> {
    prop_oneof![
        Just(ColorMatrix::BT601),
        Just(ColorMatrix::BT709),
        Just(ColorMatrix::BT2020),
    ]
}

fn any_range() -> impl Strategy<Value = ColorRange> {
    prop_oneof![Just(ColorRange::Full), Just(ColorRange::Limited)]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// A buffer of exactly the right size is accepted, and its rows are the width.
    #[test]
    fn a_frame_accepts_exactly_what_it_needs(width in 1u32..512, height in 1u32..512) {
        let needed = width as usize * height as usize * 4;
        let data: Arc<[u8]> = vec![0u8; needed].into();
        let frame = VideoFrame::new(PixelFormat::Rgba8, width, height, data)
            .expect("exactly enough is enough");

        prop_assert_eq!(frame.stride(), width as usize * 4);
        prop_assert_eq!(frame.row(height - 1).len(), width as usize * 4);
    }

    /// One byte short is refused.
    #[test]
    fn a_short_buffer_is_refused(width in 2u32..128, height in 2u32..128) {
        let needed = width as usize * height as usize * 4;
        let data: Arc<[u8]> = vec![0u8; needed - 1].into();

        prop_assert!(VideoFrame::new(PixelFormat::Rgba8, width, height, data).is_err());
    }

    /// Padding between rows is accepted and never leaks into a row.
    #[test]
    fn padded_rows_are_accepted(width in 1u32..64, height in 1u32..64, padding in 0usize..16) {
        let row = width as usize * 4;
        let stride = row + padding;
        let data: Arc<[u8]> = vec![0u8; stride * height as usize].into();
        let frame = VideoFrame::with_stride(PixelFormat::Rgba8, width, height, stride, data)
            .expect("padding is legal");

        prop_assert_eq!(frame.row(0).len(), row);
        prop_assert_eq!(frame.stride(), stride);
    }

    /// Converting a well-formed picture never panics, and always fills the output.
    #[test]
    fn conversion_never_panics(
        width in 2u32..64,
        height in 2u32..64,
        seed in any::<u64>(),
        matrix in any_matrix(),
        range in any_range(),
    ) {
        let chroma_width = width.div_ceil(2);
        let luma = noise(width as usize * height as usize, seed);
        let cb = noise(chroma_width as usize * height as usize, seed ^ 1);
        let cr = noise(chroma_width as usize * height as usize, seed ^ 2);

        let picture = PlanarPicture {
            luma: PlaneView { data: &luma, width, height, stride: width as usize },
            cb: PlaneView { data: &cb, width: chroma_width, height, stride: chroma_width as usize },
            cr: PlaneView { data: &cr, width: chroma_width, height, stride: chroma_width as usize },
            alpha: None,
        };

        let mut out = vec![0u8; width as usize * height as usize * 4];
        planes_to_rgba8(&picture, &mut out, matrix, range).expect("a well-formed picture converts");

        // Alpha is opaque when the picture carries none.
        prop_assert!(out.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0xFF));
    }
}

/// Deterministic bytes for a property input.
fn noise(length: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;

    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;

            state as u8
        })
        .collect()
}
