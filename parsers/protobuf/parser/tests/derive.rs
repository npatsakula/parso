//! The derives against `prost`'s: one struct under both, the same
//! bytes out and the same value back, and the same verdict on damage.

use parso_protobuf::{read, write, Fixed, ReadProto, Sint, WriteProto};
use parso_test_support::cases;
use prost::Message;
use proptest::prelude::*;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// A message both crates derive: `prost` by its attributes, this
/// crate by the fields' types, numbered in order.
#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Inner {
    #[prost(int64, tag = "1")]
    id: i64,
    #[prost(string, tag = "2")]
    name: String,
    #[prost(double, repeated, tag = "3")]
    weights: Vec<f64>,
}

#[derive(Clone, PartialEq, prost::Oneof, ReadProto, WriteProto)]
enum Choice {
    #[prost(string, tag = "30")]
    #[proto(key = 30)]
    Name(String),
    #[prost(uint64, tag = "31")]
    #[proto(key = 31)]
    Id(u64),
    #[prost(bool, tag = "2000")]
    #[proto(key = 2000)]
    Flag(bool),
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Shared {
    #[prost(int32, tag = "1")]
    #[parso(key = 1)]
    a: i32,
    #[prost(int64, tag = "2")]
    #[parso(key = 2)]
    b: i64,
    #[prost(uint32, tag = "3")]
    #[parso(key = 3)]
    c: u32,
    #[prost(uint64, tag = "4")]
    #[parso(key = 4)]
    d: u64,
    #[prost(bool, tag = "5")]
    #[parso(key = 5)]
    e: bool,
    #[prost(float, tag = "6")]
    #[parso(key = 6)]
    f: f32,
    #[prost(double, tag = "7")]
    #[parso(key = 7)]
    g: f64,
    #[prost(string, tag = "8")]
    #[parso(key = 8)]
    s: String,
    #[prost(bytes = "vec", tag = "9")]
    #[parso(key = 9)]
    blob: Vec<u8>,
    #[prost(int32, optional, tag = "10")]
    #[parso(key = 10)]
    maybe: Option<i32>,
    #[prost(string, optional, tag = "11")]
    #[parso(key = 11)]
    maybe_text: Option<String>,
    #[prost(int64, repeated, tag = "12")]
    #[parso(key = 12)]
    longs: Vec<i64>,
    #[prost(string, repeated, tag = "13")]
    #[parso(key = 13)]
    names: Vec<String>,
    #[prost(float, repeated, tag = "14")]
    #[parso(key = 14)]
    floats: Vec<f32>,
    #[prost(bool, repeated, tag = "15")]
    #[parso(key = 15)]
    bools: Vec<bool>,
    #[prost(bytes = "vec", repeated, tag = "16")]
    #[parso(key = 16)]
    blobs: Vec<Vec<u8>>,
    #[prost(message, optional, tag = "17")]
    #[parso(key = 17)]
    inner: Option<Inner>,
    #[prost(message, repeated, tag = "18")]
    #[parso(key = 18)]
    inners: Vec<Inner>,
    #[prost(btree_map = "string, int32", tag = "19")]
    #[parso(key = 19)]
    counts: BTreeMap<String, i32>,
    #[prost(btree_map = "uint32, message", tag = "20")]
    #[parso(key = 20)]
    by_id: BTreeMap<u32, Inner>,
    #[prost(oneof = "Choice", tags = "30, 31, 2000")]
    #[proto(oneof)]
    choice: Option<Choice>,
    #[prost(message, optional, boxed, tag = "70000")]
    #[parso(key = 70000)]
    next: Option<Box<Shared>>,
    #[prost(uint32, repeated, tag = "70001")]
    #[parso(key = 70001)]
    last: Vec<u32>,
}

/// A float both crates leave out or write alike: `prost` leaves a
/// negative zero out, which is not zero's bits and is written here.
fn float() -> impl Strategy<Value = f64> {
    prop_oneof![Just(0.0), (-1.0e12..1.0e12f64).prop_filter("zero by one sign", |f| *f != 0.0), Just(f64::INFINITY)]
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![Just(String::new()), "[a-z]{1,8}", "\\PC{0,24}", "[a-z ]{120,140}"]
}

fn blob() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..12)
}

/// Numbers on both sides of every width a varint is written in.
fn long() -> impl Strategy<Value = i64> {
    prop_oneof![Just(0), -3i64..300, any::<i32>().prop_map(i64::from), any::<i64>()]
}

fn inner() -> impl Strategy<Value = Inner> {
    (long(), text(), proptest::collection::vec(float(), 0..4)).prop_map(|(id, name, weights)| Inner { id, name, weights })
}

fn choice() -> impl Strategy<Value = Option<Choice>> {
    prop_oneof![
        Just(None),
        text().prop_map(|name| Some(Choice::Name(name))),
        any::<u64>().prop_map(|id| Some(Choice::Id(id))),
        any::<bool>().prop_map(|flag| Some(Choice::Flag(flag))),
    ]
}

fn flat() -> BoxedStrategy<Shared> {
    let numbers = (long(), long(), any::<u32>(), any::<u64>(), any::<bool>(), float(), float());
    let strings = (text(), blob(), proptest::option::of(long()), proptest::option::of(text()));
    let lists = (
        proptest::collection::vec(long(), 0..5),
        proptest::collection::vec(text(), 0..3),
        proptest::collection::vec(float(), 0..40),
        proptest::collection::vec(any::<bool>(), 0..5),
        proptest::collection::vec(blob(), 0..3),
    );
    let messages = (
        proptest::option::of(inner()),
        proptest::collection::vec(inner(), 0..3),
        proptest::collection::btree_map(text(), long(), 0..3),
        proptest::collection::btree_map(0u32..5, inner(), 0..3),
        choice(),
        proptest::collection::vec(any::<u32>(), 0..3),
    );
    (numbers, strings, lists, messages).prop_map(|(numbers, strings, lists, messages)| Shared {
        a: numbers.0 as i32,
        b: numbers.1,
        c: numbers.2,
        d: numbers.3,
        e: numbers.4,
        f: numbers.5 as f32,
        g: numbers.6,
        s: strings.0,
        blob: strings.1,
        maybe: strings.2.map(|n| n as i32),
        maybe_text: strings.3,
        longs: lists.0,
        names: lists.1,
        floats: lists.2.into_iter().map(|f| f as f32).collect(),
        bools: lists.3,
        blobs: lists.4,
        inner: messages.0,
        inners: messages.1,
        counts: messages.2.into_iter().map(|(name, n)| (name, n as i32)).collect(),
        by_id: messages.3,
        choice: messages.4,
        next: None,
        last: messages.5,
    }).boxed()
}

/// One in another, three deep at most.
fn shared() -> impl Strategy<Value = Shared> {
    (flat(), proptest::option::of((flat(), proptest::option::of(flat())))).prop_map(|(mut top, next)| {
        top.next = next.map(|(mut second, third)| {
            second.next = third.map(Box::new);
            Box::new(second)
        });
        top
    })
}

/// The numbers a Rust type doesn't say the writing of, and an enum:
/// two structs, `prost` having its attributes where this crate has
/// types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ReadProto, WriteProto)]
#[repr(i32)]
enum Color {
    Red = 0,
    Green = 1,
    Blue = 5,
    Dark = -2,
}

/// What `prost`'s getters of `TheirOdd` ask; `Default` is the derive's.
impl TryFrom<i32> for Color {
    type Error = i32;
    fn try_from(n: i32) -> Result<Color, i32> {
        match n {
            0 => Ok(Color::Red),
            1 => Ok(Color::Green),
            5 => Ok(Color::Blue),
            -2 => Ok(Color::Dark),
            _ => Err(n),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, ReadProto, WriteProto)]
struct Odd {
    #[parso(key = 1)]
    a: Sint<i32>,
    #[parso(key = 2)]
    b: Sint<i64>,
    #[parso(key = 3)]
    c: Fixed<u32>,
    #[parso(key = 4)]
    d: Fixed<u64>,
    #[parso(key = 5)]
    e: Fixed<i32>,
    #[parso(key = 6)]
    f: Fixed<i64>,
    #[parso(key = 7)]
    color: Color,
    #[parso(key = 8)]
    colors: Vec<Color>,
    #[parso(key = 9)]
    zigzags: Vec<Sint<i64>>,
    #[parso(key = 10)]
    fours: Vec<Fixed<u32>>,
    #[parso(key = 11)]
    maybe: Option<Color>,
    #[parso(key = 20)]
    small: Vec<Sint<i32>>,
    #[parso(key = 21)]
    eights: Vec<Fixed<i64>>,
}

#[derive(Clone, PartialEq, Message)]
struct TheirOdd {
    #[prost(sint32, tag = "1")]
    a: i32,
    #[prost(sint64, tag = "2")]
    b: i64,
    #[prost(fixed32, tag = "3")]
    c: u32,
    #[prost(fixed64, tag = "4")]
    d: u64,
    #[prost(sfixed32, tag = "5")]
    e: i32,
    #[prost(sfixed64, tag = "6")]
    f: i64,
    #[prost(enumeration = "Color", tag = "7")]
    color: i32,
    #[prost(enumeration = "Color", repeated, tag = "8")]
    colors: Vec<i32>,
    #[prost(sint64, repeated, tag = "9")]
    zigzags: Vec<i64>,
    #[prost(fixed32, repeated, tag = "10")]
    fours: Vec<u32>,
    #[prost(enumeration = "Color", optional, tag = "11")]
    maybe: Option<i32>,
    #[prost(sint32, repeated, tag = "20")]
    small: Vec<i32>,
    #[prost(sfixed64, repeated, tag = "21")]
    eights: Vec<i64>,
}

fn color() -> impl Strategy<Value = Color> {
    prop_oneof![Just(Color::Red), Just(Color::Green), Just(Color::Blue), Just(Color::Dark)]
}

fn odd() -> impl Strategy<Value = Odd> {
    let ones = (any::<i32>(), long(), any::<u32>(), any::<u64>(), any::<i32>(), any::<i64>(), color());
    let lists = (
        proptest::collection::vec(color(), 0..4),
        proptest::collection::vec(long(), 0..4),
        proptest::collection::vec(any::<u32>(), 0..4),
        proptest::option::of(color()),
        proptest::collection::vec(-70i32..70, 0..4),
        proptest::collection::vec(any::<i64>(), 0..4),
    );
    (ones, lists).prop_map(|(ones, lists)| Odd {
        a: Sint(ones.0),
        b: Sint(ones.1),
        c: Fixed(ones.2),
        d: Fixed(ones.3),
        e: Fixed(ones.4),
        f: Fixed(ones.5),
        color: ones.6,
        colors: lists.0,
        zigzags: lists.1.into_iter().map(Sint).collect(),
        fours: lists.2.into_iter().map(Fixed).collect(),
        maybe: lists.3,
        small: lists.4.into_iter().map(Sint).collect(),
        eights: lists.5.into_iter().map(Fixed).collect(),
    })
}

fn theirs(odd: &Odd) -> TheirOdd {
    TheirOdd {
        a: odd.a.0,
        b: odd.b.0,
        c: odd.c.0,
        d: odd.d.0,
        e: odd.e.0,
        f: odd.f.0,
        color: odd.color as i32,
        colors: odd.colors.iter().map(|color| *color as i32).collect(),
        zigzags: odd.zigzags.iter().map(|n| n.0).collect(),
        fours: odd.fours.iter().map(|n| n.0).collect(),
        maybe: odd.maybe.map(|color| color as i32),
        small: odd.small.iter().map(|n| n.0).collect(),
        eights: odd.eights.iter().map(|n| n.0).collect(),
    }
}

/// Text and bytes that borrow the input, a tuple, a map by a
/// borrowed key.
#[derive(Clone, Debug, Default, PartialEq, ReadProto, WriteProto)]
struct Borrowed<'a> {
    #[parso(key = 1)]
    name: &'a str,
    #[parso(key = 2)]
    blob: &'a [u8],
    #[parso(key = 5)]
    note: Cow<'a, str>,
    #[parso(key = 6)]
    names: Vec<&'a str>,
    #[parso(key = 7)]
    by_name: HashMap<&'a str, Sint<i64>>,
    #[parso(key = 8)]
    pair: Option<Pair>,
}

#[derive(Clone, Debug, Default, PartialEq, ReadProto, WriteProto)]
struct Pair(#[parso(key = 1)] u32, #[parso(key = 4)] String);

#[test]
fn fields_borrow_the_input_and_a_tuple_is_a_message() {
    let value = Borrowed {
        name: "ada",
        blob: &[0, 255],
        note: Cow::Borrowed("née Byron"),
        names: vec!["a", "", "c"],
        by_name: HashMap::from([("x", Sint(-1)), ("", Sint(0))]),
        pair: Some(Pair(7, "seven".into())),
    };
    let bytes = write(&value);
    assert_eq!(bytes[..10], [0x0A, 3, b'a', b'd', b'a', 0x12, 2, 0, 255, 0x2A]);
    let back = read::<Borrowed<'_>>(&bytes).unwrap();
    assert_eq!(back, value);
    assert!(matches!(back.note, Cow::Borrowed(_)));
    let within = |part: &[u8]| bytes.as_ptr_range().contains(&part.as_ptr());
    assert!(within(back.name.as_bytes()) && within(back.blob) && within(back.names[0].as_bytes()));
    // Nothing of it written is nothing, and nothing is read as it.
    assert_eq!(write(&Borrowed::default()), []);
    assert_eq!(read::<Borrowed<'_>>(&[]).unwrap(), Borrowed::default());
    // A number the struct has no field for is passed over, a group too.
    let mut more = vec![0x98, 0x06, 0x01, 0xA3, 0x06, 0x08, 0x01, 0xA4, 0x06];
    more.extend_from_slice(&bytes);
    assert_eq!(read::<Borrowed<'_>>(&more).unwrap(), value);
}

/// What a derived type refuses of an input, at its byte.
#[test]
fn the_refusals() {
    let refusal = |bytes: &[u8]| read::<Odd>(bytes).unwrap_err().to_string();
    // An enum's number that is no variant, alone and packed.
    assert_eq!(refusal(&[0x08, 0x02, 0x38, 0x09]), "at `color`: 9 does not fit `Color` (byte 2)");
    assert_eq!(refusal(&[0x42, 0x02, 0x01, 0x09]), "at `colors[1]`: 9 does not fit `Color` (byte 0)");
    assert_eq!(read::<Odd>(&[0x42, 0x02, 0x01, 0x05]).unwrap().colors, [Color::Green, Color::Blue]);
    // A field of another kind than its type's.
    assert_eq!(refusal(&[0x0A, 0x01, 0x00]), "at `a`: expected a varint field, found a field of bytes under a length (byte 0)");
    assert_eq!(refusal(&[0x18, 0x01]), "at `c`: expected a field of four bytes, found a varint field (byte 0)");
    // Numbers packed that end inside one.
    assert_eq!(refusal(&[0x52, 0x03, 1, 2, 3]), "at `fours[0]`: syntax error at byte 0: expected a number of its bytes, found a packed field that ends inside one");
    assert_eq!(refusal(&[0x4A, 0x01, 0x80]), "at `zigzags[0]`: syntax error at byte 0: expected a varint of at most ten bytes, found a packed field that ends inside one, or one longer");
    let refusal = |bytes: &[u8]| read::<Shared>(bytes).unwrap_err().to_string();
    // Text that is not, in a field, in a list, in a map's key.
    assert_eq!(refusal(&[0x42, 0x01, 0xFF]), "at `s`: syntax error at byte 0: expected UTF-8 text, found bytes that are not UTF-8");
    assert_eq!(refusal(&[0x08, 0x01, 0x6A, 0x01, 0xFF]), "at `names[0]`: syntax error at byte 2: expected UTF-8 text, found bytes that are not UTF-8");
    assert_eq!(refusal(&[0x9A, 0x01, 0x03, 0x0A, 0x01, 0xFF]), "at `counts`: syntax error at byte 3: expected UTF-8 text, found bytes that are not UTF-8");
    // A message that is no field of bytes, and one whose bytes are no fields.
    assert_eq!(refusal(&[0x88, 0x01, 0x01]), "at `inner`: expected a message, found a varint field (byte 0)");
    assert_eq!(refusal(&[0x8A, 0x01, 0x01, 0x0C]), "at `inner`: syntax error at byte 3: expected a field, found a group's end");
    assert_eq!(refusal(&[0x8A, 0x01, 0x02, 0x08, 0x80]), "at `inner`: expected any byte, found end of input (byte 3)");
    // A field of a `oneof` of another kind than its variant's.
    assert_eq!(refusal(&[0xF0, 0x01, 0x01]), "at `choice`: expected a field of bytes under a length, found a varint field (byte 0)");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_message_goes_both_ways(message in shared()) {
        let ours = write(&message);
        prop_assert_eq!(&ours, &message.encode_to_vec());
        prop_assert_eq!(&read::<Shared>(&ours).expect("reads"), &message);
        prop_assert_eq!(&Shared::decode(&ours[..]).expect("decodes"), &message);
    }

    #[test]
    fn the_other_numbers_and_an_enum_go_both_ways(odd in odd()) {
        let ours = write(&odd);
        prop_assert_eq!(&ours, &theirs(&odd).encode_to_vec());
        prop_assert_eq!(&read::<Odd>(&ours).expect("reads"), &odd);
    }

    /// Fields in any order, a list's numbers one a field, a field
    /// twice: what `prost` reads of it is what is read here.
    #[test]
    fn fields_as_they_come_are_read_as_prost_reads_them(
        messages in proptest::collection::vec(shared(), 1..3),
        order in any::<prop::sample::Index>(),
    ) {
        // Each message's fields apart, and all of them dealt out.
        let mut fields: Vec<Vec<u8>> = Vec::new();
        for message in &messages {
            let whole = write(message);
            let tree = read::<Vec<parso_protobuf::Field<'_>>>(&whole).expect("reads");
            fields.extend(tree.chunks(1).map(write));
        }
        let turn = order.index(fields.len());
        fields.rotate_left(turn);
        let bytes = fields.concat();
        let theirs = Shared::decode(&bytes[..]).expect("decodes");
        prop_assert_eq!(&read::<Shared>(&bytes).expect("reads"), &theirs);
    }

    #[test]
    fn damage_is_read_or_refused_as_prost_does(
        message in shared(),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = write(&message);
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
        let (ours, theirs) = (read::<Shared>(&bytes), Shared::decode(&bytes[..]));
        match (&ours, &theirs) {
            // As they print: a float damaged may be no number, which is not itself.
            (Ok(ours), Ok(theirs)) => prop_assert_eq!(format!("{ours:?}"), format!("{theirs:?}"), "{:02x?}", bytes),
            (Err(_), Err(_)) => {}
            _ => prop_assert!(false, "{:?} and {:?} of {:02x?}", ours, theirs, bytes),
        }
    }
}

/// An enum is a field of a message by the derive alone: it is `Default`
/// as its variant of 0, and was not, so a struct holding one did not
/// compile without `prost`'s derive beside.
#[test]
fn an_enum_is_default_as_its_zero_and_may_be_open() {
    #[derive(Clone, Copy, Debug, PartialEq, ReadProto, WriteProto)]
    enum Level {
        High = 2,
        Low = 0,
    }
    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    struct Job {
        level: Level,
        levels: Vec<Level>,
    }
    assert_eq!(Level::default(), Level::Low);
    let job = Job { level: Level::High, levels: vec![Level::Low, Level::High] };
    assert_eq!(read::<Job>(&write(&job)).unwrap(), job);
    assert_eq!(read::<Job>(&[]).unwrap(), Job { level: Level::Low, levels: vec![] });
    // With no variant of 0 the first is the default, as in proto2.
    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    enum Odd {
        Three = 3,
        Four,
    }
    assert_eq!(Odd::default(), Odd::Three);
    // A closed enum refuses a number it has no variant for; an open one
    // keeps it and writes it back.
    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    #[repr(i32)]
    enum Open {
        Low,
        High = 2,
        Unknown(i32),
    }
    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    struct Closed {
        level: Level,
    }
    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    struct Opened {
        level: Open,
        packed: Vec<Open>,
    }
    let seven = [0x08, 0x07, 0x12, 0x02, 0x07, 0x02];
    assert!(read::<Closed>(&seven[..2]).is_err());
    let opened = read::<Opened>(&seven).unwrap();
    assert_eq!(opened, Opened { level: Open::Unknown(7), packed: vec![Open::Unknown(7), Open::High] });
    assert_eq!(write(&opened), seven);
    assert_eq!(Open::default(), Open::Low);
    assert_eq!(write(&Opened { level: Open::Unknown(0), packed: vec![] }), []);
}

#[test]
fn map_merges_repeated_value_field_and_oneof_reports_field_path() {
    #[derive(Clone, Debug, Default, PartialEq, ReadProto, WriteProto)]
    struct Inner {
        #[parso(key = 1)]
        a: u32,
        #[parso(key = 2)]
        b: u32,
    }
    #[derive(Debug, Default, PartialEq, ReadProto, WriteProto)]
    struct Holder {
        #[parso(key = 1)]
        items: HashMap<u32, Inner>,
    }
    // Map entry: field 1 = key 7, field 2 = {1: 10}, field 2 = {2: 20} (must merge both!).
    let entry = [
        0x08, 0x07, // key = 7
        0x12, 0x02, 0x08, 0x0a, // value = {a: 10}
        0x12, 0x02, 0x10, 0x14, // value = {b: 20}
    ];
    let msg = [&[0x0a, entry.len() as u8][..], &entry].concat();
    let h: Holder = read(&msg).unwrap();
    assert_eq!(h.items.get(&7), Some(&Inner { a: 10, b: 20 }));

    #[derive(Debug, PartialEq, ReadProto)]
    enum Choice {
        #[proto(key = 3)]
        Num(u32),
    }
    #[derive(Debug, Default, PartialEq, ReadProto)]
    struct WithOneof {
        #[proto(oneof)]
        pick: Option<Choice>,
    }
    // Field 3 with wrong wire type (fixed32 instead of varint).
    let bad = [0x1d, 0x01, 0x02, 0x03, 0x04];
    let e = read::<WithOneof>(&bad).unwrap_err();
    assert_eq!(e.path_text(), "pick", "{e}");
}

#[test]
fn regression_group_depth_limit_and_generic_proto_derive() {
    use parso_protobuf::{Field, Read, Reader, Write};

    // Deeply nested proto2 groups respect Reader depth limit.
    let depth = 4usize;
    let mut bytes = Vec::new();
    for _ in 0..=depth {
        bytes.push((1 << 3) | 3); // field 1, start group
    }
    for _ in 0..=depth {
        bytes.push((1 << 3) | 4); // field 1, end group
    }
    let mut cur = Reader::new(&bytes);
    cur.lexer_mut().set_max_depth(depth);
    let err = Vec::<Field>::read(&mut cur).unwrap_err();
    assert!(matches!(err.kind(), parso_protobuf::ErrorKind::Limit { .. }), "{err}");

    #[derive(Debug, Default, PartialEq, ReadProto, WriteProto)]
    struct Boxed<T> {
        #[parso(key = 1)]
        val: T,
    }
    let b = Boxed { val: 99u32 };
    let out = write(&b);
    assert_eq!(read::<Boxed<u32>>(&out).unwrap(), b);

    #[derive(Debug, PartialEq, ReadProto, WriteProto)]
    enum GenOneof<T> {
        #[proto(key = 1)]
        Val(T),
    }
    #[derive(Debug, Default, PartialEq, ReadProto, WriteProto)]
    struct Holder<T> {
        #[proto(oneof)]
        pick: Option<GenOneof<T>>,
    }
    let h = Holder { pick: Some(GenOneof::Val(7u32)) };
    let mut buf = Vec::new();
    h.write(&mut buf).unwrap();
    assert_eq!(read::<Holder<u32>>(&buf).unwrap(), h);
}
