//! The attributes deser has that the derives took last: `alias_all`,
//! `rename_all(read = …, write = …)`, `tag_alias`, `content_alias`,
//! `repr`, `expecting`; and `read_bound`, `write_bound` and `crate`,
//! which say how the impls are written.

#![cfg(all(feature = "json", feature = "msgpack"))]

use parso::{json, msgpack};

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
/// impl; `crate` names the format's crate as the emitted code reaches it.
#[test]
fn bounds_of_one_direction_and_the_crate() {
    #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
    #[parso(read_bound = "T: std::str::FromStr", write_bound = "T: std::fmt::Display")]
    struct Text<T> {
        #[parso(with = text)]
        v: T,
    }
    mod text {
        use parso::json::{Error, Read, Reader, Write};
        pub fn read<T: std::str::FromStr>(cur: &mut Reader<'_>) -> Result<T, Error> {
            let s = <String as Read<'_, parso::json::Json>>::read(cur)?;
            s.parse().map_err(|_| Error::custom("not parsed"))
        }
        pub fn write<T: std::fmt::Display>(v: &T, out: &mut String) -> Result<(), Error> {
            Write::<parso::json::Json>::write(&v.to_string(), out)
        }
    }
    let v: Text<u8> = json::read(r#"{"v":"7"}"#).unwrap();
    assert_eq!(json::write(&v).unwrap(), r#"{"v":"7"}"#);

    #[derive(Debug, PartialEq, again::json::ReadJson, again::json::WriteJson, msgpack::ReadMsgpack)]
    #[parso(crate = "crate::again::json")]
    #[msgpack(crate = "::parso::msgpack")]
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
