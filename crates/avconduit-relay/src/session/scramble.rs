//! The two keyless body scrambles of `docs/protocol/control.md` §3.4.
//!
//! A frame header's high bit says whether the body was scrambled. Which scheme
//! applies to the extension header is a function of the message kind and the
//! framing version; whether the payload is scrambled at all is a function of the
//! version alone (§3.4):
//!
//! | Frame | version | Scheme on the extension header | Payload scrambled |
//! |---|---|---|---|
//! | control (kind 1) | 2 | A | yes |
//! | metadata (kind 3) | 2 | B | yes |
//! | video (kind 7) | 0 | B | no |
//! | audio (kind 5) | 1 | B | no |
//!
//! Scheme A carries one state across the extension header and then the payload,
//! processing each buffer in eight-byte little-endian words with the last word
//! zero-padded. Scheme B processes the extension header and the payload
//! independently from the same seed, each with its own length in the mask, and
//! only complete eight-byte words go through the multiply-add chain.
//!
//! The three known-good frames in §3.5 are reproduced byte for byte by the tests
//! at the bottom of this file.

use crate::wire::Kind;

/// The 128-byte key table of §3.4.
///
/// Only the first 125 bytes are reachable through the discovery server's
/// obfuscation, but a frame's length can reach all 128 entries here. The order is
/// the order printed in §3.4, sixteen bytes per row.
pub(crate) const KEY_TABLE: [u8; 128] = [
    0x4e, 0x44, 0x49, 0xae, 0x2c, 0x20, 0xa9, 0x32, 0x30, 0x31, 0x37, 0x20, 0x4e, 0x65, 0x77, 0x54,
    0x65, 0x6b, 0x2c, 0x20, 0x50, 0x72, 0x6f, 0x70, 0x72, 0x69, 0x65, 0x74, 0x79, 0x20, 0x61, 0x6e,
    0x64, 0x20, 0x43, 0x6f, 0x6e, 0x66, 0x69, 0x64, 0x65, 0x6e, 0x74, 0x69, 0x61, 0x6c, 0x2e, 0x20,
    0x59, 0x6f, 0x75, 0x20, 0x61, 0x72, 0x65, 0x20, 0x69, 0x6e, 0x20, 0x76, 0x69, 0x6f, 0x6c, 0x61,
    0x74, 0x69, 0x6f, 0x6e, 0x20, 0x6f, 0x66, 0x20, 0x74, 0x68, 0x65, 0x20, 0x4e, 0x44, 0x49, 0xae,
    0x20, 0x53, 0x44, 0x4b, 0x20, 0x6c, 0x69, 0x63, 0x65, 0x6e, 0x73, 0x65, 0x20, 0x61, 0x74, 0x20,
    0x68, 0x74, 0x74, 0x70, 0x3a, 0x2f, 0x2f, 0x6e, 0x65, 0x77, 0x2e, 0x74, 0x6b, 0x2f, 0x6e, 0x64,
    0x69, 0x73, 0x64, 0x6b, 0x5f, 0x6c, 0x69, 0x63, 0x65, 0x6e, 0x73, 0x65, 0x2f, 0x00, 0x00, 0x00,
];

/// Scheme A's first initialiser (§3.4, §5.2).
const SCHEME_A_INIT_0: u64 = 0xB711_674B_D24F_4B24;

/// Scheme A's second initialiser (§3.4, §5.2).
const SCHEME_A_INIT_1: u64 = 0xB080_D84F_1FE3_BF44;

/// Scheme B's multiplier (§3.4, §5.2).
const SCHEME_B_MULTIPLIER: u64 = 0x9E37_79B9_7F4A_7C15;

/// Scheme B's inverse multiplier, satisfying `G · G_INV = 1` modulo 2^64 (§3.4, §5.2).
const SCHEME_B_INVERSE: u64 = 0xF1DE_83E1_9937_733D;

/// Scheme B's additive constant (§3.4, §5.2).
const SCHEME_B_CONSTANT: u64 = 0xC42B_D7DE_E627_0F1B;

/// Scrambles a body in place for sending.
///
/// `payload` is left untouched for every version other than 2, which is what the
/// media frames of `transport.md` §3.1 rely on.
pub(crate) fn scramble(kind: Kind, version: u16, header: &mut [u8], payload: &mut [u8]) {
    apply(kind, version, header, Some(payload), 0, false);
}

/// Descrambles a body in place after reading it.
pub(crate) fn descramble(kind: Kind, version: u16, header: &mut [u8], payload: &mut [u8]) {
    apply(kind, version, header, Some(payload), 0, true);
}

/// Scrambles an extension header when the payload is known but is not scrambled.
///
/// This is the version-0 media case of `transport.md` §3.1: the seed still
/// depends on the payload's length, so the length has to be passed separately.
pub(crate) fn scramble_header(kind: Kind, version: u16, header: &mut [u8], payload_len: usize) {
    apply(kind, version, header, None, payload_len, false);
}

/// Applies the scheme selected by §3.4.
///
/// `payload` is `None` only when the caller guarantees that the payload is not
/// scrambled; its length is then taken from `declared_payload_len`. When it is
/// `Some`, the payload's own length is authoritative.
fn apply(
    kind: Kind,
    version: u16,
    header: &mut [u8],
    payload: Option<&mut [u8]>,
    declared_payload_len: usize,
    descramble: bool,
) {
    let payload_len = payload
        .as_ref()
        .map_or(declared_payload_len, |buffer| buffer.len());
    let seed = (header.len().wrapping_add(payload_len) as u64) & 0xFFFF_FFFF;

    if uses_scheme_b(kind, version) {
        transform_b(header, seed, descramble);

        if payload_is_scrambled(version)
            && let Some(buffer) = payload
        {
            transform_b(buffer, seed, descramble);
        }
    } else {
        let mut state = SchemeA::from_seed(seed);

        state.transform(header, descramble);

        if payload_is_scrambled(version)
            && let Some(buffer) = payload
        {
            state.transform(buffer, descramble);
        }
    }
}

/// The scheme-selection rule of §3.4, stated as the reference code states it.
fn uses_scheme_b(kind: Kind, version: u16) -> bool {
    let kind = kind.code();

    if version == 1 || version == 2 {
        kind > 2
    } else if version == 0 {
        kind > 3
    } else {
        false
    }
}

/// The payload is scrambled only when the framing version is 2 (§3.4).
fn payload_is_scrambled(version: u16) -> bool {
    version == 2
}

/// Scheme A's generator state (§3.4).
///
/// The recurrence only ever needs `s0` in the first half of the key, `x XOR (x >> 17)`
/// with `x = s0 XOR (s0 << 23)`, and the two state words are not independent: `s0` is
/// the previous `s1`. So the state carries that first half instead of `s0`, computed
/// one word ahead while the previous word's output is written. The dependency chain of
/// a word is then `s1 -> key -> next s1`, without waiting for the shift/XOR tree that
/// produces the next word's first half.
struct SchemeA {
    /// The second state word, `s1` of the last word processed.
    s1: u64,
    /// The first half of the next word's key: `F(s0)`, with `s0` the previous `s1`.
    pre: u64,
}

impl SchemeA {
    /// Expands the frame seed to 64 bits and initialises both words (§3.4).
    fn from_seed(seed: u64) -> Self {
        let expanded = (seed << 32) | seed;

        Self {
            s1: expanded ^ SCHEME_A_INIT_1,
            pre: scheme_a_pre(expanded ^ SCHEME_A_INIT_0),
        }
    }

    /// Processes one buffer in eight-byte words, the last one zero-padded.
    fn transform(&mut self, buffer: &mut [u8], descramble: bool) {
        let (words, tail) = buffer.as_chunks_mut::<8>();

        // The direction picks which word feeds the second state update, so it is a
        // compile-time choice: one word loop per direction, no branch in the chain.
        // Neither the direction nor the padding lets two words be independent — the
        // next state is a function of the current one in both directions — so the
        // chain is serial; what the state carries is chosen to keep that chain as
        // short as the recurrence allows (see [`SchemeA`]).
        if descramble {
            self.transform_words::<true>(words, tail);
        } else {
            self.transform_words::<false>(words, tail);
        }
    }

    /// The word loop, with the tail that is shorter than a word handled once.
    ///
    /// Whole words are read and written as `u64`s straight out of the buffer, so the
    /// eight bytes of a word never pass through a stack array on the hot path.
    fn transform_words<const DESCRAMBLE: bool>(&mut self, words: &mut [[u8; 8]], tail: &mut [u8]) {
        let mut s1 = self.s1;
        let mut pre = self.pre;

        for word in words.iter_mut() {
            let input = u64::from_le_bytes(*word);
            let (output, next_s1, next_pre) = scheme_a_step::<DESCRAMBLE>(s1, pre, input);

            *word = output.to_le_bytes();
            s1 = next_s1;
            pre = next_pre;
        }

        if !tail.is_empty() {
            // §3.4 pads the last word with zeroes and only the real bytes are stored
            // back, so the padding cannot leak into the next buffer of the frame.
            let mut padded = [0u8; 8];

            padded[..tail.len()].copy_from_slice(tail);

            let (output, next_s1, next_pre) =
                scheme_a_step::<DESCRAMBLE>(s1, pre, u64::from_le_bytes(padded));

            tail.copy_from_slice(&output.to_le_bytes()[..tail.len()]);
            s1 = next_s1;
            pre = next_pre;
        }

        self.s1 = s1;
        self.pre = pre;
    }
}

/// The first half of scheme A's key, `F(s0) = x XOR (x >> 17)` with `x = s0 XOR (s0 << 23)`.
///
/// The second half is `G(s1) = s1 XOR (s1 >> 26)`, and the key word is the sum of the
/// two. Splitting the tree here is what lets [`SchemeA`] compute it a word ahead.
#[inline(always)]
fn scheme_a_pre(s0: u64) -> u64 {
    let x = s0 ^ (s0 << 23);

    x ^ (x >> 17)
}

/// One step of scheme A's generator: the output word, the next `s1`, and the next `pre`.
///
/// The recurrence is `out[i] = in[i] ^ (F(s0) + G(s1))` with `(s0, s1)` advancing on
/// every word; scrambling feeds `in[i]` back into the second state word and
/// descrambling feeds the plaintext it recovered, which is the only difference between
/// the two directions.
///
/// `next` is written in the order that keeps the loop-carried chain short: XOR is
/// associative, so `next` is the same word either way, but combining the two parts
/// that are already available before the last XOR lets the next word start earlier.
/// For descrambling the plaintext is `t XOR key` with `key = t + s1`, so writing the
/// update as `(t XOR in) XOR key` does the same for the recovered word.
#[inline(always)]
fn scheme_a_step<const DESCRAMBLE: bool>(s1: u64, pre: u64, input: u64) -> (u64, u64, u64) {
    let g = s1 ^ (s1 >> 26);
    let t = pre ^ g;
    let key = t.wrapping_add(s1);

    let output = input ^ key;
    let next = if DESCRAMBLE {
        (t ^ input) ^ key
    } else {
        t ^ input
    };

    (output, next, scheme_a_pre(s1))
}

/// Scheme B's table XOR followed by the multiply-add-xor chain (§3.4).
///
/// Scrambling applies the table XOR first and the chain second; descrambling must
/// invert them in the opposite order.
///
/// The two directions differ in more than the inverse: §3.4 makes the next state the
/// cipher word's low 32 bits. Descrambling's cipher word is the one it just read, so
/// every word's mask is known from the buffer and the loop runs at the buffer's
/// throughput. Scrambling's cipher word is the one it just produced, so the multiply,
/// the add and the XOR are a genuine serial chain of five cycles per word; that is the
/// floor for the recurrence, not a property of the loop, and it explains the asymmetry
/// between the two timings in the benchmark.
fn transform_b(buffer: &mut [u8], seed: u64, descramble: bool) {
    if buffer.is_empty() {
        return;
    }

    let length = buffer.len();

    if !descramble {
        xor_key_table(buffer);
    }

    // `mask(s, len) = ((s · G) · len) + C1`, and the second product is the same for
    // every word, so it is hoisted out of the chain.
    let scale = SCHEME_B_MULTIPLIER.wrapping_mul(length as u64);
    let mut state = seed;

    for chunk in buffer.as_chunks_mut::<8>().0 {
        let word = u64::from_le_bytes(*chunk);
        let mask = state.wrapping_mul(scale).wrapping_add(SCHEME_B_CONSTANT);

        // §3.4: the next state is the cipher word's low 32 bits. Scrambling chains
        // on what it just produced; descrambling chains on what it just read.
        let (output, next) = if descramble {
            (
                (word ^ mask)
                    .wrapping_sub(SCHEME_B_CONSTANT)
                    .wrapping_mul(SCHEME_B_INVERSE),
                word,
            )
        } else {
            let cipher = word
                .wrapping_mul(SCHEME_B_MULTIPLIER)
                .wrapping_add(SCHEME_B_CONSTANT)
                ^ mask;

            (cipher, cipher)
        };

        state = next & 0xFFFF_FFFF;

        *chunk = output.to_le_bytes();
    }

    if descramble {
        xor_key_table(buffer);
    }
}

/// XORs the first `min(len, 128)` bytes with the key table (§3.4).
fn xor_key_table(buffer: &mut [u8]) {
    for (byte, &key) in buffer.iter_mut().zip(KEY_TABLE.iter()) {
        *byte ^= key;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::FrameHeader;

    /// Decodes the hex bytes printed in §3.5.
    fn decode_hex(text: &str) -> Vec<u8> {
        let digits: String = text
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();

        (0..digits.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&digits[index..index + 2], 16).expect("hex digit"))
            .collect()
    }

    /// Checks one §3.5 vector in both directions.
    fn check_vector(kind: Kind, version: u16, header: &[u8], payload: &[u8], wire_hex: &str) {
        let expected = decode_hex(wire_hex);

        let frame_header = FrameHeader {
            kind,
            version,
            scrambled: true,
            header_len: u32::try_from(header.len()).expect("header length"),
            data_len: u32::try_from(payload.len()).expect("payload length"),
        };

        let mut scrambled = frame_header.encode().to_vec();
        let mut scrambled_header = header.to_vec();
        let mut scrambled_payload = payload.to_vec();

        scramble(kind, version, &mut scrambled_header, &mut scrambled_payload);
        scrambled.extend_from_slice(&scrambled_header);
        scrambled.extend_from_slice(&scrambled_payload);

        assert_eq!(scrambled, expected, "scrambled bytes");

        let header_end = 12 + header.len();
        let mut plain_header = expected[12..header_end].to_vec();
        let mut plain_payload = expected[header_end..].to_vec();

        descramble(kind, version, &mut plain_header, &mut plain_payload);

        assert_eq!(plain_header, header, "descrambled extension header");
        assert_eq!(plain_payload, payload, "descrambled payload");
    }

    #[test]
    fn vector_1_scheme_a_control_frame() {
        // Kind 1 / version 2, timecode 0, the identify document for `SND (LAB)`.
        let mut document = crate::session::xml::identify("SND (LAB)").into_bytes();
        document.push(0);

        check_vector(
            Kind::Control,
            2,
            &0i64.to_le_bytes(),
            &document,
            "018002000800000021000000ed065d6b17747967b2693e7dcbe61489f6c57f392a050cef3bd026c10fee40916aea819fd891bdf4db",
        );
    }

    #[test]
    fn vector_2_scheme_b_metadata_frame() {
        // Kind 3 / version 2, timecode i64::MAX, `<lab_reply/>`.
        check_vector(
            Kind::Metadata,
            2,
            &i64::MAX.to_le_bytes(),
            b"<lab_reply/>\x00",
            "03800200080000000d000000434c30423b98b22ef5f968f3ff1814725c48181e4e",
        );
    }

    #[test]
    fn vector_3_scheme_b_metadata_frame() {
        // Kind 3 / version 2, timecode 0, `<lab_meta n="90">hello</lab_meta>`.
        check_vector(
            Kind::Metadata,
            2,
            &0i64.to_le_bytes(),
            b"<lab_meta n=\"90\">hello</lab_meta>\x00",
            "0380020008000000220000002a9b22e8368f04df4aac5ea6c8834abfbff39c2194aeb62b43005604da24431e68709aee3639c0705a20",
        );
    }

    #[test]
    fn a_version_zero_payload_is_left_alone() {
        // Media frames use scheme B on the extension header and never scramble the
        // payload (transport.md §3.1).
        let mut header = [0x11u8; 57];
        let original_header = header;
        let mut payload = b"coded picture bytes".to_vec();
        let original_payload = payload.clone();

        scramble(Kind::Video, 0, &mut header, &mut payload);

        assert_ne!(header, original_header);
        assert_eq!(payload, original_payload);

        descramble(Kind::Video, 0, &mut header, &mut payload);

        assert_eq!(header, original_header);
        assert_eq!(payload, original_payload);
    }

    #[test]
    fn scrambling_is_its_own_inverse() {
        // §3.4's caveat: a scheme-A frame whose extension header is not a multiple
        // of eight must not carry a scrambled payload, because the descrambler's
        // state then diverges from the scrambler's. Text frames this side sends
        // always use the eight-byte timecode header, so the scheme-A case is tested
        // with one; the other cases are scheme B or carry a plaintext payload.
        for (kind, version, header_len) in [
            (Kind::Control, 2, 8),
            (Kind::Metadata, 2, 57),
            (Kind::Video, 0, 57),
            (Kind::Audio, 0, 57),
            (Kind::Control, 0, 57),
        ] {
            let mut header = vec![0x5Au8; header_len];
            let mut payload = vec![0xA5u8; 129];
            let original_header = header.clone();
            let original_payload = payload.clone();

            scramble(kind, version, &mut header, &mut payload);

            if version != 2 {
                assert_eq!(payload, original_payload, "version {version} payload");
            }

            descramble(kind, version, &mut header, &mut payload);

            assert_eq!(header, original_header, "kind {} header", kind.code());
            assert_eq!(payload, original_payload, "kind {} payload", kind.code());
        }
    }

    #[test]
    fn scramble_header_matches_the_full_frame() {
        let mut with_payload = [0x22u8; 57];
        let mut header_only = with_payload;
        let payload_len = 1000;

        scramble_header(Kind::Video, 0, &mut header_only, payload_len);

        // The same seed has to come out when a payload of that length is present but
        // not scrambled.
        let mut payload = vec![0u8; payload_len];
        scramble(Kind::Video, 0, &mut with_payload, &mut payload);

        assert_eq!(header_only, with_payload);
    }

    #[test]
    fn a_video_extension_header_round_trips() {
        use crate::wire::{Field, Layout, PictureHeader};

        let header = PictureHeader {
            layout: Layout::Shq2,
            width: 64,
            height: 16,
            fps_numerator: 30_000,
            fps_denominator: 1001,
            display_aspect: 1.778,
            field: Field::Progressive,
            stream: 1,
            timecode: 0,
            timestamp: 0,
            metadata: String::new(),
        };

        let original = header.encode();
        let mut scrambled = original.clone();
        let mut payload = vec![0xC6, 0x40, 0x00];

        scramble_header(Kind::Video, 0, &mut scrambled, payload.len());

        let mut plain = scrambled;
        descramble(Kind::Video, 0, &mut plain, &mut payload);

        assert_eq!(plain, original);
        assert_eq!(PictureHeader::parse(&plain).expect("header").width, 64);
    }

    #[test]
    fn scheme_selection_follows_the_documented_table() {
        assert!(!uses_scheme_b(Kind::Control, 2));
        assert!(uses_scheme_b(Kind::Metadata, 2));
        assert!(uses_scheme_b(Kind::Video, 0));
        assert!(uses_scheme_b(Kind::Audio, 0));
        assert!(!uses_scheme_b(Kind::Control, 0));
        assert!(!uses_scheme_b(Kind::Control, 7));
        assert!(payload_is_scrambled(2));
        assert!(!payload_is_scrambled(0));
        assert!(!payload_is_scrambled(1));
    }

    /// One word of §3.4's scheme-A recurrence, written out exactly as the document
    /// states it: two state words, no precomputation and no reassociation.
    fn reference_word(s0: &mut u64, s1: &mut u64, input: u64, descramble: bool) -> u64 {
        let x = *s0 ^ (*s0 << 23);
        let t = x ^ *s1 ^ (x >> 17) ^ (*s1 >> 26);
        let key = t.wrapping_add(*s1);
        let output = input ^ key;
        let recovered = if descramble { key } else { 0 };

        *s0 = *s1;
        *s1 = t ^ input ^ recovered;

        output
    }

    /// The plain recurrence over one buffer, tail padded as §3.4 says.
    fn reference_buffer(s0: &mut u64, s1: &mut u64, buffer: &mut [u8], descramble: bool) {
        let (words, tail) = buffer.as_chunks_mut::<8>();

        for word in words {
            let output = reference_word(s0, s1, u64::from_le_bytes(*word), descramble);

            *word = output.to_le_bytes();
        }

        if !tail.is_empty() {
            let mut padded = [0u8; 8];

            padded[..tail.len()].copy_from_slice(tail);

            let output = reference_word(s0, s1, u64::from_le_bytes(padded), descramble);

            tail.copy_from_slice(&output.to_le_bytes()[..tail.len()]);
        }
    }

    /// The state [`SchemeA`] carries must produce exactly the plain recurrence's bytes,
    /// over every short length and across the two buffers of a frame.
    ///
    /// The known-good frames above pin one frame each; this pins the whole length
    /// space, including the empty header and lengths that are not a multiple of eight
    /// for both buffers.
    #[test]
    fn the_pipelined_state_matches_the_plain_recurrence() {
        let mut noise = 0x9E37_79B9u32;
        let mut sample = move || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            (noise >> 24) as u8
        };

        for header_len in [0usize, 1, 7, 8, 9, 15, 16, 57] {
            for payload_len in [0usize, 1, 2, 7, 8, 9, 15, 16, 63, 65, 129, 256] {
                for descramble in [false, true] {
                    let mut header: Vec<u8> = (0..header_len).map(|_| sample()).collect();
                    let mut payload: Vec<u8> = (0..payload_len).map(|_| sample()).collect();
                    let mut expected_header = header.clone();
                    let mut expected_payload = payload.clone();

                    let seed = (header_len + payload_len) as u64 & 0xFFFF_FFFF;
                    let expanded = (seed << 32) | seed;
                    let mut s0 = expanded ^ SCHEME_A_INIT_0;
                    let mut s1 = expanded ^ SCHEME_A_INIT_1;

                    reference_buffer(&mut s0, &mut s1, &mut expected_header, descramble);
                    reference_buffer(&mut s0, &mut s1, &mut expected_payload, descramble);

                    let mut state = SchemeA::from_seed(seed);

                    state.transform(&mut header, descramble);
                    state.transform(&mut payload, descramble);

                    assert_eq!(
                        header, expected_header,
                        "header {header_len}, payload {payload_len}, descramble {descramble}"
                    );
                    assert_eq!(
                        payload, expected_payload,
                        "payload {header_len}/{payload_len}, descramble {descramble}"
                    );
                }
            }
        }
    }
}
