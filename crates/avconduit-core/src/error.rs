//! Errors reported by every layer of the stack.

use alloc::string::String;
use core::fmt;

/// An error from a transport, a configuration, or the operating system.
///
/// The variants are deliberately coarse: callers normally only need to
/// distinguish "this build cannot do it", "this source cannot do it", and
/// "try again later".
#[derive(Debug)]
#[non_exhaustive]
pub enum ConduitError {
    /// The requested transport is not part of this build.
    BackendUnavailable(&'static str),

    /// The transport is present but does not support the requested operation.
    Unsupported(&'static str),

    /// No source matched the request.
    NotFound,

    /// A send queue is full. The caller should retry later.
    Backpressure,

    /// The session ended and was not reconnected.
    Disconnected,

    /// Invalid configuration.
    Config(String),

    /// A failure inside a transport's own machinery.
    Transport(String),

    /// A value supplied at run time failed validation.
    Invalid(&'static str),

    /// The receive buffer the caller lent is smaller than the picture that arrived.
    ///
    /// Raised by a transport that decodes into memory the caller owns, such as
    /// [`MediaSource::recv_video_into`](crate::MediaSource::recv_video_into). A
    /// transport that reports this has written nothing into the buffer: it refuses
    /// the picture rather than cropping it to fit.
    BufferTooSmall {
        /// Bytes the picture needs when its rows are packed tightly.
        needed: usize,

        /// Bytes the caller lent.
        available: usize,
    },

    /// An operating system error.
    #[cfg(feature = "std")]
    Io(std::io::Error),
}

impl ConduitError {
    /// Builds a [`ConduitError::Config`] from anything printable.
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config(message.into())
    }
}

impl fmt::Display for ConduitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendUnavailable(name) => {
                write!(f, "transport not available in this build: {name}")
            }
            Self::Unsupported(what) => write!(f, "not supported by this transport: {what}"),
            Self::NotFound => f.write_str("source not found"),
            Self::Backpressure => f.write_str("send queue is full"),
            Self::Disconnected => f.write_str("disconnected"),
            Self::Config(message) => write!(f, "invalid configuration: {message}"),
            Self::Transport(message) => write!(f, "transport failure: {message}"),
            Self::Invalid(what) => write!(f, "invalid value: {what}"),
            Self::BufferTooSmall { needed, available } => write!(
                f,
                "receive buffer is too small: {available} bytes lent, {needed} needed"
            ),
            #[cfg(feature = "std")]
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for ConduitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(feature = "std")]
impl From<std::io::Error> for ConduitError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
