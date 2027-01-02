//! The names the protocol fixes: element names, their attribute names, the
//! multicast stream types and the discovery service type.
//!
//! Everything in this module is spelled exactly as the documents print it, so it
//! belongs to the wire definition and to no other layer: the modules that build or
//! read the documents name these constants instead of the protocol's words. The
//! chapters are `control.md` §3.7 for the XML vocabulary, `discovery.md` §2 and
//! §3.4 for the service type and the TXT keys, and `discovery.md` §3.8 to §3.11 for
//! the discovery server's documents.

// ---------------------------------------------------------------- control elements

/// Root element of the version advertisement both sides send immediately
/// (`control.md` §3.7, §5.4).
pub const VERSION: &str = "ndi_version";

/// Root element carrying one side's identity (`control.md` §3.7).
pub const IDENTIFY: &str = "ndi_identify";

/// Root element of the receiver's stream quality request (`control.md` §3.7).
pub const VIDEO_REQUEST: &str = "ndi_video";

/// Root element declaring which media kinds a receiver wants (`control.md` §3.7).
pub const ENABLED_STREAMS: &str = "ndi_enabled_streams";

/// Root element advertising what a source can do, one attribute per capability
/// (`control.md` §3.7).
pub const CAPABILITIES: &str = "ndi_capabilities";

/// Root element naming a remote-input endpoint (`kvm.md` §1.2).
///
/// The source writes it with [`KVM_SOURCE`]; the receiver answers with
/// [`KVM_RECEIVER`].
pub const KVM: &str = "ndi_kvm";

/// Root element of the receiver-to-source tally (`control.md` §3.7).
pub const TALLY: &str = "ndi_tally";

/// Root element of the source-to-receiver tally echo, carried as a kind-3 frame
/// (`control.md` §3.7).
pub const TALLY_ECHO: &str = "ndi_tally_echo";

/// Root element redirecting a receiver to another source's socket address
/// (`control.md` §3.7).
pub const ROUTING: &str = "ndi_routing";

/// Root element with which a source refuses a session (`control.md` §3.7).
pub const REFUSED: &str = "x_idn_refused";

/// Root element answered with a matching pong while the `stats/1` extension is
/// active (`control.md` §3.7).
pub const PING: &str = "x_idn_ping";

/// The prefix every control element name of this protocol starts with.
pub const CONTROL_PREFIX: &str = "ndi_";

/// The prefix every extension element name of this protocol starts with.
pub const EXTENSION_PREFIX: &str = "x_idn_";

// --------------------------------------------------------------- control attributes

/// Attribute holding the identity's name ([`IDENTIFY`], [`ROUTING`]).
pub const NAME: &str = "name";

/// Attribute holding the metadata message kind wanted from the peer ([`VERSION`],
/// [`ENABLED_STREAMS`]).
pub const TEXT: &str = "text";

/// Attribute holding the video message kind wanted, or the video flag
/// ([`VERSION`], [`ENABLED_STREAMS`]).
pub const VIDEO: &str = "video";

/// Attribute holding the audio message kind wanted, or the audio flag
/// ([`VERSION`], [`ENABLED_STREAMS`]).
pub const AUDIO: &str = "audio";

/// Attribute holding the feature level of the peer's SDK ([`VERSION`]).
pub const SDK: &str = "sdk";

/// Attribute naming the peer's platform ([`VERSION`]).
pub const PLATFORM: &str = "platform";

/// Attribute selecting the full-resolution or proxy stream ([`VIDEO_REQUEST`]).
pub const QUALITY: &str = "quality";

/// Attribute always written as `0` in a quality request ([`VIDEO_REQUEST`]).
pub const QUALITY_TIMESTAMP: &str = "quality_timestamp";

/// The `quality` value asking for the full-resolution stream ([`VIDEO_REQUEST`]).
pub const QUALITY_HIGH: &str = "high";

/// The `quality` value asking for the reduced stream ([`VIDEO_REQUEST`]).
pub const QUALITY_LOW: &str = "low";

/// Attribute asking for a keyframe ([`VIDEO_REQUEST`]).
pub const REQUEST_KEYFRAME: &str = "request_keyframe";

/// Attribute asking for the current picture format ([`ENABLED_STREAMS`]).
pub const SKIP_BLOCK: &str = "shq_skip_block";

/// Attribute announcing the short DC coefficient variant ([`ENABLED_STREAMS`]).
pub const SHORT_DC: &str = "shq_short_dc";

/// Receiver's video listener for the multi-TCP carrier ([`ENABLED_STREAMS`]).
pub const VIDEO_TCP_PORT: &str = "video_tcp_port_v1";

/// Receiver's audio listener for the multi-TCP carrier ([`ENABLED_STREAMS`]).
pub const AUDIO_TCP_PORT: &str = "audio_tcp_port_v1";

/// Receiver's video socket for the UDP unicast carrier ([`ENABLED_STREAMS`]).
pub const VIDEO_UNICAST_PORT: &str = "video_unicast_port_v2";

/// Stream identifier the receiver chose for its UDP video stream.
pub const VIDEO_UNICAST_ID: &str = "video_unicast_id_v2";

/// Receiver's audio socket for the UDP unicast carrier ([`ENABLED_STREAMS`]).
pub const AUDIO_UNICAST_PORT: &str = "audio_unicast_port_v2";

/// Stream identifier the receiver chose for its UDP audio stream.
pub const AUDIO_UNICAST_ID: &str = "audio_unicast_id_v2";

/// Receiver's UDP endpoint for the QUIC link carrier ([`ENABLED_STREAMS`]).
pub const VIDEO_QUIC_PORT: &str = "video_quic_port_v1";

/// Stream identifier the receiver chose for its QUIC video stream.
pub const VIDEO_QUIC_ID: &str = "video_quic_id_v1";

/// Receiver's UDP endpoint for the QUIC audio stream ([`ENABLED_STREAMS`]).
pub const AUDIO_QUIC_PORT: &str = "audio_quic_port_v1";

/// Stream identifier the receiver chose for its QUIC audio stream.
pub const AUDIO_QUIC_ID: &str = "audio_quic_id_v1";

/// Attribute asking the source for multicast video ([`ENABLED_STREAMS`]).
pub const VIDEO_MULTICAST: &str = "video_multicast_v2";

/// Attribute asking the source for multicast audio ([`ENABLED_STREAMS`]).
pub const AUDIO_MULTICAST: &str = "audio_multicast_v2";

/// Attribute carrying the program tally ([`TALLY`], [`TALLY_ECHO`]).
pub const ON_PROGRAM: &str = "on_program";

/// Attribute carrying the preview tally ([`TALLY`], [`TALLY_ECHO`]).
pub const ON_PREVIEW: &str = "on_preview";

/// Attribute carrying why a session was refused ([`REFUSED`]).
pub const REASON: &str = "reason";

/// Attribute of [`CAPABILITIES`] by which a source states that it accepts remote
/// input (`kvm.md` §1.1).
pub const KVM_CAPABILITY: &str = "ntk_kvm";

/// Attribute with which a source names its own remote-input endpoint ([`KVM`],
/// `kvm.md` §1.2).
pub const KVM_SOURCE: &str = "d";

/// Attribute with which a receiver answers with its own remote-input endpoint
/// ([`KVM`], `kvm.md` §1.2).
pub const KVM_RECEIVER: &str = "u";

/// Attribute carrying the socket address a receiver is redirected to ([`ROUTING`]).
pub const IP: &str = "ip";

/// Attribute naming the capability a source advertises ([`CAPABILITIES`]).
pub const QUALITY_CHANGE_SLOW: &str = "q_change_slow";

/// Attribute of [`VERSION`] listing the extension tokens the sender has active.
pub const EXTENSION_TOKENS: &str = "x_idn_ext";

// ------------------------------------------------------- picture XML metadata

/// The element describing a picture's colour space (`video.md` §2.4).
pub const COLOR_INFO: &str = "ndi_color_info";

/// The wrapper a picture's XML metadata may be grouped in (`video.md` §2.4).
pub const METADATA_GROUP: &str = "ndi_metadata_group";

/// Attribute of [`COLOR_INFO`] naming the picture's primaries (`video.md` §2.4).
pub const COLOR_PRIMARIES: &str = "primaries";

/// Attribute of [`COLOR_INFO`] naming the picture's transfer function
/// (`video.md` §2.4).
pub const COLOR_TRANSFER: &str = "transfer";

/// Attribute of [`COLOR_INFO`] naming the picture's matrix coefficients
/// (`video.md` §2.4).
pub const COLOR_MATRIX: &str = "matrix";

/// The companion element carrying what [`COLOR_INFO`] cannot express, the range
/// included (`video.md` §2.2, §2.4).
pub const COLOR_COMPANION: &str = "x_idn_color";

/// Attribute of [`COLOR_COMPANION`] naming whether the codes are limited or full
/// (`video.md` §2.2, §2.4).
pub const COLOR_RANGE: &str = "range";

/// Attribute of [`COLOR_COMPANION`] naming how many bits per sample the source had
/// (`video.md` §2.3, §2.4).
pub const COLOR_BITS: &str = "bits";

// ------------------------------------------------------------ multicast announcement

/// Root element of the multicast announcement (`control.md` §3.7).
pub const MULTICAST_ANNOUNCEMENT: &str = "ndi_multicast_v2";

/// Child element naming one announced stream ([`MULTICAST_ANNOUNCEMENT`]).
pub const STREAM: &str = "stream";

/// Attribute selecting which stream a [`STREAM`] child describes.
pub const TYPE: &str = "type";

/// Attribute holding a [`STREAM`]'s literal `ip:port` address.
pub const ADDRESS: &str = "address";

/// Attribute holding a [`STREAM`]'s decimal stream identifier.
pub const ID: &str = "id";

/// Stream type of the proxy video stream ([`MULTICAST_ANNOUNCEMENT`]).
pub const STREAM_TYPE_PROXY: &str = "vmclq";

/// Stream type of the full-resolution video stream ([`MULTICAST_ANNOUNCEMENT`]).
pub const STREAM_TYPE_FULL: &str = "vmchq";

/// Stream type of the audio stream ([`MULTICAST_ANNOUNCEMENT`]).
pub const STREAM_TYPE_AUDIO: &str = "amc";

/// Attribute of [`MULTICAST_ANNOUNCEMENT`] marking its streams as encrypted.
pub const MULTICAST_ENCRYPTED: &str = "x_idn_mc";

// ------------------------------------------------------------ discovery server

/// The lone element a finder sends to subscribe, and again to ask for a fresh
/// list (`discovery.md` §3.9, §3.11).
pub const QUERY: &str = "query";

/// Root element of the full source list a finder is sent (`discovery.md` §3.11).
pub const SOURCES: &str = "sources";

/// Root element of one registration, and of one entry in a finder message
/// (`discovery.md` §3.10, §3.11).
pub const SOURCE: &str = "source";

/// Wrapper for a registration that appeared while a finder was subscribed
/// (`discovery.md` §3.11).
pub const ADD_SOURCE: &str = "add_source";

/// Wrapper for a registration whose connection closed (`discovery.md` §3.11).
pub const REMOVE_SOURCE: &str = "remove_source";

/// Child element of [`SOURCE`] holding the full source name (`discovery.md` §3.10).
pub const SOURCE_NAME: &str = "name";

/// Child element of [`SOURCE`] holding the hint text, never a child element of its
/// own (`discovery.md` §3.10).
pub const SOURCE_METADATA: &str = "metadata";

/// Child element of [`SOURCE`] holding the address as the server saw the
/// registration (`discovery.md` §3.10).
pub const SOURCE_ADDRESS: &str = "address";

/// Child element of [`SOURCE`] holding the source's control port
/// (`discovery.md` §3.10).
pub const SOURCE_PORT: &str = "port";

/// Child element of [`SOURCE`] wrapping the group names (`discovery.md` §3.10).
pub const GROUPS: &str = "groups";

/// Child element of [`GROUPS`] naming one group (`discovery.md` §3.10).
pub const GROUP: &str = "group";

/// The device a monitoring connection advertises or watches is a receiver
/// (`discovery.md` §3.9, §3.13, §3.14).
pub const RECEIVER: &str = "receiver";

/// Root element of the list of receiver advertisements a monitor is sent
/// (`discovery.md` §3.14).
pub const RECEIVERS: &str = "receivers";

/// Child element of a receiver advertisement holding its identifier
/// (`discovery.md` §3.13).
pub const RECEIVER_ID: &str = "receiver_id";

/// Child element of a source advertisement holding its identifier
/// (`discovery.md` §3.13).
pub const SOURCE_ID: &str = "source_id";

/// The third element of a device advertisement's first message
/// (`discovery.md` §3.9).
pub const ADVERTISER: &str = "advertiser";

/// The third element of a device monitor's first message (`discovery.md` §3.9).
pub const LISTENER: &str = "listener";

/// Child element of an event naming the monitor listener it is for
/// (`discovery.md` §3.14).
pub const LISTENER_ID: &str = "listener_id";

/// The lone element that accepts a device advertisement (`discovery.md` §3.12).
pub const COMPATIBLE: &str = "compatible";

/// The element a monitor sends to list every source advertisement
/// (`discovery.md` §3.14).
pub const QUERY_SOURCES: &str = "query_sources";

/// The element a monitor sends to list every receiver advertisement
/// (`discovery.md` §3.14).
pub const QUERY_RECEIVERS: &str = "query_receivers";

/// Root element of an event document, both from an advertiser and from the
/// server (`discovery.md` §3.14).
pub const MONITOR_EVENTS: &str = "monitor_events";

/// Child element of [`MONITOR_EVENTS`] naming whether the event is about a
/// source or a receiver (`discovery.md` §3.14).
pub const EVENTS_TYPE: &str = "events_type";

/// The element a monitor sends to subscribe or unsubscribe to one device
/// (`discovery.md` §3.14).
pub const MONITOR_REQUEST: &str = "monitor_request";

/// Child element of [`MONITOR_REQUEST`] wrapping the property names wanted
/// (`discovery.md` §3.14).
pub const MONITOR_CAPABILITIES: &str = "monitor_capabilities";

/// Child element naming one monitorable property (`discovery.md` §3.13,
/// §3.14).
pub const PROPERTY: &str = "property";

/// Attribute of [`PROPERTY`] declaring whether a monitor is subscribed
/// without asking (`discovery.md` §3.13).
pub const AUTOSUB: &str = "autosub";

/// Attribute of [`PROPERTY`] carrying a property's current value
/// (`discovery.md` §3.14).
pub const VALUE: &str = "value";

/// Element a monitor sends to have an advertiser execute a command
/// (`discovery.md` §3.14).
pub const CONTROL_RECEIVER: &str = "control_receiver";

/// Child element of [`RECEIVER`] and [`SOURCE`] wrapping what the device
/// advertises (`discovery.md` §3.13).
pub const CAPABILITY_LIST: &str = "capabilities";

/// Child element of [`RECEIVER`] wrapping the control commands it accepts
/// (`discovery.md` §3.13).
pub const CONTROL_CAPABILITIES: &str = "control_capabilities";

/// Child element naming one control command (`discovery.md` §3.13, §3.14).
pub const COMMAND: &str = "command";

/// Child element of [`COMMAND`] carrying one argument (`discovery.md` §3.13,
/// §3.14).
pub const ARG: &str = "arg";

/// The control command that asks a receiver to connect to a source
/// (`discovery.md` §3.13, §3.14).
pub const CONNECT: &str = "connect";

/// The element an advertiser is sent when one monitor stops listening
/// (`discovery.md` §3.14).
pub const REMOVE_LISTENER: &str = "remove_listener";

/// Wrapper for source advertisements whose advertiser disconnected
/// (`discovery.md` §3.14).
pub const REMOVE_SOURCES: &str = "remove_sources";

/// Wrapper for receiver advertisements whose advertiser disconnected
/// (`discovery.md` §3.14).
pub const REMOVE_RECEIVERS: &str = "remove_receivers";

/// Attribute of [`MONITOR_REQUEST`] that turns a subscription off
/// (`discovery.md` §3.14).
pub const UNSUBSCRIBE: &str = "unsubscribe";

/// Child element of a receiver advertisement naming its input identifier
/// (`discovery.md` §3.13).
pub const INPUT_ID: &str = "input_id";

/// Child element of a receiver advertisement naming its input
/// (`discovery.md` §3.13).
pub const INPUT_NAME: &str = "input_name";

/// Child element of a receiver advertisement naming what kind of device it is
/// (`discovery.md` §3.13).
pub const RECEIVER_TYPE: &str = "type";

/// The device type a receiver advertisement carries (`discovery.md` §3.13).
pub const RECEIVER_TYPE_VIDEO: &str = "video";

/// The input name the receiver advertisement shape shows (`discovery.md`
/// §3.13).
pub const INPUT_NAME_DEFAULT: &str = "IDN";

/// The length of a listener identifier (`discovery.md` §3.12, §3.14).
pub const LISTENER_ID_LENGTH: usize = 63;

/// The characters a listener identifier is drawn from (`discovery.md` §3.12).
pub const LISTENER_ID_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// The type name of a string property (`discovery.md` §3.13).
pub const PROPERTY_STRING: &str = "string";

/// The type name of a boolean property (`discovery.md` §3.13).
pub const PROPERTY_BOOL: &str = "bool";

/// The type name of an integer property (`discovery.md` §3.13).
pub const PROPERTY_INT: &str = "int";

/// The six source properties that are only reported to a subscriber that asked
/// for them by name, and then at most once every five seconds
/// (`discovery.md` §3.13).
pub const COUNTER_PROPERTIES: &[&str] = &[
    "video-frames-sent",
    "video-bytes-sent",
    "audio-frames-sent",
    "audio-bytes-sent",
    "metadata-frames-sent",
    "metadata-bytes-sent",
];

/// The monitorable properties a receiver advertisement declares
/// (`discovery.md` §3.13), each as a name and the type name it reports.
pub const RECEIVER_PROPERTIES: &[(&str, &str)] = &[
    ("sdk-version", PROPERTY_STRING),
    ("source-name", PROPERTY_STRING),
    ("source-url", PROPERTY_STRING),
    ("connection-state", PROPERTY_STRING),
    ("audio-present", PROPERTY_BOOL),
    ("audio-codec", PROPERTY_STRING),
    ("audio-channels", PROPERTY_INT),
    ("audio-sample-rate", PROPERTY_INT),
    ("audio-receive-mode", PROPERTY_STRING),
    ("video-present", PROPERTY_BOOL),
    ("video-codec", PROPERTY_STRING),
    ("video-resolution", PROPERTY_STRING),
    ("video-frame-rate", PROPERTY_STRING),
    ("video-frame-type", PROPERTY_STRING),
    ("video-color-primaries", PROPERTY_STRING),
    ("video-transfer-function", PROPERTY_STRING),
    ("video-matrix-coefficients", PROPERTY_STRING),
    ("video-has-alpha", PROPERTY_BOOL),
    ("video-receive-mode", PROPERTY_STRING),
];

/// The monitorable properties a source advertisement declares
/// (`discovery.md` §3.13), each as a name and the type name it reports.
///
/// It is the receiver list without the two receive-mode properties, plus the
/// connected-receiver and tally counters and the six rate counters.
pub const SOURCE_PROPERTIES: &[(&str, &str)] = &[
    ("sdk-version", PROPERTY_STRING),
    ("source-name", PROPERTY_STRING),
    ("source-url", PROPERTY_STRING),
    ("connection-state", PROPERTY_STRING),
    ("audio-present", PROPERTY_BOOL),
    ("audio-codec", PROPERTY_STRING),
    ("audio-channels", PROPERTY_INT),
    ("audio-sample-rate", PROPERTY_INT),
    ("video-present", PROPERTY_BOOL),
    ("video-codec", PROPERTY_STRING),
    ("video-resolution", PROPERTY_STRING),
    ("video-frame-rate", PROPERTY_STRING),
    ("video-frame-type", PROPERTY_STRING),
    ("video-color-primaries", PROPERTY_STRING),
    ("video-transfer-function", PROPERTY_STRING),
    ("video-matrix-coefficients", PROPERTY_STRING),
    ("video-has-alpha", PROPERTY_BOOL),
    ("connected-receivers", PROPERTY_INT),
    ("tally-on-program", PROPERTY_BOOL),
    ("tally-on-preview", PROPERTY_BOOL),
    ("video-frames-sent", PROPERTY_INT),
    ("video-bytes-sent", PROPERTY_INT),
    ("audio-frames-sent", PROPERTY_INT),
    ("audio-bytes-sent", PROPERTY_INT),
    ("metadata-frames-sent", PROPERTY_INT),
    ("metadata-bytes-sent", PROPERTY_INT),
];

// -------------------------------------------------------------------- discovery

/// The service type sources are published under (`discovery.md` §2).
pub const SERVICE_TYPE: &str = "_ndi._tcp.local.";

/// The TXT key naming the groups a source belongs to (`discovery.md` §3.4).
pub const TXT_GROUPS: &str = "groups";

/// The bare TXT key marking a source as a routing source (`discovery.md` §3.4).
pub const TXT_ROUTING: &str = "routing";

/// The one group this process's sources publish (`discovery.md` §3.4).
pub const GROUP_PUBLIC: &str = "public";

#[cfg(test)]
mod tests {
    use super::*;

    /// The vocabulary is transcribed from the documents, so the transcription itself
    /// is pinned here: the rest of the crate can then only refer to it through these
    /// names, and a mistyped constant is caught before it reaches a peer.
    #[test]
    fn the_vocabulary_is_the_documented_one() {
        let vocabulary = [
            (VERSION, "ndi_version"),
            (IDENTIFY, "ndi_identify"),
            (VIDEO_REQUEST, "ndi_video"),
            (ENABLED_STREAMS, "ndi_enabled_streams"),
            (CAPABILITIES, "ndi_capabilities"),
            (KVM, "ndi_kvm"),
            (TALLY, "ndi_tally"),
            (TALLY_ECHO, "ndi_tally_echo"),
            (ROUTING, "ndi_routing"),
            (REFUSED, "x_idn_refused"),
            (PING, "x_idn_ping"),
            (CONTROL_PREFIX, "ndi_"),
            (EXTENSION_PREFIX, "x_idn_"),
            (NAME, "name"),
            (TEXT, "text"),
            (VIDEO, "video"),
            (AUDIO, "audio"),
            (SDK, "sdk"),
            (PLATFORM, "platform"),
            (QUALITY, "quality"),
            (QUALITY_TIMESTAMP, "quality_timestamp"),
            (QUALITY_HIGH, "high"),
            (QUALITY_LOW, "low"),
            (REQUEST_KEYFRAME, "request_keyframe"),
            (SKIP_BLOCK, "shq_skip_block"),
            (SHORT_DC, "shq_short_dc"),
            (VIDEO_TCP_PORT, "video_tcp_port_v1"),
            (AUDIO_TCP_PORT, "audio_tcp_port_v1"),
            (VIDEO_UNICAST_PORT, "video_unicast_port_v2"),
            (VIDEO_UNICAST_ID, "video_unicast_id_v2"),
            (AUDIO_UNICAST_PORT, "audio_unicast_port_v2"),
            (AUDIO_UNICAST_ID, "audio_unicast_id_v2"),
            (VIDEO_QUIC_PORT, "video_quic_port_v1"),
            (VIDEO_QUIC_ID, "video_quic_id_v1"),
            (AUDIO_QUIC_PORT, "audio_quic_port_v1"),
            (AUDIO_QUIC_ID, "audio_quic_id_v1"),
            (VIDEO_MULTICAST, "video_multicast_v2"),
            (AUDIO_MULTICAST, "audio_multicast_v2"),
            (ON_PROGRAM, "on_program"),
            (ON_PREVIEW, "on_preview"),
            (REASON, "reason"),
            (KVM_CAPABILITY, "ntk_kvm"),
            (KVM_SOURCE, "d"),
            (KVM_RECEIVER, "u"),
            (IP, "ip"),
            (QUALITY_CHANGE_SLOW, "q_change_slow"),
            (EXTENSION_TOKENS, "x_idn_ext"),
            (COLOR_INFO, "ndi_color_info"),
            (METADATA_GROUP, "ndi_metadata_group"),
            (COLOR_PRIMARIES, "primaries"),
            (COLOR_TRANSFER, "transfer"),
            (COLOR_MATRIX, "matrix"),
            (COLOR_COMPANION, "x_idn_color"),
            (COLOR_RANGE, "range"),
            (COLOR_BITS, "bits"),
            (MULTICAST_ANNOUNCEMENT, "ndi_multicast_v2"),
            (STREAM, "stream"),
            (TYPE, "type"),
            (ADDRESS, "address"),
            (ID, "id"),
            (STREAM_TYPE_PROXY, "vmclq"),
            (STREAM_TYPE_FULL, "vmchq"),
            (STREAM_TYPE_AUDIO, "amc"),
            (MULTICAST_ENCRYPTED, "x_idn_mc"),
            (QUERY, "query"),
            (SOURCES, "sources"),
            (SOURCE, "source"),
            (ADD_SOURCE, "add_source"),
            (REMOVE_SOURCE, "remove_source"),
            (SOURCE_NAME, "name"),
            (SOURCE_METADATA, "metadata"),
            (SOURCE_ADDRESS, "address"),
            (SOURCE_PORT, "port"),
            (GROUPS, "groups"),
            (GROUP, "group"),
            (RECEIVER, "receiver"),
            (RECEIVERS, "receivers"),
            (RECEIVER_ID, "receiver_id"),
            (SOURCE_ID, "source_id"),
            (ADVERTISER, "advertiser"),
            (LISTENER, "listener"),
            (LISTENER_ID, "listener_id"),
            (COMPATIBLE, "compatible"),
            (QUERY_SOURCES, "query_sources"),
            (QUERY_RECEIVERS, "query_receivers"),
            (MONITOR_EVENTS, "monitor_events"),
            (EVENTS_TYPE, "events_type"),
            (MONITOR_REQUEST, "monitor_request"),
            (MONITOR_CAPABILITIES, "monitor_capabilities"),
            (PROPERTY, "property"),
            (AUTOSUB, "autosub"),
            (VALUE, "value"),
            (CONTROL_RECEIVER, "control_receiver"),
            (CONTROL_CAPABILITIES, "control_capabilities"),
            (COMMAND, "command"),
            (ARG, "arg"),
            (CONNECT, "connect"),
            (REMOVE_LISTENER, "remove_listener"),
            (REMOVE_SOURCES, "remove_sources"),
            (REMOVE_RECEIVERS, "remove_receivers"),
            (UNSUBSCRIBE, "unsubscribe"),
            (INPUT_ID, "input_id"),
            (INPUT_NAME, "input_name"),
            (RECEIVER_TYPE, "type"),
            (RECEIVER_TYPE_VIDEO, "video"),
            (INPUT_NAME_DEFAULT, "IDN"),
            (PROPERTY_STRING, "string"),
            (PROPERTY_BOOL, "bool"),
            (PROPERTY_INT, "int"),
            (SERVICE_TYPE, "_ndi._tcp.local."),
            (TXT_GROUPS, "groups"),
            (TXT_ROUTING, "routing"),
            (GROUP_PUBLIC, "public"),
        ];

        for (constant, documented) in vocabulary {
            assert_eq!(constant, documented);
        }
    }

    /// An extension element and the control prefix must not be confusable: the reader
    /// dispatches on the prefix, so one must not be a prefix of the other.
    #[test]
    fn the_control_and_extension_prefixes_are_distinct() {
        assert!(IDENTIFY.starts_with(CONTROL_PREFIX));
        assert!(REFUSED.starts_with(EXTENSION_PREFIX));
        assert!(!CONTROL_PREFIX.starts_with(EXTENSION_PREFIX));
        assert!(!EXTENSION_PREFIX.starts_with(CONTROL_PREFIX));
        assert!(!IDENTIFY.starts_with(EXTENSION_PREFIX));
    }
}
