//! The intra picture codec (SHQ payloads) of `docs/protocol/video.md`.
//!
//! The codec implementation lives in the separate [`shq`] crate: the bitstream
//! syntax, the block arithmetic, the tables and the encoder are all there now. This
//! module is the compatibility seam that keeps the paths the relay already used, and
//! maps the crate's [`shq::Error`] back to [`ConduitError`], the error type every
//! other part of the relay speaks.
//!
//! Geometry and the colour layout still come from the caller, which reads them from
//! the video extension header (§3.2); the wrapper's own width, height and layout
//! digit are informational and are ignored (§7.1). [`Layout`] is the codec's own
//! layout enum re-exported, and [`Field`] is the relay's wire enum, converted at this
//! seam because the codec names the same field positions with its own type.
//!
//! # Not implemented
//!
//! - The legacy wrapper and slices (§3.6) are out of scope; [`decode_legacy`] is a
//!   documented placeholder that returns [`ConduitError::Unsupported`].
//! - Changed-region (`IDNR`) payloads (§3.7) are out of scope; [`decode_regions`] is a
//!   placeholder that returns [`ConduitError::Unsupported`].
//! - Precision-mode output (§6.5): the wrapper's high-precision flag is accepted but
//!   the decoder always returns 8-bit planes.
//!
//! The points where the format description is silent or ambiguous, and how the
//! implementation resolves them, are documented in the [`shq`] crate.

use avconduit_core::ConduitError;

pub use crate::wire::Field;
pub use shq::{Error, Layout, Picture, Plane, Sampling};

/// Decodes one new-format SHQ payload into 8-bit planes.
///
/// `width`, `height` and `layout` are the caller's geometry and FourCC from the video
/// extension header (§3.2); `field` is its field position. A field picture carries the
/// field's own height (§2.1), so the caller passes that height.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] for every rejection rule of §3.9 that applies to
/// this path — a bad first byte, a FourCC that is not one of the five, `field_id` 3,
/// a zero dimension, geometry above the implementation limit, a short or inconsistent
/// payload, a bad chunk size, a skip run past the row, a malformed AC code, an AC scan
/// index above 63, or any field that crosses the end of its row chunk.
///
/// Returns [`ConduitError::Unsupported`] for the legacy variant (§3.6) and for
/// changed-region payloads (§3.7).
pub fn decode(
    payload: &[u8],
    layout: Layout,
    width: u32,
    height: u32,
    field: Field,
) -> Result<Picture, ConduitError> {
    shq::decode(payload, layout, width, height, field.into()).map_err(from_shq)
}

/// Placeholder for the legacy wrapper and slices of §3.6.
///
/// The legacy variant is out of scope: it has no macroblock syntax, no skip runs and
/// no block kinds (§4.10), and its two-field heuristic is marked unverified in the
/// specification itself (§3.6, §8.4). This entry point exists so the gap is visible
/// rather than forgotten; it always returns [`ConduitError::Unsupported`].
///
/// # Errors
///
/// Always returns [`ConduitError::Unsupported`].
pub fn decode_legacy(
    payload: &[u8],
    layout: Layout,
    width: u32,
    height: u32,
    field: Field,
) -> Result<Picture, ConduitError> {
    shq::decode_legacy(payload, layout, width, height, field.into()).map_err(from_shq)
}

/// Placeholder for the changed-region container of §3.7.
///
/// An `IDNR` payload is a list of rectangles, each an independent SHQ picture. It is
/// a different container from a picture and is out of scope here. This entry point
/// exists so the gap is visible rather than forgotten; it always returns
/// [`ConduitError::Unsupported`].
///
/// # Errors
///
/// Always returns [`ConduitError::Unsupported`].
pub fn decode_regions(payload: &[u8]) -> Result<Picture, ConduitError> {
    shq::decode_regions(payload).map_err(from_shq)
}

/// The encoding half of the codec.
///
/// [`encode()`] writes one picture in the new-format bitstream and
/// [`picture_from_rgba`] builds the [`Picture`] both directions share from 8-bit
/// RGBA. Both forward to the [`shq`] crate and report its errors as
/// [`ConduitError`], as the relay's callers expect.
pub mod encode {
    use avconduit_core::ConduitError;
    use shq::Picture;

    use crate::wire::Layout;

    use super::from_shq;

    /// Encodes one 8-bit picture into one new-format SHQ payload.
    ///
    /// `quality` is the §3.3 quality, 1–99.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when `quality` is outside 1..=99, when a
    /// dimension is zero or above the wrapper's 16-bit fields (§2.5), when the picture
    /// is above the implementation limit (§2.5), when the layout is not one of the
    /// five intra layouts (§2.2), when a plane is shorter than the geometry the layout
    /// declares, or when a row's bitstream would not fit the chunk's 24-bit size field
    /// (§3.5).
    pub fn encode(picture: &Picture, quality: u8) -> Result<Vec<u8>, ConduitError> {
        shq::encode(picture, quality).map_err(from_shq)
    }

    /// Builds the picture one layout needs from an 8-bit RGBA buffer.
    ///
    /// The conversion is limited-range Y′CbCr with pair-averaged chroma (§2.2), and
    /// alpha is copied straight through when the layout carries it.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when a dimension is zero or above the
    /// wrapper's 16-bit fields (§2.5), when the picture is above the implementation
    /// limit (§2.5), when the layout is not one of the five intra layouts (§2.2), or
    /// when `rgba` is shorter than `width × height × 4` bytes.
    pub fn picture_from_rgba(
        width: u32,
        height: u32,
        layout: Layout,
        rgba: &[u8],
    ) -> Result<Picture, ConduitError> {
        shq::picture_from_rgba(width, height, layout, rgba).map_err(from_shq)
    }
}

pub use encode::{encode, picture_from_rgba};

/// Converts a wire field position into the codec's own enum.
impl From<Field> for shq::Field {
    fn from(field: Field) -> Self {
        match field {
            Field::Progressive => Self::Progressive,
            Field::First => Self::First,
            Field::Second => Self::Second,
            Field::Unspecified => Self::Unspecified,
        }
    }
}

/// Maps the extracted crate's error onto the relay's without inventing variants.
fn from_shq(error: Error) -> ConduitError {
    match error {
        Error::Invalid(message) => ConduitError::Invalid(message),
        Error::Unsupported(message) => ConduitError::Unsupported(message),
        // `shq::Error` is `#[non_exhaustive]`. A variant this build does not know
        // still reaches the caller as "this build cannot do it" rather than a panic.
        _ => ConduitError::Unsupported("the codec reported an error this build does not name"),
    }
}
