//! A string's body in both directions: escapes decoded on the way in
//! and written on the way out, from one table.

use crate::grammar::json::token as jsontoken;
use crate::{Error, ErrorKind, Result};

/// An escape that is none, at no byte yet: the caller places it.
#[cold]
fn bad(found: &'static str) -> Error {
    Error::new(ErrorKind::Syntax { expected: "an escape".into(), found: found.into(), contexts: Vec::new() })
}
use parso_format::escape::{EscapeMap, EscapeSpec};
use std::borrow::Cow;

/// The escape mappings, ONE table for both directions: (the char
/// after `\`, the plain byte it decodes to, whether the writer ever
/// emits it). `/` decodes but never encodes — the writer's canonical
/// form emits `/` raw. The read side (`unescape`) and the write side
/// (`JsonEscapeMap`) both read these rows, so the directions cannot
/// drift; `unescape_agrees_with_the_str_automaton` pins the table to
/// the Str token's own automaton transitively.
pub(crate) const SIMPLE_ESCAPES: [(u8, u8, bool); 8] = [
    (b'"', b'"', true),
    (b'\\', b'\\', true),
    (b'/', b'/', false),
    (b'b', 0x08, true),
    (b'f', 0x0c, true),
    (b'n', b'\n', true),
    (b'r', b'\r', true),
    (b't', b'\t', true),
];

/// escapee → plain byte (read side), built once at compile time.
const PLAIN: [Option<u8>; 128] = {
    let mut t = [None; 128];
    let mut k = 0;
    while k < SIMPLE_ESCAPES.len() {
        let (escapee, plain, _) = SIMPLE_ESCAPES[k];
        t[escapee as usize] = Some(plain);
        k += 1;
    }
    t
};

/// Decodes a JSON string body (without quotes); returns a borrowed
/// slice when there are no escapes, otherwise builds an owned string.
///
/// What stands between two backslashes is copied as one run, and an
/// escape is read from the bytes; pushing each plain `char` on its own was
/// what made escaped strings read slower (measured; BENCHMARKS.md history,
/// "Numbers and escapes").
pub fn unescape(raw: &str) -> Result<Cow<'_, str>> {
    match backslash(raw.as_bytes(), 0) {
        None => Ok(Cow::Borrowed(raw)),
        Some(first) => unescape_from(raw, first),
    }
}

#[cold]
#[inline(never)]
pub(crate) fn unescape_from(raw: &str, first: usize) -> Result<Cow<'_, str>> {
    let bytes = raw.as_bytes();
    let mut i = first;
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..i]);
    loop {
        // `bytes[i]` is a backslash.
        let Some(&e) = bytes.get(i + 1) else {
            return Err(bad("an escape no character has"));
        };
        if e == b'u' {
            let hi = hex4(bytes, i + 2)?;
            i += 6;
            let code = if (0xD800..0xDC00).contains(&hi) {
                // Surrogate pair: expect a low surrogate next.
                if !(bytes.get(i) == Some(&b'\\') && bytes.get(i + 1) == Some(&b'u')) {
                    return Err(bad("a leading surrogate alone"));
                }
                let lo = hex4(bytes, i + 2)?;
                i += 6;
                if !(0xDC00..0xE000).contains(&lo) {
                    return Err(bad("a leading surrogate before no trailing one"));
                }
                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
            } else if (0xDC00..0xE000).contains(&hi) {
                return Err(bad("a trailing surrogate alone"));
            } else {
                hi
            };
            out.push(char::from_u32(code).ok_or_else(|| bad("a `\\u` of no four hex digits"))?);
        } else {
            match PLAIN.get(e as usize).copied().flatten() {
                Some(p) => out.push(p as char),
                None => return Err(bad("an escape no character has")),
            }
            i += 2;
        }
        // Escapes come in runs, text written `\uXXXX` a character: the
        // next one is looked for where it most often is before anywhere.
        if bytes.get(i) == Some(&b'\\') {
            continue;
        }
        // The run up to the next escape. Both ends are ASCII's, a
        // backslash or what an escape ended with, so they are boundaries.
        match backslash(bytes, i) {
            Some(next) => {
                out.push_str(&raw[i..next]);
                i = next;
            }
            None => {
                out.push_str(&raw[i..]);
                return Ok(Cow::Owned(out));
            }
        }
    }
}

/// Where byte `n` of a string's text stands in `token`, its bytes from
/// the opening quote: the escape that made it, or itself. For an error
/// of a text with escapes, which is not a piece of the input.
#[cold]
pub(crate) fn escaped(token: &[u8], mut n: usize) -> std::ops::Range<usize> {
    let mut i = 1;
    while let Some(&b) = token.get(i).filter(|&&b| b != b'"') {
        let (wide, made) = match (b, token.get(i + 1)) {
            (b'\\', Some(b'u')) => match hex4(token, i + 2) {
                Ok(0xD800..=0xDBFF) => (12, 4),
                Ok(code) => (6, parso_format::adapt::utf8_len(code)),
                Err(_) => (6, 1),
            },
            (b'\\', _) => (2, 1),
            _ => (1, 1),
        };
        if n < made {
            return i..i + wide;
        }
        n -= made;
        i += wide;
    }
    i..i
}

/// Where the next backslash at or after `from` stands. Eight bytes at a
/// time and then one: most strings are a dozen bytes with none, which a
/// search set up for long haystacks spends longer starting than looking.
#[inline]
pub(crate) fn backslash(bytes: &[u8], from: usize) -> Option<usize> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let mut i = from;
    while let Some(chunk) = bytes.get(i..i + 8) {
        let word = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
        let x = word ^ (ONES * b'\\' as u64);
        let hit = x.wrapping_sub(ONES) & !x & HIGH;
        if hit != 0 {
            return Some(i + (hit.trailing_zeros() / 8) as usize);
        }
        i += 8;
    }
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The four hex digits of a `\u` escape at `at`.
#[inline]
fn hex4(bytes: &[u8], at: usize) -> Result<u32> {
    let Some(&[a, b, c, d]) = bytes.get(at..at + 4).and_then(|four| <&[u8; 4]>::try_from(four).ok()) else {
        return Err(bad("a `\\u` of no four hex digits"));
    };
    let (a, b, c, d) = (HEX[a as usize], HEX[b as usize], HEX[c as usize], HEX[d as usize]);
    // 255 for a byte that is no digit, so one test for the four.
    if (a | b | c | d) > 15 {
        return Err(bad("a `\\u` of no four hex digits"));
    }
    Ok((a as u32) << 12 | (b as u32) << 8 | (c as u32) << 4 | d as u32)
}

/// A hex digit's value by its byte, 255 for a byte that is none.
const HEX: [u8; 256] = {
    let mut t = [255u8; 256];
    let mut b = 0;
    while b < 256 {
        t[b] = match b as u8 {
            b'0'..=b'9' => b as u8 - b'0',
            b'a'..=b'f' => b as u8 - b'a' + 10,
            b'A'..=b'F' => b as u8 - b'A' + 10,
            _ => 255,
        };
        b += 1;
    }
    t
};

/// The Str token's escape set, as data: the derived body-exit bytes
/// (baked by `lexer!` from the token's own shape — the same needles
/// the scanner's SWAR skip watches) joined with the control characters
/// below 0x20, which the body refuses raw (RFC 8259 §7) and its skip
/// stops at too. The union is exactly the hand-written set it replaces —
/// pinned byte-for-byte by `escape_set_is_the_derived_union`.

const STR_ESCAPE: EscapeSpec<2> = EscapeSpec {
    ceiling: 0x20,
    needles: jsontoken::ESCAPE_NEEDLES_Str,
};

/// The write side of [`SIMPLE_ESCAPES`] — the decode table's inverse,
/// same rows (cold path: one call per escaped byte).
struct JsonEscapeMap;

impl EscapeMap for JsonEscapeMap {
    fn simple(&self, b: u8) -> Option<char> {
        SIMPLE_ESCAPES
            .iter()
            .find(|&&(_, plain, emit)| emit && plain == b)
            .map(|&(escapee, _, _)| escapee as char)
    }
    fn control(&self, b: u8, out: &mut String) {
        out.push_str("\\u00");
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
}

pub(crate) fn escape_into(s: &str, out: &mut String) {
    STR_ESCAPE.escape_into(s, out, &JsonEscapeMap)
}

/// A JSON string token: quote, the derived escaper, quote.
pub fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    escape_into(s, out);
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_of_an_escaped_text_is_at_the_escape_that_made_it() {
        // a, é by `\u`, a pair's four bytes, `\n`, b
        let token = br#""a\u00e9\ud83d\ude00\nb""#;
        let at: Vec<_> = (0..=10).map(|n| escaped(token, n)).collect();
        assert_eq!(at, [1..2, 2..8, 2..8, 8..20, 8..20, 8..20, 8..20, 20..22, 22..23, 23..23, 23..23]);
        assert_eq!((escaped(b"", 3), escaped(b"\"\\u00", 1)), (1..1, 7..7));
    }

    /// The derived set ≡ the hand set it replaced, byte for byte:
    /// the body-exit needles (from the token's own shape) joined
    /// with the control policy.
    #[test]
    fn escape_set_is_the_derived_union() {
        for b in 0..=255u8 {
            assert_eq!(
                STR_ESCAPE.needs(b),
                b < 0x20 || b == b'"' || b == b'\\',
                "byte {b:#04x}"
            );
        }
        assert_eq!(jsontoken::ESCAPE_NEEDLES_Str, [b'"', b'\\']);
    }

    /// The mapping table, both directions: every `emit` row escapes
    /// to `\` + escapee; `/` decodes but is NEVER emitted (the
    /// writer's canonical form keeps it raw).
    #[test]
    fn escape_table_rows_round_trip() {
        for &(escapee, plain, emit) in SIMPLE_ESCAPES.iter() {
            assert_eq!(PLAIN[escapee as usize], Some(plain));
            if emit {
                let mut out = String::new();
                escape_into(&(plain as char).to_string(), &mut out);
                assert_eq!(out, format!("\\{}", escapee as char));
            }
        }
        let mut out = String::new();
        escape_into("/", &mut out);
        assert_eq!(out, "/");
    }
}
