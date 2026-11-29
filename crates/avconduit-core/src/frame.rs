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
}

impl PixelFormat {
    /// Bytes occupied by one pixel.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::Bgra8 | Self::Yuv422p10 => 4,
        }
    }

    /// Whether the layout carries an alpha channel.
    pub const fn has_alpha(self) -> bool {
        matches!(self, Self::Rgba8 | Self::Bgra8)
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rgba8 => "rgba8",
            Self::Bgra8 => "bgra8",
            Self::Yuv422p10 => "yuv422p10",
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
        let stride = (width as usize)
            .checked_mul(format.bytes_per_pixel())
            .ok_or(ConduitError::Invalid("frame row size overflows"))?;

        Self::with_stride(format, width, height, stride, data)
    }

    /// Builds a frame whose rows may be padded.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when a dimension is zero, the stride is
    /// narrower than one row, the buffer is too small, or the size overflows.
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

        let row = (width as usize)
            .checked_mul(format.bytes_per_pixel())
            .ok_or(ConduitError::Invalid("frame row size overflows"))?;

        if stride < row {
            return Err(ConduitError::Invalid(
                "frame stride is narrower than one row",
            ));
        }

        let needed = stride
            .checked_mul(height as usize)
            .ok_or(ConduitError::Invalid("frame size overflows"))?;

        if data.len() < needed {
            return Err(ConduitError::Invalid(
                "frame buffer is smaller than stride times height",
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
    pub fn row(&self, y: u32) -> &[u8] {
        let row_bytes = self.width as usize * self.format.bytes_per_pixel();
        let start = y as usize * self.stride;
        &self.data[start..start + row_bytes]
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
    /// The rows are packed tightly, so this is [`PictureInfo::width`] times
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
    fn accepts_padded_rows() {
        let frame = VideoFrame::with_stride(PixelFormat::Rgba8, 2, 2, 16, vec![0; 32].into())
            .expect("padded frame");

        assert_eq!(frame.row(1).len(), 8);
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
