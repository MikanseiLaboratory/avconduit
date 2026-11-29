# Source Announcement and Discovery

Document status: extracted from source, not from a packet capture. Every value below was read
out of the named Rust file. Anything I could not confirm from the source is listed in
section 7 instead of being guessed.

## 1. Purpose and scope

This document describes how a device makes a video/audio source visible on a LAN with no
configuration, and how a receiver (or a controller) turns a human-readable source name into a
`host:port` it can open a control connection to.

Three mechanisms exist and can be used independently or together:

1. **Multicast DNS / DNS-SD.** Sources are published as instances of the service type
   `_ndi._tcp.local` on the mDNS group `224.0.0.251:5353`. A receiver browses, resolves the
   instance to an address and a port, and connects.
   `source: core/idn-open-protocol/src/discovery/mod.rs`
   `source: core/idn-open-protocol/src/discovery/responder.rs`
   `source: core/idn-open-protocol/src/discovery/mdns.rs`
2. **A central discovery server** on TCP 5959 (the "Discovery Server"). Sources register by
   keeping a TCP connection open; finders hold a second kind of TCP connection and are pushed
   a source list plus incremental changes.
   `source: core/idn-open-protocol/src/discovery/ds.rs`
   `source: core/idn-open-protocol/src/discovery/ds_server.rs`
3. **A per-host listing service** on TCP 5960 that hands out one XML document naming every
   source that host publishes. It is the fallback for tools that are given a bare IP address
   and no browse capability.
   `source: core/idn-open-protocol/src/discovery/mod.rs`
   `source: core/idn-open-protocol/src/discovery/responder.rs`

Out of scope here: the control connection itself (see `control.md`), the media transports (see
`transport.md`), and the security/trust handshake that shares the discovery server's TCP port.

The discovery server is **not** HTTP and **not** WebSocket. It is a plain TCP byte stream of
XML documents, each terminated by a single `0x00` byte, with an optional keyless obfuscation
layer for the monitoring sub-protocol. There is no request line, no header block, no framing
chunking, and no upgrade handshake of any HTTP kind.
`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

## 2. Roles and topology

### 2.1 Roles

| Role | Speaks | Listens on | Purpose |
|---|---|---|---|
| Source (announcer) | mDNS responder, optionally a discovery-server registration, optionally the listing service | UDP 5353 (joined group), TCP 5960 (listing, optional), its own media/control TCP port | Publishes instances of `_ndi._tcp.local` |
| Browser / finder | mDNS querier, or a discovery-server finder connection | ephemeral UDP port, plus a shared UDP 5353 socket when it can get one | Builds a live list of sources |
| Discovery server | TCP 5959 by default | TCP 5959 | Central registry: source registrations, finder subscriptions, device monitoring |
| Site announcer | mDNS responder | UDP 5353 | Publishes `_idn-site._tcp.local` so a new node can find its site's discovery server |

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`
`source: core/idn-open-protocol/src/discovery/browser.rs`
`source: core/idn-open-protocol/src/discovery/site.rs`

### 2.2 Port and address map

| Constant | Value | Meaning |
|---|---|---|
| mDNS group | `224.0.0.251` | IPv4 multicast group |
| mDNS port | `5353` (UDP) | both queries and unsolicited announcements |
| Source service type | `_ndi._tcp.local` | one PTR per published source |
| Service-type enumeration name | `_services._dns-sd._udp.local` | RFC 6763 section 9 enumeration |
| Site service type | `_idn-site._tcp.local` | published by a site's discovery server host |
| Listing port | `5960` (TCP) | per-host source listing document |
| Discovery server port | `5959` (TCP) | default when the server address omits a port |
| Per-source control port | carried in the SRV record | the TCP port a receiver connects to |

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/browser.rs`
`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/site.rs`

A host may not be able to bind TCP 5960 (another program already holds it). That is not fatal:
the sources are still findable by mDNS and by a discovery server, only the listing port is
unavailable.
`source: core/idn-open-protocol/src/discovery/responder.rs`

### 2.3 Names

A source's full name is the string `HOST (source name)`, for example `CAM-1 (Main)`. This is the
string a user types into a receiver. The same string is:

* the first (and only) label of the DNS-SD instance name, so the wire instance is
  `<full name>._ndi._tcp.local`;
* the text of the `<name>` element in a discovery-server registration;
* the `name=` attribute of `ndi_identify` on the control connection (see `control.md`).

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`

The instance name is always encoded as **one** label even when it contains dots, brackets or
spaces, so `a.b._ndi._tcp.local` and an instance literally named `a.b` are distinguishable
only by parsing labels, not by splitting a joined string. The code keeps the label vector
around for this reason and keys its cache by the lowercase join.
`source: core/idn-open-protocol/src/discovery/mdns.rs`
`source: core/idn-open-protocol/src/discovery/dns.rs`

The target of the SRV record is `<hostname>.local`, where the hostname is the system host name
(`/proc/sys/kernel/hostname`, else `HOSTNAME`, else `COMPUTERNAME`, else `IDN`).
`source: core/idn-open-protocol/src/discovery/responder.rs`
`source: core/idn-open-protocol/src/discovery/mdns.rs`

## 3. Wire format

### 3.1 DNS message header (mDNS)

All integers are **big-endian** (network byte order), as RFC 1035 requires. This is the one
place in the whole stack where byte order is not little-endian.

| Offset | Size | Type | Field | Value used here |
|---|---|---|---|---|
| 0 | 2 | u16 BE | ID | `0` for multicast queries and announcements; echoed in one-shot unicast replies |
| 2 | 2 | u16 BE | flags | `0x0000` in a query; `0x8400` in an announcement/reply (QR + AA) |
| 4 | 2 | u16 BE | QDCOUNT | number of questions |
| 6 | 2 | u16 BE | ANCOUNT | number of answer records |
| 8 | 2 | u16 BE | NSCOUNT | `0` (never used) |
| 10 | 2 | u16 BE | ARCOUNT | number of additional records |

`source: core/idn-open-protocol/src/discovery/dns.rs`

### 3.2 Resource record layout

| Offset (relative) | Size | Type | Field |
|---|---|---|---|
| 0 | var | name | label sequence, each label prefixed by its length byte, terminated by `0x00`; compression pointers `0xC0xx` are accepted on read |
| var | 2 | u16 BE | type |
| var | 2 | u16 BE | class: `1` (IN), optionally ORed with `0x8000` |
| var | 4 | u32 BE | TTL in seconds; `0` means "withdraw this record" |
| var | 2 | u16 BE | RDLENGTH |
| var | RDLENGTH | bytes | RDATA |

The top bit of the class field has two meanings: in a question it requests a unicast reply
(the "QU" bit), in an answer it is the cache-flush bit meaning "drop other records of this
name and type".
`source: core/idn-open-protocol/src/discovery/dns.rs`

Recognised record types: `A = 1`, `PTR = 12`, `TXT = 16`, `AAAA = 28`, `SRV = 33`, `ANY = 255`.
`AAAA` is parsed but never published and never used for source resolution.
`source: core/idn-open-protocol/src/discovery/dns.rs`

RDATA shapes:

| Type | RDATA |
|---|---|
| A | 4 address bytes |
| AAAA | 16 address bytes |
| PTR | one domain name |
| SRV | `priority` u16 BE, `weight` u16 BE, `port` u16 BE, then the target name |
| TXT | a sequence of length-prefixed character strings; each length byte is 1..=255; no separators |

An empty TXT record is encoded as a single `0x00` length byte.
`source: core/idn-open-protocol/src/discovery/dns.rs`

### 3.3 The four records a source publishes

For each published source the announcer emits this set. `ttl_scale` is `1` for an announcement
and `0` for a withdrawal.

| Record | Name | Class | TTL | RDATA |
|---|---|---|---|---|
| PTR | `_ndi._tcp.local` | IN | `4500 * ttl_scale` | instance name `<full name>._ndi._tcp.local` |
| SRV | instance name | IN \| `0x8000` | `120 * ttl_scale` | priority 0, weight 0, port = the source's control TCP port, target `<host>.local` |
| TXT | instance name | IN \| `0x8000` | `4500 * ttl_scale` | see 3.4 |
| A | `<host>.local` | IN (no cache-flush bit) | `120` fixed | the address of the interface the packet is sent on |

Notes that matter for interop:

* The A record is deliberately published **without** the cache-flush bit and is never
  withdrawn by a goodbye (`ttl_scale == 0` suppresses it entirely). The reason given in the
  source is that the system's own mDNS responder usually also owns that name and a
  cache-flush would evict the host's other addresses.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* On a multi-homed host the announcer sends the whole record set once per interface, each
  copy carrying that interface's address, with the multicast interface option set per send.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* A response is capped at `1400` bytes so it fits a 1500-byte Ethernet MTU without
  fragmentation. When the sources do not fit, the records are split into several packets; a
  single source's PTR, SRV and TXT always travel in the same packet, and the host's A record
  is repeated in every packet of the burst.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* The instance label is truncated to 63 bytes at a UTF-8 character boundary, never mid
  character, because a DNS label cannot exceed 63 bytes.
  `source: core/idn-open-protocol/src/discovery/dns.rs`

### 3.4 TXT record keys

The TXT record is a list of independent `key=value` or bare-key strings. Key matching is exact
and case-sensitive; unknown keys are ignored.

| String | Meaning | Default when absent |
|---|---|---|
| `groups=<g1,g2,...>` | the source's group membership, comma separated, spaces are part of a name and are trimmed by the comparison, not by the publisher | the single group `public` |
| `groups=` (empty value) | the source belongs to no group at all | none |
| `discovery=<port>` | the port of the host's source-listing service, normally `5960` | no listing service |
| `routing` (bare key, no `=`) | the source is a routing source: it forwards receivers to another source instead of carrying media | not a routing source |
| `x_idn_ext=<tokens>` | space-separated feature tokens, each `name/version`, see 3.5 | empty: a plain device |

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`

Group names are compared with leading and trailing whitespace removed and ASCII case folded.
A source matches a receiver when the two lists share at least one name. An empty source list
matches nothing; it does not fall back to `public`.
`source: core/idn-open-protocol/src/discovery/mod.rs`

### 3.5 The feature-token hint

`x_idn_ext` is a space-separated list of `name/version` tokens, for example
`resume/1 stats/1 audio-f32/1 color/1 channels/1`. The same string-with-prefix convention is
used in two places, which is why one helper produces it:

* as a TXT string: literally `x_idn_ext=resume/1 stats/1 ...`;
* as the text content of the discovery server's `<metadata>` element.

A receiver parses the hint by requiring the exact prefix `x_idn_ext=` and then splitting on
whitespace; anything else yields no tokens. Tokens without a `/` and tokens whose version is
not a number are ignored. The implementation announces `resume/1`, `stats/1`, `audio-f32/1`,
`color/1`, `channels/1` and `machine/1`, and appends `secure/1` (passphrase) and/or `secure/2`
(site trust) when those are configured.
`source: core/idn-open-protocol/src/ext.rs`

Two extra token shapes carry a value after the slash rather than a version number:
`idnfp/<hex>` (a machine key) and `idnca/<hex>` (a site key). A client that treats every token
as `name/integer` will silently discard them.
`source: core/idn-open-protocol/src/discovery/mod.rs`

### 3.6 Query format

A querier sends one packet per 16 questions. Each question is a name, a type, and a class of
`1` plus the QU bit when a unicast answer is wanted. The PTR question for
`_ndi._tcp.local` is always asked first; SRV, TXT and A questions follow as the cache learns
what is missing.
`source: core/idn-open-protocol/src/discovery/mdns.rs`
`source: core/idn-open-protocol/src/discovery/dns.rs`

### 3.7 The listing document (TCP 5960)

A client connects to the host on TCP 5960 and reads until it sees a `0x00` byte. The document
before the NUL is XML, with no whitespace and no XML declaration:

`<ndi><services><service name="<full name>" port="<port>"><groups><group>g</group>...</groups></service>...</services></ndi>`

* `name` and each group value are attribute-escaped (`&amp;`, `&lt;`, `&gt;`, `&quot;`).
* The `port` attribute is the source's control TCP port, as a decimal string.
* The client must tolerate any amount of leading garbage that merely starts with the letters
  `service`; the parser only accepts `<service` when the next character is whitespace, `>` or
  `/`, so `<services>` is skipped rather than mistaken for a source.
* The server keeps the connection open after writing (it does not close), so a client must
  stop at the NUL rather than waiting for EOF. It caps itself at 64 simultaneously open
  listing connections and closes the oldest.
* The client must bound what it reads; this implementation refuses a listing larger than
  1 MiB.

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`

### 3.8 Discovery server message framing

Every message on TCP 5959 is one XML document followed by a single `0x00` byte. There is no
length prefix and no other delimiter. A message longer than 4 MiB is a protocol error.
`source: core/idn-open-protocol/src/discovery/ds.rs`

A reader that hits its socket timeout in the middle of a message must **keep the partial
bytes** and continue on the next read; the implementation does exactly this, because dropping
the partial message made the next message start mid-document.
`source: core/idn-open-protocol/src/discovery/ds.rs`

The first message on a connection identifies the connection's role, and it must arrive within
10 seconds and be at most 64 KiB.
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 3.9 Discovery server role selection

The server parses the first message as an XML *fragment* (a sequence of sibling elements) and
dispatches on the element names, in this order:

| First message (element names) | Role |
|---|---|
| `<query/>` alone | finder (source list subscriber) |
| `<source>` alone | source registration |
| `<query/>` `<receiver/>` `<advertiser/>` or `<query/>` `<source/>` `<advertiser/>` | device advertisement (monitoring) |
| `<query/>` `<receiver/>` `<listener/>` or `<query/>` `<source/>` `<listener/>` | device monitor (subscriber) |
| anything whose first non-space bytes are `<idn_trust` | handed to the trust authority or relayed; the connection is not a discovery connection any more |

Any other combination is accepted and ignored (the connection is closed after the first
message).
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 3.10 Source registration (discovery server)

The source sends exactly one message and then keeps the TCP connection open. Closing the
connection withdraws the registration.

`<source><name>FULL NAME</name><metadata>HINT</metadata><address>0.0.0.0</address><port>N</port><groups><group>public</group></groups></source>`

* `<name>` is the full source name.
* `<metadata>` is empty, or the hint text `x_idn_ext=...`. It must be **text**, not a child
  element, because the reference server discards child elements there.
* `<address>` is sent as `0.0.0.0`; the server **overwrites** it with the client's source IP
  address as seen by the server.
* `<port>` is the source's control TCP port.
* `<groups>` holds one `<group>` per group name.

`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

Address rewrite rule: if a source registered from the server's own machine (its address is a
loopback address) and a particular finder is on another machine, that finder is shown the
server's own address on the finder's side of the connection instead of `127.0.0.1`.
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 3.11 Finder messages (discovery server)

The finder sends `<query/>` and the server answers with one message containing the whole
current list:

`<sources><source>...</source><source>...</source></sources>`

using the same `<source>` shape as in 3.10. After that, the server pushes:

* `<add_source><source>...</source></add_source>` when a registration appears;
* `<remove_source><source>...</source></remove_source>` when a registration's connection
  closes.

A further `<query/>` on the same connection re-sends the full list, rate-limited to at most
once per second per connection. The comparison is against the exact byte string `<query/>`,
so a finder that pads or reorders the element gets no answer.
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 3.12 Obfuscated device protocol (discovery server)

The third protocol on the same port carries advertisements and monitor subscriptions. Its
messages are the same NUL-terminated XML, passed through a keyless obfuscation:

1. XOR every byte of the UTF-8 XML with a fixed 125-byte key, wrapping the key index
   (`byte[i] ^= K[i mod 125]`);
2. base64-encode the result (standard alphabet, `=` padding);
3. terminate with `0x00`.

Decoding is base64, then the same XOR, then UTF-8.

The key is the first 125 bytes of a 128-byte constant table; the last three bytes are zero and
are never reached because the index wraps at 125. This is obfuscation, not encryption: the key
is in the public source, and the same table doubles as the frame-body XOR table described in
`control.md`.
`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/scramble.rs`

Hello and reply:

| Side | Message |
|---|---|
| client, device advertisement | `<query/><receiver/><advertiser/>` or `<query/><source/><advertiser/>` |
| client, monitor | `<query/><receiver/><listener/>` or `<query/><source/><listener/>` |
| server, advertisement accepted | obfuscated `<compatible/>` |
| server, monitor accepted | obfuscated `<compatible/><listener_id>XXXX...</listener_id>` |

The listener identifier is exactly **63** characters drawn from `A-Z a-z 0-9`; the reference
client closes the connection on any other length.
`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

A client must treat a reply without a `<compatible/>` element as a refusal.
`source: core/idn-open-protocol/src/discovery/ds.rs`

### 3.13 Device advertisement shapes

Receiver:

`<receiver><receiver_id>UUID</receiver_id><name>NAME</name><type>video</type><input_id>UUID</input_id><input_name>IDN</input_name><metadata/><address>0.0.0.0</address><port>0</port><capabilities><control_capabilities><command name="connect"><arg type="string" name="source-name"/></command></control_capabilities><monitor_capabilities><property name="..." type="..." autosub="false"/>...</monitor_capabilities></capabilities></receiver>`

Source:

`<source><source_id>UUID</source_id><name>FULL NAME</name><metadata/><address>0.0.0.0</address><port>N</port><capabilities><monitor_capabilities>...</monitor_capabilities></capabilities><groups><group>g</group>...</groups></source>`

The groups element is repeated in the advertisement because finders otherwise list the same
source twice. Ids are random version-4 UUIDs in canonical 8-4-4-4-12 hex form.
`source: core/idn-open-protocol/src/discovery/ds.rs`

Declared monitor properties (name/type pairs) for a receiver:
`sdk-version/string`, `source-name/string`, `source-url/string`, `connection-state/string`,
`audio-present/bool`, `audio-codec/string`, `audio-channels/int`, `audio-sample-rate/int`,
`audio-receive-mode/string`, `video-present/bool`, `video-codec/string`,
`video-resolution/string`, `video-frame-rate/string`, `video-frame-type/string`,
`video-color-primaries/string`, `video-transfer-function/string`,
`video-matrix-coefficients/string`, `video-has-alpha/bool`, `video-receive-mode/string`.

For a source: the same list plus `connected-receivers/int`, `tally-on-program/bool` and
`tally-on-preview/bool`, minus the receive-mode properties.

The implementation adds `x-idn-*` properties: for sources `x-idn-fps`,
`x-idn-receivers-encrypted`, `x-idn-machine-receivers`, `x-idn-gpu-receivers`,
`x-idn-shq-encodes`, `x-idn-codec-encoders`, `x-idn-frames-skipped`, `x-idn-extensions`; for
receivers `x-idn-fps`, `x-idn-frames-received`, `x-idn-frames-dropped`, `x-idn-frames-lost`,
`x-idn-decode-errors`, `x-idn-rtt-ms`, `x-idn-encrypted`, `x-idn-media-fallback`,
`x-idn-authenticated`, `x-idn-key-changed`, `x-idn-sync`, `x-idn-sync-delay-ms`,
`x-idn-sync-late`, `x-idn-transport`, `x-idn-extensions`.
`source: core/idn-open-protocol/src/discovery/ds.rs`

Six counters are special: `video-frames-sent`, `video-bytes-sent`, `audio-frames-sent`,
`audio-bytes-sent`, `metadata-frames-sent`, `metadata-bytes-sent` are reported only when a
subscriber asked for them by name, and then at most once every 5 seconds. All other properties
are pushed as soon as their value changes.
`source: core/idn-open-protocol/src/discovery/ds.rs`

### 3.14 Monitor traffic

* A monitor sends `<query_sources/>` or `<query_receivers/>`; the server answers with
  `<sources>` / `<receivers>` containing every advertisement of that subject, immediately
  followed by `<monitor_events><events_type>source</events_type></monitor_events>` (an empty
  events marker). This is rate-limited to once per second per connection.
* To subscribe, a monitor sends
  `<monitor_request receiver_id="..." unsubscribe="false"><listener_id/><monitor_capabilities><property name="..."/></monitor_capabilities></monitor_request>`
  (or `source_id`). The server replaces `<listener_id>` with that connection's own id before
  forwarding, so a monitor cannot subscribe another connection.
* Advertisers answer with
  `<monitor_events><events_type>receiver</events_type><listener id="LID"><receiver id="RID"><property name="n" value="v"/>...</receiver></listener></monitor_events>`.
* A control command is forwarded verbatim:
  `<control_receiver><receiver_id>RID</receiver_id><command name="connect"><arg name="source-name" type="string">FULL NAME</arg></command></control_receiver>`.
* When a monitor disconnects, its advertisers are told
  `<remove_listener>LID</remove_listener>`.
* When an advertiser disconnects, monitors of that subject are told with
  `<remove_sources>` / `<remove_receivers>` wrapping the advertisements that went away.

`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 3.15 The site announcement

`_idn-site._tcp.local` has the same four-record shape, with SRV port equal to the site's
discovery-server port and a TXT record of exactly two strings: `v=1` and `ca=<fingerprint>`.
A node that finds it uses `<address>:<port>` as its discovery-server setting and pins `ca`.
`source: core/idn-open-protocol/src/discovery/site.rs`

## 4. Behaviour and state machine

### 4.1 Announcer

States: `starting` -> `announcing` -> `answering` -> `withdrawing`.

* On start the socket is bound to `0.0.0.0:5353` with address reuse (and port reuse on Unix),
  joined to `224.0.0.251` on each selected interface, with multicast TTL 255 and a 1 MiB
  receive buffer.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* The whole record set is multicast twice, one second apart. A source added later is
  announced immediately and again after one second, but only if it is still published at that
  moment (a source removed within that second is not resurrected by its own late packet).
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* The interface list is re-scanned every 5 seconds; a newly appeared interface is joined and
  gets its own pair of announcements one second apart.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* A query is answered only if at least one of its questions is for the service type, an
  instance of it, or this host's own `<host>.local` name. Everything else is dropped before
  any record is built, so a busy network of other mDNS services costs nothing.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* Answers are multicast at most once per second per record per interface. A record the
  querier already listed as a known answer with at least half its TTL remaining is not sent.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* A unicast answer is only produced for a querier that is on-link (loopback, or inside one of
  this host's subnets, checked at most once per second per address) and only for a query that
  arrived from a port other than 5353 or that set the QU bit. Such a querier gets at most four
  answers per second; beyond that the query is ignored.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* A one-shot unicast reply echoes the query's ID and questions, clamps every TTL to at most 10
  seconds, and clears the cache-flush bit.
  `source: core/idn-open-protocol/src/discovery/responder.rs`
* Withdrawal is the same record set with `ttl_scale = 0`, i.e. TTL 0 on the PTR, SRV and TXT
  records only. It is sent when a source is removed, when the responder is dropped, and on
  SIGINT/SIGTERM when the process installed the shutdown hook.
  `source: core/idn-open-protocol/src/discovery/responder.rs`

### 4.2 Browser

States: `browsing` -> `resolving` -> `expiring`.

* A single shared socket is opened on `0.0.0.0:5353` (best effort: it may fail if another
  program holds it) plus one ephemeral-port socket per interface. Queries are sent from the
  ephemeral sockets, and from the shared socket by explicitly selecting each interface, whose
  socket is what actually makes a host without a multicast route still able to query.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* Query pacing: a one-shot `browse` starts at 250 ms and doubles to a 1 s ceiling. A
  long-running `Browser` starts at 1 s and doubles to 5 s, and resets to the start-up pace
  when a new interface appears.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
  `source: core/idn-open-protocol/src/discovery/browser.rs`
* Each response is applied to a cache: PTR creates the instance, SRV supplies the port and
  target, TXT supplies groups/routing/listing/hint, A supplies the target's addresses. A
  source is only reported once its SRV is known.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* Address choice: among the addresses known for the SRV target, prefer the newest one that
  falls inside the subnet of the interface being searched (or the machine's default
  interface), else the newest of all.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* A PTR record with TTL 0 is a goodbye: the instance is removed at once, and any record for
  that instance is ignored for a further second so that an answer that crossed the goodbye on
  the other socket cannot revive it.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* Anything not heard for 20 seconds is forgotten even without a goodbye. This is what removes
  a source that lost power.
  `source: core/idn-open-protocol/src/discovery/browser.rs`
* The cache is bounded at 1024 instances, 1024 host names and 8 addresses per host; a flood
  of forged records cannot grow it, and known entries keep being refreshed while new ones are
  refused.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* Each socket is drained for at most 256 datagrams per pass so a multicast storm (a switching
  loop) cannot starve the query timer, the expiry check and the stop flag.
  `source: core/idn-open-protocol/src/discovery/mdns.rs`
* Change events are de-duplicated per source name: added-then-removed collapses to nothing,
  removed-then-added collapses to changed, and repeated changes while the application is not
  reading collapse to one event carrying the latest values. The queue is capped at 4096.
  `source: core/idn-open-protocol/src/discovery/browser.rs`
* A one-off name lookup additionally waits up to 500 ms for an address that lands on the
  searched subnet before settling for any address.
  `source: core/idn-open-protocol/src/discovery/browser.rs`

### 4.3 Discovery server client (finder)

States: `disconnected` -> `subscribed`.

* Resolve `host[:port]`, defaulting the port to 5959. An address given bare IPv6 form is
  bracketed; a bare `::1` becomes `[::1]:5959`. If the given value was a name and not a
  literal address, the name is remembered and re-resolved on every reconnect, so a server
  whose DHCP address changed is found again.
  `source: core/idn-open-protocol/src/discovery/ds.rs`
* Connect with a 1 s timeout, request TCP keepalive (idle 5 s, 1 s interval), set a 5 s write
  timeout, send `<query/>`, then poll reads with a 300 ms timeout.
  `source: core/idn-open-protocol/src/discovery/ds.rs`
  `source: core/idn-open-protocol/src/discovery/browser.rs`
* On a clean end of stream, reconnect. Between attempts the client sleeps 2 seconds (1 second
  in the browser's retry loop) and checks its stop flag every 50 ms so that dropping the
  browser does not hang.
  `source: core/idn-open-protocol/src/discovery/ds.rs`
  `source: core/idn-open-protocol/src/discovery/browser.rs`
* A `remove_source` only removes that registration: if the same name was registered again
  earlier with a different address or port, the newer entry stays.
  `source: core/idn-open-protocol/src/discovery/browser.rs`

### 4.4 Discovery server client (source registration)

`SourceRegistration::start` never fails. It loops: connect (1 s timeout), enable keepalive,
write the registration, then read until EOF with 250 ms polling. EOF or any error means the
server went away; it sleeps 2 seconds and registers again. The server sends nothing back on a
registration, so any bytes received are ignored.
`source: core/idn-open-protocol/src/discovery/ds.rs`

### 4.5 Discovery server (server side)

* One thread per connection, non-blocking accept loop with a 20 ms sleep when idle.
* Per-connection TCP keepalive (idle 10 s, 1 s interval, 3 probes) so a peer that vanished is
  removed instead of listed forever.
* At most 1024 connections in total and 128 from one address; beyond that the connection is
  accepted and immediately dropped.
  `source: core/idn-open-protocol/src/discovery/ds_server.rs`
* Each connection has its own writer thread and an outbound queue of at most 4 MiB; a client
  that falls further behind is disconnected rather than stalling the server. Writes time out
  after 10 seconds.
  `source: core/idn-open-protocol/src/discovery/ds_server.rs`
* Per connection: at most 64 advertisements, each at most 16 KiB; at most 8192 advertisements
  server-wide. The first advertisement of a given id wins; later ones for the same id are
  ignored and not pushed to monitors.
  `source: core/idn-open-protocol/src/discovery/ds_server.rs`

### 4.6 Resolving a name: the complete client algorithm

1. If the caller was given `host:port` or a literal address, skip to step 6.
2. Send a PTR question for `_ndi._tcp.local` to `224.0.0.251:5353` from every interface
   (see 5.3 for the interface rules). Repeat with backoff until the instance of interest
   appears or the deadline passes.
3. When the instance `<full name>._ndi._tcp.local` is seen, ask for its SRV and TXT records.
   The SRV gives the control port and the target host name.
4. Ask for the A record of the target host name.
5. Choose the address: the newest one inside the searched subnet if any, otherwise the newest
   overall.
6. Connect TCP to `address:port` and start the control handshake (`control.md`).
7. If no mDNS answer arrives and the deployment uses one, ask a discovery server for the list:
   connect to `server:5959`, send `<query/>`, read one `<sources>` message, and match `<name>`
   case-insensitively against the wanted name.

`source: core/idn-open-protocol/src/discovery/mdns.rs`
`source: core/idn-open-protocol/src/discovery/browser.rs`
`source: core/idn-open-protocol/src/discovery/ds.rs`

## 5. Constants and literals

### 5.1 Names and ports

| Literal | Exact value |
|---|---|
| mDNS group | `224.0.0.251` |
| mDNS port | `5353` |
| Source service | `_ndi._tcp.local` |
| Site service | `_idn-site._tcp.local` |
| Service enumeration | `_services._dns-sd._udp.local` |
| Listing port | `5960` |
| Discovery server default port | `5959` |
| Discovery server maximum message | `4 << 20` = 4194304 bytes |
| Site discovery TXT | `v=1`, `ca=<fingerprint>` |

### 5.2 Record constants

| Item | Value |
|---|---|
| PTR TTL | `4500` |
| SRV TTL | `120` |
| TXT TTL | `4500` |
| A TTL | `120` (not scaled by `ttl_scale`) |
| cache-flush bit | `0x8000` in the class field |
| class IN | `1` |
| response flags | `0x8400` |
| maximum mDNS packet sent | `1400` bytes |
| one-shot reply TTL clamp | `10` seconds |
| goodbye grace window | `1` second |
| browser expiry | `20` seconds |
| cache limits | 1024 instances, 1024 hosts, 8 addresses per host |
| query batching | 16 questions per packet |
| one-shot query backoff | 250 ms doubling to 1 s |
| long-running browse backoff | 1 s doubling to 5 s |
| drain cap per socket per pass | 256 datagrams |
| interface re-scan | 5 s (responder and browser) |

`source: core/idn-open-protocol/src/discovery/mod.rs`
`source: core/idn-open-protocol/src/discovery/dns.rs`
`source: core/idn-open-protocol/src/discovery/mdns.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`
`source: core/idn-open-protocol/src/discovery/browser.rs`

### 5.3 Socket options

| Socket | Option | Value |
|---|---|---|
| mDNS (shared) | `SO_REUSEADDR`, `SO_REUSEPORT` (Unix) | on |
| mDNS | receive buffer | `1 << 20` = 1 MiB |
| mDNS | `IP_MULTICAST_TTL` | `255` |
| mDNS | `IP_MULTICAST_IF` | set explicitly per send, per interface |
| mDNS | blocking mode | non-blocking, polled with short sleeps |
| media (see `transport.md`) | receive buffer | 8 MiB |

`source: core/idn-open-protocol/src/discovery/mdns.rs`

### 5.4 Discovery server limits

| Limit | Value |
|---|---|
| connections total | 1024 |
| connections from one address | 128 |
| first message deadline | 10 s |
| first message maximum | 64 KiB |
| outbound queue per client | 4 MiB |
| write timeout | 10 s |
| advertisements per connection | 64 |
| advertisement size | 16 KiB |
| advertisements server-wide | 8192 |
| full list per connection | at most once per second |
| finder keepalive idle | 5 s |
| source-registration retry | 2 s |
| advertiser retry | 2 s |
| monitor subscribe cap per advertiser | 64 |
| `connect` commands kept per advertiser | 16 |
| counter properties period | 5 s |

`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

## 6. Failure modes and recovery

| Symptom | Cause | What the implementation does |
|---|---|---|
| No mDNS socket can be opened | another program holds 5353 and no ephemeral socket can be created | the browser refuses to start |
| Queries go nowhere on one interface | interface has no multicast route | queries are sent from a per-interface socket with the multicast interface set explicitly |
| Source disappears without a goodbye | power loss, cable pull | entry expires after 20 s |
| Stale answer arrives after a goodbye | two sockets, reordering | the instance is suppressed for 1 s after the goodbye |
| Forged record flood | any host can multicast | cache bounded at 1024/1024/8, new entries refused when full |
| Listing port taken | another program on the same host | listing service disabled with a log line; mDNS and discovery server still work |
| Listing peer never reads | slow or hostile client | 1 s write timeout, then the connection is dropped; at most 64 held open |
| Discovery server unreachable | server down or wrong address | retried every 2 s; the browser keeps its last list |
| Discovery server restarts | server process restart | finder reconnects and re-queries; source re-registers; advertisers keep the same id so their subscribers re-attach |
| Server address changes | DHCP | the server name is re-resolved on every reconnect |
| Client stops reading its subscription | slow laptop | that client is disconnected once 4 MiB is queued, others are unaffected |
| Peer vanishes without closing | sleep, power loss | TCP keepalive: finder 5 s idle, server side 10 s idle |
| Query flood | switching loop | per-record answers at most 1/s, unicast at most 4/s per address, socket drain capped at 256 datagrams per pass |

`source: core/idn-open-protocol/src/discovery/mdns.rs`
`source: core/idn-open-protocol/src/discovery/responder.rs`
`source: core/idn-open-protocol/src/discovery/browser.rs`
`source: core/idn-open-protocol/src/discovery/ds.rs`
`source: core/idn-open-protocol/src/discovery/ds_server.rs`

Recovery rule for a receiver: a source that is removed and re-added keeps the same identity
(the full name), so a receiver should treat reconnect-by-name as the normal path and treat an
address change as a changed source rather than a new one.

## 7. Open questions

These are the things I could not settle from the source alone. Each one is a place where a
wrong guess would break interop.

1. **TXT key names against other implementations.** The publisher writes `groups=`,
   `discovery=`, `routing` and `x_idn_ext=`. The parser accepts exactly those. Whether the
   reference ecosystem uses the same spelling for the listing port key (`discovery` looks like
   a local choice) is not verifiable from this repository; a capture of an announcement from a
   reference device would settle it.
2. **TTL values.** 4500 and 120 are asserted here. No capture is referenced, so the values a
   reference sender actually uses are unconfirmed. This matters only for cache behaviour, not
   for correctness of resolution.
3. **Listing document termination.** This implementation writes the document and then a single
   NUL and keeps the socket open. Whether a reference client stops at the NUL, at a byte count,
   or at EOF is unconfirmed; a client that waits for EOF would hang against this server.
4. **Whether the listing document may include XML that does not start with `<ndi>`.** The
   parser here tolerates anything and only looks for `<service ...>` elements, but that is
   leniency, not evidence.
5. **`<query/>` exactness.** The server compares the whole message against the seven bytes
   `<query/>`. A client that sends `<query />` or `<query/>\n` gets no answer. Real devices may
   be more tolerant, but a client must send the exact bytes.
6. **The obfuscation key length.** The table is declared as 128 bytes but the index wraps at
   125, so the last three bytes are dead. Whether the reference implementation uses 125 or
   something else is not confirmed; only 125 bytes of the key can ever be observed on the
   wire, which makes the two indistinguishable in practice.
7. **The listener-id length of 63.** The source asserts that a reference client closes the
   connection on any other length. Unverified here.
8. **IPv6.** `AAAA` is parsed but nothing publishes it and no browser joins an IPv6 mDNS
   group. A pure-IPv6 network therefore has no working discovery path. Whether that is a
   deliberate scope limit or an omission is not stated.
9. **Behaviour when two hosts publish the same full name.** The cache keys instances by the
   lowercased label join, so the second host's records overwrite the first's. No conflict
   resolution was found.
10. **The trust handshake sharing port 5959.** The server hands any first message beginning
    with `<idn_trust` to a trust authority or a relay. That protocol is documented elsewhere
    and is not described here; a finder must not send such a message.

## 8. Verification plan

### 8.1 mDNS announcement, on the wire

1. Put a sender and a capture host on the same unmanaged switch (no IGMP snooping to reason
   about), or capture on the sender itself.
2. Filter: `udp port 5353 and ip dst 224.0.0.251`.
3. Start the sender and capture for 10 seconds.
4. Expect: two response packets one second apart (`flags` = `0x8400`, ID 0), then silence until
   a query arrives.
5. Decode each packet and check, per source: one PTR with TTL 4500, one SRV with TTL 120 and
   class `0x8001`, one TXT with TTL 4500 and class `0x8001`, and at least one A with TTL 120
   and class `0x0001`. **This confirms or refutes sections 3.3 and 5.2.**
6. Check the TXT strings byte for byte; in particular print them with `xxd` rather than as
   text, to see whether the separator really is `=` and the group separator really is `,`.
   **This confirms or refutes section 3.4.**
7. Repeat with the sender given a source name containing a dot and a bracket, and confirm the
   instance is a single label (the length byte counts the whole name and no `\x2e` split
   occurs). **This confirms section 2.3.**
8. Add a second source and check that a packet never exceeds 1400 bytes and that each PTR's
   SRV and TXT travel with it. **This confirms the packetisation rule.**
9. Stop the sender and confirm three goodbye packets with TTL 0, and no A record with TTL 0.
   **This confirms the withdrawal rule.**

### 8.2 Resolution from a cold cache

1. On the receiver, start a capture of `udp port 5353`.
2. Ask for one source by full name.
3. Confirm the sequence: PTR question, then SRV and TXT questions for the instance, then an A
   question for the target, then a TCP SYN to the SRV port. **This confirms section 4.6.**
4. Confirm the QDCOUNT of each query and that the class is `0x0001` for multicast and
   `0x8001` when the QU bit is set.

### 8.3 Discovery server, unauthenticated

1. `tcpdump -i any -s0 -w ds.pcap 'tcp port 5959'` on the server host.
2. Register one source and attach one finder.
3. In Wireshark, "Follow TCP stream" on the registration connection. Expect one
   `<source>...</source>` document terminated by `00`, then no further bytes from the client
   until it disconnects; disconnecting must produce a `<remove_source>` push on the finder's
   connection. **This confirms sections 3.8, 3.10 and 3.11.**
4. On the finder's stream, confirm the first message is a full `<sources>` list immediately
   after `<query/>`, and that only `<add_source>` / `<remove_source>` follow. **This confirms
   the push model and refutes any polling model.**
5. Check the `discovery server`'s reply to a second `<query/>` within one second: there must be
   no answer (rate limit).

### 8.4 Device protocol

1. Attach a monitor to a receiver advertisement and capture the two streams.
2. Confirm every message after the hello is base64 text; run it through
   `base64 -d | python3 -c 'xor with the table'` and confirm the result is the expected XML.
   **This confirms section 3.12 and the key length.**
3. Confirm the `<listener_id>` length is 63 and its alphabet is alphanumeric.
4. Confirm the empty `<monitor_events><events_type>source</events_type></monitor_events>`
   marker that follows the initial list.

### 8.5 Interoperability, both directions

1. Point a reference receiver at a name published by this implementation and confirm it
   connects to the SRV port within one query interval.
2. Publish a source on a reference sender and confirm this browser resolves it and the
   address chosen is the one on the searched subnet when the sender is multi-homed.
3. Give a reference tool `IP:5960` of this host and confirm it lists every published source.

## 9. Sources

* `core/idn-open-protocol/src/discovery/mod.rs`
* `core/idn-open-protocol/src/discovery/dns.rs`
* `core/idn-open-protocol/src/discovery/mdns.rs`
* `core/idn-open-protocol/src/discovery/responder.rs`
* `core/idn-open-protocol/src/discovery/browser.rs`
* `core/idn-open-protocol/src/discovery/ds.rs`
* `core/idn-open-protocol/src/discovery/ds_server.rs`
* `core/idn-open-protocol/src/discovery/ifaces.rs`
* `core/idn-open-protocol/src/discovery/site.rs`
* `core/idn-open-protocol/src/discovery/monitor.rs`
* `core/idn-open-protocol/src/discovery/tests.rs`
* `core/idn-open-protocol/src/discovery/service.rs`
* `core/idn-open-protocol/src/ext.rs`
* `core/idn-open-protocol/src/control.rs`
* `core/idn-open-protocol/src/xml.rs`
* `core/idn-open-protocol/src/scramble.rs`
* `core/idn-common/src/net.rs`
* `core/idn-common/src/ports.rs`
