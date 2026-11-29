//! Frame types shared by every transport.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::time::Duration;

use crate::color::ColorDescription;
use crate::depth::BitDepth;
use crate::error::ConduitError;

/// Pixel layout of an image frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// 8-bit RGBA, 4 bytes per pixel.
    Rgba8,
    /// 8-bit BGRA, 4 bytes per pixel.
    Bgra8,
    /// 10-bit Y'CbCr 4:2:2, 2 bytes per sample in a 16-bit word, 4 bytes per pixel.
    Yuv422p10,
    /// 8-bit RGB with a padding byte, in memory order red, green, blue, pad.
    ///
    /// Four bytes per pixel. The fourth byte is padding, not alpha: the layout says
    /// the picture is opaque, so it is ignored and the converted picture is opaque.
    Rgbx8,
    /// 8-bit BGR with a padding byte, in memory order blue, green, red, pad.
    ///
    /// Four bytes per pixel, otherwise as [`PixelFormat::Rgbx8`].
    Bgrx8,
    /// 8-bit packed Y'CbCr 4:2:2: one macro-pixel `U0 Y0 V0 Y1` per two pixels.
    ///
    /// Two bytes per pixel. The width must be even, because a macro-pixel always
    /// describes two pixels.
    Uyvy8,
    /// 8-bit packed Y'CbCr 4:2:2 followed by an 8-bit alpha plane.
    ///
    /// Three bytes per pixel. The colour plane is [`PixelFormat::Uyvy8`], `stride`
    /// bytes per row; the alpha plane has one byte per pixel, its rows are `width`
    /// bytes, and it starts `stride × height` bytes after the colour plane.
    Uyva8,
    /// 16-bit semi-planar Y'CbCr 4:2:2: a Y plane, then interleaved U,V pairs.
    ///
    /// Four bytes per pixel. Each sample is a little-endian 16-bit word carrying the
    /// 8-bit code `v` as `v << 8`, the packing `video.md` §2.3 describes; the low
    /// byte is therefore below the depth a picture is reconstructed at and is
    /// ignored. Both planes have the same row stride (`2 × width` when tightly
    /// packed), and the U,V plane starts `stride × height` bytes after the Y plane.
    /// The width must be even.
    P216,
    /// 16-bit semi-planar Y'CbCr 4:2:2 followed by a 16-bit alpha plane.
    ///
    /// Six bytes per pixel. The colour planes are [`PixelFormat::P216`]; the alpha
    /// plane is one 16-bit word per pixel with the same row stride, and it starts
    /// `2 × stride × height` bytes after the Y plane. The width must be even.
    Pa16,
}

impl PixelFormat {
    /// Bytes a tightly packed frame spends per pixel, with chroma shared by a pair.
    ///
    /// A layout whose buffer holds more than one plane (`Uyva8`, `P216`, `Pa16`) reports
    /// its total over the whole frame; when tightly packed, the colour plane's row is
    /// `2 × width` bytes and an 8-bit alpha plane's row is `width` bytes.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8
            | Self::Bgra8
            | Self::Yuv422p10
            | Self::Rgbx8
            | Self::Bgrx8
            | Self::P216 => 4,
            Self::Uyvy8 => 2,
            Self::Uyva8 => 3,
            Self::Pa16 => 6,
        }
    }

    /// Whether the layout carries an alpha channel.
    ///
    /// `RGBX` and `BGRX` say the picture is opaque rather than carrying an alpha
    /// value, so they report `false` even though their padding byte occupies the
    /// fourth position.
    pub const fn has_alpha(self) -> bool {
        matches!(self, Self::Rgba8 | Self::Bgra8 | Self::Uyva8 | Self::Pa16)
    }

    /// Whether one chroma sample covers two horizontally adjacent pixels.
    ///
    /// The layouts this is true for need an even width; the frame constructors
    /// refuse an odd one for the packed and 16-bit layouts, and the conversion
    /// kernels refuse it for the 10-bit one, which has always accepted an odd width
    /// in a frame.
    pub(crate) const fn chroma_subsampled(self) -> bool {
        matches!(
            self,
            Self::Yuv422p10 | Self::Uyvy8 | Self::Uyva8 | Self::P216 | Self::Pa16
        )
    }

    /// Bytes in one tightly packed row of `plane`, or `None` when there is no such
    /// plane.
    ///
    /// For a row that is a whole number of macro-pixels, this is the length the
    /// buffer must have before the row may be padded to a stride. A caller that
    /// pads rows uses this as the minimum stride.
    pub(crate) fn plane_row_bytes(self, plane: usize, width: u32) -> Option<usize> {
        let width = width as usize;

        // Two pixels per macro-pixel, rounded up so the arithmetic also works for a
        // width the conversion will later refuse.
        let macro_pixels = width.div_ceil(2);

        match self {
            Self::Rgba8 | Self::Bgra8 | Self::Rgbx8 | Self::Bgrx8 | Self::Yuv422p10 => {
                if plane != 0 {
                    return None;
                }

                width.checked_mul(4)
            }
            Self::Uyvy8 => {
                if plane != 0 {
                    return None;
                }

                macro_pixels.checked_mul(4)
            }
            Self::Uyva8 => match plane {
                0 => macro_pixels.checked_mul(4),
                1 => Some(width),
                _ => None,
            },
            Self::P216 => {
                if plane > 1 {
                    return None;
                }

                width.checked_mul(2)
            }
            Self::Pa16 => {
                if plane > 2 {
                    return None;
                }

                width.checked_mul(2)
            }
        }
    }

    /// Bytes a frame of this layout occupies with rows `stride` bytes apart.
    pub(crate) fn frame_bytes(self, width: u32, height: u32, stride: usize) -> Option<usize> {
        let height = height as usize;
        let rows = stride.checked_mul(height)?;

        match self {
            Self::Uyva8 => rows.checked_add((width as usize).checked_mul(height)?),
            Self::P216 => rows.checked_mul(2),
            Self::Pa16 => rows.checked_mul(3),
            _ => Some(rows),
        }
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rgba8 => "rgba8",
            Self::Bgra8 => "bgra8",
            Self::Yuv422p10 => "yuv422p10",
            Self::Rgbx8 => "rgbx8",
            Self::Bgrx8 => "bgrx8",
            Self::Uyvy8 => "uyvy8",
            Self::Uyva8 => "uyva8",
            Self::P216 => "p216",
            Self::Pa16 => "pa16",
        })
    }
}

/// One decoded picture.
///
/// The buffer is shared, so handing a frame from a receive thread to the
/// caller never copies the pixels.
#[derive(Clone)]
pub struct VideoFrame {
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: usize,
    data: Arc<[u8]>,
    pts: Option<Duration>,
    color: Option<ColorDescription>,
    depth: Option<BitDepth>,
}

impl VideoFrame {
    /// Builds a tightly packed frame.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when a dimension is zero, the buffer is
    /// too small, or the size overflows.
    pub fn new(
        format: PixelFormat,
        width: u32,
        height: u32,
        data: Arc<[u8]>,
    ) -> Result<Self, ConduitError> {
        let stride = format
            .plane_row_bytes(0, width)
            .ok_or(ConduitError::Invalid("frame row size overflows"))?;

        Self::with_stride(format, width, height, stride, data)
    }

    /// Builds a frame whose rows may be padded.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when a dimension is zero, a packed or
    /// 16-bit 4:2:2 layout is given an odd width, the stride is narrower than one
    /// row, the buffer is too small, or the size overflows.
    pub fn with_stride(
        format: PixelFormat,
        width: u32,
        height: u32,
        stride: usize,
        data: Arc<[u8]>,
    ) -> Result<Self, ConduitError> {
        if width == 0 || height == 0 {
            return Err(ConduitError::Invalid("frame has a zero dimension"));
        }

        // A packed or chroma-subsampled 16-bit row is a whole number of macro-pixels,
        // each describing two pixels, so a one-pixel-wide picture has no luma for its
        // missing neighbour and is refused rather than invented. The 10-bit
        // interleaved layout keeps the behaviour it has always had; its conversion
        // refuses an odd width when it runs.
        if matches!(
            format,
            PixelFormat::Uyvy8 | PixelFormat::Uyva8 | PixelFormat::P216 | PixelFormat::Pa16
        ) && !width.is_multiple_of(2)
        {
            return Err(ConduitError::Invalid(
                "a packed or 16-bit 4:2:2 layout needs an even width",
            ));
        }

        let row = format
            .plane_row_bytes(0, width)
            .ok_or(ConduitError::Invalid("frame row size overflows"))?;

        if stride < row {
            return Err(ConduitError::Invalid(
                "frame stride is narrower than one row",
            ));
        }

        let needed = format
            .frame_bytes(width, height, stride)
            .ok_or(ConduitError::Invalid("frame size overflows"))?;

        if data.len() < needed {
            return Err(ConduitError::Invalid(
                "frame buffer is smaller than its geometry",
            ));
        }

        Ok(Self {
            format,
            width,
            height,
            stride,
            data,
            pts: None,
            color: None,
            depth: None,
        })
    }

    /// Sets the colour description of the picture.
    ///
    /// This is how a sender states the primaries, transfer function, matrix and range
    /// of the pictures it offers: the description belongs to the picture, so one
    /// session can carry footage in more than one colour space. A transport that
    /// carries it writes it into the picture's metadata; a transport that does not
    /// ignores it. A frame whose description is never set carries none, which is what
    /// a receiver reads as the documented Rec. 709, limited-range default
    /// (`video.md` §2.4).
    #[must_use]
    pub fn with_color(mut self, color: ColorDescription) -> Self {
        self.color = Some(color);

        self
    }

    /// The colour description of the picture.
    ///
    /// A picture that came with no description reports
    /// [`ColorDescription::DEFAULT`], the Rec. 709, limited-range description the
    /// documents assume when the metadata says nothing (`video.md` §2.4). A caller that
    /// needs to know whether the picture actually claimed this uses
    /// [`VideoFrame::declared_color`].
    pub fn color(&self) -> ColorDescription {
        self.color.unwrap_or_default()
    }

    /// The colour description the picture's source claimed, if it claimed one.
    ///
    /// `None` means the picture carried no description and [`VideoFrame::color`] is the
    /// documented default rather than something the source stated.
    pub fn declared_color(&self) -> Option<ColorDescription> {
        self.color
    }

    /// Sets the bit depth of the pictures the source works in.
    ///
    /// This is how a sender states that its pictures came from a source deeper than the
    /// eight bits they are reconstructed at: ten, twelve or sixteen bits per sample, the
    /// depths `video.md` §2.3 fixes. The depth belongs to the picture, so one session can
    /// carry footage of more than one depth. A transport that carries it writes it into
    /// the same metadata document as the colour description; a transport that does not
    /// ignores it. A frame whose depth is never set carries none, which a receiver reads
    /// as the documented 8-bit default and can tell apart from a source that said eight.
    #[must_use]
    pub fn with_bit_depth(mut self, depth: BitDepth) -> Self {
        self.depth = Some(depth);

        self
    }

    /// The depth of the pictures the source works in.
    ///
    /// A picture that came with no depth reports [`BitDepth::DEFAULT`], the eight bits
    /// per sample the documents assume when the metadata says nothing (`video.md`
    /// §2.3). A caller that needs to know whether the source actually claimed this uses
    /// [`VideoFrame::declared_bit_depth`].
    pub fn bit_depth(&self) -> BitDepth {
        self.depth.unwrap_or_default()
    }

    /// The depth the picture's source claimed, if it claimed one.
    ///
    /// `None` means the picture stated no depth and [`VideoFrame::bit_depth`] is the
    /// documented default rather than something the source stated.
    pub fn declared_bit_depth(&self) -> Option<BitDepth> {
        self.depth
    }

    /// Sets the presentation timestamp.
    ///
    /// The timestamp is the instant this picture belongs on the wire clock: 100 ns
    /// units since the Unix epoch, the same unit the wire carries, held as a
    /// [`Duration`] since that epoch. Nothing is set by default. A transport that
    /// carries no timestamp, and a peer that sends zero, leave this `None`, which
    /// means "unknown" rather than 1970.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = Some(pts);
        self
    }

    /// The pixel layout.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Bytes from the start of one row to the start of the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// The shared pixel buffer.
    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// The presentation timestamp, if the transport carries one.
    ///
    /// Measured from the Unix epoch in the wire's 100 ns unit, so the difference
    /// between two timestamps is the media distance between them. `None` means the
    /// source did not stamp this frame.
    pub fn pts(&self) -> Option<Duration> {
        self.pts
    }

    /// The buffer for one row, without padding.
    ///
    /// For a layout with more than one plane this is that row of the first plane: the
    /// luma samples of `Uyva8`, `P216` and `Pa16`, and the whole packed row of the
    /// single-plane layouts. The remaining planes begin `stride × height` bytes later
    /// (twice that for the alpha plane of `Pa16`).
    pub fn row(&self, y: u32) -> &[u8] {
        let row_bytes = self
            .format
            .plane_row_bytes(0, self.width)
            .unwrap_or_default();
        let start = y as usize * self.stride;

        &self.data[start..start + row_bytes]
    }

    /// The same picture as tightly packed 8-bit RGBA.
    ///
    /// Y′CbCr layouts are converted with the matrix and range the frame carries
    /// ([`VideoFrame::color`]); a frame that states none is converted with the
    /// documented Rec. 709, limited-range defaults, exactly as a receiver converts the
    /// planes it decodes. `RGBX` and `BGRX` are copied and reordered, their padding
    /// byte ignored; alpha is copied where the layout carries it and set to 255 where
    /// it does not.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when a dimension is zero, the layout needs an
    /// even width and the frame has an odd one, or a buffer is smaller than the
    /// geometry the frame declares. The frame constructors already refuse these, so a
    /// frame that exists converts.
    pub fn to_rgba(&self) -> Result<Vec<u8>, ConduitError> {
        let width = self.width as usize;
        let height = self.height as usize;
        let row = width
            .checked_mul(4)
            .ok_or(ConduitError::Invalid("frame row size overflows"))?;
        let needed = row
            .checked_mul(height)
            .ok_or(ConduitError::Invalid("frame size overflows"))?;
        let mut rgba = alloc::vec![0u8; needed];
        let (matrix, range) = self.color().coefficients();

        match self.format {
            PixelFormat::Rgba8 => {
                for y in 0..self.height {
                    rgba[y as usize * row..][..row].copy_from_slice(self.row(y));
                }
            }
            PixelFormat::Bgra8 => {
                for y in 0..self.height {
                    let start = y as usize * row;
                    let source = self.row(y);
                    let target = &mut rgba[start..start + row];

                    for (pixel, channel) in source
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(target.as_chunks_mut::<4>().0.iter_mut())
                    {
                        channel.copy_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
                    }
                }
            }
            PixelFormat::Yuv422p10 => {
                // The 10-bit kernel works on tightly packed rows; a padded frame is
                // gathered once first.
                let tight = if self.stride == row {
                    None
                } else {
                    let mut bytes = Vec::with_capacity(needed);

                    for y in 0..self.height {
                        bytes.extend_from_slice(self.row(y));
                    }

                    Some(bytes)
                };
                let source: &[u8] = match tight {
                    Some(ref bytes) => bytes,
                    None => self.data().as_ref(),
                };

                crate::color::yuv422p10_to_rgba(
                    source,
                    &mut rgba,
                    self.width,
                    self.height,
                    matrix,
                    range,
                )?;
            }
            PixelFormat::Rgbx8 => crate::color::rgbx8_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
            )?,
            PixelFormat::Bgrx8 => crate::color::bgrx8_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
            )?,
            PixelFormat::Uyvy8 => crate::color::uyvy8_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
                matrix,
                range,
            )?,
            PixelFormat::Uyva8 => crate::color::uyva8_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
                matrix,
                range,
            )?,
            PixelFormat::P216 => crate::color::p216_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
                matrix,
                range,
            )?,
            PixelFormat::Pa16 => crate::color::pa16_to_rgba(
                self.data().as_ref(),
                &mut rgba,
                self.width,
                self.height,
                self.stride,
                matrix,
                range,
            )?,
        }

        Ok(rgba)
    }
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("format", &self.format)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .field("bytes", &self.data.len())
            .field("pts", &self.pts)
            .field("color", &self.color)
            .field("depth", &self.depth)
            .finish()
    }
}

/// What a picture delivered into a caller's own buffer reports.
///
/// A transport that writes a decoded picture straight into memory the caller already
/// owns does not build a [`VideoFrame`] for it, so there is no shared buffer to hand
/// over — only a description of what was written. That description is this type. It
/// is returned by [`MediaSource::recv_video_into`](crate::MediaSource::recv_video_into).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureInfo {
    /// The pixel layout written into the caller's slice.
    pub format: PixelFormat,

    /// Width in pixels.
    pub width: u32,

    /// Height in pixels.
    pub height: u32,

    /// Bytes from the start of one row to the start of the next.
    ///
    /// The rows are packed tightly, so for `RGBA8` — the only layout this path
    /// writes — this is [`PictureInfo::width`] times
    /// [`PixelFormat::bytes_per_pixel`]. It is reported rather than assumed so a
    /// caller that reuses one buffer can check what it actually received.
    pub stride: usize,

    /// The presentation timestamp, on the same clock as [`VideoFrame::pts`].
    ///
    /// `None` means the source did not stamp this picture, exactly as for a frame.
    pub pts: Option<Duration>,

    /// The colour description the conversion used, on the same terms as
    /// [`VideoFrame::color`].
    pub color: ColorDescription,

    /// The depth of the source the picture came from, on the same terms as
    /// [`VideoFrame::bit_depth`]: the documented 8-bit default when the source stated
    /// nothing (`video.md` §2.3).
    pub bit_depth: BitDepth,

    /// The depth the picture's source claimed, on the same terms as
    /// [`VideoFrame::declared_bit_depth`].
    ///
    /// `None` means the source stated no depth and [`PictureInfo::bit_depth`] is the
    /// documented default rather than something the source stated.
    pub declared_bit_depth: Option<BitDepth>,
}

/// A compressed video codec carried inside an [`EncodedFrame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    /// H.264 / AVC.
    H264,
    /// H.265 / HEVC.
    H265,
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
        })
    }
}

/// One compressed access unit, passed through without decoding.
#[derive(Clone)]
pub struct EncodedFrame {
    /// The codec.
    pub codec: Codec,
    /// Whether this unit starts a fresh picture.
    pub keyframe: bool,
    /// The picture's width, which the container's header carries.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The compressed bytes.
    pub data: Arc<[u8]>,
    /// The presentation timestamp, if known.
    ///
    /// Measured from the Unix epoch in the wire's 100 ns unit. `None` means the
    /// source did not stamp this access unit.
    pub pts: Option<Duration>,
}

impl EncodedFrame {
    /// Wraps one compressed access unit.
    ///
    /// The geometry is not in the codec's payload the way it is in a raw frame, so it
    /// travels beside it: the container's header names the picture's size even when
    /// the bytes are compressed.
    pub fn new(
        codec: Codec,
        keyframe: bool,
        width: u32,
        height: u32,
        data: impl Into<Arc<[u8]>>,
    ) -> Self {
        Self {
            codec,
            keyframe,
            width,
            height,
            data: data.into(),
            pts: None,
        }
    }

    /// Sets the presentation timestamp.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = Some(pts);
        self
    }
}

impl fmt::Debug for EncodedFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncodedFrame")
            .field("codec", &self.codec)
            .field("keyframe", &self.keyframe)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.data.len())
            .field("pts", &self.pts)
            .finish()
    }
}

/// A compressed audio codec carried inside an [`EncodedAudio`].
///
/// These are the three payload formats the audio extension header can select: the
/// standard block-scaled format, the lossless float format, and a compressed access
/// unit whose bytes the transport never inspects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    /// The standard block-scaled 16-bit payload.
    BlockScaled,
    /// The lossless float payload.
    Float,
    /// A compressed access unit (AAC).
    Aac,
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BlockScaled => "block-scaled",
            Self::Float => "float",
            Self::Aac => "aac",
        })
    }
}

/// One compressed audio access unit, passed through without decoding.
///
/// This is the audio counterpart of [`EncodedFrame`]: the caller encoded the bytes, and
/// the transport carries them with the codec tag and the geometry that the audio
/// extension header needs. The geometry is not in the payload, so it travels beside it.
#[derive(Clone)]
pub struct EncodedAudio {
    /// The codec.
    pub codec: AudioCodec,
    /// Samples per channel in this block.
    pub samples: u32,
    /// Channel count.
    pub channels: u32,
    /// Sample rate in hertz.
    pub rate: u32,
    /// The compressed bytes.
    pub data: Arc<[u8]>,
    /// The presentation timestamp, if known.
    ///
    /// Measured from the Unix epoch in the wire's 100 ns unit. `None` means the
    /// source did not stamp this access unit.
    pub pts: Option<Duration>,
}

impl EncodedAudio {
    /// Wraps one compressed audio access unit.
    ///
    /// The caller supplies the geometry the header carries; the transport neither
    /// derives it from the payload nor changes it. A transport that can carry
    /// compressed audio refuses a geometry the protocol does not allow.
    pub fn new(
        codec: AudioCodec,
        samples: u32,
        channels: u32,
        rate: u32,
        data: impl Into<Arc<[u8]>>,
    ) -> Self {
        Self {
            codec,
            samples,
            channels,
            rate,
            data: data.into(),
            pts: None,
        }
    }

    /// Sets the presentation timestamp.
    ///
    /// The timestamp is the instant this access unit belongs on the wire clock: 100 ns
    /// units since the Unix epoch, held as a [`Duration`] since that epoch. A transport
    /// that carries the audio on the clock writes it into the extension header. Nothing
    /// is set by default.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = Some(pts);

        self
    }
}

impl fmt::Debug for EncodedAudio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncodedAudio")
            .field("codec", &self.codec)
            .field("samples", &self.samples)
            .field("channels", &self.channels)
            .field("rate", &self.rate)
            .field("bytes", &self.data.len())
            .field("pts", &self.pts)
            .finish()
    }
}

/// Sample layout of an audio frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// Signed 16-bit little-endian.
    I16,
    /// 32-bit float.
    F32,
}

impl SampleFormat {
    /// Bytes occupied by one sample.
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::F32 => 4,
        }
    }
}

/// One block of interleaved audio.
#[derive(Clone)]
pub struct AudioFrame {
    rate: u32,
    channels: u16,
    sample: SampleFormat,
    data: Arc<[u8]>,
    pts: Option<Duration>,
}

impl AudioFrame {
    /// Builds a frame. The buffer must hold whole samples for every channel.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the rate or channel count is zero,
    /// or the buffer does not divide evenly into samples.
    pub fn new(
        rate: u32,
        channels: u16,
        sample: SampleFormat,
        data: Arc<[u8]>,
    ) -> Result<Self, ConduitError> {
        if rate == 0 {
            return Err(ConduitError::Invalid("audio rate is zero"));
        }

        if channels == 0 {
            return Err(ConduitError::Invalid("audio channel count is zero"));
        }

        let block = channels as usize * sample.bytes_per_sample();

        if !data.len().is_multiple_of(block) {
            return Err(ConduitError::Invalid(
                "audio buffer does not divide into whole samples",
            ));
        }

        Ok(Self {
            rate,
            channels,
            sample,
            data,
            pts: None,
        })
    }

    /// Sets the presentation timestamp.
    ///
    /// The timestamp is the instant this block belongs on the wire clock: 100 ns
    /// units since the Unix epoch, the same unit the wire carries, held as a
    /// [`Duration`] since that epoch. Nothing is set by default. A transport that
    /// carries no timestamp, and a peer that sends zero, leave this `None`, which
    /// means "unknown" rather than 1970.
    #[must_use]
    pub fn with_pts(mut self, pts: Duration) -> Self {
        self.pts = Some(pts);
        self
    }

    /// Sample rate in hertz.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Channel count.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// The sample layout.
    pub fn sample_format(&self) -> SampleFormat {
        self.sample
    }

    /// The shared sample buffer.
    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// The presentation timestamp, if known.
    ///
    /// Measured from the Unix epoch in the wire's 100 ns unit, so the difference
    /// between two timestamps is the media distance between them. `None` means the
    /// source did not stamp this block.
    pub fn pts(&self) -> Option<Duration> {
        self.pts
    }

    /// Samples per channel in this frame.
    pub fn samples(&self) -> usize {
        let block = self.channels as usize * self.sample.bytes_per_sample();

        self.data.len().checked_div(block).unwrap_or(0)
    }

    /// The media duration this frame covers.
    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.samples() as f64 / f64::from(self.rate))
    }

    /// The same block as interleaved 16-bit samples.
    ///
    /// A block that is already 16-bit comes back unchanged (as a cheap copy of the
    /// shared buffer). Float samples are scaled by 32767 and clamped, so a value
    /// outside `-1.0 ..= 1.0` saturates rather than wrapping.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] only when the frame's own geometry is broken,
    /// which the constructor already refuses.
    pub fn to_i16(&self) -> Result<Self, ConduitError> {
        if self.sample == SampleFormat::I16 {
            return Ok(self.clone());
        }

        let mut bytes = Vec::with_capacity(self.samples() * usize::from(self.channels) * 2);

        for sample in self.data.as_chunks::<4>().0 {
            let value = f32::from_le_bytes(*sample).clamp(-1.0, 1.0);

            bytes.extend_from_slice(&quantise(value).to_le_bytes());
        }

        Self::new(self.rate, self.channels, SampleFormat::I16, bytes.into())
    }

    /// The same block as interleaved 32-bit floats in `-1.0 ..= 1.0`.
    ///
    /// A block that is already float comes back unchanged (as a cheap copy of the
    /// shared buffer).
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] only when the frame's own geometry is broken,
    /// which the constructor already refuses.
    pub fn to_f32(&self) -> Result<Self, ConduitError> {
        if self.sample == SampleFormat::F32 {
            return Ok(self.clone());
        }

        let mut bytes = Vec::with_capacity(self.samples() * usize::from(self.channels) * 4);

        for sample in self.data.as_chunks::<2>().0 {
            let value = f32::from(i16::from_le_bytes(*sample)) / 32_768.0;

            bytes.extend_from_slice(&value.to_le_bytes());
        }

        Self::new(self.rate, self.channels, SampleFormat::F32, bytes.into())
    }
}

/// Rounds half away from zero without needing a floating-point `round`, which a
/// bare-metal build does not have.
#[inline]
fn quantise(value: f32) -> i16 {
    let scaled = value * 32_767.0;
    let rounded = if scaled >= 0.0 {
        scaled + 0.5
    } else {
        scaled - 0.5
    };

    rounded as i16
}

impl fmt::Debug for AudioFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioFrame")
            .field("rate", &self.rate)
            .field("channels", &self.channels)
            .field("sample", &self.sample)
            .field("samples", &self.samples())
            .field("pts", &self.pts)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_image_buffers() {
        let short: Arc<[u8]> = vec![0; 15].into();

        assert!(VideoFrame::new(PixelFormat::Rgba8, 2, 2, short).is_err());
    }

    #[test]
    fn a_one_pixel_wide_422_picture_is_refused_with_a_reason() {
        // A packed or 16-bit 4:2:2 row is whole macro-pixels, each describing two
        // pixels, so a one-pixel-wide picture has no luma for its missing neighbour.
        for format in [
            PixelFormat::Uyvy8,
            PixelFormat::Uyva8,
            PixelFormat::P216,
            PixelFormat::Pa16,
        ] {
            let error = VideoFrame::new(format, 1, 1, vec![0u8; 64].into())
                .expect_err("a one-pixel-wide 4:2:2 picture");

            match error {
                ConduitError::Invalid(reason) => {
                    assert!(reason.contains("even width"), "{format}: {reason}");
                }
                other => panic!("{format} was refused for the wrong reason: {other:?}"),
            }
        }

        // RGBX has no chroma and describes one pixel in four bytes, so a narrow
        // picture is legal there.
        assert!(VideoFrame::new(PixelFormat::Rgbx8, 1, 1, vec![0u8; 4].into()).is_ok());
    }

    #[test]
    fn the_16_bit_planes_are_counted_before_a_sample_is_read() {
        // 4 × 2: P216 needs a Y plane and a UV plane of 8 bytes each per row, PA16 a
        // third plane of the same size, and UYVA an 8-byte colour row plus a 4-byte
        // alpha row per line.
        for (format, needed) in [
            (PixelFormat::P216, 32usize),
            (PixelFormat::Pa16, 48),
            (PixelFormat::Uyva8, 24),
        ] {
            let frame = VideoFrame::new(format, 4, 2, vec![0u8; needed].into())
                .expect("exactly enough is enough");

            assert_eq!(frame.stride(), 8, "{format}");
            assert_eq!(frame.row(0).len(), 8, "{format}");

            let short: Arc<[u8]> = vec![0u8; needed - 1].into();

            assert!(
                VideoFrame::new(format, 4, 2, short).is_err(),
                "{format} accepted one byte too few"
            );
        }
    }

    #[test]
    fn accepts_padded_rows() {
        let frame = VideoFrame::with_stride(PixelFormat::Rgba8, 2, 2, 16, vec![0; 32].into())
            .expect("padded frame");

        assert_eq!(frame.row(1).len(), 8);
    }

    #[test]
    fn padded_planes_keep_their_own_offsets() {
        // P216 with two bytes of padding per row: the UV plane still begins after
        // stride × height bytes, not after the tight row length.
        let frame = VideoFrame::with_stride(PixelFormat::P216, 4, 2, 10, vec![0; 40].into())
            .expect("padded planes");

        assert_eq!(frame.stride(), 10);
        assert_eq!(frame.row(1).len(), 8);
    }

    #[test]
    fn to_rgba_tightens_padded_rows_and_reorders_the_other_444_layouts() {
        let pixels = [
            10u8, 20, 30, 0xFF, 40, 50, 60, 0xFF, 0xEE, 0xEE, 0xEE, 0xEE, 70, 80, 90, 0xFF, 100,
            110, 120, 0xFF, 0xEE, 0xEE, 0xEE, 0xEE,
        ];
        let frame = VideoFrame::with_stride(PixelFormat::Rgba8, 2, 2, 12, pixels.to_vec().into())
            .expect("a padded frame");

        assert_eq!(
            frame.to_rgba().expect("convert"),
            vec![
                10u8, 20, 30, 0xFF, 40, 50, 60, 0xFF, 70, 80, 90, 0xFF, 100, 110, 120, 0xFF
            ]
        );

        let bgrx = VideoFrame::new(
            PixelFormat::Bgrx8,
            2,
            2,
            vec![
                30u8, 20, 10, 0xAA, 60, 50, 40, 0xBB, 90, 80, 70, 0xCC, 120, 110, 100, 0xDD,
            ]
            .into(),
        )
        .expect("a BGRX frame");

        assert_eq!(
            bgrx.to_rgba().expect("convert"),
            vec![
                10u8, 20, 30, 0xFF, 40, 50, 60, 0xFF, 70, 80, 90, 0xFF, 100, 110, 120, 0xFF
            ]
        );
    }

    #[test]
    fn to_rgba_converts_the_ten_bit_layout_that_has_always_been_accepted() {
        // A flat colour: 4:2:2's pair-averaged chroma loses nothing, so the round trip
        // measures the conversion, not the subsampling.
        let rgba: Vec<u8> = [40u8, 120, 200, 0xFF].repeat(4);
        let mut yuv = vec![0u8; rgba.len()];

        crate::color::rgba_to_yuv422p10(
            &rgba,
            &mut yuv,
            2,
            2,
            crate::color::ColorMatrix::BT709,
            crate::color::ColorRange::Limited,
        )
        .expect("encode the 10-bit layout");

        let frame = VideoFrame::new(PixelFormat::Yuv422p10, 2, 2, yuv.into()).expect("a frame");
        let back = frame.to_rgba().expect("convert");

        for (original, converted) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(back.as_chunks::<4>().0.iter())
        {
            for channel in 0..3 {
                assert!(
                    original[channel].abs_diff(converted[channel]) <= 3,
                    "{original:?} came back as {converted:?}"
                );
            }

            assert_eq!(converted[3], 0xFF);
        }
    }

    #[test]
    fn rejects_ragged_audio() {
        assert!(AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0; 3].into()).is_err());
    }

    #[test]
    fn audio_converts_between_float_and_16_bit() {
        let sent = [-1.0f32, -0.5, 0.0, 0.5, 0.999];
        let mut bytes = Vec::new();

        for value in sent {
            bytes.extend_from_slice(&value.to_le_bytes());
        }

        let frame = AudioFrame::new(48_000, 1, SampleFormat::F32, bytes.into()).expect("audio");
        let sixteen = frame.to_i16().expect("16-bit");
        let back = sixteen.to_f32().expect("float");

        assert_eq!(sixteen.sample_format(), SampleFormat::I16);
        assert_eq!(back.sample_format(), SampleFormat::F32);

        let values: Vec<f32> = back
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();

        for (sent, got) in sent.iter().zip(values.iter()) {
            assert!(
                (sent - got).abs() < 1.0 / 16_000.0,
                "{sent} came back as {got}"
            );
        }
    }

    #[test]
    fn audio_saturates_rather_than_wrapping() {
        let mut bytes = Vec::new();

        for value in [2.0f32, -2.0, 1.5] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }

        let frame = AudioFrame::new(48_000, 1, SampleFormat::F32, bytes.into()).expect("audio");
        let sixteen = frame.to_i16().expect("16-bit");

        let values: Vec<i16> = sixteen
            .data()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| i16::from_le_bytes(*bytes))
            .collect();

        assert_eq!(values, vec![32_767, -32_767, 32_767]);
    }

    #[test]
    fn reports_audio_duration() {
        // 480 samples per channel at 48 kHz is 10 ms.
        let frame = AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0; 480 * 4].into())
            .expect("audio frame");

        assert_eq!(frame.samples(), 480);
        assert_eq!(frame.duration(), Duration::from_millis(10));
    }
}
