//! Standard padded base64, the form both the discovery device protocol and a
//! remote-input event value use.
//!
//! This is the RFC 4648 alphabet with `=` padding and no line breaks. The two
//! callers differ only in what they do with a refusal, so the codec lives here once
//! and each caller maps [`DecodeError`] to the error its own chapter documents.

/// The standard base64 alphabet.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Why a base64 text was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// The text is not a whole number of four-character blocks.
    Length,

    /// A character is outside the alphabet, or `=` appears before the padding.
    Alphabet,

    /// Padding is misplaced: more than two `=` characters, or padding in a block
    /// that is not the last.
    Padding,
}

/// Encodes bytes with the standard alphabet and `=` padding.
pub(crate) fn encode(bytes: &[u8]) -> String {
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

/// Decodes standard padded base64, refusing anything else.
pub(crate) fn decode(text: &[u8]) -> Result<Vec<u8>, DecodeError> {
    if !text.len().is_multiple_of(4) {
        return Err(DecodeError::Length);
    }

    let blocks = text.len() / 4;
    let mut out = Vec::with_capacity(blocks * 3);

    for (index, chunk) in text.as_chunks::<4>().0.iter().enumerate() {
        let last = index + 1 == blocks;
        let third = chunk[2];
        let fourth = chunk[3];

        // The first two characters are always sextets; `=` there is misplaced padding.
        if chunk[0] == b'=' || chunk[1] == b'=' {
            return Err(DecodeError::Padding);
        }

        // `=` may only close the final block, and never before the third sextet.
        if third == b'=' {
            if !last || fourth != b'=' {
                return Err(DecodeError::Padding);
            }
        } else if fourth == b'=' && !last {
            return Err(DecodeError::Padding);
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

/// Whether `text` has the shape of padded standard base64.
///
/// This is a cheap classification, not a validation: a value the shape accepts can
/// still be refused by [`decode`] when its padding is impossible. It exists because
/// a remote-input element's `u` attribute carries either an encoded event or a plain
/// endpoint address, and the plain address is never shaped like base64.
pub(crate) fn is_shaped(text: &[u8]) -> bool {
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return false;
    }

    let padding = text.iter().rev().take_while(|byte| **byte == b'=').count();

    if padding > 2 {
        return false;
    }

    text[..text.len() - padding]
        .iter()
        .all(|byte| ALPHABET.contains(byte))
}

/// The six bits one base64 character carries, or an error outside the alphabet.
fn sextet(byte: u8) -> Result<u8, DecodeError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(DecodeError::Alphabet),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_padding_case_round_trips() {
        for length in 0..=130 {
            let bytes = vec![0x5au8; length];

            assert_eq!(
                decode(encode(&bytes).as_bytes()),
                Ok(bytes),
                "length {length}"
            );
        }
    }

    #[test]
    fn the_shapes_are_the_documented_ones() {
        assert!(is_shaped(b"AwCDbT+rCq09AQ=="));
        assert!(is_shaped(b"DGEAAAAAAQAAAA=="));
        assert!(is_shaped(b"AAAA"));
        assert!(!is_shaped(b""));
        assert!(!is_shaped(b"AAA"));
        assert!(!is_shaped(b"192.0.2.10:5960"));
        assert!(!is_shaped(b"A==="));
        assert!(!is_shaped(b"AA=A"));
    }

    #[test]
    fn malformed_base64_is_refused() {
        assert_eq!(decode(b"AAA"), Err(DecodeError::Length));
        assert_eq!(decode(b"!!!!"), Err(DecodeError::Alphabet));
        assert_eq!(decode(b"=AAA"), Err(DecodeError::Padding));
        assert_eq!(decode(b"AA==AAAA"), Err(DecodeError::Padding));
        assert_eq!(decode(b"A==="), Err(DecodeError::Padding));
    }
}
