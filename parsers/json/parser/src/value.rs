//! The DOM: a `Value` read and written by the same primitives the
//! derives emit, as the `u64` and `String` impls are, never a second
//! grammar.
//!
//! Two shape decisions, both reversibility-driven:
//!
//! * **numbers keep their token text** (`Number(NumText)`): `1e3` reads
//!   as `Number("1e3")` and writes back as `1e3` — the DOM round-trips
//!   byte-exactly where a `f64` backing would re-format (serde_json
//!   reads `1e3` to `1000.0`). And the text is VALIDATED BY
//!   CONSTRUCTION: `NumText::new` runs the grammar's own recognizer
//!   (`scan_one` — the compiled one-token core, never a hand-written
//!   number grammar), so the public surface cannot hold garbage;
//!   the read path's texts arrive pre-proven by the scanner.
//! * **objects are order-preserving vectors** (`Object(Vec<(String,
//!   Value)>)`): duplicate keys and their order survive, and the
//!   canonical form is stable under `write ∘ read`.

use crate::grammar::json::grammar::spelling as sp;
use std::borrow::Cow;

use crate::number::{parse_f64, write_f64};
#[cfg(feature = "serde")]
use crate::number::write_f32;
use crate::string::write_json_string;
use crate::write::room_unknown;
use crate::{Error, Json, Read, Reader, Write};
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};

/// A number's token text, **validated by construction** — the enum's
/// public surface cannot hold garbage. [`NumText::new`] runs the
/// grammar's own recognizer (`JsonTok::scan_one`, the compiled
/// one-token core — never a hand-written number grammar) and accepts
/// only texts that lex as exactly one `Num` token. The read path
/// uses the internal `NumText::from_scanner` (the scanner already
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
        type Tok = crate::grammar::json::token::Token;
        match Tok::scan_one(s.as_bytes(), 0, &mut Default::default()) {
            Ok((k, len)) if k == crate::grammar::json::token::K_Num && len == s.len() => {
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

    /// The same text, owned.
    pub fn into_owned(self) -> NumText<'static> {
        NumText(Cow::Owned(self.0.into_owned()))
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
    Number(NumText<'i>),
    String(Cow<'i, str>),
    Array(Vec<Value<'i>>),
    /// Order-preserving entries; duplicates allowed.
    Object(Vec<(Cow<'i, str>, Value<'i>)>),
}

impl Value<'_> {
    /// A number from a float (the trusted constructor — writes via
    /// the one `write_f64`, so the `.0` rule applies).
    pub fn num(v: f64) -> Result<Value<'static>, Error> {
        let mut out = String::new();
        write_f64(&mut out, v)?;
        // write_f64's output is grammar-valid by construction
        Ok(Value::Number(NumText::from_scanner(Cow::Owned(out))))
    }

    /// The number as `f64` (parses the token text; `None` past
    /// `f64::MAX`, which no `f64` written as JSON is).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(t) => parse_f64(t.as_str()),
            _ => None,
        }
    }

    /// The same value owning its strings, keys and numbers' text.
    pub fn into_owned(mut self) -> Value<'static> {
        enum Frame<'a> {
            Arr { iter: std::vec::IntoIter<Value<'a>>, out: Vec<Value<'static>> },
            Obj { iter: std::vec::IntoIter<(Cow<'a, str>, Value<'a>)>, cur_k: Option<Cow<'static, str>>, out: Vec<(Cow<'static, str>, Value<'static>)> },
        }
        let mut stack: Vec<Frame<'_>> = Vec::new();
        let mut cur = std::mem::replace(&mut self, Value::Null);
        loop {
            let owned = match std::mem::replace(&mut cur, Value::Null) {
                Value::Null => Value::Null,
                Value::Bool(b) => Value::Bool(b),
                Value::Number(ref mut n) => Value::Number(std::mem::replace(n, NumText(Cow::Borrowed("0"))).into_owned()),
                Value::String(ref mut s) => Value::String(Cow::Owned(std::mem::take(s).into_owned())),
                Value::Array(ref mut items) => {
                    let items = std::mem::take(items);
                    let cap = items.len();
                    let mut iter = items.into_iter();
                    if let Some(v) = iter.next() {
                        stack.push(Frame::Arr { iter, out: Vec::with_capacity(cap) });
                        cur = v;
                        continue;
                    }
                    Value::Array(Vec::new())
                }
                Value::Object(ref mut entries) => {
                    let entries = std::mem::take(entries);
                    let cap = entries.len();
                    let mut iter = entries.into_iter();
                    if let Some((k, v)) = iter.next() {
                        stack.push(Frame::Obj { iter, cur_k: Some(Cow::Owned(k.into_owned())), out: Vec::with_capacity(cap) });
                        cur = v;
                        continue;
                    }
                    Value::Object(Vec::new())
                }
            };
            let mut val = owned;
            loop {
                match stack.last_mut() {
                    None => return val,
                    Some(Frame::Arr { iter, out }) => {
                        out.push(val);
                        if let Some(next) = iter.next() {
                            cur = next;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Arr { out, .. } => val = Value::Array(out),
                            _ => unreachable!(),
                        }
                    }
                    Some(Frame::Obj { iter, cur_k, out }) => {
                        let k = cur_k.take().expect("key set before descending");
                        out.push((k, val));
                        if let Some((nk, nv)) = iter.next() {
                            *cur_k = Some(Cow::Owned(nk.into_owned()));
                            cur = nv;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Obj { out, .. } => val = Value::Object(out),
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
    }
}

/// What [`Value`]'s indexing gives where there is nothing.
static NULL: Value<'static> = Value::Null;

impl<'i> Value<'i> {
    /// The value under `key` in an object, the first where the key is
    /// there twice; `None` in an object without it and in what is no
    /// object.
    pub fn get(&self, key: &str) -> Option<&Value<'i>> {
        self.as_object()?.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// [`Value::get`] to change the value.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value<'i>> {
        match self {
            Value::Object(entries) => entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The element at `index` of an array.
    pub fn get_index(&self, index: usize) -> Option<&Value<'i>> {
        self.as_array()?.get(index)
    }

    /// The value a JSON Pointer (RFC 6901) names: `"/a/0/b"`, `""` the
    /// value itself. `None` where there is none, and for text that is
    /// no pointer. [`crate::at`] reads one out of a document's text.
    pub fn pointer(&self, pointer: &str) -> Option<&Value<'i>> {
        let pointer = crate::Pointer::parse(pointer).ok()?;
        pointer.tokens().try_fold(self, |v, token| match v {
            Value::Object(_) => v.get(token),
            Value::Array(items) => items.get(crate::pointer::index(token)?),
            _ => None,
        })
    }

    /// [`Value::pointer`] to change the value.
    pub fn pointer_mut(&mut self, pointer: &str) -> Option<&mut Value<'i>> {
        let pointer = crate::Pointer::parse(pointer).ok()?;
        pointer.tokens().try_fold(self, |v, token| match v {
            Value::Object(_) => v.get_mut(token),
            Value::Array(items) => items.get_mut(crate::pointer::index(token)?),
            _ => None,
        })
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The text of a string, its escapes read.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// A number written as an integer that fits `i64`: `3` is, `3.0`
    /// and `3e0` are not.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Number(t) => t.as_str().parse().ok(),
            _ => None,
        }
    }

    /// A number written as an integer that fits `u64`.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Number(t) => t.as_str().parse().ok(),
            _ => None,
        }
    }

    /// The number as it was written.
    pub fn as_number(&self) -> Option<&NumText<'i>> {
        match self {
            Value::Number(t) => Some(t),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value<'i>>> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value<'i>>> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    /// An object's entries in their order, a key there twice twice.
    pub fn as_object(&self) -> Option<&Vec<(Cow<'i, str>, Value<'i>)>> {
        match self {
            Value::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Vec<(Cow<'i, str>, Value<'i>)>> {
        match self {
            Value::Object(entries) => Some(entries),
            _ => None,
        }
    }
}

/// `value["key"]`: [`Value::get`], and `null` where it has none, so that
/// `doc["a"]["b"][0]` asks no question until the end.
impl<'i> std::ops::Index<&str> for Value<'i> {
    type Output = Value<'i>;
    fn index(&self, key: &str) -> &Value<'i> {
        self.get(key).unwrap_or(&NULL)
    }
}

/// `value[0]`: [`Value::get_index`], and `null` where it has none.
impl<'i> std::ops::Index<usize> for Value<'i> {
    type Output = Value<'i>;
    fn index(&self, index: usize) -> &Value<'i> {
        self.get_index(index).unwrap_or(&NULL)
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
        use crate::grammar::json::grammar::steps::*;
        let t = pull(cur);
        // What is returned is handed back for the `Root` that only the
        // whole value yields, so no arm can stop before its production does.
        Ok(match step!(cur, choose begin_value(), t) {
            Choice_value::null(at) => step!(cur, at, t).give(Value::Null),
            Choice_value::r#true(at) => step!(cur, at, t).give(Value::Bool(true)),
            Choice_value::r#false(at) => step!(cur, at, t).give(Value::Bool(false)),
            Choice_value::number(at) => {
                let (t, done) = step!(cur, at, t);
                done.give(Value::Number(NumText::from_scanner(Cow::Borrowed(cur.text_i(t)))))
            }
            Choice_value::string(at) => {
                let (t, done) = step!(cur, at, t);
                let body = cur.borrow_range(t.start + 1, t.start + t.len - 1);
                let s = match crate::string::backslash(body.as_bytes(), 0) {
                    None => Cow::Borrowed(body),
                    Some(first) => crate::string::unescape_from(body, first)
                        .map_err(|e| e.with_span((t.start + 1) as usize..(t.start + 1) as usize))?,
                };
                done.give(Value::String(s))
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
                done.give(Value::Array(out))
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
                            let key = match crate::string::backslash(raw.as_bytes(), 0) {
                                None => Cow::Borrowed(raw),
                                Some(first) => crate::string::unescape_from(raw, first)
                                    .map_err(|e| e.with_span((t_key.start + 1) as usize..(t_key.start + 1) as usize))?,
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
                done.give(Value::Object(out))
            }
        })
    }
}

impl Write<Json> for Value<'_> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        let limit = <Json as crate::Format>::LIMITS.depth;
        self.write_in(out, limit, limit)
    }
}

impl Value<'_> {
    /// Writes the value into `out`, enforcing `max_depth` on container nesting.
    pub fn write_with_depth(&self, out: &mut String, max_depth: usize) -> Result<(), Error> {
        self.write_in(out, max_depth, max_depth)
    }

    fn write_in(&self, out: &mut String, left: usize, limit: usize) -> Result<(), Error> {
        enum Frame<'a, 'i> {
            Val(&'a Value<'i>, usize),
            ArrSep(&'a Value<'i>, usize),
            ObjSep(&'a str, &'a Value<'i>, usize),
            Close(&'static str),
        }
        let mut stack: Vec<Frame<'_, '_>> = vec![Frame::Val(self, left)];
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Close(s) => out.push_str(s),
                Frame::ArrSep(v, d) => {
                    crate::spell!(out, sp::Comma);
                    stack.push(Frame::Val(v, d));
                }
                Frame::ObjSep(k, v, d) => {
                    crate::spell!(out, sp::Comma);
                    write_json_string(k, out);
                    crate::spell!(out, sp::Colon);
                    stack.push(Frame::Val(v, d));
                }
                Frame::Val(val, cur_left) => match val {
                    Value::Null => crate::spell!(out, sp::Null),
                    Value::Bool(true) => crate::spell!(out, sp::True),
                    Value::Bool(false) => crate::spell!(out, sp::False),
                    Value::Number(text) => out.push_str(text.as_str()),
                    Value::String(s) => write_json_string(s, out),
                    Value::Array(items) => {
                        let next_left = cur_left
                            .checked_sub(1)
                            .ok_or_else(|| parso_format::nest::too_deep(limit))?;
                        out.reserve(room_unknown(items.len()));
                        crate::spell!(out, sp::LBracket);
                        stack.push(Frame::Close(sp::RBracket));
                        if let Some((first, rest)) = items.split_first() {
                            for v in rest.iter().rev() {
                                stack.push(Frame::ArrSep(v, next_left));
                            }
                            stack.push(Frame::Val(first, next_left));
                        }
                    }
                    Value::Object(entries) => {
                        let next_left = cur_left
                            .checked_sub(1)
                            .ok_or_else(|| parso_format::nest::too_deep(limit))?;
                        out.reserve(room_unknown(entries.len()));
                        crate::spell!(out, sp::LBrace);
                        stack.push(Frame::Close(sp::RBrace));
                        if let Some(((fk, fv), rest)) = entries.split_first() {
                            for (k, v) in rest.iter().rev() {
                                stack.push(Frame::ObjSep(k, v, next_left));
                            }
                            write_json_string(fk, out);
                            crate::spell!(out, sp::Colon);
                            stack.push(Frame::Val(fv, next_left));
                        }
                    }
                },
            }
        }
        Ok(())
    }
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        fn take<'i>(v: &mut Value<'i>, stack: &mut Vec<Value<'i>>) {
            match v {
                Value::Array(items) => stack.extend(std::mem::take(items)),
                Value::Object(entries) => {
                    for (_, val) in std::mem::take(entries) {
                        stack.push(val);
                    }
                }
                _ => {}
            }
        }
        let mut stack = Vec::new();
        take(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take(&mut v, &mut stack);
        }
    }
}

/// JSON for serde: the DOM is [`Content`] and back, bytes refused —
/// JSON has none — and an object's key text, or an integer's digits.
#[cfg(feature = "serde")]
impl Dynamic for Json {
    type Value<'i> = Value<'i>;

    fn at(cur: &Reader<'_>) -> usize {
        // the reader's `pos` is a token count; the byte is where the
        // next token starts
        cur.byte_pos() as usize
    }

    fn content<'i>(mut v: Self::Value<'i>) -> Result<Content<'i>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match &mut v {
            Value::Null => Content::Null,
            Value::Bool(b) => Content::Bool(*b),
            Value::Number(t) => number(std::mem::replace(t, NumText(Cow::Borrowed("0"))))?,
            Value::String(s) => Content::Text(std::mem::take(s)),
            Value::Array(items) => Content::Seq(std::mem::take(items).into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Object(entries) => {
                let entries = std::mem::take(entries);
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    out.push((Content::Text(k), of(v)?));
                }
                Content::Map(out)
            }
        })
    }

    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error> {
        let of = <Self as Dynamic>::value;
        Ok(match c {
            Content::Null => Value::Null,
            Content::Bool(b) => Value::Bool(*b),
            Content::Int(n) => Value::Number(NumText::from_scanner(Cow::Owned(n.to_string()))),
            Content::F32(f) => {
                let mut out = String::new();
                // write_f32's output is grammar-valid by construction,
                // and the f32's own shortest text — `0.1`, not the
                // `f64` spelling of it
                write_f32(&mut out, *f)?;
                Value::Number(NumText::from_scanner(Cow::Owned(out)))
            }
            Content::Float(f) => {
                let mut out = String::new();
                // write_f64's output is grammar-valid by construction
                write_f64(&mut out, *f)?;
                Value::Number(NumText::from_scanner(Cow::Owned(out)))
            }
            Content::Text(s) => Value::String(s.clone()),
            Content::Bytes(_) => return Err(Error::custom("bytes are not JSON")),
            Content::Seq(items) => Value::Array(items.iter().map(of).collect::<Result<_, _>>()?),
            Content::Map(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    out.push((key(k)?, of(v)?));
                }
                Value::Object(out)
            }
        })
    }
}

/// A number's token text as [`Content`]: the ladder of the serde
/// bridge — `u64`, `i64`, then `f64` — negative zero a float
/// (serde_json's rule: `Number(-0.0)`). A number past both 64-bit
/// integers is a float, as serde_json's own reader has it: a
/// `serde_json::Value` refuses an `i128` (`Number::from_i128` is
/// `None` out of `u64` and `i64`), so no wider rung is here — the
/// damage differential holds `Json::parse` to serde_json's own reads.
#[cfg(feature = "serde")]
fn number(t: NumText<'_>) -> Result<Content<'static>, Error> {
    let t = t.as_str();
    if let Ok(x) = t.parse::<u64>() {
        Ok(Content::Int(i128::from(x)))
    } else if let Ok(x) = t.parse::<i64>() {
        if x == 0 && t.starts_with('-') {
            Ok(Content::Float(-0.0))
        } else {
            Ok(Content::Int(i128::from(x)))
        }
    } else {
        match parse_f64(t) {
            Some(x) => Ok(Content::Float(x)),
            None => Err(Error::custom(format!("{t} is out of range of f64"))),
        }
    }
}

/// An object's key: text, or an integer's digits.
#[cfg(feature = "serde")]
fn key(k: &Content<'_>) -> Result<Cow<'static, str>, Error> {
    match k {
        Content::Text(t) => Ok(Cow::Owned(t.to_string())),
        Content::Int(n) => Ok(Cow::Owned(n.to_string())),
        _ => Err(Error::custom("an object key is text, or an integer's digits")),
    }
}
