//! UDP unicast / multicast media packets with 15 + 1 FEC (`transport.md` §3.6–§3.9).
//!
//! Ported from the reference implementation's `transport/udp.rs`, adapted to
//! avconduit's `Frame`/`Limits` types. A media message is cut into a multiple of
//! fifteen nearly equal data packets, each group followed by one XOR parity packet.

#![allow(dead_code)] // used by the sender/receiver integration in the next step

use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};

use avconduit_core::ConduitError;

use super::MessageAssembly;
use super::multi_tcp::unwrap_seq;
use crate::session::frame::{Frame, Limits};
use crate::session::scramble::KEY_TABLE;

pub(crate) const HEADER: usize = 7;
pub(crate) const FLAG_FIRST: u8 = 0x01;
pub(crate) const FLAG_LAST: u8 = 0x02;
pub(crate) const FLAG_PROBE: u8 = 0x04;
/// Data packets per FEC group; the 16th is parity.
pub(crate) const GROUP_DATA: u64 = 15;
/// Largest UDP packet accepted (header + data).
pub(crate) const MAX_PACKET: usize = 1500;
/// Largest data packet used for unicast media.
pub(crate) const DATA_PACKET: usize = 1445;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PacketHeader {
    pub(crate) seq: u16,
    pub(crate) flags: u8,
    pub(crate) id: u32,
}

impl PacketHeader {
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let header = bytes.get(..HEADER)?;

        Some(Self {
            seq: u16::from_le_bytes([header[0], header[1]]),
            flags: header[2],
            id: u32::from_le_bytes([header[3], header[4], header[5], header[6]]),
        })
    }

    pub(crate) fn bytes(&self) -> [u8; HEADER] {
        let mut bytes = [0u8; HEADER];
        bytes[..2].copy_from_slice(&self.seq.to_le_bytes());
        bytes[2] = self.flags;
        bytes[3..].copy_from_slice(&self.id.to_le_bytes());
        bytes
    }
}

/// The 7-byte probe a sender sends before unicast media.
pub(crate) fn probe(id: u32) -> [u8; HEADER] {
    let mut bytes = [0u8; HEADER];
    bytes[..2].copy_from_slice(&0x8000u16.to_le_bytes());
    bytes[2] = FLAG_PROBE;
    bytes[3..].copy_from_slice(&id.to_le_bytes());
    bytes
}

/// The reply to a probe: each byte XORed with the first seven bytes of the key table.
pub(crate) fn probe_reply(probe: &[u8; HEADER]) -> [u8; HEADER] {
    let mut reply = *probe;
    for (byte, key) in reply.iter_mut().zip(KEY_TABLE.iter()) {
        *byte ^= key;
    }
    reply
}

/// Whether a datagram is a probe for one of `ids`.
pub(crate) fn is_probe(datagram: &[u8], ids: &[u32]) -> bool {
    datagram.len() == HEADER
        && PacketHeader::parse(datagram).is_some_and(|header| {
            header.seq == 0x8000 && header.flags == FLAG_PROBE && ids.contains(&header.id)
        })
}

fn is_parity(extended_seq: u64) -> bool {
    extended_seq % (GROUP_DATA + 1) == GROUP_DATA
}

/// Splits one media message into data and parity packets; `seq` must start at a
/// group boundary and is advanced past the packets produced.
pub(crate) fn packetize(msg: &[u8], id: u32, seq: &mut u16) -> Vec<Vec<u8>> {
    let mut packets = Packets::default();
    packets.cut(msg, id, seq, DATA_PACKET);
    packets.joined(msg)
}

/// One message cut into UDP packets without copying it; a data packet is a header
/// plus a slice of the message, and a parity packet owns its buffer.
#[derive(Default)]
pub(crate) struct Packets {
    list: Vec<Packet>,
    parity: Vec<u8>,
}

enum Packet {
    Data {
        head: [u8; HEADER],
        at: usize,
        len: usize,
    },
    Parity {
        at: usize,
        len: usize,
    },
}

impl Packets {
    /// Cuts `msg` and sends its packets to `to`, advancing `seq`.
    pub(crate) fn send_message(
        &mut self,
        socket: &UdpSocket,
        to: SocketAddr,
        msg: &[u8],
        id: u32,
        seq: &mut u16,
    ) -> io::Result<()> {
        self.cut(msg, id, seq, DATA_PACKET);
        let mut first_error = None;
        for packet in self.joined(msg) {
            if let Err(error) = socket.send_to(&packet, to) {
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn cut(&mut self, msg: &[u8], id: u32, seq: &mut u16, data_packet: usize) {
        self.list.clear();
        self.parity.clear();
        let max_data = data_packet - HEADER;
        let groups = msg.len().div_ceil(max_data * GROUP_DATA as usize).max(1);
        let count = groups * GROUP_DATA as usize;
        let mut position = 0;

        for group in 0..groups {
            let first = self.list.len();
            let mut longest = 0usize;
            let mut flags_xor = 0u8;
            let mut sum = 0u32;

            for index in 0..GROUP_DATA as usize {
                let k = group * GROUP_DATA as usize + index;
                let len = msg.len() / count + usize::from(k < msg.len() % count);
                let mut flags = 0;
                if k == 0 {
                    flags |= FLAG_FIRST;
                }
                if k == count - 1 {
                    flags |= FLAG_LAST;
                }
                let head = PacketHeader {
                    seq: *seq,
                    flags,
                    id,
                }
                .bytes();
                self.list.push(Packet::Data {
                    head,
                    at: position,
                    len,
                });
                position += len;
                *seq = seq.wrapping_add(1);
                longest = longest.max(len);
                flags_xor ^= flags;
                sum += len as u32;
            }

            let at = self.parity.len();
            let body_len = HEADER + longest;
            let head = PacketHeader {
                seq: *seq,
                flags: flags_xor,
                id,
            }
            .bytes();
            self.parity.extend_from_slice(&head);
            self.parity.resize(at + HEADER + body_len, 0);
            let body = &mut self.parity[at + HEADER..];

            for packet in &self.list[first..] {
                if let Packet::Data { head, at, len } = *packet {
                    xor_into(&mut body[..HEADER], &head);
                    xor_into(&mut body[HEADER..HEADER + len], &msg[at..at + len]);
                }
            }
            self.parity.extend_from_slice(&sum.to_le_bytes());
            self.list.push(Packet::Parity {
                at,
                len: HEADER + body_len + 4,
            });
            *seq = seq.wrapping_add(1);
        }
    }

    fn joined(&self, msg: &[u8]) -> Vec<Vec<u8>> {
        self.list
            .iter()
            .map(|packet| match packet {
                Packet::Data { head, at, len } => {
                    let mut joined = Vec::with_capacity(HEADER + len);
                    joined.extend_from_slice(head);
                    joined.extend_from_slice(&msg[*at..*at + *len]);
                    joined
                }
                Packet::Parity { at, len } => self.parity[*at..*at + *len].to_vec(),
            })
            .collect()
    }
}

fn xor_into(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d ^= s;
    }
}

#[derive(Default)]
struct Group {
    data: [Option<Vec<u8>>; GROUP_DATA as usize],
    parity: Option<Vec<u8>>,
}

impl Group {
    /// Rebuilds the single missing data packet, if exactly one is missing and parity
    /// is present.
    fn recover(&mut self) -> Option<usize> {
        let parity = self.parity.as_ref()?;
        let mut missing = (0..GROUP_DATA as usize).filter(|&index| self.data[index].is_none());
        let (Some(slot), None) = (missing.next(), missing.next()) else {
            return None;
        };
        if parity.len() < 2 * HEADER + 4 {
            return None;
        }

        let body_len = parity.len() - HEADER - 4;
        let sum = u32::from_le_bytes(parity[HEADER + body_len..].try_into().ok()?) as u64;
        let mut others = 0u64;
        for packet in self.data.iter().flatten() {
            if packet.len() > body_len {
                return None;
            }
            others += (packet.len() - HEADER) as u64;
        }
        let len = sum.checked_sub(others)? as usize;
        if HEADER + len > body_len {
            return None;
        }

        let mut rebuilt = parity[HEADER..2 * HEADER + len].to_vec();
        for packet in self.data.iter().flatten() {
            for (byte, other) in rebuilt.iter_mut().zip(packet) {
                *byte ^= other;
            }
        }
        self.data[slot] = Some(rebuilt);
        Some(slot)
    }
}

/// Statistics of one stream's reassembly.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UdpStats {
    pub(crate) packets: u64,
    pub(crate) recovered: u64,
    pub(crate) lost: u64,
    pub(crate) messages: u64,
    pub(crate) dropped_messages: u64,
}

/// Reassembles one stream (one `id`) of UDP media packets into frames.
pub(crate) struct UdpReassembler {
    id: u32,
    limits: Limits,
    next: Option<u64>,
    top: [u64; JUMP_CONFIRM],
    groups: BTreeMap<u64, Group>,
    msg: MessageAssembly,
    in_msg: bool,
    broken: bool,
    jump: Vec<(u64, Vec<u8>)>,
    pub(crate) stats: UdpStats,
}

const LOSS_HORIZON: u64 = 64;
const REORDER: u64 = 8;
const MAX_AHEAD: u64 = 4096;
const MAX_BEHIND: u64 = 256;
const JUMP_CONFIRM: usize = 3;
const JUMP_SPREAD: u64 = 64;

impl UdpReassembler {
    pub(crate) fn new(id: u32, limits: Limits) -> Self {
        Self {
            id,
            limits,
            next: None,
            top: [0; JUMP_CONFIRM],
            groups: BTreeMap::new(),
            msg: MessageAssembly::default(),
            in_msg: false,
            broken: true,
            jump: Vec::new(),
            stats: UdpStats::default(),
        }
    }

    fn message_lost(&mut self) {
        self.stats.dropped_messages += u64::from(!self.broken);
        self.broken = true;
        self.in_msg = false;
        self.msg.clear();
    }

    fn unwrap_seq(&self, seq: u16) -> u64 {
        if self.next.is_none() {
            return seq as u64 + (1 << 16);
        }
        unwrap_seq(self.top[0], seq as u64, 1 << 16)
    }

    /// Feeds one datagram; complete frames are appended to `out`.
    pub(crate) fn push(&mut self, datagram: &[u8], out: &mut Vec<Result<Frame, ConduitError>>) {
        let Some(header) = PacketHeader::parse(datagram) else {
            return;
        };
        if header.id != self.id
            || datagram.len() > MAX_PACKET
            || (datagram.len() == HEADER && header.flags & FLAG_PROBE != 0)
        {
            return;
        }
        self.stats.packets += 1;
        let sequence = self.unwrap_seq(header.seq);
        if self.next.is_none() {
            self.next = Some(sequence - sequence % 16);
            self.top = [0; JUMP_CONFIRM];
            self.top[0] = sequence;
        }

        let next = self.next.expect("set above");
        if sequence + MAX_BEHIND < next || sequence > next + MAX_AHEAD {
            if self
                .jump
                .first()
                .is_some_and(|(jump, _)| sequence.abs_diff(*jump) > JUMP_SPREAD)
            {
                self.jump.clear();
            }
            if !self.jump.iter().any(|(jump, _)| *jump == sequence) {
                self.jump.push((sequence, datagram.to_vec()));
            }
            if self.jump.len() < JUMP_CONFIRM {
                return;
            }

            let jump = std::mem::take(&mut self.jump);
            let first = jump
                .iter()
                .map(|(sequence, _)| *sequence)
                .min()
                .unwrap_or(0);
            let start = first - first % 16;
            if start > next {
                self.stats.lost += (start - next) * GROUP_DATA / 16;
            }
            if start > next || self.in_msg {
                self.message_lost();
            }
            self.broken = true;
            self.groups.clear();
            self.next = Some(start);
            self.top = [0; JUMP_CONFIRM];
            for (sequence, datagram) in &jump {
                self.insert(*sequence, datagram);
            }
            self.drain(out);
            return;
        }

        self.jump.clear();
        if sequence < next {
            return;
        }
        self.insert(sequence, datagram);
        self.drain(out);
    }

    fn insert(&mut self, sequence: u64, datagram: &[u8]) {
        if !self.top.contains(&sequence)
            && let Some(index) = self.top.iter().position(|&top| sequence > top)
        {
            self.top.copy_within(index..JUMP_CONFIRM - 1, index + 1);
            self.top[index] = sequence;
        }

        let group = self.groups.entry(sequence / 16).or_default();
        let slot = if is_parity(sequence) {
            &mut group.parity
        } else {
            &mut group.data[(sequence % 16) as usize]
        };
        *slot = Some(datagram.to_vec());
    }

    fn drain(&mut self, out: &mut Vec<Result<Frame, ConduitError>>) {
        loop {
            let next = self.next.expect("set when the stream starts");
            if is_parity(next) {
                self.groups.remove(&(next / 16));
                self.next = Some(next + 1);
                continue;
            }

            let group_index = next / 16;
            let slot = (next % 16) as usize;
            let have = self
                .groups
                .get(&group_index)
                .is_some_and(|group| group.data[slot].is_some());
            if !have {
                let group = self.groups.entry(group_index).or_default();
                if group.recover() == Some(slot) {
                    self.stats.recovered += 1;
                    continue;
                }
                let past = self.top[JUMP_CONFIRM - 1];
                if past >= (group_index + 1) * 16 + REORDER || past > next + LOSS_HORIZON {
                    self.stats.lost += 1;
                    self.message_lost();
                    self.next = Some(next + 1);
                    continue;
                }
                return;
            }

            let packet = self.groups[&group_index].data[slot]
                .as_deref()
                .expect("checked above");
            self.next = Some(next + 1);
            let flags = packet[2];
            if flags & FLAG_FIRST != 0 {
                if self.in_msg {
                    self.stats.dropped_messages += u64::from(!self.broken);
                    self.broken = true;
                }
                self.msg.start();
                self.in_msg = true;
                self.broken = false;
            }
            if !self.in_msg {
                continue;
            }
            if self.msg.len() + packet.len() - HEADER > self.limits.max_data_len + 4096 {
                self.stats.dropped_messages += u64::from(!self.broken);
                self.broken = true;
                self.in_msg = false;
                self.msg.clear();
                continue;
            }
            self.msg.push(&packet[HEADER..]);
            if flags & FLAG_LAST != 0 {
                self.in_msg = false;
                self.stats.messages += 1;
                out.push(self.msg.finish(self.limits));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{FrameHeader, Kind};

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

    #[test]
    fn probe_reply_xors_with_the_key_table() {
        let request = probe(0x1122_3344);
        let reply = probe_reply(&request);

        for (index, byte) in reply.iter().enumerate() {
            assert_eq!(*byte, request[index] ^ KEY_TABLE[index]);
        }
    }

    #[test]
    fn packetize_pads_short_messages_to_a_full_group() {
        let mut seq = 0u16;
        let packets = packetize(&[0u8; 259], 1, &mut seq);

        assert_eq!(packets.len(), 16);
        assert_eq!(seq, 16);
        assert_eq!(packets[0][2] & FLAG_FIRST, FLAG_FIRST);
        assert_eq!(packets[14][2] & FLAG_LAST, FLAG_LAST);
        assert_eq!(packets[15][2], FLAG_FIRST | FLAG_LAST);
    }

    #[test]
    fn one_lost_packet_is_recovered_from_parity() {
        let original = message(4000);
        let mut seq = 0u16;
        let packets = packetize(&original, 7, &mut seq);
        let mut reassembler = UdpReassembler::new(7, Limits::DEFAULT);
        let mut frames = Vec::new();

        for (index, packet) in packets.iter().enumerate() {
            if index == 3 {
                continue;
            }
            reassembler.push(packet, &mut frames);
        }

        assert_eq!(reassembler.stats.recovered, 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].as_ref().expect("a valid frame").payload.len(),
            4000
        );
    }

    #[test]
    fn two_lost_packets_in_a_group_drop_the_message() {
        let original = message(4000);
        let mut seq = 0u16;
        let packets = packetize(&original, 7, &mut seq);
        let mut reassembler = UdpReassembler::new(7, Limits::DEFAULT);
        let mut frames = Vec::new();

        for (index, packet) in packets.iter().enumerate() {
            if index == 3 || index == 4 {
                continue;
            }
            reassembler.push(packet, &mut frames);
        }

        assert!(frames.is_empty());
        assert_eq!(reassembler.stats.recovered, 0);
    }

    #[test]
    fn a_foreign_stream_and_an_oversized_datagram_are_ignored() {
        let mut reassembler = UdpReassembler::new(7, Limits::DEFAULT);
        let mut frames = Vec::new();
        let mut seq = 0u16;
        let packets = packetize(&message(100), 8, &mut seq);
        reassembler.push(&packets[0], &mut frames);
        assert_eq!(reassembler.stats.packets, 0);

        let mut oversized = packets[0].clone();
        oversized.resize(MAX_PACKET + 1, 0);
        reassembler.push(&oversized, &mut frames);
        assert_eq!(reassembler.stats.packets, 0);
    }
}
