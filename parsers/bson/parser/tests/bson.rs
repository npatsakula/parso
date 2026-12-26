//! The readers and writers against the `bson` crate: the same bytes
//! out, the same values in, the same refusals; and the errors pinned
//! at their bytes.

use bson::Bson;
use parso_bson::grammar::bson as grammar;
use parso_bson::grammar::bson::token;
use parso_bson::{
    read, write, Binary, DateTime, Decimal128, JavaScriptWithScope, ObjectId, Read, Reader, Regex,
    Timestamp, Value, Write,
};
use parso_test_support::bson::{reference_lexer, refusal};
use proptest::prelude::*;
use serde::{de::DeserializeOwned, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Debug;

mod common;
use common::*;

/// One value four ways, as the one element of a document: both writers
/// give the same bytes, and each reader gives the value back from them.
fn both_ways<T>(value: T) -> Result<(), TestCaseError>
where
    T: Write<parso_bson::Bson> + for<'i> Read<'i, parso_bson::Bson> + Serialize + DeserializeOwned + PartialEq + Debug,
{
    let doc = BTreeMap::from([("v".to_string(), value)]);
    let ours = write(&doc).expect("writes");
    let theirs = bson::serialize_to_vec(&doc).expect("writes");
    prop_assert_eq!(&ours, &theirs);
    prop_assert_eq!(&read::<BTreeMap<String, T>>(&theirs).expect("reads"), &doc);
    prop_assert_eq!(&bson::deserialize_from_slice::<BTreeMap<String, T>>(&ours).expect("reads"), &doc);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn numbers_and_text_go_both_ways(
        i in any::<i64>(), u in 0..=i64::MAX as u64, word in any::<u32>(), small in any::<i16>(), byte in any::<u8>(),
        f in any::<f64>().prop_filter("NaN is not itself", |f| !f.is_nan()), b in any::<bool>(), s in ".{0,40}",
    ) {
        both_ways(i)?;
        both_ways(u)?;
        both_ways(word)?;
        both_ways(i64::from(word) as i32)?;
        both_ways(small)?;
        both_ways(small as u16)?;
        both_ways(byte)?;
        both_ways(byte as i8)?;
        both_ways(f)?;
        both_ways(f as f32)?;
        both_ways(b)?;
        both_ways(s)?;
        both_ways(())?;
    }

    #[test]
    fn containers_go_both_ways(
        list in proptest::collection::vec(any::<i32>(), 0..20),
        words in proptest::collection::vec(".{0,8}", 0..8),
        map in proptest::collection::btree_map("[a-z]{0,6}", any::<i64>(), 0..8),
        maybe in proptest::option::of(any::<u16>()),
        floats in proptest::collection::vec(proptest::option::of(-1.0e9f64..1.0e9), 0..8),
        tuple in (any::<u8>(), any::<bool>(), ".{0,6}"),
    ) {
        both_ways(list)?;
        both_ways(words.clone())?;
        both_ways(map.clone())?;
        both_ways(maybe)?;
        both_ways(floats)?;
        both_ways(tuple.clone())?;
        both_ways((tuple.0,))?;
        both_ways(vec![(words, map)])?;
    }

    #[test]
    fn a_document_reads_and_writes_as_bson_does(doc in document()) {
        let value = Value::Document(doc);
        let theirs = as_theirs(&value).expect("has no pointer");
        let Bson::Document(their_doc) = &theirs else { unreachable!() };
        let bytes = their_doc.to_vec().expect("writes");
        prop_assert_eq!(&write(&value).expect("writes"), &bytes);
        // Printed, a NaN being the same reading and not equal to itself.
        let ours: Value<'_> = read(&bytes).expect("reads");
        prop_assert_eq!(format!("{ours:?}"), format!("{value:?}"));
        prop_assert_eq!(format!("{:?}", theirs_read(&bytes)), format!("{:?}", Some(their_doc)));
        // Skipped is read: to the end, and nothing after.
        let mut cur = Reader::new(&bytes);
        cur.skip_value().expect("skips");
        prop_assert!(cur.is_done().unwrap());
        prop_assert!(grammar::parse(&bytes).is_ok());
        // The emitted scan's tokens are the reference lexer's.
        let reference: Vec<(u8, u32, u32)> = reference_lexer()
            .lex(&bytes)
            .expect("lexes")
            .iter()
            .map(|s| (s.kind as u8, s.start as u32, (s.start + s.len) as u32))
            .collect();
        let emitted = token::lex(&bytes).expect("lexes");
        let emitted: Vec<(u8, u32, u32)> =
            emitted.kinds.iter().zip(&emitted.spans).map(|(kind, span)| (*kind, span.0, span.1)).collect();
        prop_assert_eq!(emitted, reference);
    }

    #[test]
    fn damage_is_refused_where_bson_refuses_it(
        doc in document(),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = write(&Value::Document(doc)).expect("writes");
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
        }
        let ours = read::<Value<'_>>(&bytes);
        let mut cur = Reader::new(&bytes);
        let skipped = cur.skip_value().is_ok() && cur.is_done().unwrap_or(false);
        // What is skipped is what the grammar takes, and a value read
        // is that and its strings as their lengths say and UTF-8.
        prop_assert_eq!(skipped, grammar::parse(&bytes).is_ok(), "{:02x?}", bytes);
        prop_assert!(skipped || ours.is_err(), "{:02x?}", bytes);
        prop_assert_eq!(reference_lexer().lex(&bytes).is_ok(), token::lex(&bytes).is_ok());
        match (theirs_read(&bytes), &ours) {
            (_, Ok(value)) if as_theirs(value).is_none() => {}
            (Some(theirs), Ok(value)) => {
                prop_assert_eq!(format!("{:?}", as_theirs(value)), format!("{:?}", Some(Bson::Document(theirs))), "{:02x?}", bytes);
            }
            (None, Err(_)) => {}
            // In an array the names are not looked at, and `bson` holds them to UTF-8.
            (None, Ok(_)) if an_array_has_a_name_not_utf8(&bytes) => {}
            // Bytes of kind 2 hold a length of their own, which `bson` checks.
            (None, Ok(value)) if has_old_binary(value) => {}
            (theirs, ours) => prop_assert!(false, "{theirs:?} and {ours:?} of {bytes:02x?}"),
        }
    }
}

/// Whether bytes of kind 2 are anywhere in the value.
fn has_old_binary(value: &Value<'_>) -> bool {
    match value {
        Value::Binary(binary) => binary.subtype == 2,
        Value::Array(values) => values.iter().any(has_old_binary),
        Value::Document(elements) => elements.iter().any(|(_, value)| has_old_binary(value)),
        _ => false,
    }
}

/// Whether an element of an array has a name that is not UTF-8.
fn an_array_has_a_name_not_utf8(bytes: &[u8]) -> bool {
    let lexed = token::lex(bytes).expect("lexes");
    let mut arrays = Vec::new();
    for (kind, span) in lexed.kinds.iter().zip(&lexed.spans) {
        match *kind {
            token::K_Doc => arrays.push(false),
            token::K_End => _ = arrays.pop(),
            token::K_Stop => {}
            kind => {
                let name = bytes[span.0 as usize + 1..].split(|byte| *byte == 0).next().unwrap();
                if arrays.last() == Some(&true) && std::str::from_utf8(name).is_err() {
                    return true;
                }
                if kind == token::K_Arr || kind == token::K_Sub {
                    arrays.push(kind == token::K_Arr);
                }
            }
        }
    }
    false
}

fn one(name: &'static str, value: Value<'static>) -> Vec<u8> {
    write(&Value::Document(vec![(Cow::Borrowed(name), value)])).expect("writes")
}

#[test]
fn what_is_written_lexes_as_its_token() {
    let id = ObjectId(*b"twelve bytes");
    let scope = one("x", Value::Null);
    let scoped = JavaScriptWithScope::new("x".into(), Cow::Owned(scope)).expect("one document");
    let each = [
        (Value::Double(1.5), token::K_Double),
        (Value::String("text".into()), token::K_Str),
        (Value::Binary(Binary { subtype: 0, bytes: Cow::Borrowed(b"\x00\x01") }), token::K_Bin),
        (Value::Undefined, token::K_Undefined),
        (Value::ObjectId(id), token::K_Oid),
        (Value::Boolean(true), token::K_Bool),
        (Value::DateTime(DateTime(-1)), token::K_Date),
        (Value::Null, token::K_Null),
        (Value::Regex(Regex { pattern: "a+".into(), options: "i".into() }), token::K_Regex),
        (Value::DbPointer("db.things".into(), id), token::K_Pointer),
        (Value::JavaScript("f()".into()), token::K_Code),
        (Value::Symbol("sym".into()), token::K_Symbol),
        (Value::JavaScriptWithScope(scoped), token::K_Scoped),
        (Value::Int32(7), token::K_Int32),
        (Value::Timestamp(Timestamp { time: 1, increment: 2 }), token::K_Stamp),
        (Value::Int64(7), token::K_Int64),
        (Value::Decimal128(Decimal128([9; 16])), token::K_Decimal),
        (Value::MaxKey, token::K_MaxKey),
        (Value::MinKey, token::K_MinKey),
    ];
    for (value, kind) in each {
        let bytes = one("name", value.clone());
        let kinds = token::lex(&bytes).expect("lexes").kinds;
        assert_eq!(kinds, [token::K_Doc, kind, token::K_Stop, token::K_End], "{value:?}");
        assert_eq!(read::<Value<'_>>(&bytes).unwrap(), Value::Document(vec![("name".into(), value)]));
        // What `bson` reads of it, it writes as the same bytes.
        assert_eq!(theirs_read(&bytes).expect("reads").to_vec().unwrap(), bytes);
    }
    for (value, kind) in [(Value::Document(vec![]), token::K_Sub), (Value::Array(vec![]), token::K_Arr)] {
        let kinds = token::lex(&one("", value)).expect("lexes").kinds;
        assert_eq!(kinds, [token::K_Doc, kind, token::K_Stop, token::K_End, token::K_Stop, token::K_End]);
    }
}

/// The values that are BSON's own, as a struct's fields.
#[test]
fn the_formats_own_values_are_fields() {
    type All<'i> = ((ObjectId, DateTime, Timestamp), (Decimal128, Binary<'i>, Regex<'i>));
    let all: All<'_> = (
        (ObjectId([7; 12]), DateTime(1_700_000_000_000), Timestamp { time: 5, increment: 6 }),
        (
            Decimal128([1; 16]),
            Binary { subtype: 0x80, bytes: Cow::Borrowed(b"bytes") },
            Regex { pattern: "^a".into(), options: "im".into() },
        ),
    );
    let doc = BTreeMap::from([("all", &all)]);
    let bytes = write(&doc).unwrap();
    assert_eq!(read::<BTreeMap<&str, All<'_>>>(&bytes).unwrap(), BTreeMap::from([("all", all)]));
    let theirs = theirs_read(&bytes).expect("reads");
    assert_eq!(theirs.to_vec().unwrap(), bytes);
    let stamp = theirs.get_array("all").unwrap()[0].as_array().unwrap()[2].as_timestamp().unwrap();
    assert_eq!((stamp.time, stamp.increment), (5, 6));
}

/// Where an error is and what it says, its path first: "at `id`: 2: …".
fn placed<'i, T: Read<'i, parso_bson::Bson> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    let e = read::<T>(bytes).unwrap_err();
    let path = if e.path().is_empty() { String::new() } else { format!("at `{}`: ", e.path_text()) };
    format!("{path}{}: {}", e.offset().unwrap(), e.message())
}

/// Each refusal at its byte, and each one `bson`'s too.
#[test]
fn the_traps() {
    let string = |length: u8, body: &[u8]| [&[(11 + body.len()) as u8, 0, 0, 0, 0x02][..], b"a\0", &[length, 0, 0, 0], body, &[0]].concat();
    let traps: Vec<(Vec<u8>, &str)> = vec![
        (vec![], "0: expected a value, found end of input"),
        (vec![5, 0, 0, 0], "0: the input ends 1 byte short of this token's length"),
        (vec![4, 0, 0, 0, 0], "4: expected an element, found the end of a document's bytes"),
        (vec![3, 0, 0, 0, 0], "0: expected a length of its header's bytes at least, found a shorter one"),
        (vec![6, 0, 0, 0, 0, 0], "5: expected the end of a document's bytes, found the end of a document"),
        (vec![5, 0, 0, 0, 0, 0], "5: expected the end of the input, found more bytes"),
        // An element of no kind, and a boolean of 2.
        ([&[8u8, 0, 0, 0, 0x20][..], b"a\0", &[0]].concat(), "4: expected '\\x00'..='\\x13', '\\x7f' or '\\xff', found ` `"),
        ([&[9u8, 0, 0, 0, 0x08][..], b"a\0", &[2, 0]].concat(), "4: expected '\\x00'..='\\x01', found `\\x02`"),
        // A string of no bytes, one that ends in no zero, one not UTF-8.
        (string(0, b""), "4: expected a zero byte after a string, which its length counts, found another byte"),
        (string(2, b"xy"), "4: expected a zero byte after a string, which its length counts, found another byte"),
        (string(2, b"\xFF\0"), "11: expected UTF-8 text, found bytes that are not UTF-8"),
        (vec![8, 0, 0, 0, 0x0A, 0xFF, 0, 0], "5: expected UTF-8 text, found bytes that are not UTF-8"),
        // A string and a document that say more bytes than the document they are in has.
        (string(9, b"x\0"), "4: expected a value inside its container, found one past the container's end"),
        ([&[13u8, 0, 0, 0, 0x03][..], b"a\0", &[9, 0, 0, 0, 0, 0]].concat(), "4: the input ends 3 bytes short of this token's length"),
        ([&[8u8, 0, 0, 0, 0x0A][..], b"abc"].concat(), "4: expected any byte, found end of input"),
    ];
    for (bytes, said) in &traps {
        assert_eq!(placed::<Value<'_>>(bytes), *said, "{bytes:02x?}");
        assert!(theirs_read(bytes).is_none(), "{bytes:02x?}");
    }

    type Ints = BTreeMap<String, u8>;
    assert_eq!(placed::<Ints>(&one("a", Value::String("x".into()))), "at `a`: 4: expected an integer, found a string");
    assert_eq!(placed::<Ints>(&one("a", Value::Int32(300))), "at `a`: 4: 300 does not fit u8");
    assert_eq!(placed::<Ints>(&[]), "0: expected a document, found end of input");
    let three = write(&BTreeMap::from([("t", (1u8, 2u8, 3u8))])).unwrap();
    assert_eq!(placed::<BTreeMap<&str, (u8, u8)>>(&three), "at `t`: 25: expected an array of 2, found a longer one");
    assert_eq!(
        placed::<BTreeMap<&str, (u8, u8, u8, u8)>>(&three),
        "at `t`: 32: expected an integer, found the end of a document"
    );
    assert_eq!(placed::<Vec<u8>>(&three), "0: expected bytes, found a document");
    assert_eq!(placed::<u8>(&three), "0: expected an integer, found a document");

    // What is no document, and what the format has no place for.
    let unwritten = |made: parso_bson::Result<Vec<u8>>| made.unwrap_err().to_string();
    assert_eq!(unwritten(write(&5u8)), "a document is a struct or a map, and this is an integer");
    assert_eq!(unwritten(write(&vec![1u8])), "a document is a struct or a map, and this is bytes");
    assert_eq!(
        unwritten(write(&BTreeMap::from([("a", u64::MAX)]))),
        "18446744073709551615 does not fit a 64-bit integer with a sign, the format's widest"
    );
    // An integer key is its text, the name `"1"`.
    assert_eq!(read::<BTreeMap<u8, u8>>(&write(&BTreeMap::from([(1u8, 1u8)])).unwrap()).unwrap(), BTreeMap::from([(1, 1)]));
    // A name the document has twice is refused, at the later, as CBOR's
    // is — before, the later element took the earlier's place.
    let one = write(&BTreeMap::from([("a", 1u8)])).unwrap();
    let element = &one[4..one.len() - 1];
    let mut twice = (5 + 2 * element.len() as u32).to_le_bytes().to_vec();
    twice.extend_from_slice(element);
    twice.extend_from_slice(element);
    twice.push(0);
    assert_eq!(placed::<BTreeMap<String, u8>>(&twice), "11: key `a` given twice");
    // Twelve is the most a tuple is, as in every format that holds one (four before).
    type Twelve = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    let twelve: Twelve = (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    let held = BTreeMap::from([("t", twelve)]);
    assert_eq!(read::<BTreeMap<&str, Twelve>>(&write(&held).unwrap()).unwrap(), held);
    assert_eq!(unwritten(write(&BTreeMap::from([("a\0b", 1u8)]))), "the name \"a\\0b\" holds a zero byte, where a name ends");
}

/// Documents in documents: read as deep as the lexer's limit, off the
/// call stack when passed over, and refused past it.
#[test]
fn nesting_is_read_to_the_limit_and_refused_past_it() {
    let nested = |depth: usize| {
        // Each is its length, the tag and empty name of the one in it, and at the end a zero.
        let mut bytes = Vec::new();
        for level in 0..depth {
            bytes.extend(((5 + (depth - 1 - level) * 7) as u32).to_le_bytes());
            if level + 1 < depth {
                bytes.extend([0x03, 0]);
            }
        }
        bytes.extend(std::iter::repeat_n(0, depth));
        bytes
    };
    let shallow = nested(100);
    assert!(read::<Value<'_>>(&shallow).is_ok());
    assert!(theirs_read(&shallow).is_some());
    let mut cur = Reader::new(&shallow);
    cur.skip_value().unwrap();
    assert!(cur.is_done().unwrap());

    let deep = nested(10_000);
    assert_eq!(refusal::<Value<'_>>(&deep), "nesting past the limit of 512 at byte 3070");
    assert_eq!(Reader::new(&deep).skip_value().unwrap_err().to_string(), "nesting past the limit of 512 at byte 3070");
}

/// A read by hand: the driver's calls in the grammar's order.
#[test]
fn a_reader_is_driven_by_hand() {
    let bytes = write(&Value::Document(vec![
        ("id".into(), Value::Int32(7)),
        ("tags".into(), Value::Array(vec![Value::String("a".into()), Value::String("b".into())])),
        ("skipped".into(), Value::Document(vec![("deep".into(), Value::Array(vec![Value::Null]))])),
        ("last".into(), Value::Boolean(true)),
    ]))
    .unwrap();
    let mut cur = Reader::new(&bytes);
    let mut fields = cur.begin_document().unwrap();
    let mut seen = Vec::new();
    while cur.more(&mut fields).unwrap() {
        let name = cur.key_str().unwrap();
        seen.push(name);
        match name {
            "id" => assert_eq!(cur.value::<u8>().unwrap(), 7),
            "tags" => {
                let mut tags = cur.begin_array().unwrap();
                let mut read = Vec::new();
                while cur.more(&mut tags).unwrap() {
                    assert_eq!(cur.key().unwrap(), parso_bson::Key::Text(read.len().to_string().as_bytes()));
                    read.push(cur.value::<&str>().unwrap());
                }
                assert_eq!(read, ["a", "b"]);
                assert!(!cur.more(&mut tags).unwrap());
            }
            "last" => assert!(cur.value::<bool>().unwrap()),
            _ => cur.skip_value().unwrap(),
        }
    }
    assert_eq!(seen, ["id", "tags", "skipped", "last"]);
    assert!(cur.is_done().unwrap());
}

/// A document of one string element whose name is `n` bytes.
fn named(n: usize) -> Vec<u8> {
    let mut element = vec![0x02];
    element.extend("a".repeat(n).as_bytes());
    element.push(0);
    element.extend(3u32.to_le_bytes());
    element.extend(b"hi\0");
    let mut doc = ((element.len() + 5) as u32).to_le_bytes().to_vec();
    doc.extend(element);
    doc.push(0);
    doc
}

/// A name is the element's header: one of 250 bytes or more is read
/// whole, not wrapped at a byte; past 65,535 the header is refused.
#[test]
fn long_names_are_read_whole() {
    for n in [249, 250, 251, 600, 65_000] {
        let doc = named(n);
        let want = Value::Document(vec![(Cow::Owned("a".repeat(n)), Value::String(Cow::Borrowed("hi")))]);
        assert_eq!(read::<Value>(&doc).expect("reads"), want, "{n}");
        let map = read::<BTreeMap<String, String>>(&doc).expect("reads");
        assert_eq!(map, BTreeMap::from([("a".repeat(n), "hi".to_string())]), "{n}");
    }
    let long = Value::Document(vec![(Cow::Owned("k".repeat(400)), Value::String(Cow::Borrowed("hello")))]);
    assert_eq!(read::<Value>(&write(&long).expect("writes")).expect("reads"), long);
    let error = read::<Value>(&named(70_000)).expect_err("a header past 16 bits");
    assert!(matches!(error.kind(), parso_bson::ErrorKind::Limit { .. }), "{error}");
}

#[cfg(feature = "extjson")]
#[test]
fn from_extjson_guards_depth_and_handles_numbers() {
    let deep = (0..=parso_bson::Limits::COUNTED.depth).fold(parso_json::Value::Null, |v, _| parso_json::Value::Array(vec![v]));
    let e = Value::from_extjson(&deep).unwrap_err();
    assert!(matches!(e.kind(), parso_bson::ErrorKind::Limit { what: "nesting", .. }), "{e}");
    std::mem::forget(deep);

    assert!(Value::parse_extjson("1e1000").is_err());

    let neg_zero = Value::parse_extjson("-0").unwrap();
    match neg_zero {
        Value::Double(f) => assert!(f == 0.0 && f.is_sign_negative()),
        other => panic!("expected Double(-0.0), got {other:?}"),
    }

    // Invalid hex subType, non-finite $numberDouble, and NUL in $regularExpression.
    assert!(Value::parse_extjson(r#"{"$binary":{"base64":"","subType":"zz"}}"#).is_err());
    assert!(Value::parse_extjson(r#"{"$numberDouble":"1e1000"}"#).is_err());
    assert!(Value::parse_extjson(r#"{"$regularExpression":{"pattern":"a\u0000b","options":""}}"#).is_err());
}

#[test]
fn scoped_js_validates_nested_depth() {
    let mut scope = one("x", Value::Null);
    for _ in 0..=parso_bson::Limits::COUNTED.depth {
        let js = JavaScriptWithScope::new("".into(), Cow::Owned(scope));
        match js {
            Ok(j) => scope = one("s", Value::JavaScriptWithScope(j)),
            Err(e) => {
                assert!(matches!(e.kind(), parso_bson::ErrorKind::Limit { what: "nesting", .. }), "{e}");
                return;
            }
        }
    }
    panic!("expected nesting limit error on deeply nested JavaScriptWithScope");
}
