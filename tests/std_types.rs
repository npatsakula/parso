//! The standard library's types, read and written in each format whose
//! values are maps and arrays, as another type it has: `Rc` as what it
//! holds, sets and arrays as arrays, `char` and addresses as text.

#![cfg(all(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson"))]

use parso::{bson, cbor, json, msgpack, toml};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::marker::PhantomData;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::{NonZeroI32, NonZeroU16};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack,
    msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
struct Every {
    shared: Rc<String>,
    arc: Arc<Vec<i32>>,
    queue: VecDeque<i32>,
    sorted: BTreeSet<String>,
    hashed: HashSet<i32>,
    three: [i32; 3],
    letter: char,
    count: NonZeroU16,
    signed: NonZeroI32,
    took: Duration,
    ip: IpAddr,
    v4: Ipv4Addr,
    v6: Ipv6Addr,
    peer: SocketAddr,
    path: PathBuf,
    wrapped: std::num::Wrapping<u8>,
    saturated: std::num::Saturating<i16>,
    reversed: std::cmp::Reverse<String>,
    cell: std::cell::Cell<u32>,
    span: std::ops::Range<u32>,
    closed: std::ops::RangeInclusive<i64>,
    five: (u8, i16, u32, bool, String),
}

/// `PhantomData` is absent and not required, in every format: never
/// written, never asked of the input — in TOML too, where a struct of
/// nothing else is an empty document.
#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack, msgpack::WriteMsgpack, cbor::ReadCbor,
    cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
struct Marked {
    marker: PhantomData<u8>,
}

fn every() -> Every {
    Every {
        shared: Rc::new("rc".to_string()),
        arc: Arc::new(vec![1, 2]),
        queue: VecDeque::from([3, 4]),
        sorted: ["b".to_string(), "a".to_string()].into(),
        hashed: [5, 6, 7].into(),
        three: [8, 9, 10],
        letter: 'é',
        count: NonZeroU16::new(11).unwrap(),
        signed: NonZeroI32::new(-12).unwrap(),
        took: Duration::new(13, 14),
        ip: "::1".parse().unwrap(),
        v4: Ipv4Addr::new(10, 0, 0, 1),
        v6: Ipv6Addr::LOCALHOST,
        peer: "127.0.0.1:8080".parse().unwrap(),
        path: PathBuf::from("/etc/hosts"),
        wrapped: std::num::Wrapping(250),
        saturated: std::num::Saturating(-7),
        reversed: std::cmp::Reverse("r".into()),
        cell: std::cell::Cell::new(15),
        span: 2..5,
        closed: -1..=1,
        five: (1, -2, 3, true, "five".to_string()),
    }
}

#[test]
fn std_types_round_trip_in_every_format() {
    let v = every();
    let text = json::write(&v).unwrap();
    assert!(text.contains(r#""letter":"é""#) && text.contains(r#""took":[13,14]"#) && text.contains(r#""peer":"127.0.0.1:8080""#), "{text}");
    assert!(text.contains(r#""wrapped":250,"#) && text.contains(r#""cell":15,"span":[2,5],"closed":[-1,1]"#), "{text}");
    assert!(text.contains(r#""five":[1,-2,3,true,"five"]"#), "{text}");
    assert_eq!(json::read::<Every>(&text).unwrap(), v);
    assert_eq!(toml::read::<Every>(&toml::write(&v).unwrap()).unwrap(), v);
    assert_eq!(msgpack::read::<Every>(&msgpack::write(&v).unwrap()).unwrap(), v);
    assert_eq!(cbor::read::<Every>(&cbor::write(&v).unwrap()).unwrap(), v);
    assert_eq!(bson::read::<Every>(&bson::write(&v).unwrap()).unwrap(), v);

    let m = Marked { marker: PhantomData };
    assert_eq!(json::write(&m).unwrap(), r#"{}"#);
    assert_eq!(json::read::<Marked>(&json::write(&m).unwrap()).unwrap(), m);
    assert_eq!(toml::write(&m).unwrap(), "");
    assert_eq!(toml::read::<Marked>("").unwrap(), m);
    assert_eq!(msgpack::read::<Marked>(&msgpack::write(&m).unwrap()).unwrap(), m);
    assert_eq!(cbor::read::<Marked>(&cbor::write(&m).unwrap()).unwrap(), m);
    assert_eq!(bson::read::<Marked>(&bson::write(&m).unwrap()).unwrap(), m);
    // The key is neither written nor required: an empty map reads.
    assert_eq!(json::read::<Marked>("{}").unwrap(), m);
    assert_eq!(msgpack::read::<Marked>(&[0x80]).unwrap(), m);
    assert_eq!(cbor::read::<Marked>(&[0xa0]).unwrap(), m);
    assert_eq!(bson::read::<Marked>(&[5, 0, 0, 0, 0]).unwrap(), m);
    // What the parent wrote reads still, the key unknown now.
    assert_eq!(json::read::<Marked>(r#"{"marker":null}"#).unwrap(), m);
    assert_eq!(msgpack::read::<Marked>(&[0x81, 0xa6, b'm', b'a', b'r', b'k', b'e', b'r', 0xc0]).unwrap(), m);
}

/// A value the other type reads that is none of these is refused where
/// it stands, in the field.
#[test]
fn a_value_that_is_not_one_is_refused_at_its_span() {
    let refused = |text: &str| json::read::<Every>(&json::write(&every()).unwrap().replacen(text.split('|').next().unwrap(), text.split('|').nth(1).unwrap(), 1)).unwrap_err();
    let e = refused(r#""three":[8,9,10]|"three":[8,9]"#);
    assert!(e.to_string().contains("expected 3 items, found 2"), "{e}");
    assert_eq!(e.span().map(|s| s.len()), Some(5));
    let e = refused(r#""letter":"é"|"letter":"éé""#);
    assert!(e.to_string().contains("expected one character"), "{e}");
    let e = refused(r#""count":11|"count":0"#);
    assert!(e.to_string().contains("other than 0"), "{e}");
    let e = refused(r#""v4":"10.0.0.1"|"v4":"10.0.0""#);
    assert!(e.to_string().contains("an IPv4 address"), "{e}");
    let e = refused(r#""took":[13,14]|"took":[13,1000000000]"#);
    assert!(e.to_string().contains("nanoseconds"), "{e}");
}

/// A map's key in JSON, TOML and BSON is text: an integer, a `bool` or a
/// `char` key is its text, parsed back — before, JSON read only `String`
/// keys and TOML and BSON only what `From<&str>` makes.
#[test]
fn a_map_of_integer_keys_is_read_where_keys_are_text() {
    use std::collections::{BTreeMap, HashMap};
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    struct Keyed {
        ports: BTreeMap<u16, String>,
        flags: HashMap<bool, i32>,
        letters: BTreeMap<char, i32>,
    }
    let v = Keyed {
        ports: [(80, "http".to_string()), (443, "https".to_string())].into(),
        flags: [(true, 1)].into(),
        letters: [('a', 1)].into(),
    };
    let text = json::write(&v).unwrap();
    assert_eq!(text, r#"{"ports":{"80":"http","443":"https"},"flags":{"true":1},"letters":{"a":1}}"#);
    assert_eq!(json::read::<Keyed>(&text).unwrap(), v);
    assert_eq!(toml::read::<Keyed>(&toml::write(&v).unwrap()).unwrap(), v);
    assert_eq!(bson::read::<Keyed>(&bson::write(&v).unwrap()).unwrap(), v);
    let e = json::read::<Keyed>(r#"{"ports":{"http":"x"},"flags":{},"letters":{}}"#).unwrap_err();
    assert!(e.to_string().contains(r#"expected an integer as a key, found "http""#), "{e}");
}

/// A `&str` key borrows the input where the key has no escape, as a
/// `&str` value does, and refuses one that has — before, JSON copied
/// every key it read, so no `&str` key was borrowed and every one was
/// refused.
#[test]
fn a_str_key_borrows_the_input_where_it_has_no_escape() {
    use std::collections::HashMap;
    assert_eq!(json::read::<HashMap<&str, u8>>(r#"{"a":1}"#).unwrap(), [("a", 1)].into_iter().collect::<HashMap<_, _>>());
    let e = json::read::<HashMap<&str, u8>>(r#"{"\u0061":1}"#).unwrap_err();
    assert!(e.to_string().contains("not borrowed from the input"), "{e}");
    let owned: HashMap<std::borrow::Cow<str>, u8> = json::read(r#"{"\u0061":1}"#).unwrap();
    assert!(matches!(owned.get("a"), Some(1)));
}

/// A map's key of a type of one's own is its text: a newtype of a key
/// type — its field's text — and an enum of unit variants alone, its
/// names and `alias`es as `rename_all` spells them. The `Read` derive of
/// a format whose keys are text says `TextKey` and `FromTextKey` for it
/// where the type says `text_key` in that format's namespace, once for
/// the formats a type derives — no derive sees which others a type has,
/// and a second `impl` would be E0119. Before, neither compiled as a key.
#[test]
fn a_map_s_key_of_one_s_own_type_is_its_text() {
    use std::collections::{BTreeMap, HashMap};
    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    #[parso(rename_all = "kebab-case")]
    #[json(text_key)]
    enum Color {
        Red,
        #[parso(alias = "green")] Greenish,
        Blue,
    }
    #[derive(Debug, PartialEq, Eq, Hash, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    #[json(text_key)]
    struct Name(String);
    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    #[json(text_key)]
    struct Id(u32);
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    struct Keyed {
        colors: BTreeMap<Color, u8>,
        names: HashMap<Name, u8>,
        ids: BTreeMap<Id, bool>,
    }
    let v = Keyed {
        colors: [(Color::Red, 1), (Color::Greenish, 2)].into(),
        names: [(Name("a".to_string()), 3)].into(),
        ids: [(Id(7), true)].into(),
    };
    let text = json::write(&v).unwrap();
    assert_eq!(text, r#"{"colors":{"red":1,"greenish":2},"names":{"a":3},"ids":{"7":true}}"#);
    assert_eq!(json::read::<Keyed>(&text).unwrap(), v);
    assert_eq!(toml::read::<Keyed>(&toml::write(&v).unwrap()).unwrap(), v);
    assert_eq!(bson::read::<Keyed>(&bson::write(&v).unwrap()).unwrap(), v);
    // An alias reads; a name no variant has is refused where the key stands.
    assert_eq!(json::read::<BTreeMap<Color, u8>>(r#"{"green":1}"#).unwrap(), [(Color::Greenish, 1)].into_iter().collect());
    let e = json::read::<BTreeMap<Color, u8>>(r#"{"puce":1}"#).unwrap_err();
    assert!(e.to_string().contains("expected one of `red`, `greenish`, `green`, `blue` as a key, found \"puce\""), "{e}");
    assert_eq!(e.span(), Some(1..1), "where the key stands");
    let e = json::read::<BTreeMap<Id, u8>>(r#"{"x":1}"#).unwrap_err();
    assert!(e.to_string().contains("expected an integer as a key, found \"x\""), "{e}");
    // The record derive says it too, from the namespace of either of its
    // text-keyed formats; the other's derive passes it over.
    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord, toml::ReadToml, toml::WriteToml, bson::ReadBson, bson::WriteBson)]
    #[toml(text_key)]
    struct Code(u16);
    let codes: BTreeMap<Code, u8> = [(Code(80), 1)].into_iter().collect();
    assert_eq!(toml::write(&codes).unwrap(), "80 = 1\n");
    assert_eq!(toml::read::<BTreeMap<Code, u8>>(&toml::write(&codes).unwrap()).unwrap(), codes);
    assert_eq!(bson::read::<BTreeMap<Code, u8>>(&bson::write(&codes).unwrap()).unwrap(), codes);
}

/// A shared or boxed `str` is text, a shared or boxed slice an array, a
/// `SystemTime` the format's own moment: RFC 3339 text in JSON, an offset
/// date-time in TOML, MessagePack's timestamp, CBOR's tag 0, BSON's date
/// (to the millisecond) — before, none was read.
#[test]
fn shared_text_slices_and_moments_round_trip() {
    use std::time::{SystemTime, UNIX_EPOCH};
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack,
        msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
    struct Later {
        name: Rc<str>,
        label: Arc<str>,
        boxed: Box<str>,
        at: SystemTime,
    }
    /// A slice is an array of its items, a slice of `u8` the byte
    /// string it is where the format has one.
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack,
        msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
    struct Slices {
        boxed: Box<[i32]>,
        shared: Rc<[i32]>,
        names: Arc<[String]>,
    }
    let v = Later { name: "n".into(), label: "l".into(), boxed: "b".into(), at: UNIX_EPOCH + Duration::from_millis(1_356_351_330_501) };
    let text = json::write(&v).unwrap();
    assert!(text.contains(r#""at":"2012-12-24T12:15:30.501Z""#), "{text}");
    assert_eq!(json::read::<Later>(&text).unwrap(), v);
    let t = toml::write(&v).unwrap();
    assert!(t.contains("at = 2012-12-24T12:15:30.501Z"), "{t}");
    assert_eq!(toml::read::<Later>(&t).unwrap(), v);
    assert_eq!(msgpack::read::<Later>(&msgpack::write(&v).unwrap()).unwrap(), v);
    assert_eq!(cbor::read::<Later>(&cbor::write(&v).unwrap()).unwrap(), v);
    assert_eq!(bson::read::<Later>(&bson::write(&v).unwrap()).unwrap(), v);
    let fine = UNIX_EPOCH + Duration::new(1, 7);
    assert_eq!(json::read::<SystemTime>(&json::write(&fine).unwrap()).unwrap(), fine);
    assert_eq!(cbor::read::<SystemTime>(&cbor::write(&fine).unwrap()).unwrap(), fine);
    // CBOR's tag 1, seconds since 1970, is read too; a moment of no offset is no moment.
    assert_eq!(cbor::read::<SystemTime>(&[0xC1, 0x18, 0x2A]).unwrap(), UNIX_EPOCH + Duration::from_secs(42));
    assert!(toml::read::<Later>("name = 'n'\nlabel = 'l'\nboxed = 'b'\nat = 2012-12-24T12:15:30").is_err());
    let e = json::read::<SystemTime>(r#""2012-02-30T00:00:00Z""#).unwrap_err();
    assert!(e.to_string().contains("RFC 3339"), "{e}");

    let s = Slices { boxed: Box::new([1, 2]), shared: Rc::from([3]), names: Arc::from(["a".to_string()]) };
    assert_eq!(json::write(&s).unwrap(), r#"{"boxed":[1,2],"shared":[3],"names":["a"]}"#);
    assert_eq!(json::read::<Slices>(&json::write(&s).unwrap()).unwrap(), s);
    assert_eq!(toml::read::<Slices>(&toml::write(&s).unwrap()).unwrap(), s);
    assert_eq!(msgpack::read::<Slices>(&msgpack::write(&s).unwrap()).unwrap(), s);
    assert_eq!(cbor::read::<Slices>(&cbor::write(&s).unwrap()).unwrap(), s);
    assert_eq!(bson::read::<Slices>(&bson::write(&s).unwrap()).unwrap(), s);
}

/// A number past what an `f32` holds is an error in every format, not
/// the infinity the cast makes — before, TOML and BSON read `1e300`
/// as an `f32` field and gave `inf`. MessagePack and CBOR refuse more,
/// an `f64` an `f32` would round; JSON rounds once from the text.
#[test]
fn a_float_past_what_an_f32_holds_is_refused_in_every_format() {
    use std::collections::BTreeMap;
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack,
        msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
    struct Wide {
        ratio: f32,
    }
    let e = toml::read::<Wide>("ratio = 1e300\n").unwrap_err();
    assert!(e.to_string().contains("does not fit an f32 (byte 8)"), "{e}");
    assert_eq!(e.span(), Some(8..8));
    assert!(matches!(e.kind(), parso::ErrorKind::Range { target, .. } if target == "an f32"), "{e}");
    let e = bson::read::<Wide>(&bson::write(&BTreeMap::from([("ratio", 1e300_f64)])).unwrap()).unwrap_err();
    assert!(matches!(e.kind(), parso::ErrorKind::Range { target, .. } if target == "an f32") && e.span() == Some(4..4), "{e}");
    let e = json::read::<Wide>(r#"{"ratio":1e300}"#).unwrap_err();
    assert!(e.to_string().contains("1e300 does not fit f32"), "{e}");
    let e = msgpack::read::<Wide>(&msgpack::write(&BTreeMap::from([("ratio", 1e300_f64)])).unwrap()).unwrap_err();
    assert!(e.to_string().contains("does not fit an f32 exactly"), "{e}");
    let e = cbor::read::<Wide>(&cbor::write(&BTreeMap::from([("ratio", 1e300_f64)])).unwrap()).unwrap_err();
    assert!(e.to_string().contains("does not fit an f32 exactly"), "{e}");
    // What an `f32` holds is read: the loss of a digit is not the
    // format's to refuse, where its floats are `f64`s.
    assert_eq!(toml::read::<Wide>("ratio = 0.1\n").unwrap(), Wide { ratio: 0.1 });
    assert_eq!(bson::read::<Wide>(&bson::write(&Wide { ratio: 0.1 }).unwrap()).unwrap(), Wide { ratio: 0.1 });
    // The widest, and the infinities, are read as themselves; the
    // negative beyond the widest is refused the same.
    assert_eq!(toml::read::<Wide>("ratio = 3.4028235e38\n").unwrap(), Wide { ratio: f32::MAX });
    assert_eq!(toml::read::<Wide>("ratio = inf\n").unwrap(), Wide { ratio: f32::INFINITY });
    assert!(toml::read::<Wide>("ratio = -1e300\n").is_err());
    assert_eq!(bson::read::<Wide>(&bson::write(&BTreeMap::from([("ratio", f64::NEG_INFINITY)])).unwrap()).unwrap(), Wide { ratio: f32::NEG_INFINITY });
    assert_eq!(bson::read::<Wide>(&bson::write(&BTreeMap::from([("ratio", f64::NAN)])).unwrap()).map(|w| w.ratio.is_nan()), Ok(true));
    assert!(bson::read::<Wide>(&bson::write(&BTreeMap::from([("ratio", -1e300_f64)])).unwrap()).is_err());
}

/// A map's key given twice is an error in every format, at the later
/// one — before, MessagePack's and BSON's maps took the later pair in
/// place of the earlier, as CBOR's, JSON's and TOML's never did.
#[test]
fn a_map_key_given_twice_is_refused_in_every_format() {
    use std::collections::{BTreeMap, HashMap};
    let twice = [0x82, 1, 2, 1, 3];
    assert_eq!(msgpack::read::<BTreeMap<u8, u8>>(&twice).unwrap_err().to_string(), "key ``0x01`` given twice at byte 3");
    assert_eq!(msgpack::read::<HashMap<u8, u8>>(&twice).unwrap_err().to_string(), "key ``0x01`` given twice at byte 3");
    assert_eq!(cbor::read::<BTreeMap<u8, u8>>(&[0xa2, 1, 2, 1, 3]).unwrap_err().to_string(), "key ``0x01`` given twice at byte 3");
    assert_eq!(json::read::<BTreeMap<u8, u8>>(r#"{"1":2,"1":3}"#).unwrap_err().to_string(), "at `1`: key `1` given twice (byte 7)");
    assert_eq!(toml::read::<BTreeMap<u8, u8>>("a = 2\na = 3\n").unwrap_err().to_string(), "key `a` given twice at byte 6");
    // A document of two elements of one name: the one `write` makes of
    // a single pair, its element twice, its length made to count them.
    let one = bson::write(&BTreeMap::from([("a", 1u8)])).unwrap();
    let element = &one[4..one.len() - 1];
    let mut twice = (5 + 2 * element.len() as u32).to_le_bytes().to_vec();
    twice.extend_from_slice(element);
    twice.extend_from_slice(element);
    twice.push(0);
    for e in [bson::read::<BTreeMap<String, u8>>(&twice).unwrap_err(), bson::read::<HashMap<String, u8>>(&twice).unwrap_err()] {
        assert_eq!(e.to_string(), "key `a` given twice at byte 11");
    }
    assert_eq!(bson::read::<BTreeMap<String, u8>>(&one).unwrap(), BTreeMap::from([("a".to_string(), 1)]));
}

/// A tuple of twelve round-trips in every format that holds one — an
/// array in JSON, TOML, MessagePack, CBOR and BSON, a `SEQUENCE` in
/// DER — where before each but JSON's stopped at four (JSON's at
/// eight). XML holds no tuple of any arity, an element being one
/// value, nor protobuf, a message being its numbered fields.
#[test]
fn a_tuple_of_twelve_round_trips_in_every_format() {
    type Plain = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor)]
    struct Twelve(u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    let v = Twelve(1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    assert_eq!(json::write(&v).unwrap(), r#"[1,-2,3,-4,5,-6,7,-8,true,"x","nine",[10,11]]"#);
    assert_eq!(json::read::<Twelve>(&json::write(&v).unwrap()).unwrap(), v);
    assert_eq!(msgpack::read::<Twelve>(&msgpack::write(&v).unwrap()).unwrap(), v);
    assert_eq!(cbor::read::<Twelve>(&cbor::write(&v).unwrap()).unwrap(), v);
    // The plain tuple too, and the length exact: an array that says
    // eleven or thirteen reads as neither.
    let plain: Plain = (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    assert_eq!(json::read::<Plain>(&json::write(&plain).unwrap()).unwrap(), plain);
    assert_eq!(msgpack::read::<Plain>(&msgpack::write(&plain).unwrap()).unwrap(), plain);
    assert_eq!(cbor::read::<Plain>(&cbor::write(&plain).unwrap()).unwrap(), plain);
    let mut said = msgpack::write(&(0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)).unwrap();
    assert_eq!(said[0], 0x9c);
    said[0] = 0x9d;
    // Thirteen said, twelve there: the count is believed, and the input
    // ends an item short of it.
    assert_eq!(msgpack::read::<Plain>(&said).unwrap_err().to_string(), "the input ends 1 item short of this container's count at byte 0");
    said[0] = 0x9b;
    assert_eq!(msgpack::read::<Plain>(&said).unwrap_err().to_string(), "expected an array of 12, found one of 11 at byte 0");
    // A field by name, in every format but DER's: a document is a
    // table in TOML and a map in BSON, never a bare array, so a tuple
    // stands in one as a field's value — in BSON the field's read is
    // the plain tuple's impl.
    type Dozen = (u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8);
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, toml::ReadToml, toml::WriteToml, msgpack::ReadMsgpack,
        msgpack::WriteMsgpack, cbor::ReadCbor, cbor::WriteCbor, bson::ReadBson, bson::WriteBson)]
    struct Holder {
        one: Plain,
        many: Vec<Dozen>,
    }
    let h = Holder { one: (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11))), many: vec![(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11); 2] };
    assert_eq!(json::read::<Holder>(&json::write(&h).unwrap()).unwrap(), h);
    assert!(toml::write(&h).unwrap().starts_with("one = [1, -2, 3, -4, 5, -6, 7, -8, true, \"x\", \"nine\", [10, 11]]\n"), "{}", toml::write(&h).unwrap());
    assert_eq!(toml::read::<Holder>(&toml::write(&h).unwrap()).unwrap(), h);
    assert_eq!(msgpack::read::<Holder>(&msgpack::write(&h).unwrap()).unwrap(), h);
    assert_eq!(cbor::read::<Holder>(&cbor::write(&h).unwrap()).unwrap(), h);
    assert_eq!(bson::read::<Holder>(&bson::write(&h).unwrap()).unwrap(), h);
    // A `SEQUENCE` of twelve in DER, where four was the most.
    #[cfg(feature = "der")]
    {
        use parso::der;
        #[derive(Debug, PartialEq, der::ReadDer, der::WriteDer)]
        struct Twelve(u8, u16, u32, u64, i8, i16, i32, i64, bool, String, (), Vec<u8>);
        let v = Twelve(1, 2, 3, 4, -5, -6, -7, -8, true, "ten".to_string(), (), vec![11, 12]);
        assert_eq!(der::read::<Twelve>(&der::write(&v).unwrap()).unwrap(), v);
        let plain = (1u8, 2u16, 3u32, 4u64, -5i8, -6i16, -7i32, -8i64, true, "ten".to_string(), (), vec![11u8, 12]);
        assert_eq!(der::read::<(u8, u16, u32, u64, i8, i16, i32, i64, bool, String, (), Vec<u8>)>(&der::write(&plain).unwrap()).unwrap(), plain);
    }
}

/// TOML has no null, and `()` is an empty table: a unit struct an
/// empty document, a `()` field a table of no keys — before, neither
/// derived, `()` having no `Read<Toml>`.
#[test]
fn a_unit_is_an_empty_table_in_toml() {
    #[derive(Debug, PartialEq, toml::ReadToml, toml::WriteToml)]
    struct Unit;
    #[derive(Debug, PartialEq, toml::ReadToml, toml::WriteToml)]
    struct Held {
        name: String,
        nothing: (),
        more: Vec<()>,
    }
    assert_eq!(toml::write::<()>(&()).unwrap(), "");
    assert_eq!(toml::write(&Unit).unwrap(), "");
    assert_eq!(toml::read::<()>("").unwrap(), ());
    assert_eq!(toml::read::<Unit>("").unwrap(), Unit);
    assert_eq!(toml::read::<()>("[a]\n").unwrap_err().to_string(), "expected an empty table, found a table of 1 key at byte 0");
    assert_eq!(toml::read::<()>("a = {}").unwrap_err().to_string(), "expected an empty table, found a table of 1 key at byte 0");
    assert_eq!(toml::read::<()>("[a.b]\n").unwrap_err().to_string(), "expected an empty table, found a table of 1 key at byte 0");
    assert_eq!(toml::read::<()>("[a]\n[b]\n").unwrap_err().to_string(), "expected an empty table, found a table of 2 keys at byte 0");
    let h = Held { name: "n".to_string(), nothing: (), more: vec![(), ()] };
    assert_eq!(toml::write(&h).unwrap(), "name = \"n\"\n\n[nothing]\n\n[[more]]\n\n[[more]]\n");
    assert_eq!(toml::read::<Held>(&toml::write(&h).unwrap()).unwrap(), h);
    assert_eq!(toml::read::<Held>("name = 'n'\nnothing = {}\nmore = [{}, {}]\n").unwrap(), h);
    assert_eq!(toml::read::<Held>("name = 'n'\nnothing = { a = 1 }\nmore = []\n").unwrap_err().to_string(), "at `nothing`: expected an empty table, found a table of 1 key (byte 21)");
    assert_eq!(toml::read::<Held>("name = 'n'\nnothing = []\nmore = []\n").unwrap_err().to_string(), "at `nothing`: expected a table, found an array (byte 21)");
    // JSON's `()` is an empty array, as before.
    assert_eq!(json::write(&()).unwrap(), "[]");
    assert_eq!(json::read::<()>("[]").unwrap(), ());
}

/// A 128-bit integer is its digits in JSON, whole; in MessagePack what 64
/// bits hold, and past them an error — before, neither format read one.
#[test]
fn a_128_bit_integer_is_read_where_the_format_holds_it() {
    assert_eq!(json::write(&u128::MAX).unwrap(), "340282366920938463463374607431768211455");
    assert_eq!(json::read::<u128>("340282366920938463463374607431768211455").unwrap(), u128::MAX);
    assert_eq!(json::read::<i128>(&json::write(&i128::MIN).unwrap()).unwrap(), i128::MIN);
    for n in [u128::from(u64::MAX), 0] {
        assert_eq!(msgpack::read::<u128>(&msgpack::write(&n).unwrap()).unwrap(), n);
    }
    assert_eq!(msgpack::read::<i128>(&msgpack::write(&i128::from(i64::MIN)).unwrap()).unwrap(), i128::from(i64::MIN));
    let e = msgpack::write(&(u128::from(u64::MAX) + 1)).unwrap_err();
    assert!(e.to_string().contains("outside what a MessagePack integer holds"), "{e}");
}
