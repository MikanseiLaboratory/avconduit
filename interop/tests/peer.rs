//! Compatibility against the reference bindings, checked mechanically in both
//! directions.
//!
//! Run with:
//!
//! ```text
//! cargo test --manifest-path interop/Cargo.toml -- --nocapture --test-threads=1
//! ```
//!
//! Both tests return early, with a message, when the runtime is not installed: a
//! machine without it can still build the crate, and the failure is reported as a
//! skip rather than a pass that proves nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use avconduit::{
    Discovery, DiscoveryConfig, Kinds, PixelFormat, Receiver, ReceiverConfig, Sender,
    SenderConfig, VideoFrame,
};
use grafton_ndi::{
    Finder, FinderOptions, Ndi, PixelFormat as PeerFormat, Receiver as PeerReceiver,
    ReceiverColorFormat, ReceiverOptions, Sender as PeerSender, SenderOptions,
    VideoFrame as PeerFrame,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const GREY: u8 = 128;

/// One peer session at a time: the runtime keeps machine-wide state.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();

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

/// A solid mid-grey picture.
fn solid_rgba() -> Arc<[u8]> {
    Arc::from(vec![GREY; (WIDTH * HEIGHT * 4) as usize].into_boxed_slice())
}

/// The same picture in the peer's byte order, with the unused byte set.
fn solid_bgrx() -> Arc<[u8]> {
    Arc::from(vec![GREY; (WIDTH * HEIGHT * 4) as usize].into_boxed_slice())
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
            "channel value {} is not near {GREY} (off by {error})",
            channel
        );
    }
}

#[test]
fn the_peer_receives_our_source() {
    let _guard = serial();

    let Some(ndi) = peer_runtime() else {
        return;
    };

    let sender =
        Sender::create("avconduit interop", Kinds::video(), SenderConfig::default()).expect("a source");
    let port = sender.port().expect("a listening port");
    eprintln!("our source is listening on port {port}");

    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);

        std::thread::spawn(move || {
            let frame = VideoFrame::new(PixelFormat::Rgba8, WIDTH, HEIGHT, solid_rgba())
                .expect("a frame");

            while !stop.load(Ordering::Relaxed) {
                let _ = sender.send_video(frame.clone());
                std::thread::sleep(Duration::from_millis(33));
            }
        })
    };

    // The peer must find it by name, without being told any address: that is what
    // "announces itself" means.
    let source = wait_for_peer_source(&ndi, "avconduit interop", Duration::from_secs(30))
        .expect("the peer must find our source through discovery");
    eprintln!("the peer found {source}");

    let options = ReceiverOptions::new(source).color_format(ReceiverColorFormat::RgbxRgba);
    let receiver = PeerReceiver::new(&ndi, &options).expect("a peer receiver");
    let frame = receiver
        .capture_video_ref(Duration::from_secs(20))
        .expect("capture")
        .expect("a frame");

    stop.store(true, Ordering::Relaxed);
    feeder.join().expect("the feeder");

    assert_eq!((frame.width(), frame.height()), (WIDTH, HEIGHT));
    assert_grey(frame.data().expect("packed pixels"));

    eprintln!("the peer decoded our {WIDTH}x{HEIGHT} picture");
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
            frame.data_mut().copy_from_slice(&solid_bgrx());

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
            let address = peer_address(&ndi, "grafton interop")
                .expect("the peer must resolve its own source");
            eprintln!("falling back to the address {} (browse restricted here)", address);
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
