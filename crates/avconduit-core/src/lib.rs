//! Shared types and kernels for the `avconduit` stack.
//!
//! This crate holds what every layer needs: frames, source identifiers,
//! capabilities, configuration, statistics, the transport interfaces that the
//! backend crates implement, and the pixel and audio kernels they share.
//!
//! The public surface of this crate is deliberately transport-agnostic. Which
//! transport a [`SourceId`] belongs to is an implementation detail carried
//! privately inside the identifier.
//!
//! # Runtime
//!
//! The types here are runtime-agnostic: nothing in this crate spawns a thread,
//! touches a socket or waits on a clock. That is what lets the same frames be
//! used from a blocking loop, from a `tokio` task, and — with the `std` feature
//! turned off — from a bare-metal target that only provides an allocator.

#![cfg_attr(not(feature = "std"), no_std)]
#![warn(missing_docs)]

extern crate alloc;

mod backend;
mod color;
mod config;
mod depth;
mod error;
mod event;
mod frame;
mod kinds;
mod kvm;
mod metadata;
mod quality;
mod simd;
mod source;
mod stats;
mod tally;

pub use backend::{
    BackendFactory, BackendSource, MediaSink, MediaSource, Notifier, SourceBrowser, SourceEvent,
    Transport,
};
pub use color::{
    ColorDescription, ColorMatrix, ColorMatrixKind, ColorPrimaries, ColorRange, ColorTransfer,
    PlanarPicture, PlaneView, bgrx8_to_rgba, p216_to_rgba, pa16_to_rgba, planes_to_rgba8,
    rgba_to_yuv422p10, rgbx8_to_rgba, uyva8_to_rgba, uyvy8_to_rgba, yuv422p10_to_rgba,
};
pub use config::{
    DiscoveryConfig, ReceiverConfig, ReconnectPolicy, RelayCarriers, RoutingTarget, SenderConfig,
};
pub use depth::BitDepth;
pub use error::ConduitError;
pub use event::{Event, Frame, State};
pub use frame::{
    AudioCodec, AudioFrame, Codec, EncodedAudio, EncodedFrame, PictureInfo, PixelFormat,
    SampleFormat, VideoFrame,
};
pub use kinds::Kinds;
pub use kvm::{KvmButtons, KvmEvent};
pub use metadata::Metadata;
pub use quality::StreamQuality;
pub use simd::{SimdCaps, simd_capabilities};
pub use source::{Capabilities, PeerInfo, SourceId, SourceInfo};
pub use stats::{Statistics, StreamStats};
pub use tally::TallyState;
