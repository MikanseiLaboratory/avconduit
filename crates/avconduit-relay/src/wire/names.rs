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

/// Attribute carrying the program tally ([`TALLY`], [`TALLY_ECHO`]).
pub const ON_PROGRAM: &str = "on_program";

/// Attribute carrying the preview tally ([`TALLY`], [`TALLY_ECHO`]).
pub const ON_PREVIEW: &str = "on_preview";

/// Attribute carrying why a session was refused ([`REFUSED`]).
pub const REASON: &str = "reason";

/// Attribute carrying the socket address a receiver is redirected to ([`ROUTING`]).
pub const IP: &str = "ip";

/// Attribute naming the capability a source advertises ([`CAPABILITIES`]).
pub const QUALITY_CHANGE_SLOW: &str = "q_change_slow";

/// Attribute of [`VERSION`] listing the extension tokens the sender has active.
pub const EXTENSION_TOKENS: &str = "x_idn_ext";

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
            (ON_PROGRAM, "on_program"),
            (ON_PREVIEW, "on_preview"),
            (REASON, "reason"),
            (IP, "ip"),
            (QUALITY_CHANGE_SLOW, "q_change_slow"),
            (EXTENSION_TOKENS, "x_idn_ext"),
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
