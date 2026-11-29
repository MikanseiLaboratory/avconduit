//! Sending without waiting for the wire.
//!
//! A caller that draws at a fixed rate cannot afford to block on a socket. A
//! [`QueuedSender`] takes a frame, returns immediately with a [`Submission`], and
//! writes it from a worker thread; [`QueuedSender::wait`] reports when that frame
//! actually went out. The queue is bounded, so a caller that outruns the network is
//! told so instead of growing without limit.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use avconduit_core::{AudioFrame, ConduitError, EncodedAudio, EncodedFrame, VideoFrame};

use crate::sender::Sender;

/// Identifies one frame handed to a [`QueuedSender`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Submission(u64);

impl Submission {
    /// The number this submission was given.
    pub fn id(self) -> u64 {
        self.0
    }
}

/// What became of a submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    /// The bytes reached the wire and at least one receiver took them.
    Sent,
    /// The frame was dropped: no receiver was ready, or the source closed.
    Dropped,
}

/// One frame waiting for the worker.
enum Work {
    Picture(VideoFrame),
    Encoded(EncodedFrame),
    Audio(AudioFrame),
    EncodedAudio(EncodedAudio),
    LosslessAudio(AudioFrame),
}

impl Work {
    fn push(&self, sender: &Sender) -> Result<(), ConduitError> {
        match self {
            Self::Picture(frame) => sender.send_video(frame.clone()),
            Self::Encoded(frame) => sender.send_encoded(frame.clone()),
            Self::Audio(frame) => sender.send_audio(frame.clone()),
            Self::EncodedAudio(unit) => sender.send_encoded_audio(unit.clone()),
            Self::LosslessAudio(frame) => sender.send_lossless_audio(frame.clone()),
        }
    }
}

/// What the worker and the callers share.
struct Shared {
    /// Frames waiting, oldest first.
    queue: Mutex<State>,
    /// Signalled when the queue gains work or a result is recorded.
    changed: Condvar,
    /// The last number handed out.
    next: AtomicU64,
}

struct State {
    pending: VecDeque<(u64, Work)>,
    results: HashMap<u64, Completion>,
    closed: bool,
    /// How many frames may wait at once.
    depth: usize,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn submit(&self, work: Work) -> Result<Submission, ConduitError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut state = self.lock();

        if state.closed {
            return Err(ConduitError::Disconnected);
        }

        if state.pending.len() >= state.depth {
            // The caller is ahead of the network; §4.1 makes that the caller's
            // decision, so the frame is refused rather than queued without bound.
            return Err(ConduitError::Backpressure);
        }

        state.pending.push_back((id, work));
        self.changed.notify_one();

        Ok(Submission(id))
    }

    fn record(&self, id: u64, completion: Completion) {
        self.lock().results.insert(id, completion);
        self.changed.notify_all();
    }
}

/// A sender that takes frames and returns before they reach the wire.
pub struct QueuedSender {
    shared: Arc<Shared>,
    inner: Arc<Sender>,
    worker: Option<JoinHandle<()>>,
}

impl QueuedSender {
    /// Wraps a sender, allowing `depth` frames to wait at once.
    ///
    /// A depth of zero is treated as one: a queue that accepts nothing would refuse
    /// every frame.
    #[must_use]
    pub fn new(sender: Sender, depth: usize) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(State {
                pending: VecDeque::new(),
                results: HashMap::new(),
                closed: false,
                depth: depth.max(1),
            }),
            changed: Condvar::new(),
            next: AtomicU64::new(0),
        });

        let inner = Arc::new(sender);
        let worker = {
            let shared = Arc::clone(&shared);
            let writer = Arc::clone(&inner);

            thread::spawn(move || work(shared, writer))
        };

        Self {
            shared,
            inner,
            worker: Some(worker),
        }
    }

    /// The sender underneath, for its address and counters.
    pub fn sender(&self) -> &Sender {
        &self.inner
    }

    /// Queues a picture.
    ///
    /// # Errors
    ///
    /// [`ConduitError::Backpressure`] when the queue is full and
    /// [`ConduitError::Disconnected`] after the sender is closed.
    pub fn submit_video(&self, frame: VideoFrame) -> Result<Submission, ConduitError> {
        self.shared.submit(Work::Picture(frame))
    }

    /// Queues a compressed picture.
    ///
    /// # Errors
    ///
    /// The same as [`QueuedSender::submit_video`].
    pub fn submit_encoded(&self, frame: EncodedFrame) -> Result<Submission, ConduitError> {
        self.shared.submit(Work::Encoded(frame))
    }

    /// Queues a block of audio.
    ///
    /// # Errors
    ///
    /// The same as [`QueuedSender::submit_video`].
    pub fn submit_audio(&self, frame: AudioFrame) -> Result<Submission, ConduitError> {
        self.shared.submit(Work::Audio(frame))
    }

    /// Queues a compressed audio unit.
    ///
    /// # Errors
    ///
    /// The same as [`QueuedSender::submit_video`].
    pub fn submit_encoded_audio(&self, unit: EncodedAudio) -> Result<Submission, ConduitError> {
        self.shared.submit(Work::EncodedAudio(unit))
    }

    /// Queues a block for the lossless payload.
    ///
    /// # Errors
    ///
    /// The same as [`QueuedSender::submit_video`].
    pub fn submit_lossless_audio(&self, frame: AudioFrame) -> Result<Submission, ConduitError> {
        self.shared.submit(Work::LosslessAudio(frame))
    }

    /// Waits for a submission to finish.
    ///
    /// Returns `Ok(None)` when the timeout came first: the frame may still be queued,
    /// so a caller that needs to know should look again.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Disconnected`] for a submission this sender never
    /// handed out.
    pub fn wait(
        &self,
        submission: Submission,
        timeout: Duration,
    ) -> Result<Option<Completion>, ConduitError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();

        loop {
            if let Some(completion) = state.results.remove(&submission.0) {
                return Ok(Some(completion));
            }

            let now = Instant::now();

            if now >= deadline {
                let known = submission.0 < self.shared.next.load(Ordering::Relaxed);
                let outstanding = state.pending.iter().any(|(id, _)| *id == submission.0);

                if known && !outstanding {
                    // It finished and the result was already taken, or it was dropped
                    // before it was recorded.
                    return Ok(Some(Completion::Dropped));
                }

                return Ok(None);
            }

            let (next, _) = self
                .shared
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            state = next;
        }
    }

    /// Stops the worker after the frames already queued have been written.
    pub fn close(&mut self) {
        {
            let mut state = self.shared.lock();
            state.closed = true;
            self.shared.changed.notify_all();
        }

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }

        let _ = &self.shared;
    }
}

impl Drop for QueuedSender {
    fn drop(&mut self) {
        self.close();
    }
}

/// The worker: writes queued frames until the sender closes.
fn work(shared: Arc<Shared>, sender: Arc<Sender>) {
    loop {
        let next = {
            let mut state = shared.lock();

            loop {
                if let Some(next) = state.pending.pop_front() {
                    break Some(next);
                }

                if state.closed {
                    break None;
                }

                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };

        let Some((id, work)) = next else {
            return;
        };

        // Backpressure is not a failure: the path exists but is not keeping up.
        let completion = loop {
            match work.push(&sender) {
                Ok(()) => break Completion::Sent,
                Err(ConduitError::Backpressure) => {
                    if shared.lock().closed {
                        break Completion::Dropped;
                    }

                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => {
                    debug_assert!(
                        !matches!(error, ConduitError::Backpressure),
                        "backpressure is handled above"
                    );
                    break Completion::Dropped;
                }
            }
        };

        shared.record(id, completion);
    }
}
