//! What a scalar's token says: a string with its quotes off and its
//! escapes read, a number. The lexer has seen the shape of each, so what
//! is refused here is what a shape can't say: a code point that is no
//! character, a number past the type.

use crate::Error;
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
                .ok_or_else(|| Error::at(at + slash, format!("`{}` is no character", &body[slash..slash + 2 + digits])))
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

/// An integer's token: decimal with a sign or none, or `0x`, `0o`, `0b`,
/// `_` between digits.
pub(crate) fn integer(token: &str, at: usize) -> Result<i64, Error> {
    let (negative, digits, radix) = match token.as_bytes() {
        [b'0', b'x', ..] => (false, &token[2..], 16),
        [b'0', b'o', ..] => (false, &token[2..], 8),
        [b'0', b'b', ..] => (false, &token[2..], 2),
        [b'-', ..] => (true, &token[1..], 10),
        [b'+', ..] => (false, &token[1..], 10),
        _ => (false, token, 10),
    };
    // Counted down, since the least `i64` has no positive twin.
    let mut n = 0i64;
    for digit in digits.bytes().filter(|&b| b != b'_') {
        let digit = (digit as char).to_digit(radix).expect("digits by the lexer") as i64;
        n = match n.checked_mul(radix as i64).and_then(|n| n.checked_sub(digit)) {
            Some(n) => n,
            None => return Err(Error::at(at, format!("{token} does not fit a 64-bit integer"))),
        };
    }
    match negative {
        true => Ok(n),
        false => n.checked_neg().ok_or_else(|| Error::at(at, format!("{token} does not fit a 64-bit integer"))),
    }
}

/// A float's token, `inf` and `nan` among them; one written in digits
/// that is past the type is refused, and not `inf`.
pub(crate) fn float(token: &str, at: usize) -> Result<f64, Error> {
    let parsed: f64 = match token.contains('_') {
        true => token.replace('_', "").parse(),
        false => token.parse(),
    }
    .expect("a float by the lexer");
    match parsed.is_infinite() && !token.ends_with("inf") {
        true => Err(Error::at(at, format!("{token} does not fit a 64-bit float"))),
        false => Ok(parsed),
    }
}
