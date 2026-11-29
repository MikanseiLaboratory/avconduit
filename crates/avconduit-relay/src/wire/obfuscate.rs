//! The keyless obfuscation of the discovery server's device protocol
//! (`discovery.md` §3.12).
//!
//! Advertisements and monitor subscriptions share the discovery server's port with
//! the plain finder and registration messages. Their documents are not sent as plain
//! XML: every byte is XORed with a fixed key whose index wraps at 125, the result is
//! base64-encoded with the standard alphabet and `=` padding, and the message ends
//! with the NUL every message on the port ends with (§3.8). Decoding is base64, then
//! the same XOR, then UTF-8 (§3.12).
//!
//! This is **obfuscation, not encryption**. The key is the first [`KEY_LEN`] bytes of
//! the table in `session/scramble.rs`, which is committed to this repository, so any
//! peer that wants to read or write these documents can do the same arithmetic. It separates the device protocol from the plain roles on the shared
//! port and keeps the XML from a casual reader; it proves nothing about who sent a
//! document. The authentication the documents describe elsewhere is not implemented.
//!
//! A plain message begins with `<`, which base64 never does, so the server can tell
//! the two forms apart without guessing ([`is_plain`]).

use avconduit_core::ConduitError;

use crate::session::scramble::KEY_TABLE;

/// The length of the obfuscation key (`discovery.md` §3.12).
///
/// The table is 128 bytes; the key index wraps here, so its last three bytes are
/// never reached by this obfuscation.
pub const KEY_LEN: usize = 125;

/// The standard base64 alphabet of `discovery.md` §3.12.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Whether a first message is plain XML rather than the obfuscated form.
///
/// A plain discovery message begins with `<`; base64 never does, so the two forms
/// cannot be confused (`discovery.md` §3.9, §3.12). An empty message is not plain.
pub fn is_plain(message: &[u8]) -> bool {
    message.first() == Some(&b'<')
}

/// Encodes one XML document into the obfuscated form of `discovery.md` §3.12.
///
/// The result is the base64 text the port carries, without its NUL terminator.
pub fn encode(document: &str) -> String {
    let mut bytes = document.as_bytes().to_vec();

    xor_key(&mut bytes);
    base64_encode(&bytes)
}

/// Decodes one obfuscated message of `discovery.md` §3.12 back to its XML document.
///
/// `message` is the bytes of the message without its NUL terminator.
///
/// # Errors
///
/// Returns [`ConduitError::Invalid`] when the bytes are not padded standard base64 or
/// when the decoded bytes are not UTF-8.
pub fn decode(message: &[u8]) -> Result<String, ConduitError> {
    let mut bytes = base64_decode(message)?;

    xor_key(&mut bytes);

    String::from_utf8(bytes)
        .map_err(|_| invalid("an obfuscated discovery message is not UTF-8 (discovery.md §3.12)"))
}

/// XORs every byte with the key, wrapping the key index at [`KEY_LEN`] (§3.12).
fn xor_key(bytes: &mut [u8]) {
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte ^= KEY_TABLE[index % KEY_LEN];
    }
}

/// Encodes bytes with the standard alphabet and `=` padding (§3.12).
fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);

    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied();
        let third = chunk.get(2).copied();

        out.push(char::from(ALPHABET[usize::from(first >> 2)]));
        out.push(char::from(
            ALPHABET[usize::from(((first & 0x03) << 4) | (second.unwrap_or_default() >> 4))],
        ));
        out.push(match second {
            Some(second) => char::from(
                ALPHABET[usize::from(((second & 0x0f) << 2) | (third.unwrap_or_default() >> 6))],
            ),
            None => '=',
        });
        out.push(match third {
            Some(third) => char::from(ALPHABET[usize::from(third & 0x3f)]),
            None => '=',
        });
    }

    out
}

/// Decodes padded standard base64, refusing anything else (§3.12).
fn base64_decode(text: &[u8]) -> Result<Vec<u8>, ConduitError> {
    if !text.len().is_multiple_of(4) {
        return Err(invalid(
            "an obfuscated discovery message is not padded base64 (discovery.md §3.12)",
        ));
    }

    let blocks = text.len() / 4;
    let mut out = Vec::with_capacity(blocks * 3);

    for (index, chunk) in text.as_chunks::<4>().0.iter().enumerate() {
        let last = index + 1 == blocks;
        let third = chunk[2];
        let fourth = chunk[3];

        // `=` may only close the final block, and never before the third sextet.
        if third == b'=' {
            if !last || fourth != b'=' {
                return Err(invalid(
                    "an obfuscated discovery message has misplaced base64 padding (discovery.md \
                     §3.12)",
                ));
            }
        } else if fourth == b'=' && !last {
            return Err(invalid(
                "an obfuscated discovery message has misplaced base64 padding (discovery.md \
                 §3.12)",
            ));
        }

        let first = sextet(chunk[0])?;
        let second = sextet(chunk[1])?;

        out.push((first << 2) | (second >> 4));

        if third == b'=' {
            continue;
        }

        let third = sextet(third)?;

        out.push(((second & 0x0f) << 4) | (third >> 2));

        if fourth == b'=' {
            continue;
        }

        let fourth = sextet(fourth)?;

        out.push(((third & 0x03) << 6) | fourth);
    }

    Ok(out)
}

/// The six bits one base64 character carries, or an error outside the alphabet.
fn sextet(byte: u8) -> Result<u8, ConduitError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(invalid(
            "an obfuscated discovery message is not base64 (discovery.md §3.12)",
        )),
    }
}

/// Builds an invalid-value error with a protocol citation.
fn invalid(reason: &'static str) -> ConduitError {
    ConduitError::Invalid(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes the hex bytes the known vectors are written in.
    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex digit"))
            .collect()
    }

    /// The XOR half alone, so a vector can pin it before the base64 half.
    fn xor_only(document: &[u8]) -> Vec<u8> {
        let mut bytes = document.to_vec();

        xor_key(&mut bytes);

        bytes
    }

    #[test]
    fn a_document_survives_a_round_trip() {
        // ASCII, two-, three- and four-byte UTF-8, and longer than the key so that
        // the wrap matters.
        let document = format!(
            "<source><name>Ñoño 東京 🎬</name><metadata>{}</metadata></source>",
            "A".repeat(140)
        );

        assert!(document.len() > KEY_LEN, "the wrap is not exercised");

        let encoded = encode(&document);

        assert!(!encoded.starts_with('<'), "obfuscated output is base64");
        assert_eq!(decode(encoded.as_bytes()).expect("decode"), document);
    }

    #[test]
    fn every_base64_padding_case_round_trips() {
        // Lengths 0..=130 cover all three input classes (no remainder, one byte and
        // two bytes past a three-byte group) and the key wrap past 125.
        for length in 0..=130 {
            let document = "x".repeat(length);

            assert_eq!(
                decode(encode(&document).as_bytes()).expect("decode"),
                document,
                "length {length}"
            );
        }
    }

    #[test]
    fn the_documented_short_vector_is_pinned() {
        // `<compatible/>`, the acceptance a server sends an advertisement (§3.12),
        // XORed with the first 13 key bytes and then base64-encoded. Both halves are
        // written out, so a change to either the key or the alphabet fails here.
        assert_eq!(
            xor_only(b"<compatible/>"),
            from_hex("722726c35c41dd5b525d520f70")
        );
        assert_eq!(encode("<compatible/>"), "cicmw1xB3VtSXVIPcA==");
        assert_eq!(
            decode(b"cicmw1xB3VtSXVIPcA==").expect("decode"),
            "<compatible/>"
        );
    }

    #[test]
    fn the_key_wraps_at_one_hundred_and_twenty_five() {
        // 147 bytes: the byte at index 125 is XORed with key byte 0 again, which is
        // what pins the documented `K[i mod 125]` rule.
        let document = format!("<source>{}</source>", "A".repeat(130));

        assert_eq!(document.len(), 147);
        assert_eq!(
            xor_only(document.as_bytes()),
            from_hex(concat!(
                "723726db5e43cc0c717076610f243615242a6d6111332e31332824353861202f2561022e2f2728",
                "25242f3528202d6f61182e346120332461282f6137282e2d2035282e2f612e2761352924610f",
                "0508ef6112050a612d2822242f322461203561293535317b6e6e2f24366f352a6e2f252832252a",
                "1e2d2822242f32246e0f0508ef6d61e873717076610f5958270a1e5e43354c",
            ))
        );
        assert_eq!(
            encode(&document),
            concat!(
                "cjcm215DzAxxcHZhDyQ2FSQqbWERMy4xMygkNThhIC8lYQIuLycoJSQvNSggLW9hGC40YSAzJGEoL2E3",
                "KC4tIDUoLi9hLidhNSkkYQ8FCO9hEgUKYS0oIiQvMiRhIDVhKTU1MXtubi8kNm81Km4vJSgyJSoeLSgi",
                "JC8yJG4PBQjvbWHoc3FwdmEPWVgnCh5eQzVM",
            )
        );
        assert_eq!(
            decode(encode(&document).as_bytes()).expect("decode"),
            document
        );
    }

    #[test]
    fn malformed_base64_is_refused() {
        for message in [
            // Not a whole number of four-character blocks.
            &b"cicmw1xB3VtSXVIPcA="[..],
            // Unpadded.
            b"cicmw1xB3VtSXVIPcA",
            // Outside the alphabet.
            b"!!!!",
            // Padding where a sextet belongs.
            b"=AAA",
            // Padding in the middle of the message.
            b"AA==AAAA",
        ] {
            assert!(
                decode(message).is_err(),
                "{} must be refused",
                String::from_utf8_lossy(message)
            );
        }
    }

    #[test]
    fn non_utf8_after_the_xor_is_refused() {
        // 0xb1 XOR key[0] = 0xff, which is not UTF-8.
        assert!(decode(b"sQ==").is_err());
    }

    #[test]
    fn plain_and_obfuscated_are_told_apart_by_the_first_byte() {
        assert!(is_plain(b"<query/>"));
        assert!(!is_plain(encode("<query/>").as_bytes()));
        assert!(!is_plain(b""));
    }
}
