//! Regressions over picture containers captured from a real stream.
//!
//! Every directory directly under `fixtures/captures/` is one fixture and must
//! carry three files:
//!
//! - `frame.bin`: exactly one container as it arrived on the wire, from its
//!   twelve-byte fixed header through the extension header and the payload;
//! - `expected.txt`: `layout=`, `width=`, `height=` and `min_psnr=`, plus an
//!   optional free-text `note=`;
//! - `reference.rgba`: the picture those bytes must decode to, tightly packed
//!   RGBA8, `width * height * 4` bytes.
//!
//! The test parses the fixed header, splits the container with the picture
//! header parser, decodes the payload with the crate's decoder, converts it with
//! the crate's colour kernel and compares the result with the reference. It
//! needs no network, no hardware and no capture tool.
//!
//! With no fixture directories the test passes and prints the one line that says
//! where the first fixture belongs; it never passes silently.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use avconduit_core::PixelFormat;
use avconduit_relay::container;
use avconduit_relay::wire::{FrameHeader, Layout};

/// The fixtures directory under the workspace root.
const FIXTURES_DIR: &str = "fixtures";

/// The captured-picture fixtures inside it.
const CAPTURES_DIR: &str = "captures";

/// The one whole container a fixture holds.
const FRAME_FILE: &str = "frame.bin";

/// The `key=value` description of that container.
const EXPECTED_FILE: &str = "expected.txt";

/// The tightly packed RGBA8 picture the container must decode to.
const REFERENCE_FILE: &str = "reference.rgba";

/// What a fixture's `expected.txt` says.
struct Expectation {
    /// The layout tag the container is expected to carry.
    layout: Layout,

    /// The expected picture width in pixels.
    width: u32,

    /// The expected picture height in pixels.
    height: u32,

    /// The lowest PSNR, in decibels, that still counts as a pass.
    min_psnr: f64,
}

/// What a passing fixture measured.
struct Report {
    /// Width in pixels.
    width: u32,

    /// Height in pixels.
    height: u32,

    /// Measured PSNR in decibels, infinite when the bytes match exactly.
    psnr: f64,

    /// The floor the fixture asked for.
    min_psnr: f64,
}

/// Runs every fixture and reports all of them before failing, so one broken
/// fixture does not hide the rest.
#[test]
fn every_capture_decodes_to_its_reference_picture() {
    let root = capture_root();
    let fixtures = fixture_directories(&root);

    if fixtures.is_empty() {
        print_no_fixtures(&root);

        return;
    }

    let mut failures = Vec::new();

    for directory in &fixtures {
        let name = directory.file_name().map_or_else(
            || directory.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );

        match check_fixture(directory) {
            Ok(report) => println!(
                "captures: {name}: {}x{}, PSNR {}, floor {}",
                report.width,
                report.height,
                decibels(report.psnr),
                decibels(report.min_psnr),
            ),
            Err(message) => failures.push(format!("{name}: {message}")),
        }
    }

    assert!(
        failures.is_empty(),
        "{} of {} capture fixture(s) failed:\n\n{}",
        failures.len(),
        fixtures.len(),
        failures.join("\n\n"),
    );

    println!(
        "captures: {} fixture(s) decoded to their reference pictures",
        fixtures.len()
    );
}

/// The workspace's `fixtures/captures` directory.
///
/// This crate lives two levels below the workspace root and is not published on
/// its own, so the fixtures are shared rather than copied into the crate.
fn capture_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.ancestors().nth(2).unwrap_or_else(|| {
        panic!(
            "{} is not two levels below the workspace root",
            manifest.display()
        )
    });

    workspace.join(FIXTURES_DIR).join(CAPTURES_DIR)
}

/// The sorted directories directly under `root`; a missing root means no
/// fixtures, which is a pass.
fn fixture_directories(root: &Path) -> Vec<PathBuf> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!(
            "cannot read capture fixtures directory {}: {error}",
            root.display()
        ),
    };

    let mut fixtures = Vec::new();

    for entry in entries {
        let entry = entry.unwrap_or_else(|error| {
            panic!(
                "cannot read an entry of capture fixtures directory {}: {error}",
                root.display()
            )
        });
        let path = entry.path();

        if path.is_dir() {
            fixtures.push(path);
        }
    }

    fixtures.sort();

    fixtures
}

/// The single line the test prints when there is nothing to run.
fn print_no_fixtures(root: &Path) {
    println!(
        "captures: no fixtures under {}; add one directory with {FRAME_FILE}, {EXPECTED_FILE} \
         and {REFERENCE_FILE}, as described in fixtures/captures/README.md",
        root.display(),
    );
}

/// Validates one fixture directory.
fn check_fixture(directory: &Path) -> Result<Report, String> {
    let text = String::from_utf8(read_file(directory, EXPECTED_FILE)?)
        .map_err(|_| format!("`{EXPECTED_FILE}` is not valid UTF-8"))?;
    let expectation = parse_expected(&text)?;

    let frame = read_file(directory, FRAME_FILE)?;
    let header = FrameHeader::parse(&frame).map_err(|error| {
        format!("`{FRAME_FILE}` does not start with a container header: {error}")
    })?;

    match header.total_len() {
        Some(total) if total == frame.len() => {}
        Some(total) => {
            return Err(format!(
                "`{FRAME_FILE}` is {} bytes, but its header describes {total} bytes; \
                 the file must hold one container and nothing before or after it",
                frame.len(),
            ));
        }
        None => {
            return Err(format!(
                "`{FRAME_FILE}` has a header whose lengths overflow the address space"
            ));
        }
    }

    let (picture, _payload) = container::split_picture(&frame)
        .map_err(|error| format!("`{FRAME_FILE}` is not a picture container: {error}"))?;

    if picture.layout != expectation.layout {
        return Err(format!(
            "layout mismatch: `{EXPECTED_FILE}` says {}, the container carries {}",
            tag_of(expectation.layout),
            tag_of(picture.layout),
        ));
    }

    check_dimension("width", expectation.width, picture.width)?;
    check_dimension("height", expectation.height, picture.height)?;

    let decoded = container::decode_picture(&frame)
        .map_err(|error| format!("the payload does not decode: {error}"))?;

    if decoded.format() != PixelFormat::Rgba8 {
        return Err(format!(
            "the decoder produced {}, but the reference is RGBA8",
            decoded.format(),
        ));
    }

    check_dimension("decoded width", expectation.width, decoded.width())?;
    check_dimension("decoded height", expectation.height, decoded.height())?;

    let needed = pixel_bytes(expectation.width, expectation.height)
        .ok_or_else(|| "the expected width and height overflow the address space".to_owned())?;
    let reference = read_file(directory, REFERENCE_FILE)?;

    if reference.len() != needed {
        return Err(format!(
            "`{REFERENCE_FILE}` is {} bytes, but {}x{} RGBA8 needs {needed}",
            reference.len(),
            expectation.width,
            expectation.height,
        ));
    }

    if decoded.data().len() != needed {
        return Err(format!(
            "the decoder produced {} bytes, but {}x{} RGBA8 needs {needed}",
            decoded.data().len(),
            expectation.width,
            expectation.height,
        ));
    }

    let psnr = psnr(decoded.data(), &reference);

    if psnr < expectation.min_psnr {
        return Err(format!(
            "PSNR {psnr:.2} dB is below min_psnr={:.2} dB at {}x{}",
            expectation.min_psnr, expectation.width, expectation.height,
        ));
    }

    Ok(Report {
        width: expectation.width,
        height: expectation.height,
        psnr,
        min_psnr: expectation.min_psnr,
    })
}

/// Reads one required fixture file; the directory name is already in the
/// caller's error message, so the file name is enough here.
fn read_file(directory: &Path, name: &str) -> Result<Vec<u8>, String> {
    fs::read(directory.join(name)).map_err(|error| format!("cannot read `{name}`: {error}"))
}

/// Parses the small `key=value` file by hand.
///
/// Blank lines and lines whose first non-space character is `#` are ignored.
/// Keys and values are trimmed. Unknown keys are an error: they are almost
/// always a typo.
fn parse_expected(text: &str) -> Result<Expectation, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut layout = None;
    let mut width = None;
    let mut height = None;
    let mut min_psnr = None;

    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim();

        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let (key, value) = line.split_once('=').ok_or_else(|| {
            format!("`{EXPECTED_FILE}` line {number} is not `key=value`: `{raw}`")
        })?;
        let key = key.trim();
        let value = value.trim();

        match key {
            "layout" => {
                if layout.is_some() {
                    return Err(format!("`{EXPECTED_FILE}` line {number} repeats `layout`"));
                }

                let parsed = Layout::from_tag(value.as_bytes()).ok_or_else(|| {
                    format!(
                        "`{EXPECTED_FILE}` line {number}: `{value}` is not a four-character \
                         layout tag this build knows"
                    )
                })?;

                if !parsed.is_decoded_picture() {
                    return Err(format!(
                        "`{EXPECTED_FILE}` line {number}: layout `{value}` is not decoded to a \
                         picture by this build, so it cannot have a `{REFERENCE_FILE}`"
                    ));
                }

                layout = Some(parsed);
            }
            "width" => set_once(&mut width, parse_u32(number, key, value)?, number, key)?,
            "height" => set_once(&mut height, parse_u32(number, key, value)?, number, key)?,
            "min_psnr" => set_once(&mut min_psnr, parse_psnr(number, value)?, number, key)?,
            "note" => {}
            other => {
                return Err(format!(
                    "`{EXPECTED_FILE}` line {number}: unknown key `{other}`; the keys are \
                     layout, width, height, min_psnr and note"
                ));
            }
        }
    }

    Ok(Expectation {
        layout: layout.ok_or_else(|| format!("`{EXPECTED_FILE}` does not set `layout`"))?,
        width: width.ok_or_else(|| format!("`{EXPECTED_FILE}` does not set `width`"))?,
        height: height.ok_or_else(|| format!("`{EXPECTED_FILE}` does not set `height`"))?,
        min_psnr: min_psnr.ok_or_else(|| format!("`{EXPECTED_FILE}` does not set `min_psnr`"))?,
    })
}

/// Stores a value once, refusing a repeated key.
fn set_once<T>(slot: &mut Option<T>, value: T, line: usize, key: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("`{EXPECTED_FILE}` line {line} repeats `{key}`"));
    }

    Ok(())
}

/// Parses one positive `u32` value.
fn parse_u32(line: usize, key: &str, value: &str) -> Result<u32, String> {
    value.parse::<u32>().map_err(|_| {
        format!("`{EXPECTED_FILE}` line {line}: `{key}={value}` is not a whole number")
    })
}

/// Parses one finite PSNR floor.
fn parse_psnr(line: usize, value: &str) -> Result<f64, String> {
    let parsed = value.parse::<f64>().map_err(|_| {
        format!("`{EXPECTED_FILE}` line {line}: `min_psnr={value}` is not a number")
    })?;

    if parsed.is_finite() {
        Ok(parsed)
    } else {
        Err(format!(
            "`{EXPECTED_FILE}` line {line}: `min_psnr` must be finite"
        ))
    }
}

/// Checks one dimension and names it and both values when it disagrees.
fn check_dimension(name: &str, expected: u32, actual: u32) -> Result<(), String> {
    if expected == actual {
        return Ok(());
    }

    Err(format!(
        "{name} mismatch: `{EXPECTED_FILE}` says {expected}, the container says {actual}"
    ))
}

/// The four-character tag a layout is written with.
fn tag_of(layout: Layout) -> String {
    String::from_utf8_lossy(&layout.tag()).into_owned()
}

/// Bytes a tightly packed RGBA8 picture needs, when that fits.
fn pixel_bytes(width: u32, height: u32) -> Option<usize> {
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

/// The PSNR of two equally sized RGBA8 pictures over all four channels.
///
/// This is the definition the encoder's own round-trip tests use:
/// `10·log10(255² · N / Σd²)`, over every byte. A byte-identical picture is
/// reported as an infinite PSNR rather than as a division by zero.
fn psnr(decoded: &[u8], reference: &[u8]) -> f64 {
    let mut squared_error = 0.0f64;

    for (decoded, reference) in decoded.iter().zip(reference) {
        let difference = f64::from(decoded.abs_diff(*reference));
        squared_error += difference * difference;
    }

    if squared_error == 0.0 {
        return f64::INFINITY;
    }

    let count = decoded.len() as f64;

    10.0 * (255.0 * 255.0 * count / squared_error).log10()
}

/// A PSNR for the report, with infinity spelled out.
fn decibels(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2} dB")
    } else {
        "identical (infinite dB)".to_owned()
    }
}
