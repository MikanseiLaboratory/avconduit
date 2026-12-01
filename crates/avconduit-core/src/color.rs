//! Colour conversion between the picture layouts a caller hands over and 8-bit RGBA.
//!
//! The kernels here are the reference implementation: plain, safe Rust that
//! every vector path must match. They are written to be easy to verify against
//! a capture, not to be the last word on speed.

use crate::error::ConduitError;
use crate::frame::PixelFormat;

/// The primaries a picture's samples are defined in (`video.md` §2.4).
///
/// The names are the ones the wire uses; the variants are kept apart even where two
/// describe the same coefficients, so that a description read from a peer and written
/// back is unchanged. [`ColorPrimaries::normalised`] gives the equivalence the
/// documents state: `bt_601` is treated as `bt_709`, and `bt_2100` as `bt_2020`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorPrimaries {
    /// Rec. 601, standard definition; its coefficients are those of Rec. 709 here.
    Bt601,
    /// Rec. 709, high definition; the documented default.
    #[default]
    Bt709,
    /// Rec. 2020, ultra-high definition.
    Bt2020,
    /// Rec. 2100, whose primaries are read as Rec. 2020.
    Bt2100,
}

impl ColorPrimaries {
    /// The name this value has on the wire.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Bt601 => "bt_601",
            Self::Bt709 => "bt_709",
            Self::Bt2020 => "bt_2020",
            Self::Bt2100 => "bt_2100",
        }
    }

    /// Reads a wire name, or `None` when the documents do not accept it.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "bt_601" => Some(Self::Bt601),
            "bt_709" => Some(Self::Bt709),
            "bt_2020" => Some(Self::Bt2020),
            "bt_2100" => Some(Self::Bt2100),
            _ => None,
        }
    }

    /// The primaries that describe the same colour space.
    ///
    /// `video.md` §2.4: `bt_601` is treated as `bt_709` and `bt_2100` as `bt_2020`.
    pub const fn normalised(self) -> Self {
        match self {
            Self::Bt601 => Self::Bt709,
            Self::Bt2100 => Self::Bt2020,
            other => other,
        }
    }
}

/// The transfer function a picture's samples are defined by (`video.md` §2.4).
///
/// The transfer function is carried and exposed, but it does not change the
/// conversion into RGBA: this library performs no tone mapping, so an HDR picture is
/// converted with its matrix and range like any other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorTransfer {
    /// Rec. 601, standard definition.
    Bt601,
    /// Rec. 709, high definition; the documented default.
    #[default]
    Bt709,
    /// Rec. 2020, ultra-high definition.
    Bt2020,
    /// Rec. 2100's hybrid log-gamma, a high-dynamic-range function.
    Bt2100Hlg,
    /// Rec. 2100's perceptual quantiser, a high-dynamic-range function.
    Bt2100Pq,
}

impl ColorTransfer {
    /// The name this value has on the wire.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Bt601 => "bt_601",
            Self::Bt709 => "bt_709",
            Self::Bt2020 => "bt_2020",
            Self::Bt2100Hlg => "bt_2100_hlg",
            Self::Bt2100Pq => "bt_2100_pq",
        }
    }

    /// Reads a wire name, or `None` when the documents do not accept it.
    ///
    /// `video.md` §2.4 says an unknown transfer function is treated as SDR, which is
    /// the documented default [`ColorTransfer::Bt709`]; a caller that wants that
    /// fallback uses [`ColorTransfer::default`].
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "bt_601" => Some(Self::Bt601),
            "bt_709" => Some(Self::Bt709),
            "bt_2020" => Some(Self::Bt2020),
            "bt_2100_hlg" => Some(Self::Bt2100Hlg),
            "bt_2100_pq" => Some(Self::Bt2100Pq),
            _ => None,
        }
    }

    /// Whether this is one of the high-dynamic-range functions.
    pub const fn is_hdr(self) -> bool {
        matches!(self, Self::Bt2100Hlg | Self::Bt2100Pq)
    }
}

/// The luma coefficients a picture's samples are defined with (`video.md` §2.4).
///
/// `bt_2100` is read as `bt_2020`, which is the same treatment the transfer function's
/// name gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorMatrixKind {
    /// Rec. 601 weights, `(Kr, Kb) = (0.299, 0.114)`.
    Bt601,
    /// Rec. 709 weights, `(Kr, Kb) = (0.2126, 0.0722)`; the documented default.
    #[default]
    Bt709,
    /// Rec. 2020 weights, `(Kr, Kb) = (0.2627, 0.0593)`.
    Bt2020,
    /// Rec. 2100, whose weights are read as Rec. 2020's.
    Bt2100,
}

impl ColorMatrixKind {
    /// The name this value has on the wire.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Bt601 => "bt_601",
            Self::Bt709 => "bt_709",
            Self::Bt2020 => "bt_2020",
            Self::Bt2100 => "bt_2100",
        }
    }

    /// Reads a wire name, or `None` when the documents do not accept it.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "bt_601" => Some(Self::Bt601),
            "bt_709" => Some(Self::Bt709),
            "bt_2020" => Some(Self::Bt2020),
            "bt_2100" => Some(Self::Bt2100),
            _ => None,
        }
    }

    /// The coefficients the conversion applies.
    ///
    /// `video.md` §2.4: `bt_2100` is read as `bt_2020`.
    pub const fn coefficients(self) -> ColorMatrix {
        match self {
            Self::Bt601 => ColorMatrix::BT601,
            Self::Bt709 => ColorMatrix::BT709,
            Self::Bt2020 | Self::Bt2100 => ColorMatrix::BT2020,
        }
    }
}

/// How a picture describes its colour space (`video.md` §2.4).
///
/// The primaries, transfer function and matrix travel in the colour-info element of the
/// picture's XML metadata; the range, which that element cannot express, travels in its
/// companion element (§2.2, §2.4). A picture that carries no description is converted
/// with the documented defaults: Rec. 709, limited range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ColorDescription {
    /// The primaries the samples are defined in.
    pub primaries: ColorPrimaries,

    /// The transfer function the samples are defined by.
    pub transfer: ColorTransfer,

    /// The matrix coefficients of the samples.
    pub matrix: ColorMatrixKind,

    /// Whether the codes span the whole code space or the video range.
    pub range: ColorRange,
}

impl ColorDescription {
    /// The description a picture carries when it declares none (`video.md` §2.4).
    pub const DEFAULT: Self = Self {
        primaries: ColorPrimaries::Bt709,
        transfer: ColorTransfer::Bt709,
        matrix: ColorMatrixKind::Bt709,
        range: ColorRange::Limited,
    };

    /// The coefficients and range a conversion into RGBA uses.
    pub const fn coefficients(self) -> (ColorMatrix, ColorRange) {
        (self.matrix.coefficients(), self.range)
    }
}

/// The primaries the conversion assumes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorMatrix {
    /// Weight of red in luma.
    pub kr: f32,
    /// Weight of blue in luma.
    pub kb: f32,
}

impl ColorMatrix {
    /// Rec. 601, the standard-definition primaries.
    pub const BT601: Self = Self {
        kr: 0.299,
        kb: 0.114,
    };

    /// Rec. 709, the high-definition primaries.
    pub const BT709: Self = Self {
        kr: 0.2126,
        kb: 0.0722,
    };

    /// Rec. 2020, the ultra-high-definition primaries.
    pub const BT2020: Self = Self {
        kr: 0.2627,
        kb: 0.0593,
    };

    /// The weight of green in luma.
    fn kg(self) -> f32 {
        1.0 - self.kr - self.kb
    }
}

/// Whether sample values span the whole code space or the video range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorRange {
    /// Every 10-bit code, 0 through 1023.
    Full,
    /// The video range used by professional equipment.
    #[default]
    Limited,
}

impl ColorRange {
    const MID: f32 = 512.0;

    fn luma(self) -> (f32, f32) {
        match self {
            Self::Full => (0.0, 1023.0),
            Self::Limited => (64.0, 940.0),
        }
    }

    fn chroma_half(self) -> f32 {
        match self {
            Self::Full => 512.0,
            Self::Limited => 448.0,
        }
    }

    /// The name this value has on the wire (`video.md` §2.4).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Limited => "limited",
            Self::Full => "full",
        }
    }

    /// Reads a wire name, or `None` when the documents do not accept it.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "limited" => Some(Self::Limited),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

#[inline]
fn read10(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

#[inline]
fn write10(bytes: &mut [u8], at: usize, value: u16) {
    let pair = value.to_le_bytes();
    bytes[at] = pair[0];
    bytes[at + 1] = pair[1];
}

#[inline]
fn to_code(value: f32, lo: f32, hi: f32) -> u16 {
    let scaled = value * (hi - lo) + lo;
    let clamped = scaled.clamp(0.0, 1023.0);

    // Round half away from zero; the inputs are never negative here.
    (clamped + 0.5) as u16
}

#[inline]
fn to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Turns a normalised chroma value into its code: zero sits at mid-scale and
/// the two extremes of `half` reach the ends of the range.
#[inline]
fn to_chroma(value: f32, half: f32) -> u16 {
    let code = (ColorRange::MID + value * half).clamp(0.0, 1023.0);

    // The code is never negative, so adding half a step and truncating rounds
    // to nearest without needing a floating-point `round`.
    (code + 0.5) as u16
}

/// Converts interleaved 10-bit 4:2:2 to 8-bit RGBA.
///
/// The source holds `Y0 U Y1 V` as four 16-bit words per two pixels, matching
/// the 4 bytes per pixel of the destination. Both dimensions must suit 4:2:2:
/// the width must be even.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd,
/// or either buffer is too small.
pub fn yuv422p10_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate(src, dst, width, height)?;

    let (y_lo, y_hi) = range.luma();
    let chroma_half = range.chroma_half();
    let kg = matrix.kg();
    let red_from_cr = 2.0 * (1.0 - matrix.kr);
    let blue_from_cb = 2.0 * (1.0 - matrix.kb);
    let green_from_cr = 2.0 * matrix.kr * (1.0 - matrix.kr) / kg;
    let green_from_cb = 2.0 * matrix.kb * (1.0 - matrix.kb) / kg;

    for row in 0..height {
        let base = row * width;

        for column in (0..width).step_by(2) {
            let at = (base + column) * 4;

            let y0 = (f32::from(read10(src, at)) - y_lo) / (y_hi - y_lo);
            let cb = (f32::from(read10(src, at + 2)) - ColorRange::MID) / chroma_half;
            let y1 = (f32::from(read10(src, at + 4)) - y_lo) / (y_hi - y_lo);
            let cr = (f32::from(read10(src, at + 6)) - ColorRange::MID) / chroma_half;

            for (offset, luma) in [(0, y0), (4, y1)] {
                let red = luma + red_from_cr * cr;
                let blue = luma + blue_from_cb * cb;
                let green = luma - green_from_cr * cr - green_from_cb * cb;

                dst[at + offset] = to_byte(red);
                dst[at + offset + 1] = to_byte(green);
                dst[at + offset + 2] = to_byte(blue);
                dst[at + offset + 3] = 0xFF;
            }
        }
    }

    Ok(())
}

/// Converts 8-bit RGBA to interleaved 10-bit 4:2:2.
///
/// Chroma is averaged over each pair of pixels. Alpha is dropped.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd,
/// or either buffer is too small.
pub fn rgba_to_yuv422p10(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate(src, dst, width, height)?;

    let (y_lo, y_hi) = range.luma();
    let chroma_half = range.chroma_half();
    let kg = matrix.kg();
    let red_to_cr = 2.0 * (1.0 - matrix.kr);
    let blue_to_cb = 2.0 * (1.0 - matrix.kb);

    for row in 0..height {
        let base = row * width;

        for column in (0..width).step_by(2) {
            let at = (base + column) * 4;

            let (r0, g0, b0) = rgba_at(src, at);
            let (r1, g1, b1) = rgba_at(src, at + 4);

            let y0 = matrix.kr * r0 + kg * g0 + matrix.kb * b0;
            let y1 = matrix.kr * r1 + kg * g1 + matrix.kb * b1;

            let cb = ((b0 - y0) + (b1 - y1)) * 0.5 / blue_to_cb;
            let cr = ((r0 - y0) + (r1 - y1)) * 0.5 / red_to_cr;

            write10(dst, at, to_code(y0, y_lo, y_hi));
            write10(dst, at + 2, to_chroma(cb, chroma_half));
            write10(dst, at + 4, to_code(y1, y_lo, y_hi));
            write10(dst, at + 6, to_chroma(cr, chroma_half));
        }
    }

    Ok(())
}

#[inline]
fn rgba_at(bytes: &[u8], at: usize) -> (f32, f32, f32) {
    (
        f32::from(bytes[at]) / 255.0,
        f32::from(bytes[at + 1]) / 255.0,
        f32::from(bytes[at + 2]) / 255.0,
    )
}

// ---------------------------------------------------------------------------
// Packed, 16-bit and 4:4:4 input layouts
//
// A capture API often hands over the picture in one of these layouts already, so
// the sender should not have to convert it first. Each kernel below produces the
// same 8-bit RGBA the planar decoder produces from the same samples, using the
// protocol's fixed-point arithmetic (`video.md` §6.6), so a packed picture and an
// equivalent planar one reach the codec as the same bytes.
// ---------------------------------------------------------------------------

/// Converts 8-bit `RGBX` to 8-bit RGBA.
///
/// The fourth byte of each pixel is padding, not alpha: it is ignored and the
/// resulting picture is opaque.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the stride is narrower
/// than one row, or either buffer is too small.
pub fn rgbx8_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::Rgbx8, src, dst, width, height, stride)?;
    let row_bytes = width * 4;

    for row in 0..height {
        let start = row * stride;
        let source = &src[start..start + row_bytes];
        let target = &mut dst[row * row_bytes..][..row_bytes];

        for (pixel, channel) in source
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target.as_chunks_mut::<4>().0.iter_mut())
        {
            channel.copy_from_slice(&[pixel[0], pixel[1], pixel[2], 0xFF]);
        }
    }

    Ok(())
}

/// Converts 8-bit `BGRX` to 8-bit RGBA.
///
/// The fourth byte of each pixel is padding, not alpha: it is ignored and the
/// resulting picture is opaque.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the stride is narrower
/// than one row, or either buffer is too small.
pub fn bgrx8_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::Bgrx8, src, dst, width, height, stride)?;
    let row_bytes = width * 4;

    for row in 0..height {
        let start = row * stride;
        let source = &src[start..start + row_bytes];
        let target = &mut dst[row * row_bytes..][..row_bytes];

        for (pixel, channel) in source
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target.as_chunks_mut::<4>().0.iter_mut())
        {
            channel.copy_from_slice(&[pixel[2], pixel[1], pixel[0], 0xFF]);
        }
    }

    Ok(())
}

/// Converts 8-bit packed `UYVY` 4:2:2 to 8-bit RGBA.
///
/// One macro-pixel per two pixels, in memory order `U0 Y0 V0 Y1`, and its two chroma
/// samples apply to both pixels of the pair. The chroma is not interpolated: each
/// pair shares the U and V it was given, which is the siting the documents call
/// `pair-average` (`video.md` §2.2).
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd (a
/// macro-pixel describes two pixels), the stride is narrower than one row, or either
/// buffer is too small.
pub fn uyvy8_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::Uyvy8, src, dst, width, height, stride)?;
    let coefficients = coefficients(matrix, range);
    let row_bytes = width * 2;

    for row in 0..height {
        let start = row * stride;
        let source = &src[start..start + row_bytes];
        let target = &mut dst[row * width * 4..][..width * 4];

        for (pair, macro_pixel) in source.as_chunks::<4>().0.iter().enumerate() {
            let cb = i64::from(macro_pixel[0]) - 128;
            let cr = i64::from(macro_pixel[2]) - 128;

            for (offset, luma) in [(0, macro_pixel[1]), (4, macro_pixel[3])] {
                let (red, green, blue) = yuv_to_rgb(i64::from(luma), cb, cr, &coefficients);
                let at = pair * 8 + offset;

                target[at] = red;
                target[at + 1] = green;
                target[at + 2] = blue;
                target[at + 3] = 0xFF;
            }
        }
    }

    Ok(())
}

/// Converts 8-bit packed `UYVA` 4:2:2:4 to 8-bit RGBA.
///
/// The colour plane is [`uyvy8_to_rgba`]'s; the alpha plane follows it at
/// `stride × height` bytes, with one byte per pixel and `width` bytes per row. Alpha
/// is full range and is copied straight through.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd, the
/// stride is narrower than one row, or either buffer is too small for both planes.
pub fn uyva8_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::Uyva8, src, dst, width, height, stride)?;
    let coefficients = coefficients(matrix, range);
    let row_bytes = width * 2;
    let colour_plane = stride
        .checked_mul(height)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;
    let alpha_plane = &src[colour_plane..];

    for row in 0..height {
        let start = row * stride;
        let source = &src[start..start + row_bytes];
        let alpha = &alpha_plane[row * width..][..width];
        let target = &mut dst[row * width * 4..][..width * 4];

        for (pair, macro_pixel) in source.as_chunks::<4>().0.iter().enumerate() {
            let cb = i64::from(macro_pixel[0]) - 128;
            let cr = i64::from(macro_pixel[2]) - 128;
            let pair_start = pair * 2;

            for (offset, (luma, opacity)) in [
                (0, (macro_pixel[1], alpha[pair_start])),
                (4, (macro_pixel[3], alpha[pair_start + 1])),
            ] {
                let (red, green, blue) = yuv_to_rgb(i64::from(luma), cb, cr, &coefficients);
                let at = pair * 8 + offset;

                target[at] = red;
                target[at + 1] = green;
                target[at + 2] = blue;
                target[at + 3] = opacity;
            }
        }
    }

    Ok(())
}

/// Converts 16-bit semi-planar `P216` 4:2:2 to 8-bit RGBA.
///
/// The buffer holds a Y plane and then a plane of interleaved U,V pairs, both with the
/// same row stride. Each sample is a little-endian 16-bit word carrying the 8-bit code
/// `v` as `v << 8` (`video.md` §2.3), so the high byte is the code and the low byte is
/// below the depth this library reconstructs at; it is ignored.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd, the
/// stride is narrower than one row, or either buffer is too small for both planes.
pub fn p216_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::P216, src, dst, width, height, stride)?;
    let coefficients = coefficients(matrix, range);
    let row_bytes = width * 2;
    let planes = stride
        .checked_mul(height)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;
    let (luma_plane, chroma_plane) = src.split_at(planes);

    for row in 0..height {
        let start = row * stride;
        let luma = &luma_plane[start..start + row_bytes];
        let chroma = &chroma_plane[start..start + row_bytes];
        let target = &mut dst[row * width * 4..][..width * 4];

        for pair in 0..width / 2 {
            let y0 = read16_high(luma, pair * 4);
            let y1 = read16_high(luma, pair * 4 + 2);
            let cb = i64::from(read16_high(chroma, pair * 4)) - 128;
            let cr = i64::from(read16_high(chroma, pair * 4 + 2)) - 128;

            for (offset, luma) in [(0, y0), (4, y1)] {
                let (red, green, blue) = yuv_to_rgb(i64::from(luma), cb, cr, &coefficients);
                let at = pair * 8 + offset;

                target[at] = red;
                target[at + 1] = green;
                target[at + 2] = blue;
                target[at + 3] = 0xFF;
            }
        }
    }

    Ok(())
}

/// Converts 16-bit semi-planar `PA16` 4:2:2:4 to 8-bit RGBA.
///
/// The colour planes are [`p216_to_rgba`]'s; the alpha plane follows them at
/// `2 × stride × height` bytes, one 16-bit word per pixel with the same row stride.
/// Alpha is full range at its own depth, and its high byte is the 8-bit value.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero, the width is odd, the
/// stride is narrower than one row, or either buffer is too small for all three
/// planes.
pub fn pa16_to_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    let (width, height) = validate_frame(PixelFormat::Pa16, src, dst, width, height, stride)?;
    let coefficients = coefficients(matrix, range);
    let row_bytes = width * 2;
    let planes = stride
        .checked_mul(height)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;
    let colour_bytes = planes
        .checked_mul(2)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;
    let (colour, alpha_plane) = src.split_at(colour_bytes);
    let (luma_plane, chroma_plane) = colour.split_at(planes);

    for row in 0..height {
        let start = row * stride;
        let luma = &luma_plane[start..start + row_bytes];
        let chroma = &chroma_plane[start..start + row_bytes];
        let alpha = &alpha_plane[start..start + row_bytes];
        let target = &mut dst[row * width * 4..][..width * 4];

        for pair in 0..width / 2 {
            let cb = i64::from(read16_high(chroma, pair * 4)) - 128;
            let cr = i64::from(read16_high(chroma, pair * 4 + 2)) - 128;

            for (offset, pixel) in [(0, pair * 2), (4, pair * 2 + 1)] {
                let luma_sample = read16_high(luma, pixel * 2);
                let opacity = read16_high(alpha, pixel * 2);
                let (red, green, blue) = yuv_to_rgb(i64::from(luma_sample), cb, cr, &coefficients);
                let at = pair * 8 + offset;

                target[at] = red;
                target[at + 1] = green;
                target[at + 2] = blue;
                target[at + 3] = opacity;
            }
        }
    }

    Ok(())
}

/// Reads the 8-bit code out of a little-endian 16-bit sample.
///
/// `video.md` §2.3 carries an 8-bit value `v` as `v << 8`, so the high byte is the
/// code and the low byte is precision below the depth a picture is reconstructed at.
#[inline]
fn read16_high(bytes: &[u8], at: usize) -> u8 {
    (u16::from_le_bytes([bytes[at], bytes[at + 1]]) >> 8) as u8
}

/// One luma and one chroma pair, through the protocol's fixed-point coefficients.
#[inline]
fn yuv_to_rgb(luma: i64, cb: i64, cr: i64, coefficients: &Coefficients) -> (u8, u8, u8) {
    let yv = (luma - i64::from(coefficients.yo)) * coefficients.ky;

    (
        clamp_channel(yv + coefficients.kcr_r * cr),
        clamp_channel(yv + coefficients.kcb_g * cb + coefficients.kcr_g * cr),
        clamp_channel(yv + coefficients.kcb_b * cb),
    )
}

/// Validates a frame against its geometry and the output buffer.
///
/// The stride and the buffer sizes are checked before any sample is read, so a short
/// buffer is refused rather than indexed past.
fn validate_frame(
    format: PixelFormat,
    src: &[u8],
    dst: &[u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Result<(usize, usize), ConduitError> {
    if width == 0 || height == 0 {
        return Err(ConduitError::Invalid("picture has a zero dimension"));
    }

    if format.chroma_subsampled() && !width.is_multiple_of(2) {
        return Err(ConduitError::Invalid("4:2:2 needs an even width"));
    }

    let row = format
        .plane_row_bytes(0, width)
        .ok_or(ConduitError::Invalid("picture row size overflows"))?;

    if stride < row {
        return Err(ConduitError::Invalid(
            "frame stride is narrower than one row",
        ));
    }

    let needed_src = format
        .frame_bytes(width, height, stride)
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    if src.len() < needed_src {
        return Err(ConduitError::Invalid("picture buffer is too small"));
    }

    let width = width as usize;
    let height = height as usize;
    let needed_dst = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    if dst.len() < needed_dst {
        return Err(ConduitError::Invalid("output buffer is too small"));
    }

    Ok((width, height))
}

fn validate(
    src: &[u8],
    dst: &[u8],
    width: u32,
    height: u32,
) -> Result<(usize, usize), ConduitError> {
    if width == 0 || height == 0 {
        return Err(ConduitError::Invalid("picture has a zero dimension"));
    }

    if !width.is_multiple_of(2) {
        return Err(ConduitError::Invalid("4:2:2 needs an even width"));
    }

    let width = width as usize;
    let height = height as usize;
    let needed = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    if src.len() < needed || dst.len() < needed {
        return Err(ConduitError::Invalid("picture buffer is too small"));
    }

    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);

        for y in 0..height {
            for x in 0..width {
                rgba.push((x * 255 / width) as u8);
                rgba.push((y * 255 / height) as u8);
                rgba.push(((x + y) * 255 / (width + height)) as u8);
                rgba.push(0xFF);
            }
        }

        rgba
    }

    #[test]
    fn round_trip_stays_close() {
        let (width, height) = (64, 8);
        let rgba = gradient(width, height);
        let mut yuv = vec![0u8; rgba.len()];
        let mut back = vec![0u8; rgba.len()];

        rgba_to_yuv422p10(
            &rgba,
            &mut yuv,
            width,
            height,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("encode");
        yuv422p10_to_rgba(
            &yuv,
            &mut back,
            width,
            height,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("decode");

        let mut worst = 0u8;
        for (original, decoded) in rgba.chunks(4).zip(back.chunks(4)) {
            for channel in 0..3 {
                worst = worst.max(original[channel].abs_diff(decoded[channel]));
            }
            assert_eq!(decoded[3], 0xFF);
        }

        assert!(worst <= 3, "worst channel error was {worst}");
    }

    #[test]
    fn rejects_odd_widths() {
        let mut yuv = vec![0u8; 64];

        assert!(
            rgba_to_yuv422p10(
                &[0u8; 64],
                &mut yuv,
                3,
                2,
                ColorMatrix::BT709,
                ColorRange::Full
            )
            .is_err()
        );
    }

    #[test]
    fn luma_weights_sum_to_one() {
        for matrix in [ColorMatrix::BT601, ColorMatrix::BT709, ColorMatrix::BT2020] {
            assert!((matrix.kg() + matrix.kr + matrix.kb - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn the_documented_defaults_are_rec_709_limited() {
        let description = ColorDescription::default();

        assert_eq!(description, ColorDescription::DEFAULT);
        assert_eq!(description.primaries, ColorPrimaries::Bt709);
        assert_eq!(description.transfer, ColorTransfer::Bt709);
        assert_eq!(description.matrix, ColorMatrixKind::Bt709);
        assert_eq!(description.range, ColorRange::Limited);
        assert_eq!(
            description.coefficients(),
            (ColorMatrix::BT709, ColorRange::Limited)
        );
    }

    /// The accepted names, and the two equivalences `video.md` §2.4 states.
    #[test]
    fn the_wire_names_and_fallbacks_are_the_documented_ones() {
        let primaries = [
            ("bt_601", ColorPrimaries::Bt601),
            ("bt_709", ColorPrimaries::Bt709),
            ("bt_2020", ColorPrimaries::Bt2020),
            ("bt_2100", ColorPrimaries::Bt2100),
        ];

        for (name, value) in primaries {
            assert_eq!(ColorPrimaries::from_name(name), Some(value));
            assert_eq!(value.wire_name(), name);
        }

        let transfer = [
            ("bt_601", ColorTransfer::Bt601),
            ("bt_709", ColorTransfer::Bt709),
            ("bt_2020", ColorTransfer::Bt2020),
            ("bt_2100_hlg", ColorTransfer::Bt2100Hlg),
            ("bt_2100_pq", ColorTransfer::Bt2100Pq),
        ];

        for (name, value) in transfer {
            assert_eq!(ColorTransfer::from_name(name), Some(value));
            assert_eq!(value.wire_name(), name);
        }

        let matrices = [
            ("bt_601", ColorMatrixKind::Bt601),
            ("bt_709", ColorMatrixKind::Bt709),
            ("bt_2020", ColorMatrixKind::Bt2020),
            ("bt_2100", ColorMatrixKind::Bt2100),
        ];

        for (name, value) in matrices {
            assert_eq!(ColorMatrixKind::from_name(name), Some(value));
            assert_eq!(value.wire_name(), name);
        }

        // A name the documents do not list is not accepted, which is what lets the
        // reader fall back and say so.
        assert_eq!(ColorPrimaries::from_name("bt_999"), None);
        assert_eq!(ColorTransfer::from_name("bt_999"), None);
        assert_eq!(ColorMatrixKind::from_name("bt_999"), None);
        assert_eq!(ColorRange::from_name("wide"), None);

        // The documented equivalences.
        assert_eq!(ColorPrimaries::Bt601.normalised(), ColorPrimaries::Bt709);
        assert_eq!(ColorPrimaries::Bt2100.normalised(), ColorPrimaries::Bt2020);
        assert_eq!(ColorPrimaries::Bt2020.normalised(), ColorPrimaries::Bt2020);
        assert_eq!(ColorMatrixKind::Bt2100.coefficients(), ColorMatrix::BT2020);

        assert_eq!(ColorRange::from_name("limited"), Some(ColorRange::Limited));
        assert_eq!(ColorRange::from_name("full"), Some(ColorRange::Full));
        assert_eq!(ColorRange::Limited.wire_name(), "limited");
        assert_eq!(ColorRange::Full.wire_name(), "full");

        assert!(!ColorTransfer::Bt709.is_hdr());
        assert!(ColorTransfer::Bt2100Hlg.is_hdr());
        assert!(ColorTransfer::Bt2100Pq.is_hdr());
    }

    /// The two matrices this work turns into a caller-visible difference.
    #[test]
    fn rec_601_is_converted_with_rec_601_coefficients() {
        // One chroma sample over two pixels: luma 92, Cb 105 and Cr 190. `Cr` is above
        // neutral, and red grows with `2·(1 − Kr)` — 1.5748 for Rec. 709 but 1.402 for
        // Rec. 601 — so the same sample must come out redder under Rec. 709.
        let luma = [92u8; 2];
        let cb = [105u8];
        let cr = [190u8];
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &luma,
                width: 2,
                height: 1,
                stride: 2,
            },
            cb: PlaneView {
                data: &cb,
                width: 1,
                height: 1,
                stride: 1,
            },
            cr: PlaneView {
                data: &cr,
                width: 1,
                height: 1,
                stride: 1,
            },
            alpha: None,
        };

        let mut rec709 = [0u8; 2 * 4];
        let mut rec601 = [0u8; 2 * 4];
        let mut full = [0u8; 2 * 4];

        planes_to_rgba8(
            &picture,
            &mut rec709,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert with Rec. 709");
        planes_to_rgba8(
            &picture,
            &mut rec601,
            ColorMatrix::BT601,
            ColorRange::Limited,
        )
        .expect("convert with Rec. 601");
        planes_to_rgba8(&picture, &mut full, ColorMatrix::BT709, ColorRange::Full)
            .expect("convert full range");

        assert_ne!(rec709, rec601, "the coefficients must change the picture");
        assert!(
            rec601[0] < rec709[0],
            "Rec. 601's smaller red-from-Cr weight must make red lower: {rec601:?} vs {rec709:?}"
        );
        // Cb is below neutral, so the smaller blue-from-Cb weight of Rec. 601 leaves
        // blue higher than Rec. 709 does.
        assert!(
            rec601[2] > rec709[2],
            "Rec. 601's smaller blue-from-Cb weight must make blue higher: {rec601:?} vs {rec709:?}"
        );
        assert_ne!(full, rec709, "the range must change the conversion");
    }
}

// ---------------------------------------------------------------------------
// Planar 8-bit pictures
//
// A decoder hands over three (or four) planes; a renderer needs pixels. The
// arithmetic below is the fixed-point form the protocol fixes, so that two
// independent renderers agree bit for bit (`docs/protocol/video.md` §6.6).
// ---------------------------------------------------------------------------

/// A borrowed 8-bit plane.
///
/// `width` and `height` are the samples that belong to the picture; `stride` may
/// be larger, which is the usual case for a decoded picture padded to whole
/// macroblocks.
#[derive(Clone, Copy, Debug)]
pub struct PlaneView<'a> {
    /// The samples, row by row.
    pub data: &'a [u8],
    /// Samples per row that belong to the picture.
    pub width: u32,
    /// Rows that belong to the picture.
    pub height: u32,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
}

/// The planes of one decoded picture.
#[derive(Clone, Copy, Debug)]
pub struct PlanarPicture<'a> {
    /// Y′, full resolution.
    pub luma: PlaneView<'a>,
    /// Cb, subsampled according to the layout.
    pub cb: PlaneView<'a>,
    /// Cr, subsampled according to the layout.
    pub cr: PlaneView<'a>,
    /// A, full resolution, when the layout carries one.
    pub alpha: Option<PlaneView<'a>>,
}

/// The fixed-point coefficients of one conversion.
/// The pixel geometry a conversion works in.
#[derive(Clone, Copy)]
struct Geometry {
    width: usize,
    height: usize,
    chroma_width: usize,
    chroma_height: usize,
    step_x: usize,
    step_y: usize,
}

#[derive(Clone, Copy)]
struct Coefficients {
    ky: i64,
    kcr_r: i64,
    kcb_g: i64,
    kcr_g: i64,
    kcb_b: i64,
    yo: i32,
}

fn coefficients(matrix: ColorMatrix, range: ColorRange) -> Coefficients {
    let kg = matrix.kg();

    // 255/219 and 255/224 are the video-range scale factors for 8-bit samples.
    let (ys, cs, yo) = match range {
        ColorRange::Limited => (255.0 / 219.0, 255.0 / 224.0, 16.0),
        ColorRange::Full => (1.0, 1.0, 0.0),
    };

    Coefficients {
        ky: round_fixed(ys * 65536.0),
        kcr_r: round_fixed(2.0 * (1.0 - matrix.kr) * cs * 65536.0),
        kcb_g: round_fixed(-2.0 * (1.0 - matrix.kb) * matrix.kb / kg * cs * 65536.0),
        kcr_g: round_fixed(-2.0 * (1.0 - matrix.kr) * matrix.kr / kg * cs * 65536.0),
        kcb_b: round_fixed(2.0 * (1.0 - matrix.kb) * cs * 65536.0),
        yo: yo as i32,
    }
}

/// Rounds away from zero, which is what the protocol's fixed-point form does.
#[inline]
fn round_fixed(value: f32) -> i64 {
    if value >= 0.0 {
        (value + 0.5) as i64
    } else {
        (value - 0.5) as i64
    }
}

/// Converts 8-bit Y′CbCr planes to 8-bit RGBA.
///
/// Chroma is replicated, not interpolated: each chroma sample covers
/// `ceil(width / chroma_width)` pixels and `ceil(height / chroma_height)` rows.
/// Alpha, when present, is copied straight through.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the output is too small or a plane is
/// shorter than the geometry it declares.
pub fn planes_to_rgba8(
    picture: &PlanarPicture<'_>,
    out: &mut [u8],
    matrix: ColorMatrix,
    range: ColorRange,
) -> Result<(), ConduitError> {
    convert_with(picture, out, matrix, range, true)
}

/// The conversion itself, with the choice of path exposed so that the vector and
/// scalar loops can be compared against each other.
fn convert_with(
    picture: &PlanarPicture<'_>,
    out: &mut [u8],
    matrix: ColorMatrix,
    range: ColorRange,
    vector: bool,
) -> Result<(), ConduitError> {
    let width = picture.luma.width as usize;
    let height = picture.luma.height as usize;

    if width == 0 || height == 0 {
        return Err(ConduitError::Invalid("picture has a zero dimension"));
    }

    let needed = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    if out.len() < needed {
        return Err(ConduitError::Invalid("output buffer is too small"));
    }

    for plane in [
        Some(picture.luma),
        Some(picture.cb),
        Some(picture.cr),
        picture.alpha,
    ]
    .into_iter()
    .flatten()
    {
        let rows = plane.height as usize;
        let needed = plane
            .stride
            .checked_mul(rows)
            .ok_or(ConduitError::Invalid("plane size overflows"))?;

        if plane.data.len() < needed {
            return Err(ConduitError::Invalid("plane is shorter than its geometry"));
        }
    }

    let chroma_width = picture.cb.width.max(1) as usize;
    let chroma_height = picture.cb.height.max(1) as usize;
    let step_x = width.div_ceil(chroma_width).max(1);
    let step_y = height.div_ceil(chroma_height).max(1);

    let c = coefficients(matrix, range);

    // Eight pixels at a time where the geometry allows it; the scalar loop below is
    // both the fallback and the definition the vector path is tested against.
    #[cfg(target_arch = "x86_64")]
    if vector && crate::simd::SimdCaps::detect().avx2 {
        // SAFETY: the geometry was validated above and the CPU reports AVX2.
        let geometry = Geometry {
            width,
            height,
            chroma_width,
            chroma_height,
            step_x,
            step_y,
        };

        // SAFETY: the geometry was validated above and the CPU reports AVX2.
        if unsafe { convert_rows_avx2(picture, &geometry, &c, out) } {
            return Ok(());
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    let _ = vector;

    for row in 0..height {
        let chroma_row = (row / step_y).min(chroma_height - 1);
        let cb_row = chroma_row * picture.cb.stride;
        let cr_row = chroma_row * picture.cr.stride;

        for column in 0..width {
            let chroma_column = (column / step_x).min(chroma_width - 1);

            let luma = i64::from(picture.luma.data[row * picture.luma.stride + column]);
            let cb = i64::from(picture.cb.data[cb_row + chroma_column]) - 128;
            let cr = i64::from(picture.cr.data[cr_row + chroma_column]) - 128;

            let yv = (luma - i64::from(c.yo)) * c.ky;

            let red = clamp_channel(yv + c.kcr_r * cr);
            let green = clamp_channel(yv + c.kcb_g * cb + c.kcr_g * cr);
            let blue = clamp_channel(yv + c.kcb_b * cb);

            let alpha = match picture.alpha {
                Some(alpha) => alpha.data[row * alpha.stride + column],
                None => 0xFF,
            };

            let at = (row * width + column) * 4;
            out[at] = red;
            out[at + 1] = green;
            out[at + 2] = blue;
            out[at + 3] = alpha;
        }
    }

    Ok(())
}

#[inline]
fn clamp_channel(sum: i64) -> u8 {
    ((sum + 32_768) >> 16).clamp(0, 255) as u8
}
/// Converts eight pixels at a time with AVX2.
///
/// Returns whether it handled the whole picture. The geometry it does not cover — a
/// chroma step other than one or two, a width below one vector, an alpha plane that is
/// not laid out like the luma plane — is left to the scalar loop, which is also what
/// this is checked against. An alpha plane is otherwise handled by the same kernel:
/// alpha is copied, not computed, so it only changes where the fourth byte of a pixel
/// comes from.
///
/// The arithmetic is the scalar one in 32 bits: the intermediate sums stay below 2^31
/// because a sample is at most 255 and the fixed-point scale is 2^16.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn convert_rows_avx2(
    picture: &PlanarPicture<'_>,
    geometry: &Geometry,
    c: &Coefficients,
    out: &mut [u8],
) -> bool {
    if !vector_kernel_handles(picture, geometry) {
        return false;
    }

    if picture.alpha.is_some() {
        convert_rows_kernel::<true>(picture, geometry, c, out)
    } else {
        convert_rows_kernel::<false>(picture, geometry, c, out)
    }
}

/// Whether the AVX2 kernel can take the whole picture.
///
/// The scalar loop reads alpha at the luma row and column, so a picture with an alpha
/// plane only goes through the kernel when that addresses the whole plane the caller
/// validated — anything else stays with the loop that has the bounds checks.
#[cfg(target_arch = "x86_64")]
fn vector_kernel_handles(picture: &PlanarPicture<'_>, geometry: &Geometry) -> bool {
    if !(geometry.step_x == 1 || geometry.step_x == 2) || geometry.width < 8 {
        return false;
    }

    match picture.alpha {
        None => true,
        Some(alpha) => {
            alpha.width as usize == geometry.width
                && alpha.height as usize == geometry.height
                && alpha.stride >= geometry.width
        }
    }
}

/// The conversion loop, monomorphised on whether there is an alpha plane.
///
/// Both directions of the fourth byte are written once: `WITH_ALPHA` picks between a
/// copy of the alpha sample and the opaque value the scalar loop uses. The four output
/// bytes of a pixel are assembled in one register and stored as one word, which is why
/// the layout of `out` is taken as pixels rather than bytes.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn convert_rows_kernel<const WITH_ALPHA: bool>(
    picture: &PlanarPicture<'_>,
    geometry: &Geometry,
    c: &Coefficients,
    out: &mut [u8],
) -> bool {
    use core::arch::x86_64::*;

    let Geometry {
        width,
        height,
        chroma_width,
        chroma_height,
        step_x,
        step_y,
    } = *geometry;

    let ky = _mm256_set1_epi32(c.ky as i32);
    let kcr_r = _mm256_set1_epi32(c.kcr_r as i32);
    let kcb_g = _mm256_set1_epi32(c.kcb_g as i32);
    let kcr_g = _mm256_set1_epi32(c.kcr_g as i32);
    let kcb_b = _mm256_set1_epi32(c.kcb_b as i32);
    let yo = _mm256_set1_epi32(c.yo);
    let mid = _mm256_set1_epi32(32_768);
    let chroma_mid = _mm256_set1_epi32(128);
    let zero = _mm256_setzero_si256();
    let top = _mm256_set1_epi32(255);
    let opaque = _mm256_set1_epi32(0xFF);

    let alpha = picture.alpha;
    let (pixels, _) = out[..width * height * 4].as_chunks_mut::<4>();

    // Two pixels share one chroma sample when the chroma is subsampled, so the four
    // samples a vector block covers have to be spread over its eight lanes.
    let duplicate = _mm256_setr_epi32(0, 0, 1, 1, 2, 2, 3, 3);

    for row in 0..height {
        let luma_row = row * picture.luma.stride;
        let chroma_row = (row / step_y).min(chroma_height - 1);
        let cb_row = chroma_row * picture.cb.stride;
        let cr_row = chroma_row * picture.cr.stride;
        let alpha_row = alpha.map_or(0, |plane| row * plane.stride);
        let base = row * width;

        let mut column = 0;

        while column + 8 <= width {
            let luma = _mm256_cvtepu8_epi32(_mm_loadl_epi64(
                picture
                    .luma
                    .data
                    .as_ptr()
                    .add(luma_row + column)
                    .cast::<__m128i>(),
            ));

            let (cb_values, cr_values) = if step_x == 1 {
                let cb = _mm256_cvtepu8_epi32(_mm_loadl_epi64(
                    picture
                        .cb
                        .data
                        .as_ptr()
                        .add(cb_row + column)
                        .cast::<__m128i>(),
                ));
                let cr = _mm256_cvtepu8_epi32(_mm_loadl_epi64(
                    picture
                        .cr
                        .data
                        .as_ptr()
                        .add(cr_row + column)
                        .cast::<__m128i>(),
                ));

                (cb, cr)
            } else {
                // Two pixels share one chroma sample; the block starts on an even
                // column, so four samples cover it. One four-byte load and a lane
                // permutation duplicate each sample instead of eight scalar loads.
                let half = column / 2;
                let cb = picture.cb.data.as_ptr().add(cb_row + half);
                let cr = picture.cr.data.as_ptr().add(cr_row + half);

                (
                    _mm256_permutevar8x32_epi32(
                        _mm256_cvtepu8_epi32(_mm_cvtsi32_si128(core::ptr::read_unaligned(
                            cb.cast::<i32>(),
                        ))),
                        duplicate,
                    ),
                    _mm256_permutevar8x32_epi32(
                        _mm256_cvtepu8_epi32(_mm_cvtsi32_si128(core::ptr::read_unaligned(
                            cr.cast::<i32>(),
                        ))),
                        duplicate,
                    ),
                )
            };

            let yv = _mm256_mullo_epi32(_mm256_sub_epi32(luma, yo), ky);
            let cbv = _mm256_sub_epi32(cb_values, chroma_mid);
            let crv = _mm256_sub_epi32(cr_values, chroma_mid);

            let red = _mm256_add_epi32(yv, _mm256_mullo_epi32(crv, kcr_r));
            let green = _mm256_add_epi32(
                _mm256_add_epi32(yv, _mm256_mullo_epi32(cbv, kcb_g)),
                _mm256_mullo_epi32(crv, kcr_g),
            );
            let blue = _mm256_add_epi32(yv, _mm256_mullo_epi32(cbv, kcb_b));

            let alphas = match alpha {
                Some(plane) if WITH_ALPHA => _mm256_cvtepu8_epi32(_mm_loadl_epi64(
                    plane
                        .data
                        .as_ptr()
                        .add(alpha_row + column)
                        .cast::<__m128i>(),
                )),
                _ => opaque,
            };

            // R in the low byte, then G, B and A: one word per pixel, and the eight
            // words are stored as one vector rather than unpacked byte by byte.
            let rg = _mm256_or_si256(
                clamp_avx2(red, mid, zero, top),
                _mm256_slli_epi32(clamp_avx2(green, mid, zero, top), 8),
            );
            let ba = _mm256_or_si256(
                _mm256_slli_epi32(clamp_avx2(blue, mid, zero, top), 16),
                _mm256_slli_epi32(alphas, 24),
            );

            _mm256_storeu_si256(
                pixels.as_mut_ptr().add(base + column).cast::<__m256i>(),
                _mm256_or_si256(rg, ba),
            );

            column += 8;
        }

        // The remainder of the row, and any row the vector loop did not finish.
        for column in column..width {
            let chroma_column = (column / step_x).min(chroma_width - 1);

            let luma = i64::from(picture.luma.data[luma_row + column]);
            let cb = i64::from(picture.cb.data[cb_row + chroma_column]) - 128;
            let cr = i64::from(picture.cr.data[cr_row + chroma_column]) - 128;

            let yv = (luma - i64::from(c.yo)) * c.ky;

            let alpha_byte = match alpha {
                Some(plane) if WITH_ALPHA => plane.data[alpha_row + column],
                _ => 0xFF,
            };

            pixels[base + column] = [
                clamp_channel(yv + c.kcr_r * cr),
                clamp_channel(yv + c.kcb_g * cb + c.kcr_g * cr),
                clamp_channel(yv + c.kcb_b * cb),
                alpha_byte,
            ];
        }
    }

    true
}

/// The scalar clamp, eight lanes at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "the whole body is one kernel; every operation in it needs the target feature the caller checked for"
)]
unsafe fn clamp_avx2(
    value: core::arch::x86_64::__m256i,
    mid: core::arch::x86_64::__m256i,
    zero: core::arch::x86_64::__m256i,
    top: core::arch::x86_64::__m256i,
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::*;

    let shifted = _mm256_srai_epi32(_mm256_add_epi32(value, mid), 16);

    _mm256_max_epi32(_mm256_min_epi32(shifted, top), zero)
}

#[cfg(test)]
mod planar_tests {
    use super::*;

    fn neutral(luma: u8, width: u32, height: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (
            vec![luma; (width * height) as usize],
            vec![128u8; (width.div_ceil(2) * height) as usize],
            vec![128u8; (width.div_ceil(2) * height) as usize],
        )
    }

    #[test]
    fn limited_range_end_points() {
        for (luma, expected) in [(16u8, 0u8), (235, 255), (126, 128)] {
            let (y, cb, cr) = neutral(luma, 4, 2);
            let picture = PlanarPicture {
                luma: PlaneView {
                    data: &y,
                    width: 4,
                    height: 2,
                    stride: 4,
                },
                cb: PlaneView {
                    data: &cb,
                    width: 2,
                    height: 2,
                    stride: 2,
                },
                cr: PlaneView {
                    data: &cr,
                    width: 2,
                    height: 2,
                    stride: 2,
                },
                alpha: None,
            };
            let mut out = vec![0u8; 4 * 2 * 4];

            planes_to_rgba8(&picture, &mut out, ColorMatrix::BT709, ColorRange::Limited)
                .expect("convert");

            assert_eq!(&out[0..4], &[expected, expected, expected, 0xFF]);
        }
    }

    #[test]
    fn full_range_end_points() {
        let (y, cb, cr) = neutral(0, 2, 1);
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &y,
                width: 2,
                height: 1,
                stride: 2,
            },
            cb: PlaneView {
                data: &cb,
                width: 1,
                height: 1,
                stride: 1,
            },
            cr: PlaneView {
                data: &cr,
                width: 1,
                height: 1,
                stride: 1,
            },
            alpha: None,
        };
        let mut out = vec![0u8; 2 * 4];

        planes_to_rgba8(&picture, &mut out, ColorMatrix::BT709, ColorRange::Full).expect("convert");

        assert_eq!(&out[0..4], &[0, 0, 0, 0xFF]);
    }

    #[test]
    fn chroma_is_replicated_not_interpolated() {
        // Two chroma samples across four pixels: 90 and 160.
        let y = vec![126u8; 4];
        let cb = vec![90u8, 160u8];
        let cr = vec![128u8; 2];
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &y,
                width: 4,
                height: 1,
                stride: 4,
            },
            cb: PlaneView {
                data: &cb,
                width: 2,
                height: 1,
                stride: 2,
            },
            cr: PlaneView {
                data: &cr,
                width: 2,
                height: 1,
                stride: 2,
            },
            alpha: None,
        };
        let mut out = vec![0u8; 4 * 4];

        planes_to_rgba8(&picture, &mut out, ColorMatrix::BT709, ColorRange::Limited)
            .expect("convert");

        assert_eq!(out[2], out[6], "pixel 1 shares the first chroma sample");
        assert_eq!(out[10], out[14], "pixel 3 shares the second chroma sample");
        assert_ne!(out[2], out[10]);
    }

    #[test]
    fn alpha_is_copied_through() {
        let y = vec![126u8; 2];
        let cb = vec![128u8; 1];
        let cr = vec![128u8; 1];
        let a = vec![0xABu8; 2];
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &y,
                width: 2,
                height: 1,
                stride: 2,
            },
            cb: PlaneView {
                data: &cb,
                width: 1,
                height: 1,
                stride: 1,
            },
            cr: PlaneView {
                data: &cr,
                width: 1,
                height: 1,
                stride: 1,
            },
            alpha: Some(PlaneView {
                data: &a,
                width: 2,
                height: 1,
                stride: 2,
            }),
        };
        let mut out = vec![0u8; 2 * 4];

        planes_to_rgba8(&picture, &mut out, ColorMatrix::BT709, ColorRange::Limited)
            .expect("convert");

        assert_eq!(out[3], 0xAB);
        assert_eq!(out[7], 0xAB);
    }

    #[test]
    fn rejects_short_buffers() {
        let (y, cb, cr) = neutral(126, 4, 2);
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &y,
                width: 4,
                height: 2,
                stride: 4,
            },
            cb: PlaneView {
                data: &cb,
                width: 2,
                height: 2,
                stride: 2,
            },
            cr: PlaneView {
                data: &cr,
                width: 2,
                height: 2,
                stride: 2,
            },
            alpha: None,
        };
        let mut out = vec![0u8; 8];

        assert!(
            planes_to_rgba8(&picture, &mut out, ColorMatrix::BT709, ColorRange::Limited).is_err()
        );
    }

    /// The vector path must produce exactly what the scalar path produces.
    ///
    /// Not "close": the same bytes. Anything else would mean the two disagree about a
    /// round, a clamp or an edge column, and a caller that switched machines would see
    /// a different picture.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_vector_path_matches_the_scalar_path() {
        use crate::simd::SimdCaps;

        if !SimdCaps::detect().avx2 {
            return;
        }

        // Chroma steps of one and two, widths that are and are not a multiple of the
        // vector width, and heights that exercise the chroma row mapping.
        let cases = [
            (8usize, 8usize, 1usize, 1usize),
            (37, 23, 2, 2),
            (64, 32, 2, 1),
            (33, 17, 1, 1),
            (16, 4, 2, 2),
            (71, 13, 1, 2),
        ];

        let mut seed = 0x1234_5678u32;

        for (width, height, step_x, step_y) in cases {
            let chroma_width = width.div_ceil(step_x);
            let chroma_height = height.div_ceil(step_y);

            let luma: Vec<u8> = (0..width * height)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

                    (seed >> 16) as u8
                })
                .collect();
            let cb: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

                    (seed >> 16) as u8
                })
                .collect();
            let cr: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

                    (seed >> 16) as u8
                })
                .collect();

            let picture = PlanarPicture {
                luma: PlaneView {
                    data: &luma,
                    stride: width,
                    width: width as u32,
                    height: height as u32,
                },
                cb: PlaneView {
                    data: &cb,
                    stride: chroma_width,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                },
                cr: PlaneView {
                    data: &cr,
                    stride: chroma_width,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                },
                alpha: None,
            };

            for matrix in [ColorMatrix::BT709, ColorMatrix::BT601] {
                for range in [ColorRange::Limited, ColorRange::Full] {
                    let mut scalar = vec![0u8; width * height * 4];
                    let mut vector = vec![0u8; width * height * 4];

                    convert_with(&picture, &mut scalar, matrix, range, false).expect("scalar");
                    convert_with(&picture, &mut vector, matrix, range, true).expect("vector");

                    assert_eq!(
                        scalar, vector,
                        "{width}x{height} step {step_x}x{step_y}, {matrix:?} {range:?}"
                    );
                }
            }
        }
    }

    /// A picture with an alpha plane must go through the vector kernel and come out
    /// byte for byte what the scalar loop writes.
    ///
    /// The case that matters is an odd width: every row then ends in a partial vector,
    /// so the scalar loop inside the kernel and the vector blocks write neighbouring
    /// pixels of the same row. 79 × 41 is 3 239 pixels of that shape, and the alpha
    /// samples are a pattern rather than a constant, so a fourth byte that is copied
    /// through by accident cannot pass by being `0xFF` everywhere.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_alpha_vector_path_matches_the_scalar_path() {
        use crate::simd::SimdCaps;

        if !SimdCaps::detect().avx2 {
            return;
        }

        let mut seed = 0x9E37_79B9u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            (seed >> 16) as u8
        };

        // Odd width and odd height first — 3 239 pixels with a partial vector on every
        // row — then the cases around one vector, then a whole 1080-row width.
        let cases = [
            (79usize, 41usize, 2usize, 2usize),
            (79, 41, 1, 1),
            (13, 7, 2, 2),
            (9, 5, 2, 1),
            (8, 3, 2, 2),
            (1920, 9, 2, 2),
        ];

        for (width, height, step_x, step_y) in cases {
            let chroma_width = width.div_ceil(step_x);
            let chroma_height = height.div_ceil(step_y);

            let luma: Vec<u8> = (0..width * height).map(|_| sample()).collect();
            let cb: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| sample())
                .collect();
            let cr: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| sample())
                .collect();
            let alpha: Vec<u8> = (0..width * height).map(|_| sample()).collect();

            let picture = PlanarPicture {
                luma: PlaneView {
                    data: &luma,
                    width: width as u32,
                    height: height as u32,
                    stride: width,
                },
                cb: PlaneView {
                    data: &cb,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                    stride: chroma_width,
                },
                cr: PlaneView {
                    data: &cr,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                    stride: chroma_width,
                },
                alpha: Some(PlaneView {
                    data: &alpha,
                    width: width as u32,
                    height: height as u32,
                    stride: width,
                }),
            };

            // The comparison is only worth something when the vector path is the one
            // under test rather than the scalar loop run twice.
            let geometry = Geometry {
                width,
                height,
                chroma_width,
                chroma_height,
                step_x,
                step_y,
            };

            assert!(
                vector_kernel_handles(&picture, &geometry),
                "{width}x{height} step {step_x}x{step_y} with alpha must take the vector path"
            );

            for matrix in [ColorMatrix::BT709, ColorMatrix::BT601] {
                for range in [ColorRange::Limited, ColorRange::Full] {
                    let mut scalar = vec![0u8; width * height * 4];
                    let mut vector = vec![0u8; width * height * 4];

                    convert_with(&picture, &mut scalar, matrix, range, false).expect("scalar");
                    convert_with(&picture, &mut vector, matrix, range, true).expect("vector");

                    assert_eq!(
                        scalar, vector,
                        "{width}x{height} step {step_x}x{step_y} with alpha, {matrix:?} {range:?}"
                    );

                    // Alpha is copied, never computed: every fourth byte must be the
                    // sample the alpha plane carries at that pixel.
                    for (index, pixel) in vector.as_chunks::<4>().0.iter().enumerate() {
                        assert_eq!(pixel[3], alpha[index], "{width}x{height} alpha at {index}");
                    }
                }
            }
        }
    }

    /// The five protocol layouts, at the geometry the decoder gives them.
    ///
    /// `SHQ0` is 4:2:0, `SHQ2` and `SHQ7` are 4:2:2, `SHQ4` and `SHQ9` are 4:4:4,
    /// and the last two carry an alpha plane. Every one of them has a chroma step the
    /// kernel covers, so every one must take the vector path and write the scalar
    /// loop's bytes — odd widths included, because a row then ends in a partial
    /// vector.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn every_protocol_layout_takes_the_vector_path() {
        use crate::simd::SimdCaps;

        if !SimdCaps::detect().avx2 {
            return;
        }

        let mut seed = 0x2545_F491u32;
        let mut sample = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            (seed >> 16) as u8
        };

        // (layout, width, height, chroma step x, step y, alpha)
        let layouts = [
            ("SHQ0", 1919usize, 1079usize, 2usize, 2usize, false),
            ("SHQ2", 1920, 1080, 2, 1, false),
            ("SHQ4", 1921, 1081, 1, 1, false),
            ("SHQ7", 1920, 1080, 2, 1, true),
            ("SHQ9", 1921, 1081, 1, 1, true),
        ];

        for (layout, width, height, step_x, step_y, alpha) in layouts {
            let chroma_width = width.div_ceil(step_x);
            let chroma_height = height.div_ceil(step_y);

            let luma: Vec<u8> = (0..width * height).map(|_| sample()).collect();
            let cb: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| sample())
                .collect();
            let cr: Vec<u8> = (0..chroma_width * chroma_height)
                .map(|_| sample())
                .collect();
            let alpha_plane: Vec<u8> = if alpha {
                (0..width * height).map(|_| sample()).collect()
            } else {
                Vec::new()
            };

            let picture = PlanarPicture {
                luma: PlaneView {
                    data: &luma,
                    width: width as u32,
                    height: height as u32,
                    stride: width,
                },
                cb: PlaneView {
                    data: &cb,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                    stride: chroma_width,
                },
                cr: PlaneView {
                    data: &cr,
                    width: chroma_width as u32,
                    height: chroma_height as u32,
                    stride: chroma_width,
                },
                alpha: alpha.then(|| PlaneView {
                    data: &alpha_plane,
                    width: width as u32,
                    height: height as u32,
                    stride: width,
                }),
            };

            let geometry = Geometry {
                width,
                height,
                chroma_width,
                chroma_height,
                step_x,
                step_y,
            };

            assert!(
                vector_kernel_handles(&picture, &geometry),
                "{layout} at {width}x{height} must take the vector path"
            );

            for matrix in [ColorMatrix::BT709, ColorMatrix::BT601] {
                for range in [ColorRange::Limited, ColorRange::Full] {
                    let mut scalar = vec![0u8; width * height * 4];
                    let mut vector = vec![0u8; width * height * 4];

                    convert_with(&picture, &mut scalar, matrix, range, false).expect("scalar");
                    convert_with(&picture, &mut vector, matrix, range, true).expect("vector");

                    assert_eq!(
                        scalar, vector,
                        "{layout} at {width}x{height}, {matrix:?} {range:?}"
                    );
                }
            }
        }
    }
}

/// The layouts a capture API hands over, checked against bytes written here by hand.
///
/// Each test pins the memory order and the chroma pairing with a literal expected
/// picture, so a swap or a one-sample chroma shift fails on the exact bytes rather than
/// hiding inside a round trip.
#[cfg(test)]
mod layout_tests {
    use super::*;

    /// The four RGBA bytes of a pixel, for comparing a flat slice in readable rows.
    fn pixels(rgba: &[u8]) -> Vec<[u8; 4]> {
        rgba.as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn rgbx_copies_the_channels_and_ignores_the_padding_byte() {
        // 2 × 2, rows tightly packed: R G B X with a different X everywhere.
        let src = [
            10, 20, 30, 0xAA, 40, 50, 60, 0xBB, 70, 80, 90, 0xCC, 100, 110, 120, 0xDD,
        ];
        let mut dst = [0u8; 2 * 2 * 4];

        rgbx8_to_rgba(&src, &mut dst, 2, 2, 8).expect("convert");

        assert_eq!(
            pixels(&dst),
            vec![
                [10, 20, 30, 0xFF],
                [40, 50, 60, 0xFF],
                [70, 80, 90, 0xFF],
                [100, 110, 120, 0xFF],
            ]
        );
    }

    #[test]
    fn bgrx_swaps_red_and_blue_and_ignores_the_padding_byte() {
        // The same picture with blue first: B G R X.
        let src = [
            30, 20, 10, 0xAA, 60, 50, 40, 0xBB, 90, 80, 70, 0xCC, 120, 110, 100, 0xDD,
        ];
        let mut dst = [0u8; 2 * 2 * 4];

        bgrx8_to_rgba(&src, &mut dst, 2, 2, 8).expect("convert");

        assert_eq!(
            pixels(&dst),
            vec![
                [10, 20, 30, 0xFF],
                [40, 50, 60, 0xFF],
                [70, 80, 90, 0xFF],
                [100, 110, 120, 0xFF],
            ]
        );
    }

    /// The picture the two Y′CbCr layouts of this module must agree on.
    ///
    /// Row 0 pairs `(U, Y0, V, Y1)` = `(90, 126, 128, 170)` and `(128, 200, 160, 76)`;
    /// row 1 pairs `(128, 16, 128, 235)` and `(160, 100, 90, 140)`. The second pair of
    /// each row is deliberately off-neutral so a chroma swap or a one-pixel shift
    /// changes the bytes.
    const YUV_ROWS: [[[u8; 4]; 2]; 2] = [
        [[90, 126, 128, 170], [128, 200, 160, 76]],
        [[128, 16, 128, 235], [160, 100, 90, 140]],
    ];

    /// The exact RGBA those codes must become with Rec. 709, limited range.
    ///
    /// Computed from the protocol's fixed-point form (`video.md` §6.6): the luma of
    /// each pixel with the one chroma pair that covers it. Black and white in row 1
    /// pin the limited-range end points, `16 → 0` and `235 → 255`.
    const YUV_RGBA: [[u8; 4]; 8] = [
        [128, 136, 48, 0xFF],
        [179, 187, 99, 0xFF],
        [255, 197, 214, 0xFF],
        [127, 53, 70, 0xFF],
        [0, 0, 0, 0xFF],
        [255, 255, 255, 0xFF],
        [30, 111, 165, 0xFF],
        [76, 158, 212, 0xFF],
    ];

    #[test]
    fn uyvy_pins_the_macro_pixel_order_and_the_chroma_pairing() {
        let mut src = Vec::new();

        for row in YUV_ROWS {
            for macro_pixel in row {
                src.extend_from_slice(&macro_pixel);
            }
        }

        let mut dst = [0u8; 4 * 2 * 4];

        uyvy8_to_rgba(
            &src,
            &mut dst,
            4,
            2,
            8,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert");

        assert_eq!(pixels(&dst), YUV_RGBA);
    }

    /// The packed conversion and the planar decoder must agree byte for byte on the
    /// same codes: a caller's UYVY picture and the same picture received from the
    /// codec are then the same pixels, not merely close ones.
    #[test]
    fn the_packed_conversion_matches_the_planar_decoder() {
        let mut packed = Vec::new();

        for row in YUV_ROWS {
            for macro_pixel in row {
                packed.extend_from_slice(&macro_pixel);
            }
        }

        let luma: Vec<u8> = YUV_ROWS
            .iter()
            .flat_map(|row| {
                row.iter()
                    .flat_map(|macro_pixel| [macro_pixel[1], macro_pixel[3]])
            })
            .collect();
        let cb: Vec<u8> = YUV_ROWS
            .iter()
            .flat_map(|row| row.iter().map(|macro_pixel| macro_pixel[0]))
            .collect();
        let cr: Vec<u8> = YUV_ROWS
            .iter()
            .flat_map(|row| row.iter().map(|macro_pixel| macro_pixel[2]))
            .collect();
        let picture = PlanarPicture {
            luma: PlaneView {
                data: &luma,
                width: 4,
                height: 2,
                stride: 4,
            },
            cb: PlaneView {
                data: &cb,
                width: 2,
                height: 2,
                stride: 2,
            },
            cr: PlaneView {
                data: &cr,
                width: 2,
                height: 2,
                stride: 2,
            },
            alpha: None,
        };
        let mut planar = [0u8; 4 * 2 * 4];

        planes_to_rgba8(
            &picture,
            &mut planar,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("the planar decoder");

        let mut packed_rgba = [0u8; 4 * 2 * 4];

        uyvy8_to_rgba(
            &packed,
            &mut packed_rgba,
            4,
            2,
            8,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("the packed conversion");

        assert_eq!(packed_rgba, planar);
        assert_eq!(pixels(&packed_rgba), YUV_RGBA);
    }

    #[test]
    fn the_smallest_422_picture_converts() {
        // One macro-pixel is the smallest legal 4:2:2 picture: two pixels wide, one
        // line. Its two pixels share the one chroma pair.
        let src = [90u8, 126, 128, 170];
        let mut dst = [0u8; 2 * 4];

        uyvy8_to_rgba(
            &src,
            &mut dst,
            2,
            1,
            4,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert");

        assert_eq!(pixels(&dst), YUV_RGBA[..2].to_vec());
    }

    #[test]
    fn uyva_copies_the_alpha_plane_through() {
        let mut src = Vec::new();

        for row in YUV_ROWS {
            for macro_pixel in row {
                src.extend_from_slice(&macro_pixel);
            }
        }

        // The alpha plane starts at stride × height with one byte per pixel.
        src.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);

        let mut dst = [0u8; 4 * 2 * 4];

        uyva8_to_rgba(
            &src,
            &mut dst,
            4,
            2,
            8,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert");

        let mut expected = YUV_RGBA;

        for (index, pixel) in expected.iter_mut().enumerate() {
            pixel[3] = (index + 1) as u8;
        }

        assert_eq!(pixels(&dst), expected);
    }

    /// The P216 buffer for [`YUV_ROWS`]: a Y plane, then interleaved U,V pairs.
    ///
    /// Each sample is the 8-bit code `v` carried as `v << 8` in a little-endian word
    /// (`video.md` §2.3), which is the bytes `00 v`.
    fn p216_source() -> Vec<u8> {
        let mut src = Vec::new();

        for row in YUV_ROWS {
            for macro_pixel in row {
                src.extend_from_slice(&[0, macro_pixel[1]]);
                src.extend_from_slice(&[0, macro_pixel[3]]);
            }
        }

        for row in YUV_ROWS {
            for macro_pixel in row {
                src.extend_from_slice(&[0, macro_pixel[0], 0, macro_pixel[2]]);
            }
        }

        src
    }

    #[test]
    fn p216_reads_the_high_byte_of_each_sixteen_bit_sample() {
        let src = p216_source();

        assert_eq!(src.len(), 4 * 2 * 4);

        let mut dst = [0u8; 4 * 2 * 4];

        p216_to_rgba(
            &src,
            &mut dst,
            4,
            2,
            8,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert");

        assert_eq!(pixels(&dst), YUV_RGBA);
    }

    #[test]
    fn pa16_copies_the_sixteen_bit_alpha_plane_through() {
        let mut src = p216_source();

        // Alpha is a third plane at 2 × stride × height, one 16-bit word per pixel.
        for value in [10u16, 20, 30, 40, 50, 60, 70, 80] {
            src.extend_from_slice(&(value << 8).to_le_bytes());
        }

        assert_eq!(src.len(), 6 * 2 * 4);

        let mut dst = [0u8; 4 * 2 * 4];

        pa16_to_rgba(
            &src,
            &mut dst,
            4,
            2,
            8,
            ColorMatrix::BT709,
            ColorRange::Limited,
        )
        .expect("convert");

        let mut expected = YUV_RGBA;

        for (index, pixel) in expected.iter_mut().enumerate() {
            // The high byte of `v << 8` is the 8-bit alpha code.
            pixel[3] = ((index + 1) * 10) as u8;
        }

        assert_eq!(pixels(&dst), expected);
    }

    #[test]
    fn padded_rows_are_accepted() {
        // The same 2 × 2 RGBX picture with four bytes of padding after each row.
        let src = [
            10, 20, 30, 0xAA, 40, 50, 60, 0xBB, 0xEE, 0xEE, 0xEE, 0xEE, 70, 80, 90, 0xCC, 100, 110,
            120, 0xDD, 0xEE, 0xEE, 0xEE, 0xEE,
        ];
        let mut dst = [0u8; 2 * 2 * 4];

        rgbx8_to_rgba(&src, &mut dst, 2, 2, 12).expect("convert");

        assert_eq!(
            pixels(&dst),
            vec![
                [10, 20, 30, 0xFF],
                [40, 50, 60, 0xFF],
                [70, 80, 90, 0xFF],
                [100, 110, 120, 0xFF],
            ]
        );
    }

    #[test]
    fn sizes_and_widths_are_checked_before_any_indexing() {
        let mut dst = [0u8; 2 * 2 * 4];

        // One byte short of a tight 2 × 2 RGBX row pair.
        assert!(rgbx8_to_rgba(&[0u8; 15], &mut dst, 2, 2, 8).is_err());

        // A stride narrower than one row.
        assert!(rgbx8_to_rgba(&[0u8; 16], &mut dst, 2, 2, 7).is_err());

        // An output buffer one byte short.
        let mut short = [0u8; 15];
        assert!(rgbx8_to_rgba(&[0u8; 16], &mut short, 2, 2, 8).is_err());

        // The 4:2:2 layouts need an even width, and say so.
        for (format, src) in [
            (PixelFormat::Uyvy8, vec![0u8; 8]),
            (PixelFormat::Uyva8, vec![0u8; 12]),
            (PixelFormat::P216, vec![0u8; 16]),
            (PixelFormat::Pa16, vec![0u8; 24]),
        ] {
            let mut dst = [0u8; 3 * 2 * 4];

            let result = match format {
                PixelFormat::Uyvy8 => uyvy8_to_rgba(
                    &src,
                    &mut dst,
                    3,
                    2,
                    6,
                    ColorMatrix::BT709,
                    ColorRange::Limited,
                ),
                PixelFormat::Uyva8 => uyva8_to_rgba(
                    &src,
                    &mut dst,
                    3,
                    2,
                    6,
                    ColorMatrix::BT709,
                    ColorRange::Limited,
                ),
                PixelFormat::P216 => p216_to_rgba(
                    &src,
                    &mut dst,
                    3,
                    2,
                    6,
                    ColorMatrix::BT709,
                    ColorRange::Limited,
                ),
                PixelFormat::Pa16 => pa16_to_rgba(
                    &src,
                    &mut dst,
                    3,
                    2,
                    6,
                    ColorMatrix::BT709,
                    ColorRange::Limited,
                ),
                _ => unreachable!(),
            };

            match result {
                Err(ConduitError::Invalid(reason)) => {
                    assert!(reason.contains("even width"), "{reason}");
                }
                other => panic!("{format} accepted an odd width: {other:?}"),
            }
        }

        // A 16-bit buffer that is one byte short of its two planes.
        let mut dst = [0u8; 2 * 2 * 4];
        assert!(
            p216_to_rgba(
                &[0u8; 15],
                &mut dst,
                2,
                2,
                4,
                ColorMatrix::BT709,
                ColorRange::Limited
            )
            .is_err()
        );
    }
}
