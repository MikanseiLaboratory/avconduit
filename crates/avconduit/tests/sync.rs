//! The synchroniser pairs audio with pictures, bounds its buffers and accounts for
//! everything that arrived.
//!
//! A stream that never sends a picture must not leave its audio waiting, so the
//! synchroniser also releases a block on its own once it has waited its latency with
//! no picture in sight.
//!
//! The source here is a loopback one: a [`MediaSource`] that hands the scripted
//! events straight to a [`Receiver`], so the pairing rules are checked without a
//! socket, a decoder or a clock in the way.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use avconduit::{
    AudioFrame, Codec, ConduitError, EncodedFrame, Event, Metadata, PixelFormat, Receiver,
    SampleFormat, SourceId, State, Statistics, SyncedFrame, SyncedReceiver, Transport, VideoFrame,
};
use avconduit_core::MediaSource;

/// A source that hands back the scripted events in order, then waits like a quiet
/// wire.
struct LoopbackSource {
    /// The events still to be read.
    events: Mutex<VecDeque<Event>>,
}

impl LoopbackSource {
    /// Builds a source around a script.
    fn new(events: Vec<Event>) -> Self {
        Self {
            events: Mutex::new(events.into()),
        }
    }

    /// Adds one event after the script, for a test that feeds the buffer in turns.
    fn push(&self, event: Event) {
        self.events.lock().expect("events").push_back(event);
    }
}

impl MediaSource for LoopbackSource {
    fn recv(&self, timeout: Duration) -> Option<Event> {
        let event = self.events.lock().expect("events").pop_front();

        // A transport blocks for its timeout when there is nothing to report; the
        // source does the same, so a caller's timeout is honoured without a spin.
        if event.is_none() && !timeout.is_zero() {
            std::thread::sleep(timeout);
        }

        event
    }

    fn set_tally(&self, _on: bool) -> Result<(), ConduitError> {
        Ok(())
    }

    fn statistics(&self) -> Statistics {
        Statistics::default()
    }
}

/// A receiver reading from a loopback source.
fn receiver(source: &Arc<LoopbackSource>) -> Receiver {
    Receiver::from_parts(
        Arc::clone(source) as Arc<dyn MediaSource>,
        SourceId::address(Transport::Relay, "loopback"),
    )
}

/// A moment `seconds` from now on the wire clock; negative is in the past.
fn moment(seconds: i64) -> Duration {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock after 1970");
    let shift = Duration::from_secs(seconds.unsigned_abs());

    if seconds < 0 {
        now.checked_sub(shift).expect("a moment after 1970")
    } else {
        now + shift
    }
}

/// A 2-pixel-high RGBA picture whose first byte carries `index`.
fn picture(index: u8, width: u32, pts: Option<Duration>) -> VideoFrame {
    let mut data = vec![0u8; width as usize * 2 * 4];
    data[0] = index;

    let frame = VideoFrame::new(PixelFormat::Rgba8, width, 2, data.into()).expect("a picture");

    match pts {
        Some(pts) => frame.with_pts(pts),
        None => frame,
    }
}

/// An audio block of `samples` frames, two float channels, stamped at `pts`.
fn audio(samples: usize, pts: Option<Duration>) -> AudioFrame {
    let frame = AudioFrame::new(
        48_000,
        2,
        SampleFormat::F32,
        vec![0u8; samples * 2 * 4].into(),
    )
    .expect("an audio block");

    match pts {
        Some(pts) => frame.with_pts(pts),
        None => frame,
    }
}

/// Collects `count` pictures, ignoring state and metadata, before the deadline.
fn collect_pictures(synced: &SyncedReceiver, count: usize) -> Vec<(VideoFrame, Vec<AudioFrame>)> {
    let mut pairs = Vec::with_capacity(count);
    let deadline = Instant::now() + Duration::from_secs(10);

    while pairs.len() < count {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "only {} of {count} pictures came out",
            pairs.len()
        );

        match synced.recv(remaining.min(Duration::from_millis(50))) {
            Some(SyncedFrame::Picture { picture, audio }) => pairs.push((picture, audio)),
            Some(_) => {}
            None => {}
        }
    }

    pairs
}

#[test]
fn every_picture_comes_out_with_its_audio_and_nothing_vanishes() {
    let start = moment(-5);
    let count = 24u8;
    let spacing = Duration::from_millis(33);
    let mut events = Vec::new();
    let mut expected = Vec::new();
    let mut sent_audio = 0u64;

    for index in 0..count {
        let pts = start + spacing * u32::from(index);
        // A mix of picture and audio sizes, so the buffer is not only ever offered
        // one shape of block.
        let width = 2 + u32::from(index % 4) * 2;

        events.push(Event::Video(picture(index, width, Some(pts))));

        let blocks = u64::from(index % 3) + 1;
        let mut expected_blocks = blocks;

        for step in 0..blocks {
            let block_pts = pts + Duration::from_millis(5 + step * 3);
            let samples = 16 + ((usize::from(index) + step as usize) % 5) * 16;

            events.push(Event::Audio(audio(samples, Some(block_pts))));
            sent_audio += 1;
        }

        // The last picture takes the blocks that follow it: nothing else can.
        if index + 1 == count {
            for step in 0..2u64 {
                events.push(Event::Audio(audio(
                    32 + step as usize * 16,
                    Some(pts + Duration::from_millis(20 + step * 2)),
                )));
                sent_audio += 1;
                expected_blocks += 1;
            }
        }

        expected.push(expected_blocks);
    }

    let source = Arc::new(LoopbackSource::new(events));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));
    let pairs = collect_pictures(&synced, usize::from(count));

    for (index, (picture, blocks)) in pairs.iter().enumerate() {
        assert_eq!(picture.data()[0], index as u8, "pictures came out of order");
        assert_eq!(
            blocks.len() as u64,
            expected[index],
            "picture {index} was paired with the wrong number of blocks"
        );

        let picture_pts = picture.pts().expect("a stamped picture");
        let next = pairs
            .get(index + 1)
            .map(|(next, _)| next.pts().expect("stamped"));

        for block in blocks {
            let block_pts = block.pts().expect("a stamped block");

            assert!(
                block_pts >= picture_pts,
                "block {block_pts:?} is older than picture {picture_pts:?}"
            );

            if let Some(next) = next {
                assert!(
                    block_pts < next,
                    "block {block_pts:?} belongs to the next picture at {next:?}"
                );
            }
        }
    }

    let statistics = synced.statistics();

    assert_eq!(statistics.video.frames, u64::from(count));
    assert_eq!(statistics.video.dropped, 0);
    assert_eq!(
        statistics.audio.frames + statistics.audio.dropped,
        sent_audio,
        "every block sent must be delivered or counted as dropped"
    );
    assert_eq!(statistics.audio.dropped, 0);
}

#[test]
fn audio_before_the_first_picture_joins_it_instead_of_being_lost() {
    let start = moment(-5);
    let early = start + Duration::from_millis(10);
    let first = start + Duration::from_millis(20);
    let second = start + Duration::from_millis(60);

    let source = Arc::new(LoopbackSource::new(vec![
        Event::Audio(audio(48, Some(early))),
        Event::Video(picture(1, 4, Some(first))),
        Event::Video(picture(2, 4, Some(second))),
    ]));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));
    let pairs = collect_pictures(&synced, 2);

    assert_eq!(
        pairs[0].1.len(),
        1,
        "the block that arrived before the first picture was lost"
    );
    assert_eq!(pairs[0].1[0].pts(), Some(early));
    assert!(pairs[1].1.is_empty());
    assert_eq!(synced.statistics().audio.dropped, 0);
}

#[test]
fn a_stalled_consumer_drops_the_oldest_and_counts_it() {
    // The holding time is longer than the whole burst, so nothing ages out while
    // the consumer is not reading; the caps alone decide what is dropped.
    let latency = Duration::from_secs(10);
    let start = moment(3_600);
    let sent_pictures = SyncedReceiver::MAX_PICTURES + 8;
    let sent_blocks = SyncedReceiver::MAX_AUDIO_BLOCKS + 5;
    let mut events = Vec::new();

    for index in 0..sent_pictures {
        events.push(Event::Video(picture(
            index as u8,
            2,
            Some(start + Duration::from_millis(index as u64)),
        )));
    }

    for index in 0..sent_blocks {
        events.push(Event::Audio(audio(
            16,
            Some(start + Duration::from_millis(index as u64)),
        )));
    }

    let source = Arc::new(LoopbackSource::new(events));
    let synced = SyncedReceiver::new(receiver(&source), latency);

    // Reading once moves the whole burst into the buffer without releasing any of
    // it: every timestamp is an hour ahead of the local clock.
    assert!(synced.recv(Duration::from_millis(20)).is_none());

    let statistics = synced.statistics();

    assert_eq!(statistics.video.frames, 0);
    assert_eq!(statistics.video.dropped, 8);
    assert_eq!(statistics.audio.frames, 0);
    assert_eq!(
        statistics.audio.dropped,
        (sent_blocks - SyncedReceiver::MAX_AUDIO_BLOCKS) as u64,
        "the audio cap must drop the oldest blocks and count them"
    );

    // Push the clock past the holding time so the buffer releases. The last picture
    // takes every block that is left.
    source.push(Event::Audio(audio(
        16,
        Some(start + Duration::from_secs(20)),
    )));
    let pairs = collect_pictures(&synced, SyncedReceiver::MAX_PICTURES);

    assert_eq!(
        pairs[0].0.data()[0],
        8,
        "the oldest picture should have been dropped first"
    );
    assert_eq!(
        pairs[pairs.len() - 1].0.data()[0],
        (sent_pictures - 1) as u8
    );
    assert!(!pairs[pairs.len() - 1].1.is_empty());

    let statistics = synced.statistics();
    let sent_blocks = sent_blocks as u64 + 1;

    assert_eq!(statistics.video.frames, SyncedReceiver::MAX_PICTURES as u64);
    assert_eq!(statistics.video.dropped, 8);
    assert_eq!(
        statistics.audio.frames + statistics.audio.dropped,
        sent_blocks,
        "every block sent must be delivered or counted as dropped"
    );
    assert_eq!(
        statistics.audio.dropped,
        sent_blocks - SyncedReceiver::MAX_AUDIO_BLOCKS as u64
    );
}

#[test]
fn pictures_come_out_even_with_no_audio_at_all() {
    let start = moment(-5);
    let count = 6u8;
    let mut events = Vec::new();

    for index in 0..count {
        events.push(Event::Video(picture(
            index,
            4,
            Some(start + Duration::from_millis(33 * u64::from(index))),
        )));
    }

    let source = Arc::new(LoopbackSource::new(events));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));
    let pairs = collect_pictures(&synced, usize::from(count));

    for (index, (picture, audio)) in pairs.iter().enumerate() {
        assert_eq!(picture.data()[0], index as u8);
        assert!(audio.is_empty(), "there was never any audio to pair");
    }

    let statistics = synced.statistics();

    assert_eq!(statistics.video.frames, u64::from(count));
    assert_eq!(statistics.audio.frames, 0);
}

#[test]
fn compressed_pictures_and_metadata_pass_through_unpaired() {
    let start = moment(-5);
    let source = Arc::new(LoopbackSource::new(vec![
        Event::Encoded(EncodedFrame::new(Codec::H264, true, 8, 4, vec![0u8; 8])),
        Event::Metadata(Metadata::new("<note/>")),
        Event::Video(picture(1, 4, Some(start))),
        Event::State(State::Connected),
    ]));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut frames = Vec::new();

    while frames.len() < 4 {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "only {} of 4 frames came out",
            frames.len()
        );

        if let Some(frame) = synced.recv(remaining.min(Duration::from_millis(50))) {
            frames.push(frame);
        }
    }

    assert!(frames.iter().any(|frame| {
        frame
            .encoded()
            .is_some_and(|frame| frame.codec == Codec::H264)
    }));
    assert!(
        frames
            .iter()
            .any(|frame| frame.metadata().is_some_and(|doc| !doc.is_empty()))
    );
    assert!(
        frames
            .iter()
            .any(|frame| frame.state() == Some(State::Connected))
    );
    assert_eq!(
        frames
            .iter()
            .filter(|frame| frame.picture().is_some())
            .count(),
        1
    );
    assert!(frames.iter().all(|frame| frame.audio().is_empty()));
}

/// Collects `count` blocks released on their own before the deadline, refusing any
/// other kind of frame.
fn collect_audio_only(synced: &SyncedReceiver, count: usize) -> Vec<AudioFrame> {
    let mut blocks = Vec::with_capacity(count);
    let deadline = Instant::now() + Duration::from_secs(10);

    while blocks.len() < count {
        let remaining = deadline.saturating_duration_since(Instant::now());

        assert!(
            !remaining.is_zero(),
            "only {} of {count} blocks came out on their own",
            blocks.len()
        );

        let Some(frame) = synced.recv(remaining.min(Duration::from_millis(50))) else {
            continue;
        };

        assert!(
            frame.picture().is_none(),
            "no picture was sent, so none may come out"
        );

        let released = frame
            .audio_only()
            .expect("a block with no picture belongs in an audio-only frame");

        assert_eq!(
            frame.audio().len(),
            released.len(),
            "the general accessor must expose the same blocks"
        );

        blocks.extend(released.iter().cloned());
    }

    blocks
}

#[test]
fn an_audio_only_stream_delivers_every_block_and_drops_none() {
    let start = moment(-5);
    let sent = 24u64;
    let mut events = Vec::new();
    let mut expected = Vec::new();

    for index in 0..sent {
        let pts = start + Duration::from_millis(index * 10);
        // A mix of block sizes, so the buffer is not only ever offered one shape.
        let samples = 16 + (index as usize % 4) * 16;

        events.push(Event::Audio(audio(samples, Some(pts))));
        expected.push(pts);
    }

    let source = Arc::new(LoopbackSource::new(events));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));
    let released = collect_audio_only(&synced, expected.len());

    let released: Vec<_> = released
        .iter()
        .map(|block| block.pts().expect("a stamped block"))
        .collect();

    assert_eq!(
        released, expected,
        "the blocks came out changed or out of order"
    );

    let statistics = synced.statistics();

    assert_eq!(statistics.video.frames, 0);
    assert_eq!(statistics.audio.frames, sent);
    assert_eq!(statistics.audio.dropped, 0);
    assert_eq!(
        statistics.audio.frames + statistics.audio.dropped,
        sent,
        "every block sent must be delivered or counted as dropped"
    );
}

#[test]
fn audio_before_the_first_picture_goes_out_alone_and_the_later_blocks_pair() {
    let start = moment(-5);
    let early = [
        start,
        start + Duration::from_millis(10),
        start + Duration::from_millis(20),
    ];
    let first = start + Duration::from_millis(40);
    let second = start + Duration::from_millis(80);
    let after_first = start + Duration::from_millis(50);
    let after_second = start + Duration::from_millis(90);

    let source = Arc::new(LoopbackSource::new(
        early
            .iter()
            .map(|pts| Event::Audio(audio(24, Some(*pts))))
            .collect(),
    ));
    let synced = SyncedReceiver::new(receiver(&source), Duration::from_millis(100));

    // No picture has been sent and every block is already older than the latency, so
    // they take the way out instead of waiting for a picture that may never come.
    let released: Vec<_> = collect_audio_only(&synced, early.len())
        .iter()
        .map(|block| block.pts().expect("a stamped block"))
        .collect();

    assert_eq!(released, early);

    // Pictures arrive now, and the old pairing rule takes over: a block belongs to the
    // latest picture at or before it, and the last picture takes what follows it.
    source.push(Event::Video(picture(1, 4, Some(first))));
    source.push(Event::Audio(audio(32, Some(after_first))));
    source.push(Event::Video(picture(2, 4, Some(second))));
    source.push(Event::Audio(audio(32, Some(after_second))));

    let pairs = collect_pictures(&synced, 2);

    assert_eq!(
        pairs[0].1.len(),
        1,
        "the block after the first picture must pair with it"
    );
    assert_eq!(pairs[0].1[0].pts(), Some(after_first));
    assert_eq!(
        pairs[1].1.len(),
        1,
        "the last picture takes the block after it"
    );
    assert_eq!(pairs[1].1[0].pts(), Some(after_second));

    let statistics = synced.statistics();
    let sent = early.len() as u64 + 2;

    assert_eq!(statistics.video.frames, 2);
    assert_eq!(statistics.audio.frames, sent);
    assert_eq!(statistics.audio.dropped, 0);
    assert_eq!(
        statistics.audio.frames + statistics.audio.dropped,
        sent,
        "every block sent must be delivered or counted as dropped"
    );
}

#[test]
fn audio_waits_its_latency_when_no_picture_has_come() {
    // The media clock is an hour ahead of the local one, as in the stalled-consumer
    // test, so only the clock rule decides what is due and a slow machine cannot age
    // the blocks out by itself.
    let latency = Duration::from_secs(10);
    let start = moment(3_600);
    let source = Arc::new(LoopbackSource::new(vec![
        Event::Audio(audio(16, Some(start))),
        Event::Audio(audio(24, Some(start + Duration::from_millis(1)))),
    ]));
    let synced = SyncedReceiver::new(receiver(&source), latency);

    // Both blocks are younger than the latency on the clock: nothing may be released
    // and nothing may be dropped.
    assert!(synced.recv(Duration::from_millis(20)).is_none());

    let statistics = synced.statistics();

    assert_eq!(statistics.video.frames, 0);
    assert_eq!(statistics.audio.frames, 0, "audio must wait its latency");
    assert_eq!(statistics.audio.dropped, 0, "waiting is not dropping");

    // A later block moves the clock past both blocks' latency: they are due together,
    // while the block that moved the clock is the one still waiting.
    source.push(Event::Audio(audio(
        32,
        Some(start + Duration::from_secs(20)),
    )));

    let frame = synced
        .recv(Duration::from_millis(50))
        .expect("the aged blocks are due");
    let released = frame.audio_only().expect("no picture has arrived");

    assert_eq!(released.len(), 2);
    assert_eq!(released[0].pts(), Some(start));
    assert_eq!(released[1].pts(), Some(start + Duration::from_millis(1)));

    let statistics = synced.statistics();

    assert_eq!(statistics.audio.frames, 2);
    assert_eq!(statistics.audio.dropped, 0);
}
