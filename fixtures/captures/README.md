# Captured-picture fixtures

This directory is the input to `crates/avconduit-relay/tests/captures.rs`. Each
sub-directory is one regression: a single picture container captured from a real
stream, plus the picture those bytes must decode to. The test needs no network,
no camera and no capture tool, so it runs on every checkout; it only reads the
files described here.

With the checked-in fixtures it runs each of them and reports its PSNR. With no
fixture at all it still passes, with one line saying so:

```
captures: no fixtures under <workspace>/fixtures/captures; add one directory with frame.bin, expected.txt and reference.rgba, as described in fixtures/captures/README.md
```

Run it, with the line visible, with:

```sh
cargo test -p avconduit-relay --test captures -- --nocapture
```

## The checked-in synthetic fixtures

The repository ships two fixtures, `gradient/` and `flat-colour/`, so the harness
has something to run on every checkout. `xtask` writes them, and the same
commands regenerate them:

```sh
cargo run -p xtask -- fixture gradient
cargo run -p xtask -- fixture flat-colour
```

Each run writes exactly the three files described below. The generator renders a
deterministic synthetic picture, encodes it with this repository's `ShqEncoder`,
assembles a container the way the sender does (fixed header, picture extension
header, payload, with the scramble bit clear because the harness refuses
scrambled frames), writes the picture that was encoded as `reference.rgba`, and
measures the PSNR by decoding the assembled container with
`container::decode_picture`. It prints the measurement and writes `min_psnr` as
that measurement minus 2 dB. Nothing depends on the clock, the network or the
host, so the same command produces the same three files.

**What these fixtures prove.** The container header, picture extension header and
payload that this repository writes parse and decode with its own decoder, at the
declared layout and size, and the harness's file parsing, geometry checks and PSNR
check run on a real non-empty stream rather than the "no fixtures" line.

**What they do not prove.** They say nothing about compatibility with a peer. The
reference is the same picture the encoder consumed, so a disagreement between
this repository's reading of the format and another implementation's would sit on
both sides of the comparison. They also do not satisfy the "Capture-driven
conformance" row of `docs/scope.md`; that needs a container captured from a real
stream and a reference produced independently of this decoder, as described
below.

To regenerate after an encoder change, run the two commands and inspect
`git diff fixtures/captures`. A deterministic fixture whose bytes changed means
the encoder or the container assembly changed; review that change instead of
accepting the new bytes. Do not edit `expected.txt` or `reference.rgba` by hand:
if the measurement moved, rerun the command so the floor moves with it.

## Layout

```
fixtures/captures/<fixture-name>/
  frame.bin        one whole container, exactly as it arrived on the wire
  expected.txt     what that container is expected to decode to
  reference.rgba   the decoded picture, tightly packed RGBA8
```

The directory name is the fixture's name. Use lower-case words and hyphens,
and say what makes the picture worth keeping, for example
`static-colour-bars-720p` or `camera-noise-1080p`.

Other files may sit in the directory; the test ignores them. A `capture.pcapng`
and a `notes.md` next to the three required files are welcome.

### `frame.bin`

Exactly one container:

- the twelve-byte fixed header,
- the extension header, `header_len` bytes long,
- the payload, `data_len` bytes long.

No transport headers, no leading or trailing bytes, no second container. The
test rejects a `frame.bin` whose length is not exactly
`12 + header_len + data_len`, because a file with extra bytes is not the bytes
that were on the wire and a file that is short has lost part of the picture.
Containers whose kind word marks the payload as scrambled are refused: the
harness does not descramble, so pick an unscrambled picture or leave that frame
out.

### `expected.txt`

Plain `key=value` lines, UTF-8, one per line. Blank lines and lines starting
with `#` are ignored. The keys are:

| Key | Meaning |
|---|---|
| `layout=` | The four-character layout tag from the start of the extension header, for example `SHQ2`. Only the layouts this build decodes can be fixtures. |
| `width=` | Picture width in pixels, as a whole number. |
| `height=` | Picture height in pixels, as a whole number. |
| `min_psnr=` | The lowest PSNR, in decibels, that still counts as a pass. A decimal point is allowed. |
| `note=` | Optional free text. The test ignores it; it is for the next person. |

For example:

```text
# Captured 2026-11-30 from a static test pattern; see notes.md.
layout=SHQ2
width=1280
height=720
min_psnr=48.0
note=reference exported from the sender's original still, no scaling
```

Every key except `note` is required, and each may appear once. Unknown keys are
an error: they are almost always a typo. The test checks that `layout`,
`width` and `height` agree with the container, so a fixture copied from another
capture cannot silently pass.

### `reference.rgba`

The picture the container must decode to:

- tightly packed RGBA8, four bytes per pixel: red, green, blue, straight
  (not premultiplied) alpha;
- exactly `width * height * 4` bytes, no file header, no row padding;
- row by row from the top-left pixel, left to right;
- an opaque picture has `255` in every alpha byte.

The test decodes `frame.bin` with the existing header parser, decoder and colour
kernel, requires the result to be the size the fixture declares, and computes
the PSNR against this file over all four channels. Every fixture reports its
measured PSNR, and a mismatch reports the fixture, the dimension or the PSNR
that failed.

## Making a fixture from a real stream

You need a sender (a camera, a capture card, or a machine playing a still), a
receiver that puts the picture on screen, and this repository. You do **not**
need to understand the wire format in depth; the steps below are mechanical.

### 1. Put a still in front of the sender

A moving picture makes "the same frame" ambiguous: the captured container and
the reference picture can easily be different moments. Point the camera at a
static, evenly lit scene, or display a still test pattern and send that. Lock
exposure, focus and white balance before capturing. A picture with large flat
areas and hard edges is easier to compare than one with fine noise.

If you can display a still that you authored, keep that original file. It is
the best reference, because it was produced without the code under test.

### 2. Capture the stream

Use a packet capture tool on the receiving machine. Capture on every interface
that carries the traffic, with full-length packets (do not truncate to a small
snaplen), and save as `.pcapng`:

- A few seconds is enough. The stream carries many pictures; the test needs one.
- Prefer a short capture to a long one. A static scene keeps the files small and
  every frame identical.
- Do not capture on a wireless adapter if the traffic is on a wired link, and do
  not let the tool drop multicast.
- Captures often contain names, addresses and unrelated traffic. Keep the raw
  capture local unless it is clean enough to publish.

### 3. Cut one picture out of the capture

Export the reassembled byte stream in one direction from the capture tool: the
view usually called "follow stream", with the data shown as raw bytes and saved
to a file. That stream interleaves all the containers; you want one picture
container.

A container starts with a twelve-byte fixed header. The first two bytes are a
little-endian kind word whose low fifteen bits are `7` for a picture, bytes
4 to 7 are the extension-header length (little-endian), and bytes 8 to 11 are
the payload length (little-endian). The extension header starts at byte 12; its
first four bytes are the layout tag, and its bytes 4 to 11 are the width and
height as little-endian 32-bit numbers.

This Python 3 snippet scans an exported stream, writes the first picture
container it finds and prints the three values `expected.txt` needs. Run it
from the repository root with the exported stream as the first argument and the
new fixture name as the second (`python` instead of `python3` on Windows, and
`New-Item -ItemType Directory -Force` instead of `mkdir -p` in PowerShell):

```sh
mkdir -p fixtures/captures/<fixture-name>
python3 - exported-stream.bin <fixture-name> <<'PY'
import struct
import sys

with open(sys.argv[1], "rb") as source:
    stream = source.read()

offset = 0
while offset + 12 <= len(stream):
    kind, _version, header_len, data_len = struct.unpack_from("<HHII", stream, offset)
    total = 12 + header_len + data_len

    if (kind & 0x7FFF) == 7 and not (kind & 0x8000) and header_len >= 56 and data_len and offset + total <= len(stream):
        frame = stream[offset:offset + total]
        layout = frame[12:16].decode("ascii", "replace")
        width, height = struct.unpack_from("<II", frame, 16)
        path = f"fixtures/captures/{sys.argv[2]}/frame.bin"
        with open(path, "wb") as destination:
            destination.write(frame)
        print(f"{path}: {width}x{height}, layout {layout}, {len(frame)} bytes")
        break

    offset += 1
else:
    raise SystemExit("no picture container found in the exported stream")
PY
```

The snippet is a convenience, not a dependency: if it reports nothing, inspect
the capture by hand or use the capture tool's own dissection. The test itself
will tell you if the bytes you cut are not a complete, decodable container.

### 4. Produce `reference.rgba`

The reference must not come from this repository's decoder. If you generate it
by calling `decode_picture`, the test compares the code under test with itself,
the PSNR is infinite and the fixture proves nothing. Use one of these, in order
of preference:

1. **The still you authored and sent.** If the sender displays it at native size
   without scaling or changing its colours, that original image is the
   reference. Do not resize it to make it fit.
2. **An independent receiver or player.** Pause on the same picture, export the
   decoded frame losslessly at native size (PNG or TIFF), with no on-screen
   controls, scaling, colour management or cropping. A static scene makes this
   much easier: every frame is the same picture.
3. **A still taken by the camera itself.** Use this only when the first two are
   impossible, and expect a looser floor: the camera's still and its video
   stream can differ in exposure and colour processing.

Then convert the image to raw RGBA8. With FFmpeg:

```sh
ffmpeg -v error -i reference.png -frames:v 1 -f rawvideo -pix_fmt rgba reference.rgba
```

or with ImageMagick:

```sh
magick reference.png -depth 8 RGBA:reference.rgba
```

Check that the file is exactly `width * height * 4` bytes and that its alpha
channel is what you expect. If the layout carries no alpha, every alpha byte
should be `255`.

The test uses the crate's default colour description when it converts the
planes. If the sender uses a different matrix or range, the reference and the
decoder will disagree across the whole picture, and no sensible PSNR floor will
fix that. Such a capture needs a harness change (colour description recorded in
`expected.txt`) before it can become a fixture; record the fact in `note=` and
do not lower the floor to hide it.

### 5. Choose `min_psnr`

Start with a floor of `0` and run the test with `--nocapture`. The passing line
prints the measured PSNR. Then set the floor a little below the measurement:

- measured `54.3 dB` → floor `51.0` or `52.0`;
- measured `38.7 dB` → floor `35.0` or `36.0`;
- measured identical (infinite) → use `50.0`, not infinity.

Two to three decibels of headroom absorbs the rounding difference between this
decoder and the independent reference, and between machines. It is still much
tighter than a real regression: a wrong frame, wrong geometry, wrong layout or
wrong colour description usually costs ten decibels or more. Never set the floor
above the measured value, and never lower it to make a bad fixture pass — if a
first measurement is below about 30 dB, the frame or the reference is probably
wrong, not the floor.

Record the measured value, the sender and receiver versions and how the
reference was made in `note=` or in a `notes.md` next to the fixture.

### 6. Run it and commit it

```sh
cargo test -p avconduit-relay --test captures -- --nocapture
```

The passing line names the fixture, its size and its PSNR. A failure names the
fixture and the dimension or PSNR that disagreed; the test runs every fixture,
so one bad directory does not hide the others.

## Committed or local?

Commit `frame.bin`, `expected.txt` and `reference.rgba` when the picture may be
redistributed — a test pattern, or a scene without people, screens or
confidential material — and the reference is a reasonable size (a 1280×720
reference is about 3.5 MiB; keep one or two, not fifty). A committed fixture is
what makes the regression run for everyone, including CI. The two synthetic
fixtures above are committed for exactly that reason. Binary files are
welcome here: `.gitignore` only excludes packet captures, and it already makes
an exception for `fixtures/captures/**/*.pcapng`.

Keep the whole fixture directory local, and out of the commit, when the picture
is not yours to publish or the raw reference is too large. The test still finds
it. Keep the source `.pcapng` local by default as well: it is much larger than
the three fixture files and may contain unrelated addresses and traffic. If it
is small and clean, it may be committed too, thanks to the exception above.
