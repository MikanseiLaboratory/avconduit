//! Turning a caller's picture into the payload of a video container.
//!
//! The encoding itself belongs to the codec: `codec::picture_from_rgba` converts
//! RGBA to the planes one layout needs, and `codec::encode` writes the new-format
//! payload. This module only joins them behind [`PictureEncoder`], because the
//! sender has to be generic over *how* a picture becomes a payload — the encoder
//! lives in the codec crate area and is still being extended there, and a test can
//! substitute its own implementation without a socket or a codec.
//!
//! A caller's frame does not have to be RGBA: [`ShqEncoder`] reads every input layout
//! `VideoFrame::to_rgba` converts, so a capture API's packed, 16-bit or BGRA buffer
//! reaches the codec as the picture it holds.
//!
//! [`ShqEncoder`] is the implementation the session uses: SHQ2, quality 98, which
//! is the layout and quality of the worked examples in `video.md` §3.4 and §3.5.

use std::borrow::Cow;
use std::sync::Arc;

use avconduit_core::{ConduitError, PixelFormat, StreamQuality, VideoFrame};

use crate::wire::Layout;

/// The layout the session encodes; SHQ2 is the common 4:2:2 layout of `video.md` §2.2.
// UNVERIFIED: the documents leave the encoder's layout choice free (§7); this is a
// local policy, not a protocol requirement.
pub const ENCODED_LAYOUT: Layout = Layout::Shq2;

/// The quality the session encodes at.
///
/// `video.md` §3.3 allows `Q` 1..=99 in a new-format payload; 98 is the value of the
/// published flat vector, so the session stays on the same syntax that the codec's
/// own tests pin.
// UNVERIFIED: rate control and quality policy are encoder policy (§7.2), not fixed
// by the documents.
pub const ENCODED_QUALITY: u8 = 98;

/// The quality the reduced stream encodes at.
///
/// The reduced stream is a proxy: half the width and half the height of the caller's
/// frame, and a lower quantiser quality than [`ENCODED_QUALITY`], so it costs both
/// fewer pixels and fewer bits per pixel. `video.md` §9.3 measures Q70 at about 32 dB,
/// well below the Q98 full stream, which is the direction a proxy wants.
// UNVERIFIED: the exact value is encoder policy (§7.2), not fixed by the documents.
pub const REDUCED_QUALITY: u8 = 70;

/// One coded picture: the layout for the extension header and the payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedPicture {
    /// The FourCC to put in the video extension header (`video.md` §3.2).
    pub layout: Layout,

    /// The payload bytes, exactly one picture (`video.md` §3.3).
    pub payload: Vec<u8>,
}

/// The seam between the session layer and a picture encoder.
///
/// Implementations must be usable from the sending thread, hence `Send + Sync`.
pub trait PictureEncoder: Send + Sync {
    /// Encodes one frame.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the frame's layout or geometry cannot
    /// be encoded, and [`ConduitError::Unsupported`] when the implementation does not
    /// handle that shape.
    fn encode(&self, frame: &VideoFrame) -> Result<EncodedPicture, ConduitError>;

    /// Encodes one frame as the full or the reduced stream (`control.md` §3.7).
    ///
    /// The default implementation halves the geometry for
    /// [`StreamQuality::Reduced`] with a 2 × 2 box average and then calls [`encode`],
    /// so a substituted encoder still follows a receiver's request at least in size.
    /// It reads the frame as tightly packed RGBA through
    /// [`VideoFrame::to_rgba`](avconduit_core::VideoFrame::to_rgba), so every input
    /// layout the core converts has a reduced stream too. An implementation with a
    /// quality knob of its own should override this so that the reduced stream is also
    /// encoded at a lower quality than the full one, which is what [`ShqEncoder`]
    /// does.
    ///
    /// [`encode`]: PictureEncoder::encode
    ///
    /// # Errors
    ///
    /// The same errors as [`encode`](PictureEncoder::encode), plus
    /// [`ConduitError::Invalid`] when a frame smaller than 2 × 2 has no reduced form.
    fn encode_stream(
        &self,
        frame: &VideoFrame,
        quality: StreamQuality,
    ) -> Result<EncodedPicture, ConduitError> {
        match quality {
            StreamQuality::Full => self.encode(frame),
            StreamQuality::Reduced => {
                let (width, height, rgba) = reduced_rgba(frame)?;
                let reduced = VideoFrame::new(
                    PixelFormat::Rgba8,
                    width,
                    height,
                    Arc::from(rgba.into_boxed_slice()),
                )?;

                self.encode(&reduced)
            }
        }
    }
}

/// Averages each 2 × 2 block of a frame into one RGBA pixel, halving both sides.
///
/// This is the size half of the reduced stream: `width / 2` × `height / 2` pixels, each
/// the rounded average of the four source pixels at its position. A trailing row or
/// column is outside the reduced picture when a dimension is odd. The frame is read as
/// tightly packed RGBA whatever layout it arrived in, so the reduced stream follows a
/// receiver's request for every input layout.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the reduced size would be zero, or when the
/// frame's own layout and geometry cannot be converted (which the frame constructor
/// already refuses).
fn reduced_rgba(frame: &VideoFrame) -> Result<(u32, u32, Vec<u8>), ConduitError> {
    let (width, height) = StreamQuality::Reduced.size_for(frame.width(), frame.height());

    if width == 0 || height == 0 {
        return Err(ConduitError::Invalid(
            "a frame smaller than 2 × 2 has no reduced form",
        ));
    }

    let tight = tight_rgba(frame)?;
    let source_row = frame.width() as usize * 4;
    let mut reduced = vec![0u8; width as usize * height as usize * 4];

    for y in 0..height {
        let top = &tight[2 * y as usize * source_row..];
        let bottom = &tight[(2 * y as usize + 1) * source_row..];

        for x in 0..width {
            let left = 2 * x as usize * 4;
            let out = (y as usize * width as usize + x as usize) * 4;

            for channel in 0..4 {
                let sum = u16::from(top[left + channel])
                    + u16::from(top[left + 4 + channel])
                    + u16::from(bottom[left + channel])
                    + u16::from(bottom[left + 4 + channel]);

                // Round the average of four samples to the nearest value.
                reduced[out + channel] = ((sum + 2) / 4) as u8;
            }
        }
    }

    Ok((width, height, reduced))
}

/// Encodes frames with the intra codec's own `codec::encode`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShqEncoder;

impl ShqEncoder {
    /// Encodes tightly packed RGBA pixels as one SHQ2 picture at `quality`.
    fn encode_rgba(
        width: u32,
        height: u32,
        rgba: &[u8],
        quality: u8,
    ) -> Result<EncodedPicture, ConduitError> {
        let picture = crate::codec::encode::picture_from_rgba(width, height, ENCODED_LAYOUT, rgba)?;
        let payload = crate::codec::encode::encode(&picture, quality)?;

        Ok(EncodedPicture {
            layout: ENCODED_LAYOUT,
            payload,
        })
    }
}

/// Reads a caller's frame as tightly packed RGBA.
///
/// `RGBA8` with tight rows is borrowed; any other supported input layout is converted
/// once into an owned buffer with the matrix and range the frame carries. A padded
/// `RGBA8` frame is copied once.
fn tight_rgba(frame: &VideoFrame) -> Result<Cow<'_, [u8]>, ConduitError> {
    let width = frame.width();
    let height = frame.height();
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(ConduitError::Invalid("picture row size overflows"))?;

    if frame.format() != PixelFormat::Rgba8 {
        return Ok(Cow::Owned(frame.to_rgba()?));
    }

    // A `VideoFrame::new` frame is already tight and is borrowed; one whose rows
    // are padded is copied once.
    if frame.stride() == row_bytes {
        Ok(Cow::Borrowed(frame.data().as_ref()))
    } else {
        let mut tight = Vec::with_capacity(row_bytes.saturating_mul(height as usize));

        for row in 0..height {
            tight.extend_from_slice(frame.row(row));
        }

        Ok(Cow::Owned(tight))
    }
}

impl PictureEncoder for ShqEncoder {
    fn encode(&self, frame: &VideoFrame) -> Result<EncodedPicture, ConduitError> {
        let width = frame.width();
        let height = frame.height();
        let rgba = tight_rgba(frame)?;

        Self::encode_rgba(width, height, rgba.as_ref(), ENCODED_QUALITY)
    }

    fn encode_stream(
        &self,
        frame: &VideoFrame,
        quality: StreamQuality,
    ) -> Result<EncodedPicture, ConduitError> {
        match quality {
            StreamQuality::Full => self.encode(frame),
            StreamQuality::Reduced => {
                // The reduced stream is both smaller and coarser: a 2 × 2 box
                // average halves each side, and REDUCED_QUALITY spends fewer bits on
                // the result than the full stream's ENCODED_QUALITY.
                let (width, height, rgba) = reduced_rgba(frame)?;

                Self::encode_rgba(width, height, &rgba, REDUCED_QUALITY)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use avconduit_core::VideoFrame;

    use super::*;
    use crate::wire::Field;

    /// A mid-grey RGBA frame.
    fn grey(width: u32, height: u32) -> VideoFrame {
        let pixels = vec![128u8; (width as usize) * (height as usize) * 4];

        VideoFrame::new(
            PixelFormat::Rgba8,
            width,
            height,
            Arc::from(pixels.into_boxed_slice()),
        )
        .expect("frame")
    }

    #[test]
    fn encodes_a_mid_grey_picture_with_the_codec() {
        let encoded = ShqEncoder.encode(&grey(64, 16)).expect("encode");

        assert_eq!(encoded.layout, ENCODED_LAYOUT);

        let picture =
            crate::codec::decode(&encoded.payload, encoded.layout, 64, 16, Field::Progressive)
                .expect("decode");

        assert_eq!(picture.width, 64);
        assert_eq!(picture.height, 16);
        // 128 in every channel is limited-range luma 126 of video.md §2.2, and a
        // grey picture has neutral chroma.
        assert!(picture.planes[0].data.iter().all(|&sample| sample == 126));
        assert!(picture.planes[1].data.iter().all(|&sample| sample == 128));
        assert!(picture.planes[2].data.iter().all(|&sample| sample == 128));
    }

    #[test]
    fn copies_padded_rows_before_encoding() {
        // A frame with four bytes of padding per row must encode the same picture as
        // a tight one.
        let tight = grey(64, 16);
        let padded: Arc<[u8]> = {
            let mut pixels = Vec::with_capacity(64 * 16 * 8);

            for _ in 0..16 {
                pixels.extend_from_slice(&[128u8; 64 * 4]);
                pixels.extend_from_slice(&[0u8; 4 * 4]);
            }

            Arc::from(pixels.into_boxed_slice())
        };
        let padded = VideoFrame::with_stride(PixelFormat::Rgba8, 64, 16, 64 * 4 + 16, padded)
            .expect("frame");

        assert_eq!(
            ShqEncoder.encode(&tight).expect("tight"),
            ShqEncoder.encode(&padded).expect("padded")
        );
    }

    #[test]
    fn a_reduced_picture_is_half_the_size_at_a_lower_quality() {
        let full = ShqEncoder
            .encode_stream(&grey(64, 16), StreamQuality::Full)
            .expect("encode full");
        let reduced = ShqEncoder
            .encode_stream(&grey(64, 16), StreamQuality::Reduced)
            .expect("encode reduced");

        // The first payload byte is 100 + Q (video.md §3.3).
        assert_eq!(full.payload[0], 100 + ENCODED_QUALITY);
        assert_eq!(reduced.payload[0], 100 + REDUCED_QUALITY);
        assert!(
            reduced.payload[0] < full.payload[0],
            "the reduced stream must spend fewer bits on the quantiser than the full one"
        );

        let picture =
            crate::codec::decode(&reduced.payload, reduced.layout, 32, 8, Field::Progressive)
                .expect("decode");

        assert_eq!(picture.width, 32);
        assert_eq!(picture.height, 8);
    }

    #[test]
    fn a_2x2_box_average_halves_each_side() {
        let pixels: Arc<[u8]> = Arc::from(
            [
                10u8, 20, 30, 255, 30, 40, 50, 255, 50, 60, 70, 255, 70, 80, 90, 255,
            ]
            .into_iter()
            .collect::<Vec<u8>>()
            .into_boxed_slice(),
        );
        let frame = VideoFrame::new(PixelFormat::Rgba8, 2, 2, pixels).expect("frame");

        let (width, height, rgba) = reduced_rgba(&frame).expect("reduce");

        assert_eq!((width, height), (1, 1));
        assert_eq!(rgba, [40, 50, 60, 255]);
    }

    #[test]
    fn a_frame_without_a_reduced_form_is_refused() {
        let frame = grey(1, 4);

        assert!(matches!(
            ShqEncoder.encode_stream(&frame, StreamQuality::Reduced),
            Err(ConduitError::Invalid(_))
        ));
    }

    #[test]
    fn a_reduced_picture_from_a_packed_layout_is_the_reduced_rgba_picture() {
        // RGBX keeps every channel exactly, so the box average of the packed frame and
        // of the same picture in RGBA must produce the same payload at the same
        // quality.
        let width = 16;
        let height = 8;
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|pixel| {
                let x = pixel % width;
                let y = pixel / width;

                [(x * 12) as u8, (y * 20) as u8, ((x + y) * 6) as u8, 0xFF]
            })
            .collect();

        let reference = VideoFrame::new(
            PixelFormat::Rgba8,
            width,
            height,
            Arc::from(rgba.clone().into_boxed_slice()),
        )
        .expect("an RGBA frame");
        let packed = VideoFrame::new(
            PixelFormat::Rgbx8,
            width,
            height,
            Arc::from(rgba.into_boxed_slice()),
        )
        .expect("an RGBX frame");

        assert_eq!(
            ShqEncoder
                .encode_stream(&reference, StreamQuality::Reduced)
                .expect("RGBA reduced"),
            ShqEncoder
                .encode_stream(&packed, StreamQuality::Reduced)
                .expect("RGBX reduced")
        );
    }

    #[test]
    fn converts_a_bgra_frame_to_the_same_picture_as_its_rgba_equivalent() {
        // The source no longer refuses a layout it can convert: BGRA is the same
        // picture with red and blue exchanged, and the payload must be identical to
        // the one the same picture in RGBA produces.
        let width = 16;
        let height = 4;
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|pixel| {
                let x = pixel % width;
                let y = pixel / width;

                [
                    (x * 16) as u8,
                    (y * 60) as u8,
                    ((x + y) * 8) as u8,
                    (pixel * 3) as u8,
                ]
            })
            .collect();
        let bgra: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect();

        let rgba = VideoFrame::new(
            PixelFormat::Rgba8,
            width,
            height,
            Arc::from(rgba.into_boxed_slice()),
        )
        .expect("an RGBA frame");
        let bgra = VideoFrame::new(
            PixelFormat::Bgra8,
            width,
            height,
            Arc::from(bgra.into_boxed_slice()),
        )
        .expect("a BGRA frame");

        assert_eq!(
            ShqEncoder.encode(&rgba).expect("RGBA"),
            ShqEncoder.encode(&bgra).expect("BGRA")
        );
    }
}
