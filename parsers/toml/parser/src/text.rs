//! What a scalar's token says: a string with its quotes off and its
//! escapes read, a number. The lexer has seen the shape of each, so what
//! is refused here is what a shape can't say: a code point that is no
//! character, a number past the type.

use crate::{Error, Found};
use std::borrow::Cow;

/// A `"basic"` string's token.
pub(crate) fn basic(token: &str, at: usize) -> Result<Cow<'_, str>, Error> {
    unescape(&token[1..token.len() - 1], at + 1)
}

/// A `'literal'` string's token.
pub(crate) fn literal(token: &str) -> &str {
    &token[1..token.len() - 1]
}

/// A `"""basic"""` string over lines: a newline straight after the
/// opening quotes is not the string's.
pub(crate) fn lines(token: &str, at: usize) -> Result<Cow<'_, str>, Error> {
    let body = first_line_off(&token[3..token.len() - 3]);
    unescape(body, at + (token.len() - 3 - body.len()))
}

/// A `'''literal'''` string over lines.
pub(crate) fn raw_lines(token: &str) -> &str {
    first_line_off(&token[3..token.len() - 3])
}

fn first_line_off(body: &str) -> &str {
    body.strip_prefix("\r\n").or_else(|| body.strip_prefix('\n')).unwrap_or(body)
}

/// A basic string's text, borrowed where it has no escape in it.
fn unescape(body: &str, at: usize) -> Result<Cow<'_, str>, Error> {
    let Some(first) = body.find('\\') else {
        return Ok(Cow::Borrowed(body));
    };
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    let mut next = Some(first);
    while let Some(slash) = next {
        out.push_str(&body[from..slash]);
        let bytes = body.as_bytes();
        let hex = |digits: usize| -> Result<char, Error> {
            let code = u32::from_str_radix(&body[slash + 2..slash + 2 + digits], 16).expect("hex digits by the lexer");
            char::from_u32(code)
                .ok_or_else(|| Error::syntax(at + slash, "a character's code", Found::Text(body[slash..slash + 2 + digits].to_string())))
        };
        let (c, len) = match bytes[slash + 1] {
            b'b' => ('\u{8}', 2),
            b't' => ('\t', 2),
            b'n' => ('\n', 2),
            b'f' => ('\u{c}', 2),
            b'r' => ('\r', 2),
            b'e' => ('\u{1b}', 2),
            b'"' => ('"', 2),
            b'\\' => ('\\', 2),
            b'x' => (hex(2)?, 4),
            b'u' => (hex(4)?, 6),
            b'U' => (hex(8)?, 10),
            // A backslash that ends a line: the line's end and the white
            // space after it, lines included, are not the string's.
            _ => {
                let rest = body[slash + 1..].trim_start_matches([' ', '\t', '\n', '\r']);
                from = body.len() - rest.len();
                next = rest.find('\\').map(|i| from + i);
                continue;
            }
        };
        out.push(c);
        from = slash + len;
        next = body[from..].find('\\').map(|i| from + i);
    }
    out.push_str(&body[from..]);
    Ok(Cow::Owned(out))
}

/// Where byte `n` of a string's text stands in `raw`, the input from
/// its opening quote: the escape that made it, or itself; past the line
/// a `"""` opens on and what a backslash at a line's end takes away.
/// For an error of a text with escapes, which is not a piece of the input.
#[cold]
pub(crate) fn escaped(raw: &[u8], mut n: usize) -> std::ops::Range<usize> {
    let quote = raw.first().copied().unwrap_or(b'"');
    let mut i = match raw.get(1..3) == Some(&[quote, quote][..]) {
        true => 3 + match raw.get(3..5) {
            Some(b"\r\n") => 2,
            Some([b'\n', _]) => 1,
            _ => 0,
        },
        false => 1,
    };
    while let Some(&b) = raw.get(i) {
        let hex = |digits: usize| {
            let code = raw.get(i + 2..i + 2 + digits).and_then(|h| u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
            (2 + digits, parso_format::adapt::utf8_len(code.unwrap_or(0)))
        };
        let (wide, made) = match (b, raw.get(i + 1)) {
            (b'\\', Some(b'x')) if quote == b'"' => hex(2),
            (b'\\', Some(b'u')) if quote == b'"' => hex(4),
            (b'\\', Some(b'U')) if quote == b'"' => hex(8),
            (b'\\', Some(b' ' | b'\t' | b'\n' | b'\r')) if quote == b'"' => {
                (1 + raw[i + 1..].iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r')).count(), 0)
            }
            (b'\\', Some(_)) if quote == b'"' => (2, 1),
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

/// An integer's token: decimal with a sign or none, or `0x`, `0o`, `0b`,
/// `_` between digits.
pub(crate) fn integer(token: &str, at: usize) -> Result<i64, Error> {
    let bytes = token.as_bytes();
    if bytes.len() <= 19 {
        let (negative, rest) = match bytes {
            [b'-', rest @ ..] => (true, rest),
            [b'+', rest @ ..] => (false, rest),
            _ => (false, bytes),
        };
        if !rest.is_empty() && rest.len() <= 18 && rest.iter().all(|b| b.is_ascii_digit()) {
            let mut n = 0i64;
            for &b in rest {
                n = n * 10 + i64::from(b - b'0');
            }
            return Ok(if negative { -n } else { n });
        }
    }
    let (negative, digits, radix) = match bytes {
        [b'0', b'x', ..] => (false, &token[2..], 16),
        [b'0', b'o', ..] => (false, &token[2..], 8),
        [b'0', b'b', ..] => (false, &token[2..], 2),
        [b'-', ..] => (true, &token[1..], 10),
        [b'+', ..] => (false, &token[1..], 10),
        _ => (false, token, 10),
    };
    // Counted down, since the least `i64` has no positive twin.
    let mut n = 0i64;
    for b in digits.bytes().filter(|&b| b != b'_') {
        let digit = match b {
            b'0'..=b'9' => i64::from(b - b'0'),
            b'a'..=b'f' => i64::from(b - b'a' + 10),
            b'A'..=b'F' => i64::from(b - b'A' + 10),
            _ => unreachable!("digits by the lexer"),
        };
        n = match n.checked_mul(radix as i64).and_then(|n| n.checked_sub(digit)) {
            Some(n) => n,
            None => return Err(Error::range(at, token, "a 64-bit integer")),
        };
    }
    match negative {
        true => Ok(n),
        false => n.checked_neg().ok_or_else(|| Error::range(at, token, "a 64-bit integer")),
    }
}

/// A float's token, `inf` and `nan` among them; one written in digits
/// that is past the type is refused, and not `inf`.
pub(crate) fn float(token: &str, at: usize) -> Result<f64, Error> {
    let bytes = token.as_bytes();
    let parsed: f64 = if !bytes.contains(&b'_') {
        token.parse()
    } else if bytes.len() <= 64 {
        let mut buf = [0u8; 64];
        let mut n = 0;
        for &b in bytes {
            if b != b'_' {
                buf[n] = b;
                n += 1;
            }
        }
        std::str::from_utf8(&buf[..n]).expect("ASCII float by the lexer").parse()
    } else {
        token.replace('_', "").parse()
    }
    .expect("a float by the lexer");
    match parsed.is_infinite() && !token.ends_with("inf") {
        true => Err(Error::range(at, token, "a 64-bit float")),
        false => Ok(parsed),
    }
}

#[cfg(test)]
mod tests {
    use super::escaped;

    #[test]
    fn a_byte_of_an_escaped_text_is_at_the_escape_that_made_it() {
        let at = |raw: &str, n| escaped(raw.as_bytes(), n);
        assert_eq!((at(r#""a\u00e9\tb" # c"#, 1), at(r#""a\u00e9\tb""#, 2), at(r#""a\u00e9\tb""#, 3), at(r#""a\u00e9\tb""#, 4)), (2..8, 2..8, 8..10, 10..11));
        assert_eq!((at(r#""\U0001F600b""#, 3), at(r#""\x41b""#, 1), at("'a\\tb'", 2)), (1..11, 5..6, 3..4));
        // The line `"""` opens on is not the text's, nor what `\` at a line's end takes.
        assert_eq!((at("\"\"\"\r\na\\\n   \\tb\"\"\"", 0), at("\"\"\"\na\\\n   \\tb\"\"\"", 1), at("\"\"\"\na\\\n   \\tb\"\"\"", 2)), (5..6, 10..12, 12..13));
        assert_eq!((at("'''\na\\b'''", 2), at("", 0), at("\"\\", 4)), (6..7, 1..1, 2..2));
    }
}
