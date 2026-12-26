//! Adapters: a field read and written as another type says, `as = A`,
//! where its own type has no `Read` and `Write` and may be given none,
//! being another crate's. An adapter is a type, [`ReadAs`] and
//! [`WriteAs`] of the field's, generic over the format, so one is
//! written once; and `Option`, `Vec`, `Box` and the maps of an adapter
//! are the adapters of those of its type, `as = Vec<Option<Text<Rfc3339>>>`.
//! [`ReadAs`] says the kinds of value the adapter reads and writes and
//! the language of text it reads, as a type's `Read` does, so an
//! untagged enum's order check holds a field's adapter by them.
//!
//! What most adapters are is a text parsed: [`Text<P>`] of a
//! [`TextAdapter`], whose error is said where in the input the text's
//! byte it is about stands, escapes and all, by [`TextAt`].

use crate::error::Error;
use crate::{kind, Format, Read, Write};
use crate::lang::Lang;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::hash::{BuildHasher, Hash};
use std::marker::PhantomData;
use std::ops::Range;

/// The adapter `Self` reading a `T` in the format `F`.
#[diagnostic::on_unimplemented(message = "`{Self}` is no adapter that reads a `{T}` as {F}", note = "`as = A` takes a type `A: ReadAs<'_, F, T>` of the field's type `T`: `Text<P>`, `Parsed`, or `Option`, `Vec`, `Box` or a map of one")]
pub trait ReadAs<'i, F: Format, T> {
    /// The kinds of value it reads, [`kind`]'s bits: what
    /// an untagged enum goes by to try only the variants that may read
    /// the value ahead, as a type's own [`Read::KINDS`] does. Any kind
    /// unless the adapter says.
    const KINDS: u16 = kind::ANY;
    /// The kinds of value its write makes, as [`Read::WRITTEN`] is a
    /// type's: what an untagged enum's order check holds the later
    /// variant of a pair by. The kinds it reads, where the adapter says
    /// no less.
    const WRITTEN: u16 = Self::KINDS;
    /// The language of text it reads, [`Lang`]: what the second stage
    /// of an untagged enum's order check tells a pair of variants apart
    /// by, where the text kind is all they share. Every text, a
    /// superset, unless the adapter says no less.
    const TEXT: Lang = Lang::ANY;

    fn read_as(cur: &mut F::Reader<'i>) -> Result<T, Error>;
}

/// The adapter `Self` writing a `T` in the format `F`.
#[diagnostic::on_unimplemented(message = "`{Self}` is no adapter that writes a `{T}` as {F}", note = "`as = A` takes a type `A: WriteAs<F, T>` of the field's type `T`")]
pub trait WriteAs<F: Format, T: ?Sized> {
    fn write_as(v: &T, out: &mut F::Writer) -> Result<(), F::WriteError>;
}

/// A `T` read by `A`, as a type the format's own `Option` and `Vec` hold.
#[doc(hidden)]
pub struct Got<A, T>(pub T, pub PhantomData<A>);

/// A `&T` written by `A`, likewise.
#[doc(hidden)]
pub struct As<'a, A, T: ?Sized>(&'a T, PhantomData<A>);

impl<'i, F: Format, A: ReadAs<'i, F, T>, T> Read<'i, F> for Got<A, T> {
    // The adapter's kinds, written and language, forwarded: a `Got` is
    // a `T` read by `A`, so what it reads is what `A` does.
    const KINDS: u16 = A::KINDS;
    const WRITTEN: u16 = A::WRITTEN;
    const TEXT: Lang = A::TEXT;
    #[inline]
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        A::read_as(cur).map(|v| Got(v, PhantomData))
    }
}

/// What it holds: the adapter is a marker, not printed.
impl<A, T: std::fmt::Debug> std::fmt::Debug for Got<A, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Got").field(&self.0).finish()
    }
}

impl<F: Format, A: WriteAs<F, T>, T: ?Sized> Write<F> for As<'_, A, T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        A::write_as(self.0, out)
    }
}

/// A container of an adapter is the adapter of the container: read as
/// the format reads `$got` and unwrapped, written as it writes `$sent`.
/// Its consts — `$kinds` and `$written`, what the container's adapter
/// reads and writes, and `$text`, the language it reads — are the
/// container's own beside the adapter's: `Option` reads a null too and
/// passes the language through, `Box` passes all three through, `Vec`
/// is an array and a map a map, their languages every text.
macro_rules! composed {
    ($([$($g:tt)*] $of:ty, $to:ty, $got:ty, |$r:ident| $unwrap:expr, $sent:ty, |$v:ident| $wrap:expr,
        $kinds:expr, $written:expr, $text:expr;)*) => {$(
        impl<'i, F: Format, A: ReadAs<'i, F, T>, T, $($g)*> ReadAs<'i, F, $to> for $of
        where
            $got: Read<'i, F>,
        {
            const KINDS: u16 = $kinds;
            const WRITTEN: u16 = $written;
            const TEXT: Lang = $text;

            fn read_as(cur: &mut F::Reader<'i>) -> Result<$to, Error> {
                let $r = <$got>::read(cur)?;
                Ok($unwrap)
            }
        }

        impl<F: Format, A: WriteAs<F, T>, T, $($g)*> WriteAs<F, $to> for $of
        where
            for<'a> $sent: Write<F>,
        {
            fn write_as<'a>($v: &'a $to, out: &mut F::Writer) -> Result<(), F::WriteError> {
                let sent: $sent = $wrap;
                sent.write(out)
            }
        }
    )*};
}
composed! {
    [] Option<A>, Option<T>, Option<Got<A, T>>, |r| r.map(|g| g.0), Option<As<'a, A, T>>, |v| v.as_ref().map(|v| As(v, PhantomData)),
        kind::NULL | A::KINDS, kind::NULL | A::WRITTEN, A::TEXT;
    [] Box<A>, Box<T>, Got<A, T>, |r| Box::new(r.0), As<'a, A, T>, |v| As(&**v, PhantomData),
        A::KINDS, A::WRITTEN, A::TEXT;
    [] Vec<A>, Vec<T>, Vec<Got<A, T>>, |r| r.into_iter().map(|g| g.0).collect(), Vec<As<'a, A, T>>, |v| v.iter().map(|v| As(v, PhantomData)).collect(),
        kind::ARRAY, kind::ARRAY, Lang::ANY;
    [K: Ord] BTreeMap<K, A>, BTreeMap<K, T>, BTreeMap<K, Got<A, T>>, |r| r.into_iter().map(|(k, g)| (k, g.0)).collect(),
        BTreeMap<&'a K, As<'a, A, T>>, |v| v.iter().map(|(k, v)| (k, As(v, PhantomData))).collect(),
        kind::MAP, kind::MAP, Lang::ANY;
    [K: Eq + Hash, S: BuildHasher + Default] HashMap<K, A, S>, HashMap<K, T, S>, HashMap<K, Got<A, T>, S>, |r| r.into_iter().map(|(k, g)| (k, g.0)).collect(),
        HashMap<&'a K, As<'a, A, T>>, |v| v.iter().map(|(k, v)| (k, As(v, PhantomData))).collect(),
        kind::MAP, kind::MAP, Lang::ANY;
}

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
            let inside = (self.text.as_ptr() as usize).checked_sub(self.raw.as_ptr() as usize).filter(|body| len > 0 && body.checked_add(len).is_some_and(|end| end <= self.raw.len()));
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

/// A type as text: `parse` makes it of a text and `show` says its text.
/// An error of `parse` with a span is of those bytes of the text, and is
/// said where they stand in the input; one without is of the value whole.
/// `LANG` says the language of texts `parse` takes — the byte tables a
/// const holds — for the second stage of an untagged enum's order
/// check; every text, a superset, unless the adapter says no less.
pub trait TextAdapter<T> {
    const LANG: Lang = Lang::ANY;
    fn parse(text: &str) -> Result<T, Error>;
    fn show(v: &T) -> impl Display;
}

/// The adapter that reads and writes a text as `P` parses and shows it:
/// `as = Text<Rfc3339>`.
pub struct Text<P>(PhantomData<P>);

/// It is the text adapter `P` is too, where a format takes one: an XML
/// attribute's `as = Text<P>`.
impl<T, P: TextAdapter<T>> TextAdapter<T> for Text<P> {
    const LANG: Lang = P::LANG;
    fn parse(text: &str) -> Result<T, Error> {
        P::parse(text)
    }
    fn show(v: &T) -> impl Display {
        P::show(v)
    }
}

impl<'i, F: Format, T, P: TextAdapter<T>> ReadAs<'i, F, T> for Text<P>
where
    TextAt<'i>: Read<'i, F>,
{
    // A text, and `P`'s language of it: what the second stage of an
    // untagged enum's order check tells a pair apart by.
    const KINDS: u16 = kind::TEXT;
    const WRITTEN: u16 = kind::TEXT;
    const TEXT: Lang = P::LANG;
    #[inline]
    fn read_as(cur: &mut F::Reader<'i>) -> Result<T, Error> {
        let text = TextAt::read(cur)?;
        P::parse(&text.text).map_err(|e| text.place(e))
    }
}

impl<F: Format, T, P: TextAdapter<T>> WriteAs<F, T> for Text<P>
where
    str: Write<F>,
{
    fn write_as(v: &T, out: &mut F::Writer) -> Result<(), F::WriteError> {
        P::show(v).to_string().as_str().write(out)
    }
}

/// Any type of `FromStr` and `Display` as its text: `as = Parsed` on a
/// `Uuid`, a `Url`, an `IpAddr`.
pub struct ByFromStr;
pub type Parsed = Text<ByFromStr>;

impl<T: std::str::FromStr<Err: Display> + Display> TextAdapter<T> for ByFromStr {
    fn parse(text: &str) -> Result<T, Error> {
        text.parse().map_err(Error::custom)
    }
    fn show(v: &T) -> impl Display {
        v
    }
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
