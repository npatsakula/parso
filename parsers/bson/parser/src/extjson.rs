//! MongoDB Extended JSON, version 2, through `parso-json`: a [`Value`]
//! as JSON in the canonical form, which keeps every type, or the relaxed
//! one, where a number, a date in four-digit years after 1970, and a
//! finite float are what JSON has; and either read back.
//!
//! ```
//! use parso_bson::{doc, extjson::Mode, DateTime, Value};
//!
//! let d = doc! { "n": 1, "big": 1i64, "at": DateTime::from_millis(1_356_351_330_501) };
//! assert_eq!(
//!     d.to_extjson_string(Mode::Canonical)?,
//!     r#"{"n":{"$numberInt":"1"},"big":{"$numberLong":"1"},"at":{"$date":{"$numberLong":"1356351330501"}}}"#
//! );
//! let relaxed = d.to_extjson_string(Mode::Relaxed)?;
//! assert_eq!(relaxed, r#"{"n":1,"big":1,"at":{"$date":"2012-12-24T12:15:30.501Z"}}"#);
//! // A relaxed number is the narrowest integer that holds it.
//! assert_eq!(Value::parse_extjson(&relaxed)?.get("big"), Some(&Value::Int32(1)));
//! # Ok::<(), parso_bson::Error>(())
//! ```
//!
//! What is read is either form, and `{"$uuid": "…"}`, bytes of subtype
//! 4; an object whose keys are those of a type's wrapper and whose values
//! are not what it holds is an error, and one of other keys, `$` or not,
//! a document. The legacy forms of version 1 (`$date` as a number,
//! `$binary` as a string with `$type`, `$regex`) are not read as types.
//!
//! Where the spec and the `bson` crate differ, this follows the spec:
//! a relaxed `-0.0` is `{"$numberDouble": "-0.0"}` (Extended JSON §
//! "Conversion table": relaxed is the canonical form for a float that
//! is not finite or is negative zero), where `bson` writes the number
//! `-0.0`; and a canonical float is written in the corpus's notation,
//! `1.0E+300`, where `bson` writes all of its digits; both read back to
//! the same float.

use crate::{Binary, DateTime, Decimal128, Error, JavaScriptWithScope, Limits, ObjectId, Regex, Timestamp, Uuid, Value};
use parso_json::{NumText, Value as Json};
use std::borrow::Cow;

/// Which form of Extended JSON is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every value as its type: `{"$numberInt": "1"}`.
    Canonical,
    /// Numbers and dates as JSON has them where they fit it.
    Relaxed,
}

fn s<'a>(text: impl Into<Cow<'a, str>>) -> Json<'a> {
    Json::String(text.into())
}

fn num(text: String) -> Json<'static> {
    Json::Number(NumText::new(&text).expect("a number's text"))
}

fn obj<'a, const N: usize>(entries: [(&'static str, Json<'a>); N]) -> Json<'a> {
    Json::Object(entries.into_iter().map(|(k, v)| (Cow::Borrowed(k), v)).collect())
}

/// A float as the spec's corpus writes one: its shortest digits, `.0`
/// on a whole one, `E+300` for an exponent.
fn double_text(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity" } else { "Infinity" }.into();
    }
    let text = format!("{v:?}");
    match text.split_once('e') {
        Some((m, e)) => {
            let m = if m.contains('.') { m.to_string() } else { format!("{m}.0") };
            let e = if e.starts_with('-') { e.to_string() } else { format!("+{e}") };
            format!("{m}E{e}")
        }
        None => text,
    }
}

impl Value<'_> {
    /// The value as Extended JSON, a `parso_json::Value` borrowing its
    /// names and strings. Documents and arrays, a scope's among them,
    /// nest as deep as a read lets them, [`Limits::COUNTED`]; deeper is
    /// an error of kind `Limit`.
    pub fn to_extjson(&self, mode: Mode) -> Result<Json<'_>, Error> {
        self.extjson(mode, Limits::COUNTED.depth)
    }

    /// [`Value::to_extjson`] with `left` documents and arrays still to
    /// go into.
    fn extjson(&self, mode: Mode, left: usize) -> Result<Json<'_>, Error> {
        enum Frame<'a, 'i> {
            Doc {
                iter: std::slice::Iter<'a, (Cow<'i, str>, Value<'i>)>,
                cur_key: Option<Cow<'a, str>>,
                out: Vec<(Cow<'a, str>, Json<'a>)>,
                left: usize,
            },
            Arr {
                iter: std::slice::Iter<'a, Value<'i>>,
                out: Vec<Json<'a>>,
                left: usize,
            },
        }
        let mut stack: Vec<Frame<'_, '_>> = Vec::new();
        let mut cur: &Value<'_> = self;
        let mut cur_left = left;
        loop {
            let produced: Json<'_> = match cur {
                Value::String(text) => s(text.as_ref()),
                Value::Document(elements) => {
                    let next_left = deeper(cur_left)?;
                    let mut iter = elements.iter();
                    if let Some((k, v)) = iter.next() {
                        stack.push(Frame::Doc {
                            iter,
                            cur_key: Some(Cow::Borrowed(k.as_ref())),
                            out: Vec::with_capacity(elements.len()),
                            left: next_left,
                        });
                        cur = v;
                        cur_left = next_left;
                        continue;
                    }
                    Json::Object(Vec::new())
                }
                Value::Array(values) => {
                    let next_left = deeper(cur_left)?;
                    let mut iter = values.iter();
                    if let Some(v) = iter.next() {
                        stack.push(Frame::Arr {
                            iter,
                            out: Vec::with_capacity(values.len()),
                            left: next_left,
                        });
                        cur = v;
                        cur_left = next_left;
                        continue;
                    }
                    Json::Array(Vec::new())
                }
                Value::JavaScriptWithScope(scoped) => {
                    let scope_val = crate::value::read_validated_scope(scoped.scope(), cur_left)?;
                    let scope_json = scope_val.into_extjson(mode, cur_left)?;
                    obj([("$code", s(scoped.code())), ("$scope", scope_json)])
                }
                leaf => leaf.leaf(mode),
            };
            let mut val = produced;
            loop {
                match stack.last_mut() {
                    None => return Ok(val),
                    Some(Frame::Doc { iter, cur_key, out, left: fleft }) => {
                        let k = cur_key.take().expect("key set before descending");
                        out.push((k, val));
                        if let Some((nk, nv)) = iter.next() {
                            *cur_key = Some(Cow::Borrowed(nk.as_ref()));
                            cur = nv;
                            cur_left = *fleft;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Doc { out, .. } => val = Json::Object(out),
                            _ => unreachable!(),
                        }
                    }
                    Some(Frame::Arr { iter, out, left: fleft }) => {
                        out.push(val);
                        if let Some(nv) = iter.next() {
                            cur = nv;
                            cur_left = *fleft;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Arr { out, .. } => val = Json::Array(out),
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
    }
}

impl<'i> Value<'i> {
    /// [`Value::extjson`] of a value given up: its names and strings
    /// moved into the JSON, a scope's read from the bytes it borrows.
    fn into_extjson(self, mode: Mode, left: usize) -> Result<Json<'i>, Error> {
        enum Frame<'i> {
            Doc {
                iter: std::vec::IntoIter<(Cow<'i, str>, Value<'i>)>,
                cur_key: Option<Cow<'i, str>>,
                out: Vec<(Cow<'i, str>, Json<'i>)>,
                left: usize,
            },
            Arr {
                iter: std::vec::IntoIter<Value<'i>>,
                out: Vec<Json<'i>>,
                left: usize,
            },
            Scope {
                code: Cow<'i, str>,
            },
        }
        let mut stack: Vec<Frame<'i>> = Vec::new();
        let mut cur = self;
        let mut cur_left = left;
        loop {
            let produced: Json<'i> = match &mut cur {
                Value::String(text) => Json::String(std::mem::take(text)),
                Value::Document(elements) => {
                    let elements = std::mem::take(elements);
                    let next_left = deeper(cur_left)?;
                    let cap = elements.len();
                    let mut iter = elements.into_iter();
                    if let Some((k, v)) = iter.next() {
                        stack.push(Frame::Doc {
                            iter,
                            cur_key: Some(k),
                            out: Vec::with_capacity(cap),
                            left: next_left,
                        });
                        cur = v;
                        cur_left = next_left;
                        continue;
                    }
                    Json::Object(Vec::new())
                }
                Value::Array(values) => {
                    let values = std::mem::take(values);
                    let next_left = deeper(cur_left)?;
                    let cap = values.len();
                    let mut iter = values.into_iter();
                    if let Some(v) = iter.next() {
                        stack.push(Frame::Arr {
                            iter,
                            out: Vec::with_capacity(cap),
                            left: next_left,
                        });
                        cur = v;
                        cur_left = next_left;
                        continue;
                    }
                    Json::Array(Vec::new())
                }
                Value::JavaScriptWithScope(scoped) => {
                    let moved = std::mem::replace(
                        scoped,
                        JavaScriptWithScope::from_written_scope(Cow::Borrowed(""), Cow::Borrowed(&[])),
                    );
                    let (code, scope) = moved.into_parts();
                    let scope_val = match scope {
                        Cow::Borrowed(bytes) => crate::value::read_validated_scope(bytes, cur_left)?,
                        Cow::Owned(bytes) => crate::value::read_validated_scope(&bytes, cur_left)?.into_owned(),
                    };
                    stack.push(Frame::Scope { code });
                    cur = scope_val;
                    continue;
                }
                leaf => leaf.leaf(mode).into_owned(),
            };
            let mut val = produced;
            loop {
                match stack.last_mut() {
                    None => return Ok(val),
                    Some(Frame::Doc { iter, cur_key, out, left: fleft }) => {
                        let k = cur_key.take().expect("key set before descending");
                        out.push((k, val));
                        if let Some((nk, nv)) = iter.next() {
                            *cur_key = Some(nk);
                            cur = nv;
                            cur_left = *fleft;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Doc { out, .. } => val = Json::Object(out),
                            _ => unreachable!(),
                        }
                    }
                    Some(Frame::Arr { iter, out, left: fleft }) => {
                        out.push(val);
                        if let Some(nv) = iter.next() {
                            cur = nv;
                            cur_left = *fleft;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Arr { out, .. } => val = Json::Array(out),
                            _ => unreachable!(),
                        }
                    }
                    Some(Frame::Scope { .. }) => match stack.pop().unwrap() {
                        Frame::Scope { code } => val = obj([("$code", s(code)), ("$scope", val)]),
                        _ => unreachable!(),
                    },
                }
            }
        }
    }

    /// A value that holds no other, the same in both walks.
    fn leaf(&self, mode: Mode) -> Json<'_> {
        let relaxed = mode == Mode::Relaxed;
        match self {
            Value::Double(v) if relaxed && v.is_finite() && !(*v == 0.0 && v.is_sign_negative()) => num(format!("{v:?}")),
            Value::Double(v) => obj([("$numberDouble", s(double_text(*v)))]),
            Value::Binary(b) => obj([("$binary", obj([("base64", s(parso_format::base64::encode(&b.bytes))), ("subType", s(format!("{:02x}", b.subtype)))]))]),
            Value::Undefined => obj([("$undefined", Json::Bool(true))]),
            Value::ObjectId(id) => obj([("$oid", s(id.to_hex()))]),
            Value::Boolean(b) => Json::Bool(*b),
            Value::DateTime(at) => match at.to_rfc3339() {
                Some(text) if relaxed && at.0 >= 0 => obj([("$date", s(text))]),
                _ => obj([("$date", obj([("$numberLong", s(at.0.to_string()))]))]),
            },
            Value::Null => Json::Null,
            Value::Regex(r) => {
                // The options in the order of their letters, as the spec writes them.
                let mut options: Vec<char> = r.options.chars().collect();
                options.sort_unstable();
                obj([("$regularExpression", obj([("pattern", s(r.pattern.as_ref())), ("options", s(String::from_iter(options)))]))])
            }
            Value::DbPointer(ns, id) => obj([("$dbPointer", obj([("$ref", s(ns.as_ref())), ("$id", obj([("$oid", s(id.to_hex()))]))]))]),
            Value::JavaScript(code) => obj([("$code", s(code.as_ref()))]),
            Value::Symbol(text) => obj([("$symbol", s(text.as_ref()))]),
            Value::Int32(n) if relaxed => num(n.to_string()),
            Value::Int32(n) => obj([("$numberInt", s(n.to_string()))]),
            Value::Timestamp(t) => obj([("$timestamp", obj([("t", num(t.time.to_string())), ("i", num(t.increment.to_string()))]))]),
            Value::Int64(n) if relaxed => num(n.to_string()),
            Value::Int64(n) => obj([("$numberLong", s(n.to_string()))]),
            Value::Decimal128(d) => obj([("$numberDecimal", s(d.to_string()))]),
            Value::MaxKey => obj([("$maxKey", num("1".into()))]),
            Value::MinKey => obj([("$minKey", num("1".into()))]),
            Value::String(_) | Value::Document(_) | Value::Array(_) | Value::JavaScriptWithScope(..) => {
                unreachable!("the walks take what holds others")
            }
        }
    }
}

/// The depth left inside one more document or array, or the error past
/// the last.
fn deeper(left: usize) -> Result<usize, Error> {
    left.checked_sub(1).ok_or_else(|| Error::limit(0, "nesting", Limits::COUNTED.depth))
}

impl Value<'_> {
    /// The value as Extended JSON text, with no white space.
    pub fn to_extjson_string(&self, mode: Mode) -> Result<String, Error> {
        let json = self.to_extjson(mode)?;
        let mut out = String::new();
        json.write_with_depth(&mut out, Limits::COUNTED.depth.saturating_mul(3))
            .map_err(|e| Error::custom(e.to_string()))?;
        Ok(out)
    }

    /// The value Extended JSON text says, either form.
    pub fn parse_extjson(text: &str) -> Result<Value<'static>, Error> {
        let json: Json<'_> =
            parso_json::read_with(text, Limits::depth(Limits::COUNTED.depth.saturating_mul(3)))
                .map_err(|e| Error::custom(e.to_string()))?;
        Value::from_extjson(&json)
    }

    /// The value a `parso_json::Value` of Extended JSON says.
    pub fn from_extjson(json: &Json<'_>) -> Result<Value<'static>, Error> {
        from_extjson_in(json, Limits::COUNTED.depth)
    }
}

fn from_extjson_in(json: &Json<'_>, left: usize) -> Result<Value<'static>, Error> {
    enum Frame<'a, 'j> {
        Arr {
            iter: std::slice::Iter<'a, Json<'j>>,
            out: Vec<Value<'static>>,
            left: usize,
        },
        Doc {
            iter: std::slice::Iter<'a, (Cow<'j, str>, Json<'j>)>,
            cur_key: Option<Cow<'static, str>>,
            out: Vec<(Cow<'static, str>, Value<'static>)>,
            left: usize,
        },
        Scope {
            code: String,
            first: String,
        },
    }
    let mut stack: Vec<Frame<'_, '_>> = Vec::new();
    let mut cur = json;
    let mut cur_left = left;
    loop {
        let produced = match cur {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Boolean(*b),
            Json::Number(n) => number(n.as_str())?,
            Json::String(text) => Value::String(Cow::Owned(text.to_string())),
            Json::Array(values) => {
                let next_left = deeper(cur_left)?;
                let mut iter = values.iter();
                if let Some(v) = iter.next() {
                    stack.push(Frame::Arr {
                        iter,
                        out: Vec::with_capacity(values.len()),
                        left: next_left,
                    });
                    cur = v;
                    cur_left = next_left;
                    continue;
                }
                Value::Array(Vec::new())
            }
            Json::Object(entries) => {
                let next_left = deeper(cur_left)?;
                let is_scoped = matches!(
                    entries.first().map(|(k, _)| k.as_ref()),
                    Some("$code" | "$scope")
                ) && entries.len() == 2
                    && entries.iter().any(|(k, _)| k.as_ref() == "$code")
                    && entries.iter().any(|(k, _)| k.as_ref() == "$scope");
                if is_scoped {
                    let first = entries[0].0.as_ref();
                    let bad = |what: &str| Error::custom(format!("`{first}` holds {what}"));
                    let code = match field_of(entries, "$code") {
                        Json::String(t) => t.to_string(),
                        _ => return Err(bad("a string")),
                    };
                    stack.push(Frame::Scope { code, first: first.to_string() });
                    cur = field_of(entries, "$scope");
                    continue;
                }
                match wrapper(entries, next_left)? {
                    Some(v) => v,
                    None => {
                        let mut iter = entries.iter();
                        if let Some((k, v)) = iter.next() {
                            stack.push(Frame::Doc {
                                iter,
                                cur_key: Some(Cow::Owned(k.to_string())),
                                out: Vec::with_capacity(entries.len()),
                                left: next_left,
                            });
                            cur = v;
                            cur_left = next_left;
                            continue;
                        }
                        Value::Document(Vec::new())
                    }
                }
            }
        };
        let mut val = produced;
        loop {
            match stack.last_mut() {
                None => return Ok(val),
                Some(Frame::Arr { iter, out, left: fleft }) => {
                    out.push(val);
                    if let Some(nv) = iter.next() {
                        cur = nv;
                        cur_left = *fleft;
                        break;
                    }
                    match stack.pop().unwrap() {
                        Frame::Arr { out, .. } => val = Value::Array(out),
                        _ => unreachable!(),
                    }
                }
                Some(Frame::Doc { iter, cur_key, out, left: fleft }) => {
                    let k = cur_key.take().expect("key set before descending");
                    out.push((k, val));
                    if let Some((nk, nv)) = iter.next() {
                        *cur_key = Some(Cow::Owned(nk.to_string()));
                        cur = nv;
                        cur_left = *fleft;
                        break;
                    }
                    match stack.pop().unwrap() {
                        Frame::Doc { out, .. } => val = Value::Document(out),
                        _ => unreachable!(),
                    }
                }
                Some(Frame::Scope { .. }) => match stack.pop().unwrap() {
                    Frame::Scope { code, first } => {
                        let scope = match val {
                            d @ Value::Document(_) => crate::write(&d)?,
                            _ => return Err(Error::custom(format!("`{first}` holds a document as its scope"))),
                        };
                        val = Value::JavaScriptWithScope(JavaScriptWithScope::from_written_scope(
                            Cow::Owned(code),
                            Cow::Owned(scope),
                        ));
                    }
                    _ => unreachable!(),
                },
            }
        }
    }
}

/// A relaxed number: the narrowest integer that holds it, a float where
/// it has a point or an exponent or no integer holds it, or `-0.0` for
/// negative zero. Non-finite floats are refused.
fn number(text: &str) -> Result<Value<'static>, Error> {
    if text == "-0" {
        return Ok(Value::Double(-0.0));
    }
    if !text.contains(['.', 'e', 'E']) {
        if let Ok(n) = text.parse::<i32>() {
            return Ok(Value::Int32(n));
        }
        if let Ok(n) = text.parse::<i64>() {
            return Ok(Value::Int64(n));
        }
    }
    let v: f64 = text.parse().map_err(|_| Error::custom(format!("{text} is no number")))?;
    if !v.is_finite() {
        return Err(Error::custom(format!("{text} does not fit an f64")));
    }
    Ok(Value::Double(v))
}

/// The type an object of a wrapper's keys says, `None` for a document.
fn wrapper(entries: &[(Cow<'_, str>, Json<'_>)], left: usize) -> Result<Option<Value<'static>>, Error> {
    let Some((first, value)) = entries.first() else { return Ok(None) };
    if !first.starts_with('$') {
        return Ok(None);
    }
    let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_ref()).collect();
    let bad = |what: &str| Error::custom(format!("`{first}` holds {what}"));
    let text = |v: &Json<'_>, what: &str| match v {
        Json::String(t) => Ok(t.to_string()),
        _ => Err(bad(what)),
    };
    let exactly = |v: &Json<'_>, keys: &[&str]| match v {
        Json::Object(e) if e.len() == keys.len() && e.iter().all(|(k, _)| keys.contains(&k.as_ref())) => Ok(()),
        _ => Err(bad(&format!("an object of {}", keys.join(", ")))),
    };
    let u32_of = |v: &Json<'_>| match v {
        Json::Number(n) => n.parse::<u32>().map_err(|_| bad("an integer of 32 bits")),
        _ => Err(bad("an integer of 32 bits")),
    };
    Ok(Some(match keys.as_slice() {
        ["$oid"] => Value::ObjectId(ObjectId::parse_str(&text(value, "a string of 24 hex digits")?)?),
        ["$symbol"] => Value::Symbol(Cow::Owned(text(value, "a string")?)),
        ["$numberInt"] => {
            let t = text(value, "a string of an integer")?;
            Value::Int32(strict_int(&t).and_then(|n| i32::try_from(n).ok()).ok_or_else(|| bad("an integer of 32 bits"))?)
        }
        ["$numberLong"] => Value::Int64(strict_int(&text(value, "a string of an integer")?).ok_or_else(|| bad("an integer of 64 bits"))?),
        ["$numberDouble"] => Value::Double(match text(value, "a string of a float")?.as_str() {
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "NaN" | "-NaN" => f64::NAN,
            t if t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) => {
                let v: f64 = t.parse().map_err(|_| bad("a float"))?;
                if !v.is_finite() {
                    return Err(bad("a finite float"));
                }
                v
            }
            _ => return Err(bad("a float")),
        }),
        ["$numberDecimal"] => Value::Decimal128(text(value, "a string of a decimal")?.parse::<Decimal128>()?),
        ["$binary"] => {
            exactly(value, &["base64", "subType"])?;
            let bytes = parso_format::base64::decode(&text(field(value, "base64", first)?, "base64")?).ok_or_else(|| bad("base64"))?;
            let sub = text(field(value, "subType", first)?, "a subtype")?;
            let subtype = match sub.len() {
                1 | 2 if sub.bytes().all(|b| b.is_ascii_hexdigit()) => u8::from_str_radix(&sub, 16).map_err(|_| bad("a subtype of hex digits"))?,
                _ => return Err(bad("a subtype of one or two hex digits")),
            };
            Value::Binary(Binary { subtype, bytes: Cow::Owned(bytes) })
        }
        ["$uuid"] => Value::Binary(Uuid::parse_str(&text(value, "a UUID")?)?.into()),
        ["$code"] => Value::JavaScript(Cow::Owned(text(value, "a string")?)),
        ["$code", "$scope"] | ["$scope", "$code"] => {
            let code = text(field_of(entries, "$code"), "a string")?;
            let scope = match from_extjson_in(field_of(entries, "$scope"), left)? {
                d @ Value::Document(_) => crate::write(&d)?,
                _ => return Err(bad("a document as its scope")),
            };
            Value::JavaScriptWithScope(JavaScriptWithScope::from_written_scope(Cow::Owned(code), Cow::Owned(scope)))
        }
        ["$timestamp"] => {
            exactly(value, &["t", "i"])?;
            Value::Timestamp(Timestamp { time: u32_of(field(value, "t", first)?)?, increment: u32_of(field(value, "i", first)?)? })
        }
        ["$regularExpression"] => {
            exactly(value, &["pattern", "options"])?;
            let pattern = text(field(value, "pattern", first)?, "a string")?;
            let options = text(field(value, "options", first)?, "a string")?;
            if pattern.contains('\0') || options.contains('\0') {
                return Err(bad("strings without NUL bytes"));
            }
            Value::Regex(Regex { pattern: Cow::Owned(pattern), options: Cow::Owned(options) })
        }
        ["$dbPointer"] => {
            exactly(value, &["$ref", "$id"])?;
            let Value::ObjectId(id) = from_extjson_in(field(value, "$id", first)?, left)? else {
                return Err(bad("an object id as its `$id`"));
            };
            Value::DbPointer(Cow::Owned(text(field(value, "$ref", first)?, "a string")?), id)
        }
        ["$date"] => Value::DateTime(match value {
            Json::String(t) => DateTime::parse_rfc3339(t)?,
            Json::Object(_) => {
                exactly(value, &["$numberLong"])?;
                DateTime(strict_int(&text(field(value, "$numberLong", first)?, "a string")?).ok_or_else(|| bad("an integer of 64 bits"))?)
            }
            _ => return Err(bad("a string or `$numberLong`")),
        }),
        ["$minKey"] if matches!(value, Json::Number(n) if n.as_str() == "1") => Value::MinKey,
        ["$maxKey"] if matches!(value, Json::Number(n) if n.as_str() == "1") => Value::MaxKey,
        ["$undefined"] if *value == Json::Bool(true) => Value::Undefined,
        ["$minKey" | "$maxKey" | "$undefined"] => return Err(bad("what it is written with, 1 or true")),
        _ => return Ok(None),
    }))
}

/// The value under `key` in the object `v` of the wrapper `first`.
fn field<'v, 'j>(v: &'v Json<'j>, key: &str, first: &str) -> Result<&'v Json<'j>, Error> {
    v.get(key).ok_or_else(|| Error::custom(format!("`{first}` holds an object with `{key}`")))
}

fn field_of<'v, 'j>(entries: &'v [(Cow<'j, str>, Json<'j>)], key: &str) -> &'v Json<'j> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v).expect("the key matched")
}

/// An integer's text as the spec has one in a string: a sign and digits.
fn strict_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}
