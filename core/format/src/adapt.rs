//! A text with where it stood: [`TextAt`], read by a format's own
//! string read, saying where in the input each byte of the text
//! stands — the escape that made it where the format read one — so an
//! error of the text, parsed further, is put back where the value is.

use crate::error::Error;
use std::borrow::Cow;
use std::ops::Range;

/// A text value and where it stood: what a type that parses a value's
/// text reads, to say where in the input a byte of the text is.
#[derive(Clone, Debug)]
pub struct TextAt<'i> {
    pub text: Cow<'i, str>,
    /// The value's bytes in the input, its quotes or its length among
    /// them; empty at its start where the format keeps no more.
    pub span: Range<usize>,
    raw: &'i [u8],
    escaped: fn(&[u8], usize) -> Range<usize>,
}

impl<'i> TextAt<'i> {
    /// A text read at `span` of the input, `raw` being the input from
    /// `span.start` on, to the value's end at least. Where the text is a
    /// piece of `raw`, each of its bytes stands where it is. Where it is
    /// not, having an escape read, `escaped` says where in `raw` its byte
    /// `n` was written: the escape that made it, one byte for one written
    /// as it is, the place the text ends for `n` its length. It is called
    /// for an error alone.
    pub fn new(text: Cow<'i, str>, span: Range<usize>, raw: &'i [u8], escaped: fn(&[u8], usize) -> Range<usize>) -> Self {
        TextAt { text, span, raw, escaped }
    }

    /// A text of a format that has no escapes: one that is not a piece
    /// of `raw` is at the whole value.
    pub fn plain(text: Cow<'i, str>, span: Range<usize>, raw: &'i [u8]) -> Self {
        TextAt::new(text, span, raw, |raw, _| 0..raw.len())
    }

    /// Where the bytes `inner` of the text stand in the input.
    #[cold]
    pub fn source(&self, inner: Range<usize>) -> Range<usize> {
        let (len, at) = (self.text.len(), self.span.start);
        let one = |n: usize| {
            let n = n.min(len);
            let inside = (self.text.as_ptr() as usize).checked_sub(self.raw.as_ptr() as usize).filter(|body| len > 0 && body + len <= self.raw.len());
            match inside {
                Some(body) => at + body + n..at + body + n + usize::from(n < len),
                None => {
                    let r = (self.escaped)(self.raw, n);
                    at + r.start..at + r.end
                }
            }
        };
        match inner.start < inner.end {
            true => one(inner.start).start..one(inner.end - 1).end,
            false => {
                let at = one(inner.start).start;
                at..at
            }
        }
    }

    /// `e`, an error of the text, as one of the input: each place it
    /// says, where it is in the input; with none, at the value whole.
    #[cold]
    pub fn place(&self, e: Error) -> Error {
        e.within(self.span.clone(), |inner| self.source(inner))
    }
}

/// How many bytes of UTF-8 the character of `code` is: what an escape's
/// `escaped` counts by.
pub fn utf8_len(code: u32) -> usize {
    char::from_u32(code).map_or(3, char::len_utf8)
}

/// [`TextAt`] of a binary format, whose text has no escapes: over its
/// `$reader`, which has `pos` and `raw_since`.
#[doc(hidden)]
#[macro_export]
macro_rules! text_at {
    ($fmt:ty, $reader:ident) => {
        impl<'i> $crate::Read<'i, $fmt> for $crate::TextAt<'i> {
            const KINDS: u16 = $crate::kind::TEXT;
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let at = cur.pos();
                let text = <::std::borrow::Cow<'i, str> as $crate::Read<'i, $fmt>>::read(cur)?;
                Ok($crate::TextAt::plain(text, at..cur.pos(), cur.raw_since(at)))
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_of_the_text_is_where_it_stands_in_the_input() {
        // A piece of the input: each byte where it is, whatever the header.
        let raw = b"\xa5hello";
        let text = TextAt::plain(Cow::Borrowed(std::str::from_utf8(&raw[1..]).unwrap()), 10..16, raw);
        assert_eq!((text.source(2..2), text.source(1..3), text.source(5..5)), (13..13, 12..14, 16..16));
        // Not one: as the format says, `\x` here four bytes for one.
        let made = TextAt::new(Cow::Owned("ab".to_string()), 10..20, b"\"\\x61b\"", |_, n| [1..5, 5..6, 6..6][n].clone());
        assert_eq!((made.source(0..1), made.source(1..1), made.source(0..2), made.source(2..2)), (11..15, 15..15, 11..16, 16..16));
        let e = made.place(Error::syntax(1, "a digit", "b"));
        assert_eq!((e.span(), e.to_string()), (Some(15..15), "syntax error at byte 15: expected a digit, found b".to_string()));
        assert_eq!(made.place(Error::custom("no")).span(), Some(10..20));
    }
}
