//! Records: lines of fields, read into types.
//!
//! A record is a fixed run of fields and the literals between them:
//! `{ip} - {user} [{time}] {status}`. No token is decided ahead of the
//! place it stands at, so `12` is a number where a number is read and
//! part of a word where a word is. A field ends in one of two ways:
//!
//! - **it ends itself**: a number, an address, a keyword. Such a type
//!   is a [`Scan`], and says of itself what bytes it can begin with and
//!   what bytes could make one longer;
//! - **what follows ends it**: text up to the next literal
//!   ([`until`]), up to a space ([`word`]) or to the end of the record
//!   ([`rest`]). What is then made of the bytes is anybody's function:
//!   [`text`], `str::parse`, a whole parser of another format.
//!
//! One rule keeps a record from being read two ways, and it is checked
//! where the record is compiled, [`apart`]: what follows a field that
//! ends itself begins with no byte the field could go on with. Two
//! numbers with nothing between them are refused:
//!
//! ```compile_fail
//! use parso_record::{apart, Scan};
//! const _: () = assert!(apart(<u16 as Scan>::CONTINUE, <u64 as Scan>::FIRST));
//! ```
//!
//! and a number and then a space are not:
//!
//! ```
//! use parso_record::{apart, Scan, SPACE};
//! const _: () = assert!(apart(<u16 as Scan>::CONTINUE, SPACE));
//! ```
//!
//! A record is itself a [`Scan`], so records nest, and [`Records`]
//! reads a buffer of them one at a time, keeping nothing: a file
//! mapped into memory is read as it lies. [`Lines`] reads them from a
//! stream, holding a line at a time.
//!
//! Nobody writes a record's `Scan` by hand: `#[derive(Scan)]` writes it
//! from a pattern, with the assertions, and `#[derive(Print)]` the
//! writer. The facade's `parso::record` has them and their examples.

#![forbid(unsafe_code)]

pub use parso_core::lex::ByteSet;
pub use parso_core::error::{Error, ErrorKind, Expected, Found};
use std::marker::PhantomData;

pub mod csv;

/// A value that knows where it ends.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no `Scan`: nothing says where one ends",
    label = "a field of a type that can't be read by itself",
    note = "implement `Scan` for it, derive it, or have what follows the field end it: `#[scan(with = path)]`, `path` a function of the field's text"
)]
pub trait Scan<'i>: Sized {
    /// The bytes one can begin with.
    const FIRST: ByteSet;
    /// The bytes that could make a complete one longer.
    const CONTINUE: ByteSet;
    /// What an error calls one: `a number`.
    const WHAT: &'static str;

    /// Reads one at `at` and moves `at` past it. On an error `at` is
    /// where it was.
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, Error>;
}

/// A value written as it is read: what a record's [`Scan`] takes back.
/// Apart from `Scan`, so that a field made by a function of its bytes
/// asks for no writer where nothing is written.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no `Print`: nothing says how one is written",
    note = "implement `Print` for it, or don't derive `Print` for the record that holds it"
)]
pub trait Print {
    /// Appends it to `out`.
    fn print(&self, out: &mut Vec<u8>);
}

impl<T: Print + ?Sized> Print for &T {
    #[inline]
    fn print(&self, out: &mut Vec<u8>) {
        (**self).print(out)
    }
}

impl Print for str {
    #[inline]
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.as_bytes())
    }
}

impl Print for [u8] {
    #[inline]
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self)
    }
}

impl Print for std::borrow::Cow<'_, str> {
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.as_bytes());
    }
}

impl Print for String {
    #[inline]
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.as_bytes())
    }
}

/// What derived `Scan` and `Print` call, the crate's API only where
/// re-exported below.
#[doc(hidden)]
pub mod __private {
    pub use crate::{csv, ByteSet, Error, Print, Scan};
    use crate::Found;

    /// A space in a record's pattern: one or more of these.
    pub const SPACE: ByteSet = ByteSet::single(b' ').union(ByteSet::single(b'\t'));

    /// Whether what follows a field can't be taken for more of it: no byte
    /// the field could go on with is one the next thing begins with.
    pub const fn apart(continues: ByteSet, next: ByteSet) -> bool {
        !continues.intersects(next)
    }

    /// The byte a literal begins with, as a set, for [`apart`].
    pub const fn first_of(literal: &[u8]) -> ByteSet {
        assert!(!literal.is_empty(), "a literal of no bytes separates nothing");
        ByteSet::single(literal[0])
    }

    /// The error for what stands at `at` and is not `what`.
    #[cold]
    pub fn refused(input: &[u8], at: usize, what: &str) -> Error {
        let line = &input[at..];
        let line = &line[..line.iter().position(|&b| b == b'\n').unwrap_or(line.len())];
        let found = match line {
            [] => Found::Named("the end of the record".into()),
            _ => {
                let shown = String::from_utf8_lossy(&line[..line.len().min(16)]);
                Found::Text(format!("{}{}", shown.escape_debug(), if line.len() > 16 { "…" } else { "" }))
            }
        };
        Error::unexpected(at, [what.to_owned()], Some(found))
    }

    /// Reads the field `name` of a type that ends itself, and names the
    /// field where it can't.
    #[inline(always)]
    pub fn field<'i, T: Scan<'i>>(input: &'i [u8], at: &mut usize, name: &str) -> Result<T, Error> {
        match T::scan(input, at) {
            Ok(value) => Ok(value),
            Err(e) => Err(named(e, name)),
        }
    }

    /// An error with the field it is about.
    #[cold]
    pub fn named(e: Error, name: &str) -> Error {
        e.in_field(name.to_owned())
    }

    /// Takes a literal, exactly.
    #[inline(always)]
    pub fn literal(input: &[u8], at: &mut usize, literal: &'static [u8]) -> Result<(), Error> {
        match try_literal(input, at, literal) {
            Some(()) => Ok(()),
            None => Err(refused(input, *at, &format!("`{}`", String::from_utf8_lossy(literal).escape_debug()))),
        }
    }

    /// [`literal`], where one that isn't there is nothing to say: a variant
    /// of an enum that is being tried. The `try_` of each reader here is
    /// that reader with no error built.
    #[inline(always)]
    pub fn try_literal(input: &[u8], at: &mut usize, literal: &'static [u8]) -> Option<()> {
        input[*at..].starts_with(literal).then(|| *at += literal.len())
    }

    /// Takes one or more spaces or tabs.
    #[inline(always)]
    pub fn space(input: &[u8], at: &mut usize) -> Result<(), Error> {
        match try_space(input, at) {
            Some(()) => Ok(()),
            None => Err(refused(input, *at, "a space")),
        }
    }

    /// [`space`] with no error built.
    #[inline(always)]
    pub fn try_space(input: &[u8], at: &mut usize) -> Option<()> {
        let from = *at;
        while input.get(*at).is_some_and(|&b| b == b' ' || b == b'\t') {
            *at += 1;
        }
        (*at > from).then_some(())
    }

    /// The bytes up to `stop` on this line, which is taken too: a field
    /// that the literal after it ends.
    #[inline(always)]
    pub fn until<'i>(input: &'i [u8], at: &mut usize, stop: &'static [u8]) -> Result<&'i [u8], Error> {
        match try_until(input, at, stop) {
            Some(bytes) => Ok(bytes),
            None => Err(refused(
                input,
                *at + line_len(&input[*at..]),
                &format!("`{}`", String::from_utf8_lossy(stop).escape_debug()),
            )),
        }
    }

    /// [`until`] with no error built.
    #[inline(always)]
    pub fn try_until<'i>(input: &'i [u8], at: &mut usize, stop: &'static [u8]) -> Option<&'i [u8]> {
        let from = *at;
        let first = stop[0];
        let mut i = from;
        loop {
            let found = input[i..].iter().position(|&b| b == first || b == b'\n')?;
            if input[i + found] != first {
                return None;
            }
            if input[i + found..].starts_with(stop) {
                *at = i + found + stop.len();
                return Some(&input[from..i + found]);
            }
            i += found + 1;
        }
    }

    /// The bytes up to the next space or tab, at least one: a field that a
    /// space ends. The space is not taken.
    #[inline(always)]
    pub fn word<'i>(input: &'i [u8], at: &mut usize, name: &str) -> Result<&'i [u8], Error> {
        match try_word(input, at) {
            Some(bytes) => Ok(bytes),
            None => Err(named(refused(input, *at, "a word"), name)),
        }
    }

    /// [`word`] with no error built.
    #[inline(always)]
    pub fn try_word<'i>(input: &'i [u8], at: &mut usize) -> Option<&'i [u8]> {
        let from = *at;
        let len = input[from..].iter().position(|&b| b == b' ' || b == b'\t' || b == b'\n').unwrap_or(input.len() - from);
        if len == 0 {
            return None;
        }
        *at = from + len;
        Some(&input[from..from + len])
    }

    pub(crate) fn line_len(line: &[u8]) -> usize {
        line.iter().position(|&b| b == b'\n').unwrap_or(line.len())
    }

    /// The bytes to the end of the record: a last field. A `\r` before the
    /// newline is not the field's.
    #[inline(always)]
    pub fn rest<'i>(input: &'i [u8], at: &mut usize) -> &'i [u8] {
        let from = *at;
        let len = line_len(&input[from..]);
        *at = from + len;
        match &input[from..from + len] {
            [line @ .., b'\r'] => line,
            line => line,
        }
    }

    /// A field's bytes as text. `offset` is where they stand, for the error.
    #[inline(always)]
    pub fn text<'i>(bytes: &'i [u8], offset: usize, name: &str) -> Result<&'i str, Error> {
        match std::str::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(e) => Err(not_text(offset + e.valid_up_to(), name)),
        }
    }

    #[cold]
    fn not_text(offset: usize, name: &str) -> Error {
        Error::syntax(offset, "text", "bytes that are not UTF-8").in_field(name.to_owned())
    }

    /// A field's bytes, handed to a parser of all of them: `with` is
    /// `str::parse`, a `read` of another format, a grammar's `parse`. Its
    /// error is placed at `offset`, where the field stands.
    #[inline(always)]
    pub fn with<'i, T, E: std::fmt::Display>(
        bytes: &'i [u8],
        offset: usize,
        name: &str,
        with: impl FnOnce(&'i str) -> Result<T, E>,
    ) -> Result<T, Error> {
        let text = text(bytes, offset, name)?;
        match with(text) {
            Ok(value) => Ok(value),
            Err(e) => Err(Error::custom(e).with_span(offset..offset).in_field(name.to_owned())),
        }
    }

    /// [`with`] where what the function refuses is nothing to say.
    #[inline(always)]
    pub fn try_with<'i, T, E>(bytes: &'i [u8], with: impl FnOnce(&'i str) -> Result<T, E>) -> Option<T> {
        with(std::str::from_utf8(bytes).ok()?).ok()
    }

    /// [`with`] for a function of the bytes themselves, which need not be
    /// text.
    #[inline(always)]
    pub fn with_bytes<'i, T, E: std::fmt::Display>(
        bytes: &'i [u8],
        offset: usize,
        name: &str,
        with: impl FnOnce(&'i [u8]) -> Result<T, E>,
    ) -> Result<T, Error> {
        match with(bytes) {
            Ok(value) => Ok(value),
            Err(e) => Err(Error::custom(e).with_span(offset..offset).in_field(name.to_owned())),
        }
    }

    /// [`with_bytes`] where what the function refuses is nothing to say.
    #[inline(always)]
    pub fn try_with_bytes<'i, T, E>(bytes: &'i [u8], with: impl FnOnce(&'i [u8]) -> Result<T, E>) -> Option<T> {
        with(bytes).ok()
    }

    /// [`field`] with no error built where the field begins with a byte no
    /// `T` does, which is how a variant that isn't there is mostly found out.
    #[inline(always)]
    pub fn try_field<'i, T: Scan<'i>>(input: &'i [u8], at: &mut usize) -> Option<T> {
        match input.get(*at) {
            Some(&first) if T::FIRST.contains(first) => T::scan(input, at).ok(),
            _ => None,
        }
    }

    /// [`or_none`] with no error built.
    #[inline(always)]
    pub fn try_or_none<'i, T: Scan<'i>>(input: &'i [u8], at: &mut usize, none: &'static [u8]) -> Option<Option<T>> {
        match try_literal(input, at, none) {
            Some(()) => Some(None),
            None => try_field(input, at).map(Some),
        }
    }

    /// Whether a record can end at `at`: the end of the input or of a line.
    #[inline(always)]
    pub fn at_end(input: &[u8], at: usize) -> bool {
        matches!(&input[at..], [] | [b'\n', ..] | [b'\r', b'\n', ..])
    }

    /// A field that is `T` or the literal `none`: `-` for a size not known.
    /// `none` must begin with no byte a `T` does, [`apart`] of the two.
    #[inline(always)]
    pub fn or_none<'i, T: Scan<'i>>(
        input: &'i [u8],
        at: &mut usize,
        none: &'static [u8],
        name: &str,
    ) -> Result<Option<T>, Error> {
        if input[*at..].starts_with(none) {
            *at += none.len();
            return Ok(None);
        }
        field(input, at, name).map(Some)
    }
}
use __private::*;
/// What a hand-written `Scan` reads with, and the check a record's
/// fields are held to: the derive's helpers that are the crate's API too.
pub use __private::{apart, literal, refused, rest, space, text, until, word, SPACE};

const DIGITS: ByteSet = ByteSet::range(b'0', b'9');

/// Writes a value as `Display` shows it: `#[scan(print = display)]` on
/// a field made by `str::parse`, of a type that is no [`Print`].
pub fn display<T: std::fmt::Display + ?Sized>(value: &T, out: &mut Vec<u8>) {
    use std::io::Write;
    write!(out, "{value}").expect("a vector takes what is written to it");
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl Scan<'_> for $t {
            const FIRST: ByteSet = DIGITS;
            const CONTINUE: ByteSet = DIGITS;
            const WHAT: &'static str = "a number";

            #[inline(always)]
            fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
                let from = *at;
                let mut n: $t = 0;
                let mut i = from;
                while let Some(digit) = input.get(i).map(|b| b.wrapping_sub(b'0')).filter(|&d| d < 10) {
                    n = match n.checked_mul(10).and_then(|n| n.checked_add(digit as $t)) {
                        Some(n) => n,
                        None => return Err(too_large(input, from, stringify!($t))),
                    };
                    i += 1;
                }
                if i == from {
                    return Err(refused(input, from, Self::WHAT));
                }
                *at = i;
                Ok(n)
            }
        }

        impl Print for $t {
            fn print(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(self.to_string().as_bytes());
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64, usize);

macro_rules! floats {
    ($($t:ty),*) => {$(
        /// As `Display` writes one, which reads back to the same value.
        impl Print for $t {
            fn print(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(self.to_string().as_bytes());
            }
        }
    )*};
}
floats!(f32, f64);

#[cold]
fn too_large(input: &[u8], offset: usize, ty: &'static str) -> Error {
    let digits = input[offset..].iter().enumerate().take_while(|&(i, &b)| b.is_ascii_digit() || (i == 0 && b == b'-')).count();
    Error::range(offset, String::from_utf8_lossy(&input[offset..offset + digits]), ty)
}

macro_rules! signed {
    ($($t:ty: $u:ty),*) => {$(
        impl Scan<'_> for $t {
            const FIRST: ByteSet = DIGITS.union(ByteSet::single(b'-'));
            const CONTINUE: ByteSet = DIGITS;
            const WHAT: &'static str = "a number";

            #[inline(always)]
            fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
                let from = *at;
                let negative = input.get(from) == Some(&b'-');
                let mut i = from + usize::from(negative);
                let magnitude = <$u as Scan>::scan(input, &mut i).map_err(|e| {
                    if matches!(e.kind(), crate::ErrorKind::Range { .. }) {
                        too_large(input, from, stringify!($t))
                    } else {
                        e.with_span(from..from)
                    }
                })?;
                let value = match negative {
                    false => <$t>::try_from(magnitude).ok(),
                    true => <$t>::checked_sub_unsigned(0, magnitude),
                };
                match value {
                    Some(value) => {
                        *at = i;
                        Ok(value)
                    }
                    None => Err(too_large(input, from, stringify!($t))),
                }
            }
        }

        impl Print for $t {
            fn print(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(self.to_string().as_bytes());
            }
        }
    )*};
}
signed!(i8: u8, i16: u16, i32: u32, i64: u64, isize: usize);

impl Scan<'_> for std::net::Ipv4Addr {
    const FIRST: ByteSet = DIGITS;
    const CONTINUE: ByteSet = DIGITS.union(ByteSet::single(b'.'));
    const WHAT: &'static str = "an IPv4 address";

    #[inline]
    fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
        let from = *at;
        let mut i = from;
        let mut parts = [0u8; 4];
        for (n, part) in parts.iter_mut().enumerate() {
            if n > 0 {
                if input.get(i) != Some(&b'.') {
                    return Err(refused(input, from, Self::WHAT));
                }
                i += 1;
            }
            *part = u8::scan(input, &mut i).map_err(|_| refused(input, from, Self::WHAT))?;
        }
        *at = i;
        Ok(std::net::Ipv4Addr::from(parts))
    }
}

impl Print for std::net::Ipv4Addr {
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.to_string().as_bytes());
    }
}

macro_rules! floats_scan {
    ($($t:ty),*) => {$(
        /// A decimal number: digits, a fraction and an exponent where
        /// digits follow the `.` and the `e`, a `-` before it all.
        impl Scan<'_> for $t {
            const FIRST: ByteSet = DIGITS.union(ByteSet::single(b'-'));
            const CONTINUE: ByteSet = DIGITS.union(ByteSet::single(b'.')).union(ByteSet::single(b'e')).union(ByteSet::single(b'E'));
            const WHAT: &'static str = "a number";

            #[inline]
            fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
                let from = *at;
                let digits = |mut i: usize| {
                    while input.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    i
                };
                let whole = from + usize::from(input.get(from) == Some(&b'-'));
                let mut end = digits(whole);
                if end == whole {
                    return Err(refused(input, from, Self::WHAT));
                }
                // A `.` or an `e` is the number's only with a digit after it.
                if input.get(end) == Some(&b'.') && digits(end + 1) > end + 1 {
                    end = digits(end + 1);
                }
                if matches!(input.get(end), Some(b'e' | b'E')) {
                    let exponent = end + 1 + usize::from(matches!(input.get(end + 1), Some(b'+' | b'-')));
                    if digits(exponent) > exponent {
                        end = digits(exponent);
                    }
                }
                // Digits, a sign, a dot and an `e`: text, and a number as `FromStr` reads one.
                match std::str::from_utf8(&input[from..end]).ok().and_then(|text| text.parse::<$t>().ok()).filter(|v| v.is_finite()) {
                    Some(value) => {
                        *at = end;
                        Ok(value)
                    }
                    None => Err(refused(input, from, Self::WHAT)),
                }
            }
        }
    )*};
}
floats_scan!(f32, f64);

impl Scan<'_> for bool {
    const FIRST: ByteSet = ByteSet::single(b't').union(ByteSet::single(b'f'));
    const CONTINUE: ByteSet = ByteSet::empty();
    const WHAT: &'static str = "true or false";

    #[inline]
    fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
        let here = &input[*at..];
        let (value, len) = match (here.starts_with(b"true"), here.starts_with(b"false")) {
            (true, _) => (true, 4),
            (_, true) => (false, 5),
            _ => return Err(refused(input, *at, Self::WHAT)),
        };
        *at += len;
        Ok(value)
    }
}

impl Print for bool {
    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(if *self { b"true" } else { b"false" });
    }
}

/// The bytes an address of either kind is written in.
const ADDRESS: ByteSet = DIGITS
    .union(ByteSet::range(b'a', b'f'))
    .union(ByteSet::range(b'A', b'F'))
    .union(ByteSet::single(b':'))
    .union(ByteSet::single(b'.'));

macro_rules! addresses {
    ($($t:ty: $what:literal),*) => {$(
        /// Every byte an address is written in, for as long as they
        /// run, read as `FromStr` reads one.
        impl Scan<'_> for $t {
            const FIRST: ByteSet = ADDRESS;
            const CONTINUE: ByteSet = ADDRESS;
            const WHAT: &'static str = $what;

            #[inline]
            fn scan(input: &[u8], at: &mut usize) -> Result<Self, Error> {
                let from = *at;
                let len = input[from..].iter().position(|&b| !ADDRESS.contains(b)).unwrap_or(input.len() - from);
                match std::str::from_utf8(&input[from..from + len]).ok().and_then(|text| text.parse().ok()) {
                    Some(address) => {
                        *at = from + len;
                        Ok(address)
                    }
                    None => Err(refused(input, from, Self::WHAT)),
                }
            }
        }

        impl Print for $t {
            fn print(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(self.to_string().as_bytes());
            }
        }
    )*};
}
addresses!(std::net::IpAddr: "an IP address", std::net::Ipv6Addr: "an IPv6 address");

/// Reads one record, all of `input`: a line, with or without its newline.
pub fn scan<'i, T: Scan<'i>>(input: &'i [u8]) -> Result<T, Error> {
    let mut at = 0;
    let record = T::scan(input, &mut at)?;
    end(input, &mut at)?;
    match at == input.len() {
        true => Ok(record),
        false => Err(refused(input, at, "one record")),
    }
}

/// Takes the end of a record: a newline, with a `\r` before it or not,
/// or the end of the input.
#[inline(always)]
pub fn end(input: &[u8], at: &mut usize) -> Result<(), Error> {
    match &input[*at..] {
        [] => Ok(()),
        [b'\n', ..] => {
            *at += 1;
            Ok(())
        }
        [b'\r', b'\n', ..] => {
            *at += 2;
            Ok(())
        }
        _ => Err(refused(input, *at, "the end of the record")),
    }
}

/// Which line of `input` the byte at `offset` is in, the first being 1:
/// for an error of [`records`], which says where by the byte.
pub fn line_of(input: &[u8], offset: usize) -> usize {
    1 + input[..offset.min(input.len())].iter().filter(|&&b| b == b'\n').count()
}

/// The records of a buffer, a line each, one at a time. A record that
/// doesn't read is that record's error, and the next is read from the
/// line after it.
pub struct Records<'i, T> {
    input: &'i [u8],
    at: usize,
    marker: PhantomData<fn() -> T>,
}

/// The records of `input`.
pub fn records<'i, T: Scan<'i>>(input: &'i [u8]) -> Records<'i, T> {
    Records { input, at: 0, marker: PhantomData }
}

impl<'i, T> Records<'i, T> {
    /// Where the next record starts.
    pub fn offset(&self) -> usize {
        self.at
    }

    /// The same records in up to `parts` runs, cut where a line ends,
    /// for as many threads. An error's offset is still the buffer's.
    pub fn split(self, parts: usize) -> Vec<Records<'i, T>> {
        let (input, end) = (self.input, self.input.len());
        let parts = parts.clamp(1, (end - self.at).max(1));
        let mut cuts = vec![self.at];
        for part in 1..parts {
            let aim = self.at + (end - self.at) / parts * part;
            let cut = aim + line_len(&input[aim..]);
            let cut = (cut + 1).min(end);
            if cut > *cuts.last().expect("a first cut") {
                cuts.push(cut);
            }
        }
        cuts.push(end);
        cuts.windows(2)
            .filter(|w| w[0] < w[1])
            .map(|w| Records { input: &input[..w[1]], at: w[0], marker: PhantomData })
            .collect()
    }
}

impl<'i, T: Scan<'i>> Iterator for Records<'i, T> {
    type Item = Result<T, Error>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.step(T::scan)
    }
}

impl<'i, T> Records<'i, T> {
    /// The next record as `read` reads it, and its end; after one that
    /// doesn't read, the line after the one it began on.
    #[inline(always)]
    fn step(&mut self, read: impl FnOnce(&'i [u8], &mut usize) -> Result<T, Error>) -> Option<Result<T, Error>> {
        if self.at == self.input.len() {
            return None;
        }
        let mut at = self.at;
        let read = read(self.input, &mut at).and_then(|record| end(self.input, &mut at).map(|()| record));
        if read.is_err() {
            at = self.at + line_len(&self.input[self.at..]);
            at = (at + 1).min(self.input.len());
        }
        self.at = at;
        Some(read)
    }
}

/// What reading a stream's record can fail by: the stream, or the line.
#[derive(Debug)]
pub enum ReadError {
    /// The reader's own error.
    Io(std::io::Error),
    /// A line that is no record: which line, the first being 1, and
    /// what is wrong with it, at its offset in the stream.
    Syntax { line: u64, error: Error },
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e) => e.fmt(f),
            ReadError::Syntax { line, error } => write!(f, "line {line}: {error}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<std::io::Error> for ReadError {
    fn from(e: std::io::Error) -> Self {
        ReadError::Io(e)
    }
}

/// The records of a stream, a line each: standard input, a pipe, a file
/// too large to hold. One line is held at a time, and a record borrows
/// from it until the next is read.
///
/// ```
/// use parso_record::lines;
///
/// let mut input = lines(&b"12\n7\nseven\n30\n"[..]);
/// let (mut sum, mut bad) = (0, Vec::new());
/// while let Some(number) = input.read::<u32>() {
///     match number {
///         Ok(n) => sum += n,
///         Err(e) => bad.push(e.to_string()),
///     }
/// }
/// assert_eq!(sum, 49);
/// assert_eq!(bad, ["line 3: syntax error at byte 5: expected a number, found `seven`"]);
/// ```
pub struct Lines<R> {
    reader: R,
    held: Vec<u8>,
    /// Where the held line starts in the stream.
    offset: usize,
    line: u64,
}

/// The records of `reader`, to be read one at a time by [`Lines::read`].
pub fn lines<R: std::io::BufRead>(reader: R) -> Lines<R> {
    Lines { reader, held: Vec::new(), offset: 0, line: 0 }
}

impl<R: std::io::BufRead> Lines<R> {
    /// Reads the next line as a `T`, or `None` at the end of the
    /// stream. A line that is no `T` is that line's error and the next
    /// call reads the line after it; a stream that fails is an error
    /// each time it does.
    pub fn read<'a, T: Scan<'a>>(&'a mut self) -> Option<Result<T, ReadError>> {
        self.offset += self.held.len();
        self.held.clear();
        match self.reader.read_until(b'\n', &mut self.held) {
            Ok(0) => return None,
            Ok(_) => self.line += 1,
            Err(e) => return Some(Err(ReadError::Io(e))),
        }
        Some(match scan(&self.held) {
            Ok(record) => Ok(record),
            Err(e) => {
                let e = e.shifted(self.offset);
                Err(ReadError::Syntax { line: self.line, error: e })
            }
        })
    }

    /// The number of the line read last, the first being 1. A record
    /// borrows the reader, so this is asked for when the record is
    /// done with; an error has its line in it.
    pub fn line(&self) -> u64 {
        self.line
    }

    /// Where in the stream the line read last starts.
    pub fn offset(&self) -> usize {
        self.offset
    }
}
