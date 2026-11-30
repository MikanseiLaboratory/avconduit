//! The events a receiver can report.

use crate::frame::{AudioFrame, EncodedAudio, EncodedFrame, VideoFrame};
use crate::kvm::KvmEvent;
use crate::metadata::Metadata;

/// A frame in either decoded or compressed form.
#[derive(Clone, Debug)]
pub enum Frame {
    /// A decoded picture.
    Image(VideoFrame),
    /// A compressed access unit, passed through without decoding.
    Encoded(EncodedFrame),
}

/// The connection state of a receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// No session has been opened yet.
    Idle,
    /// A session is being established.
    Connecting,
    /// The session is established and media may arrive.
    Connected,
    /// The session was lost and is being retried.
    Reconnecting {
        /// How many attempts have been made so far.
        attempt: u32,
    },
    /// The session is gone.
    Disconnected,
}

/// Something that happened on a receiver.
#[derive(Clone, Debug)]
pub enum Event {
    /// A decoded picture.
    Video(VideoFrame),
    /// A compressed access unit.
    Encoded(EncodedFrame),
    /// A block of audio.
    Audio(AudioFrame),
    /// A compressed audio access unit, passed through without decoding.
    EncodedAudio(EncodedAudio),
    /// Metadata such as tally or titles.
    Metadata(Metadata),
    /// A keyboard or pointer event from a receiver driving this source
    /// (`docs/protocol/kvm.md` §6).
    Kvm(KvmEvent),
    /// A change of connection state.
    State(State),
}

impl Event {
    /// The picture inside, if this event is a decoded frame.
    pub fn as_video(&self) -> Option<&VideoFrame> {
        match self {
            Self::Video(frame) => Some(frame),
            _ => None,
        }
    }

    /// The audio inside, if this event is an audio frame.
    pub fn as_audio(&self) -> Option<&AudioFrame> {
        match self {
            Self::Audio(frame) => Some(frame),
            _ => None,
        }
    }

    /// The compressed audio inside, if this event is an encoded audio unit.
    pub fn as_encoded_audio(&self) -> Option<&EncodedAudio> {
        match self {
            Self::EncodedAudio(unit) => Some(unit),
            _ => None,
        }
    }

    /// The remote-input event inside, if this event is one.
    pub fn as_kvm(&self) -> Option<&KvmEvent> {
        match self {
            Self::Kvm(event) => Some(event),
            _ => None,
        }
    }

    /// The state change inside, if this event is one.
    pub fn as_state(&self) -> Option<State> {
        match self {
            Self::State(state) => Some(*state),
            _ => None,
        }
    }
}
