//! [`write`](fn@write), [`Writer`], and `Write<Toml>` for the std types.
//!
//! A table's plain values are written before the tables in it, which
//! are written under headers of their own, so nothing is written until
//! the value is whole: a [`Writer`] takes a value piece by piece, as a
//! writer of bytes would, and the document is written from what it
//! holds.

use crate::{Datetime, Error, Toml};
use parso_format::escape::{EscapeMap, EscapeSpec};
use parso_format::Write;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

/// Writes a document, which is a table: a struct, a map, a
/// [`Value::Table`](crate::Value).
///
/// What is written reads back as it was, by [`read`](crate::read) and
/// by any reader of the format.
pub fn write<T: Write<Toml> + ?Sized>(value: &T) -> Result<String, Error> {
    let mut text = String::new();
    write_into(value, &mut text)?;
    Ok(text)
}

/// [`write`](fn@write) into `sink`, an [`std::io::Write`]: the document is made
/// whole and then written into the sink. A failure of the sink is an
/// [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Toml> + ?Sized>(value: &T, mut sink: impl std::io::Write) -> Result<(), Error> {
    let text = write(value)?;
    sink.write_all(text.as_bytes()).map_err(Error::io)
}

/// [`write`](fn@write) appended to `text`; where the write fails, `text` is as it
/// was. A document appended to another reads as one only where their
/// tables do not meet.
pub fn write_into<T: Write<Toml> + ?Sized>(value: &T, text: &mut String) -> Result<(), Error> {
    let mut out = Writer::default();
    value.write(&mut out)?;
    match out.done {
        Some(Made::Table(pairs)) if out.open.is_empty() => {
            text.reserve(out.text.len() * 2);
            table(text, &mut String::new(), &out.text, &pairs);
            Ok(())
        }
        Some(made) if out.open.is_empty() => {
            Err(Error::custom(format!("a document is a table, and this is {}", made.name())))
        }
        _ => Err(Error::custom("a container was left short of the items it said")),
    }
}

/// What a value is written into.
#[derive(Default)]
pub struct Writer {
    /// The containers still short of items, innermost last.
    open: Vec<Open>,
    done: Option<Made>,
    /// Every string and key written so far, end to end: a [`Text`] is a
    /// part of it, so a string costs no allocation of its own.
    text: String,
}

/// Where a string stands in [`Writer::text`].
type Text = (usize, usize);

struct Open {
    left: usize,
    holds: Holds,
}

enum Holds {
    /// A table's pairs, and the key whose value is to come.
    Table(Vec<(Text, Made)>, Option<Text>),
    Array(Vec<Made>),
}

/// A value as it will be written.
enum Made {
    /// `None`, which the format has nothing for: a table's key that
    /// holds it is left out.
    Nothing,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Datetime(Datetime),
    /// A string, not yet spelled: it may be a key.
    Text(Text),
    Array(Vec<Made>),
    Table(Vec<(Text, Made)>),
}

impl Made {
    fn name(&self) -> &'static str {
        match self {
            Made::Nothing => "nothing",
            Made::Integer(_) => "an integer",
            Made::Float(_) => "a float",
            Made::Boolean(_) => "a boolean",
            Made::Datetime(_) => "a date or time",
            Made::Text(_) => "a string",
            Made::Array(_) => "an array",
            Made::Table(_) => "a table",
        }
    }
}

impl Writer {
    /// Puts a whole value where the next is due.
    fn put(&mut self, mut made: Made) -> Result<(), Error> {
        loop {
            let Some(open) = self.open.last_mut() else {
                return match self.done.replace(made) {
                    None => Ok(()),
                    Some(_) => Err(Error::custom("two values were written where one is")),
                };
            };
            match &mut open.holds {
                Holds::Array(items) => match made {
                    Made::Nothing => return Err(Error::custom("an array can't hold `None`: the format has no value for it")),
                    made => items.push(made),
                },
                Holds::Table(pairs, key) => match (key.take(), made) {
                    (None, Made::Text(name)) => {
                        *key = Some(name);
                        return Ok(());
                    }
                    (None, made) => return Err(Error::custom(format!("a table's key is a string, and this is {}", made.name()))),
                    (Some(_), Made::Nothing) => {}
                    (Some(name), made) => pairs.push((name, made)),
                },
            }
            open.left -= 1;
            if open.left > 0 {
                return Ok(());
            }
            // The container is whole, and is the value its own holds next.
            made = match self.open.pop().expect("it was just there").holds {
                Holds::Array(items) => Made::Array(items),
                Holds::Table(pairs, _) => Made::Table(pairs),
            };
        }
    }

    /// Begins a table of `len` keys, each written as a string and then
    /// its value.
    pub fn table(&mut self, len: usize) -> Result<(), Error> {
        self.deeper()?;
        match len {
            0 => self.put(Made::Table(Vec::new())),
            _ => {
                self.open.push(Open { left: len, holds: Holds::Table(Vec::with_capacity(len), None) });
                Ok(())
            }
        }
    }

    /// A table or an array may open here: one past the depth the reader
    /// reads, the document's table a level, is refused.
    fn deeper(&self) -> Result<(), Error> {
        match self.open.len() >= <crate::Toml as crate::Format>::LIMITS.depth {
            true => Err(parso_format::nest::too_deep(<crate::Toml as crate::Format>::LIMITS.depth)),
            false => Ok(()),
        }
    }

    /// Begins an array of `len` items.
    pub fn array(&mut self, len: usize) -> Result<(), Error> {
        self.deeper()?;
        match len {
            0 => self.put(Made::Array(Vec::new())),
            _ => {
                self.open.push(Open { left: len, holds: Holds::Array(Vec::with_capacity(len)) });
                Ok(())
            }
        }
    }

    /// A string, or a table's key.
    pub fn string(&mut self, text: &str) -> Result<(), Error> {
        let from = self.text.len();
        self.text.push_str(text);
        self.put(Made::Text((from, self.text.len())))
    }

    pub fn integer(&mut self, n: i64) -> Result<(), Error> {
        self.put(Made::Integer(n))
    }

    /// A float, written so that it reads back as the same one: with a
    /// point or an exponent, `inf`, `nan`.
    pub fn float(&mut self, f: f64) -> Result<(), Error> {
        self.put(Made::Float(f))
    }

    pub fn boolean(&mut self, b: bool) -> Result<(), Error> {
        self.put(Made::Boolean(b))
    }

    pub fn datetime(&mut self, datetime: &Datetime) -> Result<(), Error> {
        self.put(Made::Datetime(*datetime))
    }

    /// `None`: a key that holds it is not written.
    pub fn nothing(&mut self) -> Result<(), Error> {
        self.put(Made::Nothing)
    }
}

/// A key as a line has it: bare where it may be, in quotes otherwise.
fn key(out: &mut String, name: &str) {
    let bare = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    match bare {
        true => out.push_str(name),
        false => string(out, name),
    }
}

/// What a basic string holds escaped: the controls, DEL among them,
/// and its quote and escape mark.
const ESCAPED: EscapeSpec<3> = EscapeSpec { ceiling: 0x20, needles: [b'"', b'\\', 0x7F] };

/// How a byte of [`ESCAPED`] is written: by its letter where it has one,
/// else as `\uXXXX`.
struct Escapes;

impl EscapeMap for Escapes {
    fn simple(&self, b: u8) -> Option<char> {
        Some(match b {
            b'"' | b'\\' => b as char,
            b'\n' => 'n',
            b'\r' => 'r',
            b'\t' => 't',
            0x08 => 'b',
            0x0C => 'f',
            _ => return None,
        })
    }

    fn control(&self, b: u8, out: &mut String) {
        write!(out, "\\u{:04X}", b).expect("a String takes it")
    }
}

/// A basic string: what can't stand in one as it is, escaped.
fn string(out: &mut String, text: &str) {
    out.push('"');
    ESCAPED.escape_into(text, out, &Escapes);
    out.push('"');
}

/// A value on one line: what stands after `=` and in an array.
fn inline(out: &mut String, text: &str, made: &Made) {
    match made {
        Made::Nothing => unreachable!("nothing is kept"),
        Made::Integer(n) => write!(out, "{n}").expect("a String takes it"),
        Made::Float(f) if f.is_nan() => out.push_str("nan"),
        Made::Float(f) if f.is_infinite() => out.push_str(if *f < 0.0 { "-inf" } else { "inf" }),
        Made::Float(f) => write!(out, "{f:?}").expect("a String takes it"),
        Made::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Made::Datetime(datetime) => write!(out, "{datetime}").expect("a String takes it"),
        Made::Text((from, to)) => string(out, &text[*from..*to]),
        Made::Array(items) => {
            out.push('[');
            for (place, item) in items.iter().enumerate() {
                if place > 0 {
                    out.push_str(", ");
                }
                inline(out, text, item);
            }
            out.push(']');
        }
        Made::Table(pairs) => {
            out.push('{');
            for (place, (name, value)) in pairs.iter().enumerate() {
                out.push_str(if place > 0 { ", " } else { " " });
                key(out, &text[name.0..name.1]);
                out.push_str(" = ");
                inline(out, text, value);
            }
            out.push_str(if pairs.is_empty() { "}" } else { " }" });
        }
    }
}

/// Whether a value gets headers of its own: an array of tables, and not
/// an empty one, which says nothing of what it is of.
fn tables(made: &Made) -> bool {
    matches!(made, Made::Array(items) if !items.is_empty() && items.iter().all(|item| matches!(item, Made::Table(_))))
}

/// A table's lines: its plain values, then each table in it under its
/// header and each array of tables under one a table. `path` is the
/// header's key so far.
fn table(out: &mut String, path: &mut String, text: &str, pairs: &[(Text, Made)]) {
    for (name, value) in pairs {
        if !matches!(value, Made::Table(_)) && !tables(value) {
            key(out, &text[name.0..name.1]);
            out.push_str(" = ");
            inline(out, text, value);
            out.push('\n');
        }
    }
    for (name, value) in pairs {
        if !matches!(value, Made::Table(_)) && !tables(value) {
            continue;
        }
        let len = path.len();
        if len > 0 {
            path.push('.');
        }
        key(path, &text[name.0..name.1]);
        let mut under = |out: &mut String, open: &str, close: &str, pairs: &[(Text, Made)]| {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(open);
            out.push_str(path);
            out.push_str(close);
            out.push('\n');
            table(out, path, text, pairs);
        };
        match value {
            Made::Table(pairs) => under(out, "[", "]", pairs),
            Made::Array(items) if tables(value) => {
                for item in items {
                    let Made::Table(pairs) = item else {
                        unreachable!("an array of tables");
                    };
                    under(out, "[[", "]]", pairs);
                }
            }
            _ => {}
        }
        path.truncate(len);
    }
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl Write<Toml> for $t {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                match i64::try_from(*self) {
                    Ok(n) => out.integer(n),
                    Err(_) => Err(Error::custom(format!("{self} does not fit a 64-bit integer, the format's only one"))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

impl Write<Toml> for f64 {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.float(*self)
    }
}

impl Write<Toml> for f32 {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.float(f64::from(*self))
    }
}

impl Write<Toml> for bool {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.boolean(*self)
    }
}

impl Write<Toml> for Datetime {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.datetime(self)
    }
}

/// A moment as an offset date-time in UTC, to the nanosecond.
impl Write<Toml> for std::time::SystemTime {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        use crate::datetime::{Date, Offset, Time};
        let outside = || Error::custom(format!("{self:?} is outside the years 0 to 9999, which TOML writes"));
        let (secs, nanos) = parso_format::time::to_unix(*self).ok_or_else(outside)?;
        let (y, month, day) = parso_format::time::civil_from_days(secs.div_euclid(86_400));
        let date = u16::try_from(y).ok().and_then(|y| Date::new(y, month as u8, day as u8)).ok_or_else(outside)?;
        let s = secs.rem_euclid(86_400);
        let time = Time::new((s / 3600) as u8, (s / 60 % 60) as u8, (s % 60) as u8, nanos).ok_or_else(outside)?;
        out.datetime(&Datetime::OffsetDateTime(date, time, Offset::Z))
    }
}

impl Write<Toml> for str {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.string(self)
    }
}

impl Write<Toml> for String {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.string(self)
    }
}

/// `None` is a key not written; an array can't hold one.
impl<T: Write<Toml>> Write<Toml> for Option<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => out.nothing(),
        }
    }
}

/// `()` is a table of no keys, the format having no null: an empty
/// document, `{}` in a table. What a unit struct is written as.
impl Write<Toml> for () {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.table(0)
    }
}

impl<T: Write<Toml>> Write<Toml> for [T] {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.array(self.len())?;
        self.iter().try_for_each(|item| item.write(out))
    }
}

impl<T: Write<Toml>> Write<Toml> for Vec<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.as_slice().write(out)
    }
}

impl<K: parso_format::TextKey, V: Write<Toml>> Write<Toml> for BTreeMap<K, V> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.table(self.len())?;
        self.iter().try_for_each(|(key, value)| {
            out.string(&key.to_text())?;
            value.write(out)
        })
    }
}

impl<K: parso_format::TextKey, V: Write<Toml>, S> Write<Toml> for HashMap<K, V, S> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.table(self.len())?;
        self.iter().try_for_each(|(key, value)| {
            out.string(&key.to_text())?;
            value.write(out)
        })
    }
}

/// A tuple as an array of as many items, up to twelve.
macro_rules! tuples {
    ($(($len:literal: $($t:ident $i:tt),+))*) => {$(
        impl<$($t: Write<Toml>),+> Write<Toml> for ($($t,)+) {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                out.array($len)?;
                $( self.$i.write(out)?; )+
                Ok(())
            }
        }
    )*};
}
tuples! {
    (1: A 0)
    (2: A 0, B 1)
    (3: A 0, B 1, C 2)
    (4: A 0, B 1, C 2, D 3)
    (5: A 0, B 1, C 2, D 3, E 4)
    (6: A 0, B 1, C 2, D 3, E 4, F 5)
    (7: A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (8: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (9: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (10: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (11: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (12: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}

/// `value` as it stands after `=`, on one line: a table an inline one.
/// `None` is refused, being nothing to write.
pub(crate) fn value_text<T: Write<Toml> + ?Sized>(value: &T) -> Result<String, Error> {
    let mut out = Writer::default();
    value.write(&mut out)?;
    match out.done {
        Some(Made::Nothing) => Err(Error::custom("`None` is no value to put in a document")),
        Some(made) if out.open.is_empty() => {
            let mut text = String::new();
            inline(&mut text, &out.text, &made);
            Ok(text)
        }
        _ => Err(Error::custom("a container was left short of the items it said")),
    }
}

/// A key's parts as a line or a header has them, bare where they may be.
pub(crate) fn key_text<S: AsRef<str>>(parts: &[S]) -> String {
    let mut out = String::new();
    for (place, part) in parts.iter().enumerate() {
        if place > 0 {
            out.push('.');
        }
        key(&mut out, part.as_ref());
    }
    out
}

// A flattened map writes its pairs among the struct's own.
parso_format::write_fields_of_maps!(crate::Toml, crate::grammar::put::str);
