# The Intra Picture Codec (SHQ Payloads)

## 1. Purpose and scope

This document specifies the compressed picture format carried in video messages by the
protocol library: an intra-only, block-DCT codec whose wire tag family is `SHQ0`, `SHQ2`,
`SHQ4`, `SHQ7` and `SHQ9`. The implementation lives in the separate
[`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate; this document calls it "the
intra picture codec" or "SHQ" and keeps the wire literals verbatim.

It covers, in order: how a picture is described on the wire (chapter 2); the container and
payload layout down to byte offsets (chapter 3); the compression scheme in enough detail to
write a decoder (chapter 4); every table the bitstream needs (chapter 5); the exact
arithmetic of reconstruction, including the colour path to RGB (chapter 6); what an encoder
is free to choose and a decoder therefore must not assume (chapter 7); what could not be
confirmed (chapter 8); and how to prove a decoder right (chapter 9).

**Evidence base, stated up front.** The normative specification this codec belongs to is not
in the public repository. The repository's README says the specification documents "are
published separately and is coming soon", and the code refers to them as `spec/…`
(`source: README.md`). One generated file even records its provenance: the AC code table was
"generated from spec/03-speedhq.md §3.7.2 by a script"
(`source: core/idn-open-protocol/src/shq/ac_table.rs`). Every normative statement below is
therefore derived from a public, clean-room *implementation* of chapter 3 — not from the
chapter itself. Section 8 lists exactly where that distinction could matter.

Out of scope, and deliberately not conflated with SHQ:

- the hardware-codec path (H.264/HEVC/AV1), which is a different set of wire tags and a
  different payload (`source: core/idn-open-protocol/src/codec.rs`);
- the 44-byte compressed-packet header used by that path, which SHQ never uses
  (`source: core/idn-open-protocol/src/hx.rs`);
- the transport, the control channel, discovery and scrambling, except where the frame
  header is needed to locate the payload;
- the sender's policy layers — rate control, quality adaptation, size requests, changed
  regions and scaling — except the region-update container, which is part of the picture's
  wire form (`source: core/idn-open-protocol/src/regions.rs`).

Two bitstream variants exist and both must be decoded: the current format ("new") and an
older format ("legacy") still emitted by very old senders
(`source: core/idn-open-protocol/src/shq/new_format.rs`, `.../shq/legacy.rs`). A third
dimension, an optional higher-precision reconstruction of the same bitstream, is a decoder
feature and not a different format (chapter 6.5).

## 2. Frame types and how a picture is described (colour space, subsampling, bit depth, alpha, resolution limits)

### 2.1 There are no inter-coded pictures

Every SHQ picture is intra: each 8×8 block is transformed, quantised and coded on its own.
There are no motion vectors, no reference pictures, no frame reordering and no picture
types in the H.264 sense. The only "types" on the wire are:

| Distinction | Values | Where |
|---|---|---|
| Bitstream variant | "new" (first payload byte 101–199) or "legacy" (50–99) | `source: core/idn-open-protocol/src/shq/mod.rs`, `decode_scaled` |
| Colour layout | FourCC `SHQ0`, `SHQ2`, `SHQ4`, `SHQ7`, `SHQ9` | `source: core/idn-open-protocol/src/shq/mod.rs`, `Fourcc::from_bytes` |
| Field position | `field_id` 0 = progressive, 1 = first field (even lines), 2 = second field (odd lines); 3 is accepted by the header parser but refused for new-format payloads | `source: core/idn-open-protocol/src/media.rs`; `.../shq/mod.rs`, `decode_scaled` |
| Block kind | FULL, DC-only, REPEAT (per block, inside a macroblock) | `source: core/idn-open-protocol/src/shq/block.rs`, `BlockKind` |
| Macroblock kind | skipped, or coded in "all blocks FULL" mode or "per-block" mode | `source: core/idn-open-protocol/src/shq/new_format.rs`, `decode_new_row` |

The `field_id` semantics are the standard interlaced convention: a field picture has the
field's own height, and its lines are every second line of the frame starting with line 0
(`field_id` 1) or line 1 (`field_id` 2) (`source: core/idn-open-protocol/src/media.rs`,
`VideoHeader::field_id`).

### 2.2 Colour layout, subsampling and alpha

The 8-bit planes are Y′, Cb and Cr, plus an alpha plane for the two alpha layouts.

| FourCC | Sampling | Alpha | Chroma MB (w × h) | Blocks per MB (colour + alpha) | Plane sizes for a `w` × `h` picture |
|---|---|---|---|---|
| `SHQ0` | 4:2:0 | no | 8 × 8 | 4 Y + 1 Cb + 1 Cr = 6 | Y `w`×`h`; Cb, Cr `ceil(w/2)`×`ceil(h/2)` |
| `SHQ2` | 4:2:2 | no | 8 × 16 | 4 Y + 4 chroma = 8 | Y `w`×`h`; Cb, Cr `ceil(w/2)`×`h` |
| `SHQ4` | 4:4:4 | no | 16 × 16 | 4 Y + 8 chroma = 12 | all three `w`×`h` |
| `SHQ7` | 4:2:2 | yes | 8 × 16 | 8 + 4 A = 12 | as `SHQ2`, plus A `w`×`h` |
| `SHQ9` | 4:4:4 | yes | 16 × 16 | 12 + 4 A = 16 | as `SHQ4`, plus A `w`×`h` |

`source: core/idn-open-protocol/src/shq/mod.rs` (`Fourcc::chroma_mb`, `Fourcc::blocks`,
`Fourcc::has_alpha`); `.../shq/canvas.rs` (`Canvas::crop_dims`).

`SHQ2` is by far the most common layout; `SHQ7` is used for graphics that must be keyed
(`source: core/idn-open-protocol/src/shq/mod.rs`, enum documentation).

Sample conventions:

- Y′CbCr is **limited range**: luma nominally 16–235, chroma 16–240, 128 = no colour, with
  the sender-side clamp `(16, 235, 16, 240)`; an IDN-only extension can declare full range
  0–255 (`source: core/idn-open-protocol/src/color.rs`, `to_planes`, and `.../ext.rs`,
  `ColorInfo::range`).
- Alpha is **full range** 0–255 and travels straight (unassociated) unless the colour
  description says otherwise (`source: core/idn-open-protocol/src/color.rs`,
  `AlphaMode`; `.../ext.rs`, `ColorInfo::alpha`).
- Chroma is **pair-averaged horizontally**: the sender converts each horizontal pair of RGB
  pixels to one chroma sample from the pair's summed colour, and vertical averaging only
  for 4:2:0 (`source: core/idn-open-protocol/src/color.rs`, `convert_pixels`, `to_planes`).
  Chroma siting is declared as `pair-average` (default), `left` or `cb-left-cr-right`
  (`source: core/idn-open-protocol/src/ext.rs`, `ColorInfo::siting`).

### 2.3 Bit depth

Pictures are reconstructed as 8 bits per sample. A payload may additionally flag that the
source had more than 8 bits; the decoder can then also produce "precise" planes carrying
three fraction bits — 11 significant bits stored as `value << 5` in a 16-bit word, the
low byte holding the extra precision (`source: core/idn-open-protocol/src/shq/mod.rs`,
`Plane16`, `Picture::precise`). This is the same convention as 16-bit 4:2:2 packing, where an
8-bit value `v` is `v << 8`; the fraction-bit planes use `v << 5` instead
(`source: core/idn-open-protocol/src/shq/mod.rs`, lines documenting `Plane16`).

Declared source depths are 8 (default), 10, 12 or 16
(`source: core/idn-open-protocol/src/ext.rs`, `ColorInfo::bits`).

### 2.4 Colour space description

The picture's colour space is *not* in the SHQ payload. It comes from the frame's per-frame
XML metadata as `ndi_color_info` (primaries, transfer, matrix), optionally wrapped in
`ndi_metadata_group`; absent that, BT.709 SDR is assumed
(`source: core/idn-open-protocol/src/ext.rs`, `ColorInfo::apply_frame_metadata`,
`find_ndi_color_info`). An IDN-only companion element `x_idn_color` adds what
`ndi_color_info` cannot express: `range`, `bits`, `alpha`, `siting`
(`source: core/idn-open-protocol/src/ext.rs`, `ColorInfo::to_xml`).

Wire names and matrix coefficients:

| Field | Wire names | Coefficients |
|---|---|---|
| `matrix` | `bt_601`, `bt_709` (default), `bt_2020`, `bt_2100` | (Kr, Kb) = (0.299, 0.114), (0.2126, 0.0722), (0.2627, 0.0593); `bt_2100` is read as `bt_2020` |
| `primaries` | `bt_601`, `bt_709` (default), `bt_2020`, `bt_2100` | `bt_601` is treated as `bt_709`; `bt_2100` as `bt_2020` |
| `transfer` | `bt_601`, `bt_709` (default), `bt_2020`, `bt_2100_hlg`, `bt_2100_pq` | unknown names are treated as SDR |
| `range` | `limited` (default), `full` | |
| `alpha` | `straight` (default), `premultiplied` | |
| `siting` | `pair-average` (default), `left`, `cb-left-cr-right` | |
| `bits` | 8 (default), 10, 12, 16 | |

`source: core/idn-open-protocol/src/color.rs` (`Matrix::kr_kb`, `Matrix::from_name`,
`Transfer::from_name`, `Primaries::from_name`); `source: core/idn-open-protocol/src/ext.rs`
(`ColorInfo`).

Kg is derived, never transmitted: `Kg = 1 − Kr − Kb`.

### 2.5 Resolution limits

- The payload's own width and height fields are 16 bits each, so an encoder rejects sizes
  outside 1..=65535 (`source: core/idn-open-protocol/src/shq/encode.rs`, `check_input`).
- Zero width or height is invalid; the media header rejects `field_id` above 3
  (`source: core/idn-open-protocol/src/media.rs`, `VideoHeader::parse`).
- The reference decoder applies implementation limits of 8192 × 8192 samples and
  8192 × 4320 pixels in total, and refuses larger pictures before allocating anything
  (`source: core/idn-open-protocol/src/shq/mod.rs`, `Limits`).
- Geometry is macroblock-based internally: 16 × 16 luma per MB, so planes are padded up to
  `16·ceil(w/16)` × `16·ceil(h/16)` (luma) and the corresponding chroma size; the delivered
  picture is cropped to the visible size (`source: core/idn-open-protocol/src/shq/canvas.rs`,
  `Canvas::scaled`, `Canvas::crop_dims`). For a field, "height" means the field's height.

## 3. Container / packet layout (offset, size, type, meaning)

### 3.1 Control-channel frame header (12 bytes, little-endian)

Video travels in the same frame as control, metadata and audio
(`source: core/idn-open-protocol/src/frame.rs`, `HEADER_LEN`, `Header::parse`).

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 2 | u16 | little | `type`: kind in bits 0–14, bit 15 (`0x8000`) = body is scrambled |
| 2 | 2 | u16 | little | `version` (2 for messages built by the library) |
| 4 | 4 | u32 | little | `hdr_len`: length of the extension header |
| 8 | 4 | u32 | little | `data_len`: length of the payload |

Kinds are 1 = control, 3 = metadata, 5 = audio, **7 = video**; the kind is `type & 0x7FFF`
(`source: core/idn-open-protocol/src/frame.rs`, module `kind`). The body — extension header
plus payload — is scrambled in place when bit 15 is set, with the scheme selected by kind
and version, and must be descrambled before anything below is parsed
(`source: core/idn-open-protocol/src/frame.rs`, `Frame::from_buffer`,
`scramble_body`/`descramble_body`).

### 3.2 Video extension header (56 bytes fixed, plus NUL-terminated XML)

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 4 | bytes | — | FourCC, ASCII: `SHQ0`/`SHQ2`/`SHQ4`/`SHQ7`/`SHQ9` (or `H264`, `HEVC`, `AV01`, `IDNR`) |
| 4 | 4 | u32 | little | width in pixels |
| 8 | 4 | u32 | little | height of this picture: frame height, or field height for a field |
| 12 | 4 | u32 | little | frame-rate numerator (e.g. 30000) |
| 16 | 4 | u32 | little | frame-rate denominator (e.g. 1001) |
| 20 | 4 | f32 | little | display aspect ratio (e.g. 1.778) |
| 24 | 4 | u32 | little | `field_id`: 0 progressive, 1 first field, 2 second field; 3 parses but is refused for new-format payloads (chapter 2.1) |
| 28 | 4 | u32 | little | `stream`: 1 = full-quality stream, 0 = low-bandwidth stream |
| 32 | 8 | — | — | not defined; ignored on read, written as zeros |
| 40 | 8 | i64 | little | source timecode in 100 ns units |
| 48 | 8 | i64 | little | source timestamp in 100 ns units since the Unix epoch |
| 56 | n | bytes | — | per-frame XML metadata, terminated by NUL; a missing NUL is tolerated and the text then runs to the end of the header; empty means none |

`source: core/idn-open-protocol/src/media.rs` (`VideoHeader`, `FIXED_LEN`). Metadata is
capped at 4096 − 56 − 64 bytes by the sender because receivers limit the extension header
to 4096 (`source: core/idn-open-protocol/src/sender.rs`, `MAX_FRAME_METADATA`).

The FourCC here — not the payload's own copy — selects the colour layout and tells the
decoder whether the payload is SHQ at all (`source: core/idn-open-protocol/src/media.rs`,
`VideoHeader::shq_params`).

### 3.3 The payload: one picture

`data_len` bytes of payload hold exactly one coded picture. The first byte selects the
variant (`source: core/idn-open-protocol/src/shq/mod.rs`, `decode_scaled`):

| First byte | Variant |
|---:|---|
| 101–199 | new format, quality `Q = byte − 100` (1–99) |
| 50–99 | legacy format, quality `Q = byte` (50–99) |
| anything else | rejected (`BadFirstByte`) |

The payload never starts with an access-unit delimiter, start code or packet header; the
44-byte compressed-packet header of the hardware-codec path is a different format entirely
(`source: core/idn-open-protocol/src/hx.rs`, `PACKET_HEADER`).

### 3.4 New-format wrapper (8 bytes)

All multi-byte fields little-endian. Written by the encoder, read by the decoder — but note
that the decoder uses only byte 0 and byte 6; bytes 1–5 are informational
(`source: core/idn-open-protocol/src/shq/encode.rs`, `encode`;
`source: core/idn-open-protocol/src/shq/new_format.rs`, `decode_new`).

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 1 | u8 | `100 + Q`, Q in 1..=99 |
| 1 | 2 | u16 | picture width in pixels (informational) |
| 3 | 2 | u16 | picture height in pixels (informational) |
| 5 | 1 | u8 | layout digit in the high nibble: `0x00` SHQ0, `0x20` SHQ2, `0x40` SHQ4, `0x70` SHQ7, `0x90` SHQ9; low nibble zero (informational) |
| 6 | 1 | u8 | bit 0–1: non-zero = short-DC mode; bit 2: high-precision source; bits 3–7 zero |
| 7 | 1 | u8 | zero |

Two published conformance payloads begin `c6 40 00 10 00 20 00 00` — Q 98, 64 × 16, SHQ2,
no flags — and `98 80 00 40 00 20 03 00` — Q 52, 128 × 64, SHQ2, short DC
(`source: core/idn-open-protocol/tests/vectors/shq/vectors.json`, `wrapper_hex`).

### 3.5 New-format row chunks

After the wrapper, one chunk per macroblock row, top to bottom, with no padding between
chunks; four zero bytes close the picture
(`source: core/idn-open-protocol/src/shq/block.rs`, `row_chunks`;
`source: core/idn-open-protocol/src/shq/encode.rs`).

| Field | Size | Type | Meaning |
|---|---:|---|---|
| chunk size `S` | 3 | u24 little | length of the whole chunk including these three bytes |
| chunk data | `S − 3` | bytes | that macroblock row's bitstream, LSB-first, zero-padded to a byte |

Constraints a decoder must enforce: `S ≥ 4` (at least one data byte) and `S` must not run
past the end of the payload (`BadSize`); the payload must hold at least
`8 + 4·rows` bytes (`Truncated`), and the four trailing bytes are not validated
(`source: core/idn-open-protocol/src/shq/block.rs`; `.../shq/new_format.rs`).

Worked check with a published vector: the 64 × 16 flat picture has one row and 16 payload
bytes — 8 wrapper + 1 chunk of size 4 + 4 trailer — and that chunk's single data byte is
`0x0c`, which is the skip-run code for "four macroblocks, all skipped" (chapter 5.1)
(`source: core/idn-open-protocol/tests/vectors/shq/vectors.json`, vector
`v1-new-shq2-flat-64x16`; verified byte-for-byte while writing this document).

### 3.6 Legacy wrapper and slices

`source: core/idn-open-protocol/src/shq/legacy.rs`, `decode_legacy`, `legacy_slices`.

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 1 | u8 | `Q`, 50..=99 (the decoder uses this value directly as the quality) |
| 1 | 3 | u24 little | offset of the second field, measured from the payload start; 4 means "one field only" |
| 4 | … | — | field data |

Each field's data is four slices back to back, each with its own 3-byte little-endian size
`S` (`S ≥ 3`) followed by `S − 3` bytes:

| Field | Size | Meaning |
|---|---:|---|
| slice size | 3 (u24) | length including the three size bytes |
| slice data | `S − 3` | one quarter of the field's macroblock rows, LSB-first |

Slice `s` (0..3) carries macroblock rows `s`, `s+4`, `s+8`, … in that order. When the width
is not a multiple of 16, slice 3 additionally carries one macroblock per row for the last
partial macroblock column, after all its regular rows. A four-byte trailer may follow; it
is not validated (`source: core/idn-open-protocol/src/shq/legacy.rs`,
`decode_legacy_field`).

Which payloads hold two fields is decided by a heuristic: `field_id` 1 or 2 forces one
field, as does `offset == 4` or `offset == len − 4`; otherwise the payload is read as two
fields of half height, the first from `[4, offset)` and the second from `[offset, len)`
(`source: core/idn-open-protocol/src/shq/legacy.rs`). Two-field handling is marked
unverified in the source and appears again in chapter 8.

### 3.7 Changed-region payloads

A message whose video FourCC is `IDNR` is not a picture but a set of changed rectangles,
each an independent SHQ picture. The FourCC and layout are given by
`source: core/idn-open-protocol/src/regions.rs` (`FOURCC`, `payload`, `Update::parse`):

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 4 | bytes | FourCC of the underlying picture layout, e.g. `SHQ2` |
| 4 | 2 | u16 little | number of regions |
| 6 | 8·n | — | per region: `x`, `y`, `w`, `h` as u16 little, in luma samples |
| 6+8n | 4·n | — | per region: payload length as u32 little |
| … | … | bytes | per region: one complete SHQ payload of that rectangle |

Rectangles start on the 16-sample grid, lie inside the picture, and their width and height
are multiples of 16 except at the picture's right and bottom edges. The receiver pastes
each decoded rectangle into its reference picture at `(x, y)`, chroma keeping its
subsampling (`source: core/idn-open-protocol/src/regions.rs`, `paste`).

### 3.8 Bit order

All SHQ bit fields are packed **least-significant-bit first**: the first bit transmitted is
bit 0 of the byte, then bit 1, and so on. A multi-bit integer field is transmitted with its
least significant bit first. A Huffman code is transmitted in the order written: the
leftmost character of a code word in chapter 5 is the first bit on the wire, so the code
word's most significant bit goes first. The reference reader exposes both conventions on the
same stream (`source: core/idn-open-protocol/src/shq/bits.rs`, `peek`/`read`). A reader is
bounded by its chunk or slice: reading past the end is an error, while peeking past the end
reads zeros (`source: core/idn-open-protocol/src/shq/bits.rs`, `consume`, `peek`).

### 3.9 Rejection rules

A decoder must reject, not guess (`source: core/idn-open-protocol/src/shq/mod.rs`,
`DecodeError`):

| Condition | Error |
|---|---|
| a code or field crosses the end of its row chunk or slice | `Overrun` |
| twelve `0` bits where an AC code is expected | `BadAcCode` |
| AC scan index above 63 | `ScanOverrun` |
| skip run past the end of the row | `SkipOverrun` |
| chunk or slice sizes inconsistent with the payload | `BadSize` |
| payload too short for its geometry | `Truncated` |
| first byte not a valid quality | `BadFirstByte` |
| FourCC not one of the five | `BadFourcc` |
| `field_id` invalid for the variant | `BadFieldId` |
| zero width or height | `BadDimensions` |
| above the receiver's implementation limit | `TooLarge` |
| valid but unhandled layout (two-field legacy with odd height) | `Unsupported` |

## 4. Compression scheme (transform, quantisation, entropy coding, predictor, band/block structure)

### 4.1 Structure

A picture is a grid of `cols × rows` macroblocks, `cols = ceil(w/16)`,
`rows = ceil(h/16)`. A macroblock holds four 8×8 luma blocks and, per layout, one, two or
four 8×8 blocks of each chroma plane, plus four alpha blocks when the layout has alpha.
Blocks are coded in a fixed order — colour blocks first, then alpha blocks:

| Layout | Colour block order (plane, dx, dy within the macroblock) |
|---|---|
| `SHQ0` | Y(0,0), Y(8,0), Y(0,8), Y(8,8), Cb(0,0), Cr(0,0) |
| `SHQ2`, `SHQ7` | Y(0,0), Y(8,0), Y(0,8), Y(8,8), Cb(0,0), Cr(0,0), Cb(0,8), Cr(0,8) |
| `SHQ4`, `SHQ9` | Y(0,0), Y(8,0), Y(0,8), Y(8,8), then for each of the four 8×8 quadrants in the order (0,0), (0,8), (8,0), (8,8): Cb, Cr |
| any with alpha | alpha blocks A(0,0), A(8,0), A(0,8), A(8,8) |

Plane indices are 0 = Y, 1 = Cb, 2 = Cr, 3 = A. A macroblock's origin is `16·m`, `16·r` in
luma and alpha, and `cw·m`, `ch·r` in chroma with `(cw, ch)` from 2.2
(`source: core/idn-open-protocol/src/shq/mod.rs`, `Fourcc::blocks`; `.../shq/new_format.rs`,
`mb_origin`).

There is no vertical prediction and no state that crosses a macroblock row: the DC
predictors reset at the start of every row (4.5), which is why rows are independent units
and why the row chunk is the only bitstream-level partition. "Bands" in the implementation
are a decoder-side device for running several row groups in parallel; they have no wire
representation (`source: core/idn-open-protocol/src/shq/canvas.rs`, `Canvas::bands`).

Blocks that fall wholly or partly outside the visible picture are still coded, and the
decoder writes only the visible samples (`source: core/idn-open-protocol/src/shq/canvas.rs`,
`put_block`).

### 4.2 Transform

Each block is transformed with the separable 8×8 inverse DCT of [H262] Annex A, evaluated
in double precision (chapter 6.2). The forward transform is the matching DCT; a flat block
of value `v` has one non-zero coefficient, `F[0] = 8·v`, so the DC coefficient equals eight
times the block mean (`source: core/idn-open-protocol/src/shq/idct.rs`;
`source: core/idn-open-protocol/src/shq/encode/dct.rs`).

### 4.3 Quantisation

One quality value `Q` (1–99 for the new format, 50–99 for legacy) scales the AC
quantisation. With `s = 100 − Q`:

- dequantisation multiplier for AC coefficient at raster index `k` (k = 1..63):
  `M[k] = INTRA_QUANT[k] · s` (the MPEG-2 default intra matrix, chapter 5.6)
- dequantisation multiplier for DC: `M[0] = 16`, or `128` in short-DC mode

`source: core/idn-open-protocol/src/shq/block.rs`, `BlockCtx::new`.

Dequantisation, per coefficient, is a 16-bit wrap followed by an arithmetic shift:

```
f[k] = ((level[k] · M[k]) as i16) >> 4          (arithmetic shift, rounds toward −∞)
```

The DC coefficient enters the same formula, so `f[0] = (D · 16) >> 4 = D` in normal mode and
`f[0] = (D · 128) >> 4 = 8·D` in short-DC mode. The AC quantiser step is therefore
`M[k]/16 = INTRA_QUANT[k] · (100 − Q) / 16`, while the DC step is fixed at 1/8 of a sample
and does **not** scale with quality (`source: core/idn-open-protocol/src/shq/block.rs`,
`read`, `read_ac`).

The matching encoder rule, useful when checking a stream: levels are
`round_half_away_from_zero(F[k] · 16 / M[k])`, clamped so that `|level · M| ≤ 32767` and
`|level| ≤ 2047`; DC is `D = round(F[0])` clamped to 0..2047, or `D = round(F[0]/8)` clamped
to 0..255 in short-DC mode; a block with no AC uses a multiple of eight for `D` so that the
decoder's truncating fill reproduces it exactly
(`source: core/idn-open-protocol/src/shq/encode/blocks.rs`, `quantise`;
`.../encode/dct.rs`, `QTable`, `quant_levels`).

Short DC is a lossy DC shortcut that rounds the DC to whole samples; encoders use it only at
`Q ≤ 86` and only when the receiver advertised support, and never for high-precision
sources (`source: core/idn-open-protocol/src/shq/encode.rs`).

### 4.4 Scan order

AC coefficients are transmitted in MPEG-2 zigzag order (`alternate_scan = 0`); scan
position `i` selects raster index `8·v + u` from the table in 5.5
(`source: core/idn-open-protocol/src/shq/vlc.rs`, `ZIGZAG`).

### 4.5 DC prediction

Each plane has one predictor, and all four predictors are reset at the start of every
macroblock row to 1024, or to 128 in short-DC mode
(`source: core/idn-open-protocol/src/shq/block.rs`, `BlockCtx::reset`).

For every coded block (FULL or DC-only) the decoder reads a signed difference and updates
the predictor:

```
diff = read_dc_difference(component)      // see 4.6 and 5.2
pred[component] = (pred[component] − diff) as i16
D = pred[component]
```

REPEAT blocks consume no bits and leave the predictor unchanged
(`source: core/idn-open-protocol/src/shq/block.rs`, `read`). The predictor wraps to 16 bits;
alpha uses the luma DC table, i.e. the chroma tables apply only to plane indices 1 and 2
(`source: core/idn-open-protocol/src/shq/block.rs`, `read_dc_diff`).

### 4.6 DC difference coding

The absolute value's bit length `sz` (0 for a zero difference, otherwise
`floor(log2|diff|) + 1`, up to 11) selects a code from a per-component table (5.2). For
`sz > 0`, `sz` more bits follow, least significant bit first. The transmitted field maps
signed values like this:

```
v = <sz bits, LSB first>
if bit (sz − 1) of v is 1:  diff = v
else:                       diff = v − (2^sz − 1)
```

so a positive difference keeps the top bit set and a negative one is shifted down by
`2^sz − 1` (`source: core/idn-open-protocol/src/shq/block.rs`, `read_dc_diff`;
`source: core/idn-open-protocol/src/shq/encode/bitstream.rs`, `write_dc`).

### 4.7 AC coding

After the DC of a FULL block, AC symbols are read until an end-of-block code:

```
i = 0; any = false
loop:
  symbol = decode_ac_symbol()                 // 5.3, 5.4
  if symbol is EOB: return any
  if symbol is ESC:
     run   = read_bits(6)                     // 0..63
     level = read_bits(12) − 2048             // signed, −2048..2047
  else:
     (run, level) = table entry
     if next bit is 1: level = −level          // sign bit, 1 = negative
  i = i + run + 1
  if i > 63: error ScanOverrun
  k = ZIGZAG[i]                               // raster index
  f[k] = ((level · M[k]) as i16) >> 4
  any = true
```

`source: core/idn-open-protocol/src/shq/block.rs`, `read_ac`. A twelve-zero-bit prefix is
not a code at all and is an error (`BadAcCode`) (`source: core/idn-open-protocol/src/shq/vlc.rs`,
test `ac_table_covers_all_but_twelve_zeros`).

The escape form exists because the level table covers runs 0–31 and levels up to 40 only:
runs 32–62 and levels above the tabulated maximum must be escaped
(`source: core/idn-open-protocol/src/shq/ac_table.rs`; tests in
`.../shq/vlc.rs`, `max_level_per_run`).

### 4.8 Macroblock syntax (new format)

Rows are decoded from their own chunk; within a row the syntax is:

```
pred[0..3] = 1024 (or 128 with short DC)
m = 0
loop:
   run = skip_run(bounded by cols − m)                       // 5.1
   repeat run times: fill every block of the macroblock from its plane's predictor
   m = m + run
   if m == cols: done
   all_full = read_bit()                                    // 1 = every colour block FULL
   for each colour block b (in the order of 4.1):
        kind = all_full ? FULL : block_kind_prefix()        // 5.7
        decode block b with that kind
   if the layout has alpha:
        alpha_repeat = read_bit()
        for each alpha block:
             kind = alpha_repeat ? REPEAT : (all_full ? FULL : block_kind_prefix())
             decode block a with that kind
   m = m + 1
   if m == cols: done
```

`source: core/idn-open-protocol/src/shq/new_format.rs`, `decode_new_row`. A skipped
macroblock is coded with no bits at all; the decoder fills it from the current predictors,
which is exactly what the encoder verified before choosing to skip
(`source: core/idn-open-protocol/src/shq/encode.rs`, the `skippable` test).

### 4.9 What each block kind means

| Kind | Bits on the wire | Reconstruction |
|---|---|---|
| FULL | kind prefix + DC difference + AC symbols up to EOB | full block: DC and AC dequantised, inverse DCT |
| DC-only | kind prefix + DC difference | every sample replaced by the predictor's value (chapter 6.3) |
| REPEAT | kind prefix only | every sample replaced by the predictor's value; predictor unchanged |
| (skipped macroblock) | nothing | as REPEAT for every block of the macroblock |

`source: core/idn-open-protocol/src/shq/block.rs`, `read`, `block`.

### 4.10 Legacy syntax

The legacy format has no macroblock-level syntax: every macroblock is coded, every block is
FULL, there are no skip runs, no block kinds, no alpha switch and no high-precision flag.
Each block is DC difference followed by AC symbols and EOB, with the predictors reset at
each row of each slice (`source: core/idn-open-protocol/src/shq/legacy.rs`,
`decode_legacy_mb`, `decode_legacy_field`).

### 4.11 Precision mode (decoder option, not a bitstream feature)

When the wrapper's high-precision bit is set, a decoder may additionally reconstruct each
sample with three fraction bits: the same inverse DCT sums, scaled by eight, rounded and
clamped to 0..2047, then shifted left by five. Blocks without AC do not go through the
transform; their 16-bit fill is `clamp(pred, 0, 255) << 8` in short-DC mode and
`clamp(pred, 0, 2047) << 5` otherwise (`source: core/idn-open-protocol/src/shq/block.rs`,
`fill_hi`; `.../shq/idct.rs`, `idct_8x8_hi`).

The half-size decode of the reference implementation (each 8×8 block reconstructed as 4×4
from its four lowest frequencies) is explicitly *not* part of the specified reconstruction
and must not be used for conformance (`source: core/idn-open-protocol/src/shq/idct.rs`,
`idct_half`).

## 5. Bitstream tables (quantisation, scan order, codes) wherever the source exposes them

All code words below are written in transmission order: the leftmost character is the first
bit on the wire.

### 5.1 Skip-run codes (`SKIPRUN`)

A run is a sequence of `00000` groups worth 31 macroblocks each, terminated by a shorter
code:

```
total = 0
loop:
  k = 0
  while k < 5 and the next bit is 0: k = k + 1
  if k == 5: total = total + 31; continue
  total = total + (2^k − 1) + <k bits, LSB first>
  return total
```

The decoder bounds the run by the macroblocks remaining in the row. Note that a run is
never terminated by a bare `00000`: the shortest terminator is `1` (a run of zero)
(`source: core/idn-open-protocol/src/shq/new_format.rs`, `read_skip_run`;
`source: core/idn-open-protocol/src/shq/encode/bitstream.rs`, `write_skiprun`).

| Run | Code | Run | Code | Run | Code |
|---:|---|---:|---|---:|---|
| 0 | `1` | 5 | `00101` | 31 | `00000` `1` |
| 1 | `010` | 6 | `00111` | 32 | `00000` `010` |
| 2 | `011` | 7 | `0001000` | 62 | `00000` `00000` `1` |
| 3 | `00100` | 30 | `000011111` | 64 | `00000` `00000` `011` |
| 4 | `00110` | | | | |

Examples 0–7, 30, 31, 32, 62 and 64 are asserted by the encoder's own tests
(`source: core/idn-open-protocol/src/shq/encode/tests.rs`, `skiprun_codes`).

### 5.2 DC size codes

`sz` 0..11, indexed by the bit length of the absolute difference
(`source: core/idn-open-protocol/src/shq/vlc.rs`, `DC_LUMA`, `DC_CHROMA`).

| `sz` | Luma (planes 0 and 3) | Chroma (planes 1, 2) |
|---:|---|---|
| 0 | `100` | `00` |
| 1 | `00` | `01` |
| 2 | `01` | `10` |
| 3 | `101` | `110` |
| 4 | `110` | `1110` |
| 5 | `1110` | `11110` |
| 6 | `11110` | `111110` |
| 7 | `111110` | `1111110` |
| 8 | `1111110` | `11111110` |
| 9 | `11111110` | `111111110` |
| 10 | `111111110` | `1111111110` |
| 11 | `111111111` | `1111111111` |

The luma table is at most 9 bits, the chroma table at most 10, which is why the reference
reads them through a 10-bit lookup (`source: core/idn-open-protocol/src/shq/vlc.rs`,
`DcLut = Lut<u8, 10>`).

### 5.3 End-of-block and escape

| Symbol | Code | Followed by |
|---|---|---|
| EOB | `0110` | nothing |
| ESC | `000001` | 6-bit run (LSB first), then 12-bit `level + 2048` (LSB first) |

`source: core/idn-open-protocol/src/shq/ac_table.rs`, `EOB_CODE`, `ESC_CODE`;
`source: core/idn-open-protocol/src/shq/encode/bitstream.rs`, `ESC`.

Note that the escape carries the sign inside its 12-bit field, so no separate sign bit
follows an escape.

### 5.4 AC run/level codes

121 entries, ordered by run and then by level. A sign bit follows every entry in this table
(1 = negative). Runs 17–31 have level 1 only; runs 32 and above must use ESC. The longest
code is 16 bits (`source: core/idn-open-protocol/src/shq/ac_table.rs`, `AC_CODES`).

| Run | \|Level\| | Code |
|---:|---:|---|
| 0 | 1 | 10 |
| 0 | 2 | 110 |
| 0 | 3 | 0111 |
| 0 | 4 | 11100 |
| 0 | 5 | 11101 |
| 0 | 6 | 000101 |
| 0 | 7 | 000100 |
| 0 | 8 | 1111011 |
| 0 | 9 | 1111100 |
| 0 | 10 | 00100011 |
| 0 | 11 | 00100010 |
| 0 | 12 | 11111010 |
| 0 | 13 | 11111011 |
| 0 | 14 | 11111110 |
| 0 | 15 | 11111111 |
| 0 | 16 | 00000000011111 |
| 0 | 17 | 00000000011110 |
| 0 | 18 | 00000000011101 |
| 0 | 19 | 00000000011100 |
| 0 | 20 | 00000000011011 |
| 0 | 21 | 00000000011010 |
| 0 | 22 | 00000000011001 |
| 0 | 23 | 00000000011000 |
| 0 | 24 | 00000000010111 |
| 0 | 25 | 00000000010110 |
| 0 | 26 | 00000000010101 |
| 0 | 27 | 00000000010100 |
| 0 | 28 | 00000000010011 |
| 0 | 29 | 00000000010010 |
| 0 | 30 | 00000000010001 |
| 0 | 31 | 00000000010000 |
| 0 | 32 | 000000000011000 |
| 0 | 33 | 000000000010111 |
| 0 | 34 | 000000000010110 |
| 0 | 35 | 000000000010101 |
| 0 | 36 | 000000000010100 |
| 0 | 37 | 000000000010011 |
| 0 | 38 | 000000000010010 |
| 0 | 39 | 000000000010001 |
| 0 | 40 | 000000000010000 |
| 1 | 1 | 010 |
| 1 | 2 | 00110 |
| 1 | 3 | 1111001 |
| 1 | 4 | 00100111 |
| 1 | 5 | 00100000 |
| 1 | 6 | 0000000010110 |
| 1 | 7 | 0000000010101 |
| 1 | 8 | 000000000011111 |
| 1 | 9 | 000000000011110 |
| 1 | 10 | 000000000011101 |
| 1 | 11 | 000000000011100 |
| 1 | 12 | 000000000011011 |
| 1 | 13 | 000000000011010 |
| 1 | 14 | 000000000011001 |
| 1 | 15 | 0000000000010011 |
| 1 | 16 | 0000000000010010 |
| 1 | 17 | 0000000000010001 |
| 1 | 18 | 0000000000010000 |
| 1 | 19 | 0000000011000 |
| 1 | 20 | 0000000010111 |
| 2 | 1 | 00101 |
| 2 | 2 | 0000111 |
| 2 | 3 | 11111100 |
| 2 | 4 | 0000001100 |
| 2 | 5 | 0000000010100 |
| 2 | 6 | 000000011000 |
| 2 | 7 | 000000010100 |
| 2 | 8 | 000000010011 |
| 2 | 9 | 000000010000 |
| 2 | 10 | 0000000011010 |
| 2 | 11 | 0000000011001 |
| 3 | 1 | 00111 |
| 3 | 2 | 00100110 |
| 3 | 3 | 000000011100 |
| 3 | 4 | 0000000010011 |
| 3 | 5 | 000000011011 |
| 4 | 1 | 000110 |
| 4 | 2 | 11111101 |
| 4 | 3 | 000000010010 |
| 4 | 4 | 000000011101 |
| 5 | 1 | 000111 |
| 5 | 2 | 000000100 |
| 5 | 3 | 0000000010010 |
| 6 | 1 | 0000110 |
| 6 | 2 | 000000011110 |
| 6 | 3 | 0000000000010100 |
| 7 | 1 | 0000100 |
| 7 | 2 | 000000010101 |
| 8 | 1 | 0000101 |
| 8 | 2 | 000000010001 |
| 9 | 1 | 1111000 |
| 9 | 2 | 0000000010001 |
| 10 | 1 | 1111010 |
| 10 | 2 | 0000000010000 |
| 11 | 1 | 00100001 |
| 11 | 2 | 0000000000011010 |
| 12 | 1 | 00100101 |
| 12 | 2 | 0000000000011001 |
| 13 | 1 | 00100100 |
| 13 | 2 | 0000000000011000 |
| 14 | 1 | 000000101 |
| 14 | 2 | 0000000000010111 |
| 15 | 1 | 000000111 |
| 15 | 2 | 0000000000010110 |
| 16 | 1 | 0000001101 |
| 16 | 2 | 0000000000010101 |
| 17 | 1 | 000000011111 |
| 18 | 1 | 000000011010 |
| 19 | 1 | 000000011001 |
| 20 | 1 | 000000010111 |
| 21 | 1 | 000000010110 |
| 22 | 1 | 0000000011111 |
| 23 | 1 | 0000000011110 |
| 24 | 1 | 0000000011101 |
| 25 | 1 | 0000000011100 |
| 26 | 1 | 0000000011011 |
| 27 | 1 | 0000000000011111 |
| 28 | 1 | 0000000000011110 |
| 29 | 1 | 0000000000011101 |
| 30 | 1 | 0000000000011100 |
| 31 | 1 | 0000000000011011 |

**Integrity check for a transcription.** Concatenating the 121 lines as `run level code`
followed by a newline each, then `EOB 0110` and `ESC 000001` likewise, gives exactly 2101
bytes whose SHA-256 must be
`f6f052416b0a12fbfe509c22c8047548bfba0c0badc33170af943a7fc54f50b1`
(`source: core/idn-open-protocol/src/shq/vlc.rs`, test `ac_table_hash_matches_spec`). Use it
before trusting a re-typed table.

### 5.5 Scan order (scan position → raster index `8·v + u`)

| i | k | i | k | i | k | i | k |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 0 | 16 | 12 | 32 | 35 | 48 | 58 |
| 1 | 1 | 17 | 19 | 33 | 42 | 49 | 59 |
| 2 | 8 | 18 | 26 | 34 | 49 | 50 | 52 |
| 3 | 16 | 19 | 33 | 35 | 56 | 51 | 45 |
| 4 | 9 | 20 | 40 | 36 | 57 | 52 | 38 |
| 5 | 2 | 21 | 48 | 37 | 50 | 53 | 31 |
| 6 | 3 | 22 | 41 | 38 | 43 | 54 | 39 |
| 7 | 10 | 23 | 34 | 39 | 36 | 55 | 46 |
| 8 | 17 | 24 | 27 | 40 | 29 | 56 | 53 |
| 9 | 24 | 25 | 20 | 41 | 22 | 57 | 60 |
| 10 | 32 | 26 | 13 | 42 | 15 | 58 | 61 |
| 11 | 25 | 27 | 6 | 43 | 23 | 59 | 54 |
| 12 | 18 | 28 | 7 | 44 | 30 | 60 | 47 |
| 13 | 11 | 29 | 14 | 45 | 37 | 61 | 55 |
| 14 | 4 | 30 | 21 | 46 | 44 | 62 | 62 |
| 15 | 5 | 31 | 28 | 47 | 51 | 63 | 63 |

Flattened, the mapping is
`0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63`
(`source: core/idn-open-protocol/src/shq/vlc.rs`, `ZIGZAG`).

### 5.6 Intra quantisation matrix (raster order, index `8·v + u`)

Rows are `v = 0..7`, columns `u = 0..7`:

| v\u | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 8 | 16 | 19 | 22 | 26 | 27 | 29 | 34 |
| 1 | 16 | 16 | 22 | 24 | 27 | 29 | 34 | 37 |
| 2 | 19 | 22 | 26 | 27 | 29 | 34 | 34 | 38 |
| 3 | 22 | 22 | 26 | 27 | 29 | 34 | 37 | 40 |
| 4 | 22 | 26 | 27 | 29 | 32 | 35 | 40 | 48 |
| 5 | 26 | 27 | 29 | 32 | 35 | 40 | 48 | 58 |
| 6 | 26 | 27 | 29 | 34 | 38 | 46 | 56 | 69 |
| 7 | 27 | 29 | 35 | 38 | 46 | 56 | 69 | 83 |

`source: core/idn-open-protocol/src/shq/vlc.rs`, `INTRA_QUANT`. Entry 0 is 8 but is never
used: `M[0]` is set separately (4.3).

### 5.7 Macroblock and block-kind codes

| Syntax element | Code | Meaning |
|---|---|---|
| mode bit | `0` | per-block kinds follow |
| mode bit | `1` | every colour block is FULL; no kind bits for colour |
| kind prefix | `0` | FULL (DC difference and AC follow) |
| kind prefix | `10` | REPEAT (nothing follows) |
| kind prefix | `11` | DC-only (DC difference follows) |
| alpha switch | `1` | every alpha block is REPEAT |
| alpha switch | `0` | alpha blocks follow, each with a kind prefix unless the mode bit was 1 |

`source: core/idn-open-protocol/src/shq/new_format.rs`, `decode_new_row` and `kind_for`;
`source: core/idn-open-protocol/src/shq/encode/bitstream.rs`, `write_mb_compact`.

## 6. The decoder's exact arithmetic (rounding, clamping, colour conversion)

The following is defined by the reference decoder. Every step that could round differently
is called out; chapter 7.3 lists where a decoder may legitimately differ.

### 6.1 Dequantisation

For coefficient index `k` (raster order):

```
m = INTRA_QUANT[k] · (100 − Q)     for k = 1..63
m = 16                             for k = 0, normal DC
m = 128                            for k = 0, short DC
t = level · m                      computed in at least 32-bit signed
f[k] = (i16)t >> 4                 truncate to 16 bits, then arithmetic shift right 4
```

The 16-bit truncation is observable: with `m = 128` and `|level| > 255`, `(level · 128)`
no longer fits and wraps before the shift. Encoders keep `|level · m| ≤ 32767`, so a
conforming stream never triggers the wrap, but a bit-exact decoder must still implement
truncation-then-shift rather than a division (`source: core/idn-open-protocol/src/shq/block.rs`,
`read`, `read_ac`). Note also that `>> 4` is a floor, not a round-to-nearest.

### 6.2 Inverse DCT

`f` is the dequantised block in raster order (`8·v + u`), `out` the reconstructed samples
(`8·y + x`). The transform is separable, evaluated in IEEE-754 double with the basis

```
B[x][u] = C(u)/2 · cos((2x + 1)·u·π/16),   C(0) = 1/√2,  C(u) = 1 otherwise
```

For reference, nine decimals (the exact constants must be obtained by evaluating that
expression in double precision, not by truncating this table):

| x | u=0 | u=1 | u=2 | u=3 | u=4 | u=5 | u=6 | u=7 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 0.353553391 | 0.490392640 | 0.461939766 | 0.415734806 | 0.353553391 | 0.277785117 | 0.191341716 | 0.097545161 |
| 1 | 0.353553391 | 0.415734806 | 0.191341716 | −0.097545161 | −0.353553391 | −0.490392640 | −0.461939766 | −0.277785117 |
| 2 | 0.353553391 | 0.277785117 | −0.191341716 | −0.490392640 | −0.353553391 | 0.097545161 | 0.461939766 | 0.415734806 |
| 3 | 0.353553391 | 0.097545161 | −0.461939766 | −0.277785117 | 0.353553391 | 0.415734806 | −0.191341716 | −0.490392640 |
| 4 | 0.353553391 | −0.097545161 | −0.461939766 | 0.277785117 | 0.353553391 | −0.415734806 | −0.191341716 | 0.490392640 |
| 5 | 0.353553391 | −0.277785117 | −0.191341716 | 0.490392640 | −0.353553391 | −0.097545161 | 0.461939766 | −0.415734806 |
| 6 | 0.353553391 | −0.415734806 | 0.191341716 | 0.097545161 | −0.353553391 | 0.490392640 | −0.461939766 | 0.277785117 |
| 7 | 0.353553391 | −0.490392640 | 0.461939766 | −0.415734806 | 0.353553391 | −0.277785117 | 0.191341716 | −0.097545161 |

Two passes, rows first:

```
for v in 0..7 whose row f[8v .. 8v+7] is not all zero:
    for u in 0..7 in increasing order, where f[8v+u] != 0:
        for x in 0..7:   tmp[v][x] += B[x][u] · (double)f[8v + u]
for y in 0..7:
    s[x] = 0
    for v in increasing order, where row v was not skipped:
        for x in 0..7:   s[x] += B[y][v] · tmp[v][x]
    out[8y + x] = round_half_up(clamp(s[x], 0, 255))
    hi[8y + x]  = round_half_up(clamp(8·s[x], 0, 2047)) << 5     // precision mode only
```

`source: core/idn-open-protocol/src/shq/idct.rs`, `idct_inner`, `idct_8x8_hi`.

Definitions used above:

- `clamp(v, lo, hi)` clamps in floating point **before** rounding.
- `round_half_up(v) = floor(v) + (1 if v − floor(v) ≥ 0.5 else 0)` on the clamped,
  non-negative value; this is the same as "round half away from zero" for non-negative
  inputs, and is bit-identical to `v.round().clamp(0.0, max)`
  (`source: core/idn-open-protocol/src/shq/idct.rs`, `round_clamped`).
- All-zero rows are skipped, and a zero coefficient contributes no term. Both are exact
  transformations of the full sum in double precision, so they do not change any result.
- The vectorised (AVX2) paths perform the same operations in the same order, and the
  implementation asserts identical results, with two documented exceptions: the
  single-precision variant, which differs by at most one step on roughly 3 samples in
  10 000, and a "dense row" shortcut that takes all eight terms including exact zeros
  (`source: core/idn-open-protocol/src/shq/idct.rs`, `dispatch`, `idct_avx2`,
  `idct_avx2_f32`).

Consequence to keep in mind: **the summation order is part of the arithmetic**. Summing the
eight products of a row in a different order can, for a sum that lands within one unit in
the last place of a `.5` boundary, change the rounded sample by one. A conforming decoder
should accumulate in the same order: increasing `u` within a row, then increasing `v`
across rows.

### 6.3 Blocks without AC

A DC-only block, a REPEAT block and every block of a skipped macroblock are filled, not
transformed:

```
D = pred[plane]                                   // after the DC update, if any
if short_dc:  value = clamp(D, 0, 255)
else:         value = min(255, max(0, D) >> 3)     // floor after clamping negatives to 0
```

`source: core/idn-open-protocol/src/shq/block.rs`, `fill`. The reference notes that a
negative predictor is implementation-defined, which is a real gap (chapter 8.3). In
precision mode the fill value is `clamp(D,0,255) << 8` (short DC) or
`clamp(D,0,2047) << 5` (`source: core/idn-open-protocol/src/shq/block.rs`, `fill_hi`).

A block whose DC is `1024` alone reconstructs to `128` (`F[0] = 1024`, sample `= 1024/8`),
which is how a skipped macroblock in a fresh row becomes mid-grey
(`source: core/idn-open-protocol/src/shq/idct.rs`, test `dc_only_mid_grey`).

### 6.4 Plane sample placement

For a block whose macroblock origin in plane `pl` is `(x0, y0)` and whose offset within the
macroblock is `(dx, dy)`, the samples are written at `(x0 + dx, y0 + dy)`. If the plane is
only as wide as the picture (the usual case for new-format pictures), a block at the right
edge writes only `min(8, width − x)` samples per row and a block entirely past the edge
writes nothing; rows past the plane's height are never written because the padded plane is
`16·rows` tall (`source: core/idn-open-protocol/src/shq/canvas.rs`, `put_block`).

### 6.5 Precision mode

Covered in 4.11: same sums, scaled by eight, clamped to 0..2047, rounded half up, then
shifted left five. An 8-bit value `v` corresponds to `v << 5` in this representation, not
`v << 8`; the `<< 8` form appears only in the short-DC fill of a block without AC
(`source: core/idn-open-protocol/src/shq/mod.rs`, `Plane16`; `.../shq/idct.rs`,
`idct_8x8_hi`).

### 6.6 Colour conversion to RGB (display path)

The reference display conversion is fixed point with 16 fractional bits. With `(Kr, Kb)`
from the matrix, `Kg = 1 − Kr − Kb`, and, for limited range, `ys = 255/219`,
`cs = 255/224`, `yo = 16`; for full range `ys = cs = 1`, `yo = 0`:

```
ky    = round(ys · 65536)
kcr_r = round(2·(1 − Kr) · cs · 65536)
kcb_g = round(−2·(1 − Kb)·Kb/Kg · cs · 65536)
kcr_g = round(−2·(1 − Kr)·Kr/Kg · cs · 65536)
kcb_b = round(2·(1 − Kb) · cs · 65536)

yv = (Y − yo) · ky
R  = clamp((yv + kcr_r·(Cr − 128) + 32768) >> 16, 0, 255)
G  = clamp((yv + kcb_g·(Cb − 128) + kcr_g·(Cr − 128) + 32768) >> 16, 0, 255)
B  = clamp((yv + kcb_b·(Cb − 128) + 32768) >> 16, 0, 255)
```

`source: core/idn-open-protocol/src/color.rs`, `planes_to_rgba_into` and `colour_row`. The
`+ 32768` is added to the whole sum before the shift, so the rounding is applied to the
summed value, not to the individual terms, and the shift is an arithmetic shift of a signed
value.

Chroma placement: each chroma sample is used for `sx = ceil(width / chroma_width)` pixels
horizontally and for `sy = ceil(height / chroma_height)` lines vertically, taking
`cy = min(y / sy, chroma_height − 1)`, i.e. replication with no interpolation
(`source: core/idn-open-protocol/src/color.rs`, `colour_row`, `planes_to_rgba_into`). For
4:2:2 `sx = 2, sy = 1`; for 4:2:0 `sx = 2, sy = 2`; for 4:4:4 `sx = sy = 1`.

Alpha, when present and requested:

```
premultiply:   c = (c · a + 127) / 255
unpremultiply: c = min(255, (c · 255 + a/2) / a), and 0 when a == 0
```

`source: core/idn-open-protocol/src/color.rs`, `alpha_row`.

A decoder that stops at Y′CbCr planes needs none of 6.6; a renderer that starts from them
does, and 6.6 is what makes two independent renderers agree bit for bit.

## 7. The encoder's freedom (what a decoder must not depend on)

### 7.1 Syntax choices that carry no information

| Freedom | Decoder must not assume |
|---|---|
| mode bit, block kinds, skip runs | that a macroblock is coded at all, that a block is FULL, or that any particular macroblock uses mode 0 or 1 |
| escape versus direct AC codes | any particular encoding of a run/level pair; the same coefficient can arrive as `ESC` or as a table code when both exist |
| which blocks are skipped | that a skipped macroblock equals its neighbours, or that skips only occur in flat areas |
| per-row chunk length | equal chunk sizes, or any relation between a chunk's size and the row's content |
| zero padding to a byte at the end of a chunk | that padding bits are zero, or that no bytes follow the last used bit inside a chunk |
| the four trailer bytes after the last chunk, and the trailer after legacy slices | anything about their value; the reference decoder never reads them |
| wrapper bytes 1–5 (width, height, layout digit) | that they agree with the extension header; the decoder takes geometry and FourCC from the extension header |
| alpha switch | that the alpha plane is constant, or that alpha blocks are coded when the switch says REPEAT |

`source: core/idn-open-protocol/src/shq/new_format.rs`; `.../shq/encode/bitstream.rs`;
`.../shq/block.rs`; `.../shq/new_format.rs` (the wrapper is only partly read).

### 7.2 Sample values the encoder may choose

The syntax defines a space of valid `(D, levels)` sequences, not one encoding of a picture.
Two encoders given identical samples may emit different DC values and different levels, and
both are valid. A decoder must therefore:

- never infer a value from a neighbouring block, from the previous picture, or from the
  quality byte — only from the decoded predictor chain and the transmitted levels;
- accept any `D` in 0..2047 (normal) or 0..255 (short DC), any AC level within the tabulated
  or escaped range, and any pattern of AC presence;
- accept `Q` 1..99 in a new-format payload without assuming a particular quantiser was
  used, since the dequantisation is fully determined by `Q` anyway (4.3);
- accept any of the five FourCCs at any legal size, in either variant
  (`source: core/idn-open-protocol/src/shq/encode.rs`, `EncodeOptions`, `check_input`).

The reference encoder's own choices (all-blocks-FULL mode as a fallback, short DC only at
`Q ≤ 86` and only with receiver support, `8·round(...)` for blocks without AC, edge
replication for partial blocks) are encoder policy, not constraints on a decoder
(`source: core/idn-open-protocol/src/shq/encode.rs`;
`.../shq/encode/blocks.rs`, `block`, `quantise`).

### 7.3 Arithmetic where implementations may legitimately differ

- **Single precision.** The reference offers an f32 inverse DCT that differs from the
  double-precision result by at most one step, on about 3 samples in 10 000, never more
  (`source: core/idn-open-protocol/src/shq/idct.rs`, `Precision::F32` and test
  `f32_is_at_most_one_step_off`). It is a performance option, not a conformance claim.
- **Summation order** in the inverse DCT (6.2): a decoder that reorders the eight products
  of a pass may disagree on exact ties.
- **Half-size reconstruction** and any other downscaling is outside the specified
  reconstruction; the half-size path is documented as such
  (`source: core/idn-open-protocol/src/shq/idct.rs`, `idct_half`).
- **Display conversion** (6.6) is a reference rendering, not part of the picture's
  definition; a decoder that outputs Y′CbCr planes need not implement it, but a
  pixel-comparison harness must use the same conversion on both sides.

## 8. Open questions

1. **No normative text.** The specification chapter this codec belongs to is not published
   (`source: README.md`), and the implementation is described as clean-room work from
   public documentation and black-box testing. Everything here is therefore a
   reconstruction of *one confirmed-compatible implementation*, not of the standard. Where
   the two differ, this document is wrong.
2. **Does the wrapper have to agree with the extension header?** The decoder ignores the
   payload's width, height and layout digit, and uses the extension header. Whether a real
   sender ever makes them disagree — and what a receiver should then do — is untested.
3. **Negative DC predictors.** The reference states that a negative predictor is
   implementation-defined and uses 0 when filling a block without AC
   (`source: core/idn-open-protocol/src/shq/block.rs`, `fill`). A stream whose predictor
   chain goes negative therefore has no agreed meaning for DC-only and REPEAT blocks. It is
   unknown whether the normative rule is a clamp at zero, a wrap, or a prohibition on
   encoders.
4. **Two-field legacy payloads.** The two-field branch is annotated "unverified" in the
   source, requires an even height, and is chosen by a heuristic (`offset == 4` or
   `offset == len − 4` means one field). Whether field-interleaved legacy streams really
   carry two complete 4-slice fields, and how the second field's trailer is delimited, is
   unconfirmed (`source: core/idn-open-protocol/src/shq/legacy.rs`).
5. **The four trailer bytes.** Neither variant checks them; their meaning is unknown.
6. **`field_id == 3`.** The media layer accepts it; the new format rejects it. What a
   `field_id` of 3 was meant to express is unknown.
7. **Byte 6 bits 3–7 and byte 7 of the wrapper** are written as zero and not inspected;
   whether any sender puts something there is unknown.
8. **The 16-bit truncation in dequantisation** is what the reference does; whether the
   standard defines dequantisation as an exact division for out-of-range levels (which a
   conforming encoder never produces) cannot be settled from the code.
9. **IDCT tie rounding.** The reference rounds half up after clamping in double precision.
   Whether the standard forbids different summation orders, or allows a one-step tolerance
   on ties, is not stated anywhere in the repository; the conformance vectors accept ±1
   only inside blocks that have AC (chapter 9), which hints that the tolerance is intended
   to cover exactly this.
10. **Precision-mode values.** The three-fraction-bit planes are described as a decoder
    output option; whether the normative definition of those samples is the one in 6.2/4.11
    (in particular the `<< 5` scale and the `<< 8` short-DC fill) is unconfirmed.
11. **Chroma siting.** `pair-average` is declared as the default, but the wire carries no
    per-sample siting, and the reference renderer replicates chroma horizontally and
    vertically. Whether `left` or `cb-left-cr-right` change only the label or also the
    expected reconstruction is unknown.
12. **Legacy quality range.** The encoder clamps legacy quality to 50–99 and the decoder
    accepts exactly that range; whether real legacy senders used the full byte range is
    unknown.

## 9. Verification plan: how to prove the decoder correct

Conformance is decided by comparing reconstructed samples with a reference decode of the
same bytes. State the metric and the tolerance, and apply them in this order.

### 9.1 Byte-exact structural checks (no tolerance)

1. Parse the frame header, extension header and payload; the FourCC must be one of the five
   and the geometry must match the reference. The decoded `Q` must equal the value recorded
   for the vector (the reference test asserts this).
2. The plane count, each plane's width and height, and the total byte count must match the
   reference exactly (`source: core/idn-open-protocol/tests/all/shq_vectors.rs`).
3. The per-sample AC mask must match exactly: one byte per sample, 1 where the sample came
   from a block reconstructed by the inverse DCT (a block that carried AC), 0 otherwise
   (`source: core/idn-open-protocol/tests/vectors/shq/vectors.json`, `acmask_layout`). The
   mask is produced by a hidden decoder entry point used only for conformance
   (`source: core/idn-open-protocol/src/shq/mod.rs`, `decode_with_ac_mask`). This check is
   what proves the *syntax* was parsed correctly, independently of any arithmetic.

### 9.2 Sample-exact comparison, with the published tolerance

Compare the decoder's concatenated planes against the reference planes, sample by sample,
as the reference test does (`source: core/idn-open-protocol/tests/all/shq_vectors.rs`):

| Sample class | Metric | Tolerance |
|---|---|---|
| mask = 0 (no AC in the block) | per-sample absolute difference | **must be 0** for every sample |
| mask = 1 (block had AC) | per-sample absolute difference | **at most 1**; count and report the number of such samples |
| any | SHA-256 of a plane, or of the whole picture | matches only if that decode is byte-exact; expect exact matches wherever no block carries AC |

A decoder that passes the mask check and the exact check on non-AC samples, with at most
one step of error inside AC blocks, is conformant to the same degree as the reference
implementation. Report three numbers per vector: count of non-zero differences where
mask = 0 (must be 0), count of differences of exactly 1 where mask = 1, count of
differences greater than 1 anywhere (must be 0).

If a continuous metric is wanted as well: with `N` samples, mean absolute error and PSNR
`10·log10(255²·N / Σd²)`. When no byte-exact reference planes exist (for example for a
fresh capture), use "no sample off by more than one step, and PSNR ≥ 60 dB" as the
acceptance gate; that corresponds to fewer than about 6 % of the samples differing by one,
which is a much weaker claim than 9.2 and must not be used where reference planes exist. On
the flat vector, whose blocks never carry AC, the correct decode is exact and the PSNR
against the reference planes is infinite.

### 9.3 The published vectors

Eight vectors ship with the library, each with payload, reference planes and AC mask, all
listed in a manifest with SHA-256 digests and per-vector coverage counts
(`source: core/idn-open-protocol/tests/vectors/shq/vectors.json`,
`source: core/idn-open-protocol/tests/vectors/shq/SHA256SUMS`). Between them they cover the
cases a decoder most often gets wrong:

| Vector | Layout / size | What it pins down |
|---|---|---|
| `v1-new-shq2-flat-64x16` | SHQ2, 64×16, Q98 | all four macroblocks skipped, predictors at 1024 → every sample 128; no AC anywhere, so exact |
| `v2-new-shq2-ramp-64x16` | SHQ2, 64×16, Q98 | mode 0, 16 FULL and 16 REPEAT blocks, 16 escapes |
| `v3-new-shq2-bars-128x32` | SHQ2, 128×32, Q98 | mode 0 only, 44 DC-only and 84 REPEAT blocks, no AC |
| `v4-legacy-shq2-ramp-64x16` | SHQ2, 64×16, Q98 | legacy syntax, 32 FULL blocks, 16 escapes, same picture as v2 |
| `v5-new-shq7-alpha255-64x16` | SHQ7, 64×16, Q98 | alpha plane present, three alpha-switch repeats |
| `v6-new-shq2-shortdc-q52-128x64` | SHQ2, 128×64, Q52 | short-DC mode, mode 1, 256 FULL blocks |
| `v7-new-shq0-420-128x64` | SHQ0, 128×64, Q98 | 4:2:0 geometry, mode 1, 192 FULL blocks, 335 escapes |
| `v8-legacy-shq2-noise-q98-128x64` | SHQ2, 128×64, Q98 | legacy, 256 FULL blocks, 607 escapes |

Practical notes from the same sources: vector `v2` re-encoded must decode to more than
50 dB PSNR against its source picture, and the encoder's own round trips must stay above
45 dB at Q98, 32 dB at Q70 and 28 dB at Q52
(`source: core/idn-open-protocol/src/shq/encode/tests.rs`, `vector_v2_picture_reencodes_close`,
`roundtrips_all_formats_and_geometries`). Those thresholds are for encoder quality, not for
decoder conformance.

### 9.4 Robustness

Corrupted payloads must either decode or be rejected with an error — never crash, never
read out of bounds. The reference fuzzes each vector 3000 times (truncation, single-bit
flips, byte replacement, appended bytes) and also perturbs the declared width and
`field_id` (`source: core/idn-open-protocol/tests/all/shq_vectors.rs`,
`mutated_vectors_never_panic`). A decoder should reproduce that class of test, with the same
requirement: no panic and bounded memory.

### 9.5 For captures without reference planes

When the only evidence is a capture from a commercial sender:

1. decode with two independently written implementations (or one implementation and a
   second arithmetic path, e.g. double-precision versus an independently coded transform);
2. require exact agreement on samples whose block carried no AC, and at most one step
   elsewhere;
3. additionally record the maximum and mean absolute difference over the whole picture,
   and the number of differing samples as a fraction of the total; a fraction above 0.1 %
   means a real bug rather than a rounding tie;
4. repeat on at least one stream per FourCC, one field-coded stream, one short-DC stream and
   one high-precision stream, since those select different code paths in every decoder.

## 10. Sources

The table below is the evidence base this document was written from: the public
repository `ADC-Industries/idn-open-protocol`, branch `main`, fetched as raw files
while writing this document.

The implementation this workspace builds is not that repository: it lives in the
separate [`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate, pinned to an
exact commit in `crates/avconduit-relay/Cargo.toml`. Its `src/lib.rs` holds the
decoder entry points and the picture types, `src/wire.rs` the layouts and field
positions, `src/block.rs` the block syntax, `src/tables.rs` the bitstream tables and
`src/encode.rs` the encoder. Every path below cites the reference implementation the
specification was derived from, not the code this workspace builds.

| Path | Used for |
|---|---|
| `README.md` | the specification this codec belongs to is published separately and not yet available |
| `core/idn-open-protocol/src/frame.rs` | 12-byte frame header, message kinds, scrambling bit |
| `core/idn-open-protocol/src/media.rs` | 56-byte video extension header and its field offsets |
| `core/idn-open-protocol/src/ext.rs` | colour description (`ColorInfo`), `ndi_color_info` / `x_idn_color` |
| `core/idn-open-protocol/src/color.rs` | RGBA↔Y′CbCr conversion, range and matrix coefficients, display conversion |
| `core/idn-open-protocol/src/codec.rs` | the separate hardware-codec path (out of scope) |
| `core/idn-open-protocol/src/hx.rs` | 44-byte compressed-packet header (out of scope, disambiguation) |
| `core/idn-open-protocol/src/sender.rs` | how pictures are sent, metadata limit, FourCC bytes |
| `core/idn-open-protocol/src/scale.rs` | scaling of planes (out of scope, no wire format) |
| `core/idn-open-protocol/src/regions.rs` | changed-region payload container, rectangle grid |
| `core/idn-open-protocol/src/shq/mod.rs` | FourCC layouts, limits, variants, decoder entry points, error set |
| `core/idn-open-protocol/src/shq/new_format.rs` | macroblock and row syntax of the current format |
| `core/idn-open-protocol/src/shq/legacy.rs` | legacy wrapper, slices, two-field handling |
| `core/idn-open-protocol/src/shq/block.rs` | DC prediction, dequantisation, block kinds, row chunks |
| `core/idn-open-protocol/src/shq/bits.rs` | LSB-first bit reader, bounds |
| `core/idn-open-protocol/src/shq/vlc.rs` | DC tables, zigzag, intra matrix, lookup construction |
| `core/idn-open-protocol/src/shq/ac_table.rs` | the 121-entry AC table, EOB, ESC |
| `core/idn-open-protocol/src/shq/idct.rs` | inverse DCT arithmetic, rounding, precision variants |
| `core/idn-open-protocol/src/shq/canvas.rs` | padded planes, visible crop, block writes |
| `core/idn-open-protocol/src/shq/coefs.rs` | coefficient-only decode path (informative) |
| `core/idn-open-protocol/src/shq/scratch.rs` | buffer reuse (no wire format) |
| `core/idn-open-protocol/src/shq/gpu_idct.rs`, `.../shq/gpu_idct.wgsl` | GPU reconstruction constrained to the CPU's sums and rounding |
| `core/idn-open-protocol/src/shq/encode.rs` | wrapper bytes, quality, chunking, encoder policy |
| `core/idn-open-protocol/src/shq/encode/bitstream.rs` | bit writer, DC/AC/skip-run/mode emission |
| `core/idn-open-protocol/src/shq/encode/blocks.rs` | per-block quantisation and AC symbols |
| `core/idn-open-protocol/src/shq/encode/dct.rs` | forward DCT, quantiser tables, level limits |
| `core/idn-open-protocol/src/shq/encode/tests.rs` | skip-run code examples, header example, round-trip thresholds |
| `core/idn-open-protocol/tests/vectors/shq/vectors.json` | conformance vectors, wrapper hex, coverage counts, match rules |
| `core/idn-open-protocol/tests/vectors/shq/SHA256SUMS` | digests of the vector files |
| `core/idn-open-protocol/tests/all/shq_vectors.rs` | the conformance test: mask equality, exact-for-no-AC, ±1-for-AC, fuzzing |
