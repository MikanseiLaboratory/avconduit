//! Compatibility against the reference bindings, checked mechanically.
//!
//! Run with:
//!
//! ```text
//! cargo test --manifest-path interop/Cargo.toml -- --test-threads=1
//! ```
//!
//! Every test returns early, with a message, when the runtime is not installed: a
//! machine without it can still build the crate, and the failure is reported as a
//! skip rather than a pass that proves nothing.
//!
//! The direction "our source to the peer" runs our source as a **child process**
//! (`src/bin/source.rs`). That is not a convenience: a process that also loads the
//! reference runtime ends up with two responders answering for the same host name,
//! and the peer's finder then cannot resolve what we announce. Keeping the library
//! in its own process is also how it is deployed.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use avconduit::{
    Discovery, DiscoveryConfig, Event, Receiver, ReceiverConfig, VideoFrame,
};
use grafton_ndi::{
    AudioFrame as PeerAudio, Finder, FinderOptions, Ndi, PixelFormat as PeerFormat,
    Receiver as PeerReceiver, ReceiverBandwidth, ReceiverColorFormat, ReceiverOptions,
    Sender as PeerSender, SenderOptions, VideoFrame as PeerFrame,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const GREY: u8 = 128;

/// One peer session at a time: the runtime keeps machine-wide state.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    let _ = env_logger::builder().is_test(true).try_init();

    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The peer runtime, or `None` when it is not installed here.
fn peer_runtime() -> Option<Ndi> {
    match Ndi::new() {
        Ok(ndi) => Some(ndi),
        Err(error) => {
            eprintln!("SKIP: the reference runtime is not available ({error})");

            None
        }
    }
}

/// Waits for the peer's finder to list a source whose name contains `needle`.
fn wait_for_peer_source(ndi: &Ndi, needle: &str, timeout: Duration) -> Option<grafton_ndi::Source> {
    let finder = Finder::new(ndi, &FinderOptions::new()).ok()?;
    let mut watch = finder.watch();
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        if let Ok(sources) = watch.current_sources()
            && let Some(source) = sources
                .into_iter()
                .find(|source| format!("{source}").contains(needle))
        {
            return Some(source);
        }

        let _ = watch.wait_for_change(Duration::from_secs(2));
    }

    None
}

/// The address the peer's own finder resolves for a source, as `ip:port`.
fn peer_address(ndi: &Ndi, needle: &str) -> Option<String> {
    let source = wait_for_peer_source(ndi, needle, Duration::from_secs(20))?;
    let shown = format!("{source}");
    let at = shown.rfind('@')?;

    Some(shown[at + 1..].to_owned())
}

/// Whether a solid grey frame came back grey, within the tolerance the lossy
/// picture format and the colour round trip allow.
fn assert_grey(pixels: &[u8]) {
    assert!(pixels.len() >= 3, "the frame has no pixels");

    for channel in &pixels[0..3] {
        let error = i32::from(*channel) - i32::from(GREY);

        assert!(
            error.abs() <= 16,
            "channel value {channel} is not near {GREY} (off by {error})",
        );
    }
}

/// Runs our source as a child process and kills it when the test ends, panic or not.
struct SourceProcess(Child);

impl Drop for SourceProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_peer_receives_our_media() {
    let _guard = serial();

    // Our source goes first, and is given a moment to register before the runtime is
    // loaded: on a host where only one process can hold the discovery socket, the
    // first one to start is the one that can announce. Deployments that ship both
    // should start their own source before loading the other runtime, or run them in
    // separate processes as here.
    let _source = SourceProcess(
        Command::new(env!("CARGO_BIN_EXE_source"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start our source"),
    );
    std::thread::sleep(Duration::from_secs(3));

    let Some(ndi) = peer_runtime() else {
        return;
    };

    // The peer must find it by name, without being told any address: that is what
    // "announces itself" means.
    let source = wait_for_peer_source(&ndi, "avconduit probe", Duration::from_secs(30))
        .expect("the peer must find our source through discovery");
    eprintln!("the peer found {source}");

    let options =
        ReceiverOptions::new(source.clone()).color_format(ReceiverColorFormat::RgbxRgba);
    let receiver = PeerReceiver::new(&ndi, &options).expect("a peer receiver");

    let picture = receiver
        .capture_video_ref(Duration::from_secs(20))
        .expect("capture")
        .expect("a picture");

    assert_eq!((picture.width(), picture.height()), (WIDTH, HEIGHT));
    assert_grey(picture.data().expect("packed pixels"));

    // The peer captures audio with a second receiver, both sessions open at once. Our
    // audio header must carry the block's place on the clock: a receiver pairs audio to
    // video by the timecode and timestamp, and all-zeroes reads as epoch-old audio.
    // The same source, not a second lookup: the peer's finder picks a different link on
    // some runs, and resolving again is the flakiest step in this test.
    let audio_options = ReceiverOptions::new(source).bandwidth(ReceiverBandwidth::AudioOnly);
    let audio_receiver = PeerReceiver::new(&ndi, &audio_options).expect("a peer audio receiver");

    let audio = audio_receiver
        .capture_audio_ref(Duration::from_secs(20))
        .expect("capture")
        .expect("an audio block");

    assert_eq!(audio.sample_rate(), 48_000);
    assert_eq!(audio.num_channels(), 2);

    drop(picture);

    eprintln!("the peer decoded our {WIDTH}x{HEIGHT} picture and its audio");
}

#[test]
fn we_receive_the_peer_source() {
    let _guard = serial();

    let Some(ndi) = peer_runtime() else {
        return;
    };

    let peer = PeerSender::new(&ndi, &SenderOptions::new("grafton interop")).expect("a peer source");

    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);

        std::thread::spawn(move || {
            let mut frame = PeerFrame::builder()
                .resolution(WIDTH, HEIGHT)
                .pixel_format(PeerFormat::Bgrx)
                .build()
                .expect("a peer frame");
            frame.data_mut().fill(GREY);

            while !stop.load(Ordering::Relaxed) {
                let _ = peer.send_video(&frame);
                std::thread::sleep(Duration::from_millis(33));
            }
        })
    };

    // Prefer our own discovery. The reception of other peers' announcements is
    // restricted on some hosts (see docs/scope.md), so the address the peer's own
    // finder resolves is the documented fallback.
    let discovered = {
        let discovery = Discovery::new(DiscoveryConfig::default()).expect("a browser");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut found = None;

        while Instant::now() < deadline {
            discovery.refresh().expect("a sweep");

            if let Some(info) = discovery
                .sources()
                .into_iter()
                .find(|source| source.name.contains("grafton interop"))
            {
                found = Some(info);
                break;
            }

            std::thread::sleep(Duration::from_millis(500));
        }

        found
    };

    let receiver = match discovered {
        Some(info) => {
            eprintln!("found the peer through our own discovery: {}", info.name);
            Receiver::open(info.id, ReceiverConfig::default())
        }
        None => {
            let address =
                peer_address(&ndi, "grafton interop").expect("the peer must resolve its own source");
            eprintln!("falling back to the address {address} (browse restricted here)");
            Receiver::open_at(&address, ReceiverConfig::default())
        }
    }
    .expect("a receiver");

    let frame = receiver
        .recv_video(Duration::from_secs(20))
        .expect("a picture from the peer");

    stop.store(true, Ordering::Relaxed);
    feeder.join().expect("the feeder");

    assert_eq!((frame.width(), frame.height()), (WIDTH, HEIGHT));
    assert_grey(frame.data());

    eprintln!("we decoded the peer's {WIDTH}x{HEIGHT} picture");
}

#[test]
fn we_receive_the_peer_audio() {
    let _guard = serial();

    let Some(ndi) = peer_runtime() else {
        return;
    };

    let peer = PeerSender::new(&ndi, &SenderOptions::new("grafton audio").clock_audio(true))
        .expect("a peer source");

    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);

        std::thread::spawn(move || {
            let block = PeerAudio::builder()
                .sample_rate(48_000)
                .num_channels(2)
                .num_samples(480)
                .build()
                .expect("a peer block");

            while !stop.load(Ordering::Relaxed) {
                let _ = peer.send_audio(&block);
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };

    let address = peer_address(&ndi, "grafton audio").expect("the peer must resolve its own source");
    let receiver = Receiver::open_at(&address, ReceiverConfig::default()).expect("a receiver");

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut block = None;

    while Instant::now() < deadline {
        if let Some(Event::Audio(received)) = receiver.recv(Duration::from_millis(200)) {
            block = Some(received);

            break;
        }
    }

    stop.store(true, Ordering::Relaxed);
    feeder.join().expect("the feeder");

    let received = block.expect("an audio block from the peer");

    assert_eq!(received.rate(), 48_000);
    assert_eq!(received.channels(), 2);

    eprintln!("we decoded the peer's audio block");
}

/// Keeps `VideoFrame` in scope for the helper signature above.
#[allow(dead_code)]
fn frame_type_witness(_frame: &VideoFrame) {}
