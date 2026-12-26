//! The parso-native DOM (docs/readjson.md): a `Value` whose read and
//! write ride the same raw-tier primitives the derives emit — hand
//! MECHANISM over the shared protocol (like the `u64`/`String`
//! impls), never a second grammar. This is the type the serde-compat
//! path materializes under `Json::parse`, and the last piece before
//! the hand `Stream` deserializer can retire.
//!
//! Two shape decisions, both reversibility-driven:
//!
//! * **numbers keep their token text** (`Num(String)`): `1e3` reads
//!   as `Num("1e3")` and writes back as `1e3` — the DOM round-trips
//!   byte-exactly where a `f64` backing would re-format (serde_json
//!   reads `1e3` to `1000.0`). The text is scanner-validated on
//!   read; constructing `Value::Num` by hand is trusted (documented).
//! * **objects are order-preserving vectors** (`Obj(Vec<(String,
//!   Value)>)`): duplicate keys and their order survive, and the
//!   canonical form is stable under `write ∘ read`.

use std::borrow::Cow;

use crate::typed::{JsonSource, JsonTyped, ReadJson, WriteJson};
use crate::Error;

/// A JSON value. `'i` is the input lifetime: clean strings and
/// number spellings borrow from the document (the crate's borrowing
/// tier applied to the DOM — zero copy); escaped content owns
/// through `Cow`.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'i> {
    Null,
    Bool(bool),
    /// The number's token text (scanner-validated on read; trusted
    /// when constructed by hand).
    Num(Cow<'i, str>),
    Str(Cow<'i, str>),
    Arr(Vec<Value<'i>>),
    /// Order-preserving entries; duplicates allowed.
    Obj(Vec<(Cow<'i, str>, Value<'i>)>),
}

impl Value<'_> {
    /// A number from a float (the trusted constructor — writes via
    /// the one `write_f64`, so the `.0` rule applies).
    pub fn num(v: f64) -> Result<Value<'static>, Error> {
        let mut out = String::new();
        crate::write_f64(&mut out, v)?;
        Ok(Value::Num(Cow::Owned(out)))
    }

    /// The number as `f64` (parses the token text; `inf` for
    /// out-of-range magnitudes — matching `str::parse`).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(t) => t.parse::<f64>().ok(),
            _ => None,
        }
    }
}

impl<'i> ReadJson<'i> for Value<'i> {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Value<'i>, Error> {
        let t = cur.pull_raw();
        match t.kind {
            10 => Ok(Value::Null), // null
            8 => Ok(Value::Bool(true)),
            9 => Ok(Value::Bool(false)),
            1 => Ok(Value::Num(std::borrow::Cow::Borrowed(cur.text_i(t)))),
            0 => {
                let body =
                    cur.borrow_range(t.start + 1, t.start + t.len - 1);
                if !body.as_bytes().contains(&b'\\') {
                    Ok(Value::Str(Cow::Borrowed(body)))
                } else {
                    Ok(Value::Str(
                        crate::unescape_value(body)?,
                    ))
                }
            }
            4 => {
                // '['
                cur.f_enter("")?;
                let mut out = Vec::new();
                if cur.peek_raw().kind != 5 {
                    loop {
                        cur.f_bump();
                        out.push(Value::read(cur)?);
                        let s = cur.pull_raw();
                        match s.kind {
                            6 => continue,
                            5 => break,
                            _ => return Err(cur.tok_err(s, "expected ',' or ']'")),
                        }
                    }
                } else {
                    cur.consume_peeked();
                }
                cur.f_exit();
                Ok(Value::Arr(out))
            }
            2 => {
                // '{'
                cur.f_enter("")?;
                let mut out = Vec::new();
                let mut t = cur.pull_raw();
                if t.kind != 3 {
                    loop {
                        if t.kind != 0 {
                            return Err(cur.tok_err(t, "expected a string key"));
                        }
                        let ks = t.start + 1;
                        let ke = t.start + t.len - 1;
                        let raw = cur.borrow_range(ks, ke);
                        let key = if raw.as_bytes().contains(&b'\\') {
                            crate::unescape_value(raw)?
                        } else {
                            Cow::Borrowed(raw)
                        };
                        let c = cur.pull_raw();
                        if c.kind != 7 {
                            return Err(cur.tok_err(c, "expected ':'"));
                        }
                        cur.f_key_dyn(&key);
                        let v = Value::read(cur)?;
                        out.push((key, v));
                        let s = cur.pull_raw();
                        match s.kind {
                            6 => {
                                t = cur.pull_raw();
                                if t.kind == 3 {
                                    return Err(cur.tok_err(t, "expected a string key"));
                                }
                                continue;
                            }
                            3 => break,
                            _ => return Err(cur.tok_err(s, "expected ',' or '}'")),
                        }
                    }
                }
                cur.f_exit();
                Ok(Value::Obj(out))
            }
            _ => Err(cur.tok_err(t, "expected a value")),
        }
    }
}

impl WriteJson for Value<'_> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(true) => out.push_str("true"),
            Value::Bool(false) => out.push_str("false"),
            Value::Num(text) => out.push_str(text),
            Value::Str(s) => crate::write_json_string(s, out),
            Value::Arr(items) => {
                out.reserve(items.len().saturating_mul(crate::RECORD_HINT));
                out.push('[');
                let mut first = true;
                for v in items {
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    v.write(out)?;
                }
                out.push(']');
            }
            Value::Obj(entries) => {
                out.reserve(entries.len().saturating_mul(crate::RECORD_HINT));
                out.push('{');
                let mut first = true;
                for (k, v) in entries {
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    crate::write_json_string(k, out);
                    out.push(':');
                    v.write(out)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }
}
