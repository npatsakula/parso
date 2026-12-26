//! The readers and writers against `rmp-serde` and `rmpv`: the same
//! bytes out, the same values in, the same refusals.

use parso_msgpack::grammar::msgpack::token;
use parso_msgpack::grammar::put;
use parso_msgpack::{read, write, Integer, Msgpack, Read, Reader, Value, Write};
use proptest::prelude::*;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// One value four ways: both writers give the same bytes, and each
/// reader gives the value back from them.
fn both_ways<T>(value: &T) -> Result<(), TestCaseError>
where
    T: Write<Msgpack> + for<'i> Read<'i, Msgpack> + Serialize + DeserializeOwned + PartialEq + Debug,
{
    let ours = write(value).expect("writes");
    let theirs = rmp_serde::to_vec(value).expect("writes");
    prop_assert_eq!(&ours, &theirs);
    prop_assert_eq!(&read::<T>(&theirs).expect("reads"), value);
    prop_assert_eq!(&rmp_serde::from_slice::<T>(&ours).expect("reads"), value);
    Ok(())
}

fn finite() -> impl Strategy<Value = f64> {
    any::<f64>().prop_filter("NaN is not itself", |f| !f.is_nan())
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
        map in proptest::collection::btree_map(".{0,12}", proptest::collection::vec(any::<u16>(), 0..20), 0..20),
        hashed in proptest::collection::hash_map(any::<u32>(), ".{0,8}", 0..20),
        pair in (any::<u8>(), ".{0,40}", finite()),
        nested in proptest::collection::vec(proptest::collection::vec((any::<i64>(), any::<bool>()), 0..5), 0..20),
    ) {
        both_ways(&list)?;
        both_ways(&map)?;
        both_ways(&pair)?;
        both_ways(&nested)?;
        both_ways(&Box::new(list.clone()))?;
        // A hash map's order is its own, so the bytes are not compared.
        let bytes = write(&hashed).expect("writes");
        prop_assert_eq!(&read::<HashMap<u32, String>>(&bytes).expect("reads"), &hashed);
        prop_assert_eq!(&rmp_serde::from_slice::<HashMap<u32, String>>(&bytes).expect("reads"), &hashed);
        prop_assert_eq!(&read::<HashMap<u32, String>>(&rmp_serde::to_vec(&hashed).unwrap()).expect("reads"), &hashed);
    }
}

fn document() -> impl Strategy<Value = rmpv::Value> {
    use rmpv::Value as V;
    let bytes = || proptest::collection::vec(any::<u8>(), 0..40);
    let leaf = prop_oneof![
        Just(V::Nil),
        any::<bool>().prop_map(V::from),
        any::<i64>().prop_map(V::from),
        any::<u64>().prop_map(V::from),
        (-40i64..140).prop_map(V::from),
        any::<f32>().prop_map(V::F32),
        any::<f64>().prop_map(V::F64),
        ".{0,40}".prop_map(V::from),
        bytes().prop_map(V::Binary),
        (any::<i8>(), bytes()).prop_map(|(ty, data)| V::Ext(ty, data)),
        (any::<i8>(), prop_oneof![Just(1usize), Just(2), Just(4), Just(8), Just(16)])
            .prop_map(|(ty, n)| V::Ext(ty, vec![7; n])),
    ];
    leaf.prop_recursive(5, 96, 20, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..20).prop_map(V::Array),
            proptest::collection::vec((inner.clone(), inner), 0..20).prop_map(V::Map),
        ]
    })
}

/// A [`Value`] as `rmpv`'s.
fn as_rmpv(value: &Value<'_>) -> rmpv::Value {
    use rmpv::Value as V;
    match value {
        Value::Nil => V::Nil,
        Value::Bool(b) => V::from(*b),
        Value::Int(n) => n.as_i64().map_or_else(|| V::from(n.as_u64().unwrap()), V::from),
        Value::F32(f) => V::F32(*f),
        Value::F64(f) => V::F64(*f),
        Value::Str(s) => V::from(*s),
        Value::Bin(b) => V::Binary(b.to_vec()),
        Value::Ext(ty, data) => V::Ext(*ty, data.to_vec()),
        Value::Array(items) => V::Array(items.iter().map(as_rmpv).collect()),
        Value::Map(pairs) => V::Map(pairs.iter().map(|(k, v)| (as_rmpv(k), as_rmpv(v))).collect()),
    }
}

/// What `rmpv` reads, if it reads all of it and the format has every
/// byte of it: `rmpv` takes the reserved `0xc1` for nil and a string
/// that is not UTF-8 for a string.
fn oracle(mut input: &[u8]) -> Option<rmpv::Value> {
    let value = rmpv::decode::read_value(&mut input).ok()?;
    input.is_empty().then_some(value)
}

fn strict(value: &rmpv::Value) -> bool {
    match value {
        rmpv::Value::String(s) => s.is_str(),
        rmpv::Value::Array(items) => items.iter().all(strict),
        rmpv::Value::Map(pairs) => pairs.iter().all(|(k, v)| strict(k) && strict(v)),
        _ => true,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_document_reads_and_writes_as_rmpv_does(doc in document()) {
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &doc).expect("writes");
        let value: Value<'_> = read(&bytes).expect("reads");
        // Printed, a NaN being the same reading and not equal to itself.
        prop_assert_eq!(format!("{:?}", as_rmpv(&value)), format!("{doc:?}"));
        prop_assert_eq!(write(&value).expect("writes"), bytes.clone());
        // Skipped is read: to the end, and nothing after.
        let mut cur = Reader::new(&bytes);
        cur.skip_value().expect("skips");
        prop_assert!(cur.is_done().unwrap());
    }

    #[test]
    fn damage_is_refused_where_rmpv_refuses_it(
        doc in document(),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &doc).expect("writes");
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
        match oracle(&bytes) {
            // The two things `rmpv` lets through and the format doesn't.
            Some(theirs) if !strict(&theirs) => prop_assert!(ours.is_err()),
            Some(_) if bytes.contains(&0xc1) && ours.is_err() => {}
            Some(theirs) => {
                prop_assert_eq!(format!("{:?}", ours.as_ref().map(as_rmpv)), format!("{:?}", Ok::<_, ()>(theirs)));
                prop_assert!(skipped);
            }
            None => {
                prop_assert!(ours.is_err(), "{ours:?}");
                prop_assert!(!skipped);
            }
        }
    }
}

/// Every tag the writer puts out is the token it is named for, by the
/// lexer the readers use.
#[test]
fn what_is_put_lexes_as_its_token() {
    let kinds = |bytes: &[u8]| token::lex(bytes).expect("lexes").kinds;
    let one = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut out = Vec::new();
        f(&mut out);
        out
    };
    assert_eq!(kinds(&one(&|o| put::null(o))), [token::K_Nil]);
    assert_eq!(kinds(&one(&|o| put::bool(o, true))), [token::K_True]);
    assert_eq!(kinds(&one(&|o| put::bool(o, false))), [token::K_False]);
    for (n, kind, len) in [
        (0u64, token::K_PosFix, 1),
        (127, token::K_PosFix, 1),
        (128, token::K_U8, 2),
        (255, token::K_U8, 2),
        (256, token::K_U16, 3),
        (65_535, token::K_U16, 3),
        (65_536, token::K_U32, 5),
        (u32::MAX as u64, token::K_U32, 5),
        (u32::MAX as u64 + 1, token::K_U64, 9),
        (u64::MAX, token::K_U64, 9),
    ] {
        let out = one(&|o| put::uint(o, n));
        assert_eq!((kinds(&out), out.len()), (vec![kind], len), "{n}");
        assert_eq!(read::<u64>(&out).unwrap(), n);
    }
    for (n, kind, len) in [
        (-1i64, token::K_NegFix, 1),
        (-32, token::K_NegFix, 1),
        (-33, token::K_I8, 2),
        (-128, token::K_I8, 2),
        (-129, token::K_I16, 3),
        (-32_768, token::K_I16, 3),
        (-32_769, token::K_I32, 5),
        (i32::MIN as i64, token::K_I32, 5),
        (i32::MIN as i64 - 1, token::K_I64, 9),
        (i64::MIN, token::K_I64, 9),
        (5, token::K_PosFix, 1),
    ] {
        let out = one(&|o| put::int(o, n));
        assert_eq!((kinds(&out), out.len()), (vec![kind], len), "{n}");
        assert_eq!(read::<i64>(&out).unwrap(), n);
    }
    assert_eq!(kinds(&one(&|o| put::f32(o, 1.5))), [token::K_F32]);
    assert_eq!(kinds(&one(&|o| put::f64(o, 1.5))), [token::K_F64]);
    for (n, head) in [(0usize, 1usize), (31, 1), (32, 2), (255, 2), (256, 3), (65_535, 3), (65_536, 5)] {
        let text = "a".repeat(n);
        let out = one(&|o| put::str(o, &text).unwrap());
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Str], head + n), "str {n}");
        assert_eq!(read::<&str>(&out).unwrap(), text);
    }
    for (n, head) in [(0usize, 2usize), (255, 2), (256, 3), (65_535, 3), (65_536, 5)] {
        let data = vec![9u8; n];
        let out = one(&|o| put::bytes(o, &data).unwrap());
        assert_eq!((kinds(&out), out.len()), (vec![token::K_Bin], head + n), "bin {n}");
        assert_eq!(read::<&[u8]>(&out).unwrap(), data);
    }
    for (n, kind, head) in [
        (1usize, token::K_FixExt, 2usize),
        (2, token::K_FixExt, 2),
        (4, token::K_FixExt, 2),
        (8, token::K_FixExt, 2),
        (16, token::K_FixExt, 2),
        (0, token::K_Ext, 3),
        (3, token::K_Ext, 3),
        (255, token::K_Ext, 3),
        (256, token::K_Ext, 4),
        (65_536, token::K_Ext, 6),
    ] {
        let data = vec![9u8; n];
        let out = one(&|o| put::ext(o, -3, &data).unwrap());
        assert_eq!((kinds(&out), out.len()), (vec![kind], head + n), "ext {n}");
        assert_eq!(read::<Value<'_>>(&out).unwrap(), Value::Ext(-3, &data));
    }
    for (n, head) in [(0usize, 1usize), (15, 1), (16, 3), (65_535, 3), (65_536, 5)] {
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
}

fn refusal<'i, T: Read<'i, Msgpack> + Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

#[test]
fn a_value_of_the_wrong_kind_is_said_by_both_names() {
    assert_eq!(refusal::<u8>(b"\xa1a"), "expected an integer, found a string at byte 0");
    assert_eq!(refusal::<&str>(&[0x01]), "expected a string, found an integer at byte 0");
    assert_eq!(refusal::<bool>(&[0xc0]), "expected a boolean, found nil at byte 0");
    assert_eq!(refusal::<Vec<u8>>(&[0x81, 1, 2]), "expected bytes, found a map at byte 0");
    assert_eq!(refusal::<&[u8]>(&[0x90]), "expected bytes, found an array at byte 0");
    assert_eq!(refusal::<f64>(&[0x92, 0xc3, 0x01]), "expected a number, found an array at byte 0");
    assert_eq!(
        refusal::<BTreeMap<u8, u8>>(&[0xca, 0, 0, 0, 0]),
        "expected a map, found a float at byte 0"
    );
    assert_eq!(refusal::<Vec<()>>(&[0x91, 0xc2]), "at `[0]`: expected nil, found a boolean (byte 1)");
}

#[test]
fn a_number_that_does_not_fit_is_refused_with_the_number() {
    assert_eq!(refusal::<u8>(&[0xcd, 0x01, 0x00]), "256 does not fit u8 at byte 0");
    assert_eq!(refusal::<u32>(&[0xff]), "-1 does not fit u32 at byte 0");
    assert_eq!(
        refusal::<i64>(&[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
        "18446744073709551615 does not fit i64 at byte 0"
    );
    // The same number in a wider form than it needs still fits.
    assert_eq!(read::<u8>(&[0xcf, 0, 0, 0, 0, 0, 0, 0, 7]).unwrap(), 7);
    assert_eq!(read::<i8>(&[0xd3, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe]).unwrap(), -2);
    // An integer where a float is wanted is that float; not the reverse.
    assert_eq!(read::<f64>(&[0x07]).unwrap(), 7.0);
    assert_eq!(read::<f32>(&[0xd0, 0xfe]).unwrap(), -2.0);
    assert_eq!(refusal::<u8>(&[0xca, 0x40, 0, 0, 0]), "expected an integer, found a float at byte 0");
}

#[test]
fn the_traps() {
    // A string that is not UTF-8, at the byte that isn't.
    assert_eq!(refusal::<&str>(&[0xa3, b'a', 0xff, b'b']), "syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8");
    assert_eq!(refusal::<Value<'_>>(&[0x91, 0xa1, 0x80]), "syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8");
    // Wide forms of short things.
    assert_eq!(read::<&str>(&[0xdb, 0, 0, 0, 2, b'h', b'i']).unwrap(), "hi");
    assert_eq!(read::<Vec<u16>>(&[0xdd, 0, 0, 0, 2, 1, 2]).unwrap(), [1, 2]);
    assert_eq!(read::<BTreeMap<u8, u8>>(&[0xde, 0, 1, 1, 2]).unwrap(), BTreeMap::from([(1, 2)]));
    // More after the value, and nothing where one is wanted.
    assert_eq!(refusal::<u8>(&[0x01, 0x02]), "syntax error at byte 1: expected the end of the input, found more bytes");
    assert_eq!(refusal::<u8>(&[]), "expected an integer, found end of input at byte 0");
    // The reserved byte.
    assert!(refusal::<Value<'_>>(&[0xc1]).starts_with("syntax error at byte 0: expected "));
    // A tuple is an array of its length, no shorter and no longer.
    assert_eq!(read::<(u8, bool)>(&[0x92, 1, 0xc3]).unwrap(), (1, true));
    assert_eq!(refusal::<(u8, bool)>(&[0x91, 1]), "expected an array of 2, found one of 1 at byte 0");
    assert_eq!(
        refusal::<(u8, bool)>(&[0x93, 1, 0xc3, 0xc0]),
        "expected an array of 2, found one of 3 at byte 0"
    );
    // Twelve is the most, as in every format that holds a tuple (four before).
    type Twelve = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    let twelve: Twelve = (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    assert_eq!(read::<Twelve>(&write(&twelve).unwrap()).unwrap(), twelve);
    // Eleven is not twelve, nor thirteen.
    assert_eq!(refusal::<Twelve>(&write(&(0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10)).unwrap()), "expected an array of 12, found one of 11 at byte 0");
    let mut longer = write(&twelve).unwrap();
    assert_eq!(longer[0], 0x9c);
    longer[0] = 0x9d;
    longer.push(0);
    assert_eq!(refusal::<Twelve>(&longer), "expected an array of 12, found one of 13 at byte 0");
    // A key a map has twice is refused, at the later, as CBOR's is —
    // before, the later pair took the earlier's place; `Value` keeps both.
    let twice = [0x82, 1, 2, 1, 3];
    assert_eq!(refusal::<BTreeMap<u8, u8>>(&twice), "key ``0x01`` given twice at byte 3");
    assert_eq!(refusal::<HashMap<u8, u8>>(&twice), "key ``0x01`` given twice at byte 3");
    assert_eq!(
        read::<Value<'_>>(&twice).unwrap(),
        Value::Map(vec![(Value::Int(1u8.into()), Value::Int(2u8.into())), (Value::Int(1u8.into()), Value::Int(3u8.into()))])
    );
    // A text key too, shown as the bytes it stood on.
    let named = write(&BTreeMap::from([("a", 1u8), ("b", 2u8)])).unwrap();
    let mut twice = named[..4].to_vec();
    twice.extend_from_slice(&named[1..4]);
    assert_eq!(refusal::<BTreeMap<String, u8>>(&twice), "key ``0xa1 0x61`` given twice at byte 4");
    // Nil is `None`, and `Some(None)` is not told from it.
    assert_eq!(read::<Option<u8>>(&[0xc0]).unwrap(), None);
    assert_eq!(read::<Option<Option<u8>>>(&[0xc0]).unwrap(), None);
    // An integer is one variant of `Value`, whatever its form, and a
    // write holds it to the format's range.
    let top = write(&u64::MAX).unwrap();
    assert_eq!(read::<Value<'_>>(&top).unwrap(), Value::Int(u64::MAX.into()));
    assert_eq!(read::<Value<'_>>(&write(&(i64::MAX as u64)).unwrap()).unwrap(), Value::Int(i64::MAX.into()));
    assert_eq!(write(&Value::Int(5u8.into())).unwrap(), write(&5u8).unwrap());
    assert_eq!(write(&Value::Int(i64::MIN.into())).unwrap(), write(&i64::MIN).unwrap());
    assert!(Integer::try_from(i128::from(u64::MAX) + 1).is_err() && Integer::try_from(i128::from(i64::MIN) - 1).is_err());
    assert_eq!(Integer::try_from(-1i128).unwrap(), Integer::from(-1i8));
    assert_eq!(Integer::from(7i64), Integer::from(7u8));
    // A count the input can't hold makes no room for itself.
    assert_eq!(
        refusal::<Vec<u64>>(&[0xdd, 0xff, 0xff, 0xff, 0xff, 1]),
        "the input ends 4294967294 items short of this container's count at byte 0"
    );
    // Nested past the lexer's limit.
    let deep = vec![0x91u8; 600];
    assert_eq!(refusal::<Value<'_>>(&deep), "nesting past the limit of 512 at byte 512");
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
    impl<'i> Read<'i, Msgpack> for Point {
        fn read(cur: &mut Reader<'i>) -> parso_msgpack::Result<Self> {
            let pairs = cur.begin_map()?;
            let (mut x, mut y, mut tags) = (None, None, Vec::new());
            for _ in 0..pairs {
                match cur.value::<&str>()? {
                    "x" => x = Some(cur.value()?),
                    "y" => y = Some(cur.value()?),
                    "tags" => tags = cur.value()?,
                    _ => cur.skip_value()?,
                }
            }
            match (x, y) {
                (Some(x), Some(y)) => Ok(Point { x, y, tags }),
                _ => Err(parso_msgpack::Error::missing(cur.pos(), if x.is_none() { "x" } else { "y" })),
            }
        }
    }
    let bytes = rmp_serde::to_vec_named(&serde_point()).unwrap();
    assert_eq!(read::<Point>(&bytes).unwrap(), Point { x: 3, y: -4, tags: vec!["a".into(), "b".into()] });
}

fn serde_point() -> impl Serialize {
    #[derive(Serialize)]
    struct Point {
        x: i32,
        extra: Vec<Option<(u8, String)>>,
        y: i32,
        tags: Vec<&'static str>,
    }
    Point { x: 3, extra: vec![None, Some((1, "skipped".into()))], y: -4, tags: vec!["a", "b"] }
}

/// A float is read where it holds the number exactly, as CBOR reads it:
/// an `f32` of an `f64` it would round, and an `f64` of an integer past
/// 2^53, are refused, not read as a neighbour.
#[test]
fn a_float_is_read_where_it_is_the_number_exactly() {
    let wide = write(&0.1f64).unwrap();
    assert!(read::<f32>(&wide).is_err());
    assert_eq!(read::<f32>(&write(&0.5f64).unwrap()).unwrap(), 0.5);
    assert_eq!(read::<f32>(&write(&0.1f32).unwrap()).unwrap(), 0.1);
    assert!(read::<f32>(&write(&1e300f64).unwrap()).is_err());
    assert!(read::<f64>(&write(&(u64::MAX)).unwrap()).is_err());
    assert!(read::<f64>(&write(&((1i64 << 53) + 1)).unwrap()).is_err());
    assert_eq!(read::<f64>(&write(&(1u64 << 53)).unwrap()).unwrap(), 9007199254740992.0);
    assert_eq!(read::<f64>(&write(&i64::MIN).unwrap()).unwrap(), -9223372036854775808.0);
    assert_eq!(read::<f32>(&write(&16777216u32).unwrap()).unwrap(), 16777216.0);
    assert!(read::<f32>(&write(&16777217u32).unwrap()).is_err());
}

/// A source that gives at most `most` bytes a read, as a link does.
struct Pieces<'a> {
    bytes: &'a [u8],
    most: usize,
}

impl std::io::Read for Pieces<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.bytes.len().min(self.most).min(out.len());
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

/// An array of a quarter million pairs coming 1460 bytes a read, then a
/// value cut at every place: each value read once, all read as whole.
#[test]
fn a_value_that_comes_in_pieces_is_read_once() {
    let pairs = vec![(1u8, 2u8); 1 << 18];
    let mut bytes = write(&pairs).unwrap();
    bytes.extend(write(&("x", vec![true; 3])).unwrap());
    for most in [1, 2, 3, 7, 1460] {
        let mut stream = parso_msgpack::Buffered::new(Pieces { bytes: &bytes, most }).with_ends(parso_msgpack::ends());
        let mut reads = 0;
        let first = stream.next(|b| { reads += 1; parso_msgpack::read_prefix::<Vec<(u8, u8)>>(b) }).unwrap();
        assert_eq!(first.as_ref(), Some(&pairs));
        let second = stream.next(|b| { reads += 1; parso_msgpack::read_prefix::<(String, Vec<bool>)>(b) }).unwrap();
        assert_eq!(second, Some(("x".to_string(), vec![true; 3])));
        assert_eq!(reads, 2, "{most}");
    }
}
