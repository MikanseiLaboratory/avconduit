//! Turning an RGBA picture into the payload of a video container.
//!
//! The encoding itself belongs to the codec: `codec::picture_from_rgba` converts
//! RGBA to the planes one layout needs, and `codec::encode` writes the new-format
//! payload. This module only joins them behind [`PictureEncoder`], because the
//! sender has to be generic over *how* a picture becomes a payload — the encoder
//! lives in the codec crate area and is still being extended there, and a test can
//! substitute its own implementation without a socket or a codec.
//!
//! [`ShqEncoder`] is the implementation the session uses: SHQ2, quality 98, which
//! is the layout and quality of the worked examples in `video.md` §3.4 and §3.5.

use std::borrow::Cow;

use avconduit_core::{ConduitError, PixelFormat, VideoFrame};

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
    /// Encodes one RGBA frame.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the frame's layout or geometry cannot
    /// be encoded, and [`ConduitError::Unsupported`] when the implementation does not
    /// handle that shape.
    fn encode(&self, frame: &VideoFrame) -> Result<EncodedPicture, ConduitError>;
}

/// Encodes RGBA frames with the intra codec's own `codec::encode`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShqEncoder;

impl PictureEncoder for ShqEncoder {
    fn encode(&self, frame: &VideoFrame) -> Result<EncodedPicture, ConduitError> {
        if frame.format() != PixelFormat::Rgba8 {
            return Err(ConduitError::Unsupported("non-RGBA frames"));
        }

        let width = frame.width();
        let height = frame.height();
        let row_bytes = (width as usize)
            .checked_mul(4)
            .ok_or(ConduitError::Invalid("picture row size overflows"))?;

        // The codec reads tightly packed rows. A frame whose rows are padded is
        // copied once; a `VideoFrame::new` frame is already tight and is borrowed.
        let rgba: Cow<'_, [u8]> = if frame.stride() == row_bytes {
            Cow::Borrowed(frame.data().as_ref())
        } else {
            let mut tight = Vec::with_capacity(row_bytes.saturating_mul(height as usize));

            for row in 0..height {
                tight.extend_from_slice(frame.row(row));
            }

            Cow::Owned(tight)
        };

        let picture =
            crate::codec::encode::picture_from_rgba(width, height, ENCODED_LAYOUT, rgba.as_ref())?;
        let payload = crate::codec::encode::encode(&picture, ENCODED_QUALITY)?;

        Ok(EncodedPicture {
            layout: ENCODED_LAYOUT,
            payload,
        })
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
    fn rejects_frames_that_are_not_rgba() {
        let pixels: Arc<[u8]> = vec![0u8; 64 * 4 * 16].into();
        let frame = VideoFrame::new(PixelFormat::Bgra8, 64, 16, pixels).expect("well formed frame");

        assert!(matches!(
            ShqEncoder.encode(&frame),
            Err(ConduitError::Unsupported(_))
        ));
    }
}
