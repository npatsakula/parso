//! The values that are ASN.1's own, as fields of a struct: an integer
//! of any size, bytes, bits, an object identifier, a time, a tag
//! around a value or in place of its own, a set, and a value of any
//! kind, whole or as a tree.

use crate::grammar::{integer, Tag};
use crate::read::Context;
use crate::{At, Der, Error, OwnTag, Raw, Read, Reader, Spanned, Tags, WithRaw, Write, Writer};
use std::borrow::Cow;
use std::fmt;

/// An `INTEGER` of any size: its bytes, two's complement, the high
/// byte first, the fewest that say it, which [`Integer::new`] holds them
/// to. A serial number, a modulus.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Integer<'i>(Cow<'i, [u8]>);

impl<'i> Integer<'i> {
    /// `bytes` as an `INTEGER`, or `None` where they are none or more
    /// than the fewest that say their number.
    pub fn new(bytes: impl Into<Cow<'i, [u8]>>) -> Option<Integer<'i>> {
        let bytes = bytes.into();
        integer(&bytes).is_ok().then_some(Integer(bytes))
    }

    /// `n` in the fewest bytes that say it.
    pub fn from_i64(n: i64) -> Integer<'static> {
        let bytes = n.to_be_bytes();
        let skip = bytes.windows(2).take_while(|w| integer(w).is_err()).count();
        Integer(Cow::Owned(bytes[skip..].to_vec()))
    }

    /// Its bytes, two's complement, the high byte first.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// An `OCTET STRING`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OctetString<'i>(pub Cow<'i, [u8]>);

/// A `BIT STRING`: bytes, and how many of the last one's low bits are
/// no bits of it, which are zero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BitString<'i> {
    pub(crate) unused: u8,
    pub(crate) bytes: Cow<'i, [u8]>,
}

impl<'i> BitString<'i> {
    /// `bytes` of which the last one's low `unused` bits are no bits, or
    /// `None` where `unused` is past 7, not 0 of no bytes, or those bits
    /// are not zero.
    pub fn new(unused: u8, bytes: impl Into<Cow<'i, [u8]>>) -> Option<BitString<'i>> {
        let bytes = bytes.into();
        let fits = unused < 8 && bytes.last().map_or(unused == 0, |last| last & ((1u8 << unused) - 1) == 0);
        fits.then_some(BitString { unused, bytes })
    }

    /// How many of the last byte's low bits are no bits of it.
    pub fn unused(&self) -> u8 {
        self.unused
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// A `UTCTime` as it is written, `YYMMDDHHMMSSZ` of a date (X.690
/// §11.8), which [`UtcTime::new`] holds it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UtcTime<'i>(pub(crate) &'i str);

/// A `GeneralizedTime` as it is written, `YYYYMMDDHHMMSS[.f]Z` of a
/// date with no trailing zero (X.690 §11.7), which
/// [`GeneralizedTime::new`] holds it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GeneralizedTime<'i>(pub(crate) &'i str);

impl<'i> UtcTime<'i> {
    /// `text` as a `UTCTime`, or `None` where it is not one of a date.
    pub fn new(text: &'i str) -> Option<UtcTime<'i>> {
        time_form(text.as_bytes(), true).then_some(UtcTime(text))
    }

    pub fn as_str(&self) -> &'i str {
        self.0
    }
}

impl<'i> GeneralizedTime<'i> {
    /// `text` as a `GeneralizedTime`, or `None` where it is not one of a
    /// date.
    pub fn new(text: &'i str) -> Option<GeneralizedTime<'i>> {
        time_form(text.as_bytes(), false).then_some(GeneralizedTime(text))
    }

    pub fn as_str(&self) -> &'i str {
        self.0
    }
}

macro_rules! of_bytes {
    ($(($t:ty, $tag:ident, |$body:ident, $at:ident| $made:expr))*) => {$(
        impl<'i> Read<'i, Der> for $t {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let $at = cur.pos();
                let $body = cur.primitive(Tag::$tag)?;
                $made
            }
        }

        impl<'i> At<'i> for $t {
            const FIRST: Tags = Tags::of(&[Tag::$tag]);
        }

        impl<'i> OwnTag for $t {}
    )*};
}
of_bytes! {
    (Integer<'i>, INTEGER,
        |body, at| integer(body).map(|body| Integer(Cow::Borrowed(body))).map_err(|e| e.at(at)))
    (OctetString<'i>, OCTET_STRING, |body, _at| Ok(OctetString(Cow::Borrowed(body))))
    (BitString<'i>, BIT_STRING,
        |body, at| body.split_first().and_then(|(unused, bytes)| BitString::new(*unused, bytes)).ok_or_else(|| {
            Error::syntax(at, "a BIT STRING: a count of unused bits, 0 to 7, and bytes whose unused bits are zero", "another")
        }))
    (UtcTime<'i>, UTC_TIME, |body, at| time(body, true).map(UtcTime).ok_or_else(|| Error::syntax(at, UTC, "another")))
    (GeneralizedTime<'i>, GENERALIZED_TIME,
        |body, at| time(body, false).map(GeneralizedTime).ok_or_else(|| Error::syntax(at, GENERALIZED, "another")))
}

const UTC: &str = "a UTCTime of a date, YYMMDDHHMMSSZ (X.690 §11.8)";
const GENERALIZED: &str = "a GeneralizedTime of a date, YYYYMMDDHHMMSS[.f]Z with no trailing zero (X.690 §11.7)";

/// The text of a time written as DER writes one, or `None`.
fn time(body: &[u8], utc: bool) -> Option<&str> {
    // ASCII by its form, so UTF-8.
    time_form(body, utc).then(|| std::str::from_utf8(body).ok()).flatten()
}

/// Whether `b` is a time in DER's one form, `YYMMDDHHMMSSZ` where `utc`,
/// else `YYYYMMDDHHMMSS[.f]Z` with no trailing zero, of a date. What
/// `x509`'s `parse_time` reads, without making the moment.
fn time_form(b: &[u8], utc: bool) -> bool {
    let at = if utc { 2 } else { 4 };
    let Some((head, rest)) = b.split_at_checked(at + 10) else { return false };
    if !head.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let two = |i: usize| u32::from(head[i] - b'0') * 10 + u32::from(head[i + 1] - b'0');
    let year = if utc { two(0) + if two(0) >= 50 { 1900 } else { 2000 } } else { two(0) * 100 + two(2) };
    let (mo, d, h, mi, s) = (two(at), two(at + 2), two(at + 4), two(at + 6), two(at + 8));
    let rest = match rest {
        [b'.', frac @ .., b'Z'] if !utc => !frac.is_empty() && frac.len() <= 9 && frac.iter().all(u8::is_ascii_digit) && frac.last() != Some(&b'0'),
        [b'Z'] => true,
        _ => false,
    };
    rest && year != 0 && (1..=parso_format::time::month_days(i64::from(year), mo)).contains(&d) && h < 24 && mi < 60 && s < 60
}

impl Write<Der> for Integer<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::INTEGER, &self.0)
    }
}

impl Write<Der> for OctetString<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::OCTET_STRING, &self.0)
    }
}

impl Write<Der> for BitString<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive_prefixed(Tag::BIT_STRING, self.unused, &self.bytes)
    }
}

impl Write<Der> for UtcTime<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::UTC_TIME, self.0.as_bytes())
    }
}

impl Write<Der> for GeneralizedTime<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::GENERALIZED_TIME, self.0.as_bytes())
    }
}

/// An `OBJECT IDENTIFIER`: numbers that name something, `1.2.840.113549`.
/// Kept as its bytes, so two are compared without reading a number.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Oid<'i>(Cow<'i, [u8]>);

impl<'i> Oid<'i> {
    /// The identifier of these numbers: at least two, the first 0, 1
    /// or 2, and under 0 and 1 a second below 40. `None` otherwise.
    pub fn new(arcs: &[u64]) -> Option<Oid<'static>> {
        let (&first, &second, rest) = match arcs {
            [first, second, rest @ ..] => (first, second, rest),
            _ => return None,
        };
        if first > 2 || (first < 2 && second >= 40) {
            return None;
        }
        let mut bytes = Vec::new();
        for arc in std::iter::once((first * 40).checked_add(second)?).chain(rest.iter().copied()) {
            let groups = (64 - arc.leading_zeros()).div_ceil(7).max(1);
            for group in (0..groups).rev() {
                let seven = (arc >> (7 * group)) as u8 & 0x7F;
                bytes.push(if group == 0 { seven } else { seven | 0x80 });
            }
        }
        Some(Oid(Cow::Owned(bytes)))
    }

    /// The identifier these bytes are, or `None`: each number seven
    /// bits a byte with no zero byte before it, and none past 64 bits.
    pub fn from_bytes(bytes: &'i [u8]) -> Option<Oid<'i>> {
        let (mut groups, mut lead) = (0, 0);
        for &byte in bytes {
            if groups == 0 {
                if byte == 0x80 {
                    return None;
                }
                lead = byte;
            }
            groups = if byte & 0x80 != 0 { groups + 1 } else { 0 };
            // Ten bytes are seventy bits, of which the first six are zero.
            if groups > 9 || groups == 9 && lead > 0x81 {
                return None;
            }
        }
        (groups == 0 && !bytes.is_empty()).then_some(Oid(Cow::Borrowed(bytes)))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The identifier whose contents' bytes `bytes` are, unchecked: what
    /// [`oid!`](crate::oid) makes, its bytes encoded and checked when the
    /// program is compiled.
    #[doc(hidden)]
    pub const fn __from_encoded(bytes: &'static [u8]) -> Oid<'static> {
        Oid(Cow::Borrowed(bytes))
    }

    /// Its numbers.
    pub fn arcs(&self) -> impl Iterator<Item = u64> + '_ {
        let mut bytes = self.0.iter();
        let mut first = true;
        let mut held = None;
        std::iter::from_fn(move || {
            if let Some(second) = held.take() {
                return Some(second);
            }
            let mut arc = 0u64;
            loop {
                let byte = *bytes.next()?;
                arc = arc << 7 | u64::from(byte & 0x7F);
                if byte & 0x80 == 0 {
                    break;
                }
            }
            if !std::mem::take(&mut first) {
                return Some(arc);
            }
            // The first two are one number: forty times the first, and the second.
            let top = (arc / 40).min(2);
            held = Some(arc - 40 * top);
            Some(top)
        })
    }
}

impl fmt::Display for Oid<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, arc) in self.arcs().enumerate() {
            if place > 0 {
                f.write_str(".")?;
            }
            write!(f, "{arc}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Oid<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({self})")
    }
}

impl<'i> Read<'i, Der> for Oid<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let body = cur.primitive(Tag::OBJECT_IDENTIFIER)?;
        Oid::from_bytes(body).ok_or_else(|| Error::syntax(at, "an OBJECT IDENTIFIER's numbers as they are written", "bytes that are not"))
    }
}

impl<'i> At<'i> for Oid<'i> {
    const FIRST: Tags = Tags::of(&[Tag::OBJECT_IDENTIFIER]);
}

impl Write<Der> for Oid<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::OBJECT_IDENTIFIER, &self.0)
    }
}

/// `[N] EXPLICIT T`: a value under a tag around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Explicit<const N: u32, T>(pub T);

/// `[N] IMPLICIT T`: a value under a tag in place of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Implicit<const N: u32, T>(pub T);

impl<'i, const N: u32, T: Read<'i, Der>> Read<'i, Der> for Explicit<N, T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.begin(Tag::context(N))?;
        let value = T::read(cur)?;
        cur.end()?;
        Ok(Explicit(value))
    }
}

impl<'i, const N: u32, T: Read<'i, Der>> At<'i> for Explicit<N, T> {
    const FIRST: Tags = Context::<N>::TAGS;
}

impl<const N: u32, T: Write<Der>> Write<Der> for Explicit<N, T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.constructed(Tag::context(N), |out| self.0.write(out))
    }
}

impl<const N: u32, T> OwnTag for Explicit<N, T> {}
impl<const N: u32, T> OwnTag for Implicit<N, T> {}
impl<T> OwnTag for SetOf<T> {}
impl OwnTag for Oid<'_> {}

/// A value under `[N]` in place of its own tag, which it must have: not
/// a `CHOICE` or an `ANY`, [`OwnTag`].
impl<'i, const N: u32, T: Read<'i, Der> + OwnTag> Read<'i, Der> for Implicit<N, T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.implicit(Tag::context(N));
        T::read(cur).map(Implicit)
    }
}

impl<'i, const N: u32, T: Read<'i, Der> + OwnTag> At<'i> for Implicit<N, T> {
    const FIRST: Tags = Context::<N>::TAGS;
}

impl<const N: u32, T: Write<Der> + OwnTag> Write<Der> for Implicit<N, T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.implicit(Tag::context(N));
        self.0.write(out)
    }
}

/// `SET OF`: its values in the order of their encodings' bytes, as
/// X.690 §11.6 has DER put them — written so, and read only so, a value
/// before the one ahead of it refused at its first byte. Two alike may
/// stand together. (The rule compares the encodings as octet strings,
/// the shorter padded with zeros at its end; two whole encodings, each
/// its tag, its length and that many bytes, are never one the other's
/// beginning, so that is their bytes' order.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SetOf<T>(pub Vec<T>);

impl<'i, T: At<'i>> Read<'i, Der> for SetOf<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        const { crate::read::never_absent(T::FIRST) };
        cur.begin(Tag::SET)?;
        let mut out = Vec::new();
        // The bytes of the value before, as where they start and end: a
        // set of one, as most of a name's are, compares nothing.
        let (mut from, mut to) = (0, 0);
        while cur.more() {
            let at = cur.pos();
            let item = T::read(cur)?;
            if cur.pos() == at {
                return Err(crate::read::read_nothing(at, out.len()));
            }
            out.push(item);
            if to != 0 && in_order(cur.input(), from..to, at..cur.pos()).is_err() {
                return Err(out_of_order(at));
            }
            (from, to) = (at, cur.pos());
        }
        cur.end()?;
        Ok(SetOf(out))
    }
}

/// Whether the value at `this` is not before the one at `before`.
#[inline(never)]
fn in_order(input: &[u8], before: std::ops::Range<usize>, this: std::ops::Range<usize>) -> Result<(), ()> {
    match input[this] < input[before] {
        true => Err(()),
        false => Ok(()),
    }
}

#[cold]
fn out_of_order(at: usize) -> Error {
    Error::syntax(at, "a SET OF's values in the order of their bytes (X.690 §11.6)", "one before the value ahead of it")
}

impl<'i, T: At<'i>> At<'i> for SetOf<T> {
    const FIRST: Tags = Tags::of(&[Tag::SET]);
}

impl<T: Write<Der>> Write<Der> for SetOf<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        // One value is in order as it is, as an X.509 name's each are.
        if self.0.len() < 2 {
            return out.constructed(Tag::SET, |out| self.0.iter().try_for_each(|value| value.write(out)));
        }
        // Each value's bytes in one buffer, put in the order of their bytes.
        out.constructed(Tag::SET, |out| {
            let (mut all, mut each) = (Vec::new(), Vec::with_capacity(self.0.len()));
            for value in &self.0 {
                let at = all.len();
                crate::write::write_into_at(value, &mut all, out.depth())?;
                each.push(at..all.len());
            }
            each.sort_unstable_by(|a, b| all[a.clone()].cmp(&all[b.clone()]));
            each.iter().try_for_each(|value| out.raw(&all[value.clone()]))
        })
    }
}

/// One value of any kind, whole, [`Raw`]: its identifier, its length and
/// its bytes, held to the grammar and not looked into. `ANY`, and what a
/// signature is made over.
impl<'i> Read<'i, Der> for Raw<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.raw().map(Raw)
    }
}

/// Any value at all stands here where one does: an `Option<Raw>` takes
/// whatever comes next, so it is the last field of a struct, and a
/// `Raw` the last variant of a choice; the derive refuses one elsewhere.
impl<'i> At<'i> for Raw<'i> {
    const FIRST: Tags = Tags::ANY;
}

impl Write<Der> for Raw<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.raw(self.0)
    }
}

/// A value and where it stood, [`Spanned`], or its bytes, [`WithRaw`]:
/// read where the value is.
impl<'i, T: Read<'i, Der>> Read<'i, Der> for Spanned<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(Spanned { value, span: at..cur.pos() })
    }
}

impl<'i, T: At<'i>> At<'i> for Spanned<T> {
    const FIRST: Tags = T::FIRST;
}

impl<'i, T: Read<'i, Der>> Read<'i, Der> for WithRaw<'i, T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(WithRaw { value, raw: Raw(&cur.input()[at..cur.pos()]) })
    }
}

impl<'i, T: At<'i>> At<'i> for WithRaw<'i, T> {
    const FIRST: Tags = T::FIRST;
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        let mut stack: Vec<Value<'_>> = Vec::new();
        if let Value::Constructed(_, items) = self {
            stack.extend(std::mem::take(items));
        }
        while let Some(mut v) = stack.pop() {
            if let Value::Constructed(_, items) = &mut v {
                stack.extend(std::mem::take(items));
            }
        }
    }
}

/// Any value as a tree: a primitive one its tag and bytes, a
/// constructed one its tag and the values in it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Value<'i> {
    Primitive(Tag, Cow<'i, [u8]>),
    Constructed(Tag, Vec<Value<'i>>),
}

impl<'i> Read<'i, Der> for Value<'i> {
    // Inlined into the reader's crate, where the lexer it calls is: in
    // this one, with `x509`'s code beside it, the two fell into different
    // codegen units and the lexer was not inlined (measured slower).
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.implicit_tag().is_none() {
            use crate::grammar::der::semantics;
            use parso_core::read::Lookahead as _;
            return match semantics::parse_one(cur.lexer_mut(), &mut ValueBuilder) {
                Ok(v) => Ok(v),
                Err(semantics::Error::Semantic(e)) => Err(e),
                Err(semantics::Error::Syntax(e)) => {
                    if cur.lexer_mut().kind() == parso_core::source::TK_END && cur.lexer_mut().starved() {
                        return Err(cur.refuse("a value"));
                    }
                    Err(e)
                }
            };
        }
        match cur.peek_tag() {
            Some((tag, false)) => Ok(Value::Primitive(tag, Cow::Borrowed(cur.primitive(tag)?))),
            Some((tag, true)) => {
                cur.begin(tag)?;
                let mut values = Vec::new();
                while cur.more() {
                    values.push(Value::read(cur)?);
                }
                cur.end()?;
                Ok(Value::Constructed(tag, values))
            }
            None => Err(cur.refuse("a value")),
        }
    }
}

struct ValueBuilder;

impl<'i> crate::grammar::der::semantics::Semantics<'i> for ValueBuilder {
    type Error = Error;
    type Value = Value<'i>;

    #[inline(always)]
    fn value_primitive(&mut self, _: parso_core::span::Span, token: &'i [u8]) -> Result<Value<'i>, Error> {
        let (tag, body) = crate::grammar::split_prim(token);
        Ok(Value::Primitive(tag, Cow::Borrowed(body)))
    }

    #[inline(always)]
    fn value_constructed(&mut self, _: parso_core::span::Span, hdr: &'i [u8], values: Vec<Value<'i>>) -> Result<Value<'i>, Error> {
        Ok(Value::Constructed(crate::grammar::tag(hdr), values))
    }
}

/// Any value at all, as [`Raw`]'s: last, where it is optional or a
/// choice's variant.
impl<'i> At<'i> for Value<'i> {
    const FIRST: Tags = Tags::ANY;
}

impl Write<Der> for Value<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Value::Primitive(tag, body) => out.primitive(*tag, body),
            Value::Constructed(tag, values) => {
                out.constructed(*tag, |out| values.iter().try_for_each(|value| value.write(out)))
            }
        }
    }
}

/// An identifier's dotted numbers as its contents' bytes (X.690 §8.19),
/// into `out` where it has room, and their count: what [`oid!`](crate::oid)
/// calls twice when the program is compiled, once to count and once to
/// fill. A text that is no identifier stops the compiling, saying why.
#[doc(hidden)]
pub const fn oid_encode_into(text: &str, out: &mut [u8]) -> usize {
    let t = text.as_bytes();
    let (mut i, mut n, mut place) = (0, 0, 0);
    let mut first = 0u64;
    while i <= t.len() {
        // One number, up to a dot or the end.
        let start = i;
        let mut arc = 0u64;
        while i < t.len() && t[i] != b'.' {
            let d = t[i];
            if d < b'0' || d > b'9' {
                panic!("an object identifier is numbers with dots between");
            }
            arc = match arc.checked_mul(10) {
                Some(a) => match a.checked_add((d - b'0') as u64) {
                    Some(a) => a,
                    None => panic!("an object identifier's number is past 64 bits"),
                },
                None => panic!("an object identifier's number is past 64 bits"),
            };
            i += 1;
        }
        if i == start || (i - start > 1 && t[start] == b'0') {
            panic!("an object identifier is numbers with dots between, none empty or led by a zero");
        }
        i += 1;
        let value = match place {
            0 => {
                if arc > 2 {
                    panic!("an object identifier's first number is 0, 1 or 2");
                }
                first = arc;
                place = 1;
                continue;
            }
            1 => {
                if first < 2 && arc >= 40 {
                    panic!("under 0 and 1, an object identifier's second number is below 40");
                }
                match (first * 40).checked_add(arc) {
                    Some(v) => v,
                    None => panic!("an object identifier's first two numbers are too large"),
                }
            }
            _ => arc,
        };
        place += 1;
        // Seven bits a byte, the high one set on all but the last.
        let mut groups = 1;
        while groups < 10 && value >> (7 * groups) != 0 {
            groups += 1;
        }
        let mut g = groups;
        while g > 0 {
            g -= 1;
            let seven = (value >> (7 * g)) as u8 & 0x7F;
            if n < out.len() {
                out[n] = if g == 0 { seven } else { seven | 0x80 };
            }
            n += 1;
        }
    }
    if place < 2 {
        panic!("an object identifier has two numbers at least");
    }
    n
}

/// [`oid_encode_into`] into an array of the length it counted.
#[doc(hidden)]
pub const fn oid_encode<const N: usize>(text: &str) -> [u8; N] {
    let mut out = [0u8; N];
    oid_encode_into(text, &mut out);
    out
}

/// The count of [`oid_encode_into`].
#[doc(hidden)]
pub const fn oid_len(text: &str) -> usize {
    oid_encode_into(text, &mut [])
}

/// An [`Oid`] from its dotted numbers, encoded when the program is
/// compiled: a constant, compared with what is read by its bytes, and a
/// text that is no identifier is an error of the compiling.
///
/// ```
/// use parso_der::{oid, Oid};
///
/// const SHA256_WITH_RSA: Oid<'static> = oid!("1.2.840.113549.1.1.11");
/// assert_eq!(SHA256_WITH_RSA.as_bytes(), b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0b");
/// assert_eq!(SHA256_WITH_RSA, Oid::new(&[1, 2, 840, 113549, 1, 1, 11]).unwrap());
/// ```
///
/// ```compile_fail
/// const BAD: parso_der::Oid<'static> = parso_der::oid!("3.1");
/// ```
#[macro_export]
macro_rules! oid {
    ($text:literal) => {{
        const __BYTES: &[u8] = &$crate::__private::oid_encode::<{ $crate::__private::oid_len($text) }>($text);
        $crate::Oid::__from_encoded(__BYTES)
    }};
}
