//! [`write`](fn@write), and [`Write`] in JSON for the std types: direct text
//! emission, no serde dispatch and no tree.
//!
//! **The round trip**: `read::<T>(write(v)) == v` for every `v: T` the
//! derive reads. `Option`
//! *fields* in the derive write `None` as **absent**, which reads back
//! as `None` as `null` does; `Option<T>` at *value* positions, where
//! nothing can be absent, writes `null`.

use crate::grammar::json::grammar::spelling as sp;
use crate::number::{write_f64, write_i64, write_u64};
use crate::string::write_json_string;
use crate::{Error, Json};
use parso_format::Write;
use parso_format::TextKey;
use std::collections::{BTreeMap, HashMap};

/// Writes a token as the lexer spells it, one of `json_grammar::spelling`. A
/// one-byte token is pushed as a `char` made in a constant, which is the push the
/// writers did when they spelled punctuation themselves, instruction for
/// instruction in the DOM's writer; `push_str` of one byte measured slower on
/// arrays of numbers.
#[macro_export]
macro_rules! spell {
    ($out:expr, $token:expr) => {{
        const TOKEN: &str = $token;
        const FIRST: char = TOKEN.as_bytes()[0] as char;
        if TOKEN.len() == 1 {
            $out.push(FIRST)
        } else {
            $out.push_str(TOKEN)
        }
    }};
}

/// The per-record capacity calibration for sequence writers
/// (measured ~9% of typed to_string — one reserve up front beats
/// growth).
pub const RECORD_HINT: usize = 96;

/// The room given up front to `items`: `RECORD_HINT` each for a record,
/// less for a smaller element (a byte's text is at most four, `255,`),
/// so a long `Vec<u8>` is not given 96 bytes an element.
#[inline]
pub fn room<T>(items: &[T]) -> usize {
    items.len().saturating_mul(RECORD_HINT.min(4 * std::mem::size_of::<T>() + 4))
}

/// The room given up front to a sequence of elements of a kind not
/// known, held to 65,536 records' (6 MiB): what more there is, the
/// string grows into.
#[inline]
pub fn room_unknown(len: usize) -> usize {
    len.min(1 << 16) * RECORD_HINT
}

/// Writes one value to a fresh string (the `read` twin).
pub fn write<T: Write<Json> + ?Sized>(value: &T) -> Result<String, Error> {
    let mut out = String::new();
    value.write(&mut out)?;
    Ok(out)
}

/// [`write`](fn@write) appended to `out`, a string kept for the next value: a
/// loop of writes into one string allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Json> + ?Sized>(value: &T, out: &mut String) -> Result<(), Error> {
    parso_format::sink::append(out, |out| value.write(out))
}

/// [`write`](fn@write) into `sink`, an [`std::io::Write`]: the value is written
/// into a string and the string into the sink, whole. A failure of the
/// sink is an [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Json> + ?Sized>(value: &T, mut sink: impl std::io::Write) -> Result<(), Error> {
    let text = write(value)?;
    sink.write_all(text.as_bytes()).map_err(Error::io)
}

/// [`write`](fn@write) laid out for a reader: each member and item on a line of
/// its own, `indent` once more for each level it is in, `": "` between
/// a key and its value, and an empty object or array as `{}` and `[]`.
/// `write_pretty(v, "  ")` is what `serde_json::to_string_pretty` writes.
pub fn write_pretty<T: Write<Json> + ?Sized>(value: &T, indent: &str) -> Result<String, Error> {
    let compact = write(value)?;
    let mut out = String::with_capacity(compact.len() * 2);
    pretty_into(&compact, indent, &mut out)?;
    Ok(out)
}

/// JSON text laid out as [`write_pretty`] lays out a value: `text` is
/// held to be JSON, as what [`write`](fn@write) gives is, and the whitespace
/// between its tokens is replaced. A string's bytes are kept as they
/// are. Nesting past the readers' depth limit is refused as they refuse
/// it: each level is an indent more on every line inside it.
pub fn pretty(text: &str, indent: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len() * 2);
    pretty_into(text, indent, &mut out)?;
    Ok(out)
}

fn pretty_into(text: &str, indent: &str, out: &mut String) -> Result<(), Error> {
    let max = <Json as crate::Format>::LIMITS.depth;
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(indent);
        }
    };
    let mut i = 0;
    // The text between structural bytes is copied in runs.
    let mut run = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                // To the closing quote, past every escaped byte.
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' => {
                out.push_str(&text[run..i]);
                run = i + 1;
            }
            open @ (b'{' | b'[') => {
                out.push_str(&text[run..=i]);
                let close = if open == b'{' { b'}' } else { b']' };
                let mut next = i + 1;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if bytes.get(next) == Some(&close) {
                    out.push(close as char);
                    i = next + 1;
                    run = i;
                    continue;
                }
                if depth == max {
                    return Err(Error::limit(i, "nesting", max));
                }
                depth += 1;
                newline(out, depth);
                run = i + 1;
            }
            b'}' | b']' => {
                out.push_str(&text[run..i]);
                depth = depth.saturating_sub(1);
                newline(out, depth);
                run = i;
            }
            b',' => {
                out.push_str(&text[run..=i]);
                newline(out, depth);
                run = i + 1;
            }
            b':' => {
                out.push_str(&text[run..=i]);
                out.push(' ');
                run = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&text[run..]);
    Ok(())
}

macro_rules! write_int {
    ($($t:ty => $w:ident),*) => {$(
        impl Write<Json> for $t {
            #[inline]
            fn write(&self, out: &mut String) -> Result<(), Error> {
                $w(out, *self as _);
                Ok(())
            }
        }
    )*};
}
write_int!(u8 => write_u64, u16 => write_u64, u32 => write_u64,
    u64 => write_u64, usize => write_u64,
    i8 => write_i64, i16 => write_i64, i32 => write_i64,
    i64 => write_i64, isize => write_i64);

/// Past 64 bits as its digits, which a JSON number holds whole.
macro_rules! write_wide {
    ($($t:ty),*) => {$(
        impl Write<Json> for $t {
            fn write(&self, out: &mut String) -> Result<(), Error> {
                use std::fmt::Write as _;
                write!(out, "{self}").expect("a String takes it");
                Ok(())
            }
        }
    )*};
}
write_wide!(u128, i128);

/// A moment as RFC 3339 text in UTC, to the nanosecond.
impl Write<Json> for std::time::SystemTime {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        parso_format::time::system_time_text(*self).map_err(Error::custom)?.as_str().write(out)
    }
}

impl Write<Json> for f32 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::number::write_f32(out, *self)
    }
}
impl Write<Json> for f64 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_f64(out, *self)
    }
}

impl Write<Json> for bool {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push_str(if *self { "true" } else { "false" });
        Ok(())
    }
}

impl Write<Json> for str {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_json_string(self, out);
        Ok(())
    }
}
impl Write<Json> for String {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_json_string(self, out);
        Ok(())
    }
}

impl<T: Write<Json>> Write<Json> for Option<T> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match self {
            // null at VALUE positions (mirrors read: None reads back
            // from null inside arrays and nested values).
            ::core::option::Option::None => {
                crate::spell!(out, sp::Null);
            }
            ::core::option::Option::Some(v) => v.write(out)?,
        }
        Ok(())
    }
}

fn write_map<'a, K: TextKey + 'a, V: Write<Json> + 'a>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
    out: &mut String,
) -> Result<(), Error> {
    crate::spell!(out, sp::LBrace);
    for (i, (k, v)) in entries.enumerate() {
        if i > 0 {
            crate::spell!(out, sp::Comma);
        }
        (*k.to_text()).write(out)?;
        crate::spell!(out, sp::Colon);
        v.write(out)?;
    }
    crate::spell!(out, sp::RBrace);
    Ok(())
}

impl<K: TextKey, V: Write<Json>> Write<Json> for BTreeMap<K, V> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

/// In the map's own iteration order, so not stable across runs.
impl<K: TextKey, V: Write<Json>, H> Write<Json> for HashMap<K, V, H> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

impl<T: Write<Json>> Write<Json> for Vec<T> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        self.as_slice().write(out)
    }
}

impl<T: Write<Json>> Write<Json> for [T] {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.reserve(room(self));
        crate::spell!(out, sp::LBracket);
        let mut first = true;
        for v in self {
            if !first {
                crate::spell!(out, sp::Comma);
            }
            first = false;
            v.write(out)?;
        }
        crate::spell!(out, sp::RBracket);
        Ok(())
    }
}

impl Write<Json> for () {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::spell!(out, sp::LBracket); crate::spell!(out, sp::RBracket);
        Ok(())
    }
}

macro_rules! tuple_json {
    ($T0:ident 0 $(, $T:ident $i:tt)*) => {
    impl<$T0: Write<Json> $(, $T: Write<Json>)*> Write<Json> for ($T0, $($T,)*) {
        fn write(&self, out: &mut String) -> Result<(), Error> {
            crate::spell!(out, sp::LBracket);
            Write::<Json>::write(&self.0, out)?;
            $(
                crate::spell!(out, sp::Comma);
                Write::<Json>::write(&self.$i, out)?;
            )*
            crate::spell!(out, sp::RBracket);
            Ok(())
        }
    }
    };
}
tuple_json!(T0 0);
tuple_json!(T0 0, T1 1);
tuple_json!(T0 0, T1 1, T2 2);
tuple_json!(T0 0, T1 1, T2 2, T3 3);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7, T8 8);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7, T8 8, T9 9);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7, T8 8, T9 9, T10 10);
tuple_json!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7, T8 8, T9 9, T10 10, T11 11);

/// A value's text as it was read, written as it stood.
impl Write<Json> for parso_format::Raw<'_> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match std::str::from_utf8(self.0) {
            Ok(text) => {
                out.push_str(text);
                Ok(())
            }
            Err(e) => Err(Error::custom(e)),
        }
    }
}

/// A key among a struct's pairs, a flattened map's: the comma where a
/// pair is before it, the key, the colon.
fn put_key(out: &mut String, key: &str) -> Result<(), Error> {
    if !out.ends_with('{') {
        crate::spell!(out, sp::Comma);
    }
    key.write(out)?;
    crate::spell!(out, sp::Colon);
    Ok(())
}

parso_format::write_fields_of_maps!(crate::Json, put_key);
