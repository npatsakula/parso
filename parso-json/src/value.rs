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

use crate::grammar::json_grammar::spelling as sp;
use std::borrow::Cow;

use crate::number::{parse_f64, write_f64};
use crate::string::{unescape, write_json_string};
use crate::write::RECORD_HINT;
use crate::{Error, Json, Read, Reader, Write};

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
        type Tok = crate::grammar::jsontoken::JsonToken;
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
///
/// The tag is a word, as wide as what follows it: a `Result<Value, Error>`
/// keeps its error in the tag's spare values, and with a byte of tag a
/// value moved out of one went across in pieces, around the padding.
#[derive(Clone, Debug, PartialEq)]
#[repr(u64)]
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
        write_f64(&mut out, v)?;
        // write_f64's output is grammar-valid by construction
        Ok(Value::Num(NumText::from_scanner(Cow::Owned(out))))
    }

    /// The number as `f64` (parses the token text; `inf` for
    /// out-of-range magnitudes — matching `str::parse`).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(t) => parse_f64(t.as_str()),
            _ => None,
        }
    }
}

/// A step taken, or the error for the token it refused: `choose` on a
/// token pulled and held, or `accept` of one.
macro_rules! step {
    ($cur:ident, choose $at:expr, $held:ident) => {
        match $at.choose($held.kind()) {
            Ok(choice) => choice,
            Err(refused) => return Err($cur.refused_held((refused, $held.tok()))),
        }
    };
    ($cur:ident, $at:expr, $held:expr) => {
        match $at.accept($held) {
            Ok(next) => next,
            Err(refused) => return Err($cur.refused_held(refused)),
        }
    };
}

/// The DOM reads every production of `value`, and reads them through the
/// grammar's steps: which production a token begins, the brackets, the
/// commas and the colon are each a position's one method, so a production
/// the grammar gains or reshapes is a compile error here until the DOM
/// follows it. It pulls a token and then asks what it is, as the cursor
/// is made for; the one look ahead is for an array's first value, which
/// another call reads.
impl<'i> Read<'i, Json> for Value<'i> {
    fn read(
        cur: &mut Reader<'i>,
    ) -> Result<Value<'i>, Error> {
        use crate::grammar::json_grammar::steps::*;
        let t = pull(cur);
        // What is returned is handed back for the `Root` that only the
        // whole value yields, so no arm can stop before its production does.
        Ok(match step!(cur, choose begin_value(), t) {
            Choice_value::null(at) => step!(cur, at, t).give(Value::Null),
            Choice_value::r#true(at) => step!(cur, at, t).give(Value::Bool(true)),
            Choice_value::r#false(at) => step!(cur, at, t).give(Value::Bool(false)),
            Choice_value::number(at) => {
                let (t, done) = step!(cur, at, t);
                done.give(Value::Num(NumText::from_scanner(Cow::Borrowed(cur.text_i(t)))))
            }
            Choice_value::string(at) => {
                let (t, done) = step!(cur, at, t);
                let body = cur.borrow_range(t.start + 1, t.start + t.len - 1);
                if !body.as_bytes().contains(&b'\\') {
                    done.give(Value::Str(Cow::Borrowed(body)))
                } else {
                    done.give(Value::Str(unescape(body)?))
                }
            }
            Choice_value::array(at) => {
                let at = step!(cur, at, t);
                cur.enter()?;
                let mut out = Vec::new();
                // Empty or not is one compare; a token no value starts
                // with is the first element's read to refuse.
                // The `]` is read where it is recognised, in each arm.
                let done = match at.enter().unless_empty(cur.peek_raw().kind) {
                    Choice_elements::nil(close) => step!(cur, close, pull(cur)),
                    Choice_elements::cons(first) => {
                        // Before a value with the rest of the list to come:
                        // where the list starts and where a comma leaves it.
                        let mut before = first;
                        loop {
                            out.push(Value::read(cur)?);
                            let s = pull(cur);
                            match step!(cur, choose before.delegated().enter(), s) {
                                Choice_elements_rest::nil(close) => break step!(cur, close, s),
                                Choice_elements_rest::more(at) => before = step!(cur, at, s).enter().only(),
                            }
                        }
                    }
                };
                cur.exit();
                done.give(Value::Arr(out))
            }
            Choice_value::object(at) => {
                let at = step!(cur, at, t);
                cur.enter()?;
                let mut out = Vec::new();
                let t = pull(cur);
                let done = match step!(cur, choose at.enter(), t) {
                    Choice_members::nil(close) => step!(cur, close, t),
                    Choice_members::cons(first) => {
                        let (mut before, mut t) = (first, t);
                        loop {
                            let Choice_pair::pair(at) = step!(cur, choose before.enter(), t);
                            let (t_key, at) = step!(cur, at, t);
                            let raw = cur.borrow_range(t_key.start + 1, t_key.start + t_key.len - 1);
                            let key = if raw.as_bytes().contains(&b'\\') {
                                unescape(raw)?
                            } else {
                                Cow::Borrowed(raw)
                            };
                            let at = step!(cur, at, pull(cur));
                            let v = Value::read(cur)?;
                            out.push((key, v));
                            let s = pull(cur);
                            match step!(cur, choose at.delegated().enter(), s) {
                                Choice_members_rest::nil(close) => break step!(cur, close, s),
                                Choice_members_rest::more(at) => {
                                    before = step!(cur, at, s).enter().only();
                                    t = pull(cur);
                                }
                            }
                        }
                    }
                };
                cur.exit();
                done.give(Value::Obj(out))
            }
        })
    }
}

impl Write<Json> for Value<'_> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match self {
            Value::Null => crate::spell!(out, sp::Null),
            Value::Bool(true) => crate::spell!(out, sp::True),
            Value::Bool(false) => crate::spell!(out, sp::False),
            Value::Num(text) => out.push_str(text.as_str()),
            Value::Str(s) => write_json_string(s, out),
            Value::Arr(items) => {
                out.reserve(items.len().saturating_mul(RECORD_HINT));
                crate::spell!(out, sp::LBracket);
                let mut first = true;
                for v in items {
                    if !first {
                        crate::spell!(out, sp::Comma);
                    }
                    first = false;
                    v.write(out)?;
                }
                crate::spell!(out, sp::RBracket);
            }
            Value::Obj(entries) => {
                out.reserve(entries.len().saturating_mul(RECORD_HINT));
                crate::spell!(out, sp::LBrace);
                let mut first = true;
                for (k, v) in entries {
                    if !first {
                        crate::spell!(out, sp::Comma);
                    }
                    first = false;
                    write_json_string(k, out);
                    crate::spell!(out, sp::Colon);
                    v.write(out)?;
                }
                crate::spell!(out, sp::RBrace);
            }
        }
        Ok(())
    }
}
