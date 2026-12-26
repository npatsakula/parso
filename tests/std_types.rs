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
    }
}

#[test]
fn std_types_round_trip_in_every_format() {
    let v = every();
    let text = json::write(&v).unwrap();
    assert!(text.contains(r#""letter":"é""#) && text.contains(r#""took":[13,14]"#) && text.contains(r#""peer":"127.0.0.1:8080""#), "{text}");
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
