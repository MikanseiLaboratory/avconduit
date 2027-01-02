//! Multi-TCP media carrier framing (`transport.md` §3.5, §4.4).
//!
//! Ported from the reference implementation's `transport/tcp.rs` and adapted to
//! avconduit's `Frame`/`Limits` types. A media message is split into chunks of
//! at most 16 KiB; consecutive chunks alternate between two TCP connections and a
//! shared 24-bit sequence number runs across both.

#![allow(dead_code)] // used by the sender/receiver integration in the next step

use std::collections::BTreeMap;
use std::io::{self, IoSlice, Read, Write};

use avconduit_core::ConduitError;

use crate::session::frame::{Frame, Limits, decode_message};

pub(crate) const CHUNK_HEADER: usize = 6;
pub(crate) const FLAG_FIRST: u8 = 0x01;
pub(crate) const FLAG_LAST: u8 = 0x02;
pub(crate) const FLAG_TICK: u8 = 0x04;
pub(crate) const MAX_CHUNK: usize = 16_384;
const SEQ_MOD: u64 = 1 << 24;
const MAX_PENDING: usize = 4096;

/// A tick chunk: no data, `seq` 0 (§6.2.2).
pub(crate) const TICK: [u8; 6] = [6, 0, 0, 0, 0, FLAG_TICK];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub seq: u32,
    pub flags: u8,
    pub data: Vec<u8>,
}

/// Splits a media message into chunks of at most `MAX_CHUNK` bytes, advancing `seq`.
pub(crate) fn chunkify(msg: &[u8], seq: &mut u32) -> Vec<Vec<u8>> {
    chunk_heads(msg.len(), seq)
        .into_iter()
        .map(|(header, part)| [&header[..], &msg[part]].concat())
        .collect()
}

/// The header of each chunk of a `len`-byte message and the part of the message it
/// carries, as [`chunkify`] cuts it; advances `seq`.
pub(crate) fn chunk_heads(
    len: usize,
    seq: &mut u32,
) -> Vec<([u8; CHUNK_HEADER], std::ops::Range<usize>)> {
    let per = MAX_CHUNK - CHUNK_HEADER;
    let count = len.div_ceil(per).max(1);

    (0..count)
        .map(|index| {
            let part = index * per..((index + 1) * per).min(len);
            let mut flags = 0;
            if index == 0 {
                flags |= FLAG_FIRST;
            }
            if index == count - 1 {
                flags |= FLAG_LAST;
            }
            let mut header = [0u8; CHUNK_HEADER];
            header[..2].copy_from_slice(&((CHUNK_HEADER + part.len()) as u16).to_le_bytes());
            header[2..5].copy_from_slice(&seq.to_le_bytes()[..3]);
            header[5] = flags;
            *seq = (*seq + 1) % SEQ_MOD as u32;
            (header, part)
        })
        .collect()
}

/// Writes one media message over a pair of connections (§6.2): its chunks go to
/// the two in turn by running chunk number, and each connection then gets a tick.
pub(crate) fn write_striped<W: Write>(
    conns: &mut [W; 2],
    msg: &[u8],
    seq: &mut u32,
) -> io::Result<()> {
    let first = *seq as usize;
    let heads = chunk_heads(msg.len(), seq);
    let count = heads.len();

    for (index, (header, part)) in heads.iter().enumerate() {
        let mut parts = [
            IoSlice::new(header),
            IoSlice::new(&msg[part.clone()]),
            IoSlice::new(&TICK),
        ];
        // The last two chunks are the last on their connections.
        let pieces = if index + 2 >= count { 3 } else { 2 };
        write_all_vectored(&mut conns[(first + index) % 2], &mut parts[..pieces])?;
    }

    // A message of one chunk: the other connection gets its tick alone.
    if count == 1 {
        conns[(first + 1) % 2].write_all(&TICK)?;
    }

    Ok(())
}

fn write_all_vectored<W: Write>(writer: &mut W, mut parts: &mut [IoSlice<'_>]) -> io::Result<()> {
    while !parts.is_empty() {
        match writer.write_vectored(parts) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => IoSlice::advance_slices(&mut parts, written),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }

    Ok(())
}

/// Reads chunks across read timeouts: a timeout part-way through a header or its
/// data keeps what was read, and the next call continues there.
pub(crate) struct ChunkReader<R> {
    reader: R,
    head: [u8; CHUNK_HEADER],
    have: usize,
    data: Option<Vec<u8>>,
}

impl<R: Read> ChunkReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            head: [0; CHUNK_HEADER],
            have: 0,
            data: None,
        }
    }

    /// The next chunk; `Ok(None)` at a clean end of stream (between chunks). A timeout
    /// is returned as the error and the chunk resumes on the next call.
    pub(crate) fn read_chunk(&mut self) -> io::Result<Option<Chunk>> {
        while self.data.is_none() {
            match self.reader.read(&mut self.head[self.have..]) {
                Ok(0) if self.have == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => self.have += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }

            if self.have == CHUNK_HEADER {
                let len = u16::from_le_bytes([self.head[0], self.head[1]]) as usize;
                if len < CHUNK_HEADER {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("chunk_len {len} < 6"),
                    ));
                }
                self.data = Some(Vec::with_capacity(len - CHUNK_HEADER));
                self.have = 0;
            }
        }

        let need = u16::from_le_bytes([self.head[0], self.head[1]]) as usize - CHUNK_HEADER;
        let data = self
            .data
            .as_mut()
            .expect("the data buffer is set with the header");

        while data.len() < need {
            let start = data.len();
            data.resize(need, 0);
            match self.reader.read(&mut data[start..]) {
                Ok(0) => {
                    data.truncate(start);
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                Ok(read) => data.truncate(start + read),
                Err(error) => {
                    data.truncate(start);
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }

        let header = self.head;
        Ok(Some(Chunk {
            seq: u32::from_le_bytes([header[2], header[3], header[4], 0]),
            flags: header[5],
            data: self.data.take().expect("the data buffer is complete"),
        }))
    }
}

/// Accumulates one media message from its chunks and decodes it into a `Frame`.
#[derive(Default)]
struct MessageAssembly {
    bytes: Vec<u8>,
}

impl MessageAssembly {
    fn start(&mut self) {
        self.bytes.clear();
    }

    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    fn finish(&mut self, limits: Limits) -> Result<Frame, ConduitError> {
        let result = decode_message(&self.bytes, limits);
        self.bytes.clear();
        result
    }
}

/// Merges the chunks of one media type from both connections and rebuilds messages.
pub(crate) struct TcpReassembler {
    limits: Limits,
    next: Option<u64>,
    highest: u64,
    pending: BTreeMap<u64, (u8, Vec<u8>)>,
    pending_bytes: usize,
    message: MessageAssembly,
    in_message: bool,
    pub(crate) messages: u64,
    pub(crate) dropped: u64,
}

impl TcpReassembler {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            next: None,
            highest: 0,
            pending: BTreeMap::new(),
            pending_bytes: 0,
            message: MessageAssembly::default(),
            in_message: false,
            messages: 0,
            dropped: 0,
        }
    }

    fn unwrap_seq(&self, seq: u32) -> u64 {
        unwrap_seq(self.highest, seq as u64, SEQ_MOD)
    }

    /// Feeds a chunk from either connection; complete frames are appended to `out`.
    /// Returns an error if the reassembly bounds are exceeded.
    pub(crate) fn push(
        &mut self,
        chunk: Chunk,
        out: &mut Vec<Result<Frame, ConduitError>>,
    ) -> io::Result<()> {
        if chunk.flags & FLAG_TICK != 0 {
            return Ok(());
        }

        let sequence = if self.pending.is_empty() && self.next.is_none() {
            chunk.seq as u64 + SEQ_MOD
        } else {
            self.unwrap_seq(chunk.seq)
        };

        if self.next.is_none() && self.pending.is_empty() {
            self.highest = sequence;
        }
        if self.next.is_some_and(|next| sequence < next) {
            return Ok(());
        }
        self.highest = self.highest.max(sequence);

        self.pending_bytes += chunk.data.len();
        if let Some((_, old)) = self.pending.insert(sequence, (chunk.flags, chunk.data)) {
            self.pending_bytes -= old.len();
        }
        if self.pending.len() > MAX_PENDING
            || self.pending_bytes > self.limits.max_data_len + (1 << 20)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "multi-TCP reassembly bound exceeded",
            ));
        }

        // The two connections race: the first chunk to arrive may not be the first
        // of a message. Start at the lowest first-flagged chunk received.
        if self.next.is_none() {
            let Some(first) = self
                .pending
                .iter()
                .find(|(_, (flags, _))| flags & FLAG_FIRST != 0)
                .map(|(sequence, _)| *sequence)
            else {
                return Ok(());
            };

            let older: Vec<u64> = self.pending.range(..first).map(|(key, _)| *key).collect();
            for key in older {
                if let Some((_, data)) = self.pending.remove(&key) {
                    self.pending_bytes -= data.len();
                }
            }
            self.next = Some(first);
        }

        while let Some((flags, data)) = self.pending.remove(&self.next.expect("set above")) {
            self.pending_bytes -= data.len();
            *self.next.as_mut().expect("set above") += 1;

            if flags & FLAG_FIRST != 0 {
                if self.in_message {
                    self.dropped += 1;
                }
                self.message.start();
                self.in_message = true;
            }
            if !self.in_message {
                continue;
            }
            if self.message.len() + data.len() > self.limits.max_data_len + 4096 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "multi-TCP message too large",
                ));
            }
            self.message.push(&data);

            if flags & FLAG_LAST != 0 {
                self.in_message = false;
                self.messages += 1;
                out.push(self.message.finish(self.limits));
            }
        }

        Ok(())
    }
}

/// The full count of sequence `seq`, which counts modulo `modulus` (a power of two),
/// nearest `base`, the highest seen so far, at most half the range behind or ahead.
fn unwrap_seq(base: u64, seq: u64, modulus: u64) -> u64 {
    let candidate = (base & !(modulus - 1)) | seq;

    if candidate + modulus / 2 < base {
        candidate + modulus
    } else if candidate > base + modulus / 2 && candidate >= modulus {
        candidate - modulus
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{FrameHeader, Kind};

    /// A small valid media message: a video frame header with an empty extension
    /// and a payload that varies by length.
    fn message(payload_len: usize) -> Vec<u8> {
        let header = FrameHeader {
            kind: Kind::Video,
            version: 0,
            scrambled: false,
            header_len: 0,
            data_len: payload_len as u32,
        }
        .encode();
        let mut bytes = header.to_vec();
        bytes.extend((0..payload_len).map(|index| index as u8));
        bytes
    }

    fn read_chunks(bytes: Vec<u8>) -> Vec<Chunk> {
        let mut reader = ChunkReader::new(std::io::Cursor::new(bytes));
        let mut chunks = Vec::new();
        while let Some(chunk) = reader.read_chunk().expect("a well-formed chunk stream") {
            chunks.push(chunk);
        }
        chunks
    }

    #[test]
    fn a_message_is_split_and_read_back_in_chunks() {
        let original = message(40_000);
        let mut seq = 7u32;
        let chunks = chunkify(&original, &mut seq);
        assert!(chunks.len() >= 3);
        assert_eq!(seq, 7 + chunks.len() as u32);

        let read = read_chunks(chunks.concat());
        assert_eq!(read.len(), chunks.len());
        assert_eq!(read[0].flags & FLAG_FIRST, FLAG_FIRST);
        assert_eq!(
            read.last().expect("last chunk").flags & FLAG_LAST,
            FLAG_LAST
        );
        assert_eq!(read[0].seq, 7);
        assert_eq!(read[1].seq, 8);
    }

    #[test]
    fn striped_writes_reassemble_after_the_connections_are_merged() {
        let original = message(40_000);
        let mut seq = 0u32;
        let mut first = Vec::new();
        let mut second = Vec::new();
        write_striped(&mut [&mut first, &mut second], &original, &mut seq).expect("write");

        let mut reassembler = TcpReassembler::new(Limits::DEFAULT);
        let mut frames = Vec::new();
        for chunk in read_chunks(first).into_iter().chain(read_chunks(second)) {
            reassembler.push(chunk, &mut frames).expect("reassemble");
        }

        assert_eq!(reassembler.messages, 1);
        assert_eq!(frames.len(), 1);
        let frame = frames[0].as_ref().expect("a valid frame");
        assert_eq!(frame.payload.len(), 40_000);
    }

    #[test]
    fn a_message_survives_its_later_chunk_arriving_first() {
        let original = message(40_000);
        let mut seq = 0u32;
        let chunks = chunkify(&original, &mut seq);
        assert!(chunks.len() >= 2);

        let parsed: Vec<Chunk> = read_chunks(chunks.concat());
        let mut reassembler = TcpReassembler::new(Limits::DEFAULT);
        let mut frames = Vec::new();
        // Feed the second chunk first, then the rest in order.
        reassembler
            .push(parsed[1].clone(), &mut frames)
            .expect("reassemble");
        reassembler
            .push(parsed[0].clone(), &mut frames)
            .expect("reassemble");
        for chunk in &parsed[2..] {
            reassembler
                .push(chunk.clone(), &mut frames)
                .expect("reassemble");
        }

        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].as_ref().expect("a valid frame").payload.len(),
            40_000
        );
    }

    #[test]
    fn a_short_chunk_is_an_error() {
        let mut reader = ChunkReader::new(std::io::Cursor::new(vec![0, 0, 0, 0, 0, 0]));
        let error = reader
            .read_chunk()
            .expect_err("chunk_len below 6 is invalid");
        assert_eq_kind(error.kind(), io::ErrorKind::InvalidData);
    }

    fn assert_eq_kind(left: io::ErrorKind, right: io::ErrorKind) {
        assert_eq!(left, right);
    }
}
