//! [`WriteJson`], [`write`], and the trait for the std types.

use crate::grammar::json_grammar::spelling as sp;
use crate::number::{write_f64, write_i64, write_u64};
use crate::string::write_json_string;
use crate::Error;
use std::collections::{BTreeMap, HashMap};

/// Writes a token as the lexer spells it, one of `json_grammar::spelling`. A
/// one-byte token is pushed as a `char` made in a constant, which is the push the
/// writers did when they spelled punctuation themselves, instruction for
/// instruction in the DOM's writer; `push_str` of one byte wrote arrays of numbers
/// 13% to 22% slower.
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

/// The writer twin (docs/writejson.md): a type that writes itself to
/// one value position by direct text emission — the derive lowers
/// structs the same way [`ReadJson`]'s does, over the shared helpers
/// (`write_u64`, `write_f64`, the derived escaper), no serde
/// dispatch, no tree.
///
/// **The reversibility contract** (the original's `print`): the law
/// is totality-plus-section — `read::<T>(write(v)) == v` for every
/// `v: T` this tier reads. Its one forced consequence: `Option`
/// *fields* in the derive write `None` as **absent** (read's Option
/// fields are null-rejecting, so emitting `null` would break the
/// section law); `Option<T>` at *value* positions writes `null`,
/// mirroring read.
pub trait WriteJson {
    fn write(&self, out: &mut String) -> Result<(), Error>;
}

/// Writes one value to a fresh string (the `read` twin).
pub fn write<T: WriteJson + ?Sized>(value: &T) -> Result<String, Error> {
    let mut out = String::new();
    value.write(&mut out)?;
    Ok(out)
}

macro_rules! write_int {
    ($($t:ty => $w:ident),*) => {$(
        impl WriteJson for $t {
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

impl WriteJson for f32 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_f64(out, *self as f64)
    }
}
impl WriteJson for f64 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_f64(out, *self)
    }
}

impl WriteJson for bool {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push_str(if *self { "true" } else { "false" });
        Ok(())
    }
}

impl WriteJson for str {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_json_string(self, out);
        Ok(())
    }
}
impl WriteJson for String {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_json_string(self, out);
        Ok(())
    }
}
impl<'a> WriteJson for std::borrow::Cow<'a, str> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_json_string(self, out);
        Ok(())
    }
}
impl<'a, T: WriteJson + ?Sized> WriteJson for &'a T {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteJson> WriteJson for Option<T> {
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

fn write_map<'a, V: WriteJson + 'a>(
    entries: impl Iterator<Item = (&'a String, &'a V)>,
    out: &mut String,
) -> Result<(), Error> {
    crate::spell!(out, sp::LBrace);
    for (i, (k, v)) in entries.enumerate() {
        if i > 0 {
            crate::spell!(out, sp::Comma);
        }
        k.write(out)?;
        crate::spell!(out, sp::Colon);
        v.write(out)?;
    }
    crate::spell!(out, sp::RBrace);
    Ok(())
}

impl<V: WriteJson> WriteJson for BTreeMap<String, V> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

/// In the map's own iteration order, so not stable across runs.
impl<V: WriteJson, H> WriteJson for HashMap<String, V, H> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

impl<T: WriteJson> WriteJson for Vec<T> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.reserve(self.len().saturating_mul(RECORD_HINT));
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

impl WriteJson for () {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::spell!(out, sp::LBracket); crate::spell!(out, sp::RBracket);
        Ok(())
    }
}

macro_rules! tuple_json {
    ($T0:ident 0 $(, $T:ident $i:tt)*) => {
    impl<$T0: WriteJson $(, $T: WriteJson)*> WriteJson for ($T0, $($T,)*) {
        fn write(&self, out: &mut String) -> Result<(), Error> {
            crate::spell!(out, sp::LBracket);
            WriteJson::write(&self.0, out)?;
            $(
                crate::spell!(out, sp::Comma);
                WriteJson::write(&self.$i, out)?;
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

impl<T: WriteJson + ?Sized> WriteJson for Box<T> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        (**self).write(out)
    }
}
