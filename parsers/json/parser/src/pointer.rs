//! JSON Pointer (RFC 6901): `/a/0/b` names the value under the key `a`,
//! its first element, and that one's `b`.
//!
//! [`at`] reads the value a pointer names out of a document as a `T` and
//! builds nothing else: what stands before it on the way is passed over
//! by the grammar's recognizer, a key compared where it stands, and what
//! comes after it is passed over the same way, so a document the grammar
//! refuses is refused here too, wherever in it.
//!
//! ```
//! #[derive(parso_json::ReadJson, Debug, PartialEq)]
//! struct User<'a> { name: &'a str }
//!
//! let doc = r#"{"users": [{"name": "ann"}, {"name": "bo", "age": 3}], "n": 2}"#;
//! let bo: Option<User> = parso_json::at(doc, "/users/1")?;
//! assert_eq!(bo, Some(User { name: "bo" }));
//! assert_eq!(parso_json::at::<u32>(doc, "/users/1/age")?, Some(3));
//! assert_eq!(parso_json::at::<u32>(doc, "/users/7/age")?, None);
//! # Ok::<(), parso_json::Error>(())
//! ```
//!
//! [`Value::pointer`](crate::Value::pointer) is the same pointer over a
//! value already read.
//!
//! Where an object has a key twice, the pointer names the first: [`at`]
//! stops at it and does not read on to see whether another follows.

use crate::grammar::json::token as tk;
use crate::{Error, Json, Read, Reader};
use std::borrow::Cow;

/// A JSON Pointer read: its reference tokens, `~1` made `/` and `~0` `~`.
/// The empty pointer is the whole document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer<'p> {
    tokens: Vec<Cow<'p, str>>,
}

impl<'p> Pointer<'p> {
    /// `text` as a pointer: empty, or each reference token after a `/`.
    /// A `~` that is not `~0` or `~1` is refused, and so is a pointer
    /// that does not start with `/`.
    pub fn parse(text: &'p str) -> Result<Pointer<'p>, Error> {
        if text.is_empty() {
            return Ok(Pointer { tokens: Vec::new() });
        }
        let Some(rest) = text.strip_prefix('/') else {
            return Err(Error::custom(format_args!("a JSON Pointer is empty or starts with `/`, not `{text}`")));
        };
        let tokens = rest
            .split('/')
            .map(|token| {
                if !token.contains('~') {
                    return Ok(Cow::Borrowed(token));
                }
                let mut out = String::with_capacity(token.len());
                let mut chars = token.chars();
                while let Some(c) = chars.next() {
                    match (c, c == '~') {
                        (_, false) => out.push(c),
                        (_, true) => match chars.next() {
                            Some('0') => out.push('~'),
                            Some('1') => out.push('/'),
                            _ => {
                                return Err(Error::custom(format_args!(
                                    "in a JSON Pointer `~` is `~0` or `~1`, and `{text}` has another"
                                )));
                            }
                        },
                    }
                }
                Ok(Cow::Owned(out))
            })
            .collect::<Result<_, _>>()?;
        Ok(Pointer { tokens })
    }

    /// The reference tokens, unescaped.
    pub fn tokens(&self) -> impl ExactSizeIterator<Item = &str> {
        self.tokens.iter().map(|t| &**t)
    }
}

/// A reference token as an array's index: `0`, or digits not starting
/// with `0`. `-`, the element past the last, names nothing there is.
pub(crate) fn index(token: &str) -> Option<usize> {
    match token.as_bytes() {
        [b'0'] => Some(0),
        [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit) => token.parse().ok(),
        _ => None,
    }
}

/// The value `pointer` names in `input`, read as a `T`; `None` where the
/// document has nothing there. The document is read to its end and held
/// to JSON's grammar throughout; the values it passes over are built
/// into nothing.
pub fn at<'i, T: Read<'i, Json>>(input: &'i str, pointer: &str) -> Result<Option<T>, Error> {
    at_in(Reader::new(input)?, &Pointer::parse(pointer)?)
}

/// [`at`] over a reader already made: of JSONC, or under other limits.
pub fn at_in<'i, T: Read<'i, Json>>(mut cur: Reader<'i>, pointer: &Pointer<'_>) -> Result<Option<T>, Error> {
    // The containers gone into, innermost last: `true` an object.
    let mut open: Vec<bool> = Vec::with_capacity(pointer.tokens.len());
    let mut found = true;
    'walk: for token in pointer.tokens() {
        match cur.peek_raw().kind {
            tk::K_LBrace => {
                if !cur.begin_object()? {
                    found = false;
                    break 'walk;
                }
                open.push(true);
                loop {
                    let Some(key) = cur.next_key()? else {
                        open.pop();
                        found = false;
                        break 'walk;
                    };
                    if key_is(&cur, key, token)? {
                        continue 'walk;
                    }
                    cur.skip_value()?;
                }
            }
            tk::K_LBracket => {
                let Some(index) = index(token) else {
                    cur.skip_value()?;
                    found = false;
                    break 'walk;
                };
                if !cur.begin_array()? {
                    found = false;
                    break 'walk;
                }
                open.push(false);
                for _ in 0..index {
                    cur.skip_value()?;
                    if !cur.next_element()? {
                        open.pop();
                        found = false;
                        break 'walk;
                    }
                }
            }
            // A scalar has nothing in it; what is no value at all is the
            // recognizer's to refuse.
            _ => {
                cur.skip_value()?;
                found = false;
                break 'walk;
            }
        }
    }
    let value = match found {
        true => Some(cur.value::<T>().map_err(|e| cur.placed(e))?),
        false => None,
    };
    // The rest of each container gone into, innermost first.
    while let Some(object) = open.pop() {
        match object {
            true => {
                while cur.next_key()?.is_some() {
                    cur.skip_value()?;
                }
            }
            false => {
                while cur.next_element()? {
                    cur.skip_value()?;
                }
            }
        }
    }
    if let Some(t) = cur.next_token()? {
        return Err(Error::syntax(t.start, "the end of the input", "more after the value"));
    }
    Ok(value)
}

/// Whether the key token `key`, quotes and all, is `token` once its
/// escapes are read.
fn key_is(cur: &Reader<'_>, key: parso_core::lex::Spanned, token: &str) -> Result<bool, Error> {
    let raw = cur.borrow_range(key.start as u32 + 1, (key.start + key.len) as u32 - 1);
    match raw.as_bytes().contains(&b'\\') {
        false => Ok(raw == token),
        true => Ok(crate::string::unescape(raw).map_err(|e| e.with_span(key.start + 1..key.start + 1))? == token),
    }
}
