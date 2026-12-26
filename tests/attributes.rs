//! The attributes deser has that the derives took last: `alias_all`,
//! `rename_all(read = …, write = …)`, `tag_alias`, `content_alias`,
//! `repr`, `expecting`; and `read_bound`, `write_bound` and `crate`,
//! which say how the impls are written — as a type's lifetimes do,
//! two of them and a `'static`.

#![cfg(all(feature = "json", feature = "msgpack"))]

use parso::{json, msgpack};
use std::marker::PhantomData;

/// `alias_all` reads every field also by its name in a second
/// convention; the write keeps the first.
#[test]
fn alias_all_reads_a_second_spelling() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(alias_all = "camelCase")]
    struct User {
        user_id: u32,
        #[parso(alias = "mail")]
        e_mail: String,
    }
    let want = User { user_id: 1, e_mail: "a".into() };
    assert_eq!(json::read::<User>(r#"{"userId":1,"eMail":"a"}"#).unwrap(), want);
    assert_eq!(json::read::<User>(r#"{"user_id":1,"mail":"a"}"#).unwrap(), want);
    assert_eq!(json::write(&want).unwrap(), r#"{"user_id":1,"e_mail":"a"}"#);

    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    #[parso(rename_all = "snake_case", alias_all = "kebab-case")]
    enum Mode {
        ReadOnly,
        #[parso(alias_all = "camelCase")]
        ReadWrite { max_size: u32 },
    }
    assert_eq!(json::read::<Mode>(r#""read-only""#).unwrap(), Mode::ReadOnly);
    assert_eq!(json::read::<Mode>(r#"{"read-write":{"maxSize":2}}"#).unwrap(), Mode::ReadWrite { max_size: 2 });
    assert_eq!(json::write(&Mode::ReadWrite { max_size: 2 }).unwrap(), r#"{"read_write":{"max_size":2}}"#);
}

/// `rename_all(read = …, write = …)` reads by one convention and writes
/// by another; a `name` is both.
#[test]
fn a_convention_each_way() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(rename_all(read = "kebab-case", write = "camelCase"))]
    struct Cfg {
        user_id: u32,
        #[parso(name = "TTL")]
        time_to_live: u32,
    }
    let v = json::read::<Cfg>(r#"{"user-id":1,"TTL":2}"#).unwrap();
    assert_eq!(v, Cfg { user_id: 1, time_to_live: 2 });
    assert_eq!(json::write(&v).unwrap(), r#"{"userId":1,"TTL":2}"#);
    assert!(json::read::<Cfg>(r#"{"userId":1,"TTL":2}"#).is_err());

    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    #[parso(rename_all(write = "UPPERCASE"), rename_all_fields(read = "camelCase"))]
    enum Op {
        Put { max_len: u32 },
    }
    let op = json::read::<Op>(r#"{"Put":{"maxLen":3}}"#).unwrap();
    assert_eq!(json::write(&op).unwrap(), r#"{"PUT":{"max_len":3}}"#);
}

/// `tag_alias` and `content_alias` are more keys the tag and the content
/// are read by; each is written by its own.
#[test]
fn a_tag_and_a_content_read_by_their_aliases() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(tag = "type", tag_alias = "kind", tag_alias = "t")]
    enum Shape {
        Dot { x: i32 },
    }
    let dot = Shape::Dot { x: 1 };
    for text in [r#"{"type":"Dot","x":1}"#, r#"{"x":1,"kind":"Dot"}"#, r#"{"t":"Dot","x":1}"#, r#"{"kind":"Dot","x":1}"#] {
        assert_eq!(json::read::<Shape>(text).unwrap(), dot, "{text}");
    }
    assert_eq!(json::write(&dot).unwrap(), r#"{"type":"Dot","x":1}"#);
    #[derive(msgpack::WriteMsgpack)]
    struct Kinded<'a> {
        x: i32,
        kind: &'a str,
    }
    assert_eq!(msgpack::read::<Shape>(&msgpack::write(&Kinded { x: 1, kind: "Dot" }).unwrap()).unwrap(), dot);

    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(tag = "t", content = "c", tag_alias = "type", content_alias = "value")]
    enum Msg {
        Num(u32),
    }
    assert_eq!(json::read::<Msg>(r#"{"value":7,"type":"Num"}"#).unwrap(), Msg::Num(7));
    assert_eq!(json::write(&Msg::Num(7)).unwrap(), r#"{"t":"Num","c":7}"#);
    #[derive(msgpack::WriteMsgpack)]
    struct Other<'a> {
        r#type: &'a str,
        value: u32,
    }
    let bytes = msgpack::write(&Other { r#type: "Num", value: 7 }).unwrap();
    assert_eq!(msgpack::read::<Msg>(&bytes).unwrap(), Msg::Num(7));

    /// The tag held in a struct beside its fields, by an alias.
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    struct Holder {
        id: u32,
        #[parso(flatten)]
        shape: Shape,
    }
    assert_eq!(json::read::<Holder>(r#"{"x":1,"id":2,"kind":"Dot"}"#).unwrap(), Holder { id: 2, shape: dot });
}

mod again {
    pub use parso::json;
}

/// `read_bound` and `write_bound` replace the inferred bounds of one
/// impl; `crate`, in the format's own namespace, names the format's
/// crate as the emitted code reaches it. The field is read and written
/// by its adapter, `as = Parsed`: any `FromStr` and `Display` type as
/// its text — before, the adapter was a `with` module of two functions.
#[test]
fn bounds_of_one_direction_and_the_crate() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    #[parso(
        read_bound = "T: std::str::FromStr<Err: std::fmt::Display> + std::fmt::Display",
        write_bound = "T: std::str::FromStr<Err: std::fmt::Display> + std::fmt::Display"
    )]
    struct Text<T> {
        #[parso(as = parso::json::Parsed)]
        v: T,
    }
    let v: Text<u8> = json::read(r#"{"v":"7"}"#).unwrap();
    assert_eq!(json::write(&v).unwrap(), r#"{"v":"7"}"#);

    #[derive(Debug, PartialEq, again::json::ReadJson, again::json::WriteJson, msgpack::ReadMsgpack)]
    #[json(crate = "crate::again::json")]
    struct Via {
        a: u32,
    }
    assert_eq!(json::read::<Via>(&json::write(&Via { a: 1 }).unwrap()).unwrap(), Via { a: 1 });
}

/// `repr`: an enum of unit variants is its discriminant.
#[test]
fn an_enum_by_its_discriminant() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(repr)]
    #[repr(u8)]
    enum Level {
        Low = 1,
        High = 10,
        Top,
    }
    assert_eq!(json::write(&vec![Level::Low, Level::High, Level::Top]).unwrap(), "[1,10,11]");
    assert_eq!(json::read::<Vec<Level>>("[11,1]").unwrap(), vec![Level::Top, Level::Low]);
    assert_eq!(msgpack::read::<Level>(&msgpack::write(&Level::High).unwrap()).unwrap(), Level::High);
    assert_eq!(msgpack::write(&Level::High).unwrap(), [10]);
    let e = json::read::<Level>("2").unwrap_err();
    assert_eq!(e.to_string(), "2 is the discriminant of no variant of `Level` at byte 0");
}

/// `expecting` says what the type is where the value is of a kind it
/// does not read; an error inside the value is as it was.
#[test]
fn an_error_says_what_was_expecting() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    #[parso(expecting = "a point, {x, y}")]
    struct Point {
        x: i32,
        y: i32,
    }
    let e = json::read::<Point>("[1, 2]").unwrap_err();
    assert!(e.to_string().starts_with("expected a point, {x, y}, found"), "{e}");
    let e = json::read::<Point>(r#"{"x":1,"y":"no"}"#).unwrap_err();
    assert!(e.to_string().contains("at `y`: expected a number"), "{e}");
    let e = msgpack::read::<Point>(&msgpack::write(&"text").unwrap()).unwrap_err();
    assert!(e.to_string().starts_with("expected a point, {x, y}, found"), "{e}");
}

/// A type's lifetimes, as its impls say them. A lifetime a field names
/// is the input's own: `Two<'a, 'b> { a: &'a str, b: &'b str }` reads
/// with both from the one input, `impl<'i: 'a + 'b, 'a: 'i, 'b: 'i>
/// Read<'i, Json> for Two<'a, 'b>` — before, the header declared
/// neither and the derive was `E0261`. A lifetime no field names is
/// `PhantomData`'s, bound by the input's alone (`'b: 'i`), so a
/// `Marks<'static, 'static>` reads from an input that is not `'static`.
#[test]
fn two_lifetimes_borrow_the_input_and_one_no_field_names_is_free() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
    struct Two<'a, 'b> {
        a: &'a str,
        b: &'b str,
    }
    let want = Two { a: "x", b: "y" };
    assert_eq!(json::read::<Two>(r#"{"b":"y","a":"x"}"#).unwrap(), want);
    assert_eq!(json::write(&want).unwrap(), r#"{"a":"x","b":"y"}"#);
    assert_eq!(msgpack::read::<Two>(&msgpack::write(&want).unwrap()).unwrap(), want);

    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    enum Either<'a, 'b> {
        A(&'a str),
        B { b: &'b str },
    }
    assert_eq!(json::read::<Either>(r#"{"B":{"b":"y"}}"#).unwrap(), Either::B { b: "y" });
    assert_eq!(json::write(&Either::A("x")).unwrap(), r#"{"A":"x"}"#);

    // A flattened field of a lifetime of its own reads as the input's too.
    #[derive(json::ReadJson)]
    struct Inner<'a> {
        b: &'a str,
    }
    #[derive(json::ReadJson)]
    struct Outer<'a, 'b> {
        a: &'a str,
        #[parso(flatten)]
        f: Inner<'b>,
    }
    let v: Outer = json::read(r#"{"a":"x","b":"y"}"#).unwrap();
    assert_eq!((v.a, v.f.b), ("x", "y"));

    // A lifetime no field names, beside one a field does.
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    struct Mixed<'a, 'b, T>
    where
        T: Clone,
    {
        a: &'a str,
        #[parso(skip)]
        b: PhantomData<&'b ()>,
        t: Vec<T>,
    }
    let v: Mixed<u8> = json::read(r#"{"a":"x","t":[1,2]}"#).unwrap();
    assert_eq!(v, Mixed { a: "x", b: PhantomData, t: vec![1, 2] });
    assert_eq!(json::write(&v).unwrap(), r#"{"a":"x","t":[1,2]}"#);

    // Two no field names: `'static` arguments, read from an input that
    // is not — `'static: 'i` holds where `'i: 'static` would not.
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    struct Marks<'a, 'b> {
        n: u8,
        #[parso(skip)]
        a: PhantomData<(&'a (), &'b ())>,
    }
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    struct Holder {
        m: Marks<'static, 'static>,
    }
    let input = String::from(r#"{"m":{"n":1}}"#);
    let v: Holder = json::read(&input).unwrap();
    assert_eq!(v, Holder { m: Marks { n: 1, a: PhantomData } });
    assert_eq!(json::write(&v).unwrap(), r#"{"m":{"n":1}}"#);
    let m: Marks<'static, 'static> = json::read(r#"{"n":2}"#).unwrap();
    assert_eq!(m, Marks { n: 2, a: PhantomData });
}
