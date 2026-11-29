//! Passing media through without touching it.
//!
//! A relay or a gateway does not need to understand the pictures or the sound it
//! carries. When the source sent them compressed, this forwards the access units
//! unchanged: nothing is decoded and nothing is re-encoded, so the quality and the
//! caller's choice of codec survive a hop.

use std::time::{Duration, Instant};

use avconduit_core::{AudioFrame, ConduitError, EncodedAudio, EncodedFrame, Event, VideoFrame};

use crate::receiver::Receiver;
use crate::sender::Sender;

/// What one [`forward_one`] call passed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forwarded {
    /// A decoded picture, re-encoded by the destination's transport.
    Picture,
    /// A compressed access unit, passed on as it arrived.
    Encoded,
    /// A block of audio.
    Audio,
    /// A compressed audio access unit, passed on as it arrived.
    EncodedAudio,
}

/// One frame waiting to be forwarded.
enum Pending {
    Picture(VideoFrame),
    Encoded(EncodedFrame),
    Audio(AudioFrame),
    EncodedAudio(EncodedAudio),
}

impl Pending {
    fn kind(&self) -> Forwarded {
        match self {
            Self::Picture(_) => Forwarded::Picture,
            Self::Encoded(_) => Forwarded::Encoded,
            Self::Audio(_) => Forwarded::Audio,
            Self::EncodedAudio(_) => Forwarded::EncodedAudio,
        }
    }

    /// Offers the frame to the destination. Cloning is an `Arc` bump: the samples are
    /// shared, never copied.
    fn push(&self, to: &Sender) -> Result<(), ConduitError> {
        match self {
            Self::Picture(frame) => to.send_video(frame.clone()),
            Self::Encoded(frame) => to.send_encoded(frame.clone()),
            Self::Audio(frame) => to.send_audio(frame.clone()),
            Self::EncodedAudio(frame) => to.send_encoded_audio(frame.clone()),
        }
    }
}

/// Forwards the next piece of media from `from` to `to`.
///
/// Waits up to `timeout` for something to arrive, and then for the destination to
/// accept it. Events that are not media (a state change, a metadata document) are
/// passed over, so one call is one frame rather than one event.
///
/// Returns `Ok(None)` when nothing arrived in time.
///
/// # Errors
///
/// Returns the destination's error for anything other than backpressure.
pub fn forward_one(
    from: &Receiver,
    to: &Sender,
    timeout: Duration,
) -> Result<Option<Forwarded>, ConduitError> {
    let deadline = Instant::now() + timeout;

    let pending = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());

        if remaining.is_zero() {
            return Ok(None);
        }

        match from.recv(remaining.min(Duration::from_millis(100))) {
            Some(Event::Video(frame)) => break Pending::Picture(frame),
            Some(Event::Encoded(frame)) => break Pending::Encoded(frame),
            Some(Event::Audio(frame)) => break Pending::Audio(frame),
            Some(Event::EncodedAudio(frame)) => break Pending::EncodedAudio(frame),
            Some(_) | None => {}
        }
    };

    loop {
        match pending.push(to) {
            Ok(()) => return Ok(Some(pending.kind())),
            Err(ConduitError::Backpressure) => {
                if Instant::now() >= deadline {
                    // The frame is dropped here rather than queued forever; the caller
                    // is told that nothing went out so it can decide.
                    return Ok(None);
                }

                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
}
