//! Frame types shared by every transport.

use alloc::sync::Arc;
use core::fmt;
use core::time::Duration;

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
        })
    }

    /// Sets the presentation timestamp.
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
            .finish()
    }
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
    /// The compressed bytes.
    pub data: Arc<[u8]>,
    /// The presentation timestamp, if known.
    pub pts: Option<Duration>,
}

impl fmt::Debug for EncodedFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncodedFrame")
            .field("codec", &self.codec)
            .field("keyframe", &self.keyframe)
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
    fn reports_audio_duration() {
        // 480 samples per channel at 48 kHz is 10 ms.
        let frame = AudioFrame::new(48_000, 2, SampleFormat::I16, vec![0; 480 * 4].into())
            .expect("audio frame");

        assert_eq!(frame.samples(), 480);
        assert_eq!(frame.duration(), Duration::from_millis(10));
    }
}
