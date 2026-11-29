//! Colour conversion between 8-bit RGBA and 10-bit 4:2:2.
//!
//! The kernels here are the reference implementation: plain, safe Rust that
//! every vector path must match. They are written to be easy to verify against
//! a capture, not to be the last word on speed.

use crate::error::ConduitError;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorRange {
    /// Every 10-bit code, 0 through 1023.
    Full,
    /// The video range used by professional equipment.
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
/// Returns whether it handled the whole picture. The geometry it does not cover — an
/// alpha plane, a chroma step other than one or two, a width below one vector — is
/// left to the scalar loop, which is also what this is checked against.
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
    use core::arch::x86_64::*;

    let Geometry {
        width,
        height,
        chroma_width,
        chroma_height,
        step_x,
        step_y,
    } = *geometry;

    if picture.alpha.is_some() || !(step_x == 1 || step_x == 2) || width < 8 {
        return false;
    }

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

    for row in 0..height {
        let luma_row = row * picture.luma.stride;
        let chroma_row = (row / step_y).min(chroma_height - 1);
        let cb_row = chroma_row * picture.cb.stride;
        let cr_row = chroma_row * picture.cr.stride;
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
                // column, so four samples cover it.
                let half = column / 2;
                let cb = picture.cb.data.as_ptr().add(cb_row + half);
                let cr = picture.cr.data.as_ptr().add(cr_row + half);

                (
                    _mm256_setr_epi32(
                        i32::from(*cb),
                        i32::from(*cb),
                        i32::from(*cb.add(1)),
                        i32::from(*cb.add(1)),
                        i32::from(*cb.add(2)),
                        i32::from(*cb.add(2)),
                        i32::from(*cb.add(3)),
                        i32::from(*cb.add(3)),
                    ),
                    _mm256_setr_epi32(
                        i32::from(*cr),
                        i32::from(*cr),
                        i32::from(*cr.add(1)),
                        i32::from(*cr.add(1)),
                        i32::from(*cr.add(2)),
                        i32::from(*cr.add(2)),
                        i32::from(*cr.add(3)),
                        i32::from(*cr.add(3)),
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

            let mut reds = [0i32; 8];
            let mut greens = [0i32; 8];
            let mut blues = [0i32; 8];

            _mm256_storeu_si256(
                reds.as_mut_ptr().cast::<__m256i>(),
                clamp_avx2(red, mid, zero, top),
            );
            _mm256_storeu_si256(
                greens.as_mut_ptr().cast::<__m256i>(),
                clamp_avx2(green, mid, zero, top),
            );
            _mm256_storeu_si256(
                blues.as_mut_ptr().cast::<__m256i>(),
                clamp_avx2(blue, mid, zero, top),
            );

            for index in 0..8 {
                let at = (base + column + index) * 4;

                out[at] = reds[index] as u8;
                out[at + 1] = greens[index] as u8;
                out[at + 2] = blues[index] as u8;
                out[at + 3] = 0xFF;
            }

            column += 8;
        }

        // The remainder of the row, and any row the vector loop did not finish.
        for column in column..width {
            let chroma_column = (column / step_x).min(chroma_width - 1);

            let luma = i64::from(picture.luma.data[luma_row + column]);
            let cb = i64::from(picture.cb.data[cb_row + chroma_column]) - 128;
            let cr = i64::from(picture.cr.data[cr_row + chroma_column]) - 128;

            let yv = (luma - i64::from(c.yo)) * c.ky;

            let at = (base + column) * 4;

            out[at] = clamp_channel(yv + c.kcr_r * cr);
            out[at + 1] = clamp_channel(yv + c.kcb_g * cb + c.kcr_g * cr);
            out[at + 2] = clamp_channel(yv + c.kcb_b * cb);
            out[at + 3] = 0xFF;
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
}
