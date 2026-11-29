//! The intra picture encoder of `docs/protocol/video.md`.
//!
//! [`encode`] writes exactly one new-format payload, as §3.3–§3.5 describe: the first
//! byte `100 + Q` (§3.3), the eight-byte wrapper of §3.4, one row chunk per macroblock
//! row with its three-byte little-endian size (§3.5), and four trailing zeroes. Inside a
//! chunk it writes the macroblock syntax of §4.8 from the tables of §5: a forward DCT
//! (§4.2), the quantisation of §4.3, the DC differential prediction of §4.5/§4.6, and AC
//! run/level codes with the escape of §4.7. The tests at the bottom of this module read
//! every layout back through [`super::decode`].
//!
//! [`picture_from_rgba`] builds the [`Picture`] that both directions share from 8-bit
//! RGBA: limited-range Y′CbCr (§2.2), pair-averaged chroma, alpha copied straight
//! through, and planes padded to whole macroblocks with the visible size reported
//! (§2.5, §6.4).
//!
//! # The syntax choices of §7.1
//!
//! §7.1 lists syntax that carries no information. This encoder takes the simplest legal
//! option in each case:
//!
//! - **mode bit**: always `1`, "every colour block is FULL" (§5.7), so no block-kind
//!   prefix is written for a colour block.
//! - **skip runs**: never. Every macroblock is coded, and the run before it is the code
//!   for a run of zero, `1` (§5.1).
//! - **block kinds**: every block — colour and alpha — is FULL. No DC-only or REPEAT
//!   block is emitted, and a block with no AC still ends with its end-of-block code
//!   (§4.7, §6.3).
//! - **alpha switch**: `0`, "alpha blocks follow, each with a kind prefix unless the mode
//!   bit was 1" (§5.7). Because the mode bit is 1, the alpha blocks are FULL and carry no
//!   kind prefix either.
//! - **escape versus direct AC codes**: a direct table entry whenever §5.4 has one for the
//!   (run, level) pair, the escape otherwise.
//! - **chunk length**: exactly the bytes the row's symbols need, no slack.
//! - **padding**: the last byte of a chunk is padded with zero bits.
//! - **trailer**: the four bytes after the last chunk are zero (§3.5).
//! - **wrapper bytes 1–5**: written faithfully to the geometry and layout being encoded,
//!   even though the decoder takes both from the extension header (§3.4, §7.1).
//! - **short DC**: never. Wrapper byte 6 is zero, so the DC multiplier is 16 and the
//!   predictors start at 1024 (§4.3, §4.5).
//!
//! # Measured round trips
//!
//! Every test below decodes its own payload with [`super::decode`]. A picture whose blocks
//! carry no AC reconstructs exactly (§6.3). Otherwise the quantiser of §4.3 is the whole
//! loss: the measured worst sample error is 1–3 at Q98 (PSNR 54–57 dB), 4 for a gradient and
//! 16 for a single bright pixel at Q90, and 10 and 70 at Q70. §9.3's encoder floors — 45 dB
//! at Q98, 32 dB at Q70 and 28 dB at Q52 — are asserted for the gradient.
//!
//! # What is still unverified
//!
//! Points where the document is silent or ambiguous and this encoder had to choose.
//! Each is also marked with a `UNVERIFIED:` comment at the decision site.
//!
//! - **Edge replication in the transform.** Blocks that reach past the visible picture are
//!   still coded (§4.1), but the document does not say what a sample outside the visible
//!   area means to an encoder. This encoder replicates the nearest visible sample, which
//!   §7.2 records as the reference encoder's policy; the choice changes the levels of that
//!   block only, never a visible sample.
//! - **Chroma at an odd edge.** §2.2 says chroma is pair-averaged, but not what a pair or a
//!   2 × 2 footprint does at an odd width or height. This encoder averages the samples that
//!   exist, so the last chroma column or row of an odd picture is a single sample's colour.
//! - **The high-precision flag.** Wrapper byte 6 bit 2 stays zero: this encoder only ever
//!   receives 8-bit planes, so it cannot claim a deeper source (§3.4, §6.5).
//! - **Implementation limit.** §2.5's "8192 × 8192 samples and 8192 × 4320 pixels in total"
//!   is read exactly as [`super::decode`] reads it.

use avconduit_core::ConduitError;

use super::tables::{
    self, AC_CODES, DC_CHROMA_CODES, DC_LUMA_CODES, EOB_CODE, ESC_CODE, INTRA_QUANT, ZIGZAG,
};
use super::{Picture, Plane};
use crate::wire::{Layout, Sampling};

/// The side of one coded block, in samples (§4.1).
const BLOCK: u32 = 8;

/// The side of one macroblock, in luma samples (§4.1).
const MACROBLOCK: u32 = 16;

/// Length of the new-format wrapper, first byte included (§3.4).
const WRAPPER_LEN: usize = 8;

/// Length of a row chunk's little-endian size field (§3.5).
const CHUNK_SIZE_LEN: usize = 3;

/// The four zero bytes that close the picture (§3.5).
const TRAILER: [u8; 4] = [0; 4];

/// The largest a row chunk's size field can express, because it is 24 bits wide (§3.5).
const CHUNK_SIZE_MAX: usize = 0xFF_FFFF;

/// The DC predictor's value at the start of every macroblock row in normal mode (§4.5).
const PREDICTOR_INITIAL: i16 = 1024;

/// The widest level the syntax carries, `|level| <= 2047` (§4.3).
const MAX_LEVEL: i32 = 2047;

/// The widest DC difference the size table signals, `sz` 0..=11 (§4.6).
const MAX_DC_SIZE: u32 = 11;

/// The largest side of a picture the reference decoder accepts (§2.5).
const MAX_DIMENSION: u32 = 8192;

/// The largest total pixel count the reference decoder accepts, 8192 × 4320 (§2.5).
const MAX_PIXELS: u64 = 8192 * 4320;

/// The largest width or height the wrapper's own 16-bit fields can hold (§2.5, §3.4).
const MAX_WRAPPER_DIMENSION: u32 = u16::MAX as u32;

/// The `00000` group that stands for 31 skipped macroblocks (§5.1).
const SKIP_RUN_GROUP: &str = "00000";

/// How many macroblocks one `00000` group of §5.1 stands for.
const SKIP_RUN_GROUP_RUN: u32 = 31;

/// The macroblock mode bit this encoder writes: `1`, every colour block FULL (§5.7).
const MODE_BIT: bool = tables::MODE_ALL_FULL == 1;

/// The alpha switch this encoder writes: `0`, the alpha blocks follow (§5.7).
const ALPHA_SWITCH: bool = tables::ALPHA_FOLLOW == 1;

/// The luma weight of red for the BT.709 matrix, the default of §2.4.
const KR: f64 = 0.2126;

/// The luma weight of blue for the BT.709 matrix, the default of §2.4.
const KB: f64 = 0.0722;

/// The luma weight of green, derived and never transmitted (§2.4).
const KG: f64 = 1.0 - KR - KB;

/// Encodes one picture as a new-format payload.
///
/// `quality` is `Q` in 1..=99; the payload's first byte is `100 + Q` (§3.3). The geometry
/// and the layout are the picture's own, and a decoder is expected to be told them by
/// the video extension header (§3.2, §3.4).
///
/// The planes are read over their visible area only: a block that reaches past the last
/// visible sample is coded with edge replication (§7.2).
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when `quality` is outside 1..=99, when a dimension is
/// zero or above the wrapper's 16-bit fields (§2.5), when the picture is above the
/// implementation limit (§2.5), when the layout is not one of the five intra layouts
/// (§2.2), when a plane is shorter than the geometry the layout declares, or when a row's
/// bitstream would not fit the chunk's 24-bit size field (§3.5).
pub fn encode(picture: &Picture, quality: u8) -> Result<Vec<u8>, ConduitError> {
    if quality == 0 || quality > 99 {
        return Err(ConduitError::Invalid(
            "quality is outside 1..=99 for the new format (§3.3)",
        ));
    }

    check_geometry(picture.width, picture.height)?;

    let digit = layout_digit(picture.layout).ok_or(ConduitError::Invalid(
        "FourCC is not one of the five intra layouts (§2.2)",
    ))?;

    let mut encoder = RowEncoder::new(picture, quality)?;
    let rows = picture.height.div_ceil(MACROBLOCK);

    let mut payload = vec![0u8; WRAPPER_LEN];
    payload[0] = 100 + quality;
    payload[1..3].copy_from_slice(&(picture.width as u16).to_le_bytes());
    payload[3..5].copy_from_slice(&(picture.height as u16).to_le_bytes());
    // §3.4: the layout digit sits in the high nibble and the low nibble is zero.
    payload[5] = digit;
    // §3.4: bits 0–1 select short-DC mode and bit 2 flags a high-precision source; this
    // encoder uses neither, and bytes 6 and 7 are otherwise zero.
    payload[6] = 0;
    payload[7] = 0;

    for row in 0..rows {
        let data = encoder.encode_row(row)?;
        let size = CHUNK_SIZE_LEN + data.len();

        if size > CHUNK_SIZE_MAX {
            return Err(ConduitError::Invalid(
                "row chunk is larger than the 24-bit size field (§3.5)",
            ));
        }

        let bytes = (size as u32).to_le_bytes();
        payload.extend_from_slice(&bytes[..CHUNK_SIZE_LEN]);
        payload.extend_from_slice(&data);
    }

    payload.extend_from_slice(&TRAILER);

    Ok(payload)
}

/// Converts 8-bit RGBA pixels into the planes one layout needs.
///
/// The conversion is the limited-range BT.709 Y′CbCr of §2.2 and §2.4: luma 16–235,
/// chroma 16–240 with 128 for no colour, chroma pair-averaged horizontally and, for
/// 4:2:0, vertically as well, and alpha copied straight through.
///
/// The returned planes are the ones a decoder delivers: padded to whole macroblocks as
/// §2.5 describes, `width` and `height` naming the visible samples and `stride` the
/// padded row length (§6.4). The padding replicates the last visible sample on each side.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when a dimension is zero or above the wrapper's
/// 16-bit fields (§2.5), when the picture is above the implementation limit (§2.5), when
/// the layout is not one of the five intra layouts (§2.2), or when `rgba` is shorter than
/// `width × height × 4` bytes.
pub fn picture_from_rgba(
    width: u32,
    height: u32,
    layout: Layout,
    rgba: &[u8],
) -> Result<Picture, ConduitError> {
    check_geometry(width, height)?;

    let dims = visible_dims(layout, width, height)?;
    let sampling = layout
        .sampling()
        .ok_or(ConduitError::Invalid("FourCC has no sampling (§2.2)"))?;
    let (chroma_mb_width, chroma_mb_height) = layout.chroma_mb().ok_or(ConduitError::Invalid(
        "FourCC has no chroma macroblock (§2.2)",
    ))?;

    let needed = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ConduitError::Invalid("picture size overflows"))?;

    if rgba.len() < needed {
        return Err(ConduitError::Invalid(
            "RGBA buffer is shorter than width × height × 4",
        ));
    }

    // §4.1: a picture is `ceil(w/16)` by `ceil(h/16)` macroblocks, so the padded luma
    // plane is `16·columns` by `16·rows` and the chroma planes use their macroblock size
    // from §2.2.
    let columns = width.div_ceil(MACROBLOCK);
    let rows = height.div_ceil(MACROBLOCK);

    let padded = [
        (MACROBLOCK * columns, MACROBLOCK * rows),
        (chroma_mb_width * columns, chroma_mb_height * rows),
        (chroma_mb_width * columns, chroma_mb_height * rows),
        if dims[3].0 == 0 {
            (0, 0)
        } else {
            (MACROBLOCK * columns, MACROBLOCK * rows)
        },
    ];

    let mut planes: [Plane; 4] = std::array::from_fn(|index| {
        let (plane_width, plane_height) = padded[index];

        Plane {
            width: dims[index].0,
            height: dims[index].1,
            stride: plane_width as usize,
            data: vec![0u8; plane_width as usize * plane_height as usize],
        }
    });

    fill_luma(&mut planes[0], width, height, rgba);
    fill_chroma(&mut planes[1], sampling, width, height, rgba, true);
    fill_chroma(&mut planes[2], sampling, width, height, rgba, false);

    if dims[3].0 != 0 {
        fill_alpha(&mut planes[3], width, height, rgba);
    }

    Ok(Picture {
        width,
        height,
        layout,
        planes,
    })
}

/// Rejects a geometry the payload cannot describe (§2.5).
///
/// UNVERIFIED: §2.5 gives "8192 × 8192 samples and 8192 × 4320 pixels in total"; this
/// encoder reads that as the per-side limit and the total pixel limit, exactly as the
/// decoder does.
fn check_geometry(width: u32, height: u32) -> Result<(), ConduitError> {
    if width == 0 || height == 0 {
        return Err(ConduitError::Invalid(
            "picture has a zero width or height (§2.5)",
        ));
    }

    // §2.5: the payload's own width and height fields are 16 bits each.
    if width > MAX_WRAPPER_DIMENSION || height > MAX_WRAPPER_DIMENSION {
        return Err(ConduitError::Invalid(
            "picture is wider or taller than the wrapper's 16-bit fields (§2.5)",
        ));
    }

    if width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(ConduitError::Invalid(
            "picture exceeds the implementation limit (§2.5)",
        ));
    }

    Ok(())
}

/// The visible size of each plane for a layout, in the order Y, Cb, Cr, A (§2.2).
fn visible_dims(layout: Layout, width: u32, height: u32) -> Result<[(u32, u32); 4], ConduitError> {
    if !layout.is_decoded_picture() {
        return Err(ConduitError::Invalid(
            "FourCC is not one of the five intra layouts (§2.2)",
        ));
    }

    layout
        .plane_dims(width, height)
        .ok_or(ConduitError::Invalid(
            "FourCC has no intra plane layout (§2.2)",
        ))
}

/// The layout digit of wrapper byte 5, in the high nibble (§3.4).
fn layout_digit(layout: Layout) -> Option<u8> {
    match layout {
        Layout::Shq0 => Some(0x00),
        Layout::Shq2 => Some(0x20),
        Layout::Shq4 => Some(0x40),
        Layout::Shq7 => Some(0x70),
        Layout::Shq9 => Some(0x90),
        _ => None,
    }
}

/// Reads a block's samples from the visible area of a plane (§4.1).
///
/// One picture's geometry, shared by every row.
struct PlaneSource<'a> {
    /// The picture the samples come from.
    picture: &'a Picture,

    /// The visible size of each plane, in the order Y, Cb, Cr, A (§2.2).
    dims: [(u32, u32); 4],
}

impl<'a> PlaneSource<'a> {
    /// Checks that every plane the layout needs is large enough, and records the visible
    /// geometry.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the layout is not one of the five intra
    /// layouts or a plane is shorter than the geometry the layout declares.
    fn new(picture: &'a Picture) -> Result<Self, ConduitError> {
        let dims = visible_dims(picture.layout, picture.width, picture.height)?;

        for (&(width, height), plane) in dims.iter().zip(picture.planes.iter()) {
            // A layout without alpha declares an empty fourth plane, which nothing reads.
            if width == 0 || height == 0 {
                continue;
            }

            // The last sample of the last visible row is the furthest one a block can
            // reach, once its rows are clamped to the visible height.
            let needed = plane
                .stride
                .checked_mul(height as usize - 1)
                .and_then(|rows| rows.checked_add(width as usize));

            let Some(needed) = needed else {
                return Err(ConduitError::Invalid("plane size overflows"));
            };

            if plane.width < width
                || plane.height < height
                || plane.stride < width as usize
                || plane.data.len() < needed
            {
                return Err(ConduitError::Invalid(
                    "plane is shorter than the geometry its layout declares (§2.5)",
                ));
            }
        }

        Ok(Self { picture, dims })
    }

    /// Returns the 8 × 8 samples of the block whose top-left sample is at `(x, y)`.
    ///
    /// Samples past the visible edge repeat the nearest visible sample, so the padding a
    /// caller may hold behind the visible area is never read.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when `plane` is above three or the plane's buffer
    /// is shorter than the size the constructor checked.
    fn block(&self, plane: usize, x: u32, y: u32) -> Result<[u8; 64], ConduitError> {
        let source = self
            .picture
            .planes
            .get(plane)
            .ok_or(ConduitError::Invalid("block plane index is above three"))?;
        let &(width, height) = self
            .dims
            .get(plane)
            .ok_or(ConduitError::Invalid("block plane index is above three"))?;

        if width == 0 || height == 0 {
            return Err(ConduitError::Invalid(
                "block refers to a plane its layout does not carry (§2.2)",
            ));
        }

        let mut samples = [0u8; 64];

        for line in 0..BLOCK {
            let row = (y + line).min(height - 1) as usize;

            for column in 0..BLOCK {
                let sample = (x + column).min(width - 1) as usize;
                let at = row * source.stride + sample;

                samples[(line * BLOCK + column) as usize] =
                    *source.data.get(at).ok_or(ConduitError::Invalid(
                        "plane is shorter than the geometry its layout declares (§2.5)",
                    ))?;
            }
        }

        Ok(samples)
    }
}

/// One macroblock row's syntax writer, with the row's prediction state (§4.5, §4.8).
struct RowEncoder<'a> {
    /// The visible samples of the picture.
    planes: PlaneSource<'a>,

    /// The layout, which fixes the block order and chroma macroblock size (§4.1).
    layout: Layout,

    /// The quality `Q` in 1..=99, which fixes the AC quantiser (§4.3).
    quality: u8,

    /// Macroblocks per row, `ceil(width / 16)` (§4.1).
    columns: u32,

    /// The chroma macroblock size from §2.2.
    chroma_mb: (u32, u32),

    /// The DC predictors of the row, one per plane, reset per row (§4.5).
    predictors: [i16; 4],
}

impl<'a> RowEncoder<'a> {
    /// Prepares one picture's row encoder.
    ///
    /// # Errors
    ///
    /// Returns the errors [`PlaneSource::new`] reports.
    fn new(picture: &'a Picture, quality: u8) -> Result<Self, ConduitError> {
        let chroma_mb = picture.layout.chroma_mb().ok_or(ConduitError::Invalid(
            "FourCC has no chroma macroblock (§2.2)",
        ))?;

        Ok(Self {
            planes: PlaneSource::new(picture)?,
            layout: picture.layout,
            quality,
            columns: picture.width.div_ceil(MACROBLOCK),
            chroma_mb,
            predictors: [PREDICTOR_INITIAL; 4],
        })
    }

    /// Encodes one macroblock row into its own chunk body (§3.5, §4.8).
    ///
    /// # Errors
    ///
    /// Returns the errors block encoding and plane reading report.
    fn encode_row(&mut self, row: u32) -> Result<Vec<u8>, ConduitError> {
        let mut writer = BitWriter::new();

        // §4.5: all four predictors are reset at the start of every macroblock row.
        self.predictors = [PREDICTOR_INITIAL; 4];

        for column in 0..self.columns {
            // §4.8: a skip run precedes every macroblock. This encoder never skips, so the
            // run is zero and its code is the single bit `1` (§5.1).
            write_skip_run(&mut writer, 0);

            // §5.7: the mode bit `1` makes every colour block FULL, so no kind prefix
            // follows for any of them.
            writer.write_bit(MODE_BIT);

            for &spec in colour_blocks(self.layout) {
                self.encode_block(&mut writer, spec, row, column)?;
            }

            if self.layout.has_alpha() {
                // §5.7: the alpha switch `0` means the alpha blocks follow; the mode bit
                // already made them FULL, so they carry no kind prefix either.
                writer.write_bit(ALPHA_SWITCH);

                for spec in ALPHA_BLOCKS {
                    self.encode_block(&mut writer, spec, row, column)?;
                }
            }
        }

        Ok(writer.finish())
    }

    /// Encodes one FULL block: its DC difference and its AC symbols up to end-of-block
    /// (§4.7, §4.9).
    fn encode_block(
        &mut self,
        writer: &mut BitWriter,
        spec: BlockSpec,
        row: u32,
        column: u32,
    ) -> Result<(), ConduitError> {
        let (x, y) = self.origin(spec, row, column);
        let plane = usize::from(spec.plane);
        let samples = self.planes.block(plane, x, y)?;
        let quantised = quantise(&samples, self.quality);

        // §4.5: `pred = (pred − diff) as i16`, so the difference the decoder must read is
        // the old predictor minus the level this block wants.
        let difference = i32::from(self.predictors[plane]) - quantised.dc;

        write_dc_difference(writer, plane, difference)?;
        write_ac(writer, &quantised.levels);

        self.predictors[plane] = quantised.dc as i16;

        Ok(())
    }

    /// The plane origin of one block, in samples (§4.1).
    ///
    /// Luma and alpha use `16·column`, `16·row`; chroma uses the macroblock size of §2.2.
    fn origin(&self, spec: BlockSpec, row: u32, column: u32) -> (u32, u32) {
        match spec.plane {
            0 | 3 => (MACROBLOCK * column + spec.dx, MACROBLOCK * row + spec.dy),
            _ => (
                self.chroma_mb.0 * column + spec.dx,
                self.chroma_mb.1 * row + spec.dy,
            ),
        }
    }
}

/// A block's plane and its offset inside the macroblock (§4.1).
#[derive(Clone, Copy)]
struct BlockSpec {
    /// Plane index: 0 = Y, 1 = Cb, 2 = Cr, 3 = A.
    plane: u8,

    /// Horizontal offset inside the macroblock, in samples of that plane.
    dx: u32,

    /// Vertical offset inside the macroblock, in samples of that plane.
    dy: u32,
}

/// Shorthand for a [`BlockSpec`] in the orders of §4.1.
const fn at(plane: u8, dx: u32, dy: u32) -> BlockSpec {
    BlockSpec { plane, dx, dy }
}

/// Colour block order for SHQ0: four luma blocks, then Cb and Cr (§4.1).
const COLOUR_SHQ0: [BlockSpec; 6] = [
    at(0, 0, 0),
    at(0, 8, 0),
    at(0, 0, 8),
    at(0, 8, 8),
    at(1, 0, 0),
    at(2, 0, 0),
];

/// Colour block order for SHQ2 and SHQ7: four luma blocks, then two chroma rows (§4.1).
const COLOUR_SHQ2: [BlockSpec; 8] = [
    at(0, 0, 0),
    at(0, 8, 0),
    at(0, 0, 8),
    at(0, 8, 8),
    at(1, 0, 0),
    at(2, 0, 0),
    at(1, 0, 8),
    at(2, 0, 8),
];

/// Colour block order for SHQ4 and SHQ9: four luma blocks, then Cb/Cr per quadrant in the
/// order (0,0), (0,8), (8,0), (8,8) (§4.1).
const COLOUR_SHQ4: [BlockSpec; 12] = [
    at(0, 0, 0),
    at(0, 8, 0),
    at(0, 0, 8),
    at(0, 8, 8),
    at(1, 0, 0),
    at(2, 0, 0),
    at(1, 0, 8),
    at(2, 0, 8),
    at(1, 8, 0),
    at(2, 8, 0),
    at(1, 8, 8),
    at(2, 8, 8),
];

/// Alpha block order: the four quadrants in the luma order (§4.1).
const ALPHA_BLOCKS: [BlockSpec; 4] = [at(3, 0, 0), at(3, 8, 0), at(3, 0, 8), at(3, 8, 8)];

/// The colour blocks of a layout, in the order of §4.1.
///
/// The order is the one the decoder reads; it is repeated here because §4.8 codes the
/// blocks of a macroblock strictly in it.
fn colour_blocks(layout: Layout) -> &'static [BlockSpec] {
    match layout {
        Layout::Shq0 => &COLOUR_SHQ0,
        Layout::Shq2 | Layout::Shq7 => &COLOUR_SHQ2,
        Layout::Shq4 | Layout::Shq9 => &COLOUR_SHQ4,
        _ => &[],
    }
}

/// One block's quantised levels and DC (§4.3).
struct Quantised {
    /// The DC level `D` of §4.3, which is also the decoder's predictor afterwards.
    dc: i32,

    /// The AC levels in raster order; index 0 is zero and unused.
    levels: [i32; 64],
}

/// Transforms, quantises and clamps one block (§4.2, §4.3).
fn quantise(samples: &[u8; 64], quality: u8) -> Quantised {
    let coefficients = forward_dct(samples);

    // §4.3: the AC multiplier is `M[k] = INTRA_QUANT[k]·(100 − Q)`; `s = 100 − Q` is at
    // least 1 because Q is at most 99.
    let scale = i32::from(100 - quality);
    let mut levels = [0i32; 64];
    let mut has_ac = false;

    for ((level, &coefficient), &quant) in levels[1..]
        .iter_mut()
        .zip(coefficients[1..].iter())
        .zip(INTRA_QUANT[1..].iter())
    {
        *level = quantise_level(coefficient, i32::from(quant) * scale);
        has_ac |= *level != 0;
    }

    let dc = if has_ac {
        // §4.3: the DC level is `round(F[0])`, clamped to 0..2047.
        round_half_away(coefficients[0]).clamp(0, MAX_LEVEL)
    } else {
        // §4.3: a block without AC is filled with `D >> 3`, so `D` must be a multiple of
        // eight for the fill of §6.3 to reproduce the block's mean exactly.
        (round_half_away(coefficients[0] / 8.0) * 8).clamp(0, MAX_LEVEL)
    };

    Quantised { dc, levels }
}

/// Quantises one AC coefficient (§4.3).
///
/// `multiplier` is `M[k]`. The level is `round_half_away_from_zero(F·16 / M)`, clamped so
/// that `|level·M| <= 32767` and `|level| <= 2047`, which is what keeps the decoder's
/// 16-bit dequantisation free of the truncation §6.1 describes.
fn quantise_level(coefficient: f64, multiplier: i32) -> i32 {
    let scaled = coefficient * 16.0 / f64::from(multiplier);
    let limit = (32767 / multiplier).min(MAX_LEVEL);

    round_half_away(scaled).clamp(-limit, limit)
}

/// Rounds half away from zero (§4.3; §6.2's decoder rule is half up).
fn round_half_away(value: f64) -> i32 {
    if value < 0.0 {
        (value - 0.5).ceil() as i32
    } else {
        (value + 0.5).floor() as i32
    }
}

/// The separable 8 × 8 forward DCT matching §6.2's inverse.
///
/// `F[v][u] = Σ_y Σ_x B[y][v]·B[x][u]·s[y][x]` with the basis of §6.2, evaluated in
/// double precision. A flat block of value `v` has one non-zero coefficient,
/// `F[0] = 8·v` (§4.2).
fn forward_dct(samples: &[u8; 64]) -> [f64; 64] {
    let mut intermediate = [[0.0f64; 8]; 8];

    // Rows first: `intermediate[y][u]`.
    for (y, row) in samples.as_chunks::<8>().0.iter().enumerate() {
        for (u, cell) in intermediate[y].iter_mut().enumerate() {
            *cell = row
                .iter()
                .enumerate()
                .map(|(x, &sample)| basis(x, u) * f64::from(sample))
                .sum::<f64>();
        }
    }

    // Then down the columns: `F[v][u]`.
    let mut coefficients = [0.0f64; 64];

    for (v, target) in coefficients.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        for (u, cell) in target.iter_mut().enumerate() {
            *cell = intermediate
                .iter()
                .enumerate()
                .map(|(y, row)| basis(y, v) * row[u])
                .sum::<f64>();
        }
    }

    coefficients
}

/// `B[x][u] = C(u)/2 · cos((2x + 1)·u·π/16)` with `C(0) = 1/√2` and `C(u) = 1` (§6.2).
///
/// Evaluated in double precision, as §6.2 requires of any implementation.
fn basis(x: usize, u: usize) -> f64 {
    let scale = if u == 0 {
        core::f64::consts::FRAC_1_SQRT_2
    } else {
        1.0
    };

    scale / 2.0 * ((2.0 * x as f64 + 1.0) * u as f64 * core::f64::consts::PI / 16.0).cos()
}

/// Writes the skip-run code for `run` skipped macroblocks (§5.1).
fn write_skip_run(writer: &mut BitWriter, mut run: u32) {
    // §5.1: each `00000` group is worth 31 macroblocks; a shorter code terminates the run
    // and a bare `00000` never does.
    while run >= SKIP_RUN_GROUP_RUN {
        writer.write_code(SKIP_RUN_GROUP);
        run -= SKIP_RUN_GROUP_RUN;
    }

    // The terminator covers runs 0..=30: `k` zero bits, then `1`, then `k` bits holding
    // `run − (2^k − 1)` least significant bit first.
    let k = 31 - (run + 1).leading_zeros();
    writer.write_bits(0, k);
    writer.write_bit(true);
    writer.write_bits(run - ((1 << k) - 1), k);
}

/// Writes one DC difference: its size code, then the difference itself (§4.6).
fn write_dc_difference(
    writer: &mut BitWriter,
    plane: usize,
    difference: i32,
) -> Result<(), ConduitError> {
    let magnitude = difference.unsigned_abs();
    let size = bit_length(magnitude);

    if size > MAX_DC_SIZE {
        return Err(ConduitError::Invalid(
            "DC difference is wider than eleven bits (§4.6)",
        ));
    }

    // §4.5: alpha uses the luma table; the chroma tables apply only to planes 1 and 2.
    let table: &[&str; 12] = if plane == 1 || plane == 2 {
        &DC_CHROMA_CODES
    } else {
        &DC_LUMA_CODES
    };

    let code = table.get(size as usize).ok_or(ConduitError::Invalid(
        "the DC size table has no code for this size (§5.2)",
    ))?;

    writer.write_code(code);

    // §4.6: a positive difference keeps its top bit set and a negative one is shifted down
    // by `2^sz − 1`, so its top bit is zero.
    let field = if difference < 0 {
        (1u32 << size) - 1 - magnitude
    } else {
        magnitude
    };

    writer.write_bits(field, size);

    Ok(())
}

/// Writes a block's AC symbols in scan order, ending with end-of-block (§4.7).
///
/// A block with no non-zero level writes the end-of-block code alone, which is how
/// §6.3's fill is signalled.
fn write_ac(writer: &mut BitWriter, levels: &[i32; 64]) {
    // Scan position 0 is the DC coefficient, which is never an AC symbol (§4.7).
    let mut previous = 0usize;

    for scan in 1..ZIGZAG.len() {
        let level = levels[usize::from(ZIGZAG[scan])];

        if level == 0 {
            continue;
        }

        write_ac_symbol(writer, scan - previous - 1, level);
        previous = scan;
    }

    writer.write_code(EOB_CODE);
}

/// Writes one AC run/level pair, directly from §5.4 when the table has it and as an escape
/// otherwise (§4.7, §5.3).
fn write_ac_symbol(writer: &mut BitWriter, run: usize, level: i32) {
    let magnitude = level.unsigned_abs();

    if let Some(code) = ac_code(run, magnitude) {
        writer.write_code(code);
        // §5.4: a sign bit follows every table entry, 1 = negative.
        writer.write_bit(level < 0);
    } else {
        // §5.3: the escape code, then a 6-bit run and a 12-bit `level + 2048`, both least
        // significant bit first. The sign travels inside the 12-bit field.
        writer.write_code(ESC_CODE);
        writer.write_bits(run as u32, 6);
        writer.write_bits((level + 2048) as u32, 12);
    }
}

/// The direct code for a `(run, |level|)` pair, when §5.4 tabulates one.
fn ac_code(run: usize, magnitude: u32) -> Option<&'static str> {
    AC_CODES
        .iter()
        .find(|entry| usize::from(entry.0) == run && u32::from(entry.1) == magnitude)
        .map(|entry| entry.2)
}

/// The bit length of a magnitude: 0 for zero, otherwise `floor(log2|v|) + 1` up to 11
/// (§4.6).
fn bit_length(value: u32) -> u32 {
    if value == 0 {
        0
    } else {
        32 - value.leading_zeros()
    }
}

/// Writes bit fields packed least-significant-bit first (§3.8).
#[derive(Debug)]
struct BitWriter {
    /// The bytes already completed.
    bytes: Vec<u8>,

    /// The byte being filled.
    current: u8,

    /// How many bits of `current` are used, 0..8.
    used: u32,
}

impl BitWriter {
    /// Creates an empty writer.
    const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            current: 0,
            used: 0,
        }
    }

    /// Appends one bit; the first bit written lands in bit 0 of the first byte (§3.8).
    fn write_bit(&mut self, set: bool) {
        if set {
            self.current |= 1 << self.used;
        }

        self.used += 1;

        if self.used == 8 {
            self.bytes.push(self.current);
            self.current = 0;
            self.used = 0;
        }
    }

    /// Appends `count` bits of `value`, least significant bit first (§3.8).
    fn write_bits(&mut self, value: u32, count: u32) {
        for index in 0..count {
            self.write_bit((value >> index) & 1 == 1);
        }
    }

    /// Appends a code word in transmission order: its leftmost bit goes first (§3.8).
    fn write_code(&mut self, code: &str) {
        for byte in code.bytes() {
            self.write_bit(byte == b'1');
        }
    }

    /// Closes the stream, padding the last byte with zero bits (§7.1).
    fn finish(mut self) -> Vec<u8> {
        if self.used != 0 {
            self.bytes.push(self.current);
        }

        self.bytes
    }
}

/// Writes the visible luma plane, replicating the edge into the padding (§2.2, §6.4).
fn fill_luma(plane: &mut Plane, width: u32, height: u32, rgba: &[u8]) {
    for y in 0..plane.data.len() / plane.stride.max(1) {
        let source_row = y.min(height as usize - 1);

        for x in 0..plane.stride {
            let source_column = x.min(width as usize - 1);
            let at = (source_row * width as usize + source_column) * 4;
            let (red, green, blue) = rgb(rgba, at);

            plane.data[y * plane.stride + x] = luma_code(red, green, blue);
        }
    }
}

/// Writes one chroma plane, pair-averaged as §2.2 describes, with edge replication.
fn fill_chroma(
    plane: &mut Plane,
    sampling: Sampling,
    width: u32,
    height: u32,
    rgba: &[u8],
    blue: bool,
) {
    // §2.2: chroma is halved horizontally for every subsampled layout and vertically only
    // for 4:2:0.
    let (step_x, step_y) = match sampling {
        Sampling::Yuv420 => (2usize, 2usize),
        Sampling::Yuv422 => (2, 1),
        Sampling::Yuv444 => (1, 1),
    };

    let visible_width = plane.width.max(1) as usize;
    let visible_height = plane.height.max(1) as usize;
    let rows = plane.data.len() / plane.stride.max(1);

    for y in 0..rows {
        let chroma_row = y.min(visible_height - 1);

        for x in 0..plane.stride {
            let chroma_column = x.min(visible_width - 1);

            let (red, green, blue_mean) = average_rgb(
                rgba,
                width as usize,
                height as usize,
                chroma_column * step_x,
                chroma_row * step_y,
                step_x,
                step_y,
            );

            let luma = KR * red + KG * green + KB * blue_mean;

            plane.data[y * plane.stride + x] = if blue {
                // §2.2: Cb = 128 + 224·(B′ − Y′)/(2(1 − Kb)).
                chroma_code(blue_mean, luma, 1.0 - KB)
            } else {
                // §2.2: Cr = 128 + 224·(R′ − Y′)/(2(1 − Kr)).
                chroma_code(red, luma, 1.0 - KR)
            };
        }
    }
}

/// Copies the alpha plane straight through, replicating the edge into the padding (§2.2).
fn fill_alpha(plane: &mut Plane, width: u32, height: u32, rgba: &[u8]) {
    let rows = plane.data.len() / plane.stride.max(1);

    for y in 0..rows {
        let source_row = y.min(height as usize - 1);

        for x in 0..plane.stride {
            let source_column = x.min(width as usize - 1);
            let at = (source_row * width as usize + source_column) * 4;

            plane.data[y * plane.stride + x] = rgba[at + 3];
        }
    }
}

/// One RGBA pixel as normalised red, green and blue.
fn rgb(rgba: &[u8], at: usize) -> (f64, f64, f64) {
    (
        f64::from(rgba[at]) / 255.0,
        f64::from(rgba[at + 1]) / 255.0,
        f64::from(rgba[at + 2]) / 255.0,
    )
}

/// The mean colour of one chroma sample's footprint, normalised (§2.2).
///
/// A footprint that runs past the visible edge contributes the nearest visible sample,
/// so an odd width or height averages only the samples that exist.
fn average_rgb(
    rgba: &[u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    step_x: usize,
    step_y: usize,
) -> (f64, f64, f64) {
    let mut red = 0.0;
    let mut green = 0.0;
    let mut blue = 0.0;
    let mut count = 0.0;

    for line in 0..step_y {
        let row = (y + line).min(height - 1);

        for column in 0..step_x {
            let column = (x + column).min(width - 1);
            let (r, g, b) = rgb(rgba, (row * width + column) * 4);

            red += r;
            green += g;
            blue += b;
            count += 1.0;
        }
    }

    (red / count, green / count, blue / count)
}

/// The limited-range luma code of one colour, 16–235 (§2.2).
fn luma_code(red: f64, green: f64, blue: f64) -> u8 {
    // §2.2: luma is nominally 16–235 and the sender clamps to that range.
    clamp_rounded(16.0 + 219.0 * (KR * red + KG * green + KB * blue), 235.0)
}

/// The limited-range chroma code of one component, 16–240 with 128 for no colour (§2.2).
///
/// `weight` is `1 − Kb` for Cb and `1 − Kr` for Cr, and `luma` is the normalised luma of
/// the same colour.
fn chroma_code(component: f64, luma: f64, weight: f64) -> u8 {
    clamp_rounded(128.0 + 224.0 * (component - luma) / (2.0 * weight), 240.0)
}

/// Rounds half away from zero and clamps to the code space, `lo` being fixed per plane.
fn clamp_rounded(value: f64, high: f64) -> u8 {
    let clamped = value.clamp(16.0, high);

    (clamped + 0.5).floor() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::decode;
    use crate::wire::Field;

    /// The quality most round trips use: high enough that the AC quantiser of §4.3 is
    /// fine, low enough to be a real round trip.
    const QUALITY: u8 = 98;

    /// A picture whose planes are all one value, with visible-size planes.
    ///
    /// Visible-size planes are what a decoder hands back (§6.4); the encoder clamps block
    /// reads to the visible area, so a padded picture encodes the same way.
    fn synthetic_picture(width: u32, height: u32, layout: Layout, values: [u8; 4]) -> Picture {
        let dims = layout.plane_dims(width, height).expect("layout geometry");

        let planes = std::array::from_fn(|index| {
            let (plane_width, plane_height) = dims[index];

            Plane {
                width: plane_width,
                height: plane_height,
                stride: plane_width as usize,
                data: vec![values[index]; (plane_width * plane_height) as usize],
            }
        });

        Picture {
            width,
            height,
            layout,
            planes,
        }
    }

    /// Encodes a picture and decodes the payload with the production decoder.
    fn round_trip(picture: &Picture, quality: u8) -> Picture {
        let payload = encode(picture, quality).expect("encode");

        decode(
            &payload,
            picture.layout,
            picture.width,
            picture.height,
            Field::Progressive,
        )
        .expect("decode")
    }

    /// Visits every visible sample of two planes in step, row by row (§6.4).
    fn for_each_sample(source: &Plane, decoded: &Plane, mut visit: impl FnMut(u8, u8)) {
        let width = source.width.min(decoded.width) as usize;
        let height = source.height.min(decoded.height) as usize;

        for row in 0..height {
            for column in 0..width {
                visit(
                    source.data[row * source.stride + column],
                    decoded.data[row * decoded.stride + column],
                );
            }
        }
    }

    /// The largest absolute sample difference between two planes over the visible area.
    fn worst_error(source: &Plane, decoded: &Plane) -> u32 {
        let mut worst = 0u32;

        for_each_sample(source, decoded, |original, reconstructed| {
            worst = worst.max(u32::from(original.abs_diff(reconstructed)));
        });

        worst
    }

    /// The peak signal-to-noise ratio of a round trip over the three colour planes.
    ///
    /// §9.3 defines it as `10·log10(255²·N / Σd²)` and sets the encoder's own round trips
    /// at "above 45 dB at Q98, 32 dB at Q70 and 28 dB at Q52".
    fn psnr(source: &Picture, decoded: &Picture) -> f64 {
        let mut squared_error = 0.0f64;
        let mut count = 0.0f64;

        for index in 0..3 {
            for_each_sample(&source.planes[index], &decoded.planes[index], |a, b| {
                let difference = f64::from(a.abs_diff(b));

                squared_error += difference * difference;
                count += 1.0;
            });
        }

        if squared_error == 0.0 {
            return f64::INFINITY;
        }

        10.0 * (255.0 * 255.0 * count / squared_error).log10()
    }

    /// A width × height RGBA picture built pixel by pixel.
    fn rgba_picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);

        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&pixel(x, y));
            }
        }

        rgba
    }

    #[test]
    fn forward_dct_of_a_flat_block_keeps_only_its_dc() {
        // §4.2: "a flat block of value v has one non-zero coefficient, F[0] = 8·v".
        for value in [0u8, 1, 128, 255] {
            let coefficients = forward_dct(&[value; 64]);

            assert!(
                (coefficients[0] - 8.0 * f64::from(value)).abs() < 1e-9,
                "F[0] of a flat block of {value} is {}",
                coefficients[0]
            );

            for &coefficient in &coefficients[1..] {
                assert!(
                    coefficient.abs() < 1e-9,
                    "a flat block has no AC, saw {coefficient}"
                );
            }
        }
    }

    #[test]
    fn skip_run_codes_match_the_documented_examples() {
        // §5.1's own table and the examples its encoder tests assert, run through the
        // writer: runs 0–7, 30, 31, 32, 62 and 64.
        for (run, groups) in tables::SKIP_RUN_EXAMPLES {
            let expected = groups.concat();
            let mut writer = BitWriter::new();

            write_skip_run(&mut writer, run);

            let bytes = writer.finish();
            let mut packed = vec![0u8; expected.len().div_ceil(8)];

            for (index, byte) in expected.bytes().enumerate() {
                if byte == b'1' {
                    packed[index / 8] |= 1u8 << (index % 8);
                }
            }

            assert_eq!(bytes, packed, "run {run} should be {expected}");
        }
    }

    #[test]
    fn wrapper_and_chunk_sizes_match_the_document() {
        // §3.4's published conformance wrapper for a 64 × 16 SHQ2 picture at Q 98 is
        // `c6 40 00 10 00 20 00 00`; §3.5's worked check is 8 wrapper + one chunk of four
        // bytes + four trailer bytes = 16 bytes for a row of four skipped macroblocks.
        let picture = synthetic_picture(64, 16, Layout::Shq2, [126, 128, 128, 0]);
        let payload = encode(&picture, 98).expect("encode");

        assert_eq!(
            &payload[..8],
            &[0xc6, 0x40, 0x00, 0x10, 0x00, 0x20, 0x00, 0x00],
            "byte 0 is 100 + Q, 1–4 the geometry, 5 the layout digit, 6–7 zero"
        );

        let size = usize::from(payload[8])
            | (usize::from(payload[9]) << 8)
            | (usize::from(payload[10]) << 16);

        assert!(size >= 4, "§3.5 needs at least one data byte per chunk");
        assert_eq!(
            size,
            payload.len() - WRAPPER_LEN - TRAILER.len(),
            "the single chunk covers everything between wrapper and trailer"
        );
        assert_eq!(&payload[payload.len() - 4..], &TRAILER);

        // One row of four macroblocks is one chunk, so the size field is byte-exact.
        let expected = (payload.len() - WRAPPER_LEN - TRAILER.len()) as u32;
        assert_eq!(&payload[8..11], &expected.to_le_bytes()[..3]);
    }

    #[test]
    fn every_layout_writes_its_documented_digit() {
        // §3.4: `0x00` SHQ0, `0x20` SHQ2, `0x40` SHQ4, `0x70` SHQ7, `0x90` SHQ9, low
        // nibble zero.
        for (layout, digit) in [
            (Layout::Shq0, 0x00u8),
            (Layout::Shq2, 0x20),
            (Layout::Shq4, 0x40),
            (Layout::Shq7, 0x70),
            (Layout::Shq9, 0x90),
        ] {
            let picture = synthetic_picture(16, 16, layout, [128, 128, 128, 128]);
            let payload = encode(&picture, QUALITY).expect("encode");

            assert_eq!(payload[5], digit, "{layout:?} writes its digit");
        }
    }

    #[test]
    fn a_flat_midgrey_picture_decodes_to_the_documented_fill() {
        // §6.3: "a block whose DC is 1024 alone reconstructs to 128, which is how a
        // skipped macroblock in a fresh row becomes mid-grey". Every block here wants
        // DC 1024, carries no AC, and is therefore filled rather than transformed, so the
        // round trip is exact.
        let source = synthetic_picture(64, 16, Layout::Shq2, [128, 128, 128, 0]);
        let decoded = round_trip(&source, QUALITY);

        for index in 0..3 {
            assert_eq!(
                worst_error(&source.planes[index], &decoded.planes[index]),
                0,
                "plane {index} decodes to the exact fill of §6.3"
            );
        }

        assert!(decoded.planes[0].data.iter().all(|&sample| sample == 128));

        // The syntax is then fully determined: per macroblock one skip-run bit (§5.1, run
        // zero), one mode bit (§5.7), four luma blocks of a 3-bit size-0 DC difference and a
        // 4-bit end-of-block (§5.2, §5.3), and four chroma blocks of a 2-bit size-0
        // difference and end-of-block. That is 2 + 4·7 + 4·6 = 54 bits per macroblock, and
        // the single row holds four of them, so the payload is 8 wrapper + 3 size + 27 data
        // + 4 trailer = 42 bytes with nothing to pad.
        let payload = encode(&source, QUALITY).expect("encode");

        assert_eq!(payload.len(), 42, "the whole payload of a flat 64 × 16 row");
        assert_eq!(
            &payload[8..11],
            &30u32.to_le_bytes()[..3],
            "chunk size 3 + 27"
        );
    }

    #[test]
    fn a_flat_rgba_picture_round_trips_exactly() {
        // 128 in every channel is 16 + 219·(128/255) = 125.9, so luma is 126, not 128
        // (§2.2); chroma is the neutral 128. Encoded at Q98 the blocks carry no AC and the
        // truncating fill of §6.3 reproduces the codes exactly.
        let rgba = rgba_picture(40, 24, |_, _| [128, 128, 128, 255]);
        let source = picture_from_rgba(40, 24, Layout::Shq2, &rgba).expect("planes");

        assert!(
            source.planes[0].data.iter().all(|&sample| sample == 126),
            "128 in every channel is limited-range luma 126"
        );
        assert!(
            source.planes[1].data.iter().all(|&sample| sample == 128),
            "a grey picture has no chroma"
        );

        let decoded = round_trip(&source, QUALITY);

        assert_eq!(worst_error(&source.planes[0], &decoded.planes[0]), 0);
        assert_eq!(worst_error(&source.planes[1], &decoded.planes[1]), 0);
        assert_eq!(worst_error(&source.planes[2], &decoded.planes[2]), 0);
        assert_eq!(psnr(&source, &decoded), f64::INFINITY);
    }

    #[test]
    fn gradients_round_trip_within_the_documented_tolerance() {
        // A ramp in both axes, so every block carries AC and the inverse DCT of §6.2 is
        // exercised. 40 × 24 leaves partial macroblocks at the right and bottom edges.
        //
        // Tolerance: this round trip is lossy in the encoder's quantiser (§4.3), so it is
        // not the one-step difference §7.3 allows between decoders — the decoder here is
        // the same code on both sides. §9.3 gives the only numeric bound for an encoder's
        // own round trips: "above 45 dB at Q98, 32 dB at Q70 and 28 dB at Q52". Those
        // PSNR floors are asserted below, and the per-sample bound is the measured worst
        // case at Q98 plus one:
        //
        // | layout | Q98       | Q70      | Q52      |
        // |--------|-----------|----------|----------|
        // | SHQ2   | 1 / 54.9  | 7 / 41.3 | 10 / 36.4|
        // | SHQ0   | 2 / 54.7  | 10 / 40.4| 12 / 36.3|
        // | SHQ4   | 1 / 54.9  | 6 / 41.7 | 9 / 37.7 |
        //
        // (worst sample error / PSNR in dB, measured with this module's encoder and the
        // crate's decoder.)
        for layout in [Layout::Shq2, Layout::Shq0, Layout::Shq4] {
            let rgba = rgba_picture(40, 24, |x, y| {
                [(x * 255 / 39) as u8, (y * 255 / 23) as u8, 128, 0xFF]
            });
            let source = picture_from_rgba(40, 24, layout, &rgba).expect("planes");
            let decoded = round_trip(&source, QUALITY);

            let worst = (0..3)
                .map(|index| worst_error(&source.planes[index], &decoded.planes[index]))
                .max()
                .unwrap_or(0);
            let measured = psnr(&source, &decoded);

            assert!(
                worst <= 3,
                "{layout:?}: worst sample error {worst} at Q{QUALITY}"
            );
            assert!(
                measured >= 45.0,
                "{layout:?}: PSNR {measured:.1} dB is below §9.3's 45 dB at Q98"
            );

            for (quality, floor) in [(70u8, 32.0f64), (52, 28.0)] {
                let decoded = round_trip(&source, quality);
                let measured = psnr(&source, &decoded);

                assert!(
                    measured >= floor,
                    "{layout:?} at Q{quality}: PSNR {measured:.1} dB is below §9.3's \
                     {floor} dB"
                );
            }
        }
    }

    #[test]
    fn a_single_bright_pixel_round_trips_within_tolerance() {
        // One white pixel in a black field is the hardest block for the AC quantiser: its
        // energy lands in the high-frequency coefficients, whose step is the coarsest in
        // §5.6 at any given quality.
        //
        // Measured with this module's encoder and the crate's decoder: worst sample error
        // 3 with PSNR 57.5 dB at Q98, 16 with 44.7 dB at Q90 and 70 with 35.5 dB at Q70.
        // The bound asserted here is the Q98 measurement plus one; the PSNR gate is
        // §9.3's 45 dB at Q98.
        let rgba = rgba_picture(32, 16, |x, y| {
            if (x, y) == (5, 5) {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        let source = picture_from_rgba(32, 16, Layout::Shq2, &rgba).expect("planes");
        let decoded = round_trip(&source, QUALITY);

        let worst = (0..3)
            .map(|index| worst_error(&source.planes[index], &decoded.planes[index]))
            .max()
            .unwrap_or(0);

        assert!(
            worst <= 4,
            "worst sample error {worst} around a single bright pixel at Q{QUALITY}"
        );
        assert!(
            psnr(&source, &decoded) >= 45.0,
            "PSNR {:.1} dB is below §9.3's 45 dB at Q98",
            psnr(&source, &decoded)
        );
    }

    #[test]
    fn alpha_survives_for_the_keyed_layouts() {
        for layout in [Layout::Shq7, Layout::Shq9] {
            let rgba = rgba_picture(32, 16, |x, y| {
                [(x * 8) as u8, (y * 16) as u8, 64, (x * 255 / 31) as u8]
            });
            let source = picture_from_rgba(32, 16, layout, &rgba).expect("planes");

            // §2.2: alpha is full range and travels straight, so the plane is the source
            // channel sample for sample.
            for row in 0..16usize {
                for column in 0..32usize {
                    let at = (row * 32 + column) * 4;

                    assert_eq!(
                        source.planes[3].data[row * source.planes[3].stride + column],
                        rgba[at + 3],
                        "{layout:?}: alpha is copied straight through"
                    );
                }
            }

            let decoded = round_trip(&source, QUALITY);

            assert_eq!(decoded.planes[3].width, 32);
            assert_eq!(decoded.planes[3].height, 16);

            let worst = worst_error(&source.planes[3], &decoded.planes[3]);

            // Measured at Q98: worst alpha error 1 with PSNR 54.7 dB for SHQ7 and 54.4 dB
            // for SHQ9; at Q90 the alpha error is still 1. The bound is that measurement
            // plus one.
            assert!(
                worst <= 2,
                "{layout:?}: worst alpha error {worst} at Q{QUALITY}"
            );
            assert!(
                psnr(&source, &decoded) >= 45.0,
                "{layout:?}: PSNR {:.1} dB is below §9.3's 45 dB at Q98",
                psnr(&source, &decoded)
            );
        }
    }

    #[test]
    fn quality_outside_the_new_format_range_is_rejected() {
        // §3.3: the first byte encodes Q in 1..=99, so 0 and 100 have no representation.
        let picture = synthetic_picture(16, 16, Layout::Shq2, [128, 128, 128, 0]);

        for quality in [0u8, 100, 199, 255] {
            assert!(
                matches!(encode(&picture, quality), Err(ConduitError::Invalid(_))),
                "quality {quality} must be rejected"
            );
        }

        for quality in [1u8, 99] {
            assert!(
                encode(&picture, quality).is_ok(),
                "quality {quality} is legal"
            );
        }
    }

    #[test]
    fn odd_geometry_round_trips_within_tolerance() {
        // 17 × 9 is two macroblock columns and one row, so the right column and the last
        // line are edge-replicated (§4.1, §7.2), and chroma is 9 × 9 for 4:2:2.
        //
        // Measured at Q98: worst sample error 1 for both layouts (7 and 9 at Q70). The
        // bound is that measurement plus one.
        for layout in [Layout::Shq2, Layout::Shq0] {
            let rgba = rgba_picture(17, 9, |x, y| [(x * 15) as u8, (y * 28) as u8, 200, 0xFF]);
            let source = picture_from_rgba(17, 9, layout, &rgba).expect("planes");
            let decoded = round_trip(&source, QUALITY);

            assert_eq!(decoded.planes[0].width, 17);
            assert_eq!(decoded.planes[0].height, 9);

            let worst = (0..3)
                .map(|index| worst_error(&source.planes[index], &decoded.planes[index]))
                .max()
                .unwrap_or(0);

            assert!(
                worst <= 2,
                "{layout:?}: worst sample error {worst} on an odd geometry at Q{QUALITY}"
            );
        }
    }

    #[test]
    fn planes_are_padded_to_whole_macroblocks_and_report_the_visible_size() {
        // §2.5, §6.4: 20 × 12 is two macroblock columns (32 samples wide) and one
        // macroblock row (16 samples tall); 4:2:0 halves both chroma axes.
        for (layout, chroma_width, chroma_height, chroma_stride, chroma_rows) in [
            (Layout::Shq2, 10, 12, 16usize, 16usize),
            (Layout::Shq0, 10, 6, 16, 8),
            (Layout::Shq4, 20, 12, 32, 16),
        ] {
            let rgba = rgba_picture(20, 12, |_, _| [10, 20, 30, 40]);
            let picture = picture_from_rgba(20, 12, layout, &rgba).expect("planes");

            let luma = &picture.planes[0];
            assert_eq!(luma.width, 20, "{layout:?}: visible width is reported");
            assert_eq!(luma.height, 12, "{layout:?}: visible height is reported");
            assert_eq!(luma.stride, 32, "{layout:?}: luma is two macroblocks wide");
            assert_eq!(luma.data.len(), 32 * 16, "{layout:?}: luma is one row tall");

            let chroma = &picture.planes[1];
            assert_eq!((chroma.width, chroma.height), (chroma_width, chroma_height));
            assert_eq!(chroma.stride, chroma_stride);
            assert_eq!(chroma.data.len(), chroma_stride * chroma_rows);
            assert_eq!(
                (picture.planes[2].width, picture.planes[2].height),
                (chroma_width, chroma_height),
                "{layout:?}: both chroma planes share the geometry"
            );
        }

        // A layout without alpha carries no fourth plane (§2.2).
        let picture = synthetic_picture(16, 16, Layout::Shq2, [128, 128, 128, 0]);
        assert_eq!(picture.planes[3].width, 0);
        assert_eq!(picture.planes[3].data.len(), 0);
    }

    #[test]
    fn rejects_inputs_it_cannot_describe() {
        let picture = synthetic_picture(16, 16, Layout::Shq2, [128, 128, 128, 0]);

        // §2.5: zero dimensions and geometry the wrapper cannot name.
        for (width, height) in [(0, 16), (16, 0), (65_535, 16), (16, 65_535), (8193, 16)] {
            let mut broken = picture.clone();
            broken.width = width;
            broken.height = height;

            assert!(
                matches!(encode(&broken, QUALITY), Err(ConduitError::Invalid(_))),
                "{width} × {height} must be rejected"
            );
        }

        // §2.2: only the five intra layouts are payloads this codec writes.
        for layout in [Layout::H264, Layout::Hevc, Layout::Av01, Layout::Regions] {
            let mut broken = picture.clone();
            broken.layout = layout;

            assert!(matches!(
                encode(&broken, QUALITY),
                Err(ConduitError::Invalid(_))
            ));
            assert!(matches!(
                picture_from_rgba(16, 16, layout, &[0u8; 16 * 16 * 4]),
                Err(ConduitError::Invalid(_))
            ));
        }

        // A plane shorter than its layout needs is not a picture.
        let mut broken = picture.clone();
        broken.planes[1] = Plane {
            width: 8,
            height: 8,
            stride: 8,
            data: vec![0u8; 8 * 8],
        };

        assert!(matches!(
            encode(&broken, QUALITY),
            Err(ConduitError::Invalid(_))
        ));

        // An RGBA buffer that does not hold the whole picture.
        assert!(matches!(
            picture_from_rgba(16, 16, Layout::Shq2, &[0u8; 16 * 16 * 4 - 1]),
            Err(ConduitError::Invalid(_))
        ));
    }
}
