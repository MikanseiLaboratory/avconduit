//! Counters reported by a sender or receiver.

use core::time::Duration;

/// Per-stream counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Frames or blocks delivered or accepted.
    pub frames: u64,
    /// Payload bytes carried.
    pub bytes: u64,
    /// Frames or blocks dropped because the consumer was late.
    pub dropped: u64,
    /// Measured or signalled payload bitrate.
    pub bitrate_bps: Option<u64>,
    /// End-to-end delay added by the transport, when it can be measured.
    pub latency: Option<Duration>,
}

impl StreamStats {
    /// Average payload bytes per frame so far.
    pub fn mean_frame_bytes(&self) -> Option<u64> {
        self.bytes.checked_div(self.frames)
    }
}

/// Everything a sender or receiver can report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    /// Video counters.
    pub video: StreamStats,
    /// Audio counters.
    pub audio: StreamStats,
    /// How many times the session was re-established.
    pub reconnects: u64,
}

impl Statistics {
    /// Totals across both media.
    pub fn total_frames(&self) -> u64 {
        self.video.frames + self.audio.frames
    }

    /// Totals across both media, including drops.
    pub fn total_dropped(&self) -> u64 {
        self.video.dropped + self.audio.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_both_media() {
        let stats = Statistics {
            video: StreamStats {
                frames: 10,
                dropped: 1,
                ..StreamStats::default()
            },
            audio: StreamStats {
                frames: 20,
                dropped: 2,
                ..StreamStats::default()
            },
            reconnects: 3,
        };

        assert_eq!(stats.total_frames(), 30);
        assert_eq!(stats.total_dropped(), 3);
    }
}
