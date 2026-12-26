//! The parso-native DOM (docs/readjson.md): a `Value` whose read and
//! write ride the same raw-tier primitives the derives emit — hand
//! MECHANISM over the shared protocol (like the `u64`/`String`
//! impls), never a second grammar. This is the type the serde-compat
//! path materializes under `Json::parse`, and the last piece before
//! the hand `Stream` deserializer can retire.
//!
//! Two shape decisions, both reversibility-driven:
//!
//! * **numbers keep their token text** (`Num(NumText)`): `1e3` reads
//!   as `Num("1e3")` and writes back as `1e3` — the DOM round-trips
//!   byte-exactly where a `f64` backing would re-format (serde_json
//!   reads `1e3` to `1000.0`). And the text is VALIDATED BY
//!   CONSTRUCTION: `NumText::new` runs the grammar's own recognizer
//!   (`scan_one` — the compiled one-token core, never a hand-written
//!   number grammar), so the public surface cannot hold garbage;
//!   the read path's texts arrive pre-proven by the scanner.
//! * **objects are order-preserving vectors** (`Obj(Vec<(String,
//!   Value)>)`): duplicate keys and their order survive, and the
//!   canonical form is stable under `write ∘ read`.

use std::borrow::Cow;

use crate::typed::{JsonSource, JsonTyped, ReadJson, WriteJson};
use crate::Error;

/// A number's token text, **validated by construction** — the enum's
/// public surface cannot hold garbage. [`NumText::new`] runs the
/// grammar's own recognizer (`JsonTok::scan_one`, the compiled
/// one-token core — never a hand-written number grammar) and accepts
/// only texts that lex as exactly one `Num` token. The read path
/// uses the internal [`NumText::from_scanner`] (the scanner already
/// proved the token); there is no unchecked public way in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumText<'i>(Cow<'i, str>);

impl<'i> NumText<'i> {
    /// Validates `s` through the grammar's own recognizer: accepted
    /// iff it lexes as exactly one `Num` token covering all of `s`
    /// (`"0"`, `"-2.5e10"`, `"1E+3"` yes; `"abc"`, `"1."`, `"01"`,
    /// `"+1"` no — the scanner's maximal munch makes `"01"` two
    /// tokens, so it rejects exactly like the walk does).
    pub fn new(s: &str) -> Option<NumText<'static>> {
        use parso_core::scanner::Scanner;
        // the grammar's baked scanner (the same compiled one-token
        // core the fused cursor rides)
        type Tok = crate::jsontoken::JsonToken;
        match Tok::scan_one(s.as_bytes(), 0) {
            Ok((1, len)) if len == s.len() => {
                Some(NumText(Cow::Owned(s.to_owned())))
            }
            _ => None,
        }
    }

    /// The read path's constructor — the scanner already proved the
    /// token this text came from.
    pub(crate) fn from_scanner(text: Cow<'i, str>) -> NumText<'i> {
        NumText(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for NumText<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

/// A JSON value. `'i` is the input lifetime: clean strings and
/// number spellings borrow from the document (the crate's borrowing
/// tier applied to the DOM — zero copy); escaped content owns
/// through `Cow`.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'i> {
    Null,
    Bool(bool),
    /// The number's token text — validated by construction
    /// ([`NumText`]; the grammar's own recognizer at the door).
    Num(NumText<'i>),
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
        // write_f64's output is grammar-valid by construction
        Ok(Value::Num(NumText::from_scanner(Cow::Owned(out))))
    }

    /// The number as `f64` (parses the token text; `inf` for
    /// out-of-range magnitudes — matching `str::parse`).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(t) => t.as_str().parse::<f64>().ok(),
            _ => None,
        }
    }
}

#[allow(non_upper_case_globals)] // the kind ABI consts in patterns
impl<'i> ReadJson<'i> for Value<'i> {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Value<'i>, Error> {
        let t = cur.pull_raw();
        if t.is_end() {
            // the protocol's channel, explicit: end or a stuck byte —
            // tok_err surfaces the recorded lexer error
            return Err(cur.tok_err(t, "expected a value"));
        }
        // the kinds, exhaustively: a new token kind is a COMPILE
        // ERROR here until the DOM classifies it
        match crate::jsontoken::kind_of(t.kind as usize) {
            // the structural four, named — never a silent `_`
            crate::jsontoken::JsonToken::RBrace
            | crate::jsontoken::JsonToken::RBracket
            | crate::jsontoken::JsonToken::Comma
            | crate::jsontoken::JsonToken::Colon => {
                Err(cur.tok_err(t, "expected a value"))
            }
            crate::jsontoken::JsonToken::Null => Ok(Value::Null),
            crate::jsontoken::JsonToken::True => Ok(Value::Bool(true)),
            crate::jsontoken::JsonToken::False => Ok(Value::Bool(false)),
            crate::jsontoken::JsonToken::Num => Ok(Value::Num(NumText::from_scanner(Cow::Borrowed(
                cur.text_i(t),
            )))),
            crate::jsontoken::JsonToken::Str => {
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
            crate::jsontoken::JsonToken::LBracket => {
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
            crate::jsontoken::JsonToken::LBrace => {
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
        }
    }
}

impl WriteJson for Value<'_> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(true) => out.push_str("true"),
            Value::Bool(false) => out.push_str("false"),
            Value::Num(text) => out.push_str(text.as_str()),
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
