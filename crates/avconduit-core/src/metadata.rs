//! Metadata carried alongside the media.

use alloc::string::String;
use alloc::sync::Arc;

/// Text metadata associated with a source.
///
/// The body is opaque to every layer above the transport: it is produced and
/// consumed as text, and the transport decides its exact shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    /// The metadata body.
    pub text: Arc<str>,
}

impl Metadata {
    /// Wraps a body of text.
    pub fn new(text: impl Into<Arc<str>>) -> Self {
        Self { text: text.into() }
    }

    /// Whether the body is empty.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl From<String> for Metadata {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl From<&str> for Metadata {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}
