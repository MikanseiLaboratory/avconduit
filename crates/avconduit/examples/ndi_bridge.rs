//! Walks the whole path a screen-capture consumer needs, in one program.
//!
//! Discovery, receiving video and audio, a quality change on a session that stays
//! open, tally, and a short synthetic send loop — the calls another project makes
//! when it replaces its own capture SDK bindings with this library. It prints what
//! each step reports, so a run is a demonstration rather than a test.
//!
//! Run it with:
//!
//! ```text
//! cargo run -p avconduit --example ndi_bridge
//! cargo run -p avconduit --example ndi_bridge -- --quality reduced
//! cargo run -p avconduit --example ndi_bridge -- --quality full --source "STUDIO"
//! ```
//!
//! Without `--source` the first discovered source that carries video is opened.
//! Without `--quality` the receive half still reads and reports the stream, but asks
//! for no change. With `--quality` the example asks the already-open session for the
//! reduced stream and then, when the target is `full`, for the full one again, so
//! the picture size changes in both directions without a reconnect.
//!
//! The send half always runs, even when discovery found nothing: it publishes a
//! synthetic source named "avconduit bridge example" for two seconds so the sender
//! path is exercised on a machine with no peer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avconduit::{
    AudioFrame, ConduitError, Discovery, DiscoveryConfig, Event, Kinds, Metadata, PixelFormat,
    Receiver, ReceiverConfig, SampleFormat, Sender, SenderConfig, SourceInfo, State, StreamQuality,
    VideoFrame,
};

/// How many discovery sweeps to run before choosing a source.
const DISCOVERY_ROUNDS: usize = 5;

/// How long to wait between discovery sweeps.
const DISCOVERY_INTERVAL: Duration = Duration::from_millis(300);

/// How long to wait for the source's opening documents before reading media.
const PEER_WAIT: Duration = Duration::from_secs(3);

/// How long the warm-up receives for before any quality change.
const WARMUP: Duration = Duration::from_secs(2);

/// How long each quality phase receives for.
const PHASE: Duration = Duration::from_secs(2);

/// How long the synthetic send loop runs.
const SEND: Duration = Duration::from_secs(2);

/// The interval between sent pictures, roughly 30 frames per second.
const SEND_INTERVAL: Duration = Duration::from_millis(33);

/// The interval one `recv` waits for before the example checks its clock again.
const WAIT: Duration = Duration::from_millis(100);

/// How long one poll of the example's own receiver waits for a frame.
const POLL: Duration = Duration::from_millis(1);

/// How long to keep draining the example's own receiver after the send loop ends.
const SETTLE: Duration = Duration::from_millis(500);

/// The synthetic picture's width.
const SEND_WIDTH: u32 = 320;

/// The synthetic picture's height.
const SEND_HEIGHT: u32 = 180;

/// The synthetic audio's sample rate in hertz.
const AUDIO_RATE: u32 = 48_000;

/// The synthetic audio's channel count.
const AUDIO_CHANNELS: u16 = 2;

/// Samples per channel in one synthetic audio block, about 33 ms at 48 kHz.
const AUDIO_FRAMES: usize = 1600;

fn main() -> Result<(), ConduitError> {
    let options = Options::parse(std::env::args().skip(1))?;

    if options.help {
        print_usage();

        return Ok(());
    }

    // Hold the discovery for the whole run: it keeps the browse alive, and a source
    // identifier learned from it stays usable while it is.
    let discovery = Discovery::new(DiscoveryConfig::default())?;
    let source = discover(&discovery, &options)?;

    if let Some(source) = &source {
        receive(source, options.quality)?;
    }

    send()?;

    Ok(())
}

/// The command line, parsed by hand so the example needs no crate for it.
#[derive(Default)]
struct Options {
    /// The stream to ask the open session for, when the caller named one.
    quality: Option<StreamQuality>,

    /// A case-insensitive substring of the source name to prefer.
    source: Option<String>,

    /// Whether `--help` was asked for.
    help: bool,
}

impl Options {
    /// Reads the arguments after the program name.
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, ConduitError> {
        let mut options = Self::default();

        while let Some(argument) = args.next() {
            match argument.as_str() {
                "--help" | "-h" => options.help = true,
                "--quality" => {
                    let value = args.next().ok_or_else(|| {
                        ConduitError::config("--quality needs the value full or reduced")
                    })?;

                    options.quality = Some(quality_from_cli(&value)?);
                }
                "--source" => {
                    let value = args
                        .next()
                        .ok_or_else(|| ConduitError::config("--source needs a name"))?;

                    options.source = Some(value);
                }
                other => {
                    return Err(ConduitError::config(format!(
                        "unknown argument {other:?}; run with --help to see the options"
                    )));
                }
            }
        }

        Ok(options)
    }
}

/// Reads the two names a caller may pass to `--quality`.
fn quality_from_cli(value: &str) -> Result<StreamQuality, ConduitError> {
    match value {
        "full" => Ok(StreamQuality::Full),
        "reduced" => Ok(StreamQuality::Reduced),
        other => Err(ConduitError::config(format!(
            "unknown quality {other:?}: use `full` or `reduced`"
        ))),
    }
}

/// The name this example uses for a quality, rather than the wire's own word.
fn quality_label(quality: StreamQuality) -> &'static str {
    match quality {
        StreamQuality::Full => "full",
        StreamQuality::Reduced => "reduced",
    }
}

/// Prints how to run the example.
fn print_usage() {
    println!("Usage: cargo run -p avconduit --example ndi_bridge -- [options]");
    println!();
    println!("  --quality full|reduced  ask the open session for that stream");
    println!("  --source <name>         open the first source whose name contains <name>");
    println!("  --help                  print this text");
    println!();
    println!("With --quality full the example asks for the reduced stream first and then for");
    println!("the full one, so the size changes both ways on one session that never reopens.");
}

/// Lists the visible sources, prints them and chooses one.
fn discover(discovery: &Discovery, options: &Options) -> Result<Option<SourceInfo>, ConduitError> {
    println!("== discovery ==");
    println!("transports: {:?}", discovery.transports());

    for _ in 0..DISCOVERY_ROUNDS {
        discovery.refresh()?;
        std::thread::sleep(DISCOVERY_INTERVAL);
    }

    let sources = discovery.sources();

    if sources.is_empty() {
        println!("no source answered; the receive half is skipped and the send half still runs");

        return Ok(None);
    }

    println!("{} source(s):", sources.len());

    for source in &sources {
        println!(
            "  {:<40} {:<14} {:<10} groups {:?}{}",
            source.name,
            source.kinds.to_string(),
            source.id.transport().label(),
            source.groups,
            if source.is_router() { " [router]" } else { "" }
        );
    }

    let wanted = options.source.as_deref();
    let chosen = match wanted {
        Some(name) => sources
            .iter()
            .find(|source| source.name.to_lowercase().contains(&name.to_lowercase())),
        None => sources.iter().find(|source| source.has_video()),
    };

    let Some(chosen) = chosen else {
        match wanted {
            Some(name) => println!("no source name contains {name:?}"),
            None => println!("no discovered source carries video"),
        }
        println!("the receive half is skipped and the send half still runs");

        return Ok(None);
    };

    println!("chosen: {:?}", chosen.name);

    Ok(Some(chosen.clone()))
}

/// Opens the chosen source and reads it, changing quality on command.
fn receive(source: &SourceInfo, wanted: Option<StreamQuality>) -> Result<(), ConduitError> {
    println!("\n== receive ==");
    println!(
        "opening {:?} over {}",
        source.name,
        source.id.transport().label()
    );

    let receiver = Receiver::open(source.id.clone(), ReceiverConfig::default())?;

    report_peer(&receiver);

    println!("\n-- tally --");

    match receiver.set_tally(true) {
        Ok(()) => println!("the source accepted the tally"),
        Err(error) => println!("the source refused the tally: {error}"),
    }

    println!(
        "\n-- warm-up: {:.0} s of the stream the source chose --",
        WARMUP.as_secs_f64()
    );

    let warm = observe(&receiver, WARMUP);
    warm.report("warm-up");
    let before = warm.last_size();

    match receiver.set_tally(false) {
        Ok(()) => println!("tally cleared"),
        Err(error) => println!("the tally could not be cleared: {error}"),
    }

    let Some(wanted) = wanted else {
        println!("\nthe quality switch is skipped: pass --quality full or --quality reduced");

        return Ok(());
    };

    println!("\n-- quality switch, on the session that is already open --");

    // The reduced stream is asked for first even when full is the target, so that a
    // return to full is visible as a change rather than as "it was full all along".
    if !request_quality(&receiver, StreamQuality::Reduced)? {
        println!("this transport cannot change quality; the send half still runs");

        return Ok(());
    }

    let reduced = observe(&receiver, PHASE);
    reduced.report("after requesting the reduced stream");
    println!(
        "picture size: {} -> {}",
        size_text(before),
        size_text(reduced.last_size())
    );

    if wanted == StreamQuality::Full {
        if !request_quality(&receiver, StreamQuality::Full)? {
            return Ok(());
        }

        let full = observe(&receiver, PHASE);
        full.report("after requesting the full stream");
        println!(
            "picture size: {} -> {}",
            size_text(reduced.last_size()),
            size_text(full.last_size())
        );
    }

    let statistics = receiver.statistics();

    println!(
        "\nrequested quality: {}; a reconnect would ask for it again",
        quality_label(receiver.requested_quality())
    );
    println!(
        "{} pictures and {} audio blocks received, {} reconnects (0 means the receiver was never reopened)",
        statistics.video.frames, statistics.audio.frames, statistics.reconnects
    );

    Ok(())
}

/// Prints what the source has said about itself, waiting briefly for its opening
/// documents so the run shows a name rather than a race.
fn report_peer(receiver: &Receiver) {
    let started = Instant::now();
    let mut peer = receiver.peer_info();

    while peer.as_ref().and_then(|peer| peer.name.as_ref()).is_none()
        && started.elapsed() < PEER_WAIT
    {
        std::thread::sleep(Duration::from_millis(50));
        peer = receiver.peer_info();
    }

    let Some(peer) = peer else {
        println!("peer: no information reported");

        return;
    };

    println!(
        "peer: {}",
        peer.name.as_deref().unwrap_or("(no name reported)")
    );
    println!(
        "  program: {} preview: {}",
        peer.on_program, peer.on_preview
    );
    println!(
        "  remote input endpoint: {}",
        peer.remote_input.as_deref().unwrap_or("none")
    );

    for (name, value) in &peer.capabilities {
        println!("  capability {name}={value}");
    }
}

/// Sends one quality request and reports whether the transport accepted it.
///
/// A transport that cannot change quality is not an error for this example: the
/// run carries on and says so.
fn request_quality(receiver: &Receiver, quality: StreamQuality) -> Result<bool, ConduitError> {
    print!("requesting the {} stream ... ", quality_label(quality));

    match receiver.request_quality(quality) {
        Ok(()) => {
            println!("accepted");

            Ok(true)
        }
        Err(ConduitError::Unsupported(what)) => {
            println!("refused: {what}");

            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// What arrived while [`observe`] waited.
#[derive(Default)]
struct Observed {
    /// Pictures delivered.
    pictures: u64,

    /// Audio blocks delivered.
    blocks: u64,

    /// The size of the first picture in the window.
    first_size: Option<(u32, u32)>,

    /// The size of the last picture in the window.
    last_size: Option<(u32, u32)>,

    /// The layout of the last picture in the window.
    format: Option<PixelFormat>,

    /// The rate and channel count of the last audio block in the window.
    audio: Option<(u32, u16)>,
}

impl Observed {
    /// Notes one picture.
    fn picture(&mut self, frame: &VideoFrame) {
        self.pictures += 1;

        if self.first_size.is_none() {
            self.first_size = Some((frame.width(), frame.height()));
        }

        self.last_size = Some((frame.width(), frame.height()));
        self.format = Some(frame.format());
    }

    /// Notes one audio block.
    fn block(&mut self, frame: &AudioFrame) {
        self.blocks += 1;
        self.audio = Some((frame.rate(), frame.channels()));
    }

    /// The size of the last picture, when one arrived.
    fn last_size(&self) -> Option<(u32, u32)> {
        self.last_size
    }

    /// Prints one line for the window.
    fn report(&self, label: &str) {
        print!(
            "{label}: {} picture(s), {} audio block(s)",
            self.pictures, self.blocks
        );

        match (self.first_size, self.last_size) {
            (Some((first_width, first_height)), Some((last_width, last_height)))
                if (first_width, first_height) != (last_width, last_height) =>
            {
                print!(", first {first_width}x{first_height}, last {last_width}x{last_height}");
            }
            (_, Some((width, height))) => print!(", {width}x{height}"),
            _ => {}
        }

        if let Some(format) = self.format {
            print!(" {format}");
        }

        if let Some((rate, channels)) = self.audio {
            print!(", audio {rate} Hz x {channels}");
        }

        println!();
    }
}

/// Reads every event for `window`, keeping the picture sizes and counting the media.
fn observe(receiver: &Receiver, window: Duration) -> Observed {
    let deadline = Instant::now() + window;
    let mut observed = Observed::default();

    while Instant::now() < deadline {
        match receiver.recv(WAIT) {
            Some(Event::Video(frame)) => observed.picture(&frame),
            Some(Event::Audio(frame)) => observed.block(&frame),
            Some(Event::Metadata(metadata)) => println!("metadata: {}", metadata.text),
            Some(Event::State(state)) => println!("state: {}", state_text(state)),
            Some(_) => println!("an event of another kind arrived"),
            None => {}
        }
    }

    observed
}

/// A short name for a connection state.
fn state_text(state: State) -> String {
    match state {
        State::Idle => "idle".to_owned(),
        State::Connecting => "connecting".to_owned(),
        State::Connected => "connected".to_owned(),
        State::Reconnecting { attempt } => format!("reconnecting (attempt {attempt})"),
        State::Disconnected => "disconnected".to_owned(),
    }
}

/// A picture size as text, or a note that no picture arrived.
fn size_text(size: Option<(u32, u32)>) -> String {
    match size {
        Some((width, height)) => format!("{width}x{height}"),
        None => String::from("no picture"),
    }
}

/// Publishes a synthetic source for a short while: pictures in the layout a capture
/// API hands over, and an audio block beside each one.
fn send() -> Result<(), ConduitError> {
    println!("\n== send ==");

    let sender = Sender::create(
        "avconduit bridge example",
        Kinds::VIDEO | Kinds::AUDIO,
        SenderConfig::default(),
    )?;

    println!(
        "publishing {:?}: {} over {}",
        sender.name(),
        sender.kinds(),
        sender.transport().label()
    );

    // A source with no session fills its queue and then refuses every frame, so the
    // send half connects a receiver of its own. That also exercises the address-direct
    // open (`Receiver::open_at`) and shows the picture arriving at the other end.
    let local = match sender.port() {
        Some(port) => {
            let target = format!("127.0.0.1:{port}");

            println!("a receiver can reach it at {target} without discovery");

            match Receiver::open_at(&target, ReceiverConfig::default()) {
                Ok(receiver) => Some(receiver),
                Err(error) => {
                    println!("the local receiver could not open: {error}");

                    None
                }
            }
        }
        None => None,
    };

    match sender.set_metadata(&Metadata::new("avconduit bridge example")) {
        Ok(()) => println!("metadata accepted"),
        Err(error) => println!("metadata refused: {error}"),
    }

    let started = Instant::now();
    let mut pictures = 0u64;
    let mut blocks = 0u64;
    let mut refusals = 0u64;
    let mut received_pictures = 0u64;
    let mut received_blocks = 0u64;
    let mut received_size = None;
    let mut received_format = None;

    while started.elapsed() < SEND {
        match sender.send_video(pattern(started.elapsed().as_secs_f32())) {
            Ok(()) => pictures += 1,
            Err(ConduitError::Backpressure) => refusals += 1,
            Err(error) => return Err(error),
        }

        match sender.send_audio(tone(pictures)) {
            Ok(()) => blocks += 1,
            Err(ConduitError::Backpressure) => refusals += 1,
            Err(error) => return Err(error),
        }

        if let Some(receiver) = &local {
            while let Some(frame) = receiver.recv_video(POLL) {
                received_pictures += 1;
                received_size = Some((frame.width(), frame.height()));
                received_format = Some(frame.format());
            }

            while receiver.recv_audio_timeout(POLL).is_some() {
                received_blocks += 1;
            }
        }

        std::thread::sleep(SEND_INTERVAL);
    }

    // Let the last pictures reach the local receiver before the counters are read.
    if let Some(receiver) = &local {
        let deadline = Instant::now() + SETTLE;

        while Instant::now() < deadline {
            match receiver.recv(WAIT) {
                Some(Event::Video(frame)) => {
                    received_pictures += 1;
                    received_size = Some((frame.width(), frame.height()));
                    received_format = Some(frame.format());
                }
                Some(Event::Audio(_)) => received_blocks += 1,
                Some(_) => {}
                None => {}
            }
        }
    }

    let statistics = sender.statistics();

    println!(
        "sent {pictures} pictures and {blocks} audio blocks, {refusals} backpressure refusals"
    );
    println!(
        "sender counters: {} pictures / {} bytes, {} audio blocks / {} bytes",
        statistics.video.frames,
        statistics.video.bytes,
        statistics.audio.frames,
        statistics.audio.bytes
    );
    println!(
        "the source is serving the {} stream",
        quality_label(sender.stream_quality())
    );

    if local.is_some() {
        println!(
            "the local receiver got {received_pictures} pictures and {received_blocks} audio blocks"
        );

        if let (Some((width, height)), Some(format)) = (received_size, received_format) {
            println!("it delivered {width}x{height} {format}");
        }
    }

    Ok(())
}

/// A moving gradient in BGRA8, the four-byte order a capture API hands over.
fn pattern(tick: f32) -> VideoFrame {
    let mut pixels = Vec::with_capacity((SEND_WIDTH * SEND_HEIGHT * 4) as usize);
    let shift = (tick * 64.0) as u32 % 256;

    for y in 0..SEND_HEIGHT {
        for x in 0..SEND_WIDTH {
            pixels.push(((x * 255 / SEND_WIDTH) as u8).wrapping_add(shift as u8));
            pixels.push((y * 255 / SEND_HEIGHT) as u8);
            pixels.push(128);
            pixels.push(0xFF);
        }
    }

    let data: Arc<[u8]> = pixels.into();

    VideoFrame::new(PixelFormat::Bgra8, SEND_WIDTH, SEND_HEIGHT, data)
        .expect("a well formed picture")
}

/// A quiet sawtooth, one block of signed 16-bit stereo.
fn tone(block: u64) -> AudioFrame {
    let mut data = Vec::with_capacity(AUDIO_FRAMES * AUDIO_CHANNELS as usize * 2);

    for samples in 0..AUDIO_FRAMES {
        let index = (block as usize * AUDIO_FRAMES + samples) % 480;
        let value = ((index as i32 - 240) * 100) as i16;

        for _ in 0..AUDIO_CHANNELS {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }

    let data: Arc<[u8]> = data.into();

    AudioFrame::new(AUDIO_RATE, AUDIO_CHANNELS, SampleFormat::I16, data)
        .expect("a well formed audio block")
}
