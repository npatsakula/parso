//! A JSON value in a line of other things: a field of a record that
//! ends itself, since JSON says where a value of it ends.

use crate::{read, Json, Read, Write};
use parso_core::lex::ByteSet;
use parso_record::{refused, Print, Scan};
use crate::Error;

/// A `T` read from the JSON that stands in a record, wherever in the
/// line it stands:
///
/// ```
/// use parso_record::{literal, space, Scan};
/// use parso_json::Inline;
///
/// // `{code} {payload} {took}ms`, as `#[derive(Scan)]` reads it.
/// let line = br#"200 {"tags":["a b","}"],"n":7} 12ms"#;
/// let mut at = 0;
/// let code = u16::scan(line, &mut at).unwrap();
/// space(line, &mut at).unwrap();
/// let Inline(payload): Inline<parso_json::Value> = Inline::scan(line, &mut at).unwrap();
/// space(line, &mut at).unwrap();
/// let took = u32::scan(line, &mut at).unwrap();
/// literal(line, &mut at, b"ms").unwrap();
/// assert_eq!((code, took, at), (200, 12, line.len()));
/// assert_eq!(parso_json::write(&payload).unwrap(), r#"{"tags":["a b","}"],"n":7}"#);
/// ```
///
/// A payload that is the last thing in its line needs none of this:
/// text to the end of the line under `#[scan(with = parso_json::read)]`
/// is the same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Inline<T>(pub T);

impl<T> std::ops::Deref for Inline<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

const SCALAR: ByteSet = ByteSet::range(b'0', b'9')
    .union(ByteSet::range(b'a', b'z'))
    .union(ByteSet::range(b'A', b'Z'))
    .union(ByteSet::single(b'-'))
    .union(ByteSet::single(b'+'))
    .union(ByteSet::single(b'.'));

/// Where the value that begins at `from` ends, by its brackets and its
/// quotes alone: what is between them is the reader's to judge. `None`
/// where the line ends first.
fn extent(input: &[u8], from: usize) -> Option<usize> {
    let string = |mut i: usize| loop {
        match input.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            b'\n' => return None,
            _ => i += 1,
        }
    };
    match input.get(from)? {
        b'"' => string(from + 1),
        b'{' | b'[' => {
            let (mut depth, mut i) = (0usize, from);
            loop {
                match input.get(i)? {
                    b'"' => i = string(i + 1)? - 1,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    b'\n' => return None,
                    _ => {}
                }
                i += 1;
            }
        }
        _ => {
            let len = input[from..].iter().position(|&b| !SCALAR.contains(b)).unwrap_or(input.len() - from);
            (len > 0).then_some(from + len)
        }
    }
}

impl<'i, T: Read<'i, Json>> Scan<'i> for Inline<T> {
    const FIRST: ByteSet = SCALAR.union(ByteSet::single(b'{')).union(ByteSet::single(b'[')).union(ByteSet::single(b'"'));
    /// A number or a word could be longer; an object, an array and a
    /// string could not, but which of them a `T` is is not known here.
    const CONTINUE: ByteSet = SCALAR;
    const WHAT: &'static str = "a JSON value";

    #[inline]
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, Error> {
        let from = *at;
        let Some(end) = extent(input, from) else {
            return Err(refused(input, from, Self::WHAT));
        };
        let Ok(text) = std::str::from_utf8(&input[from..end]) else {
            return Err(Error::syntax(from, "UTF-8 text", "bytes that are not UTF-8"));
        };
        match read::<T>(text) {
            Ok(value) => {
                *at = end;
                Ok(Inline(value))
            }
            Err(e) => Err(match e.offset() {
                Some(_) => e.shifted(from),
                None => e.with_span(from..from),
            }),
        }
    }
}

/// Written as JSON writes it, with no space in it.
impl<T: Write<Json>> Print for Inline<T> {
    /// Panics where `T`'s own `write` refuses the value, a record's
    /// writer having no error to give.
    fn print(&self, out: &mut Vec<u8>) {
        match crate::write(&self.0) {
            Ok(json) => out.extend_from_slice(json.as_bytes()),
            Err(e) => panic!("a value JSON doesn't write: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_ends_where_its_brackets_and_quotes_say() {
        let ends = |text: &str| extent(text.as_bytes(), 0);
        assert_eq!(ends(r#"{"a":[1,{"b":"]}\""}]} rest"#), Some(22));
        assert_eq!(ends(r#""a \" b" rest"#), Some(8));
        assert_eq!(ends("-12.5e+3,"), Some(8));
        assert_eq!(ends("null]"), Some(4));
        assert_eq!(ends("[]"), Some(2));
        for open in ["{\"a\":1", "[1,2\n]", "\"abc", "\"a\\", "", " 1", "}"] {
            assert_eq!(ends(open), None, "{open:?}");
        }
    }

    #[test]
    fn what_is_wrong_inside_is_said_where_it_is() {
        let mut at = 4;
        let error = Inline::<u32>::scan(b"id: [1] x", &mut at).unwrap_err();
        assert_eq!(at, 4, "nothing is taken where the value is refused");
        assert!(error.offset().unwrap() >= 4 && error.message().contains("expected a number"), "{error}");
        let mut at = 0;
        let error = Inline::<Vec<u32>>::scan(b"[1,x] y", &mut at).unwrap_err();
        assert_eq!(error.offset(), Some(3), "{error}");
        let mut at = 0;
        assert_eq!(Inline::<Vec<u32>>::scan(b"[1, 2] y", &mut at), Ok(Inline(vec![1, 2])));
        assert_eq!(at, 6);
    }
}
