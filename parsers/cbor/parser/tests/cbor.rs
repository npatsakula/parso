//! The readers and writers against `ciborium`: the same bytes out, the
//! same values in, the same refusals; and every way the format has of
//! writing one value, a wider count, no count, a string in chunks,
//! read as that value.

use ciborium::value::Value as Theirs;
use parso_cbor::grammar::cbor::token;
use parso_cbor::grammar::{cbor, half, put};
use parso_cbor::{read, write, Cbor, Read, Reader, Tagged, Value, Write};
use parso_test_support::cbor::{reference_lexer, refusal};
use parso_test_support::Pieces;
use proptest::prelude::*;
use serde::{de::DeserializeOwned, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;

mod common;
use common::*;

/// What `ciborium` reads, if it reads all of the input.
fn theirs_read<T: DeserializeOwned>(mut input: &[u8]) -> Option<T> {
    let value = ciborium::from_reader(&mut input).ok()?;
    input.is_empty().then_some(value)
}

/// One value four ways: both writers give the same bytes, and each
/// reader gives the value back from them.
fn both_ways<T>(value: &T) -> Result<(), TestCaseError>
where
    T: Write<Cbor> + for<'i> Read<'i, Cbor> + Serialize + DeserializeOwned + PartialEq + Debug,
{
    let ours = write(value).expect("writes");
    let theirs = theirs_written(value);
    prop_assert_eq!(&ours, &theirs);
    prop_assert_eq!(&read::<T>(&theirs).expect("reads"), value);
    prop_assert_eq!(&theirs_read::<T>(&ours).expect("reads"), value);
    Ok(())
}

fn finite() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>().prop_filter("NaN is not itself", |f| !f.is_nan()),
        // What a narrower width holds.
        any::<f32>().prop_filter("NaN", |f| !f.is_nan()).prop_map(f64::from),
        any::<u16>().prop_map(half).prop_filter("NaN", |f| !f.is_nan()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn numbers_and_text_go_both_ways(
        u in any::<u64>(), i in any::<i64>(), small in -200i64..70_000, byte in any::<u8>(),
        f in finite(), g in any::<f32>().prop_filter("NaN", |f| !f.is_nan()),
        s in ".{0,300}", b in any::<bool>(),
    ) {
        both_ways(&u)?;
        both_ways(&i)?;
        both_ways(&small)?;
        both_ways(&(small as i32))?;
        both_ways(&byte)?;
        both_ways(&(byte as i8))?;
        both_ways(&f)?;
        both_ways(&g)?;
        both_ways(&s)?;
        both_ways(&b)?;
        both_ways(&())?;
    }

    #[test]
    fn containers_go_both_ways(
        list in proptest::collection::vec(proptest::option::of(any::<i32>()), 0..40),
        map in proptest::collection::btree_map(".{0,12}", proptest::collection::vec(any::<u16>(), 0..20), 0..30),
        hashed in proptest::collection::hash_map(any::<u32>(), ".{0,8}", 0..20),
        pair in (any::<u8>(), ".{0,40}", finite()),
        nested in proptest::collection::vec(proptest::collection::vec((any::<i64>(), any::<bool>()), 0..5), 0..30),
    ) {
        both_ways(&list)?;
        both_ways(&map)?;
        both_ways(&pair)?;
        both_ways(&nested)?;
        both_ways(&Box::new(list.clone()))?;
        // A hash map's order is its own, so the bytes are not compared.
        let bytes = write(&hashed).expect("writes");
        prop_assert_eq!(&read::<HashMap<u32, String>>(&bytes).expect("reads"), &hashed);
        prop_assert_eq!(&theirs_read::<HashMap<u32, String>>(&bytes).expect("reads"), &hashed);
        prop_assert_eq!(&read::<HashMap<u32, String>>(&theirs_written(&hashed)).expect("reads"), &hashed);
    }
}

/// A [`Value`] as `ciborium`'s, which has none for undefined or a
/// simple value, and reads the tags 2 and 3, big numbers, as integers.
fn as_theirs(value: &Value<'_>) -> Option<Theirs> {
    Some(match value {
        Value::Null => Theirs::Null,
        Value::Undefined | Value::Simple(_) | Value::Tag(2 | 3, _) => return None,
        Value::Bool(b) => Theirs::Bool(*b),
        Value::Int(n) => Theirs::Integer((*n).try_into().expect("in the format's range")),
        Value::Float(f) => Theirs::Float(*f),
        Value::Text(s) => Theirs::Text(s.to_string()),
        Value::Bytes(b) => Theirs::Bytes(b.to_vec()),
        Value::Tag(number, value) => Theirs::Tag(*number, Box::new(as_theirs(value)?)),
        Value::Array(items) => Theirs::Array(items.iter().map(as_theirs).collect::<Option<_>>()?),
        Value::Map(pairs) => {
            Theirs::Map(pairs.iter().map(|(k, v)| Some((as_theirs(k)?, as_theirs(v)?))).collect::<Option<_>>()?)
        }
    })
}

fn shown(value: &Result<Value<'_>, parso_cbor::Error>) -> String {
    format!("{:?}", value.as_ref().ok().map(as_theirs))
}

fn is_overlong_simple(bytes: &[u8], err: &parso_cbor::Error) -> bool {
    let Some(at) = err.offset() else { return false };
    let Some(&[0xF8, b]) = bytes.get(at..at + 2) else { return false };
    b < 0x20
        && matches!(
            err.kind(),
            parso_core::error::ErrorKind::Syntax {
                found: parso_core::error::Found::Byte(found),
                ..
            } if *found == b
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_document_reads_and_writes_as_ciborium_does(doc in document()) {
        let bytes = theirs_written(&doc);
        let value: Value<'_> = read(&bytes).expect("reads");
        // Printed, a NaN being the same reading and not equal to itself.
        prop_assert_eq!(format!("{:?}", as_theirs(&value)), format!("{:?}", Some(&doc)));
        prop_assert_eq!(write(&value).expect("writes"), bytes.clone());
        // Skipped is read: to the end, and nothing after.
        let mut cur = Reader::new(&bytes);
        cur.skip_value().expect("skips");
        prop_assert!(cur.is_done().unwrap());
        prop_assert!(cbor::parse(&bytes).is_ok());
    }

    #[test]
    fn every_way_of_writing_a_document_reads_as_it(
        doc in document(),
        hows in proptest::collection::vec(any::<u8>(), 1..40),
    ) {
        let mut bytes = Vec::new();
        encode(&doc, &mut hows.iter().copied().cycle(), &mut bytes);
        let value = read::<Value<'_>>(&bytes);
        prop_assert_eq!(shown(&value), format!("{:?}", Some(Some(&doc))), "{:02x?}", bytes);
        prop_assert_eq!(format!("{:?}", theirs_read::<Theirs>(&bytes)), format!("{:?}", Some(&doc)));
        let mut cur = Reader::new(&bytes);
        cur.skip_value().expect("skips");
        prop_assert!(cur.is_done().unwrap());
        prop_assert!(cbor::parse(&bytes).is_ok());
        // Written back it is the shortest form, which is `ciborium`'s.
        prop_assert_eq!(write(&value.unwrap()).expect("writes"), theirs_written(&doc));
        // The table's tokens are the reference lexer's.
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
    fn damage_is_refused_where_ciborium_refuses_it(
        doc in document(),
        hows in proptest::collection::vec(any::<u8>(), 1..40),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = Vec::new();
        encode(&doc, &mut hows.iter().copied().cycle(), &mut bytes);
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
        // is that and its strings UTF-8.
        prop_assert_eq!(skipped, cbor::parse(&bytes).is_ok(), "{:02x?}", bytes);
        prop_assert!(skipped || ours.is_err(), "{:02x?}", bytes);
        prop_assert_eq!(reference_lexer().lex(&bytes).is_ok(), token::lex(&bytes).is_ok());
        match (theirs_read::<Theirs>(&bytes), &ours) {
            // `ciborium` has no value for undefined, which it reads as
            // null, or for a simple one, which it refuses, and a big
            // number is an integer to it.
            (_, Ok(value)) if as_theirs(value).is_none() => {}
            (Some(theirs), Ok(value)) => {
                prop_assert_eq!(format!("{:?}", as_theirs(value)), format!("{:?}", Some(theirs)), "{:02x?}", bytes);
            }
            (None, Err(_)) => {}
            // `ciborium` takes a chunk of an indefinite string that is
            // itself indefinite, which RFC 8949 §3.2.3 refuses and so do
            // we: `nested_indefinite_chunks_are_refused`.
            (Some(_), Err(e)) if matches!(e.kind(), parso_core::error::ErrorKind::Type { expected, found } if expected == "a string's chunk" && found == "a string") => {}
            // `ciborium` 0.2 accepts ill-formed two-byte simple values
            // `0xF8 0x00..=0x1F` (e.g. `[0xF8, 0x14]` as `false`), which
            // RFC 8949 §3.3 forbids and our grammar refuses at lex time:
            // `overlong_two_byte_simple_values_are_refused`.
            (Some(_), Err(e)) if is_overlong_simple(&bytes, e) => {}
            (theirs, ours) => prop_assert!(false, "{theirs:?} and {ours:?} of {bytes:02x?}"),
        }
    }
}

#[test]
fn a_half_is_read_and_written_bit_for_bit() {
    for bits in 0..=u16::MAX {
        let value = half(bits);
        let mut out = Vec::new();
        put::f64(&mut out, value);
        assert_eq!(out, [&[0xF9][..], &bits.to_be_bytes()].concat(), "{bits:#06x} is {value}");
        assert_eq!(read::<f64>(&out).unwrap().to_bits(), value.to_bits());
    }
    assert_eq!(half(0x3C00), 1.0);
    assert_eq!(half(0xC400), -4.0);
    assert_eq!(half(0x0001), 5.960464477539063e-8);
    assert_eq!(half(0x7BFF), 65504.0);
    assert_eq!(half(0x7C00), f64::INFINITY);
    assert_eq!(write(&f64::NAN).unwrap(), [0xF9, 0x7E, 0x00]);
    assert_eq!(write(&-0.0f64).unwrap(), [0xF9, 0x80, 0x00]);
    assert_eq!(write(&100_000.0f64).unwrap(), [0xFA, 0x47, 0xC3, 0x50, 0x00]);
    assert_eq!(write(&1.1f64).unwrap(), [0xFB, 0x3F, 0xF1, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9A]);
    assert_eq!(write(&1.0e-320f64).unwrap()[0], 0xFB);
}

/// Every byte the writer puts out is the token it is named for, by the
/// lexer the readers use, and in the shortest form there is.
#[test]
fn what_is_put_lexes_as_its_token() {
    let kinds = |bytes: &[u8]| token::lex(bytes).expect("lexes").kinds;
    let one = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut out = Vec::new();
        f(&mut out);
        out
    };
    assert_eq!(kinds(&one(&|o| put::null(o))), [token::K_Null]);
    assert_eq!(kinds(&one(&|o| put::undefined(o))), [token::K_Undefined]);
    assert_eq!(kinds(&one(&|o| put::bool(o, true))), [token::K_True]);
    assert_eq!(kinds(&one(&|o| put::bool(o, false))), [token::K_False]);
    let widths = [
        (0u64, 1usize),
        (23, 1),
        (24, 2),
        (255, 2),
        (256, 3),
        (65_535, 3),
        (65_536, 5),
        (u32::MAX as u64, 5),
        (u32::MAX as u64 + 1, 9),
        (u64::MAX, 9),
    ];
    for (n, len) in widths {
        let out = one(&|o| put::uint(o, n));
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Uint], len), "{n}");
        assert_eq!(read::<u64>(&out).unwrap(), n);
        let out = one(&|o| put::nint(o, n));
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Nint], len), "-1 - {n}");
        assert_eq!(read::<i128>(&out).unwrap(), -1 - i128::from(n));
        let out = one(&|o| put::tag(o, n));
        assert_eq!(out.len(), len, "tag {n}");
        assert_eq!(kinds(&[&out[..], &[0xF6]].concat()), [token::K_Tag, token::K_Null, token::K_End]);
        assert_eq!(read::<Tagged<()>>(&[&out[..], &[0xF6]].concat()).unwrap(), Tagged(n, ()));
    }
    for n in [0i64, 23, -1, -24, -25, i64::MIN, i64::MAX] {
        assert_eq!(read::<i64>(&one(&|o| put::int(o, n))).unwrap(), n);
        assert_eq!(one(&|o| put::int(o, n)), one(&|o| put::integer(o, n.into()).unwrap()));
    }
    assert_eq!(kinds(&one(&|o| put::f64(o, 1.5))), [token::K_F16]);
    assert_eq!(kinds(&one(&|o| put::f64(o, 1.0e10))), [token::K_F32]);
    assert_eq!(kinds(&one(&|o| put::f64(o, 0.1))), [token::K_F64]);
    for n in (0..=19).chain(32..=255) {
        let out = one(&|o| put::simple(o, n).unwrap());
        assert_eq!(kinds(&out), [token::K_Simple]);
        assert_eq!(read::<Value<'_>>(&out).unwrap(), Value::Simple(n));
    }
    assert_eq!(
        put::simple(&mut Vec::new(), 20).unwrap_err().to_string(),
        "20 is no simple value: 20 to 31 are the format's"
    );
    for (n, head) in [(0usize, 1usize), (23, 1), (24, 2), (255, 2), (256, 3), (65_535, 3), (65_536, 5)] {
        let text = "a".repeat(n);
        let out = one(&|o| put::str(o, &text).unwrap());
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Text], head + n), "text {n}");
        assert_eq!(read::<&str>(&out).unwrap(), text);
        let out = one(&|o| put::bytes(o, text.as_bytes()).unwrap());
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Bytes], head + n), "bytes {n}");
        assert_eq!(read::<&[u8]>(&out).unwrap(), text.as_bytes());
        let mut out = one(&|o| put::array(o, n).unwrap());
        assert_eq!(out.len(), head, "array {n}");
        out.extend(std::iter::repeat_n(0u8, n));
        let lexed = kinds(&out);
        assert_eq!((lexed[0], lexed.len(), lexed[n + 1]), (token::K_Array, n + 2, token::K_End), "array {n}");
        let mut out = one(&|o| put::map(o, n).unwrap());
        assert_eq!(out.len(), head, "map {n}");
        out.extend(std::iter::repeat_n(0u8, 2 * n));
        let lexed = kinds(&out);
        assert_eq!((lexed[0], lexed.len(), lexed[2 * n + 1]), (token::K_Map, 2 * n + 2, token::K_End), "map {n}");
    }
    // The integers of 128 bits, as far as the format goes.
    assert_eq!(write(&(u64::MAX as u128)).unwrap(), write(&u64::MAX).unwrap());
    assert_eq!(read::<i128>(&write(&(-1 - u64::MAX as i128)).unwrap()).unwrap(), -1 - u64::MAX as i128);
    for wide in [write(&(u64::MAX as u128 + 1)), write(&u128::MAX), write(&(-2 - u64::MAX as i128))] {
        assert!(wide.unwrap_err().to_string().ends_with("is outside what a CBOR integer holds, -2^64 to 2^64 - 1"));
    }
}

#[test]
fn a_value_of_the_wrong_kind_is_said_by_both_names() {
    assert_eq!(refusal::<u8>(b"\x61a"), "expected an integer, found a string at byte 0");
    assert_eq!(refusal::<&str>(&[0x01]), "expected a string, found an integer at byte 0");
    assert_eq!(refusal::<bool>(&[0xf6]), "expected a boolean, found null at byte 0");
    assert_eq!(refusal::<Vec<u8>>(&[0xa1, 1, 2]), "expected bytes, found a map at byte 0");
    assert_eq!(refusal::<Vec<u8>>(&[0xbf, 0xff]), "expected bytes, found a map at byte 0");
    assert_eq!(refusal::<&[u8]>(&[0x80]), "expected bytes, found an array at byte 0");
    assert_eq!(refusal::<f64>(&[0x82, 0xf5, 0x01]), "expected a number, found an array at byte 0");
    assert_eq!(
        refusal::<BTreeMap<u8, u8>>(&[0xfa, 0, 0, 0, 0]),
        "expected a map, found a float at byte 0"
    );
    assert_eq!(refusal::<Vec<()>>(&[0x81, 0xf4]), "at `[0]`: expected null, found a boolean (byte 1)");
    assert_eq!(refusal::<Tagged<u8>>(&[0x01]), "syntax error at byte 0: expected a tag, found an integer");
    assert_eq!(refusal::<u8>(&[0xf7]), "expected an integer, found undefined at byte 0");
    assert_eq!(refusal::<u8>(&[0xe0]), "expected an integer, found a simple value at byte 0");
}

#[test]
fn a_number_that_does_not_fit_is_refused_with_the_number() {
    assert_eq!(refusal::<u8>(&[0x19, 0x01, 0x00]), "256 does not fit u8 at byte 0");
    assert_eq!(refusal::<u32>(&[0x20]), "-1 does not fit u32 at byte 0");
    assert_eq!(
        refusal::<i64>(&[0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
        "18446744073709551615 does not fit i64 at byte 0"
    );
    assert_eq!(
        refusal::<i64>(&[0x3b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
        "-18446744073709551616 does not fit i64 at byte 0"
    );
    // The same number in a wider form than it needs still fits.
    assert_eq!(read::<u8>(&[0x1b, 0, 0, 0, 0, 0, 0, 0, 7]).unwrap(), 7);
    assert_eq!(read::<i8>(&[0x3b, 0, 0, 0, 0, 0, 0, 0, 1]).unwrap(), -2);
    // An integer where a float is wanted is that float; not the reverse.
    assert_eq!(read::<f64>(&[0x07]).unwrap(), 7.0);
    assert_eq!(read::<f32>(&[0x21]).unwrap(), -2.0);
    assert_eq!(refusal::<u8>(&[0xfa, 0x40, 0, 0, 0]), "expected an integer, found a float at byte 0");
    // A float in each of its widths.
    assert_eq!(read::<f64>(&[0xf9, 0x3e, 0x00]).unwrap(), 1.5);
    assert_eq!(read::<f32>(&[0xfa, 0x3f, 0xc0, 0, 0]).unwrap(), 1.5);
    assert_eq!(read::<f64>(&[0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]).unwrap(), 1.5);
    // A number an `f32` would round is refused, not truncated, and so
    // is an integer past 2^53 into an `f64`; one held exactly reads.
    assert_eq!(read::<f32>(&[0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]).unwrap(), 1.5);
    assert_eq!(refusal::<f32>(&[0xfb, 0x3f, 0xb9, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9a]), "0.1 does not fit an f32 exactly at byte 0");
    assert!(refusal::<f32>(&[0xfb, 0x7f, 0xef, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).contains("does not fit an f32 exactly"));
    assert_eq!(refusal::<f32>(&[0x1a, 0x01, 0, 0, 1]), "16777217 does not fit an f32 exactly at byte 0");
    assert!(read::<f32>(&[0xf9, 0x7e, 0x00]).unwrap().is_nan());
    assert_eq!(read::<f64>(&[0x1b, 0, 0x20, 0, 0, 0, 0, 0, 0]).unwrap(), 9007199254740992.0);
    assert_eq!(refusal::<f64>(&[0x1b, 0, 0x20, 0, 0, 0, 0, 0, 1]), "9007199254740993 does not fit an f64 exactly at byte 0");
    assert_eq!(refusal::<f64>(&[0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]), "18446744073709551615 does not fit an f64 exactly at byte 0");
}

#[test]
fn a_container_of_no_count_is_read_to_its_break() {
    // [_ 1, [2, 3], [_ 4, 5]] and {_ "a": 1, "b": [_ 2, 3]}, the RFC's.
    assert_eq!(
        read::<(u8, Vec<u16>, Vec<u16>)>(&[0x83, 0x01, 0x82, 0x02, 0x03, 0x9f, 0x04, 0x05, 0xff]).unwrap(),
        (1, vec![2, 3], vec![4, 5])
    );
    assert_eq!(read::<Vec<Vec<u16>>>(&[0x9f, 0x9f, 0xff, 0x81, 0x02, 0x9f, 0x03, 0xff, 0xff]).unwrap(), [vec![], vec![2], vec![3]]);
    let map = b"\xbf\x61a\x01\x61b\x9f\x02\x03\xff\xff";
    assert_eq!(
        read::<Value<'_>>(map).unwrap(),
        Value::Map(vec![
            (Value::Text("a".into()), Value::Int(1)),
            (Value::Text("b".into()), Value::Array(vec![Value::Int(2), Value::Int(3)])),
        ])
    );
    assert_eq!(read::<HashMap<&str, Value<'_>>>(map).unwrap().len(), 2);
    assert_eq!(read::<BTreeMap<u8, u8>>(&[0xbf, 0xff]).unwrap(), BTreeMap::new());
    // Written back it says its count.
    assert_eq!(write(&read::<Value<'_>>(map).unwrap()).unwrap(), b"\xa2\x61a\x01\x61b\x82\x02\x03");
    // A key with no value, at the break that stands where the value would.
    assert_eq!(
        refusal::<BTreeMap<u8, u8>>(&[0xbf, 1, 2, 3, 0xff]),
        "syntax error at byte 4: expected an integer, found the end of a container"
    );
    assert_eq!(
        refusal::<Value<'_>>(&[0xbf, 1, 0xff]),
        "syntax error at byte 2: expected a value, found the end of a container"
    );
    // A break where a count is running, where nothing is open, and none at all.
    assert_eq!(refusal::<Vec<u16>>(&[0x82, 1, 0xff]), "at `[1]`: syntax error at byte 2: expected a value, found a close of nothing open");
    assert_eq!(refusal::<Value<'_>>(&[0xff]), "syntax error at byte 0: expected a value, found a close of nothing open");
    assert_eq!(
        refusal::<Vec<u16>>(&[0x9f, 1, 2]),
        "the input ends inside this container at byte 3"
    );
    // A tuple and a variant say their counts.
    assert_eq!(
        refusal::<(u8, u8)>(&[0x9f, 1, 2, 0xff]),
        "expected an array of 2 that says its count, found one that does not at byte 0"
    );
}

#[test]
fn a_string_in_chunks_is_joined_and_cannot_be_borrowed() {
    // (_ "strea", "ming"), the RFC's, and bytes the same way.
    let text = b"\x7f\x65strea\x64ming\xff";
    assert_eq!(read::<String>(text).unwrap(), "streaming");
    assert!(matches!(read::<Cow<'_, str>>(text).unwrap(), Cow::Owned(s) if s == "streaming"));
    assert!(matches!(read::<Cow<'_, str>>(b"\x69streaming").unwrap(), Cow::Borrowed("streaming")));
    assert_eq!(read::<Value<'_>>(text).unwrap(), Value::Text("streaming".into()));
    assert_eq!(
        refusal::<&str>(text),
        "a string in chunks, which is borrowed: make the field a `Cow<str>` or a `String` at byte 0"
    );
    let bytes = [0x5f, 0x42, 1, 2, 0x40, 0x41, 3, 0xff];
    assert_eq!(read::<Cow<'_, [u8]>>(&bytes).unwrap(), &[1u8, 2, 3][..]);
    assert_eq!(
        refusal::<&[u8]>(&bytes),
        "bytes in chunks, which are borrowed: make the field a `Cow<[u8]>` or a `Vec<u8>` at byte 0"
    );
    assert_eq!(read::<String>(&[0x7f, 0xff]).unwrap(), "");
    // A chunk is a string of the same kind that says its length.
    assert_eq!(
        refusal::<String>(&[0x7f, 0x61, b'a', 0x41, b'b', 0xff]),
        "expected a string's chunk, found bytes at byte 3"
    );
    assert_eq!(
        refusal::<Value<'_>>(&[0x5f, 0x5f, 0xff, 0xff]),
        "expected a chunk of bytes, found bytes at byte 1"
    );
    assert_eq!(refusal::<String>(&[0x7f, 0x01, 0xff]), "expected a string's chunk, found an integer at byte 1");
    assert!(Reader::new(&[0x7f, 0x01, 0xff]).skip_value().is_err());
    // Each chunk is UTF-8 by itself: a character is not cut in two.
    assert_eq!(
        refusal::<String>(&[0x7f, 0x61, 0xc3, 0x61, 0xa9, 0xff]),
        "syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8"
    );
    // A key is a string that says its length.
    assert_eq!(read::<BTreeMap<String, u8>>(&[0xa1, 0x7f, 0x61, b'k', 0xff, 1]).unwrap(), BTreeMap::from([("k".into(), 1)]));
}

#[test]
fn a_tag_is_passed_over_or_asked_for() {
    // 1(1363896240), a time, and 32("http://a"), and tags on tags.
    let time = [0xc1, 0x1a, 0x51, 0x4b, 0x67, 0xb0];
    assert_eq!(read::<u32>(&time).unwrap(), 1_363_896_240);
    assert_eq!(read::<Tagged<u32>>(&time).unwrap(), Tagged(1, 1_363_896_240));
    assert_eq!(read::<Value<'_>>(&time).unwrap(), Value::Tag(1, Box::new(Value::Int(1_363_896_240))));
    assert_eq!(write(&Tagged(1, 1_363_896_240u32)).unwrap(), time);
    assert_eq!(read::<&str>(b"\xd8\x20\x68http://a").unwrap(), "http://a");
    assert_eq!(read::<Vec<bool>>(&[0xc5, 0xd9, 0x01, 0x00, 0x82, 0xc6, 0xf5, 0xf4]).unwrap(), [true, false]);
    assert_eq!(read::<Tagged<Tagged<Vec<u16>>>>(&[0xc5, 0xd9, 0x01, 0x00, 0x80]).unwrap(), Tagged(5, Tagged(256, vec![])));
    assert_eq!(read::<BTreeMap<u8, String>>(&[0xc0, 0xbf, 0xc0, 1, 0xc0, 0x60, 0xff]).unwrap(), BTreeMap::from([(1, String::new())]));
    assert_eq!(read::<Tagged<u8>>(&[0xdb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 7]).unwrap(), Tagged(u64::MAX, 7));
    // A tag of nothing, and of a break.
    assert_eq!(
        refusal::<Value<'_>>(&[0xc1]),
        "the input ends 1 item short of this container's count at byte 0"
    );
    assert_eq!(refusal::<Value<'_>>(&[0x9f, 0xc1, 0xff]), "syntax error at byte 2: expected a value, found a close of nothing open");
    // Skipped with what it is of.
    let mut cur = Reader::new(&[0x82, 0xc1, 0x9f, 0xc2, 0x01, 0xff, 0x07]);
    cur.begin_array().unwrap();
    cur.skip_value().unwrap();
    assert_eq!(cur.value::<u8>().unwrap(), 7);
    assert!(cur.is_done().unwrap());
}

#[test]
fn the_traps() {
    // A string that is not UTF-8, at the byte that isn't.
    assert_eq!(refusal::<&str>(&[0x63, b'a', 0xff, b'b']), "syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8");
    assert_eq!(refusal::<Value<'_>>(&[0x81, 0x61, 0x80]), "syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8");
    // Wide forms of short things.
    assert_eq!(read::<&str>(&[0x7b, 0, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']).unwrap(), "hi");
    assert_eq!(read::<Vec<u32>>(&[0x9b, 0, 0, 0, 0, 0, 0, 0, 2, 1, 2]).unwrap(), [1, 2]);
    assert_eq!(read::<BTreeMap<u8, u8>>(&[0xb9, 0, 1, 1, 2]).unwrap(), BTreeMap::from([(1, 2)]));
    // More after the value, and nothing where one is wanted.
    assert_eq!(refusal::<u8>(&[0x01, 0x02]), "syntax error at byte 1: expected the end of the input, found more bytes");
    assert_eq!(refusal::<u8>(&[]), "expected an integer, found end of input at byte 0");
    // The bytes the format keeps for itself start no token.
    for reserved in [0x1c, 0x1f, 0x3c, 0x5c, 0x7e, 0x9c, 0xbe, 0xdc, 0xdf, 0xfc, 0xfe] {
        assert!(refusal::<Value<'_>>(&[reserved]).starts_with("syntax error at byte 0: expected "), "{reserved:#x}");
    }
    // A tuple is an array of its length, no shorter and no longer.
    assert_eq!(read::<(u8, bool)>(&[0x82, 1, 0xf5]).unwrap(), (1, true));
    assert_eq!(refusal::<(u8, bool)>(&[0x81, 1]), "expected an array of 2, found one of 1 at byte 0");
    // Twelve is the most, as in every format that holds a tuple (four before).
    type Twelve = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    let twelve: Twelve = (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    assert_eq!(read::<Twelve>(&write(&twelve).unwrap()).unwrap(), twelve);
    // Eleven is not twelve, and thirteen said with thirteen there is a
    // longer one at the end.
    assert_eq!(refusal::<Twelve>(&[0x8b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), "the input ends 1 item short of this container's count at byte 0");
    let mut longer = write(&twelve).unwrap();
    assert_eq!(longer[0], 0x8c);
    longer[0] = 0x8d;
    longer.push(0);
    assert_eq!(refusal::<Twelve>(&longer), "expected an array of 12, found one of 13 at byte 0");
    // A key a map has twice is refused, at the later; `Value` keeps both.
    let twice = [0xa2, 1, 2, 1, 3];
    assert_eq!(refusal::<BTreeMap<u8, u8>>(&twice), "key ``0x01`` given twice at byte 3");
    assert_eq!(refusal::<HashMap<u8, u8>>(&twice), "key ``0x01`` given twice at byte 3");
    assert_eq!(
        read::<Value<'_>>(&twice).unwrap(),
        Value::Map(vec![(Value::Int(1), Value::Int(2)), (Value::Int(1), Value::Int(3))])
    );
    // Null and undefined are `None`, and `Some(None)` is not told from it.
    assert_eq!(read::<Option<u8>>(&[0xf6]).unwrap(), None);
    assert_eq!(read::<Option<u8>>(&[0xf7]).unwrap(), None);
    assert_eq!(read::<Option<Option<u8>>>(&[0xf6]).unwrap(), None);
    assert_eq!(read::<Value<'_>>(&[0xf7]).unwrap(), Value::Undefined);
    // A count the input can't hold makes no room for itself, in any width.
    assert_eq!(
        refusal::<Vec<u64>>(&[0x9a, 0xff, 0xff, 0xff, 0xff, 1]),
        "the input ends 4294967294 items short of this container's count at byte 0"
    );
    assert!(refusal::<Vec<u64>>(&[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]).contains("items short"));
    assert!(refusal::<BTreeMap<u8, u8>>(&[0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).contains("items short"));
    assert!(refusal::<&str>(&[0x7b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, b'a']).contains("bytes short"));
    // Nested past the lexer's limit, counted or not.
    assert_eq!(refusal::<Value<'_>>(&[0x81u8; 600]), "nesting past the limit of 512 at byte 512");
    assert_eq!(refusal::<Value<'_>>(&[0x9fu8; 600]), "nesting past the limit of 512 at byte 512");
    assert_eq!(refusal::<Value<'_>>(&[0xc1u8; 600]), "nesting past the limit of 512 at byte 512");
}

/// A read by hand: the driver's calls in the grammar's order.
#[test]
fn a_reader_is_driven_by_hand() {
    #[derive(Debug, PartialEq)]
    struct Point {
        x: i32,
        y: i32,
        tags: Vec<String>,
    }
    impl<'i> Read<'i, Cbor> for Point {
        fn read(cur: &mut Reader<'i>) -> parso_cbor::Result<Self> {
            let mut pairs = cur.begin_map()?;
            let (mut x, mut y, mut tags) = (None, None, Vec::new());
            while cur.more(&mut pairs)? {
                match cur.value::<&str>()? {
                    "x" => x = Some(cur.value()?),
                    "y" => y = Some(cur.value()?),
                    "tags" => tags = cur.value()?,
                    _ => cur.skip_value()?,
                }
            }
            match (x, y) {
                (Some(x), Some(y)) => Ok(Point { x, y, tags }),
                _ => Err(parso_cbor::Error::missing(cur.pos(), if x.is_none() { "x" } else { "y" })),
            }
        }
    }
    #[derive(Serialize)]
    struct Written {
        x: i32,
        extra: Vec<Option<(u8, String)>>,
        y: i32,
        tags: Vec<&'static str>,
    }
    let written = Written { x: 3, extra: vec![None, Some((1, "skipped".into()))], y: -4, tags: vec!["a", "b"] };
    let bytes = theirs_written(&written);
    let point = Point { x: 3, y: -4, tags: vec!["a".into(), "b".into()] };
    assert_eq!(read::<Point>(&bytes).unwrap(), point);
    // The same map with no count.
    let open = [&[0xbf][..], &bytes[1..], &[0xff]].concat();
    assert_eq!(read::<Point>(&open).unwrap(), point);
    assert_eq!(read::<Point>(&[0xa1, 0x61, b'x', 1]).unwrap_err().to_string(), "missing field `y` at byte 4");
}

#[test]
fn nested_indefinite_chunks_are_refused() {
    // A tag, then `7f`: an indefinite text whose chunks are `63 00 20 20`
    // and `7f ff`, an indefinite one, then `66 …` and the break. The proptest
    // above found it: `ciborium` reads it, RFC 8949 §3.2.3 says each chunk
    // is a definite string.
    let bytes = [0xdbu8, 0, 0, 0, 0, 0, 0, 0, 0x18, 0x7f, 0x63, 0x00, 0x20, 0x20, 0x7f, 0xff, 0x66, 0x00, 0xf0, 0x90, 0x80, 0x80, 0x61, 0xff];
    let e = read::<Value<'_>>(&bytes).unwrap_err();
    assert!(matches!(e.kind(), parso_core::error::ErrorKind::Type { expected, found } if expected == "a string's chunk" && found == "a string"), "{e:?}");
    assert!(theirs_read::<Theirs>(&bytes).is_some());
}

/// Values as `Buffered` with `ends` reads them, a piece of `most` bytes
/// a read, and how many reads of a value were made.
fn streamed(bytes: &[u8], most: usize) -> (Result<Vec<String>, parso_cbor::Error>, usize) {
    let mut stream = parso_cbor::Buffered::new(Pieces { bytes, most }).with_ends(parso_cbor::ends());
    let (mut got, mut reads) = (Vec::new(), 0);
    loop {
        match stream.next(|b| {
            reads += 1;
            parso_cbor::read_prefix::<Value>(b).map(|p| p.map(|v| format!("{v:?}")))
        }) {
            Ok(Some(v)) => got.push(v),
            Ok(None) => return (Ok(got), reads),
            Err(e) => return (Err(e), reads),
        }
    }
}

/// An array of no count, a megabyte of small items, coming 1460 bytes a
/// read, is read once, where it was read again at each read.
#[test]
fn a_value_that_comes_in_pieces_is_read_once() {
    for items in [1usize << 18, 1 << 20] {
        let mut bytes = vec![0x9f];
        bytes.extend(std::iter::repeat_n(0x01, items));
        bytes.push(0xff);
        // Nested arrays that count, the innermost owing little.
        bytes.push(0x9a);
        bytes.extend((items as u32 / 4).to_be_bytes());
        for _ in 0..items / 4 {
            bytes.extend([0x82, 0x01, 0x02]);
        }
        let (got, reads) = streamed(&bytes, 1460);
        assert_eq!(got.unwrap().len(), 2);
        assert_eq!(reads, 2, "{items} items");
    }
}

/// Values one after another, cut at every place: read the same as they
/// are whole, an error at the same byte.
#[test]
fn values_read_alike_however_they_are_cut() {
    let values = [
        Value::Array(vec![Value::Int(1), Value::Text("ab".into()), Value::Array(vec![])]),
        Value::Tag(1, Box::new(Value::Int(2))),
        Value::Map(vec![(Value::Text("k".into()), Value::Bytes(vec![1, 2, 3].into()))]),
        Value::Int(-7),
    ];
    let mut bytes: Vec<u8> = values.iter().flat_map(|v| write(v).unwrap()).collect();
    bytes.extend([0x9f, 0x01, 0x82, 0x01]);
    for most in 1..12 {
        let (got, _) = streamed(&bytes, most);
        let e = got.unwrap_err();
        assert!(matches!(e.kind(), parso_cbor::ErrorKind::Eof { .. }), "{most}: {e}");
        let (got, _) = streamed(&bytes[..bytes.len() - 4], most);
        assert_eq!(got.unwrap(), values.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>(), "{most}");
    }
    // A byte no header starts with, inside an array of no count.
    let bad = [0x9f, 0x01, 0xfc, 0xff];
    let whole = parso_cbor::read_prefix::<Value>(&bad).unwrap_err().to_string();
    for most in 1..5 {
        assert_eq!(streamed(&bad, most).0.unwrap_err().to_string(), whole, "{most}");
    }
}

/// RFC 8949 §3.3 forbids two-byte simple values `0xF8 0x00..=0x1F`, while
/// `ciborium` 0.2 accepts them (e.g. `[0xF8, 0x14]` as `Bool(false)`).
#[test]
fn overlong_two_byte_simple_values_are_refused() {
    for b in 0x00u8..0x20 {
        for input in [&[0xF8, b][..], &[0x81, 0xF8, b][..]] {
            let err = read::<Value<'_>>(input).unwrap_err();
            assert!(is_overlong_simple(input, &err), "{input:02x?}: {err:?}");
        }
    }
    for b in 0x20u8..=0xFF {
        assert_eq!(read::<Value<'_>>(&[0xF8, b]).unwrap(), Value::Simple(b), "0x{b:02x}");
    }
}
