//! What MessagePack's derive reads, refuses and writes, byte for byte;
//! a record of every shape against `rmp-serde` is parso-facade-check's
//! tests/record.rs.

use parso_msgpack::{read, write, Msgpack, Read, ReadMsgpack, WriteMsgpack};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, ReadMsgpack, WriteMsgpack, Serialize, Deserialize)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, PartialEq, ReadMsgpack, WriteMsgpack, Serialize, Deserialize)]
enum Shape {
    Empty,
    Dot(Point),
    Line(Point, Point),
}

fn refusal<'i, T: Read<'i, Msgpack> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

#[test]
fn fields_absent_unknown_and_twice() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack, Serialize)]
    struct Loose<'a> {
        #[parso(alias = "identifier")]
        #[parso(alias = "ID")]
        id: u32,
        name: &'a str,
        #[parso(default)]
        count: u8,
        #[parso(default = Three::default())]
        level: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<&'a str>,
    }
    struct Three;
    impl Three {
        fn default() -> u8 {
            3
        }
    }
    #[derive(Serialize)]
    struct Sent<'a> {
        extra: Vec<(u8, &'a str)>,
        identifier: u32,
        name: &'a str,
    }
    let bytes = rmp_serde::to_vec_named(&Sent { extra: vec![(1, "skipped")], identifier: 7, name: "n" }).unwrap();
    let got: Loose<'_> = read(&bytes).unwrap();
    assert_eq!(got, Loose { id: 7, name: "n", count: 0, level: 3, note: None });
    // What is written is the field's own name, and borrowed back.
    let back = write(&got).unwrap();
    assert_eq!(back, rmp_serde::to_vec_named(&got).unwrap());
    assert_eq!(read::<Loose<'_>>(&back).unwrap(), got);
    // A struct is read from a map, an array only under `array` — before,
    // a short array left the rest absent and a long one was skipped (the
    // review's pb-B1).
    assert_eq!(refusal::<Loose<'_>>(&[0x92, 7, 0xa1, b'n']), "expected a map, found an array at byte 0");
    assert_eq!(
        refusal::<Loose<'_>>(&[0x96, 7, 0xa1, b'n', 1, 2, 0xc0, 0x91, 0xc3]),
        "expected a map, found an array at byte 0"
    );
    assert_eq!(refusal::<Loose<'_>>(&[0x81, 0xa2, b'i', b'd', 7]), "missing field `name` at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x91, 7]), "expected a map, found an array at byte 0");
    assert_eq!(
        refusal::<Loose<'_>>(&[0x82, 0xa2, b'i', b'd', 7, 0xa2, b'I', b'D', 8]),
        "field `id` given twice at byte 5"
    );
    // A key that is no string names no field, and is skipped with its
    // value as an unknown name is: an integer, an array.
    assert_eq!(refusal::<Loose<'_>>(&[0x81, 1, 2]), "missing field `id` at byte 0");
    assert_eq!(
        read::<Loose<'_>>(&[0x84, 0xa2, b'i', b'd', 7, 1, 2, 0x92, 1, 2, 0x80, 0xa4, b'n', b'a', b'm', b'e', 0xa1, b'n']).unwrap(),
        Loose { id: 7, name: "n", count: 0, level: 3, note: None }
    );
    assert_eq!(refusal::<Loose<'_>>(&[0x07]), "expected a map or an array, found an integer at byte 0");

    #[derive(Debug, PartialEq, ReadMsgpack)]
    #[parso(deny_unknown)]
    struct Strict {
        a: u8,
    }
    assert_eq!(read::<Strict>(&[0x81, 0xa1, b'a', 1]).unwrap(), Strict { a: 1 });
    assert_eq!(
        refusal::<Strict>(&[0x82, 0xa1, b'a', 1, 0xa1, b'b', 2]),
        "unknown field `b`, perhaps `a` at byte 4"
    );
    assert_eq!(
        refusal::<Strict>(&[0x82, 0xa1, b'a', 1, 5, 2]),
        "unknown field `5` at byte 4"
    );
    assert_eq!(refusal::<Strict>(&[0x92, 1, 2]), "expected a map, found an array at byte 0");
}

#[test]
fn variants_by_their_names() {
    assert_eq!(read::<Shape>(b"\xa5Empty").unwrap(), Shape::Empty);
    assert_eq!(refusal::<Shape>(b"\xa4Oval"), "unknown variant `Oval` of `Shape`, expected `Empty`, `Dot` or `Line` at byte 0");
    assert_eq!(
        refusal::<Shape>(b"\xa3Dot"),
        "expected a map of `Shape::Dot`'s name to its value, found its name alone at byte 0"
    );
    assert_eq!(
        refusal::<Shape>(b"\x81\xa5Empty\xc0"),
        "expected `Shape::Empty`'s name alone, found a map of its name to a value at byte 0"
    );
    assert_eq!(
        refusal::<Shape>(b"\x82\xa5Empty\xc0\xa5Empty\xc0"),
        "expected a map of one pair, a variant, found one of 2 at byte 0"
    );
    assert_eq!(refusal::<Shape>(&[0x01]), "unknown variant `1` of `Shape`, expected `Empty`, `Dot` or `Line` at byte 0");
    // A tuple variant is an array of its length.
    let line = write(&Shape::Line(Point { x: 1, y: 2 }, Point { x: 3, y: 4 })).unwrap();
    assert_eq!(line, b"\x81\xa4Line\x92\x82\xa1x\x01\xa1y\x02\x82\xa1x\x03\xa1y\x04");
    assert_eq!(
        refusal::<Shape>(b"\x81\xa4Line\x91\x92\x01\x02"),
        "expected an array of 2, found one of 1 at byte 6"
    );
    assert_eq!(
        refusal::<Shape>(b"\x81\xa4Line\x93\x92\x01\x02\x92\x03\x04\xc0"),
        "expected an array of 2, found one of 3 at byte 6"
    );

    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack, Serialize, Deserialize)]
    #[parso(rename_all = "lowercase")]
    #[serde(rename_all = "lowercase")]
    enum Event {
        PageView,
        #[parso(name = "click")]
        #[serde(rename = "click")]
        ButtonPress { id: u8 },
    }
    for event in [Event::PageView, Event::ButtonPress { id: 9 }] {
        let bytes = write(&event).unwrap();
        assert_eq!(bytes, rmp_serde::to_vec_named(&event).unwrap());
        assert_eq!(read::<Event>(&bytes).unwrap(), event);
    }
    assert_eq!(write(&Event::ButtonPress { id: 9 }).unwrap(), b"\x81\xa5click\x81\xa2id\x09");

    // an enum's `rename_all` names its variants, not their fields
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack, Serialize, Deserialize)]
    #[parso(rename_all = "camelCase")]
    #[serde(rename_all = "camelCase")]
    enum Key {
        KeyDown { key_code: u8 },
    }
    let bytes = write(&Key::KeyDown { key_code: 1 }).unwrap();
    assert_eq!(bytes, b"\x81\xa7keyDown\x81\xa8key_code\x01");
    assert_eq!(bytes, rmp_serde::to_vec_named(&Key::KeyDown { key_code: 1 }).unwrap());
    // the fields by `rename_all_fields`, or the variant's own `rename_all`
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack, Serialize, Deserialize)]
    #[parso(rename_all_fields = "camelCase")]
    #[serde(rename_all_fields = "camelCase")]
    enum Input {
        KeyDown { key_code: u8 },
        #[parso(rename_all = "SCREAMING_SNAKE_CASE")]
        #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
        MouseMove { delta_x: i8 },
    }
    for input in [Input::KeyDown { key_code: 1 }, Input::MouseMove { delta_x: -2 }] {
        let bytes = write(&input).unwrap();
        assert_eq!(bytes, rmp_serde::to_vec_named(&input).unwrap());
        assert_eq!(read::<Input>(&bytes).unwrap(), input);
    }
}

#[derive(Debug, Clone, PartialEq, ReadMsgpack, WriteMsgpack)]
struct IntKeyed {
    #[parso(key = 1)]
    a: u8,
}

#[derive(Debug, Clone, PartialEq, ReadMsgpack, WriteMsgpack)]
struct UnderPrefix {
    b: u8,
    #[parso(flatten, prefix = "p_")]
    keyed: IntKeyed,
}

/// An integer key is written with no prefix, and read so: before, the
/// prefix refused it, and the field was missing.
#[test]
fn an_integer_key_flattened_under_a_prefix_reads_back() {
    let v = UnderPrefix { b: 1, keyed: IntKeyed { a: 2 } };
    let bytes = write(&v).unwrap();
    assert_eq!(bytes, [0x82, 0xA1, b'b', 0x01, 0x01, 0x02]);
    assert_eq!(read::<UnderPrefix>(&bytes).unwrap(), v);
}

#[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
#[parso(tag = "v")]
enum Versioned {
    #[msgpack(index = 1)]
    V1 { text: String },
    V2 { n: u8 },
}

/// Under `tag`, a variant's `index` is its tag's value, written and
/// read, as it is with the variant outside; the name was written.
#[test]
fn an_index_is_the_tag_under_tag() {
    let one = Versioned::V1 { text: "t".into() };
    let bytes = write(&one).unwrap();
    assert_eq!(bytes, [0x82, 0xa1, b'v', 0x01, 0xa4, b't', b'e', b'x', b't', 0xa1, b't']);
    assert_eq!(read::<Versioned>(&bytes).unwrap(), one);
    let two = Versioned::V2 { n: 3 };
    assert_eq!(read::<Versioned>(&write(&two).unwrap()).unwrap(), two);
    let unknown = [0x81, 0xa1, b'v', 0x07];
    assert!(read::<Versioned>(&unknown).unwrap_err().to_string().contains("7"));
}

/// `Option<Option<T>>` tells a field left out, `None`, from a null,
/// `Some(None)`, both ways; `required` makes a left-out `Option` an
/// error — before, a null was read as `None`.
#[test]
fn a_null_is_some_none_and_a_field_left_out_none() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Patch {
        name: Option<Option<String>>,
        #[parso(required)]
        age: Option<u8>,
    }
    for name in [None, Some(None), Some(Some("a".to_string()))] {
        let patch = Patch { name, age: None };
        let bytes = write(&patch).unwrap();
        assert_eq!(read::<Patch>(&bytes).unwrap(), patch);
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Without {
        name: Option<String>,
    }
    let bytes = write(&Without { name: None }).unwrap();
    assert!(read::<Patch>(&bytes).unwrap_err().to_string().contains("age"));
}

/// A field's adapter reads and writes what its `Option` holds, a null
/// `None`; `try_from` and `into` read and write a field as another
/// type, a refusal said at the value in the field — before, the
/// adapter was a `with` module of two functions, handed the whole
/// `Option`, and `try_from` was refused on a field.
#[test]
fn a_field_is_read_by_its_adapter_or_as_another_type() {
    /// The adapter a `Duration` is read and written by: seconds.
    struct Secs;
    impl<'i> parso_msgpack::ReadAs<'i, parso_msgpack::Msgpack, std::time::Duration> for Secs {
        fn read_as(cur: &mut parso_msgpack::Reader<'i>) -> Result<std::time::Duration, parso_msgpack::Error> {
            <u64 as Read<'_, Msgpack>>::read(cur).map(std::time::Duration::from_secs)
        }
    }
    impl parso_msgpack::WriteAs<parso_msgpack::Msgpack, std::time::Duration> for Secs {
        fn write_as(d: &std::time::Duration, out: &mut Vec<u8>) -> Result<(), parso_msgpack::Error> {
            parso_msgpack::Write::<Msgpack>::write(&d.as_secs(), out)
        }
    }
    #[derive(Debug, PartialEq, Clone)]
    struct Port(u16);
    impl TryFrom<u16> for Port {
        type Error = String;
        fn try_from(p: u16) -> Result<Self, String> {
            if p > 0 { Ok(Port(p)) } else { Err("a port is 1 to 65535".to_string()) }
        }
    }
    impl From<Port> for u16 {
        fn from(p: Port) -> u16 {
            p.0
        }
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Job {
        #[parso(as = Option<Secs>)]
        every: Option<std::time::Duration>,
        #[parso(try_from = u16, into = u16)]
        port: Port,
    }
    for every in [None, Some(std::time::Duration::from_secs(5))] {
        let job = Job { every, port: Port(80) };
        assert_eq!(read::<Job>(&write(&job).unwrap()).unwrap(), job);
    }
    let bad = write(&Zero { every: 1, port: 0 }).unwrap();
    let e = read::<Job>(&bad).unwrap_err();
    assert_eq!((e.to_string().contains("a port is 1 to 65535"), e.path_text().as_str()), (true, "port"), "{e}");
    #[derive(ReadMsgpack, WriteMsgpack)]
    struct Zero {
        every: u64,
        port: u16,
    }
}

/// A field read by its place, skipped one way alone: the value is
/// read and dropped, so the places after it stay theirs — before, the
/// model refused it, and a read of `S { a: 1, b: 2, c: 3 }` would have
/// given `S { a: 1, b: 0, c: 2 }`.
#[test]
fn a_field_read_by_its_place_skipped_one_way_reads_and_drops() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(array)]
    struct OneWay {
        a: u32,
        #[parso(skip_read)]
        b: u32,
        c: u32,
    }
    let out = write(&OneWay { a: 1, b: 2, c: 3 }).unwrap();
    let back = read::<OneWay>(&out).unwrap();
    assert_eq!((back.a, back.b, back.c), (1, 0, 3), "b's value dropped, c keeps its place: {back:?}");
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Tuple(u32, #[parso(skip_read)] u32, u32);
    let out = write(&Tuple(1, 2, 3)).unwrap();
    let back = read::<Tuple>(&out).unwrap();
    assert_eq!((back.0, back.1, back.2), (1, 0, 3), "the tuple's second place dropped: {back:?}");
    // One that is not written: the read holds its place, which the
    // write does not make — as a named field's, the value is the
    // reader's to be given.
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Wrote(u32, #[parso(skip_write)] u32, u32);
    let out = write(&Wrote(1, 2, 3)).unwrap();
    let e = read::<Wrote>(&out).unwrap_err().to_string();
    assert!(e.contains("an array of 3") && e.contains("one of 2"), "the write made two places: {e}");
}

/// `skip_read` and `skip_write` skip a field one way; a type parameter
/// only skipped fields name is bound by nothing — before, both keys were
/// refused and `T: Read` was asked of a `T` no read touches.
#[test]
fn a_field_is_skipped_one_way_and_asks_nothing_of_its_type() {
    struct Opaque;
    #[derive(ReadMsgpack, WriteMsgpack)]
    struct Held<T> {
        n: u32,
        #[parso(skip)]
        held: Option<T>,
        #[parso(skip_read)]
        sent: u32,
        #[parso(skip_write)]
        got: u32,
    }
    let held = Held::<Opaque> { n: 1, held: None, sent: 2, got: 3 };
    let out = write(&held).unwrap();
    // `sent` is written and not read, `got` is read and not written.
    let e = read::<Held<Opaque>>(&out).err().expect("`got` is missing");
    assert!(e.to_string().contains("got"), "{e}");
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Both {
        n: u32,
        sent: u32,
        got: u32,
    }
    let both = read::<Both>(&write(&Both { n: 1, sent: 2, got: 3 }).unwrap()).unwrap();
    let back = read::<Held<Opaque>>(&write(&both).unwrap()).unwrap();
    assert_eq!((back.n, back.sent, back.got, back.held.is_none()), (1, 0, 3, true));
    assert!(read::<Both>(&out).is_err(), "`got` is not written");
}

/// An `other` variant may hold the name it was read by, and write it
/// back; a `skip`ped variant is never read and is refused when written —
/// before, `other` was of a unit variant alone and `skip` of a field.
#[test]
fn an_other_variant_holds_its_name_and_a_skipped_one_is_not_written() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    enum Shell {
        Bash,
        #[parso(other)]
        Other(String),
        #[parso(skip)]
        Internal(u32),
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "kind")]
    enum Event {
        Click { x: u32 },
        #[parso(other)]
        Unknown(String),
    }
    for shell in [Shell::Bash, Shell::Other("fish".to_string())] {
        assert_eq!(read::<Shell>(&write(&shell).unwrap()).unwrap(), shell);
    }
    let e = write(&Shell::Internal(1)).unwrap_err();
    assert!(e.to_string().contains("the variant `Shell::Internal` is skipped, not written"), "{e}");
    assert_eq!(read::<Shell>(&write(&"Internal").unwrap()).unwrap(), Shell::Other("Internal".to_string()));
    for event in [Event::Click { x: 1 }, Event::Unknown("scroll".to_string())] {
        assert_eq!(read::<Event>(&write(&event).unwrap()).unwrap(), event);
    }
    // A name a variant is read by is not an `other`'s to write: what it
    // writes would read back as that variant.
    for e in [
        write(&Shell::Other("Bash".to_string())).unwrap_err(),
        write(&Event::Unknown("Click".to_string())).unwrap_err(),
    ] {
        assert!(e.to_string().contains("would read back"), "{e}");
    }
}

/// A variant's field may be `flatten`ed, and under a `tag` a variant of
/// one value has that value's fields beside the tag — before, both were
/// refused (the review's j09, j37).
#[test]
fn a_variant_flattens_a_field_and_a_tagged_newtype_its_fields() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Common {
        id: u64,
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "type")]
    enum Event {
        Click {
            #[parso(flatten)]
            common: Common,
            x: u32,
        },
        Load(Common),
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    enum Plain {
        Click {
            #[parso(flatten)]
            common: Common,
            x: u32,
        },
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Flat {
        r#type: String,
        id: u64,
    }
    for event in [Event::Click { common: Common { id: 1 }, x: 2 }, Event::Load(Common { id: 3 })] {
        assert_eq!(read::<Event>(&write(&event).unwrap()).unwrap(), event);
    }
    let flat = read::<Flat>(&write(&Event::Load(Common { id: 3 })).unwrap()).unwrap();
    assert_eq!(flat, Flat { r#type: "Load".to_string(), id: 3 });
    let plain = Plain::Click { common: Common { id: 1 }, x: 2 };
    assert_eq!(read::<Plain>(&write(&plain).unwrap()).unwrap(), plain);
}

/// A flattened `Option` of a struct is `None` where none of its keys is
/// there and `Some` where they are; `None` writes none — before, an
/// `Option` had no fields to flatten (the review's j04).
#[test]
fn a_flattened_option_is_none_without_its_keys() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Db {
        host: String,
        port: u16,
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Service {
        name: String,
        #[parso(flatten)]
        db: Option<Db>,
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Named {
        name: String,
    }
    for db in [None, Some(Db { host: "h".to_string(), port: 5432 })] {
        let service = Service { name: "a".to_string(), db };
        assert_eq!(read::<Service>(&write(&service).unwrap()).unwrap(), service);
    }
    let bare = write(&Service { name: "a".to_string(), db: None }).unwrap();
    assert_eq!(read::<Named>(&bare).unwrap(), Named { name: "a".to_string() });
}

/// Under a `tag`, a `default` variant is what a map without the tag
/// reads as — before, `default` was refused on a variant (the review's
/// j25).
#[test]
fn a_map_without_the_tag_is_the_default_variant() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "type")]
    enum Listener {
        #[parso(default)]
        Http { address: String },
        Tls { address: String },
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Bare {
        address: String,
    }
    let bare = write(&Bare { address: "a".to_string() }).unwrap();
    assert_eq!(read::<Listener>(&bare).unwrap(), Listener::Http { address: "a".to_string() });
    let tls = Listener::Tls { address: "b".to_string() };
    assert_eq!(read::<Listener>(&write(&tls).unwrap()).unwrap(), tls);
}

/// `tag = "t", content = "c"`: the variant's name at one key and what
/// it holds at the other, in either order — before, `content` was not a
/// key the derive took (the review's j10).
#[test]
fn an_adjacently_tagged_enum_holds_its_value_beside_the_tag() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "t", content = "c")]
    enum Msg {
        Ping,
        Count(u32),
        Pair(u8, String),
        Move { x: i32, y: i32 },
    }
    for m in [Msg::Ping, Msg::Count(7), Msg::Pair(1, "a".to_string()), Msg::Move { x: -1, y: 2 }] {
        assert_eq!(read::<Msg>(&write(&m).unwrap()).unwrap(), m);
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct ContentFirst {
        c: u32,
        t: String,
    }
    let swapped = write(&ContentFirst { c: 9, t: "Count".to_string() }).unwrap();
    assert_eq!(read::<Msg>(&swapped).unwrap(), Msg::Count(9));
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct NoContent {
        t: String,
    }
    let e = read::<Msg>(&write(&NoContent { t: "Count".to_string() }).unwrap()).unwrap_err();
    assert!(e.to_string().contains("`c`"), "{e}");
}

/// An adjacently tagged enum's tag is the variant's `index` where it has
/// one, written and read as an integer (the review's j29).
#[test]
fn an_adjacent_tag_is_the_variant_index() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "t", content = "c")]
    enum Op {
        #[msgpack(index = 0)]
        Stop,
        #[msgpack(index = 7)]
        Push(i32),
    }
    for op in [Op::Stop, Op::Push(5)] {
        assert_eq!(read::<Op>(&write(&op).unwrap()).unwrap(), op);
    }
}

/// A struct flattens a map, which takes every key no field takes, and a
/// tagged enum, whose tag and fields stand among the struct's, the tag
/// before or after them — before, neither had fields to flatten (the
/// review's j05, j06).
#[test]
fn a_struct_flattens_a_map_and_a_tagged_enum() {
    use std::collections::BTreeMap;
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(tag = "kind")]
    enum Kind {
        A { a: u32 },
        B { b: u32, #[parso(default)] note: String },
        Plain,
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Job {
        name: String,
        #[parso(flatten)]
        kind: Kind,
        #[parso(flatten)]
        extra: BTreeMap<String, u32>,
    }
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Flat {
        name: String,
        b: u32,
        x: u32,
        kind: String,
    }
    for kind in [Kind::A { a: 1 }, Kind::B { b: 2, note: "n".to_string() }, Kind::Plain] {
        let job = Job { name: "j".to_string(), kind, extra: [("x".to_string(), 9)].into() };
        assert_eq!(read::<Job>(&write(&job).unwrap()).unwrap(), job);
    }
    // The tag after the variant's fields, and a key no field takes in the map.
    let flat = write(&Flat { name: "j".to_string(), b: 2, x: 7, kind: "B".to_string() }).unwrap();
    let job = Job { name: "j".to_string(), kind: Kind::B { b: 2, note: String::new() }, extra: [("x".to_string(), 7)].into() };
    assert_eq!(read::<Job>(&flat).unwrap(), job);
}

/// A tagged enum read from an array says the tag it wanted — before, the
/// message was cut at the backtick: ``expected a map with the tag ` ``.
#[test]
fn a_tagged_enum_from_an_array_names_its_tag() {
    #[derive(Debug, ReadMsgpack)]
    #[allow(dead_code)]
    #[parso(tag = "t")]
    enum Internal {
        A { n: u8 },
    }
    #[derive(Debug, ReadMsgpack)]
    #[allow(dead_code)]
    #[parso(tag = "t", content = "c")]
    enum Adjacent {
        A(u8),
    }
    let array = [0x91, 0x01];
    for (e, tag) in [(refusal::<Internal>(&array), "t"), (refusal::<Adjacent>(&array), "t"), (refusal::<Versioned>(&array), "v")] {
        assert!(e.contains(&format!("expected a map with the tag `{tag}`, found an array")), "{e}");
    }
}

/// A struct is read from a map, an array only under `array` — before,
/// any struct took its fields by place out of one and passed the items
/// after them over (the review's pb-B1, pb-B4).
#[test]
fn a_struct_is_read_from_an_array_only_under_array() {
    #[derive(Debug, PartialEq, ReadMsgpack)]
    struct Pt {
        x: u32,
        y: u32,
    }
    let array = write(&vec![7u32, 8, 9]).unwrap();
    // The parent read it as `Ok(Pt { x: 7, y: 8 })`, the 9 passed over.
    assert_eq!(refusal::<Pt>(&array), "expected a map, found an array at byte 0");
    // Under `array` the count is exact: a longer one is refused, where
    // before the items after the fields were passed over.
    #[derive(Debug, PartialEq, ReadMsgpack)]
    #[parso(array)]
    struct Placed {
        x: u32,
        y: u32,
    }
    assert_eq!(refusal::<Placed>(&array), "expected an array of 2 for `Placed`, found a longer one at byte 3");
}

/// A key an adjacently tagged enum's map does not take — neither its
/// tag nor its content — is refused under `deny_unknown`; before, it
/// was passed over and the map read as `Ok(Held::N(7))` (the review's
/// pc-G7).
#[test]
fn an_unknown_key_on_an_adjacent_enum_is_refused() {
    #[derive(Debug, PartialEq, ReadMsgpack)]
    #[parso(tag = "t", content = "c", deny_unknown)]
    enum Held {
        N(u32),
    }
    #[derive(WriteMsgpack)]
    struct Tagged {
        t: &'static str,
        c: u32,
        x: u32,
    }
    let bytes = write(&Tagged { t: "N", c: 7, x: 9 }).unwrap();
    assert!(read::<Held>(&bytes).is_err());
}

/// A field read by its place is skipped both ways (`skip`), and the places
/// after it move on both sides alike.
#[test]
fn a_field_by_place_is_skipped_both_ways() {
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(array)]
    struct S {
        a: u32,
        #[parso(skip)]
        b: u32,
        c: u32,
    }
    let bytes = write(&S { a: 1, b: 2, c: 3 }).unwrap();
    assert_eq!(bytes, [0x92, 0x01, 0x03]);
    assert_eq!(read::<S>(&bytes).unwrap(), S { a: 1, b: 0, c: 3 });
}

/// A sequence of `u8` is a byte string by its type (the wire break):
/// every spelling — `Vec<u8>`, `Cow<'_, [u8]>`, `[u8; N]`, `&[u8]`, a
/// `Box<[u8]>`, an `Option` of one, and a derived field of one with no
/// `bytes` key, which is gone — writes `c4 03 01 02 03`, the `bin8` of
/// the bytes `[1, 2, 3]`, and reads it back. Before, only the key made
/// one, every bare spelling an array of integers.
#[test]
fn a_sequence_of_bytes_is_a_byte_string_by_its_type() {
    use std::borrow::Cow;
    let bin: &[u8] = &[0xc4, 0x03, 0x01, 0x02, 0x03];
    assert_eq!(write(&vec![1u8, 2, 3]).unwrap(), bin);
    assert_eq!(write(&Cow::<[u8]>::Borrowed(&[1u8, 2, 3])).unwrap(), bin);
    assert_eq!(write(&[1u8, 2, 3]).unwrap(), bin);
    assert_eq!(write(&&[1u8, 2, 3][..]).unwrap(), bin);
    assert_eq!(write(&Box::<[u8]>::from(&[1u8, 2, 3][..])).unwrap(), bin);
    assert_eq!(write(&Some(vec![1u8, 2, 3])).unwrap(), bin);
    assert_eq!(write(&Option::<Vec<u8>>::None).unwrap(), b"\xc0");
    assert_eq!(read::<Vec<u8>>(bin).unwrap(), vec![1, 2, 3]);
    assert_eq!(read::<Cow<'_, [u8]>>(bin).unwrap(), Cow::Borrowed(&[1u8, 2, 3][..]));
    assert_eq!(read::<[u8; 3]>(bin).unwrap(), [1, 2, 3]);
    assert_eq!(read::<&[u8]>(bin).unwrap(), &[1u8, 2, 3][..]);
    assert_eq!(read::<Box<[u8]>>(bin).unwrap(), Box::<[u8]>::from(&[1u8, 2, 3][..]));
    assert_eq!(read::<Option<Vec<u8>>>(bin).unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(read::<Option<Vec<u8>>>(b"\xc0").unwrap(), None);
    // An array of integers is no longer one, and the `bytes` key is no
    // longer said: the type says it.
    assert_eq!(refusal::<Vec<u8>>(&[0x93, 0x01, 0x02, 0x03]), "expected bytes, found an array at byte 0");

    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    struct Blob<'a> {
        raw: &'a [u8],
        more: Vec<u8>,
        held: Cow<'a, [u8]>,
        three: [u8; 3],
        maybe: Option<Vec<u8>>,
    }
    let blob = Blob { raw: &[1, 2, 3], more: vec![4, 5], held: Cow::Borrowed(&[6]), three: [7, 8, 9], maybe: Some(vec![10]) };
    let bytes = write(&blob).unwrap();
    assert_eq!(
        bytes,
        [
            0x85, 0xa3, b'r', b'a', b'w', 0xc4, 0x03, 0x01, 0x02, 0x03,
            0xa4, b'm', b'o', b'r', b'e', 0xc4, 0x02, 0x04, 0x05,
            0xa4, b'h', b'e', b'l', b'd', 0xc4, 0x01, 0x06,
            0xa5, b't', b'h', b'r', b'e', b'e', 0xc4, 0x03, 0x07, 0x08, 0x09,
            0xa5, b'm', b'a', b'y', b'b', b'e', 0xc4, 0x01, 0x0a,
        ]
    );
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), blob);
    // A `None` is left out of a map, as every `None` is.
    let without = Blob { maybe: None, ..blob };
    let bytes = write(&without).unwrap();
    assert_eq!(bytes[0], 0x84);
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), without);

    // An untagged enum's order check goes by the kinds the types say:
    // a `Vec<u8>`'s are the bytes kind, an integer's the integer one.
    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(untagged)]
    enum Held {
        N(u64),
        B(Vec<u8>),
    }
    let held = write(&Held::B(vec![1, 2, 3])).unwrap();
    assert_eq!(held, bin);
    assert_eq!(read::<Held>(&held).unwrap(), Held::B(vec![1, 2, 3]));
    let n = write(&Held::N(7)).unwrap();
    assert_eq!(read::<Held>(&n).unwrap(), Held::N(7));
}

/// An untagged pair of text adapters of disjoint languages — a word of
/// `a`s and a word of `b`s, each read and written as its text — is
/// told apart by the second stage of the order check, the language of
/// text each reads against the other's: the first stage alone would
/// refuse them, the text kind being all they share. So the enum
/// compiles with no `allow_undecided` and round trips, the earlier
/// variant's parse refusing the later variant's text and the read
/// moving on to it.
#[test]
fn an_untagged_pair_of_disjoint_text_adapters_is_told_apart_by_what_they_read() {
    use parso_format::lang::Lang;
    use parso_msgpack::{Text, TextAdapter};

    /// A word of one letter, one or more of it: the language an adapter
    /// names, as the tables a `Lang` holds.
    const fn word(b: u8) -> ([u8; 256], [u16; 6], [bool; 3]) {
        let mut classes = [0u8; 256];
        classes[b as usize] = 1;
        // The start and the word's own state, each on the letter's class
        // to the word's.
        let mut trans = [0u16; 6];
        trans[3] = 2;
        trans[5] = 2;
        let mut accept = [false; 3];
        accept[2] = true;
        (classes, trans, accept)
    }
    const A: Lang = { const T: ([u8; 256], [u16; 6], [bool; 3]) = word(b'a'); Lang { classes: &T.0, trans: &T.1, width: 2, accept: &T.2, exact: true } };
    const B: Lang = { const T: ([u8; 256], [u16; 6], [bool; 3]) = word(b'b'); Lang { classes: &T.0, trans: &T.1, width: 2, accept: &T.2, exact: true } };

    /// A word of `a`s, read and written as its text.
    struct AWord;
    impl TextAdapter<String> for AWord {
        const LANG: Lang = A;
        fn parse(text: &str) -> Result<String, parso_msgpack::Error> {
            match !text.is_empty() && text.bytes().all(|b| b == b'a') {
                true => Ok(text.to_owned()),
                false => Err(parso_msgpack::Error::custom("a word of `a`s")),
            }
        }
        fn show(v: &String) -> impl std::fmt::Display {
            v
        }
    }

    /// A word of `b`s, likewise.
    struct BWord;
    impl TextAdapter<String> for BWord {
        const LANG: Lang = B;
        fn parse(text: &str) -> Result<String, parso_msgpack::Error> {
            match !text.is_empty() && text.bytes().all(|b| b == b'b') {
                true => Ok(text.to_owned()),
                false => Err(parso_msgpack::Error::custom("a word of `b`s")),
            }
        }
        fn show(v: &String) -> impl std::fmt::Display {
            v
        }
    }

    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(untagged)]
    enum Word {
        A(#[parso(as = Text<AWord>)] String),
        B(#[parso(as = Text<BWord>)] String),
    }
    let words = vec![Word::A("aaa".to_owned()), Word::B("bbb".to_owned())];
    let bytes = write(&words).unwrap();
    assert_eq!(read::<Vec<Word>>(&bytes).unwrap(), words);
    // A text no variant reads is refused as one that none of them does.
    assert_eq!(refusal::<Word>(&[0xa1, b'c']), "expected a value of one of `Word`'s variants, found one that none of them reads at byte 0");
}

/// A unit-variant enum's text is its names: `Keyword`'s `Read::TEXT`
/// is the trie of `auto` and `break`, exact, the derive emitting it — so
/// beside a text adapter's language, a number and `px`, the untagged
/// pair is told apart by name, where the keyword's text being every
/// text's (the trait's default, `Lang::ANY`) the parent refused it,
/// `may both read "0px"`. The enum compiles with no `allow_undecided` and
/// round trips, the earlier variant's read refusing `12px`; a text
/// neither reads is refused as one that none of them does.
#[test]
fn an_untagged_pair_of_a_unit_variant_enum_and_a_text_adapter_is_told_apart_by_name() {
    use parso_format::lang::Lang;
    use parso_msgpack::{Text, TextAdapter};

    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(rename_all = "lowercase")]
    enum Keyword {
        Auto,
        Break,
    }
    let text = <Keyword as Read<'_, Msgpack>>::TEXT;
    assert!(text.exact && text.has("auto") && text.has("break") && !text.has("12px") && !text.has(""));

    /// A number and `px`, and no more: the tables a `Lang` holds, by
    /// hand — five states (one dead), the digit, `p` and `x` as classes.
    const PX: Lang = {
        const fn px() -> ([u8; 256], [u16; 20], [bool; 5]) {
            let mut classes = [0u8; 256];
            let mut d = b'0';
            while d <= b'9' {
                classes[d as usize] = 1;
                d += 1;
            }
            classes[b'p' as usize] = 2;
            classes[b'x' as usize] = 3;
            let mut trans = [0u16; 20];
            trans[4 + 1] = 2;
            trans[8 + 1] = 2;
            trans[8 + 2] = 3;
            trans[12 + 3] = 4;
            let mut accept = [false; 5];
            accept[4] = true;
            (classes, trans, accept)
        }
        const T: ([u8; 256], [u16; 20], [bool; 5]) = px();
        Lang { classes: &T.0, trans: &T.1, width: 4, accept: &T.2, exact: true }
    };

    /// A number and `px`: the language by hand, a number taken of its
    /// text before `px`, the text written back.
    struct Px;
    impl TextAdapter<u32> for Px {
        const LANG: Lang = PX;
        fn parse(text: &str) -> Result<u32, parso_msgpack::Error> {
            text.strip_suffix("px").and_then(|n| n.parse().ok()).ok_or_else(|| parso_msgpack::Error::custom("a number and `px`"))
        }
        fn show(v: &u32) -> impl std::fmt::Display {
            format!("{v}px")
        }
    }

    #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
    #[parso(untagged)]
    enum Value {
        Auto(Keyword),
        Size(#[parso(as = Text<Px>)] u32),
    }
    let values = vec![Value::Auto(Keyword::Auto), Value::Size(12)];
    let bytes = write(&values).unwrap();
    assert_eq!(read::<Vec<Value>>(&bytes).unwrap(), values);
    assert_eq!(refusal::<Value>(b"12em"), "expected a value of one of `Value`'s variants, found one that none of them reads at byte 0");
}
