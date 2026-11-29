# The Audio-over-IP Network Endpoint

## 1. Purpose and scope

This document specifies how an endpoint announces itself on an audio-over-IP network,
how it exchanges audio with other equipment, how its channels and flows are modelled, and
which control messages read and write its state.

Three distinct protocol families are involved, and they have very different standing:

| Family | Standing |
|---|---|
| DNS-SD / mDNS (RFC 6762, RFC 6763) over IPv4 multicast | standards-based transport, **vendor-specific service type names and TXT keys** |
| SAP (RFC 2974), SDP (RFC 4566, RFC 7273), RTP (RFC 3550), L24/L16 (RFC 3190) | fully standards-based |
| The device's own control ports: routing-and-control (UDP 4440), flow control (UDP 4455), settings/registration (UDP 8700, 8800) and the media packet | **vendor-specific; reverse-engineered.** No public normative document exists for these |
| Clock | IEEE 1588, specified in `clock.md` |

Everything marked vendor-specific in this document comes from a clean-room specification
written for this library, and the sources state that no other implementation's code was
used to produce it (`source: core/idn-aoip-device/src/lib.rs`). That does **not** make the
formats public standards: an implementer working from this document is reconstructing an
established proprietary protocol, and interoperation must be verified against real
equipment.

In scope: announcement, discovery, the device and channel model, media framing on the
network, the control messages, and the AES67 interoperation path. Out of scope: the
site-level routing and mixing application, and the clock's own protocol (`clock.md`).

## 2. Roles and topology

### 2.1 The endpoint

The binary in `media/idn-aoip` is one device on a network of audio-over-IP equipment. To
that network it is one more device, with subscriptions and names set from the controller
the building uses; to the library's own A/V transport it is the source of what the network
sends it and a receiver for what it sends the network
(`source: media/idn-aoip/src/main.rs`, module documentation).

It runs, in order: the site clock (following the network's PTP leader), the audio rings in
shared memory, the media engine (transmit and receive flows), the device server (its ports
answered, its mDNS, heartbeat and notifications), and the subscription logic
(`source: media/idn-aoip/src/main.rs`, `run`).

### 2.2 Device identity and addressing

| Field | Size | Meaning |
|---|---:|---|
| `device_id` | 8 bytes | by default `00 00 <ipv4> <process id: 2 bytes BE>` |
| `process_id` | u16 | lets several devices share one address, each with its own port block |
| name | ≤ 31 chars | the mDNS instance name and what controllers show |
| default name | ≤ 31 chars | what "reset to default" restores |
| factory name | string | program short name + `-` + device id in hex |
| board, manufacturer, model name, model number | strings | reported in discovery and status |
| IP, netmask, gateway, MAC, link speed | | reported in discovery and status |

`source: core/idn-aoip-device/src/device.rs`, `Identity`, `Identity::idn`, `NAME_MOST`.
A device name a controller may set is 1–31 characters of letters, digits and `-`, not
starting or ending with `-`; a channel name is 1–31 printable ASCII (0x20…0x7E), not
starting or ending with `-`, `:` or a space
(`source: core/idn-aoip-device/src/device.rs`, `device_name_ok`, `channel_name_ok`).

Name collisions are resolved locally: if a name is already answered on the network for the
routing-and-control service, the endpoint appends `-2` and says so
(`source: media/idn-aoip/src/main.rs`).

### 2.3 Ports

| Purpose | Default (UDP) | Block form |
|---|---:|---|
| routing and control | 4440 | `base` |
| registration ("CMC") | 8800 | `base + 1` |
| flow control | 4455 | `base + 2` |
| settings | 8700 | `base + 3` |
| media | 4321 | fixed |

`source: core/idn-aoip-device/src/mdns/records.rs`, `Ports::block`;
`source: core/idn-aoip-device/src/flows.rs`, `MEDIA_PORT`. A device started with a port
block on an address already used can coexist with the first because its `process_id`, and
with it its device id and its ports, differ
(`source: media/idn-aoip/src/main.rs`).

### 2.4 Channels

A device has `rx` receive channels and `tx` transmit channels, numbered from 1. Receive
channels carry a subscription (a transmit channel's name plus its device's name) and a
status word. Transmit channels carry a name, shown as a friendly name alongside a
two-digit factory name (`01`, `02`, …), which controllers read separately
(`source: core/idn-aoip-device/src/device.rs`, `Device::new`, `factory_channel_name`;
`source: core/idn-aoip-device/src/arc/pages.rs`).

Receive status codes (`source: core/idn-aoip-device/src/device.rs`, module `status`):

| Value | Meaning |
|---|---|
| `0x00000000` | none |
| `0x00000001` | unresolved (subscribed, transmitter not found yet) |
| `0x00000008` | in progress (flow set up, no packet yet) |
| `0x00000014` | no flows (the device ran out) |
| `0x00000015` | failed |
| `0x00000010` | channel format mismatch (the transmitter runs at another sample rate) |
| `0x00000011` | bundle format mismatch (same, for a multicast flow) |
| `0x01010009` | receiving on a unicast flow |
| `0x0101000A` | receiving on a multicast flow |

### 2.5 Flows

A **flow** is one media stream: a set of transmit channels, in a fixed slot order, sent to
one destination. Limits: at most 32 flows per device, at most 8 channels per flow, and a
payload within a 1500-byte MTU — 1500 − 28 (IPv4 + UDP) − 9 (the media header) = 1463 bytes
of samples (`source: core/idn-aoip-device/src/flowctl.rs`, `MAX_FLOWS`,
`MAX_FLOW_CHANNELS`, `MAX_PAYLOAD`).

Two kinds exist:

- **Unicast**, created at a receiver's request on the flow-control port: it has a 6-byte
  handle, and it lives only as long as the receiver keeps sending keepalives.
- **Multicast**, created by a controller through the routing-and-control port: it has a
  flow number, a group and port, a fixed 32 frames per packet, no handle and no keepalives.

`source: core/idn-aoip-device/src/flowctl.rs`, `TxFlow`, `create_multicast`.

A multicast flow is announced in discovery only once its group is checked and *held*
(§4.5), and a second flow of the same device may not use the same group and port, because a
receiver joining either would receive both interleaved
(`source: core/idn-aoip-device/src/flowctl.rs`, `create_multicast`;
`source: core/idn-aoip-device/src/flows.rs`, `services` filter on `f.held`).

## 3. Wire format

### 3.1 mDNS / DNS-SD

Transport is standard: group 224.0.0.251, port 5353, TTL 255, the group joined on the
device's own interface, loopback enabled, a 100 ms read timeout
(`source: core/idn-aoip-device/src/mdns/mod.rs`, `GROUP`, `PORT`;
`source: core/idn-aoip-device/src/mdns/responder.rs`, `listener`). What is vendor-specific
is the **set of service types and the TXT keys**.

Service types, each under `._udp.local` (`source: core/idn-aoip-device/src/mdns/records.rs`,
`type_name`):

| Type | Instance | Port | TTL | Role |
|---|---|---:|---:|---|
| `_netaudio-arc` | device name | 4440 | 4500 | routing and control |
| `_netaudio-cmc` | device name | 8800 | 120 | registration |
| `_netaudio-chan` | `<channel>@<device>` | 4455 | 120 | one transmit channel |
| `_netaudio-bund` | `<flow number>@<device>` | 4455 | 120 | one multicast transmit flow |

TXT contents, exactly as written (`source: core/idn-aoip-device/src/mdns/records.rs`,
`services`):

`_netaudio-arc`:

| Key | Value written | Meaning |
|---|---|---|
| `arcp_vers` | `2.7.41` | routing-and-control protocol version |
| `arcp_min` | `0.2.4` | minimum the device speaks |
| `router_vers` | `4.0.2` | the routing software's version |
| `router_info` | board name | free text |
| `mf` | manufacturer | |
| `model` | model number | |

`_netaudio-cmc`:

| Key | Value written | Meaning |
|---|---|---|
| `id` | device id in 16 hex digits | |
| `process` | process id, decimal | |
| `cmcp_vers` | `1.2.0` | registration protocol version |
| `cmcp_min` | `1.0.0` | |
| `server_vers` | `4.0.2` | |
| `channels` | `0x6000004d` | capability word |
| `mf`, `model` | as above | |

plus two empty strings, which is legal in a TXT record.

`_netaudio-chan`, factory instance (the one with `default` appended) and renamed instance:

| Key | Value written | Meaning |
|---|---|---|
| `txtvers` | `2` | |
| `dbcp1` | `0x1102` | flow-control protocol version |
| `dbcp` | `0x1004` | |
| `id` | channel number, decimal, from 1 | |
| `rate` | sample rate, Hz | |
| `pcm` | `<bytes per sample> <pcm type in hex>` e.g. `3 e` | |
| `enc` | bits per sample | |
| `en` | bits per sample (same value) | |
| `latency_ns` | the transmit latency, ns | |
| `fpp` | `32,2` — largest,smallest frames per packet | |
| `nchan` | `min(8, transmit channels)` | channels this device can offer |
| `default` | (an empty string, factory instance only) | marks the factory-named service |
| `b.<flow>` | `<position>` | present only if this channel is in multicast flow `<flow>` |

`source: core/idn-aoip-device/src/mdns/records.rs`; the reader side is
`source: core/idn-aoip-device/src/receiver.rs`, `ChanInfo::from_txt`.

`_netaudio-bund`:

| Key | Value written | Meaning |
|---|---|---|
| `txtvers` | `1` | |
| `id` | flow number | |
| `nchan` | channels in the flow | |
| `latency_ns` | latency, ns | |
| `fpp` | frames per packet, **one number** (not a pair) | |
| `rate` | sample rate, Hz | |
| `enc` | bits per sample | |
| `a.0` | first destination address (the group) | |
| `p.0` | first destination port | |

`source: core/idn-aoip-device/src/mdns/records.rs`; the single number in `fpp` is
deliberate: a receiver reading one integer never joined when the pair form was used
there. The bundle reader is `source: core/idn-aoip-device/src/receiver.rs`,
`BundleInfo::from_txt`.

Records and classes: PTR records are `CLASS_IN`; SRV, TXT and A records carry the
cache-flush bit (`CLASS_IN | 0x8000`). SRV has priority 0, weight 0, and targets
`<host label>.local`; the host label is the device name with every character that a host
label cannot hold replaced by `-`, and `idn-aoip` if that leaves nothing. The host's A
record has TTL 120 (`source: core/idn-aoip-device/src/mdns/records.rs`, `UNIQUE`, `srv`,
`a`, `host_label`).

Answer packing: each service's PTR with its SRV and TXT as additional records in one
datagram, and the host's A record appended to each; any datagram is kept at or under 1400
bytes (`PACKET_MOST`), splitting between service groups, never inside one
(`source: core/idn-aoip-device/src/mdns/records.rs`, `pack`). A one-shot ("legacy") query
from another port is answered with its message id, its questions echoed, TTLs capped at
10 s, and the cache-flush bit cleared, in at most four datagrams of at most 8900 bytes
(`source: core/idn-aoip-device/src/mdns/responder.rs`, `legacy_reply`,
`LEGACY_DATAGRAMS`, `LEGACY_MOST`).

### 3.2 Routing-and-control port (UDP 4440)

All integers big-endian. Every request and reply begins with a 10-byte header
(`source: core/idn-aoip-device/src/arc/mod.rs`, `request_header`, `reply`):

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 2 | u16 | protocol word (echoed) |
| 2 | 2 | u16 | total datagram length, in bytes |
| 4 | 2 | u16 | sequence / message id (echoed) |
| 6 | 2 | u16 | opcode |
| 8 | 2 | u16 | result: **0 in a request**, a result code in a reply |

A request is answered only if all of: at least 10 bytes, the length word equals the
datagram's length, and bytes 8–9 are zero. Otherwise nothing is sent
(`source: core/idn-aoip-device/src/arc/mod.rs`, `request_header`, `answer`). Unknown
opcodes also get no reply.

Opcodes (`source: core/idn-aoip-device/src/arc/mod.rs`, module `op`):

| Opcode | Name | Direction | Body |
|---|---|---|---|
| `0x1000` | counts | read | none |
| `0x1001` | rename device | write | `00 00`, name, NUL |
| `0x1002` | name | read | none |
| `0x1003` | info | read | none |
| `0x1100` | settings | read | none |
| `0x1101` | set latency | write | property list |
| `0x1102` | properties | read | none (a 94-byte zero reply) |
| `0x2000` | transmit channels | read | start, as `00 01 <start hi> <start lo> 00 00` |
| `0x2010` | transmit names | read | `00 01 <start> <count>` |
| `0x2013` | rename transmit channel | write | see below |
| `0x2200` | transmit flows | read | start |
| `0x2201` | create multicast flow | write | see below |
| `0x2202` | delete multicast flow | write | `00 01 00 00`, flow number |
| `0x2320` | transmit availability | — | always refused |
| `0x3000` | receive channels | read | start |
| `0x3001` | rename receive channel | write | see below |
| `0x3010` | subscribe | write | records |
| `0x3014` | unsubscribe | write | `u32 count`, then channels |
| `0x3200` | receive flows | read | start |
| `0x3300` | port ranges | read | none |

Result codes: `0x0001` OK, `0x8112` more follows, `0xFFFF` bad start page, `0x0030`
refused (`source: core/idn-aoip-device/src/arc/mod.rs`, `OK`, `MORE`, `BAD_START`,
`REFUSED`).

**Counts, `0x1000`** — body of 34 bytes: a capability word `0x0030`, then u16 values in this
order: transmit channels, receive channels, 4, `min(8, transmit)`, 8, 32, 32,
`transmit + receive`, 1, 1, then 12 zero bytes
(`source: core/idn-aoip-device/src/arc/mod.rs`, `counts`).

**Info, `0x1003`** — a 38-byte layout followed by NUL-terminated strings; `0x2729` at
layout offset 30, `0x1102` at 34, and string pointers at offsets 6 (board), 8 (revision),
12 (name), 14 (factory name), 16 (name again)
(`source: core/idn-aoip-device/src/arc/mod.rs`, `info`).

**Settings, `0x1100`** — one byte of capacity, one byte of live count, then a table of
4-byte entries `{property u16, pointer u16}` and each property's u32 value at its pointer.
The six properties are `0x8020` sample rate, `0x8204` default latency, `0x8205` configured
latency, `0x8301` active latency, `0x8302` maximum latency, `0x8306` minimum latency
(`source: core/idn-aoip-device/src/arc/mod.rs`, `settings`, module `prop`).

**Set latency, `0x1101`** — a property list: count at body offset 0, entries of 4 bytes
from body offset 2, each `{property u16, pointer u16}`; the one carrying `0x8205` points at
a u32 of nanoseconds. A value outside the device's range is refused; otherwise the request
body is echoed back with `0x0001` (`source: core/idn-aoip-device/src/arc/mod.rs`,
`set_latency`).

**Channel descriptor** — 32 bytes, written at a 4-byte boundary of the datagram and shared
by all records of a page (`source: core/idn-aoip-device/src/arc/pages.rs`, `descriptor`):

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 4 | u32 | sample rate |
| 4 | 1 | u8 | always 1 |
| 5 | 1 | u8 | always 1 |
| 6 | 2 | u16 | bits per sample |
| 8 | 2 | u16 | `0x0400` |
| 10 | 2 | u16 | bits per sample |
| 12 | 2 | u16 | bits per sample |
| 14 | 2 | u16 | PCM type bitmap (`0x000e` = 16, 24 and 32 bits) |

**Receive channels, `0x3000`** — body: capacity byte (16), count byte, then 20-byte
records, each `{channel u16, 6 u16, descriptor pointer u16, channel-name pointer u16,
device-name pointer u16, name pointer u16, status u32}`, with pointers as datagram
offsets into NUL-terminated strings appearing after the record table
(`source: core/idn-aoip-device/src/arc/pages.rs`, `rx_page`). The status word's low half
sits at record offset 14, which is where controllers read it.

**Transmit channels, `0x2000`** — 8-byte records `{channel u16, 7 u16, descriptor pointer,
factory-name pointer}`, 32 per page (`source: core/idn-aoip-device/src/arc/pages.rs`,
`tx_page`).

**Transmit names, `0x2010`** — 6-byte records `{channel u16, channel u16, name pointer}`.
With more than 32 outputs, the 32 names returned for a request starting at 1 are the
renamed channels first, in channel order, then the rest by number
(`source: core/idn-aoip-device/src/arc/pages.rs`, `tx_names`).

**Transmit flows, `0x2200`** (`source: core/idn-aoip-device/src/flows.rs`, `tx_page`) —
body: capacity byte 32, count byte, a table of 32 u16 record pointers, then per record:
`{number u16, type u16, rate u32, 0 u16, bits u16, destination count u16 = 1, channel count
u16, destination pointer u16, channel u16 …}`, followed by the extension pointer. The
record type is `0x0002` for a multicast flow and `0x0011` for a unicast one. The extension
is `{length in words = 10, 1, 0, 0, fpp u16, name pointer u16, latency u32, media class
u16 = 1, 0}`; for a unicast flow the receiver's device name and flow name pointers are
written at extension offsets 4 and 6. Destinations are the 8-byte socket block of §3.3.

**Receive flows, `0x3200`** (`source: core/idn-aoip-device/src/flows.rs`, `rx_page`) — body:
capacity byte 32, count byte, a table of 32 u16 pointers, then per record:
`{number u16, 1 u16, rate u32, bits u32, 1 u16, slots u16, bitmap words u16, socket pointer,
slot bitmap pointers …, status block pointer}`, each record's data placed after its own
pointer list and before the next record. The status block is `{status u16, 1 u16, 0x0800,
0, latency u32, 0, 0}`. A slot's bitmap is a bitmask of 1-based receive channel numbers,
16 channels per u16 word.

**Subscribe, `0x3010`** (`source: core/idn-aoip-device/src/arc/subscriptions.rs`) — body
byte 1 is the record count; each record is 6 bytes `{0 u16, receive channel u16,
channel-name pointer u16, device-name pointer u16}`. Both pointers non-zero subscribes;
either zero unsubscribes. A device name of `.` means this device itself. All-or-nothing:
any invalid record refuses the whole request.

**Unsubscribe, `0x3014`** — a u32 count at body offset 0 (datagram offset 8), then that many
u32 channel numbers; the datagram length must be exactly `12 + 4 × count`.

**Renames** — device: `00 00` then the name and NUL
(`source: core/idn-aoip-device/src/arc/renames.rs`); transmit channel: `00 00 02 01 00 00
00 <channel>`, pointer `0x0018`, six zero bytes, then the name; receive channel: `00 00 02
01 00 <channel>`, pointer `0x0014`, four zero bytes, then the name. The pointer is a
datagram offset. Names that clash with another output (compared case-insensitively, and
also against another output's default name) are refused.

**Port ranges, `0x3300`** — eight bytes: `0x3800 0x38FD 0x38FE 0x38FF`, i.e. 14336, 14589,
14590, 14591.

**Create multicast flow, `0x2201`** (`source: core/idn-aoip-device/src/flows.rs`,
`parse_create`) — at datagram offset 10: `0x0101`, `0x0010`, u16 zero, flow number u16,
then zero padding to offset 28 where the destination count u16 sits, channel count u16 at
30, destination pointers from 32, channel numbers after them, then the extension pointer.
The extension at offset `E` must begin with the word length 10; frames per packet are at
`E+8`, the name pointer at `E+10`, the media class at `E+16` (1 native, 3 RTP/AES67). The
reply body is `u16 1`, two zero bytes, the flow number. Validation: number 1–32, at most
`min(8, transmit channels)` channels, each non-zero, unique and within the device, media
class 0 or 1 only, at most one destination, that destination multicast, its port non-zero
and not a reserved port (§4.5) (`source: core/idn-aoip-device/src/flows.rs`, `create_ok`).

### 3.3 Flow-control port (UDP 4455)

The same 10-byte header, with protocol word `0x1102`
(`source: core/idn-aoip-device/src/flowctl.rs`, `PROTOCOL`, `header`). All big-endian.

| Opcode | Name | Body |
|---|---|---|
| `0x0100` | set up | see below |
| `0x0101` | stop | 6-byte handle at datagram offset 10 |
| `0x0102` | change | 6-byte handle at 10, channel count u16 at 16, channels from 18 |

Results: `0x0001` OK, `0x0103` not found, `0x0301` wrong sample rate, `0x0302` bad channel or
frames per packet, `0x0315` too many flows
(`source: core/idn-aoip-device/src/flowctl.rs`, module `result`).

Set-up request (`source: core/idn-aoip-device/src/flowctl.rs`, `setup_request`,
`parse_setup`), body offsets relative to datagram offset 10:

| Body offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 2 | u16 | pointer to the receiver's device name |
| 2 | 4 | u32 | sample rate, Hz |
| 6 | 4 | u32 | bits per sample |
| 10 | 2 | u16 | always 1 |
| 12 | 2 | u16 | channel count `n` |
| 14 | 2 | u16 | pointer to the destination socket block |
| 16 | 2·n | u16 × n | transmit channel per slot, 1-based; 0 is an empty (silent) slot |
| 16 + 2n | 2 | u16 | pointer to the next field, `0x1C + 2n` as a datagram offset |
| 20 + 2n | 2 | u16 | `0x0A00` |
| 22 + 2n | 2 | u16 | `0x0002` |
| 24 + 2n | 2 | u16 | frames per packet |
| 26 + 2n | 2 | u16 | pointer to the flow name |
| 28 + 2n | 12 | bytes | zero |
| 40 + 2n | … | strings | device name, NUL, flow name, NUL, padded to a multiple of 8 |
| … | 8 | bytes | socket block `08 02 <port u16> <ipv4 4 bytes>`, 8-aligned |

The reply's body is the 6-byte handle. A handle is opaque to the receiver; in this
implementation it is the flow index as a u32 followed by a u16 serial, both big-endian
(`source: core/idn-aoip-device/src/flowctl.rs`, `setup`).

Semantics: a set-up is accepted only from the address it names (loopback excepted); a
destination that is unspecified, broadcast or multicast, or a zero port, is refused; a
channel listed twice (ignoring zeros) is refused; sample width must be 16, 24 or 32; and
`channels × bytes × fpp ≤ 1463`. A set-up for an address and port that already has a flow
*changes that flow's* channels and returns its existing handle rather than creating a new
one. With all 32 flows in use the reply is `0x0315`
(`source: core/idn-aoip-device/src/flowctl.rs`, `flow_fits`, `setup`). Only the flow's own
receiver — or the local machine — may change or stop it, which prevents anyone on the
network from stopping flows by handle (`source: core/idn-aoip-device/src/flowctl.rs`,
`find_from`).

### 3.4 The media packet

| Offset | Size | Type | Endianness | Meaning |
|---:|---:|---|---|---|
| 0 | 1 | u8 | — | always `0x02` |
| 1 | 4 | u32 | **big** | whole seconds of the media clock of this packet's first sample |
| 5 | 4 | u32 | **big** | sample index within that second, `< sample rate` |
| 9 | … | bytes | — | sample frames, interleaved, big-endian |

`source: core/idn-aoip-device/src/audio.rs`, `HEADER`, `encode_i32`, `header`.

- The timestamp is the pair (seconds, sample-within-second), so the media clock is
  `seconds × rate + sample`. The seconds field is 32 bits, so the whole count wraps; a
  receiver reconstructs the full value nearest its own `now`
  (`source: core/idn-aoip-device/src/audio.rs`, `join`).
- A packet's first sample is stamped **0.5 ms early** — `rate / 2000` samples, 24 at
  48 kHz (`source: core/idn-aoip-device/src/audio.rs`, `lead`).
- Each sample is the **top 2, 3 or 4 bytes of a left-justified 32-bit signed sample**,
  big-endian. So 16-bit, 24-bit and 32-bit samples all describe the same value range
  (−1.0 … +1.0 mapped onto the full 32-bit signed range) and differ only in how many low
  bytes are dropped (`source: core/idn-aoip-device/src/audio.rs`, `encode_i32`, `sample`,
  `slot_i32`).
- The frame count is derived from the payload length: `payload / (channels × bytes)`, a
  partial trailing frame discarded (`source: core/idn-aoip-device/src/audio.rs`, `frames`).
- Media packets carry no sequence number, no SSRC and no explicit channel count: the
  receiver knows the channel count and sample width from the flow it joined, and detects a
  missing packet only as a timestamp gap.

**Keepalives.** A receiver of a unicast flow sends the two bytes `0x13 0x37` back to the
transmitter it receives from every 250 ms; the transmitter stops a unicast flow after 4 s
without one, and any datagram received on its media socket from a flow's destination counts
as a keepalive regardless of content or length
(`source: core/idn-aoip-device/src/receiver.rs`, `KEEPALIVE`, `KEEPALIVE_EVERY`;
`source: core/idn-aoip-device/src/engine.rs`, `TX_EXPIRES`, `KEEPALIVES_READ_EVERY`).

### 3.5 Settings port (UDP 8700), notifications (8702), heartbeat (8708)

A 32-byte header precedes every message of this family
(`source: core/idn-aoip-device/src/settings.rs`, `message`):

| Offset | Size | Type | Meaning |
|---:|---:|---|---|
| 0 | 2 | u16 BE | protocol: `0xFFFF` for settings messages, `0xFFFE` for heartbeats |
| 2 | 2 | u16 BE | total length |
| 4 | 2 | u16 BE | sequence number |
| 6 | 2 | u16 BE | the sender's process id |
| 8 | 8 | bytes | the sender's device id |
| 16 | 8 | bytes | a fixed vendor string, exactly `Audinate` |
| 24 | 8 | bytes | message type |
| 32 | … | bytes | content |

Message types (`source: core/idn-aoip-device/src/settings.rs`, module `kind`):

| Literal, bytes 24–31 | Purpose | Content size |
|---|---|---:|
| `07 2A 00 60 00 00 00 00` | board information | 200 |
| `07 2A 00 C0 00 00 00 00` | product information | 336 |
| `07 2A 00 20 00 00 00 00` | clock status | 112 |
| `07 2A 00 11 00 00 00 00` | network (interface) status | 64 |
| `07 2A 00 78 00 00 00 00` | clear-configuration status | 8 |
| `07 2A 00 80 00 00 00 00` | sample-rate status | 20 |
| `07 2A 00 82 00 00 00 00` | encoding status | 20 |
| `07 2A 01 02 00 00 00 00` | channel-change notification | 2 + bitmask |
| `00 08 00 01 10 00 00 00` | heartbeat | variable |

A request is matched on bytes 24–31 with byte 25 ignored: byte 0 must be `0x07`, byte 2
zero and bytes 4–6 zero; then byte 3 selects the kind (`0x61` board, `0xC1` product,
`0x21` clock, `0x13` network, `0x77` clear configuration, `0x81` sample rate, `0x83`
encoding), with byte 7 required to be zero for board and product only
(`source: core/idn-aoip-device/src/settings.rs`, `asked`).

Content layouts of note:

- **Board (200 bytes)** — bytes 0–3 platform version as `{3, minor, patch hi, patch lo}`,
  bytes 4–7 hardware version `{3,0,0,0}`, board name at 0x0C and 0x38, capability bits at
  0x17 (bits 0x18 advertise sample-rate and encoding support, which the statuses then
  report as fixed), byte 0xBB `0x1F` (a zero there makes controllers re-ask every second)
  (`source: core/idn-aoip-device/src/settings.rs`, `board`).
- **Product (336 bytes)** — manufacturer at 0, board name at 8, version at 0x1C, 0x1D and
  0x1E, manufacturer again at 0x2C, model name at 0xAC.
- **Network (64 bytes)** — `00 01` then zeros, link speed u16 in Mbit/s, `0x0001`, MAC,
  IPv4, netmask, gateway twice, then `00 18 00 30`.
- **Clock (112 bytes)** — byte 1 and byte 3 are `3` when locked and `1` when not (the value
  1 means "not locked" in this field), byte 7 `0x9F`, frequency offset as i32 in ppb, MAC,
  then the leader's 8-byte identity twice (`source: core/idn-aoip-device/src/settings.rs`,
  `clock`).
- **Sample rate / encoding (20 bytes)** — pointer `0x0018` to the offered value's vector,
  count 1, current value, requested value, two u16 zero, then the value again. The encoding
  status uses the same layout with the bits per sample as the value
  (`source: core/idn-aoip-device/src/settings.rs`, `fixed_status`).
- **Channel-change notification** — a u16 length, then a bitmask of changed receive
  channels, channel 1 = bit 0 of the first byte
  (`source: core/idn-aoip-device/src/settings.rs`, `channels_changed`).
- **Heartbeat content** — absent entirely when the device has no usable clock, which makes
  the heartbeat an empty body. Otherwise a sequence of parts, each `{length u16, tag u16,
  4 u16, inner length u16, seq u16, 0 u16, …}`:
  - tag `0x8001`, length 16: the clock's frequency offset as i32 in ppb;
  - tag `0x8002`, length `24 + levels`: transmit level count, 0, receive level count, 0,
    offset 24, 0, then the level bytes (transmit then receive), padded to a multiple of 4;
  - tag `0x8003`, length `24 + 4 × flows`: flow count, 0, offset 24, 0, the sample rate as
    u32, then one measured latency per flow slot as u32, in samples.

  `source: core/idn-aoip-device/src/settings.rs`, `heartbeat`, `Beat`.
- **Level byte** — `round(−40 × log10(peak))`, clamped to 0 … 255: 0 is full scale and 255
  is at or below −127.5 dBFS; a non-positive or NaN peak gives 255
  (`source: core/idn-aoip-device/src/settings.rs`, `level_byte`).

**Notifications** are multicast to 224.0.0.231:8702; **heartbeats** to 224.0.0.233:8708
every second (`source: core/idn-aoip-device/src/settings.rs`, `NOTIFY`, `HEARTBEAT`;
`source: core/idn-aoip-device/src/server.rs`, the heartbeat thread). A reply to a settings
request goes to the notification group at most once per kind per 250 ms, and always to the
asker for board, product, sample rate and encoding
(`source: core/idn-aoip-device/src/server.rs`, the settings thread).

**Registration (port 8800).** A request framed exactly like the routing-and-control header
(§3.2) with protocol word `0x1200` and opcode `0x1001`; the reply body is 22 bytes:
process id u16, device id 8, u16 1, u16 0, IPv4 4, settings port u16, u16 0
(`source: core/idn-aoip-device/src/settings.rs`, `cmc_registration`,
`is_cmc_registration`).

### 3.6 SAP and SDP (AES67 interoperation)

For interoperation with AES67 equipment the library speaks the standards directly
(`source: media/idn-audio/src/aes67/mod.rs`).

**SAP** — group 239.255.255.255, port 9875, TTL as configured, announced every 30 s and
withdrawn on stop; a stream not heard again for 300 s is dropped
(`SAP_GROUP`, `SAP_PORT`, `SAP_INTERVAL`, `SAP_TIMEOUT`). Packet layout:

| Offset | Size | Meaning |
|---:|---:|---|
| 0 | 1 | `0x20` for an announcement, `0x24` for a withdrawal (version 1 and the deletion bit) |
| 1 | 1 | authentication length in 4-byte words (0) |
| 2 | 2 | message id hash, big-endian |
| 4 | 4 or 16 | originating source address |
| 8 or 20 | … | optional payload type `application/sdp` and a NUL |
| … | … | the session description text |

`source: media/idn-audio/src/aes67/mod.rs`, `sap_packet`, `parse_sap`. The message id hash
is derived from the session id and version so that a changed description gets a new hash
(`sap_hash`). A stream is withdrawn or replaced only by the address that announced it while
its announcement is current.

**SDP** — the description is emitted with CRLF line endings and these attributes
(`source: media/idn-audio/src/aes67/mod.rs`, `Sdp::to_text`):

| Line | Content |
|---|---|
| `v=0` | version |
| `o=- <session id> <version> IN IP4 <origin>` | originator |
| `s=<name>` | stream name |
| `c=IN IP4 <group>/<ttl>` | destination |
| `t=0 0` | timing |
| `m=audio <port> RTP/AVP <payload type>` | media |
| `a=rtpmap:<pt> L24/<rate>/<channels>` | encoding |
| `a=ptime:<ms>` | packet time |
| `a=ts-refclk:ptp=IEEE1588-2008:<GMID>:<domain>` or `a=ts-refclk:local` | clock source (RFC 7273) |
| `a=mediaclk:direct=<offset>` | the RTP timestamp is the media clock plus this offset |
| `a=recvonly` | |

The parser accepts media-level `c=` lines (which win over the session-level one), a
`source-filter: incl IN IP4 <group> <sender>` line, `i=` lines, unknown `a=` lines, and both
`L24` and `L16` encodings; it requires an audio `m=` line, an `rtpmap` for that payload type,
a non-unspecified `c=`, 1–64 channels, a rate in 8000…384000 Hz and a payload within
65507 − 12 bytes (`source: media/idn-audio/src/aes67/mod.rs`, `Sdp::parse`). Frames per
packet are derived from `ptime` by rounding to the nearest frame, so 0.125 ms at 48 kHz is
6 frames and 1.088 ms at 44.1 kHz is 48
(`frames_per_packet`).

### 3.7 RTP payload and packetisation

| Field | Value |
|---|---|
| RTP header written | 12 bytes: `0x80`, payload type, sequence u16 BE, timestamp u32 BE, SSRC u32 BE, then payload |
| payload types used when sending | 98 |
| encodings | `L24` (3 bytes/sample) and `L16` (2 bytes/sample), big-endian |
| samples per packet | 48 frames at every rate |
| packet time | 1000 µs at 48 kHz, 1088 µs at 44.1 kHz, 500 µs at 96 kHz |
| default port | 5004 |
| default group | 239.69.x.y derived from the stream name |
| DSCP marking | AF41, i.e. TOS byte `34 << 2` |
| multicast TTL | 32 by default, 0 keeps the stream on the machine |

`source: media/idn-audio/src/aes67/mod.rs`, `rtp_packet`, `parse_rtp`, `Encoding`,
`RTP_PORT`, `sender_socket`; `source: media/idn-audio/src/aes67/send.rs`, `ptime_us`,
`group_for`. 48 frames per packet at every rate is deliberate: it is the AES67 packet size
and keeps 8 channels of 24-bit samples within the MTU (1 ms at 48 kHz, 1.088 ms at 44.1 kHz,
0.5 ms at 96 kHz).

The RTP timestamp is the media clock (site time × rate) plus the `mediaclk:direct` offset,
with only the low 32 bits sent; packets are due at multiples of the frame count in media
time, and a sender more than 50 ms late re-aligns to now and counts a skip
(`source: media/idn-audio/src/aes67/send.rs`).

The receiver:

- accepts only the configured payload type and a payload whose length is a whole number of
  frames, counting anything else as "foreign";
- holds one source at a time (by SSRC) and restarts cleanly when another arrives after a
  second of silence;
- extends the 16-bit sequence number to 64 bits relative to the highest seen, so wraparound
  and out-of-order packets are handled;
- waits `jitter_ms` for a gap before inserting silence, capped at one second of silence per
  gap;
- hands on blocks of `block_ms` (20 ms by default, 2 ms in low-latency mode) with an IDN
  timestamp of the block's first sample on the site clock when the announced grandmaster is
  this machine's, or on the stream's own clock otherwise.

`source: media/idn-audio/src/aes67/receive.rs`.

## 4. Behaviour / state machine

### 4.1 Announcement

At start the device answers queries and announces every record twice, one second apart
(RFC 6762 §8.3). Announcements triggered by a change are queued and sent by the responder's
own thread, each instance announced as it is *when sent* — an instance renamed again
meanwhile is not resurrected — and at most one burst every 250 ms
(`source: core/idn-aoip-device/src/mdns/responder.rs`, `Pending`, `BURST_EVERY`,
`announce_named`).

Changes are handled as follows (`Responder::set`):

- an instance that disappeared is announced with TTL 0 (a goodbye);
- a new or changed instance is announced, twice a second apart;
- an instance whose TXT merely changed — a channel joining a multicast flow — is **not** said
  goodbye to first, so controllers do not see the channel vanish and return;
- the host's address is bid goodbye only when the host name itself changed.

At shutdown everything is said goodbye with TTL 0 and the responder's thread is stopped
first, so nothing is answered live after the goodbyes.

### 4.2 Query handling

A question for a service type is answered with the PTR plus SRV and TXT as additionals; a
question for an instance is answered with SRV and TXT; a question for the host name is
answered with its A record. An answer already in the asker's known-answer list, with at
least half its TTL remaining, is suppressed (RFC 6762 §7.1). Questions are looked at once,
up to 64 per query (`QUESTIONS_MOST`), so a repeated question cannot multiply the reply.

A question with the unicast-response bit set gets a unicast reply to the asker; a multicast
question gets a multicast reply at most once per second for the same question. Unicast
replies are limited to 64 per second and to 256 KiB per second across all askers, and to
three replies per asker per question per second. A one-shot query from a port other than
5353 is answered as a legacy reply (§3.1)
(`source: core/idn-aoip-device/src/mdns/responder.rs`).

### 4.3 Discovery by a receiver

To subscribe, the receiver must turn a (channel name, device name) pair into an address,
a port, and the transmitter's parameters:

1. Resolve `<channel>@<device>._netaudio-chan._udp.local` for SRV and TXT with the
   unicast-response bit set, three times within a timeout. Many instances are resolved at
   once, five per query, three rounds, every answer heard being taken
   (`source: core/idn-aoip-device/src/mdns/lookup.rs`, `resolve`, `resolve_many`).
2. Read from the TXT: the flow-control address and port (from SRV), the channel number
   (`id`), the device's channel count (`nchan`), the sample width (`enc` or `en`), the
   largest frames per packet (`fpp`, first number), the latency (`latency_ns`), the sample
   rate (`rate`), and, if present, the multicast flow and position (`b.<flow>=<position>`).
   Values are sanity-checked: sample width must be 16, 24 or 32 (default 24); channel count
   1–512 (default 1); position 1–64 (`source: core/idn-aoip-device/src/receiver.rs`,
   `ChanInfo::from_txt`).
3. If the channel is in a multicast flow, read `<flow>@<device>._netaudio-bund._udp.local`
   for the group, port, channel count and frames per packet, and reject a group or port
   that is reserved (`source: core/idn-aoip-device/src/receiver.rs`,
   `BundleInfo::from_txt`).

### 4.4 Subscribing, flow setup, and status

Planning rules (`source: core/idn-aoip-device/src/receiver.rs`, `plan`):

- A transmit channel already carried by an existing flow is reused, and several receive
  channels may share its slot.
- A channel advertised as part of a multicast flow joins that flow, once per (device, flow)
  pair, with as many slots as the flow declares.
- Other new channels go into new unicast flows grouped per transmitter, up to
  `min(transmitter's nchan, own receive channels, 8)` channels per flow, and never into a
  free slot of an old flow.
- Flows that nothing uses any more are stopped.

Per-flow parameters chosen by the receiver: frames per packet
`min(transmitter's largest, floor(1400 / (channels × bytes)))`, at least 1; latency
`max(transmitter's latency, own minimum)`, capped at 40 ms
(`source: core/idn-aoip-device/src/flowctl.rs`, `fpp_for`, `flow_latency_ns`,
`FLOW_LATENCY_MOST_NS`). The flow name offered to the transmitter is
`<local flow number>_<process id>`.

Timeouts (`source: core/idn-aoip-device/src/receiver.rs`):

| Timer | Value | Meaning |
|---|---|---|
| `LOST_AFTER` | 2 s | no packet for this long means the flow is not receiving |
| `LOST_AGE` | 6 s | a flow must also be this old before it may be declared lost |
| `RESOLVE_EVERY` | 9 s | unresolved subscriptions are retried this often |
| `KEEPALIVE_EVERY` | 250 ms | keepalive to a unicast transmitter |
| `MAX_FLOWS` | 32 | receive flows kept |

Status is a pure function of subscription, last failure and whether packets are arriving
(`source: core/idn-aoip-device/src/receiver.rs`, `status_of`): no subscription ⇒ none; a
recorded failure ⇒ no-flows for `0x0315`, channel-format for a transmitter's wrong-rate
refusal, bundle-format for the multicast equivalent, failed otherwise; no flow ⇒
unresolved; flow receiving ⇒ unicast or multicast; flow not receiving ⇒ in progress.

### 4.5 Multicast group choice and reservation

A controller-created multicast flow either names a destination or gets one chosen from the
device's identity and flow number: 239.255.x.y with x from bits 8–15 of the seed, y from
bits 0–7 but at least 1, and the media port 4321
(`source: core/idn-aoip-device/src/flows.rs`, `pick_group`, `MEDIA_PORT`).

Before a group is used it is checked on the network and then *held*:

1. Ask for `<d>.<c>.<b>.<a>.in-addr.local` type A three times, 400 ms apart, and treat any
   positive answer that is not this process's own as "taken". This process marks its own
   answers with an extra TXT record at `_idn-aoip-origin.local` carrying a per-process
   opaque token, so its own answer is recognised and ignored
   (`source: core/idn-aoip-device/src/mdns/lookup.rs`, `group_taken`,
   `answer_reservation`, `origin`).
2. If taken, pick another group and repeat, up to five times.
3. Hold the group by publishing that A record (TTL 120), then check again — two devices that
   picked the same group simultaneously both see each other and one moves — and release it
   with TTL 0 when the flow goes.

`source: media/idn-aoip/src/groups.rs`, `claim`;
`source: core/idn-aoip-device/src/mdns/responder.rs`, `reserve`, `release`.

Reserved groups and ports, never used by a flow (`source: core/idn-aoip-device/src/flows.rs`,
`group_ok`): 224.0.0.x and 224.0.1.x (224.0.0.0/15), port 0, ports 319 and 320 (PTP event and
general), 5004 (RTP), 5353 (mDNS), 9875 (SAP), 8700–8800 (settings, notification, heartbeat,
registration) and 29250–29252.

### 4.6 Sending and receiving audio

**Sending.** All transmit flows share one socket. The send thread wakes, gathers every
packet now due across all flows (flows share packet boundaries because each aligns its
first packet up to a multiple of its frames-per-packet), and sends them; on Linux in one
batched call, elsewhere one datagram per call
(`source: core/idn-aoip-device/src/engine.rs`, `send_loop`, `send_all`).

Timing rules (`source: core/idn-aoip-device/src/engine.rs`):

- A flow's first packet's first frame is aligned **up** to a multiple of its frames per
  packet, measured in media samples.
- Every packet due by now is sent, in order; a late wake sends what it owes.
- A flow more than ten packets behind, or whose next packet is more than four seconds ahead
  of now, re-aligns to now.
- Packets are stamped `lead` (0.5 ms) before their first sample's time.
- With no usable media clock nothing is sent, and every flow's keepalive deadline is pushed
  forward, so flows do not expire while the clock is out.

**Receiving.** Each receive flow has its own socket, joined to its group for multicast or
bound to its port for unicast, non-blocking, with a 1 MiB receive buffer
(`source: core/idn-aoip-device/src/engine.rs`, `RxRun::new`). The receive thread waits on
all sockets at once, reads each ready socket in batches, and for each datagram:

1. discards packets from an address other than the recorded transmitter (for a unicast
   flow);
2. parses the 9-byte header, and if the timestamp is more than `latency + 2 ms` behind the
   play-out position, or more than 250 ms ahead (`rate / 4`), drops the packet and counts
   it;
3. otherwise writes each slot into its receive channels at `timestamp + latency`, taking
   the samples straight out of the packet in the integer domain;
4. records the source address (keepalives go there) and the arrival time.

`source: core/idn-aoip-device/src/engine.rs`, `receive_loop`.

### 4.7 Writing another device's state

Two mechanisms exist, and the code base is explicit about their status.

- **Reading** another device: request the routing-and-control port with the opcodes of
  §3.2, on protocol `0x27FF` for the legacy path; a device whose `arcp_vers` maps to a
  modern protocol (`0x2809`, `0x280C`, `0x280F`) is recognised and read for name and counts
  only. The mapping from `arcp_vers` to a protocol word is: each part clamped to (15, 15,
  255), combined as `a << 12 | b << 8 | c`, then rounded down to the nearest known word of
  `0x2729`, `0x27FF`, `0x2801`, `0x2809`, `0x280C`, `0x280F`
  (`source: core/idn-aoip-device/src/inventory.rs`, `arc_protocol`, `is_modern`,
  `LEGACY`).
- **Writing** another device: subscription changes on the routing-and-control port —
  legacy batched sets (`0x3010`, up to 16 records) and single-channel clears (`0x3014`),
  or a modern page (`0x3410`, at most 32 records, all of one media type, the string-sharing
  variant for one protocol family) — plus direct settings writes on the settings port.
  Every settings write is a 32-byte-header message with its own profile word at offset 24
  and type word at offset 26: sample rate (profile `07 27`, type `0x0081`), encoding
  (`07 27`, type `0x0083`), AES67 on/off (`07 34`, type `0x1006`), clock source and
  preferred leader (`07 3A`), identify (`07 31`, type `0x0063`), reboot (`07 3A`, type
  `0x0090`), factory reset (the same with a `1` last), clear configuration (`07 3E`, type
  `0x0077`); and latency writes are the routing-and-control `0x1101` with property
  `0x8205`
  (`source: core/idn-aoip-device/src/control.rs`, `writes.rs`, `inventory.rs`,
  `settings_request`).

  The write list is gated: each command is offered only after it has been verified on real
  equipment, and a lab switch offers the rest for testing
  (`source: core/idn-aoip-device/src/writes.rs`, `CHECKED`, `UNCHECKED_SWITCH`).

### 4.8 Device discovery for a site manager

Devices are found by browsing `_netaudio-arc._udp`, then each is read on its
routing-and-control port — name, counts, receive channels with subscriptions, transmit
channels with names — again every 30 s, and written to one XML document for the
site manager. A device unseen for 60 s is dropped; a read is given 20 s and three tries
(`source: core/idn-aoip-device/src/devices/mod.rs`).

## 5. Constants and literals

### 5.1 mDNS

| Constant | Value |
|---|---|
| group / port | 224.0.0.251 / 5353 |
| TTL | 255 |
| service types | `_netaudio-arc`, `_netaudio-cmc`, `_netaudio-chan`, `_netaudio-bund`, all `._udp.local` |
| ARC TTL / other TTL | 4500 / 120 |
| host A record TTL | 120 |
| cache-flush class | `CLASS_IN | 0x8000` |
| maximum datagram | 1400 bytes |
| maximum legacy datagram | 8900 bytes, at most 4 datagrams |
| maximum questions examined | 64 |
| announcement burst interval | 250 ms |
| repeat announcement | 1 s after the first |
| unicast replies | 64/s and 256 KiB/s, 3 per asker per question per second |
| multicast answer repetition | at most once per second per question |

### 5.2 Routing and control

| Constant | Value |
|---|---|
| header | 10 bytes |
| result OK / more / bad start / refused | `0x0001` / `0x8112` / `0xFFFF` / `0x0030` |
| receive page capacity | 16 records of 20 bytes |
| transmit page capacity | 32 records of 8 bytes |
| names page capacity | 32 records of 6 bytes |
| flow page capacity | 32 |
| descriptor | 32 bytes, 4-aligned |
| port ranges reply | `0x3800 0x38FD 0x38FE 0x38FF` |
| PCM type default | `0x000e` |
| latency properties | `0x8204`, `0x8205`, `0x8301`, `0x8302`, `0x8306` |
| sample rate property | `0x8020` |

### 5.3 Flow control and media

| Constant | Value |
|---|---|
| protocol word | `0x1102` |
| set-up / stop / change | `0x0100` / `0x0101` / `0x0102` |
| OK / not found / rate / bad channel / too many | `0x0001` / `0x0103` / `0x0301` / `0x0302` / `0x0315` |
| maximum flows | 32 |
| maximum channels per flow | 8 |
| maximum frames per packet | 256 |
| payload ceiling | 1500 − 28 − 9 = 1463 bytes |
| media port | 4321 |
| media header | 9 bytes, magic `0x02` |
| timestamp lead | `rate / 2000` samples |
| keepalive | `0x13 0x37`, every 250 ms |
| unicast flow expiry | 4 s without a keepalive |
| packet size ceiling for a receiver's choice | 1400 − header |

### 5.4 Settings family

| Constant | Value |
|---|---|
| settings port / notification / heartbeat | 8700 / 224.0.0.231:8702 / 224.0.0.233:8708 |
| protocol words | `0xFFFF` settings, `0xFFFE` heartbeat |
| vendor field | `Audinate` |
| heartbeat interval | 1 s |
| board / product / clock / network content size | 200 / 336 / 112 / 64 bytes |
| heartbeat part tags | `0x8001` clock, `0x8002` levels, `0x8003` latency |
| level byte | `round(−40 log10 peak)`, 255 for silence |
| registration protocol / opcode | `0x1200` / `0x1001`, reply 22 bytes |

### 5.5 AES67 interoperation

| Constant | Value |
|---|---|
| SAP group / port / interval / timeout | 239.255.255.255 / 9875 / 30 s / 300 s |
| RTP default port | 5004 |
| payload type used when sending | 98 |
| encodings | `L24`, `L16` |
| frames per packet | 48 |
| packet time | 1000 / 1088 / 500 µs at 48 / 44.1 / 96 kHz |
| group range used when choosing | 239.69.x.y |
| DSCP | AF41 (TOS byte `34 << 2`) |
| TTL | 32 |
| `ts-refclk` forms | `ptp=IEEE1588-2008:<GMID>:<domain>`, `local` |
| `mediaclk` form | `direct=<offset>` |

### 5.6 Standards-based versus reverse-engineered

| Element | Standing |
|---|---|
| mDNS query/answer/announcement/goodbye mechanics, cache-flush, known-answer suppression, legacy one-shot replies | RFC 6762; standard |
| Service discovery structure, TXT record syntax | RFC 6763; standard |
| The service type names `_netaudio-*` and every TXT key | **vendor-specific** |
| Host naming (`<name>.local`) | standard convention |
| Group reservation through `<a>.<b>.<c>.<d>.in-addr.local` and the per-process marker | **vendor convention**, reverse-engineered |
| SAP packet layout and announcement cadence | RFC 2974; standard |
| SDP structure, `rtpmap`, `ptime`, `source-filter` | RFC 4566 / RFC 8866 draft lineage; standard |
| `ts-refclk` and `mediaclk` | RFC 7273; standard |
| RTP header and payload carriage | RFC 3550; standard |
| `L24` / `L16` sample layout | RFC 3190; standard |
| Routing-and-control opcodes, page layouts, result codes, renames, subscriptions | **vendor-specific, reverse-engineered** |
| Flow-control set-up/change/stop messages, handle semantics | **vendor-specific, reverse-engineered** |
| The 9-byte media header, its magic byte, big-endian fields, left-justified sample rule, timestamp lead | **vendor-specific, reverse-engineered** |
| Keepalive bytes and the 4 s expiry | **vendor-specific, reverse-engineered** |
| Settings message header, type words, board/product/network/clock/heartbeat layouts | **vendor-specific, reverse-engineered** |
| Registration ("CMC") request and reply | **vendor-specific, reverse-engineered** |
| The subscription status code set | **vendor-specific, reverse-engineered** |
| PTP | IEEE 1588, see `clock.md` |

## 6. Failure modes and recovery

| Symptom | Detection | Response | Source |
|---|---|---|---|
| another device already answers for this name | a resolve of `_netaudio-arc` for the same name returns a different address | append `-2` to the name and say so | `media/idn-aoip/src/main.rs` |
| a port already in use | bind fails | the server fails to start; the program exits | `core/idn-aoip-device/src/server.rs`, port error |
| malformed request | length word ≠ datagram length, non-zero result slot, unknown opcode | no reply at all | `arc/mod.rs`, `request_header` |
| a page's start is 0 | start value 0 | refused with `0xFFFF` | `arc/mod.rs`, `start` |
| a flow creation request is invalid | number, channels, class, destination, name length | refused with `0x0030`, nothing created | `flows.rs`, `create_ok` |
| a multicast group is held by someone else | `in-addr` answer with a foreign marker | pick another group, up to five tries; then check again after holding it | `mdns/lookup.rs`, `groups.rs` |
| a unicast receiver goes away | no keepalive for 4 s | stop the flow, free its number in the flow table too, count an expiry | `engine.rs`, `flowctl.rs` |
| a receiver is refused for lack of flows | result `0x0315` | the receive channel shows "no flows" | `receiver.rs`, `status_of` |
| a transmitter runs at another rate | result `0x0301` or the multicast equivalent | the receive channel shows a format mismatch, not a generic failure | `receiver.rs` |
| a flow stops delivering | no packet for 2 s, flow at least 6 s old | flow dropped, its channels re-resolved | `receiver.rs`, `Flow::lost` |
| a subscription cannot be resolved | no mDNS answer | status unresolved, retried every 9 s | `receiver.rs` |
| the media clock is unusable | site clock reports unusable | nothing sent; receive flows still alive but not played | `engine.rs` |
| a received packet is too old or too far ahead | timestamp outside `[now − latency − 2 ms, now + 250 ms]` | dropped and counted | `engine.rs` |
| a socket floods the device | more than a limited number of datagrams read per wake, unicast answers rate-limited, per-sender mDNS list bounded | the flood cannot starve other flows or other devices' entries | `engine.rs`, `mdns/responder.rs`, `aes67/mod.rs` |
| a PTP grandmaster changes under a running AES67 stream | grandmaster identity differs from the announced one | SDP version incremented, re-announced with the new identity | `media/idn-audio/src/aes67/send.rs`, `follow_clock` |

## 7. Open questions

- **The single biggest unknown: the routing-and-control protocol.** Its message layout is
  described here from a clean-room specification, but there is no public normative
  document. Several details are explicitly *not* specified even in the sources: the contents
  of the `0x1102` "properties" reply (a 94-byte zero body), the meaning of most bits of the
  `0x1000` capability word beyond the value written (`0x0030`), and the newer channel and
  flow page families (`0x24xx`, `0x26xx`, `0x34xx`, `0x36xx`), which this device refuses so
  that controllers fall back to the legacy forms
  (`source: core/idn-aoip-device/src/arc/mod.rs`).
- Whether the routing-and-control protocol is little-endian in any variant. Everything here
  is big-endian, but the claim rests on one implementation's reading of one
  specification.
- Whether the media packet's 9-byte header is the native framing of the equipment in
  question or this library's rendition of it. The format is self-consistent and
  interoperates with the library's own receiver, but no capture of a third-party sender is
  cited in the sources.
- The meaning of the `dbcp` TXT value `0x1004` and the `channels` value `0x6000004d`; both
  are copied constants in the sources.
- Whether AES67 interoperability extends to a stream whose `rtpmap` uses a payload type
  other than 97 or 98, or to 32-bit float encodings; only `L24` and `L16` are read and only
  98 is written.
- The exact `fpp` semantics for a transmitter whose TXT advertises a pair: this device
  writes `32,2` and reads the first number, but the meaning of the second number is not
  established.
- Which subscription write path works with which device family: the modern page form is
  implemented but every write command in the sources is gated as unverified
  (`source: core/idn-aoip-device/src/writes.rs`, `CHECKED` is empty).
- Whether a device may legitimately use a port block other than the default in the field,
  and whether controllers discover it only through SRV records.

## 8. Verification plan

A capture-and-interoperate plan, in the order that isolates failures best:

1. **Announcement.** Start the endpoint on a quiet segment with a packet capture on port
   5353. Verify: one PTR+SRV+TXT datagram per service, all under 1400 bytes; the host's A
   record present; every announcement repeated about 1 s later; TTLs 4500 for the
   routing-and-control service and 120 for the others; the cache-flush bit set on SRV, TXT
   and A; a goodbye with TTL 0 for every record on a clean shutdown and nothing answered
   afterwards.
2. **TXT contents.** Diff the captured TXT strings against the tables of §3.1 key by key,
   including `pcm=3 e`, `fpp=32,2`, `nchan=` and the `default` token on the factory
   channel's service only.
3. **Discovery round trip.** From a second machine, resolve one channel by name, read its
   TXT, and confirm the flow-control address and port match the SRV record and that the
   channel number, width and latency agree with what the device reports over
   routing-and-control.
4. **Unicast flow.** Send a set-up request for one channel; check the reply is a 6-byte
   handle with result `0x0001`; capture the media stream and verify the 9-byte header
   (`0x02`, big-endian seconds and sample), the 0.5 ms timestamp lead, the sample alignment
   across packets (first sample of each packet = previous + frames per packet), and that
   stopping the keepalives stops the flow after 4 s.
5. **Multicast flow.** Create a flow over routing-and-control; check the reply body
   (`00 01 00 00` + number), the appearance of the `_netaudio-bund` service with `a.0` and
   `p.0`, the reservation A record at `<d>.<c>.<b>.<a>.in-addr.local`, and that a second
   device asked for the same group moves to another one.
6. **Settings family.** Request board, product, network, clock, sample rate and encoding;
   verify the 32-byte header (`FF FF`, length, sequence, process id, device id,
   `Audinate`, type word) and the content sizes; subscribe to the notification group and
   verify a heartbeat every second with the expected part tags and level-byte arithmetic
   (full scale → 0, 0.1 → 40, silence → 255).
7. **AES67 interoperation.** With an AES67 sender on the segment, verify the SAP
   announcement (version/withdrawal bits, hash, `application/sdp`), parse its SDP, join the
   stream, and confirm the received block timestamps track the announced `ts-refclk` within
   one block. In the other direction, capture this endpoint's SAP, parse its own SDP back,
   and confirm that a third-party receiver accepts it.

## 9. Sources

- `core/idn-aoip-device/src/lib.rs` — module map, clean-room provenance, big-endian helpers.
- `core/idn-aoip-device/src/device.rs` — identity, format, channels, names, status codes,
  latency defaults.
- `core/idn-aoip-device/src/mdns/mod.rs`, `records.rs`, `responder.rs`, `lookup.rs` — service
  records and TXT contents, packing, answering, announcing, goodbyes, legacy replies, group
  reservation.
- `core/idn-aoip-device/src/arc/mod.rs`, `pages.rs`, `renames.rs`, `subscriptions.rs` —
  routing-and-control header, opcodes, results, page layouts, renames, subscribe and
  unsubscribe.
- `core/idn-aoip-device/src/flowctl.rs` — flow-control protocol, set-up layout, handle,
  transmitter flow table, limits.
- `core/idn-aoip-device/src/flows.rs` — transmit and receive flow pages, multicast create
  and delete, group picking, reserved groups and ports.
- `core/idn-aoip-device/src/audio.rs` — media packet header, sample layout, timestamp split
  and join, alignment.
- `core/idn-aoip-device/src/engine.rs` — sending and receiving media, keepalives, expiry.
- `core/idn-aoip-device/src/receiver.rs` — discovery-to-flow planning, TXT parsing, timers,
  status.
- `core/idn-aoip-device/src/server.rs` — ports served, heartbeat, notifications,
  registration.
- `core/idn-aoip-device/src/settings.rs` — settings family header, type words, content
  layouts, heartbeat parts.
- `core/idn-aoip-device/src/inventory.rs` — reading another device, protocol mapping.
- `core/idn-aoip-device/src/control.rs`, `writes.rs` — writing subscriptions and settings,
  the verification gate.
- `core/idn-aoip-device/src/devices/mod.rs`, `browse.rs` — browsing and periodic reading.
- `media/idn-aoip/src/main.rs`, `groups.rs`, `clock.rs` — the endpoint as a whole, group
  claiming, media time.
- `media/idn-audio/src/aes67/mod.rs`, `send.rs`, `receive.rs` — SAP, SDP, RTP, packetisation,
  reception.
