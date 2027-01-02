//! A unified library for IP media transports.
//!
//! One [`Discovery`] lists every source visible on the network, one [`Sender`]
//! publishes a named source, and one [`Receiver`] reads from anything the
//! discovery found. Which transport a source uses is a property of the source,
//! not something the caller has to track.
//!
//! ```
//! use avconduit::{Discovery, DiscoveryConfig, Receiver, ReceiverConfig};
//! use std::time::Duration;
//!
//! # fn run() -> Result<(), avconduit::ConduitError> {
//! let discovery = Discovery::new(DiscoveryConfig::default())?;
//! discovery.refresh()?;
//!
//! for source in discovery.sources() {
//!     println!("{} ({})", source.name, source.kinds);
//! }
//!
//! if let Some(source) = discovery.sources().into_iter().find(|s| s.has_video()) {
//!     let receiver = Receiver::open(source.id, ReceiverConfig::default())?;
//!
//!     if let Some(frame) = receiver.recv_video(Duration::from_millis(500)) {
//!         println!("{}x{} {}", frame.width(), frame.height(), frame.format());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Threading
//!
//! Every transport runs its own threads. Nothing in this crate blocks the
//! caller's loop, panics on bad network input, or prints: errors come back as
//! values and state changes arrive as [`Event::State`].

#![warn(missing_docs)]

mod discovery;
mod forward;
mod queued;
mod receiver;
mod registry;
mod sender;
mod sync;

#[cfg(feature = "async")]
mod asynchronous;

#[cfg(feature = "async")]
pub use asynchronous::{AsyncDiscovery, AsyncReceiver, AsyncSender};

pub use avconduit_core::{
    AudioCodec, AudioFrame, BitDepth, Capabilities, Codec, ColorDescription, ColorMatrix,
    ColorMatrixKind, ColorPrimaries, ColorRange, ColorTransfer, ConduitError, DiscoveryConfig,
    EncodedAudio, EncodedFrame, Event, Frame, Kinds, KvmButtons, KvmEvent, Metadata, PeerInfo,
    PictureInfo, PixelFormat, ReceiverConfig, ReconnectPolicy, RelayCarriers, RoutingTarget,
    SampleFormat, SenderConfig, SimdCaps, SourceId, SourceInfo, State, Statistics, StreamQuality,
    StreamStats, TallyState, Transport, VideoFrame, simd_capabilities,
};
pub use discovery::{Discovery, DiscoveryEvent};

#[cfg(feature = "relay")]
pub use avconduit_relay::discovery::{
    Advertisement, Device, DeviceInfo, DeviceKind, Monitor, MonitorEvent, Registration, Server,
    SourceEntry,
};

#[cfg(feature = "relay")]
pub use discovery::server_sources;

pub use forward::{Forwarded, forward_one};
pub use queued::{Completion, QueuedSender, Submission};
pub use receiver::Receiver;
pub use sender::Sender;
pub use sync::{SyncedFrame, SyncedReceiver};

/// The transports compiled into this build.
pub fn available_transports() -> Vec<Transport> {
    registry::available()
}
