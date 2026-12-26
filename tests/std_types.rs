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
}

/// TOML has no null for `()`.
#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack, cbor::ReadCbor,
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
    }
}

#[test]
fn std_types_round_trip_in_every_format() {
    let v = every();
    let text = json::write(&v).unwrap();
    assert!(text.contains(r#""letter":"é""#) && text.contains(r#""took":[13,14]"#) && text.contains(r#""peer":"127.0.0.1:8080""#), "{text}");
    assert!(text.contains(r#""wrapped":250,"#) && text.contains(r#""cell":15,"span":[2,5],"closed":[-1,1]"#), "{text}");
    assert_eq!(json::read::<Every>(&text).unwrap(), v);
    assert_eq!(toml::read::<Every>(&toml::write(&v).unwrap()).unwrap(), v);
    assert_eq!(msgpack::read::<Every>(&msgpack::write(&v).unwrap()).unwrap(), v);
    assert_eq!(cbor::read::<Every>(&cbor::write(&v).unwrap()).unwrap(), v);
    assert_eq!(bson::read::<Every>(&bson::write(&v).unwrap()).unwrap(), v);

    let m = Marked { marker: PhantomData };
    assert_eq!(json::read::<Marked>(&json::write(&m).unwrap()).unwrap(), m);
    assert_eq!(msgpack::read::<Marked>(&msgpack::write(&m).unwrap()).unwrap(), m);
    assert_eq!(cbor::read::<Marked>(&cbor::write(&m).unwrap()).unwrap(), m);
    assert_eq!(bson::read::<Marked>(&bson::write(&m).unwrap()).unwrap(), m);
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
