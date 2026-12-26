//! [`read`], [`At`], and `Read<'_, Der>` for the std types.
//!
//! A type reads itself from one value by [`Read<'_, Der>`](crate::Read);
//! `'i` is the input's lifetime, and a `&'i str` field borrows from it.

use crate::grammar::{signed, unsigned, Class, Tag};
use crate::{Der, Error, Reader};
use parso_format::{Got, Read, Text, TextAdapter, TextAt};
use std::borrow::Cow;

/// The tags a value of a type may stand under: one, several (a choice,
/// a string of three kinds), any (`ANY`, [`Raw`](crate::Raw) and
/// [`Value`](crate::Value)), and whether the value may be absent, read
/// from no bytes (an `Option`). What [`At::FIRST`] says, and what the
/// derive holds apart when the program is compiled: the tags of a run
/// of `OPTIONAL` or `DEFAULT` fields and of the field after it, and a
/// choice's, meet nowhere (X.680 §25.6, §29.2). An item of a `SEQUENCE
/// OF` or `SET OF` is never absent, or it would be read without end:
///
/// ```compile_fail
/// let _ = parso_der::read::<Vec<Option<u8>>>(&[0x30, 0x00]);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Tags {
    /// `UNIVERSAL n` for each bit n set, and `[n]` for each in `context`.
    universal: u32,
    context: u32,
    /// The tags past those bits: `[32]` on, and the other classes'.
    other: &'static [Tag],
    any: bool,
    absent: bool,
}

impl Tags {
    /// No tag: what a type that is never read here says.
    pub const NONE: Tags = Tags { universal: 0, context: 0, other: &[], any: false, absent: false };
    /// Whatever value stands here.
    pub const ANY: Tags = Tags { any: true, ..Tags::NONE };

    /// These tags.
    pub const fn of(tags: &'static [Tag]) -> Tags {
        let mut out = Tags::NONE;
        let mut i = 0;
        while i < tags.len() {
            match (tags[i].class, tags[i].number) {
                (Class::Universal, n @ 0..32) => out.universal |= 1 << n,
                (Class::Context, n @ 0..32) => out.context |= 1 << n,
                _ => out.other = tags,
            }
            i += 1;
        }
        out
    }

    /// These, or no value: `OPTIONAL` or `DEFAULT`.
    pub const fn or_absent(self) -> Tags {
        Tags { absent: true, ..self }
    }

    /// Whether it is any value.
    pub const fn is_any(&self) -> bool {
        self.any
    }

    /// Whether the value may be absent, read from no bytes.
    pub const fn may_be_absent(&self) -> bool {
        self.absent
    }

    /// Whether `tag` is one of these.
    pub const fn has(&self, tag: Tag) -> bool {
        match (tag.class, tag.number) {
            _ if self.any => true,
            (Class::Universal, n @ 0..32) => self.universal >> n & 1 == 1,
            (Class::Context, n @ 0..32) => self.context >> n & 1 == 1,
            _ => {
                let mut i = 0;
                while i < self.other.len() {
                    if self.other[i].class as u8 == tag.class as u8 && self.other[i].number == tag.number {
                        return true;
                    }
                    i += 1;
                }
                false
            }
        }
    }

    /// Whether a value could stand under one of these and one of `o`'s.
    pub const fn meet(&self, o: &Tags) -> bool {
        if self.any || o.any || self.universal & o.universal != 0 || self.context & o.context != 0 {
            return true;
        }
        let mut i = 0;
        while i < o.other.len() {
            if self.has(o.other[i]) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// A value under one of these or one of `o`'s: a choice's. Two sets
    /// of tags past `[31]` cannot be made one slice when the program is
    /// compiled, so such a choice is refused.
    pub const fn union(self, o: Tags) -> Tags {
        Tags {
            universal: self.universal | o.universal,
            context: self.context | o.context,
            other: match (self.other.is_empty(), o.other.is_empty()) {
                (true, _) => o.other,
                (_, true) => self.other,
                _ => panic!("a choice of variants under two tags past `[31]`, or of another class than UNIVERSAL and context, is not supported"),
            },
            any: self.any || o.any,
            absent: self.absent || o.absent,
        }
    }

    /// Whether a value under one of these stands at the cursor, or under
    /// the tag that stands in place of its own, [`Reader::implicit`].
    #[inline]
    pub fn at(&self, cur: &Reader<'_>) -> bool {
        if self.any {
            return cur.more();
        }
        match (cur.peek_tag(), cur.implicit_tag()) {
            (Some((found, _)), Some(want)) => found == want,
            (Some((found, _)), None) => self.has(found),
            (None, _) => false,
        }
    }
}

/// `[N]`, as [`Tags`]: what `[N] EXPLICIT` and `[N] IMPLICIT` stand under.
#[doc(hidden)]
pub struct Context<const N: u32>;

impl<const N: u32> Context<N> {
    pub const TAGS: Tags = Tags {
        context: if N < 32 { 1 << N } else { 0 },
        other: if N < 32 { &[] } else { &[Tag { class: Class::Context, number: N }] },
        ..Tags::NONE
    };
}

/// Whether a value of this type stands at the cursor: what an `Option`
/// of it goes by, and a choice between it and another. DER's own, beside
/// [`Read<'_, Der>`](crate::Read), which every type read has; a type has
/// this as well to be `OPTIONAL` or a `CHOICE`'s variant, and both
/// derives give it. It says the tags it stands under, [`At::FIRST`],
/// and is at the cursor where one of them is.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot say whether it stands at the cursor",
    label = "this type has no `At<'_>`",
    note = "an `Option` of a type and a choice's variant ask `At`: derive `ReadDer`, or implement `At<'_>` beside `Read<'_, Der>`"
)]
pub trait At<'i>: Read<'i, Der> {
    /// The tags a value of this type stands under.
    const FIRST: Tags;

    #[inline]
    fn at(cur: &Reader<'i>) -> bool {
        Self::FIRST.at(cur)
    }
}

/// A type whose values have a tag of their own, which `[n] IMPLICIT`
/// may stand in place of: every type read but a `CHOICE`, an enum,
/// and `ANY`, [`Raw`](crate::Raw) and [`Value`](crate::Value), which
/// are any of several tags. An `IMPLICIT` tag on one of those would put
/// a tag in place of no tag, and the first variant would read whatever
/// stood under it, so [`Implicit`](crate::Implicit) asks this of what it
/// holds. A derived struct has it; a derived enum does not.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no tag of its own for `IMPLICIT` to replace",
    label = "a CHOICE, or ANY",
    note = "a CHOICE or an ANY is tagged `#[der(explicit = N)]`, a tag around it, and not `#[der(implicit = N)]`"
)]
pub trait OwnTag {}

parso_format::read_entry_points!(Der, Reader);

macro_rules! integers {
    ($($t:ty: $wide:ident),*) => {$(
        impl<'i> Read<'i, Der> for $t {
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let at = cur.pos();
                let n = $wide(cur.primitive(Tag::INTEGER)?).map_err(|e| e.at(at))?;
                <$t>::try_from(n).map_err(|_| Error::range(at, n, stringify!($t)))
            }
        }

        impl<'i> At<'i> for $t {
            const FIRST: Tags = Tags::of(&[Tag::INTEGER]);
        }

        impl OwnTag for $t {}
    )*};
}
integers!(i8: signed, i16: signed, i32: signed, i64: signed, isize: signed, i128: signed);
integers!(u8: signed, u16: signed, u32: signed, u64: signed, usize: signed, u128: unsigned);

/// `0xFF` is true and zero false, and no other byte is either.
impl<'i> Read<'i, Der> for bool {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::BOOLEAN)? {
            [0x00] => Ok(false),
            [0xFF] => Ok(true),
            _ => Err(Error::syntax(at, "a BOOLEAN of one byte, 0x00 or 0xFF", "another")),
        }
    }
}

impl<'i> At<'i> for bool {
    const FIRST: Tags = Tags::of(&[Tag::BOOLEAN]);
}

/// `NULL`.
impl<'i> Read<'i, Der> for () {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::NULL)? {
            [] => Ok(()),
            _ => Err(Error::syntax(at, "a NULL of no bytes", "one of bytes")),
        }
    }
}

impl<'i> At<'i> for () {
    const FIRST: Tags = Tags::of(&[Tag::NULL]);
}

/// The strings whose bytes are their text as UTF-8 reads it.
const TEXT: [Tag; 3] = [Tag::UTF8_STRING, Tag::PRINTABLE_STRING, Tag::IA5_STRING];

/// A `UTF8String`, or a `PrintableString` of its characters (X.680
/// §41.4), or an `IA5String`, which is ASCII.
impl<'i> Read<'i, Der> for &'i str {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let tag = TEXT.into_iter().find(|tag| cur.at(*tag)).unwrap_or(Tag::UTF8_STRING);
        let body = cur.primitive(tag)?;
        if tag == Tag::PRINTABLE_STRING && !body.iter().all(|c| crate::strings::printable(*c)) {
            return Err(Error::syntax(at, "a PrintableString: letters, digits, space and ' ( ) + , - . / : = ? (X.680 §41.4)", "another character"));
        }
        if tag == Tag::IA5_STRING && !body.is_ascii() {
            return Err(Error::syntax(at, format!("a {tag} in ASCII"), "bytes that are not ASCII"));
        }
        std::str::from_utf8(body).map_err(|_| Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8"))
    }
}

impl<'i> At<'i> for &'i str {
    const FIRST: Tags = Tags::of(&TEXT);
}

impl<'i> Read<'i, Der> for String {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str as Read<'_, Der>>::read(cur).map(str::to_owned)
    }
}

impl<'i> At<'i> for String {
    const FIRST: Tags = Tags::of(&TEXT);
}

impl<'i> Read<'i, Der> for Cow<'i, str> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str as Read<'_, Der>>::read(cur).map(Cow::Borrowed)
    }
}

impl<'i> At<'i> for Cow<'i, str> {
    const FIRST: Tags = Tags::of(&TEXT);
}

// A text and where it stood: what a field's `as = Text<P>` reads, its
// parse's error said at the byte of the input it is about.
parso_format::text_at!(Der, Reader);

/// A [`TextAt`](parso_format::TextAt) field is a text: the string
/// tags, as a `&str` is.
impl<'i> At<'i> for TextAt<'i> {
    const FIRST: Tags = Tags::of(&TEXT);
}

impl OwnTag for TextAt<'_> {}

impl OwnTag for bool {}
impl OwnTag for () {}
impl OwnTag for &str {}
impl OwnTag for String {}
impl OwnTag for Cow<'_, str> {}
impl<T: OwnTag> OwnTag for Box<T> {}
impl<T> OwnTag for Vec<T> {}

/// A `T` read by its adapter `Text<P>`: the string tags, what
/// `as = Text<P>` is read as, `OPTIONAL` and under a tag as a text
/// is. An adapter of another shape says its own by implementing this
/// for its `Got`, which none has yet (C2's family).
impl<'i, T, P: TextAdapter<T>> At<'i> for Got<Text<P>, T> {
    const FIRST: Tags = Tags::of(&TEXT);
}

impl<T, P> OwnTag for Got<Text<P>, T> {}

/// A `Box` is read as what it holds, by `parso_format`.
impl<'i, T: At<'i>> At<'i> for Box<T> {
    const FIRST: Tags = T::FIRST;
}

/// `OPTIONAL`: there if a value of the type stands here.
impl<'i, T: At<'i>> Read<'i, Der> for Option<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if T::at(cur) { T::read(cur).map(Some) } else { Ok(None) }
    }
}

impl<'i, T: At<'i>> At<'i> for Option<T> {
    const FIRST: Tags = T::FIRST.or_absent();
}

/// `SEQUENCE OF`, of a type never absent: an item that may be read from
/// no bytes, as an `Option`, is refused when the program is built.
impl<'i, T: At<'i>> Read<'i, Der> for Vec<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        const { never_absent(T::FIRST) };
        cur.begin(Tag::SEQUENCE)?;
        let mut out = Vec::new();
        while cur.more() {
            let at = cur.pos();
            let item = T::read(cur).map_err(|e| e.in_index(out.len()))?;
            if cur.pos() == at {
                return Err(read_nothing(at, out.len()));
            }
            out.push(item);
        }
        cur.end()?;
        Ok(out)
    }
}

/// Refuses an item of a `SEQUENCE OF` or `SET OF` that may be absent:
/// read again where none is ahead, it would never end.
pub(crate) const fn never_absent(item: Tags) {
    assert!(!item.may_be_absent(), "an item of a SEQUENCE OF or SET OF may be absent, and would be read from no bytes without end");
}

/// An item of a `SEQUENCE OF` or `SET OF` that read no bytes, as one
/// written by hand may: read again, it would never end.
#[cold]
pub(crate) fn read_nothing(at: usize, index: usize) -> Error {
    Error::syntax(at, "an item of the sequence", "a value that is none of them").in_index(index)
}

impl<'i, T: At<'i>> At<'i> for Vec<T> {
    const FIRST: Tags = Tags::of(&[Tag::SEQUENCE]);
}

impl<'i, T: At<'i>, const N: usize> Read<'i, Der> for [T; N] {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        const { never_absent(T::FIRST) };
        let start = cur.pos();
        cur.begin(Tag::SEQUENCE)?;
        let mut out = Vec::with_capacity(N.min(1024));
        while cur.more() {
            if out.len() == N {
                return Err(Error::custom(format!("expected {N} items, found more")).with_span(start..cur.pos()));
            }
            let at = cur.pos();
            let item = T::read(cur).map_err(|e| e.in_index(out.len()))?;
            if cur.pos() == at {
                return Err(read_nothing(at, out.len()));
            }
            out.push(item);
        }
        cur.end()?;
        let end = cur.pos();
        out.try_into().map_err(|items: Vec<T>| {
            Error::custom(format!("expected {N} items, found {}", items.len())).with_span(start..end)
        })
    }
}

impl<'i, T: At<'i>, const N: usize> At<'i> for [T; N] {
    const FIRST: Tags = Tags::of(&[Tag::SEQUENCE]);
}

macro_rules! tuples {
    ($(($($name:ident),+))*) => {$(
        /// A `SEQUENCE` of these in their order.
        impl<'i, $($name: Read<'i, Der>),+> Read<'i, Der> for ($($name,)+) {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin(Tag::SEQUENCE)?;
                let read = ($($name::read(cur)?,)+);
                cur.end()?;
                Ok(read)
            }
        }

        impl<'i, $($name: Read<'i, Der>),+> At<'i> for ($($name,)+) {
            const FIRST: Tags = Tags::of(&[Tag::SEQUENCE]);
        }

        impl<$($name),+> OwnTag for ($($name,)+) {}
    )*};
}
tuples! {
    (A)
    (A, B)
    (A, B, C)
    (A, B, C, D)
    (A, B, C, D, E)
    (A, B, C, D, E, F)
    (A, B, C, D, E, F, G)
    (A, B, C, D, E, F, G, H)
    (A, B, C, D, E, F, G, H, I)
    (A, B, C, D, E, F, G, H, I, J)
    (A, B, C, D, E, F, G, H, I, J, K)
    (A, B, C, D, E, F, G, H, I, J, K, L)
}
