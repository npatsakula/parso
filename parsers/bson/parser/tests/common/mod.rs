//! What the BSON suites share: the case count, `bson`'s side of a
//! value, and documents of every kind of element.

#![allow(dead_code)]

use bson::{Bson, Document as Theirs};
use parso_bson::{
    write, Binary, DateTime, Decimal128, Document, JavaScriptWithScope, ObjectId, Regex, Timestamp,
    Value,
};
use proptest::prelude::*;
use std::borrow::Cow;

pub fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// What `bson` reads, if it reads all of the input.
pub fn theirs_read(mut input: &[u8]) -> Option<Theirs> {
    let doc = Theirs::from_reader(&mut input).ok()?;
    input.is_empty().then_some(doc)
}

/// A value as `bson` has it, or `None` for a pointer, which that crate
/// reads and gives no way to make.
pub fn as_theirs(value: &Value<'_>) -> Option<Bson> {
    Some(match value {
        Value::Double(f) => Bson::Double(*f),
        Value::String(text) => Bson::String(text.to_string()),
        Value::Document(elements) => Bson::Document(as_their_document(elements)?),
        Value::Array(values) => Bson::Array(values.iter().map(as_theirs).collect::<Option<_>>()?),
        Value::Binary(binary) => {
            Bson::Binary(bson::Binary { subtype: binary.subtype.into(), bytes: binary.bytes.to_vec() })
        }
        Value::Undefined => Bson::Undefined,
        Value::ObjectId(id) => Bson::ObjectId(bson::oid::ObjectId::from_bytes(id.0)),
        Value::Boolean(b) => Bson::Boolean(*b),
        Value::DateTime(time) => Bson::DateTime(bson::DateTime::from_millis(time.0)),
        Value::Null => Bson::Null,
        Value::Regex(regex) => {
            // The options as they stand in the input here, and sorted
            // when `bson` reads them.
            let mut options: Vec<char> = regex.options.chars().collect();
            options.sort_unstable();
            Bson::RegularExpression(bson::Regex {
                pattern: (&*regex.pattern).try_into().ok()?,
                options: options.into_iter().collect::<String>().try_into().ok()?,
            })
        }
        Value::DbPointer(..) => return None,
        Value::JavaScript(code) => Bson::JavaScriptCode(code.to_string()),
        Value::Symbol(text) => Bson::Symbol(text.to_string()),
        Value::JavaScriptWithScope(scoped) => Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
            code: scoped.code().to_string(),
            scope: theirs_read(scoped.scope())?,
        }),
        Value::Int32(n) => Bson::Int32(*n),
        Value::Timestamp(stamp) => Bson::Timestamp(bson::Timestamp { time: stamp.time, increment: stamp.increment }),
        Value::Int64(n) => Bson::Int64(*n),
        Value::Decimal128(decimal) => Bson::Decimal128(bson::Decimal128::from_bytes(decimal.0)),
        Value::MaxKey => Bson::MaxKey,
        Value::MinKey => Bson::MinKey,
    })
}

pub fn as_their_document(elements: &Document<'_>) -> Option<Theirs> {
    let mut doc = Theirs::new();
    for (name, value) in elements {
        doc.insert(name.to_string(), as_theirs(value)?);
    }
    Some(doc)
}

pub fn text() -> impl Strategy<Value = Cow<'static, str>> {
    ".{0,12}".prop_map(Cow::Owned)
}

pub fn leaf() -> impl Strategy<Value = Value<'static>> {
    // Every kind of bytes but 2, which `bson` writes a second length into.
    let subtype = prop_oneof![Just(0u8), Just(1), 3u8..10, 0x80u8..=0xFF];
    prop_oneof![
        any::<f64>().prop_map(Value::Double),
        text().prop_map(Value::String),
        (subtype, proptest::collection::vec(any::<u8>(), 0..20))
            .prop_map(|(subtype, bytes)| Value::Binary(Binary { subtype, bytes: Cow::Owned(bytes) })),
        Just(Value::Undefined),
        any::<[u8; 12]>().prop_map(|id| Value::ObjectId(ObjectId(id))),
        any::<bool>().prop_map(Value::Boolean),
        any::<i64>().prop_map(|ms| Value::DateTime(DateTime(ms))),
        Just(Value::Null),
        ("[a-z/.é]{0,8}", "i?l?m?s?u?x?")
            .prop_map(|(pattern, options)| Value::Regex(Regex { pattern: pattern.into(), options: options.into() })),
        text().prop_map(Value::JavaScript),
        text().prop_map(Value::Symbol),
        any::<i32>().prop_map(Value::Int32),
        any::<(u32, u32)>().prop_map(|(time, increment)| Value::Timestamp(Timestamp { time, increment })),
        any::<i64>().prop_map(Value::Int64),
        any::<[u8; 16]>().prop_map(|bytes| Value::Decimal128(Decimal128(bytes))),
        Just(Value::MaxKey),
        Just(Value::MinKey),
    ]
}

/// Elements of names no two of which are one, `bson`'s document being
/// a map.
pub fn elements(of: impl Strategy<Value = Value<'static>>) -> impl Strategy<Value = Document<'static>> {
    proptest::collection::vec(("[a-zA-Z0-9_ é]{0,6}", of), 0..6).prop_map(|mut elements| {
        let mut seen = std::collections::HashSet::new();
        elements.retain(|(name, _)| seen.insert(name.clone()));
        elements.into_iter().map(|(name, value)| (Cow::Owned(name), value)).collect()
    })
}

pub fn document() -> impl Strategy<Value = Document<'static>> {
    let value = leaf().prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            elements(inner.clone()).prop_map(Value::Document),
            (text(), elements(inner)).prop_map(|(code, scope)| {
                Value::JavaScriptWithScope(
                    JavaScriptWithScope::new(code, Cow::Owned(write(&Value::Document(scope)).expect("writes")))
                        .expect("the scope is a document's bytes"),
                )
            }),
        ]
    });
    elements(value)
}
