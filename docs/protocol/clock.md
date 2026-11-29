# Clock Synchronisation

## 1. Purpose and scope

This document specifies how the library establishes and distributes a common time base
across machines, and what the audio path requires of it. It covers:

- the protocol and protocol versions spoken, and the message intervals;
- the network addresses, ports and socket options used;
- how the local clock is represented and steered, and how a follower and a leader differ;
- how the time base is made available to applications (a monotonic-to-site-time mapping),
  and what "usable" means;
- the accuracy and timing requirements that the audio path depends on.

The implementation is an ordinary clock with end-to-end delay over UDP/IPv4 multicast. The
protocol engine — best-master comparison, message parsing, the servo — is a vendored,
modified third-party PTP implementation; this library supplies its sockets, its timers and
its clock, and never touches the operating system's clock
(`source: core/idn-open-protocol/src/ptp/mod.rs`).

Out of scope: boundary-clock topologies beyond the two-port bridge described in §2.4, and
the time-of-day distribution to end users.

## 2. Roles and topology

### 2.1 Roles

| Role | State name | Behaviour |
|---|---|---|
| Follower (follower/slave) | `slave` | follows the best announced leader; converts its time onto the local monotonic clock |
| Leader (grandmaster) | `master` | announces, sends Sync, answers Delay_Req |
| Listening | `listening` | has heard nothing it will follow yet, or is waiting out the announce timeout |
| Passive | (reported as `master` if another port leads) | does not announce; used by the bridge's losing port |
| Faulty | `faulty` | a port reported a failure |

`source: core/idn-open-protocol/src/ptp/mod.rs`, `State`; `.../ptp/instance.rs`, `publish`.

A clock is **usable** for applications exactly when it is the leader or a *locked*
follower (`source: core/idn-open-protocol/src/ptp/mod.rs`, `State::usable`). "Locked" is a
local judgement defined in §4.4, not a protocol state.

### 2.2 Ordinary clock

`priority_1` is 248 for an ordinary machine and 200 for the site manager's, `priority_2` is
128, the domain defaults to 0, `sdo_id` is the default, `slave_only` is false and path trace
is off (`source: core/idn-open-protocol/src/ptp/instance.rs`, `InstanceConfig`;
`source: core/idn-open-protocol/src/ptp/mod.rs`, `ClockConfig`). A clock told to lead uses
its own `priority_1`; a v1-speaking clock not told to lead ranks itself at 128 with the
weakest quality so real equipment wins (§2.4).

### 2.3 Protocol versions

| Setting | Value | What is spoken |
|---|---|---|
| default | `v2` | IEEE 1588-2008/2019 over UDP/IPv4, as the AES67 media profile uses |
| `v1` | `1` | IEEE 1588-2002, the version used by network-audio equipment that predates AES67 |
| `both` | `v1+v2` | a two-port bridge: one v1 port and one v2 port |

Parsing accepts `v2`/`2`, `v1`/`1`, `both`/`v1+v2`/`v1v2`, in any case
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Protocol::parse`). The v1 support comes
from a modified copy of a third-party PTP implementation, which the vendored
documentation describes as adding a v1 follower and, notably, a v1 **leader** that the
upstream project lacked (`source: third-party/statime/README-IDN.md`, items 1–15). v2
messages are sent with minor version 0 (PTP 2008), which older AES67 equipment expects
(`source: core/idn-open-protocol/src/ptp/instance.rs`, `minor_ptp_version`).

### 2.4 The bridge

With `both`, the clock runs one v1 port and one v2 port over the same socket pair. It
follows a v1 leader and leads the v2 side, or follows a v2 grandmaster and leads the v1
side, or leads both when neither has a better leader
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Protocol::Both` documentation;
`source: core/idn-open-protocol/src/ptp/instance.rs`, `versions`).

When the v1 port hears a live v1 leader that will not yield to it, the v1 port stays
passive rather than both ports leading; the program is told "two time domains" for as long
as that condition was last seen, counted once a second and reported for 5 s after the last
occurrence (`source: core/idn-open-protocol/src/ptp/instance.rs`, `publish`,
`TWO_TIME_DOMAINS`). A v1 message whose grandmaster is a v2 grandmaster that another port
hears directly is excluded from the best-master comparison, so two bridges cannot follow
each other in a loop (`source: third-party/statime/README-IDN.md`, item 14).

## 3. Wire format

### 3.1 Transport

| Property | Value |
|---|---|
| transport | UDP over IPv4 multicast |
| event port | 319 (default; needs privileges on some systems) |
| general port | 320 (default) |
| primary group | 224.0.1.129 |
| v1 subdomain groups | `_DFLT` 224.0.1.129; `_ALT1`–`_ALT3` = 224.0.1.130–132 for domains 1–3; other domains use the primary group |
| multicast TTL | 1 |
| multicast loopback | enabled |
| delay mechanism | end-to-end |
| receive buffer | 512 bytes per datagram read |

`source: core/idn-open-protocol/src/ptp/mod.rs`, `ClockConfig::standard`, `PTP_GROUP`,
`v1_group`; `source: core/idn-open-protocol/src/ptp/sockets.rs`, `socket`.

Event messages go to the group on the event port, general messages to the group on the
general port; each port's group is chosen by its version, so a bridge's v1 port sends on
the v1 subdomain's address (`source: core/idn-open-protocol/src/ptp/sockets.rs`, `Io::handle`;
`source: core/idn-open-protocol/src/ptp/instance.rs`, `io.groups`).

### 3.2 Message versions on one wire

Both versions may share the network, so datagrams are filtered by version before they
reach a port:

| Check | v2 | v1 |
|---|---|---|
| minimum length | 34 bytes | 40 bytes |
| version field | second byte == 2 | second byte == 1 |
| our own messages (multicast loop) | identity at bytes 20…27 | sender UUID at bytes 22…27 |

`source: core/idn-open-protocol/src/ptp/sockets.rs`, `wanted`; `source:
core/idn-open-protocol/src/ptp/mod.rs`, `is_v1`. A datagram is dispatched to the port whose
version it carries; with `both`, `wanted` accepts either
(`source: core/idn-open-protocol/src/ptp/instance.rs`, the receive branch).

For v1, the clock's 8-byte identity is adjusted so that a follower's Delay_Req can be
matched: the last two bytes are zeroed and the first byte's low bit cleared, giving a
6-byte UUID that other equipment reads as a unicast address
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Clock::start`).

### 3.3 Message intervals

| Version | Announce | Announce receipt timeout | Sync | Delay_Req |
|---|---|---|---|---|
| v2 | 2^0 = **1 s** | 3 announce intervals | 2^−3 = **125 ms** | 2^0 = **1 s** |
| v1 | 2^1 = **2 s** | 3 announce intervals | 2^−2 = **250 ms** as leader | 2^0 = **1 s** |

`source: core/idn-open-protocol/src/ptp/instance.rs`, the `PortConfig` construction. The v1
interval for announce is used as the receipt timeout's unit, because v1 has no Announce
message: a v1 leader's properties travel in its Sync, and equipment may send Sync every 1
or 2 s, so the timeout counts in 2 s units × 3. As a v1 leader this implementation sends
Sync every 250 ms (`source: core/idn-open-protocol/src/ptp/instance.rs`, comment on
`announce_interval` and `sync_interval`).

The vendored engine also schedules a filter-update timer and a best-master comparison
interval; the comparison interval is asked of the engine at run time and is not stated as
a literal in this library (`source: core/idn-open-protocol/src/ptp/instance.rs`,
`instance.bmca_interval()`).

### 3.4 Message types used

The library itself never constructs PTP messages; it forwards engine actions. The types
the engine produces and consumes, as visible from the action names and the vendored
sources, are:

| Type | Direction | Purpose |
|---|---|---|
| Announce | leader → group, general port | leader's identity, priority, quality, time properties |
| Sync | leader → group, event port | origin timestamp (two-step: followed by Follow_Up) |
| Follow_Up | leader → group, general port | precise origin timestamp for the preceding Sync |
| Delay_Req | follower → leader, event port | path-delay measurement request |
| Delay_Resp | leader → follower, general port | delay measurement answer |
| Management / Signalling | both | not used by this library |

`source: core/idn-open-protocol/src/ptp/sockets.rs`, `PortAction` handling (event vs general
send); `source: third-party/statime/README-IDN.md`, items 5 and 13 (the v1 leader writes a
two-step Sync with the assist flag, a Follow_Up and a Delay_Resp, and sends no Announce).

### 3.5 Timestamping

Arrival times are taken as close to the wire as the platform allows:

- On Linux the socket sets `SO_TIMESTAMPNS` and the receive path reads the `SCM_TIMESTAMPNS`
  control message, converting the real-time stamp into a monotonic instant by subtracting
  the elapsed interval from the current real-time clock; the correction is clamped to
  0 … 100 ms (`source: core/idn-open-protocol/src/ptp/sockets.rs`, `recv_timed`).
- Departure times are taken immediately **before** the send call, deliberately, because a
  network card transmits soon after the call and on one machine the packet can be
  delivered and stamped by the receiving kernel inside it; a later stamp made the measured
  path delay negative. The asymmetry is the same in both directions, so the computed offset
  is unaffected (`source: core/idn-open-protocol/src/ptp/sockets.rs`, `SendEvent`).

Arrival instants are converted to **site time** before being handed to the engine
(`source: core/idn-open-protocol/src/ptp/sockets.rs`, `site_at`).

Each socket has its own receiving thread so that an event message's arrival is timed as it
arrives, rather than when the main loop next looks
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Clock::start`).

## 4. Behaviour / state machine

### 4.1 The local clock

The system clock is never modified. Instead an **overlay clock** is wrapped around the
machine's monotonic clock, which is read identically in every process (CLOCK_MONOTONIC on
Unix, the performance counter on Windows)
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Mono`, `mono_ns`).

Applications receive a mapping rather than a time value:

| Field | Meaning |
|---|---|
| `mono_ns` | a monotonic time (ns) |
| `site_ns` | site time at `mono_ns`, ns of TAI since the PTP epoch (1970) |
| `rate` | site nanoseconds per monotonic nanosecond |

Site time is `site_ns + (mono − mono_ns) × rate`, and the inverse is
`mono_ns + (site − site_ns) / rate`, both rounded (`source: core/idn-open-protocol/src/ptp/mod.rs`,
`Mapping::site`, `Mapping::mono`). The mapping is recomputed on every `status()` call by
evaluating the overlay at the current monotonic time and one second later, which yields the
rate empirically (`source: core/idn-open-protocol/src/ptp/mod.rs`, `mapping`).

At start the overlay is stepped so that site time equals the machine's UTC time plus 37 s —
the current TAI−UTC offset — expressed as TAI since 1970 (`UTC_OFFSET_S = 37`)
(`source: core/idn-open-protocol/src/ptp/mod.rs`, `Clock::start`). The step is the only
step the library performs; all subsequent correction is by rate and by offset within the
engine.

### 4.2 What a follower does

1. Filters incoming datagrams by version and by sender identity (§3.2).
2. Times each arrival, converts to site time, and hands it to the port of its version.
3. Runs one due timer per iteration among: announce, sync, delay-request, announce-receipt,
   filter update; otherwise waits for a datagram until the earliest deadline, capped at
   50 ms (`source: core/idn-open-protocol/src/ptp/instance.rs`, the timer loop).
4. Runs the engine's servo (a Kalman filter configured with its defaults) on measurements
   derived from Sync/Follow_Up and Delay_Resp exchanges
   (`source: core/idn-open-protocol/src/ptp/instance.rs`, `KalmanConfiguration::default`).
5. Publishes, from its current dataset: the offset from master and the mean path delay, the
   grandmaster identity, and the state (`source: core/idn-open-protocol/src/ptp/instance.rs`,
   `publish`).

The offset and delay published are the engine's own estimates in nanoseconds
(`offset_from_master`, `mean_delay`).

### 4.3 What a leader does

The engine sends Announce at the configured interval and Sync at the configured interval,
answers Delay_Req with Delay_Resp, and passes on the grandmaster's properties. As a v1
leader it advertises stratum 4 `_DFLT` with its own properties, or the properties of the
grandmaster it relays, and its announce is marked "preferred" when its `priority_1` is
below 128 so that v1 equipment set by hand to lead is followed
(`source: third-party/statime/README-IDN.md`, items 5, 13, 15). A v1 clock not told to lead
ranks itself at 128 with the weakest possible quality so real equipment always wins and two
machines of this kind decide by identity
(`source: core/idn-open-protocol/src/ptp/instance.rs`, `V1_FOLLOWS`, `set_clock_quality`).

### 4.4 Lock: what "usable" means

A follower's lock is a local hysteresis machine over the servo's offset estimate
(`source: core/idn-open-protocol/src/ptp/instance.rs`, `Lock`):

| Parameter | Value | Meaning |
|---|---|---|
| `lock_ns` | 50 000 ns (50 µs) | threshold to win the lock |
| `LOCK_AFTER` | 10 s | must stay within the threshold this long |
| `HOLD_NS` | 1 000 000 ns (1 ms) | once locked, offsets below this are ignored |
| `HOLD_FOR` | 2 s | time beyond `HOLD_NS` before the lock is lost |
| `STEP_NS` | 5 000 000 ns (5 ms) | a single reading beyond this loses the lock at once |

Rules:

- Not locked: any single reading at or beyond 50 µs restarts the 10 s. This matters because
  a leader whose time comes from an ordinary desktop machine strays past 50 µs now and
  then; resetting the 10 s on every stray made a device look unlocked for tens of seconds.
- Locked: strays under 1 ms are held; more than 1 ms continuously for 2 s loses the lock; a
  single reading beyond 5 ms (the leader's time stepped) loses it at once.
- No estimate yet (no measurement since the session started) means not locked.
- Losing the lock restarts the 10 s from the first subsequent good reading.

The state machine therefore has three inputs per servo update: the offset estimate, the
threshold, and the time.

### 4.5 State publication

The published state is derived from the ports, not from the lock
(`source: core/idn-open-protocol/src/ptp/instance.rs`, `publish`):

- any port in slave or uncalibrated ⇒ `slave`, locked per §4.4;
- else any port faulty ⇒ `faulty`;
- else any port master, and every port in {master, listening, passive} ⇒ `master`;
- else `listening`.

The grandmaster identity is the parent dataset's grandmaster identity. A clock that is
neither leading nor following reports `offset_ns` and `delay_ns` as zero. When a clock that
was locked loses its lock, the lock machine is reset.

### 4.6 What the audio path needs

The audio and network-audio paths consume an *absolute* time base, not a rate:

- **Media time.** An audio device's media clock is site time multiplied by the sample rate:
  media sample index `= site_ns × rate / 10^9`. This conversion is exact integer arithmetic
  on a 128-bit intermediate (`source: media/idn-aoip/src/clock.rs`, `media_at`). RTP
  timestamps in the network-audio path are the same quantity modulo 2^32 with an optional
  constant offset (`source: media/idn-audio/src/aes67/send.rs`, `next`, `ts`).
- **Timestamps out.** An audio block's IDN timestamp is 100 ns units since the Unix epoch,
  computed by converting media time back to site time and subtracting the 37 s TAI−UTC
  offset (`source: media/idn-aoip/src/clock.rs`, `idn_timestamp`;
  `source: media/idn-audio/src/aes67/mod.rs`, `idn_timestamp`).
- **Continuity requirement.** The network-audio endpoint requires the clock to be usable
  before it starts (it waits up to 30 s) and treats the clock as *lost* after 2 s of
  unusability, going silent in both directions until it returns
  (`source: media/idn-aoip/src/clock.rs`, `wait_usable`, `LOST_AFTER`, `follow`). The
  receive side of the same code treats a period without a usable clock as "flow alive but
  not played", so a clock outage does not tear down flows
  (`source: core/idn-aoip-device/src/engine.rs`, the `now` `None` branch).
- **Accuracy implied by the audio path.** The published latency floors are 1 ms (minimum)
  and 40 ms (maximum) for a device, with a 2 ms default in the reference device model
  (`source: core/idn-aoip-device/src/device.rs`, `latency_min_ns`, `latency_max_ns`,
  `rx_latency_ns`). The 50 µs lock threshold and 1 ms hold threshold are therefore one to
  three orders of magnitude tighter than the smallest usable audio latency, which is the
  design intent: the clock is not the limiting term.
- **Announcement of the clock to other equipment.** Network-audio streams announce their
  clock source: a PTP reference is written as `ptp=IEEE1588-2008:<grandmaster-id>:<domain>`
  with the domain 0 by default, and a stream timed by the machine's own clock is announced
  as `local` (`source: media/idn-audio/src/aes67/send.rs`, `Sdp::ptp`, `follow_clock`;
  `source: media/idn-audio/src/aes67/mod.rs`, `Sdp::to_text`). A grandmaster lost for more
  than 10 s causes the announcement to be re-issued as `local`, so receivers do not trust a
  leader the sender no longer follows (`PTP_LOST_GRACE`).
- **Lateness tolerance.** The playback lane treats front-sample lateness beyond 5 ms as a
  jump (a cut or inserted silence) rather than drift, which sets a practical bound on the
  clock's short-term excursions as seen by audio
  (`source: core/idn-open-protocol/src/audio/mixer/servo.rs`).

### 4.7 Timers and scheduling

For each port the engine's actions are translated into absolute deadlines
(announce, sync, delay-request, announce-receipt, filter-update). The main loop fires at
most one due timer per iteration, then recomputes the earliest deadline and waits for a
datagram with that timeout, capped at 50 ms; a best-master re-evaluation bounds the inner
loop (`source: core/idn-open-protocol/src/ptp/instance.rs`). A send timestamp is handed back
to the port so that two-step messages can report the true departure time
(`source: core/idn-open-protocol/src/ptp/sockets.rs`, `Timers::sent`,
`handle_send_timestamp`).

## 5. Constants and literals

| Constant | Value | Meaning | Source |
|---|---|---|---|
| TAI−UTC | 37 s | since 2017 | `ptp/mod.rs` |
| primary group | 224.0.1.129 | IPv4 multicast | `ptp/mod.rs` |
| v1 `_ALT1`–`_ALT3` | 224.0.1.130–132 | domains 1–3 | `ptp/mod.rs` |
| event / general port | 319 / 320 | UDP | `ptp/mod.rs` |
| multicast TTL | 1 | | `ptp/sockets.rs` |
| `priority_1` ordinary / site manager | 248 / 200 | BMCA rank | `ptp/mod.rs` |
| `priority_2` | 128 | | `ptp/instance.rs` |
| v1 quality | class 248, accuracy unknown, variance 0xFFFF | | `ptp/instance.rs` |
| v1 not-told-to-lead rank | 128 | | `ptp/instance.rs`, `V1_FOLLOWS` |
| domain | 0 by default | | `ptp/mod.rs` |
| v2 announce / sync / delay-req | 1 s / 125 ms / 1 s | log intervals 0 / −3 / 0 | `ptp/instance.rs` |
| v1 announce / sync / delay-req | 2 s / 250 ms / 1 s | log intervals +1 / −2 / 0 | `ptp/instance.rs` |
| announce receipt timeout | 3 | intervals | `ptp/instance.rs` |
| minor version | 0 | 2008 messages | `ptp/instance.rs` |
| v2 minimum datagram | 34 bytes | before version check | `ptp/sockets.rs` |
| v1 minimum datagram | 40 bytes | | `ptp/sockets.rs` |
| arrival stamp clamp | 0 … 100 ms | Linux control-message correction | `ptp/sockets.rs` |
| lock threshold | 50 000 ns | | `ptp/instance.rs` |
| lock hold | 10 s | | `ptp/instance.rs`, `LOCK_AFTER` |
| hold band | 1 000 000 ns | | `ptp/instance.rs`, `HOLD_NS` |
| hold tolerance | 2 s | | `ptp/instance.rs`, `HOLD_FOR` |
| step threshold | 5 000 000 ns | immediate unlock | `ptp/instance.rs`, `STEP_NS` |
| two-domain display | 5 s | after last count | `ptp/instance.rs` |
| loop wait cap | 50 ms | | `ptp/instance.rs` |
| site clock lost threshold (endpoint) | 2 s | silence both ways | `media/idn-aoip/src/clock.rs` |
| clock wait at start (endpoint) | 30 s | | `media/idn-aoip/src/clock.rs` |
| `ts-refclk` PTP form | `ptp=IEEE1588-2008:<id>:<domain>` | SDP | `media/idn-audio/src/aes67/mod.rs` |
| local clock form | `a=ts-refclk:local` | SDP | `media/idn-audio/src/aes67/mod.rs` |
| grandmaster loss grace | 10 s | before re-announcing as local | `media/idn-audio/src/aes67/send.rs` |

## 6. Failure modes and recovery

| Symptom | Detection | Recovery | Source |
|---|---|---|---|
| no route for the multicast group | socket join fails with "no such device" | if exactly one non-loopback interface exists it is chosen; otherwise the error names the interfaces and asks for an explicit one | `ptp/mod.rs`, `Clock::start` |
| socket error while receiving | read error that is not transient | 50 ms sleep before retrying, so the loop does not spin | `ptp/mod.rs` |
| another process holds the port | bind fails | the error is returned at start; the clock does not run | `ptp/sockets.rs` |
| our own messages looped back | identity / UUID match | filtered before reaching a port | `ptp/sockets.rs`, `wanted` |
| datagrams of the other version | version byte | routed to the port of their version, or dropped if not spoken | `ptp/instance.rs` |
| leader's time strays | offset beyond 1 ms | held up to 2 s; beyond that unlocked | `ptp/instance.rs`, `Lock` |
| leader's time steps | offset beyond 5 ms | unlocked at once; 10 s to re-lock | `ptp/instance.rs`, `Lock` |
| no estimate yet | no servo output | reported unlocked | `ptp/instance.rs`, `Lock` |
| two bridges relaying one grandmaster | v1 message from a relay of a directly heard v2 grandmaster | excluded from the comparison; the lowest UUID relays | `third-party/statime/README-IDN.md`, item 14 |
| two time domains on one network | bridge finds it repeatedly | v1 port passive; the program is told for 5 s | `ptp/instance.rs`, `publish` |
| clock lost but a stream already announced as PTP | no grandmaster | after 10 s the announcement changes to `local` with a new version | `media/idn-audio/src/aes67/send.rs`, `follow_clock` |
| clock lost at the network-audio endpoint | 2 s without a usable mapping | both directions silent until it returns; flows are not torn down | `media/idn-aoip/src/clock.rs`, `core/idn-aoip-device/src/engine.rs` |

Nothing in this path ever steps the system clock; a fault degrades the mapping's accuracy
or usability, never the machine's time.

## 7. Open questions

- The best-master comparison interval is taken from the engine at run time
  (`instance.bmca_interval()`) and is not stated in this library's sources. An implementer
  must obtain it from the vendored engine or measure it.
- The exact servo behaviour is that of the vendored Kalman filter with its default
  configuration. The filter's noise parameters, convergence time and steady-state behaviour
  are not described in the sources read here, so the figures in §4.4 describe the *lock
  hysteresis*, not the servo's dynamics.
- The precise ranking rules that v1 equipment applies (preferred flag first, then class,
  then variance, then UUID) are described only in the vendored change list; a
  from-scratch v1 leader must reproduce them to interoperate, and no normative reference is
  cited in the repository.
- Whether the clock's identity must be derived from a MAC address for v1 (`identity[0] &=
  0xfe` and a 6-byte UUID) is stated in the sources as a requirement for Delay_Resp
  matching; whether all v1 equipment enforces it is unknown.
- Whether the site clock's default domain 0 conflicts with equipment on other domains in
  practice; the sources allow a domain setting but give no guidance.
- The meaning of the `two_domains` flag for downstream consumers is only a status field;
  no source states what an operator should do.
- How the overlay clock's `rate` behaves during a large step: the sources step once at
  start and never again, but the engine may correct by rate only — the largest correction
  the engine can apply is not documented here.

## 8. Verification plan

A concrete interoperability capture, in order:

1. **Interval conformance.** Capture 60 s of one v2 leader's traffic on 224.0.1.129. Expect
   Announce on the general port (320) every 1.00 s ± 1 %, Sync on the event port (319)
   every 125 ms ± 5 %, both with version byte 2 and minor version 0, TTL 1, and a
   destination MAC in the IPv4 multicast range. Then capture a v1 leader: Sync every
   250 ms ± 5 % on the event port with version byte 1, no Announce, a Follow_Up per Sync
   (assist flag set), and — if the bridge sends on a subdomain — the group matching the
   domain (`224.0.1.130` for domain 1).
2. **Follower lock.** Put a follower on the same network. Expect `listening` → `slave`
   within the announce timeout, `locked` only after 10 s within 50 µs, `offset_ns` reported
   in the status, and `mapping.rate` within 1 ppm of nominal on a quiet network.
3. **Stray tolerance.** Offset the leader's time by 800 µs for 1 s and confirm the follower
   stays locked; by 8 ms for one reading and confirm it unlocks immediately; then by 800 µs
   for 3 s and confirm it unlocks after about 2 s.
4. **Message filtering.** Send a v1 and a v2 datagram to a `v2`-only clock and confirm only
   the v2 one is processed; send a datagram carrying the clock's own identity and confirm
   it is ignored.
5. **Media clock.** On a machine whose clock is locked, compare `site_ns × rate / 10^9`
   against a recording of the emitted RTP timestamps over 10 minutes. Expect no
   discontinuity larger than one packet's worth of samples and a monotonic progression
   modulo 2^32.
6. **Clock loss.** Stop the leader. Expect the follower to become unusable after its hold
   tolerance, a network-audio endpoint to go silent after 2 s, flows to stay up, and any
   announced stream to change its `ts-refclk` to `local` after about 10 s with its SDP
   version incremented.

## 9. Sources

- `core/idn-open-protocol/src/ptp/mod.rs` — protocol selection, groups and ports,
  identities, the overlay clock, `Mapping`, `State`, `Clock::start`, TAI−UTC.
- `core/idn-open-protocol/src/ptp/instance.rs` — instance configuration, intervals, port
  loop, timers, state publication, the lock machine, the bridge.
- `core/idn-open-protocol/src/ptp/sockets.rs` — sockets, multicast membership, kernel and
  software timestamping, version filtering, action dispatch.
- `third-party/statime/README-IDN.md` — what the vendored engine is, the v1 additions, the
  grandmaster and bridge ranking rules.
- `core/idn-open-protocol/src/audio/pace.rs` — site time as a block clock, mapping use.
- `media/idn-aoip/src/clock.rs` — site clock as followed by the network-audio endpoint,
  media time, IDN timestamps, clock-loss threshold.
- `core/idn-aoip-device/src/engine.rs` — behaviour of media flows while the clock is
  unusable.
- `media/idn-audio/src/aes67/send.rs`, `.../aes67/mod.rs` — `ts-refclk` and `mediaclk`
  announcement, grandmaster change and loss.
- `core/idn-aoip-device/src/settings.rs` — the clock-status message a controller reads
  (locked flag and frequency offset).
