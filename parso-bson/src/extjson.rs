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

use crate::{Binary, DateTime, Decimal128, Error, ObjectId, Regex, Timestamp, Uuid, Value};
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

fn s(text: impl Into<String>) -> Json<'static> {
    Json::Str(Cow::Owned(text.into()))
}

fn num(text: String) -> Json<'static> {
    Json::Num(NumText::new(&text).expect("a number's text"))
}

fn obj<const N: usize>(entries: [(&'static str, Json<'static>); N]) -> Json<'static> {
    Json::Obj(entries.into_iter().map(|(k, v)| (Cow::Borrowed(k), v)).collect())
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

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for k in 0..4 {
            out.push(if k <= chunk.len() { BASE64[(n >> (18 - 6 * k) & 0x3F) as usize] as char } else { '=' });
        }
    }
    out
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if b.len() % 4 != 0 {
        return None;
    }
    let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (q, quad) in b.chunks(4).enumerate() {
        let last = q + 1 == b.len() / 4;
        let mut n = 0u32;
        for (k, &c) in quad.iter().enumerate() {
            let six = match c {
                b'=' if last && k >= 4 - pad => 0,
                _ => BASE64.iter().position(|&a| a == c)? as u32,
            };
            n |= six << (18 - 6 * k);
        }
        let keep = if last { 3 - pad } else { 3 };
        out.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
    }
    Some(out)
}

impl Value<'_> {
    /// The value as Extended JSON, a `parso_json::Value`.
    pub fn to_extjson(&self, mode: Mode) -> Result<Json<'static>, Error> {
        let relaxed = mode == Mode::Relaxed;
        Ok(match self {
            Value::Double(v) if relaxed && v.is_finite() && !(*v == 0.0 && v.is_sign_negative()) => num(format!("{v:?}")),
            Value::Double(v) => obj([("$numberDouble", s(double_text(*v)))]),
            Value::String(text) => s(text.as_ref()),
            Value::Document(elements) => Json::Obj(
                elements.iter().map(|(k, v)| Ok((Cow::Owned(k.to_string()), v.to_extjson(mode)?))).collect::<Result<_, Error>>()?,
            ),
            Value::Array(values) => Json::Arr(values.iter().map(|v| v.to_extjson(mode)).collect::<Result<_, Error>>()?),
            Value::Binary(b) => obj([("$binary", obj([("base64", s(base64(&b.bytes))), ("subType", s(format!("{:02x}", b.subtype)))]))]),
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
            Value::JavaScriptWithScope(code, scope) => {
                let scope: Value<'_> = crate::read(scope)?;
                obj([("$code", s(code.as_ref())), ("$scope", scope.to_extjson(mode)?)])
            }
            Value::Int32(n) if relaxed => num(n.to_string()),
            Value::Int32(n) => obj([("$numberInt", s(n.to_string()))]),
            Value::Timestamp(t) => obj([("$timestamp", obj([("t", num(t.time.to_string())), ("i", num(t.increment.to_string()))]))]),
            Value::Int64(n) if relaxed => num(n.to_string()),
            Value::Int64(n) => obj([("$numberLong", s(n.to_string()))]),
            Value::Decimal128(d) => obj([("$numberDecimal", s(d.to_string()))]),
            Value::MaxKey => obj([("$maxKey", num("1".into()))]),
            Value::MinKey => obj([("$minKey", num("1".into()))]),
        })
    }

    /// The value as Extended JSON text, with no white space.
    pub fn to_extjson_string(&self, mode: Mode) -> Result<String, Error> {
        parso_json::write(&self.to_extjson(mode)?).map_err(|e| Error::custom(e.to_string()))
    }

    /// The value Extended JSON text says, either form.
    pub fn parse_extjson(text: &str) -> Result<Value<'static>, Error> {
        let json: Json<'_> = parso_json::read(text).map_err(|e| Error::custom(e.to_string()))?;
        Value::from_extjson(&json)
    }

    /// The value a `parso_json::Value` of Extended JSON says.
    pub fn from_extjson(json: &Json<'_>) -> Result<Value<'static>, Error> {
        Ok(match json {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Boolean(*b),
            Json::Num(n) => number(n.as_str())?,
            Json::Str(text) => Value::String(Cow::Owned(text.to_string())),
            Json::Arr(values) => Value::Array(values.iter().map(Value::from_extjson).collect::<Result<_, _>>()?),
            Json::Obj(entries) => match wrapper(entries)? {
                Some(v) => v,
                None => Value::Document(
                    entries.iter().map(|(k, v)| Ok((Cow::Owned(k.to_string()), Value::from_extjson(v)?))).collect::<Result<_, Error>>()?,
                ),
            },
        })
    }
}

/// A relaxed number: the narrowest integer that holds it, a float where
/// it has a point or an exponent or no integer holds it.
fn number(text: &str) -> Result<Value<'static>, Error> {
    if !text.contains(['.', 'e', 'E']) {
        if let Ok(n) = text.parse::<i32>() {
            return Ok(Value::Int32(n));
        }
        if let Ok(n) = text.parse::<i64>() {
            return Ok(Value::Int64(n));
        }
    }
    text.parse().map(Value::Double).map_err(|_| Error::custom(format!("{text} is no number")))
}

/// The type an object of a wrapper's keys says, `None` for a document.
fn wrapper(entries: &[(Cow<'_, str>, Json<'_>)]) -> Result<Option<Value<'static>>, Error> {
    let Some((first, value)) = entries.first() else { return Ok(None) };
    if !first.starts_with('$') {
        return Ok(None);
    }
    let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_ref()).collect();
    let bad = |what: &str| Error::custom(format!("`{first}` holds {what}"));
    let text = |v: &Json<'_>, what: &str| match v {
        Json::Str(t) => Ok(t.to_string()),
        _ => Err(bad(what)),
    };
    let field = |v: &Json<'_>, key: &str| v.get(key).map(own).ok_or_else(|| bad(&format!("an object with `{key}`")));
    let exactly = |v: &Json<'_>, keys: &[&str]| match v {
        Json::Obj(e) if e.len() == keys.len() && e.iter().all(|(k, _)| keys.contains(&k.as_ref())) => Ok(()),
        _ => Err(bad(&format!("an object of {}", keys.join(", ")))),
    };
    let u32_of = |v: &Json<'_>| match v {
        Json::Num(n) => n.parse::<u32>().map_err(|_| bad("an integer of 32 bits")),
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
            t if t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) => t.parse().map_err(|_| bad("a float"))?,
            _ => return Err(bad("a float")),
        }),
        ["$numberDecimal"] => Value::Decimal128(text(value, "a string of a decimal")?.parse::<Decimal128>()?),
        ["$binary"] => {
            exactly(value, &["base64", "subType"])?;
            let bytes = unbase64(&text(&field(value, "base64")?, "base64")?).ok_or_else(|| bad("base64"))?;
            let sub = text(&field(value, "subType")?, "a subtype")?;
            let subtype = match sub.len() {
                1 | 2 => u8::from_str_radix(&sub, 16).map_err(|_| bad("a subtype of hex digits"))?,
                _ => return Err(bad("a subtype of one or two hex digits")),
            };
            Value::Binary(Binary { subtype, bytes: Cow::Owned(bytes) })
        }
        ["$uuid"] => Value::Binary(Uuid::parse_str(&text(value, "a UUID")?)?.into()),
        ["$code"] => Value::JavaScript(Cow::Owned(text(value, "a string")?)),
        ["$code", "$scope"] | ["$scope", "$code"] => {
            let code = text(&field_of(entries, "$code"), "a string")?;
            let scope = match Value::from_extjson(&field_of(entries, "$scope"))? {
                d @ Value::Document(_) => crate::write(&d)?,
                _ => return Err(bad("a document as its scope")),
            };
            Value::JavaScriptWithScope(Cow::Owned(code), Cow::Owned(scope))
        }
        ["$timestamp"] => {
            exactly(value, &["t", "i"])?;
            Value::Timestamp(Timestamp { time: u32_of(&field(value, "t")?)?, increment: u32_of(&field(value, "i")?)? })
        }
        ["$regularExpression"] => {
            exactly(value, &["pattern", "options"])?;
            let options = text(&field(value, "options")?, "a string")?;
            Value::Regex(Regex { pattern: Cow::Owned(text(&field(value, "pattern")?, "a string")?), options: Cow::Owned(options) })
        }
        ["$dbPointer"] => {
            exactly(value, &["$ref", "$id"])?;
            let Value::ObjectId(id) = Value::from_extjson(&field(value, "$id")?)? else {
                return Err(bad("an object id as its `$id`"));
            };
            Value::DbPointer(Cow::Owned(text(&field(value, "$ref")?, "a string")?), id)
        }
        ["$date"] => Value::DateTime(match value {
            Json::Str(t) => DateTime::parse_rfc3339(t)?,
            Json::Obj(_) => {
                exactly(value, &["$numberLong"])?;
                DateTime(strict_int(&text(&field(value, "$numberLong")?, "a string")?).ok_or_else(|| bad("an integer of 64 bits"))?)
            }
            _ => return Err(bad("a string or `$numberLong`")),
        }),
        ["$minKey"] if matches!(value, Json::Num(n) if n.as_str() == "1") => Value::MinKey,
        ["$maxKey"] if matches!(value, Json::Num(n) if n.as_str() == "1") => Value::MaxKey,
        ["$undefined"] if *value == Json::Bool(true) => Value::Undefined,
        ["$minKey" | "$maxKey" | "$undefined"] => return Err(bad("what it is written with, 1 or true")),
        _ => return Ok(None),
    }))
}

fn field_of(entries: &[(Cow<'_, str>, Json<'_>)], key: &str) -> Json<'static> {
    let v = entries.iter().find(|(k, _)| k == key).map(|(_, v)| v).expect("the key matched");
    own(v)
}

fn own(v: &Json<'_>) -> Json<'static> {
    match v {
        Json::Null => Json::Null,
        Json::Bool(b) => Json::Bool(*b),
        Json::Num(n) => Json::Num(NumText::new(n.as_str()).expect("a number")),
        Json::Str(t) => Json::Str(Cow::Owned(t.to_string())),
        Json::Arr(a) => Json::Arr(a.iter().map(own).collect()),
        Json::Obj(e) => Json::Obj(e.iter().map(|(k, v)| (Cow::Owned(k.to_string()), own(v))).collect()),
    }
}

/// An integer's text as the spec has one in a string: a sign and digits.
fn strict_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}
