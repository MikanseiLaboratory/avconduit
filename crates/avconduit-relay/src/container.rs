//! Turning a container into pixels.
//!
//! This is the seam between the wire format and the rest of the stack: it reads
//! the container header, reads the picture header, decodes the payload and
//! converts the planes to RGBA. Nothing here touches a socket, so it can be
//! tested against a container built by hand.

use std::sync::Arc;

use avconduit_core::{
    ColorMatrix, ColorRange, ConduitError, PixelFormat, PlanarPicture, PlaneView, VideoFrame,
    planes_to_rgba8,
};

use crate::codec::{self, Picture, Plane};
use crate::wire::{FrameHeader, Kind, PictureHeader};

/// Splits a picture container into its header and payload.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the container is truncated or does not
/// carry a picture, and [`ConduitError::Unsupported`] when the payload is
/// scrambled.
pub fn split_picture(container: &[u8]) -> Result<(PictureHeader, &[u8]), ConduitError> {
    let header = FrameHeader::parse(container)?;

    if header.kind != Kind::Video {
        return Err(ConduitError::Invalid("container does not carry a picture"));
    }

    if header.scrambled {
        return Err(ConduitError::Unsupported("scrambled containers"));
    }

    let header_range = header
        .header_range()
        .ok_or(ConduitError::Invalid("container header length overflows"))?;
    let payload_range = header
        .payload_range()
        .ok_or(ConduitError::Invalid("container payload length overflows"))?;

    let extension = container
        .get(header_range)
        .ok_or(ConduitError::Invalid("container is truncated"))?;
    let payload = container
        .get(payload_range)
        .ok_or(ConduitError::Invalid("container is truncated"))?;

    Ok((PictureHeader::parse(extension)?, payload))
}

/// Decodes one picture container into an RGBA picture.
///
/// The conversion uses the colour description the picture's metadata carries, and the
/// documented Rec. 709, limited-range default when it carries none (`video.md` §2.2,
/// §2.4). The frame also reports the source depth the metadata stated (§2.3), or the
/// documented 8-bit default when it stated none.
///
/// # Errors
///
/// Returns the header, codec or colour errors that apply; see
/// [`split_picture`], [`codec::decode`] and [`planes_to_rgba8`].
pub fn decode_picture(container: &[u8]) -> Result<VideoFrame, ConduitError> {
    let (header, payload) = split_picture(container)?;
    let described = crate::wire::color::parse_description(&header.metadata);
    let color = described.color.unwrap_or_default();
    let (matrix, range) = color.coefficients();
    let picture = codec::decode(
        payload,
        header.layout,
        header.width,
        header.height,
        header.field,
    )?;
    let frame = to_rgba(&picture, matrix, range)?;

    // Keep whether the container claimed a description or a depth apart from what they
    // were read as, on the same terms as the session receiver.
    let frame = match described.color {
        Some(declared) => frame.with_color(declared),
        None => frame,
    };

    Ok(match described.depth {
        Some(declared) => frame.with_bit_depth(declared),
        None => frame,
    })
}

/// Decodes one picture container with an explicit colour description.
///
/// The explicit `matrix` and `range` win over anything the picture's metadata says; a
/// caller that wants the picture's own description uses [`decode_picture`].
///
/// # Errors
///
/// Returns the header, codec or colour errors that apply.
pub fn decode_picture_with(
    container: &[u8],
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<VideoFrame, ConduitError> {
    let (header, payload) = split_picture(container)?;
    let picture = codec::decode(
        payload,
        header.layout,
        header.width,
        header.height,
        header.field,
    )?;

    to_rgba(&picture, matrix, range)
}

/// Converts a decoded picture's planes to one RGBA frame.
fn to_rgba(
    picture: &Picture,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<VideoFrame, ConduitError> {
    let planes = &picture.planes;

    let planar = PlanarPicture {
        luma: view(&planes[0]),
        cb: view(&planes[1]),
        cr: view(&planes[2]),
        alpha: if planes[3].width == 0 {
            None
        } else {
            Some(view(&planes[3]))
        },
    };

    let width = planar.luma.width;
    let height = planar.luma.height;
    let needed = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    let mut rgba = vec![0u8; needed];
    planes_to_rgba8(&planar, &mut rgba, matrix, range)?;

    VideoFrame::new(
        PixelFormat::Rgba8,
        width,
        height,
        Arc::from(rgba.into_boxed_slice()),
    )
}

fn view(plane: &Plane) -> PlaneView<'_> {
    PlaneView {
        data: &plane.data,
        width: plane.width,
        height: plane.height,
        stride: plane.stride,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Field, Layout};
    use avconduit_core::{BitDepth, ColorDescription, ColorMatrixKind};

    /// Builds the flat 64 × 16 picture documented in `video.md` §3.5: one row of
    /// skipped macroblocks, every sample mid-grey.
    fn flat_container() -> Vec<u8> {
        flat_container_with("")
    }

    /// The same documented picture, with `metadata` in its header.
    fn flat_container_with(metadata: &str) -> Vec<u8> {
        let header = PictureHeader {
            layout: Layout::Shq2,
            width: 64,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field: Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: metadata.to_owned(),
        }
        .encode();

        let mut payload = Vec::new();
        payload.extend_from_slice(&[0xC6, 0x40, 0x00, 0x10, 0x00, 0x20, 0x00, 0x00]);
        payload.extend_from_slice(&[0x04, 0x00, 0x00, 0x0C]);
        payload.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

        let container = FrameHeader {
            kind: Kind::Video,
            version: 2,
            scrambled: false,
            header_len: header.len() as u32,
            data_len: payload.len() as u32,
        }
        .encode();

        let mut out = Vec::new();
        out.extend_from_slice(&container);
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);

        out
    }

    /// A container of one uniformly coloured picture, with `metadata` in its header.
    fn colour_container(metadata: &str) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(64 * 16 * 4);

        for _ in 0..64 * 16 {
            rgba.extend_from_slice(&[200, 60, 40, 0xFF]);
        }

        let picture = crate::codec::picture_from_rgba(64, 16, Layout::Shq2, &rgba).expect("planes");
        let payload = crate::codec::encode(&picture, 98).expect("payload");
        let header = PictureHeader {
            layout: Layout::Shq2,
            width: 64,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field: Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: metadata.to_owned(),
        }
        .encode();

        let container = FrameHeader {
            kind: Kind::Video,
            version: 2,
            scrambled: false,
            header_len: header.len() as u32,
            data_len: payload.len() as u32,
        }
        .encode();

        let mut out = Vec::new();
        out.extend_from_slice(&container);
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);

        out
    }

    #[test]
    fn decodes_the_documented_flat_picture() {
        let frame = decode_picture(&flat_container()).expect("decode");

        assert_eq!(frame.width(), 64);
        assert_eq!(frame.height(), 16);
        assert_eq!(frame.format(), PixelFormat::Rgba8);

        // The planes hold 128; at limited range that luma is slightly above the
        // 125.5 midpoint of 16..235, so the fixed-point conversion yields 130.
        for pixel in frame.data().as_chunks::<4>().0 {
            assert_eq!(pixel, &[130, 130, 130, 0xFF]);
        }
    }

    #[test]
    fn decodes_a_picture_with_the_matrix_its_metadata_names() {
        let description = ColorDescription {
            matrix: ColorMatrixKind::Bt601,
            ..ColorDescription::DEFAULT
        };
        let container = colour_container(&crate::wire::color::metadata(description));
        let frame = decode_picture(&container).expect("decode");

        assert_eq!(frame.color(), description);
        assert_eq!(frame.declared_color(), Some(description));

        // The conversion is the one the description names, and it is not the default.
        let direct = decode_picture_with(&container, ColorMatrix::BT601, ColorRange::Limited)
            .expect("decode with Rec. 601");
        let default = decode_picture_with(&container, ColorMatrix::BT709, ColorRange::Limited)
            .expect("decode with Rec. 709");

        assert_eq!(frame.data().as_ref(), direct.data().as_ref());
        assert_ne!(direct.data().as_ref(), default.data().as_ref());
    }

    /// The source depth of §2.3 rides in the same document and is reported on the frame
    /// the container decodes to; a container that states none reports the documented
    /// 8-bit default without a claim.
    #[test]
    fn decodes_a_picture_that_states_its_source_depth() {
        let container = colour_container(&crate::wire::color::metadata_with_depth(
            ColorDescription::DEFAULT,
            Some(BitDepth::Twelve),
        ));
        let frame = decode_picture(&container).expect("decode");

        assert_eq!(frame.bit_depth(), BitDepth::Twelve);
        assert_eq!(frame.declared_bit_depth(), Some(BitDepth::Twelve));

        let plain = colour_container("");
        let frame = decode_picture(&plain).expect("decode");

        assert_eq!(frame.bit_depth(), BitDepth::Eight);
        assert_eq!(frame.declared_bit_depth(), None);
    }

    #[test]
    fn reads_the_picture_header() {
        let container = flat_container();
        let (header, payload) = split_picture(&container).expect("split");

        assert_eq!(header.layout, Layout::Shq2);
        assert_eq!((header.width, header.height), (64, 16));
        assert_eq!(payload.len(), 16);
    }

    #[test]
    fn rejects_a_container_that_is_not_a_picture() {
        let mut container = flat_container();
        container[0..2].copy_from_slice(&5u16.to_le_bytes());

        assert!(decode_picture(&container).is_err());
    }

    #[test]
    fn rejects_a_scrambled_container() {
        let mut container = flat_container();
        container[1] |= 0x80;

        assert!(matches!(
            decode_picture(&container),
            Err(ConduitError::Unsupported(_))
        ));
    }

    #[test]
    fn rejects_a_truncated_container() {
        let mut container = flat_container();
        container.truncate(container.len() - 4);

        assert!(decode_picture(&container).is_err());
    }
}
