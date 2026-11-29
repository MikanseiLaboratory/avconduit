# Audio Inside the Frame Transport

## 1. Purpose and scope

This document specifies how sound is carried by the A/V frame transport that the library
implements, and how the receiving side turns a sequence of arriving audio blocks into
sample-accurate playback against a consumer's own clock. It covers four layers:

1. the **container**: how an audio message is framed on the wire, inside the same frame
   header that carries video (`source: core/idn-open-protocol/src/frame.rs`);
2. the **audio extension header** and the two payload codecs it can select
   (`source: core/idn-open-protocol/src/media.rs`);
3. the **scheduling layer**: what timestamp a block carries, what it means, and how blocks
   are placed relative to video pictures (`source: core/idn-open-protocol/src/sync.rs`,
   `source: core/idn-open-protocol/src/audio/pace.rs`);
4. the **playback layer**: the per-source buffer ("lane"), its target depth, its drift
   servo and its resampler (`source: core/idn-open-protocol/src/audio/mixer/mod.rs`,
   `.../mixer/push.rs`, `.../mixer/servo.rs`, `.../audio/servo.rs`,
   `source: core/idn-open-protocol/src/audio/resample.rs`,
   `source: core/idn-open-protocol/src/audio/jitter.rs`).

Out of scope: the network audio (AES67-class) path, which has its own framing and is
specified in `media-network.md`; the video codec; and the network transport (TCP control
connection and the media streams) beyond the byte layout of the frame header.

Everything below is either (a) fixed by the frame header and extension header the library
writes and reads, or (b) a policy of the playback layer. Where a value is a policy with a
tunable, the source of the default is cited.

## 2. Roles and topology

Three roles exist, and one process may hold all three at once.

- **Source**: an audio producer. It opens an `Output` and publishes audio blocks; each
  block carries a sample rate, planar channels and a source timestamp
  (`source: core/idn-open-protocol/src/media.rs`, `AudioHeader`).
- **Consumer / renderer**: whatever pulls sound at its own pace — a sound card callback, a
  video-frame-paced plugin, a mixing engine. It pulls fixed-size blocks from a `Mixer`
  (`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Mixer::new` and
  `Mixer::fill`). The mixer's rate and channel count are the consumer's, not the source's;
  every lane resamples to them.
- **Lane**: one source on one mixer, with its own buffer, its own drift servo and its own
  placement of source channels onto consumer channels
  (`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Mixer::lane`, `Lane::push`,
  `Lane::push_all`).

The lane is the unit of adaptation. Several receive channels may share one lane; several
lanes are summed into one consumer block. A lane that is dropped fades out over at most
5 ms rather than stopping dead (`source: core/idn-open-protocol/src/audio/mixer/mod.rs`,
`impl Drop for Lane`).

Topologically, therefore, the audio path is: source blocks (arbitrary size, arbitrary rate,
arbitrary channel count) → per-lane resampler → per-lane ring at the consumer's rate →
summed consumer block. Nothing in the path requires the source's rate to equal the
consumer's rate, and nothing requires the source's block size to equal the consumer's.

## 3. Wire format

### 3.1 Frame header (12 bytes, little-endian)

Audio travels in the same frames as video. The fixed header is 12 bytes; the extension
header follows it, then the payload (`source: core/idn-open-protocol/src/frame.rs`,
`HEADER_LEN` and `Header::parse`).

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 2 | u16 | little | `type`: message kind, with bit 15 as a flag |
| 2 | 2 | u16 | little | `version` (2 for XML text messages built by the library) |
| 4 | 4 | u32 | little | `hdr_len`: length of the extension header in bytes |
| 8 | 4 | u32 | little | `data_len`: length of the payload in bytes |

Bit 15 (`0x8000`) of the `type` word means the body is scrambled; the kind is the `type`
word with that bit cleared (`source: core/idn-open-protocol/src/frame.rs`,
`SCRAMBLED_BIT`, `Header::kind`).

Message kinds (`type & 0x7FFF`):

| Value | Name | Carries |
|---:|---|---|
| 1 | control | XML control messages |
| 3 | metadata | XML metadata |
| 5 | **audio** | an audio extension header plus an audio payload |
| 7 | video | a video extension header plus a picture |

`source: core/idn-open-protocol/src/frame.rs`, module `kind`.

The length check performed before any allocation is `hdr_len + data_len` against caller
limits (`source: core/idn-open-protocol/src/frame.rs`, `Header::check`). Total body size is
`hdr_len + data_len`; the extension header occupies the first `hdr_len` of it and the
payload the rest.

### 3.2 Audio extension header (32 bytes fixed, then optional XML)

`source: core/idn-open-protocol/src/media.rs`, `AudioHeader` and `AudioHeader::parse`.

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 4 | bytes | — | codec four-character code |
| 4 | 4 | u32 | little | samples per channel in this block |
| 8 | 4 | u32 | little | channel count |
| 12 | 4 | u32 | little | sample rate in Hz |
| 16 | 8 | i64 | little | source timecode, in 100 ns units |
| 24 | 8 | i64 | little | source timestamp, in 100 ns units since the Unix epoch |
| 32 | n | bytes | — | optional per-block XML metadata, up to the first NUL |

`FIXED_LEN` is 32. A shorter extension header is rejected as a short header
(`source: core/idn-open-protocol/src/media.rs`, `MediaError::ShortHeader`). A missing NUL
in the metadata region is tolerated: the text then runs to the end of the extension
header. An empty metadata region means "none".

The codec four-character code selects the payload format:

| Literal | Meaning |
|---|---|
| `fowt` | standard block-scaled 16-bit payload (`AudioHeader::FOWT`) |
| `IDF3` | lossless float payload, an extension (`FOURCC_IDF3`) |
| `0xFF 0x00 0x00 0x00` | AAC payload (as produced by certain compressed sources) |

`source: core/idn-open-protocol/src/media.rs`.

### 3.3 `fowt` payload

Planar float audio is encoded channel-interleaved with one scale per channel, all
little-endian (`source: core/idn-open-protocol/src/media.rs`, `fowt_encode` and
`fowt_decode`).

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 4 × C | f32 | little | one scale factor per channel, channel order |
| 4 × C | 2 × A × N | i16 | little | N sample frames, each with the A **active** channels, frame-major |

Where `C` is `channels`, `N` is `samples`, and `A` is the number of channels whose scale
is not exactly `+0.0`.

Rules that matter for an interoperable implementation:

- A channel is **inactive** (silent) exactly when its scale equals `+0.0`; it contributes
  no sample bytes at all. Total payload length is therefore
  `4·C + 2·A·N`, and a receiver must reject any other length
  (`source: core/idn-open-protocol/src/media.rs`, `expect` computation).
- A scale that is NaN, infinite or negative is *counted as active* for layout purposes but
  its samples are decoded as silence — the length check still includes it, so the layout
  must be computed from "scale != +0.0", not from "scale is usable".
- Decoded value is `i16_sample × (scale / 32767.0)`.
- Encoding quantises with truncation of `sample × (32767.0 / scale) + 0.5`, so an
  all-silent channel is encoded with scale `0.0`. NaN samples are ignored when computing
  the peak, so an all-NaN channel becomes silent.

This is a block-scaled, 16-bit-per-sample, lossy format: the per-channel scale restores
roughly 16 bits of dynamic range per block regardless of program level. An implementation
that needs bit-exactness must use `IDF3`.

### 3.4 `IDF3` payload (lossless float, extension)

`source: core/idn-open-protocol/src/media.rs`, `FOURCC_IDF3` and the `IDF3` codec
functions.

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 4 × W | u32 | little | active-channel bitmap, `W = ceil(C / 32)` words; bit *c* of word *c/32* means channel *c* is present |
| 4 × W | 4 × present samples | f32 | little | each present channel's samples, channel by channel, full length |

A channel is inactive exactly when all of its samples are `+0.0`; `−0.0` and NaN are sent.
The decoder requires the payload length to match the bitmap exactly, which makes the
round trip bit-exact.

### 3.5 Size and rate limits

| Constant | Value | Meaning |
|---|---:|---|
| `MAX_AUDIO_SAMPLES` | 2^18 (262144) | samples per channel in one message |
| `MAX_AUDIO_TOTAL` | 2^22 (4194304) | samples in one message, all channels together |
| maximum channels in the `fowt` decoder | 1024 | before any allocation |
| `AUDIO_RATES` | 8000 … 384000 Hz inclusive | sample rates the playback path accepts |

`source: core/idn-open-protocol/src/media.rs`; the playback path re-checks the rate and
counts a rejection as an error rather than sizing a resampler for it
(`source: core/idn-open-protocol/src/audio/mixer/push.rs`).

Because silent channels consume no payload bytes, the payload length alone does not bound
the decoded size; both limits must be checked from the header before allocating
(`source: core/idn-open-protocol/src/media.rs`, `check_audio_size`).

## 4. Behaviour / state machine

### 4.1 Block scheduling (`pace`)

A block-paced program asks a pacer when block *k* is due, in monotonic nanoseconds
(`source: core/idn-open-protocol/src/audio/pace.rs`, `Pacer::due`). Three clock sources,
chosen automatically once a second (or forced by an operator):

| Source | Rule | Details |
|---|---|---|
| `Reference` | block *k* due at the reference's measured rate | least-squares fit of frame count against time over up to 300 readings taken one per 100 ms; the measured rate is used only after readings span 5 s |
| `Site` | block *k* at site time `t₀ + k × block`, `t₀` a multiple of the block | site time converted to monotonic through the clock's mapping |
| `Own` | every block one nominal block length of monotonic time | fallback |

`source: core/idn-open-protocol/src/audio/pace.rs`. A reference is followed as soon as it
is *running* — a reading within the last 500 ms — at its label's rate, and re-anchored when
its measured rate becomes available, so there is no jump
(`source: core/idn-open-protocol/src/audio/pace.rs`, `choose`, `card_period`). A measured
rate more than 1000 ppm from the label is discarded as a measurement fault
(`MAX_PPM`).

Two correction rules matter:

- A site-time block due more than `max(8 × block, 50 ms)` ahead of now means the site clock
  stepped backwards; the pacer re-anchors to now instead of waiting out the step
  (`source: core/idn-open-protocol/src/audio/pace.rs`, `due`).
- A source change re-anchors the new source at the block due now; it never jumps
  (`source: core/idn-open-protocol/src/audio/pace.rs`, `switch`, `anchor_at`).

### 4.2 Lane state machine (`prime → ready → underrun → recover`)

Each lane keeps a ring of device-rate frames. Its state is a single boolean, "ready"
(`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Shared::ready`).

Levels, all measured in milliseconds of device-rate sound
(`source: core/idn-open-protocol/src/audio/mixer/push.rs`):

- **target** — the sound the lane must never fall below between two source arrivals.
  Configured as `LaneConfig::latency_ms` (default 60; 10 in low-latency mode), raised by
  `margin_ms` when underruns happen, or replaced by the path's measured need when
  adapting. It is additionally floored at one device block.
- **prime** — `target + one source block`. The ring is filled to this level before sound
  starts, and trimmed back to it after a gap.
- **hold** — `target + half a source block − half a device block`. This is where the mean
  fill sits when the ring never dips below the target between arrivals; the servo holds
  the measured mean at `hold`.

Transitions:

1. **Not ready, not yet heard enough.** A lane that has never played hears up to 40 ms of
   its source before starting (`NEW_LANE_MS`), because a route's first blocks arrive
   unevenly. A source whose blocks arrive evenly and in real time is recognised (three
   blocks, arrival spacing within half a block) and starts at once instead.
2. **Not ready, blocks arriving.** Readiness is taken right after an arrival that brings
   the ring within one source block of prime; if it is short of prime, silence is pushed
   *in front* so the lane starts at exactly the held level and the latency of every sample
   is the same from the first one. Sound then fades in over the crossfade so a resume
   mid-wave does not click.
3. **Ready.** The consumer's callback takes one device block per pull. If it finds the
   ring dry, it fades the remaining frames out over up to 2 ms, fills the rest with
   silence, sets ready false and refills to prime before playing on.
4. **Ready, by time.** When the machine's site clock is usable and the block carried a
   site time on the same grandmaster, the lane plays *by time* instead of by buffer level:
   each sample is played at its own time plus the target. The lateness of the ring's front
   sample against that instant is measured, and the servo drives it to zero
   (`source: core/idn-open-protocol/src/audio/mixer/push.rs`, the `late_ns` computation).

A pause is declared when no block has arrived for 300 ms; the next block is treated as a
fresh start, and underruns that follow a pause are counted as pauses rather than as path
faults (`source: core/idn-open-protocol/src/audio/mixer/push.rs`, and
`LaneStats::pauses` in `.../mixer/mod.rs`).

### 4.3 Timestamps and alignment with video

Two independent timestamp mechanisms exist and must not be confused.

**Transport timestamps.** The audio extension header carries `timestamp`, an i64 in 100 ns
units since the Unix epoch, "when the source made the audio", plus a `timecode` i64 in the
same units (`source: core/idn-open-protocol/src/media.rs`). The presentation scheduler
converts the timestamp to microseconds by integer division by 10
(`source: core/idn-open-protocol/src/sync.rs`, the `timestamp / 10` conversion).

**Presentation scheduling (`sync/1`).** A synced input hands over every picture and every
audio block at a *presentation instant* — an `Instant` on the local monotonic clock, plus
the same moment expressed on the clock frames are stamped with, in microseconds
(`source: core/idn-open-protocol/src/sync.rs`, `stamp`, `present_at`,
`present_site_us`). The rules:

- The instant is `local_timestamp + delay`, where `local_timestamp` is the sender's
  timestamp mapped onto the local clock by a measured offset, and `delay` is the group's
  delay (`source: core/idn-open-protocol/src/sync.rs`, `Receiver::schedule`).
- The sender's clock offset is measured by pings: `offset = responder_time −
  (send_time + rtt/2)`, samples kept in a 16-entry window, and the offset used is the
  **median of the 8 samples with the shortest round trips**, with the spread reported as
  the measurement's uncertainty. Samples with a negative round trip or an offset more than
  24 hours from zero are discarded (`source: core/idn-open-protocol/src/sync.rs`,
  `Receiver::pong`, `Receiver::offset`).
- A second field of a pair sharing one timestamp is placed half a frame later
  (`field_id == 2` and the same timestamp as field 1)
  (`source: core/idn-open-protocol/src/sync.rs`).
- **Video is dropped when late; audio never is.** A picture whose instant has passed is
  dropped and counted as late. An audio block that is late is handed over immediately,
  stamped with the instant at which it was due, because a gap in sound is worse than a
  late block (`source: core/idn-open-protocol/src/sync.rs`, the `if video { … } else { … }`
  branch).
- A timestamp more than 2 s from its expected time is treated as a clock step: held
  events are released in order, the offset samples are cleared and measurement restarts
  (`source: core/idn-open-protocol/src/sync.rs`, `STEP_US = 2_000_000`).
- A held picture may be handed over early by a configured lead so a renderer can queue it
  for the right refresh; **audio is always handed over at its instant, never early**
  (`source: core/idn-open-protocol/src/sync.rs`, `SyncConfig::lead`). This is what keeps
  sound played on arrival in step with pictures shown on time.
- With no sender clock (a source that does not offer `sync/1`), the delay is counted from
  arrival instead, with the same configured delay (`source: core/idn-open-protocol/src/sync.rs`,
  the `None` branch of `schedule`).

**Sender-side group delay.** Displays of one group agree on the delay through the sender:
each receiver reports `x_idn_sync` once a second with `group`, `delay_ms`, `frame_ms` and,
in auto mode, `need_ms`. The sender keeps the largest need of the group, raises the delay
immediately, and lowers it by one frame period at a time only after 30 s without a change;
a report older than 15 s is ignored, and when the receiver that set the delay leaves, the
delay falls at once to the next largest need. One receiver's need is capped (2 s by
default, configurable through the `IDN_SYNC_MAX_NEED_MS` environment variable or an API
call) so that a broken display cannot hold its whole group behind
(`source: core/idn-open-protocol/src/sync.rs`, `report`, `tick`, `max_need_ms`,
`DECREASE_AFTER`, `STALE`, `DEFAULT_MAX_NEED_MS`).

The auto delay before anything is measured is three frame periods; a frame period is
`1000 × d / n` ms from the source's declared frame rate, clamped to 0.5 … 1000 ms
(`source: core/idn-open-protocol/src/sync.rs`, `START_FRAMES`, `frame_period_ms`).

### 4.4 Drift correction

Two loops exist, and they are independent.

**Resampling ratio (buffered playback).** A proportional-integral servo on the lead of
produced samples over their target returns a relative resampling ratio:
`lead` is in milliseconds (positive = too much produced), `dt` is the interval since the
previous update, gains are `kp` ppm per ms and `ki` ppm per ms per second, the integral is
anti-windup-clamped to `limit / ki`, and the correction is clamped to ±`limit` ppm.
The default lane servo is `kp = 10`, `ki = 0.08`, no smoothing, limit =
`LaneConfig::max_correction_ppm` (default 1000 ppm), and it is fed **once a second** on the
mean fill (`source: core/idn-open-protocol/src/audio/servo.rs`,
`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Servo::with_gains` call,
`.../mixer/servo.rs`, `servo_second`). A capture-side servo defaults to `kp = 50`,
`ki = 2`, one-second smoothing, closing a 10 ms error in about half a minute
(`source: core/idn-open-protocol/src/audio/servo.rs`, `Servo::new`).

1000 ppm is under two cents of pitch, which is why the correction is inaudible; the ratio
range handed to the resampler is widened by 0.002 around it so the filter can follow the
full correction (`source: core/idn-open-protocol/src/audio/mixer/push.rs`, the
`Rate::new` allowance).

**Drift learned from lateness (playback by time).** When playing by time, the *slope* of
the measured lateness is the residual drift: 1 ms per second is 1000 ppm. The drift
estimate is updated as `drift += 0.6 × (applied + residual − drift)` each servo tick, and
the applied correction is `drift − 100 × late_ms`, clamped to the limit — a proportional
term with a 10 s time constant pulling the offset in, plus the learned drift holding it
there (`source: core/idn-open-protocol/src/audio/mixer/servo.rs`, the `timed` branch).
A lateness beyond 5 ms that is not part of a recovery is treated as a jump (a cut or
inserted silence, crossfaded over 5 ms), not as drift.

**Resampler.** The resampler is a windowed-sinc design fed in fixed chunks; any number of
frames may be pushed and completed chunks are pulled
(`source: core/idn-open-protocol/src/audio/resample.rs`, `Rate`). Chunk length is a quarter
of the target, clamped to 1 … 10 ms and at least 32 frames, so the wait for a whole chunk
never exceeds the target (`source: core/idn-open-protocol/src/audio/mixer/push.rs`). The
filter length is 128 input frames; a channel re-entering use fades in over 480 frames
(10 ms at 48 kHz); a pass-through path delays by the filter's own delay so that passing
through and filtering line up, and on leaving the filter is reset and re-fed its last
frames so it carries on as if it had never stopped
(`source: core/idn-open-protocol/src/audio/resample.rs`, `SINC_LEN`, `FADE_IN`).

**Channel mapping.** Source channels are placed onto consumer channels explicitly: a map
of (source channel index, device channel) pairs; a channel may feed several device
channels, channels absent from the map are not played, device channels beyond the
consumer's are ignored. Without a map, channels play one-to-one and a mono source goes to
the first two device channels with the rest silent
(`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Lane::push`;
`source: core/idn-open-protocol/src/audio/resample.rs`, `map_channels`).

### 4.5 Latency-budget semantics

The word "latency" means three different things in this code base, and an implementation
must keep them apart:

1. **`LaneConfig::latency_ms` (the target).** Sound held before the consumer, in
   milliseconds. It is the level the ring must never drop below between arrivals. It is a
   *floor on the buffer*, not the end-to-end latency.
2. **`Lane::latency()` (the end-to-end estimate).** What the lane holds now
   (`queued()`, which is the ring plus whatever the resampler still holds plus the
   filter's delay) + the time until the consumer takes its next block + the consumer's own
   output delay (its buffer and hardware latency, as its callback timestamps say)
   (`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `queued`, `latency`,
   `set_output_delay`). `Lane::heard_at()` is the same from now, and is the figure a
   lip-sync path uses: a picture shown at instant *p* should carry the sound pushed at
   *p − latency*.
3. **The effective target after adaptation.** With `LaneConfig::adaptive`, the target
   follows the path: the need is the latest arrival of the last 30 s against the earliest
   arrival before it, plus a fifth and half a millisecond; a rise is taken from the last
   3 s of arrivals and is immediate; a fall is 1 ms at a time, at most every 5 s, after 30 s
   without an underrun or a rise, and never below the level at which an underrun last
   happened for 10 minutes (`source: core/idn-open-protocol/src/audio/mixer/push.rs`,
   `ADAPT_WINDOW_S`, `ADAPT_RISE_S`, `ADAPT_STEP`, `ADAPT_CALM`, `ADAPT_MEMORY`).

Two further floors override a small target: an underrun adds a margin step of half the
configured latency, clamped to 0.5 … 2 ms, capped at `max(latency, 20 ms)` and at 500 ms;
the margin is given back 1 ms per ten clean minutes, never down to where an underrun
happened (`source: core/idn-open-protocol/src/audio/mixer/push.rs`). And a source whose
sound is already older than the target when it arrives (a network-audio device stamping
its packets with its own send time) raises the target by the least age seen over 200 ms of
consecutive blocks (`source: core/idn-open-protocol/src/audio/mixer/push.rs`, `too_old`).

Lanes on one mixer that adapt hold the **largest** need among them, so sources mixed
together stay in line (two microphones on one voice a few milliseconds apart would comb);
a lane that stops publishing is forgotten after 5 s. The site may also impose a floor on
the whole mixer (`source: core/idn-open-protocol/src/audio/mixer/sync_group.rs`).

### 4.6 Jitter measurement

Lateness is measured against the earliest arrival, not against an absolute deadline:
`offset = elapsed − sound_counted`, and lateness is the current offset minus the minimum
offset over the last 2 s. Drift is therefore not mistaken for jitter: a source 100 ppm
fast or slow moves the baseline by only 0.2 ms over the 2 s window. The need is the
largest lateness seen over the requested window, kept per second, up to 120 entries
(`source: core/idn-open-protocol/src/audio/jitter.rs`, `BASE`, `KEEP`).

## 5. Constants and literals

| Constant | Value | Where | Meaning |
|---|---|---|---|
| frame header length | 12 | `frame.rs` | fixed |
| scrambled flag | 0x8000 | `frame.rs` | bit 15 of `type` |
| kind: control / metadata / audio / video | 1 / 3 / 5 / 7 | `frame.rs` | `type & 0x7FFF` |
| audio extension header | 32 bytes | `media.rs` | `AudioHeader::FIXED_LEN` |
| `fowt` / `IDF3` / AAC fourcc | `fowt` / `IDF3` / `0xFF 0x00 0x00 0x00` | `media.rs` | payload selector |
| `fowt` inactive scale | exactly `+0.0` | `media.rs` | channel absent from the interleave |
| `fowt` dequantisation | `i16 × scale / 32767` | `media.rs` | |
| `IDF3` bitmap word | u32 little-endian, bit *c* = channel *c* | `media.rs` | |
| samples per channel limit | 262144 (2^18) | `media.rs` | `MAX_AUDIO_SAMPLES` |
| samples total limit | 4194304 (2^22) | `media.rs` | `MAX_AUDIO_TOTAL` |
| accepted rates | 8000 … 384000 Hz | `media.rs` | `AUDIO_RATES` |
| default lane target | 60 ms | `mixer/mod.rs` | `LaneConfig::latency_ms` |
| low-latency target | 10 ms | `mixer/mod.rs` | documented default for wired use |
| maximum correction | 1000 ppm | `mixer/mod.rs` | `max_correction_ppm` default |
| new-lane audition | 40 ms | `mixer/mod.rs` | `NEW_LANE_MS` |
| pause threshold | 300 ms | `mixer/push.rs` | no block ⇒ fresh start |
| dry fade-out | up to 96 frames (2 ms) | `mixer/mod.rs` | `take_into` |
| last-frame ramp | 1 ms | `mixer/mod.rs` | after a dry block |
| cut/insert crossfade | 5 ms | `mixer/push.rs` | every trim |
| lane drop fade | up to 5 ms | `mixer/mod.rs` | `Drop for Lane` |
| servo tick | 1 s | `mixer/servo.rs` | on the mean fill |
| resampler filter length | 128 input frames | `resample.rs` | `SINC_LEN` |
| resampler chunk | `clamp(target/4, 1, 10)` ms, ≥ 32 frames | `mixer/push.rs` | |
| re-entering channel fade-in | 480 frames (10 ms at 48 kHz) | `resample.rs` | `FADE_IN` |
| jitter baseline window | 2 s | `audio/jitter.rs` | `BASE` |
| adaptive need window | 30 s | `mixer/push.rs` | `ADAPT_WINDOW_S` |
| adaptive rise window | 3 s | `mixer/push.rs` | `ADAPT_RISE_S` |
| adaptive step down | 1 ms per 5 s after 30 s calm | `mixer/push.rs` | `ADAPT_STEP`, `ADAPT_CALM` |
| adaptive memory | 600 s | `mixer/push.rs` | `ADAPT_MEMORY` |
| sync token | `sync/1` | `sync.rs` | `TOKEN` |
| sync group name limit | 64 characters | `sync.rs` | `MAX_GROUP` |
| clock-step threshold | 2 s | `sync.rs` | `STEP_US` |
| need window | 10 s | `sync.rs` | `NEED_WINDOW` |
| auto start delay | 3 frame periods | `sync.rs` | `START_FRAMES` |
| group delay ceiling | 10000 ms | `sync.rs` | `MAX_DELAY_MS` |
| per-receiver need cap | 2000 ms default | `sync.rs` | `DEFAULT_MAX_NEED_MS` |
| delay decrease delay | 30 s | `sync.rs` | `DECREASE_AFTER` |
| report staleness | 15 s | `sync.rs` | `STALE` |
| sync report element | `x_idn_sync` with `group`, `delay_ms`, `frame_ms`, `need_ms` | `sync.rs` | XML over the control channel |
| pacer reading interval | 100 ms, 300 readings | `audio/pace.rs` | `CARD_SAMPLES` |
| pacer settle | 5 s | `audio/pace.rs` | `CARD_SETTLE_NS` |
| pacer rate sanity | ±1000 ppm | `audio/pace.rs` | `MAX_PPM` |

## 6. Failure modes and recovery

| Symptom | Detection | Response | Source |
|---|---|---|---|
| unknown or unusable sample rate | rate outside 8000…384000 | block refused, error counted, no resampler created | `media.rs`, `mixer/push.rs` |
| absurd channel or sample counts | beyond `MAX_AUDIO_SAMPLES` / `MAX_AUDIO_TOTAL` | header rejected before allocation | `media.rs` |
| `fowt` payload length mismatch | length ≠ `4C + 2AN` | decode error, block dropped | `media.rs` |
| channel count changes between blocks | `channels_seen` differs | source-channel count updated, stream not restarted | `mixer/push.rs` |
| sample rate changes between blocks | rate differs | resampler recreated, servo reset, stream counted | `mixer/push.rs` |
| ring ran dry | fewer frames than the block | rest fades out, silence fills, lane not ready, refills to prime, margin grows | `mixer/mod.rs`, `mixer/push.rs` |
| source paused | no block for 300 ms | next block is a fresh start; underruns counted as pauses | `mixer/push.rs` |
| surplus of sound (burst, clock step) | ring over prime + one block + 10 ms | one crossfaded cut once the fill stops growing, or immediately past 100 ms over | `mixer/push.rs` |
| clock step | front-sample lateness beyond 5 ms, not recovering | one crossfaded cut or inserted silence, counted as a jump, drift estimate re-filtered | `mixer/servo.rs` |
| sender clock unusable | site clock reports unusable | lane falls back to buffered playback, servo reset | `mixer/push.rs` |
| consumer block size changes | block maximum tracked over a 10–20 s window | target's device-block floor follows the new size | `mixer/mod.rs`, `block` |
| a picture is late | presentation instant passed | picture dropped and counted; sound unaffected | `sync.rs` |
| one display's report is absurd | need beyond the cap | capped; the group is not held behind it | `sync.rs` |
| the receiver that set the group delay leaves | its report vanishes | delay falls at once to the next largest need | `sync.rs` |
| a whole clock is off | timestamp 2 s from expected | treated as a step, not as lateness | `sync.rs` |

Recovery philosophy visible in the code: never stop a consumer's callback for the
producer's benefit. The callback plays a pre-copied block if the ring's lock is held, and
only a first block or a growing block size is ever waited for
(`source: core/idn-open-protocol/src/audio/mixer/mod.rs`, `Spare`, `take_into`).

## 7. Open questions

- Whether the frame `version` field other than 2, or `hdr_len` values other than the
  documented extension-header sizes, occur in the wild. The reader accepts any `hdr_len`
  within limits; the writer emits 8 bytes for text messages and 32 + metadata for audio.
- The exact meaning of the `timecode` field for audio blocks. It is defined as "the
  source's timecode, in 100 ns units" but no consumer in the sources read here interprets
  it; only `timestamp` drives presentation.
- Whether the AAC four-character code (`0xFF 0x00 0x00 0x00`) ever appears with a payload
  layout this library does not parse. The sources reject it as unsupported audio.
- The scaling law for `IDF3` bitmaps wider than one word: bit *c* of word *c/32* is stated
  in the sources, but no test in the repository exercises more than 32 channels.
- Whether the 40 ms first-play audition (`NEW_LANE_MS`) is sufficient for all network
  paths; the sources describe it as tuned against a routing path that delivers a few
  blocks unevenly, and it is not a wire constant.
- The relationship between the site clock's lock state and audio continuity: the mixer
  falls back to buffered playback when the clock is unusable, but the exact latency
  discontinuity at the switch is not documented.

## 8. Verification plan

A concrete capture-and-compare test, in the order it should be run:

1. **Header conformance.** Capture one audio message. Check: `type & 0x7FFF == 5`;
   `hdr_len + data_len == payload size of the transport message`; the 32-byte extension
   header decodes with fourcc `fowt`; `samples × channels ≤ 4194304`;
   `payload length == 4·channels + 2·active·samples` where `active` counts non-zero
   scales.
2. **Round-trip fidelity.** Feed a known signal (a sine plus one silent channel plus one
   channel of full-scale impulses) through the encoder and decoder. Expect: the silent
   channel encoded with scale `0.0` and no bytes; error per channel within
   `0.5/32767 × scale`; the same bytes when a decoded block is re-encoded (bit-exactness of
   the `IDF3` path, quantisation stability of `fowt`).
3. **Timestamp alignment.** With a source that offers `sync/1`, decode one picture and one
   audio block carrying the same source timestamp. Verify that the audio block's
   `present_site_us` equals the picture's plus the group delay, and that the audio block is
   handed over at its instant while the picture may be handed over early by the configured
   lead.
4. **Drift.** Play 30 minutes from a source whose clock is deliberately 100 ppm fast into a
   consumer, with `LaneConfig::adaptive` off and a fixed 60 ms target. Expect: no underrun
   after the first seconds; `correction_ppm` settles near −100; mean fill stays within a
   few milliseconds of `hold_ms`.
5. **Underrun behaviour.** Interrupt the source for 400 ms mid-signal. Expect: a fade-out
   of at most 2 ms, silence, a fresh start with a fade-in, `pauses` incremented and
   `underruns` not incremented.
6. **Audio never dropped.** Delay an audio block past its instant and confirm it is still
   handed over, stamped with its due instant, while a picture in the same condition is
   dropped and counted.

## 9. Sources

- `core/idn-open-protocol/src/frame.rs` — 12-byte frame header, kinds, scrambled bit,
  endianness.
- `core/idn-open-protocol/src/media.rs` — `AudioHeader` layout, `fowt`, `IDF3`,
  `AUDIO_RATES`, size limits.
- `core/idn-open-protocol/src/sync.rs` — `sync/1`, presentation instants, clock-offset
  measurement, group delay, lead, clock steps.
- `core/idn-open-protocol/src/audio/pace.rs` — block scheduling sources and rules.
- `core/idn-open-protocol/src/audio/jitter.rs` — lateness against earliest arrival.
- `core/idn-open-protocol/src/audio/servo.rs` — proportional-integral drift servo.
- `core/idn-open-protocol/src/audio/resample.rs` — windowed-sinc resampler, chunked I/O,
  channel mapping.
- `core/idn-open-protocol/src/audio/mixer/mod.rs` — lanes, ring, targets, `fill`,
  `latency`, `queued`, drop fade.
- `core/idn-open-protocol/src/audio/mixer/push.rs` — prime/hold levels, readiness,
  trimming, adaptive target, by-time lateness.
- `core/idn-open-protocol/src/audio/mixer/servo.rs` — once-a-second servo, drift from
  lateness slope, jumps.
- `core/idn-open-protocol/src/audio/mixer/sync_group.rs` — common target of adapting
  lanes.
- `core/idn-open-protocol/src/audio/mixer/watch.rs`, `.../edits.rs` — pass-through watch
  and ring edits (secondary detail).
