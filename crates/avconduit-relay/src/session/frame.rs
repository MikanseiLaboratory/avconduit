//! Reading and writing one container over a TCP stream.
//!
//! One container is the unit of everything on the control connection: a session
//! message, a metadata document or one whole picture (`control.md` §3.1,
//! `transport.md` §4.5). The fixed header is little-endian and twelve bytes long;
//! the extension header and the payload follow. When the scrambled bit is set the
//! body is scrambled by the scramble module, and [`Connection`] undoes that before
//! it hands a frame on.
//!
//! Text frames (kinds 1 and 3) carry UTF-8 XML followed by one NUL, and `data_len`
//! includes that NUL (§3.3). Reading enforces the three rules: the NUL must exist,
//! everything before the first NUL is the text, and it must be UTF-8.
//!
//! Limits and timings come from §5.3: a default reader accepts a 4096-byte extension
//! header and a 64 MiB payload; a source accepts a 64-byte extension header and
//! `(1 MiB) + 1` payload bytes from a receiver; the write timeout is five seconds.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

use avconduit_core::ConduitError;

use super::scramble;
use crate::wire::{FrameHeader, HEADER_LEN, Kind, PictureHeader};

/// The largest extension header a default reader accepts (`control.md` §5.3).
pub const MAX_HEADER_LEN: usize = 4096;

/// The largest payload a default reader accepts, 64 MiB (`control.md` §5.3).
pub const MAX_DATA_LEN: usize = 64 << 20;

/// The largest extension header a source accepts from a receiver (`control.md` §5.3).
pub const CONTROL_MAX_HEADER_LEN: usize = 64;

/// The largest payload a source accepts from a receiver, `(1 MiB) + 1` (`control.md` §5.3).
pub const CONTROL_MAX_DATA_LEN: usize = (1 << 20) + 1;

/// The framing version of every text frame (`control.md` §4.2, §5.1).
pub const TEXT_VERSION: u16 = 2;

/// The framing version of every media frame (`control.md` §5.1, `transport.md` §3.1).
pub const MEDIA_VERSION: u16 = 0;

/// The framing version an audio frame carries.
///
/// Audio is not written with the video's version: the reference source emits audio
/// with version 1, and a receiver that sees version 0 for audio treats it as a form
/// it does not handle. The scrambling is the same either way (`scheme_for` returns
/// scheme B for both), so only the version word differs.
pub const AUDIO_VERSION: u16 = 1;

/// The timecode written in every text frame this side sends (`control.md` §3.6, §4.2).
pub const TEXT_TIMECODE: i64 = 0;

/// How long a write may stall before the connection is shut down (`control.md` §4.2, §5.3).
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// TCP keepalive idle time (`control.md` §4.2, §5.5).
///
/// Recorded for the socket layer: `std::net` exposes no keepalive option, so this
/// session cannot apply it. See the note in [`super`].
// UNVERIFIED: §4.2's keepalive is not applied; only the constants are kept.
pub const KEEPALIVE_IDLE: Duration = Duration::from_secs(3);

/// TCP keepalive probe interval (`control.md` §4.2, §5.5).
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);

/// TCP keepalive probe count (`control.md` §4.2, §5.5).
pub const KEEPALIVE_PROBES: u32 = 3;

/// How long a session waits for the start of a frame before checking its own
/// shutdown flag.
///
/// This is not a protocol timer: the base protocol has no application-level
/// heartbeat (`control.md` §4.5). It only bounds how long a session takes to notice a
/// local shutdown while the peer is silent.
pub const SESSION_POLL: Duration = Duration::from_millis(250);

/// What a reader accepts, both lengths in bytes (`control.md` §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The largest extension header the reader accepts.
    pub max_header_len: usize,

    /// The largest payload the reader accepts.
    pub max_data_len: usize,
}

impl Limits {
    /// The default limits of §5.3, applied to every frame a receiver reads.
    pub const DEFAULT: Self = Self {
        max_header_len: MAX_HEADER_LEN,
        max_data_len: MAX_DATA_LEN,
    };

    /// The control-side limits of §5.3, applied to every frame a source reads.
    pub const CONTROL: Self = Self {
        max_header_len: CONTROL_MAX_HEADER_LEN,
        max_data_len: CONTROL_MAX_DATA_LEN,
    };
}

/// One container with its body already descrambled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// What the body carries (`control.md` §3.2).
    pub kind: Kind,

    /// The framing version the peer wrote (`control.md` §3.1).
    pub version: u16,

    /// The extension header, after descrambling.
    pub extension: Vec<u8>,

    /// The payload, after descrambling.
    pub payload: Vec<u8>,
}

impl Frame {
    /// Whether this is a text frame, whose payload is XML plus a NUL.
    pub fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Control | Kind::Metadata)
    }

    /// The text of a text frame, without its terminating NUL.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the NUL is missing or the bytes before
    /// it are not UTF-8, which are the message errors of `control.md` §3.3.
    pub fn text(&self) -> Result<&str, ConduitError> {
        let end = self
            .payload
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(ConduitError::Invalid(
                "text payload has no terminating NUL (control.md §3.3)",
            ))?;

        core::str::from_utf8(&self.payload[..end])
            .map_err(|_| ConduitError::Invalid("text payload is not UTF-8 (control.md §3.3)"))
    }
}

/// What one waiting read found, as reported by [`Connection::read_frame_within`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// A whole container arrived.
    Frame(Frame),

    /// Nothing arrived within the idle budget; no byte of the stream was consumed.
    Idle,

    /// The peer closed cleanly at a frame boundary (`control.md` §4.4).
    End,
}

/// A TCP connection that reads and writes whole containers.
///
/// Construction applies `TCP_NODELAY` and the five-second write timeout. The
/// keepalive described by §4.2 cannot be applied from `std`; the constants are
/// recorded in this module for the socket layer that can.
pub struct Connection {
    /// The socket.
    stream: TcpStream,

    /// What a read accepts.
    limits: Limits,
}

impl Connection {
    /// Wraps an accepted or connected socket.
    ///
    /// # Errors
    ///
    /// Returns the operating-system error from applying `TCP_NODELAY` or the write
    /// timeout.
    pub fn new(stream: TcpStream, limits: Limits) -> Result<Self, ConduitError> {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

        Ok(Self { stream, limits })
    }

    /// A second handle on the same socket, for the direction nothing else writes.
    ///
    /// # Errors
    ///
    /// Returns the operating-system error from duplicating the handle.
    pub fn try_clone(&self) -> Result<Self, ConduitError> {
        Ok(Self {
            stream: self.stream.try_clone()?,
            limits: self.limits,
        })
    }

    /// Sets the read timeout; `None` waits forever.
    ///
    /// # Errors
    ///
    /// Returns the operating-system error.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), ConduitError> {
        self.stream.set_read_timeout(timeout)?;

        Ok(())
    }

    /// Shuts both directions down, waking a blocked reader.
    ///
    /// The result is ignored: a socket that is already gone needs no second
    /// shutdown.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Writes one text frame.
    ///
    /// The payload is `xml` plus a NUL and `data_len` includes it; the extension
    /// header is the zero timecode of §3.6; the version is 2 and the body is
    /// scrambled by scheme A, which is what §4.2 requires of every text frame this
    /// side sends.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when `kind` is not a text kind, when the
    /// text contains a NUL, or when the frame exceeds the protocol's size limits,
    /// and the operating-system error when the write fails or times out.
    pub fn write_text(&mut self, kind: Kind, xml: &str) -> Result<(), ConduitError> {
        if !matches!(kind, Kind::Control | Kind::Metadata) {
            return Err(ConduitError::Invalid(
                "only control and metadata carry text (control.md §3.2)",
            ));
        }

        if xml.as_bytes().contains(&0) {
            return Err(ConduitError::Invalid(
                "text payload contains a NUL (control.md §3.3)",
            ));
        }

        let mut payload = Vec::with_capacity(xml.len() + 1);
        payload.extend_from_slice(xml.as_bytes());
        payload.push(0);

        let mut extension = TEXT_TIMECODE.to_le_bytes().to_vec();
        scramble::scramble(kind, TEXT_VERSION, &mut extension, &mut payload);

        self.write_container(kind, TEXT_VERSION, true, &extension, &payload)
    }

    /// Writes one picture container: header, extension header and payload.
    ///
    /// The frame is written whole in one call, as `transport.md` §4.2 requires of
    /// the inline carrier. Media frames use version 0, so only the extension header
    /// is scrambled (`transport.md` §3.1).
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] when the header or payload exceeds the
    /// protocol's size limits, and the operating-system error when the write fails
    /// or times out.
    pub fn write_picture(
        &mut self,
        header: &PictureHeader,
        payload: &[u8],
    ) -> Result<(), ConduitError> {
        let mut extension = header.encode();
        scramble::scramble_header(Kind::Video, MEDIA_VERSION, &mut extension, payload.len());

        self.write_container(Kind::Video, MEDIA_VERSION, true, &extension, payload)
    }

    /// Writes one audio container (`audio.md` §3.2, §3.3).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Connection::write_picture`].
    pub fn write_audio(
        &mut self,
        header: &super::audio::AudioHeader,
        payload: &[u8],
    ) -> Result<(), ConduitError> {
        let mut extension = header.encode();
        scramble::scramble_header(Kind::Audio, AUDIO_VERSION, &mut extension, payload.len());

        self.write_container(Kind::Audio, AUDIO_VERSION, true, &extension, payload)
    }

    /// Reads one container, or reports a clean end at a frame boundary.
    ///
    /// A partial body is never an error: the read blocks until it is complete. A
    /// header that claims more than [`Limits`] allows is fatal, because the reader
    /// cannot know how many bytes to skip to resynchronise (`control.md` §5.3).
    /// End of stream in the middle of a frame is an error; end of stream exactly at
    /// a frame boundary returns `Ok(None)`, which is the clean end of §4.4.
    ///
    /// # Errors
    ///
    /// Returns [`ConduitError::Invalid`] for a malformed or oversized header and for
    /// a text payload that breaks the rules of §3.3, and the operating-system error
    /// for a read failure or timeout.
    pub fn read_frame(&mut self) -> Result<Option<Frame>, ConduitError> {
        let mut fixed = [0u8; HEADER_LEN];

        if !self.read_exact_or_eof(&mut fixed)? {
            return Ok(None);
        }

        self.finish_frame(fixed).map(Some)
    }

    /// Waits up to `idle` for a container, then reads it whole.
    ///
    /// The idle budget applies only while waiting for the **first** byte of a frame:
    /// while nothing has arrived the stream is untouched and a timeout is
    /// [`Wait::Idle`]; once a byte has arrived the read blocks until the frame is
    /// complete, because a partially received frame is not an error (`control.md`
    /// §5.3). This is what lets a session notice its own shutdown while the peer is
    /// silent without ever timing out in the middle of a frame.
    ///
    /// # Errors
    ///
    /// The same errors as [`Connection::read_frame`].
    pub fn read_frame_within(&mut self, idle: Duration) -> Result<Wait, ConduitError> {
        let idle = if idle.is_zero() {
            Duration::from_millis(1)
        } else {
            idle
        };

        self.stream.set_read_timeout(Some(idle))?;

        let mut fixed = [0u8; HEADER_LEN];
        let first = match self.stream.read(&mut fixed[..1]) {
            Ok(0) => {
                self.stream.set_read_timeout(None)?;

                return Ok(Wait::End);
            }
            Ok(read) => read,
            Err(error) if is_timeout(&error) || error.kind() == io::ErrorKind::Interrupted => {
                self.stream.set_read_timeout(None)?;

                return Ok(Wait::Idle);
            }
            Err(error) => {
                self.stream.set_read_timeout(None)?;

                return Err(ConduitError::Io(error));
            }
        };

        self.stream.set_read_timeout(None)?;

        if !self.read_exact_or_eof(&mut fixed[first..])? {
            return Err(ConduitError::Transport(
                "connection ended in the middle of a frame (control.md §5.3)".to_owned(),
            ));
        }

        self.finish_frame(fixed).map(Wait::Frame)
    }

    /// Parses a complete fixed header and reads the body behind it.
    fn finish_frame(&mut self, fixed: [u8; HEADER_LEN]) -> Result<Frame, ConduitError> {
        let header = FrameHeader::parse(&fixed)?;
        let header_len = usize::try_from(header.header_len)
            .map_err(|_| ConduitError::Invalid("extension header length does not fit memory"))?;
        let data_len = usize::try_from(header.data_len)
            .map_err(|_| ConduitError::Invalid("payload length does not fit memory"))?;

        if header_len > self.limits.max_header_len {
            return Err(ConduitError::Invalid(
                "extension header is above the read limit (control.md §5.3)",
            ));
        }

        if data_len > self.limits.max_data_len {
            return Err(ConduitError::Invalid(
                "payload is above the read limit (control.md §5.3)",
            ));
        }

        let mut extension = vec![0u8; header_len];
        let mut payload = vec![0u8; data_len];

        if !self.read_exact_or_eof(&mut extension)? || !self.read_exact_or_eof(&mut payload)? {
            return Err(ConduitError::Transport(
                "connection ended in the middle of a frame (control.md §5.3)".to_owned(),
            ));
        }

        if header.scrambled {
            scramble::descramble(header.kind, header.version, &mut extension, &mut payload);
        }

        let frame = Frame {
            kind: header.kind,
            version: header.version,
            extension,
            payload,
        };

        // A text frame is validated here, so a peer that breaks §3.3 is a message
        // error at the point of reading rather than somewhere further up.
        if frame.is_text() {
            let _ = frame.text()?;
        }

        Ok(frame)
    }

    /// Fills `buffer`, reporting whether end of stream came before any byte.
    fn read_exact_or_eof(&mut self, buffer: &mut [u8]) -> Result<bool, ConduitError> {
        let mut filled = 0usize;

        while filled < buffer.len() {
            match self.stream.read(&mut buffer[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return Ok(false);
                    }

                    return Err(ConduitError::Transport(
                        "connection ended in the middle of a frame (control.md §5.3)".to_owned(),
                    ));
                }
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(ConduitError::Io(error)),
            }
        }

        Ok(true)
    }

    /// Writes a whole container in one call.
    fn write_container(
        &mut self,
        kind: Kind,
        version: u16,
        scrambled: bool,
        extension: &[u8],
        payload: &[u8],
    ) -> Result<(), ConduitError> {
        if extension.len() > MAX_HEADER_LEN {
            return Err(ConduitError::Invalid(
                "extension header is above the protocol limit (control.md §5.3)",
            ));
        }

        if payload.len() > MAX_DATA_LEN {
            return Err(ConduitError::Invalid(
                "payload is above the protocol limit (control.md §5.3)",
            ));
        }

        let header = FrameHeader {
            kind,
            version,
            scrambled,
            header_len: u32::try_from(extension.len())
                .map_err(|_| ConduitError::Invalid("extension header is too long"))?,
            data_len: u32::try_from(payload.len())
                .map_err(|_| ConduitError::Invalid("payload is too long"))?,
        }
        .encode();

        // The payload is not copied into a staging buffer: a picture is megabytes, and
        // copying it per session per frame is the largest cost in the sending path. The
        // three parts go out in order instead. The cost is two extra small writes; the
        // header and the extension are a few dozen bytes and coalesce in the socket
        // buffer, while the payload is written straight from the caller's memory.
        self.stream.write_all(&header)?;
        self.stream.write_all(extension)?;
        self.stream.write_all(payload)?;

        Ok(())
    }
}

/// Builds one complete picture message for an out-of-band carrier.
pub(crate) fn picture_message(
    header: &PictureHeader,
    payload: &[u8],
) -> Result<Vec<u8>, ConduitError> {
    let mut extension = header.encode();
    scramble::scramble_header(Kind::Video, MEDIA_VERSION, &mut extension, payload.len());
    container_bytes(Kind::Video, MEDIA_VERSION, true, &extension, payload)
}

/// Builds one complete picture message for the multicast carrier, which is not scrambled.
#[allow(dead_code)] // used by the multicast integration in the next step
pub(crate) fn picture_message_plain(
    header: &PictureHeader,
    payload: &[u8],
) -> Result<Vec<u8>, ConduitError> {
    container_bytes(Kind::Video, MEDIA_VERSION, false, &header.encode(), payload)
}

/// Builds one complete audio message for an out-of-band carrier.
pub(crate) fn audio_message(
    header: &super::audio::AudioHeader,
    payload: &[u8],
) -> Result<Vec<u8>, ConduitError> {
    let mut extension = header.encode();
    scramble::scramble_header(Kind::Audio, AUDIO_VERSION, &mut extension, payload.len());
    container_bytes(Kind::Audio, AUDIO_VERSION, true, &extension, payload)
}

/// Builds one complete audio message for the multicast carrier, which is not scrambled.
#[allow(dead_code)] // used by the multicast integration in the next step
pub(crate) fn audio_message_plain(
    header: &super::audio::AudioHeader,
    payload: &[u8],
) -> Result<Vec<u8>, ConduitError> {
    container_bytes(Kind::Audio, AUDIO_VERSION, false, &header.encode(), payload)
}

fn container_bytes(
    kind: Kind,
    version: u16,
    scrambled: bool,
    extension: &[u8],
    payload: &[u8],
) -> Result<Vec<u8>, ConduitError> {
    if extension.len() > MAX_HEADER_LEN {
        return Err(ConduitError::Invalid(
            "extension header is above the protocol limit (control.md §5.3)",
        ));
    }
    if payload.len() > MAX_DATA_LEN {
        return Err(ConduitError::Invalid(
            "payload is above the protocol limit (control.md §5.3)",
        ));
    }

    let header = FrameHeader {
        kind,
        version,
        scrambled,
        header_len: u32::try_from(extension.len())
            .map_err(|_| ConduitError::Invalid("extension header is too long"))?,
        data_len: u32::try_from(payload.len())
            .map_err(|_| ConduitError::Invalid("payload is too long"))?,
    }
    .encode();

    let mut message = Vec::with_capacity(HEADER_LEN + extension.len() + payload.len());
    message.extend_from_slice(&header);
    message.extend_from_slice(extension);
    message.extend_from_slice(payload);
    Ok(message)
}

/// Decodes one complete media message from an out-of-band carrier.
///
/// The carriers reassemble a whole message before calling this: the fixed header,
/// the extension header and the payload are checked against `limits` and the
/// header's scramble bit is applied exactly as it is for the inline connection.
pub(crate) fn decode_message(bytes: &[u8], limits: Limits) -> Result<Frame, ConduitError> {
    if bytes.len() < HEADER_LEN {
        return Err(ConduitError::Invalid(
            "a media message is shorter than its fixed header",
        ));
    }

    let mut fixed = [0u8; HEADER_LEN];
    fixed.copy_from_slice(&bytes[..HEADER_LEN]);
    let header = FrameHeader::parse(&fixed)?;
    let header_len = usize::try_from(header.header_len)
        .map_err(|_| ConduitError::Invalid("extension header length does not fit memory"))?;
    let data_len = usize::try_from(header.data_len)
        .map_err(|_| ConduitError::Invalid("payload length does not fit memory"))?;

    if header_len > limits.max_header_len {
        return Err(ConduitError::Invalid(
            "extension header is above the read limit (control.md §5.3)",
        ));
    }
    if data_len > limits.max_data_len {
        return Err(ConduitError::Invalid(
            "payload is above the read limit (control.md §5.3)",
        ));
    }
    if bytes.len() != HEADER_LEN + header_len + data_len {
        return Err(ConduitError::Invalid(
            "a media message's length disagrees with its header",
        ));
    }

    let mut extension = bytes[HEADER_LEN..HEADER_LEN + header_len].to_vec();
    let mut payload = bytes[HEADER_LEN + header_len..].to_vec();

    if header.scrambled {
        scramble::descramble(header.kind, header.version, &mut extension, &mut payload);
    }

    let frame = Frame {
        kind: header.kind,
        version: header.version,
        extension,
        payload,
    };

    if frame.is_text() {
        let _ = frame.text()?;
    }

    Ok(frame)
}

/// Whether an I/O error means "the read timed out" rather than "the stream failed".
fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use super::*;
    use crate::wire::names;

    /// Builds a connected pair on the loopback interface.
    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let client = TcpStream::connect(address).expect("connect");
        let (server, _) = listener.accept().expect("accept");

        (client, server)
    }

    /// Writes raw bytes to a fresh connection and reads them back as a frame.
    fn read_raw(bytes: &[u8], limits: Limits) -> Result<Option<Frame>, ConduitError> {
        let (mut client, server) = pair();

        client.write_all(bytes).expect("write raw bytes");

        let mut reader = Connection::new(server, limits)?;

        reader.read_frame()
    }

    #[test]
    fn a_text_frame_round_trips() {
        let (client, server) = pair();
        let mut writer = Connection::new(client, Limits::DEFAULT).expect("writer");
        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");
        let document = format!("<{} {}=\"A\"/>", names::IDENTIFY, names::NAME);

        writer.write_text(Kind::Control, &document).expect("write");

        let frame = reader.read_frame().expect("read").expect("frame");

        assert_eq!(frame.kind, Kind::Control);
        assert_eq!(frame.version, TEXT_VERSION);
        assert_eq!(frame.text().expect("text"), document);
        assert_eq!(frame.extension.len(), 8);
    }

    #[test]
    fn a_metadata_frame_round_trips() {
        let (client, server) = pair();
        let mut writer = Connection::new(client, Limits::DEFAULT).expect("writer");
        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");

        writer
            .write_text(Kind::Metadata, "<lab_reply/>")
            .expect("write");

        let frame = reader.read_frame().expect("read").expect("frame");

        assert_eq!(frame.kind, Kind::Metadata);
        assert_eq!(frame.text().expect("text"), "<lab_reply/>");
    }

    #[test]
    fn a_text_frame_without_its_nul_is_rejected() {
        // Kind 1, version 2, eight-byte extension header, the four bytes of `<x/>`
        // and no NUL; the body is left unscrambled by clearing the scrambled bit, so
        // this is exactly the §3.3 message error.
        let header = FrameHeader {
            kind: Kind::Control,
            version: TEXT_VERSION,
            scrambled: false,
            header_len: 8,
            data_len: 4,
        }
        .encode();
        let mut bytes = header.to_vec();

        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(b"<x/>");

        let result = read_raw(&bytes, Limits::DEFAULT);

        assert!(matches!(result, Err(ConduitError::Invalid(_))));
    }

    #[test]
    fn a_payload_over_the_limit_is_rejected() {
        // A header that claims more than the reader accepts is fatal before anything
        // is allocated or read (control.md §5.3).
        let header = FrameHeader {
            kind: Kind::Video,
            version: MEDIA_VERSION,
            scrambled: false,
            header_len: 0,
            data_len: 65,
        }
        .encode();

        let result = read_raw(
            &header,
            Limits {
                max_header_len: MAX_HEADER_LEN,
                max_data_len: 64,
            },
        );

        assert!(matches!(result, Err(ConduitError::Invalid(_))));
    }

    #[test]
    fn an_extension_header_over_the_limit_is_rejected() {
        let header = FrameHeader {
            kind: Kind::Control,
            version: TEXT_VERSION,
            scrambled: false,
            header_len: 65,
            data_len: 0,
        }
        .encode();

        let result = read_raw(&header, Limits::CONTROL);

        assert!(matches!(result, Err(ConduitError::Invalid(_))));
    }

    #[test]
    fn a_clean_eof_at_a_frame_boundary_is_not_an_error() {
        let (client, server) = pair();
        drop(client);

        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");

        assert_eq!(reader.read_frame().expect("clean end"), None);
    }

    #[test]
    fn eof_in_the_middle_of_a_frame_is_an_error() {
        let (mut client, server) = pair();
        let header = FrameHeader {
            kind: Kind::Control,
            version: TEXT_VERSION,
            scrambled: false,
            header_len: 8,
            data_len: 4,
        }
        .encode();

        client.write_all(&header).expect("header");
        client.write_all(&[1, 2]).expect("partial body");
        drop(client);

        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");

        assert!(matches!(
            reader.read_frame(),
            Err(ConduitError::Transport(_))
        ));
    }

    #[test]
    fn a_picture_frame_round_trips_unscrambled_payload() {
        let (client, server) = pair();
        let mut writer = Connection::new(client, Limits::DEFAULT).expect("writer");
        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");
        let header = PictureHeader {
            layout: crate::wire::Layout::Shq2,
            width: 64,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field: crate::wire::Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: String::new(),
        };

        writer
            .write_picture(&header, &[0xC6, 0x40, 0x00])
            .expect("write");

        let frame = reader.read_frame().expect("read").expect("frame");

        assert_eq!(frame.kind, Kind::Video);
        assert_eq!(frame.version, MEDIA_VERSION);
        assert_eq!(frame.payload, [0xC6, 0x40, 0x00]);
        assert_eq!(
            PictureHeader::parse(&frame.extension)
                .expect("header")
                .width,
            64
        );
    }

    #[test]
    fn a_waiting_read_reports_idle_without_consuming_bytes() {
        let (client, server) = pair();
        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");

        assert_eq!(
            reader
                .read_frame_within(Duration::from_millis(20))
                .expect("an idle wait"),
            Wait::Idle
        );

        // The idle wait consumed nothing: the frame written afterwards is still read
        // whole.
        let mut writer = Connection::new(client, Limits::DEFAULT).expect("writer");
        writer
            .write_text(Kind::Control, "<x/>")
            .expect("write the frame");

        match reader
            .read_frame_within(Duration::from_secs(5))
            .expect("a frame")
        {
            Wait::Frame(frame) => assert_eq!(frame.text().expect("text"), "<x/>"),
            other => panic!("expected a frame, got {other:?}"),
        }
    }

    #[test]
    fn a_waiting_read_reports_a_clean_end() {
        let (client, server) = pair();
        drop(client);

        let mut reader = Connection::new(server, Limits::DEFAULT).expect("reader");

        assert_eq!(
            reader
                .read_frame_within(Duration::from_secs(5))
                .expect("a clean end"),
            Wait::End
        );
    }

    #[test]
    fn text_write_rejects_a_nul() {
        let (client, _server) = pair();
        let mut writer = Connection::new(client, Limits::DEFAULT).expect("writer");

        assert!(matches!(
            writer.write_text(Kind::Control, "<x\0/>"),
            Err(ConduitError::Invalid(_))
        ));
    }
}
