//! `TextAt` and the adapters that read one: a text read out of a value
//! with where it stood, so the error of a parse of the text is said
//! where in the document the byte it is about stands — the escape that
//! made the byte, where the string was written with one — and `Text<P>`
//! of a `TextAdapter`, read as `ReadAs` and composed through `Option`,
//! `Vec` and the maps, its error the placed one. Each format's rows are
//! held to the plan's prototype outputs `D/out/l1/e01_all_formats.txt`
//! and `e02_error_places.txt`: `source` of the text's byte gives the
//! span the example's placed error showed, the composed adapter's error
//! the message and span the example's did.

#![cfg(feature = "macros")]

// The adapter the rows read through, the plan's prototype `D/p-l1`: a
// third-party-style stamp parsed by a `parser!` grammar, its adapter
// naming `parso::format` alone — no format crate, no offsets.
#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
parso::parser! {
    pub stamp {
        ws = [' '];
        let d = ['0'..='9'];
        Year = d d d d;
        Two = d d;
        start stamp;
        rule stamp { y:Year "-" mo:Two "-" d:Two "T" h:Two ":" mi:Two ":" s:Two "Z" }
    }
}

/// A foreign crate's timestamp: knows nothing of parso.
#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    y: i32,
    mo: u8,
    d: u8,
    h: u8,
    mi: u8,
    s: u8,
}

#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
impl Stamp {
    /// `2026-11-{d}T10:00:00Z`.
    fn of(d: u8) -> Stamp {
        Stamp { y: 2026, mo: 11, d, h: 10, mi: 0, s: 0 }
    }
}

#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
impl std::fmt::Display for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", self.y, self.mo, self.d, self.h, self.mi, self.s)
    }
}

/// The adapter `Text<Rfc3339>` is of: the grammar's error, and its own
/// refusal at bytes of the text.
#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
struct Rfc3339;

#[cfg(any(feature = "json", feature = "toml", feature = "msgpack", feature = "cbor", feature = "bson", feature = "xml"))]
impl parso::format::TextAdapter<Stamp> for Rfc3339 {
    fn parse(text: &str) -> Result<Stamp, parso::error::Error> {
        let t = stamp::parse(text)?;
        let n = |x: &str| x.parse::<u32>().unwrap_or(0);
        if !(1..=12).contains(&n(t.mo)) {
            // a refusal of the adapter's own, at bytes of the text
            return Err(parso::error::Error::custom(format!("month {} is none", t.mo)).with_span(5..7));
        }
        Ok(Stamp { y: n(t.y) as i32, mo: n(t.mo) as u8, d: n(t.d) as u8, h: n(t.h) as u8, mi: n(t.mi) as u8, s: n(t.s) as u8 })
    }
    fn show(v: &Stamp) -> impl std::fmt::Display {
        v
    }
}

#[cfg(feature = "json")]
mod json {
    use crate::{Rfc3339, Stamp};
    use parso::json::{self, Got, Text, TextAt, WriteAs};
    use std::collections::BTreeMap;

    #[derive(json::ReadJson, Debug)]
    struct Ev<'i> {
        at: TextAt<'i>,
    }

    #[derive(json::ReadJson, Debug)]
    struct Deep<'i> {
        m: BTreeMap<String, Vec<Option<TextAt<'i>>>>,
    }

    /// The text's bad byte and a range of it, at where it stood.
    #[test]
    fn a_texts_byte_is_where_it_stood() {
        let rows = [
            // (the document, the text, its bytes asked of, where they stood)
            (r#"{"at":"2026-11-22X10:00:00Z"}"#, "2026-11-22X10:00:00Z", 10..10, 17..17),
            // Escapes before the bad char: the char is further on than its
            // text says, the escapes still on the way.
            (r#"{"at":"\u0032026\u002d11-22X10:00:00Z"}"#, "2026-11-22X10:00:00Z", 10..10, 27..27),
            (r#"{"at":"2026-11-22\u005810:00:00Z"}"#, "2026-11-22X10:00:00Z", 10..10, 17..17),
            // A surrogate pair before: the text's first byte, of the pair.
            (r#"{"at":"\ud83d\ude00 2026-11-22X10:00:00Z"}"#, "\u{1F600} 2026-11-22X10:00:00Z", 0..0, 7..7),
            // A range of the text, plain and escaped: the whole escape
            // where its byte stood.
            (r#"{"at":"2026-13-22T10:00:00Z"}"#, "2026-13-22T10:00:00Z", 5..7, 12..14),
            (r#"{"at":"2026-\u0031\u0033-22T10:00:00Z"}"#, "2026-13-22T10:00:00Z", 5..7, 12..24),
            // The end of a short text and of an empty one: where the text
            // ends, the closing quote and the one after the first.
            (r#"{"at":"2026-11-22T10:00"}"#, "2026-11-22T10:00", 16..16, 23..23),
            (r#"{"at":""}"#, "", 0..0, 7..7),
        ];
        for (doc, text, inner, at) in rows {
            let ev: Ev = json::read(doc).unwrap();
            assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text, at), "{doc}");
        }
        // In a map's Vec: the third string, its bad byte held as the rest.
        let doc = r#"{"m":{"a":["2026-11-22T10:00:00Z",null,"2026-11-22T10:0X:00Z"]}}"#;
        let deep: Deep = json::read(doc).unwrap();
        let text = &deep.m["a"][2].as_ref().unwrap().text;
        assert_eq!((text.as_ref(), deep.m["a"][2].as_ref().unwrap().source(14..14)), ("2026-11-22T10:0X:00Z", 54..54));
    }

    /// The composed adapter reads what the format reads of `Got` values,
    /// a map of `Vec`s of stamps, and its error is given the path the
    /// reader walks: the prototype's `m.a[2]` row, its span pinned.
    #[test]
    fn a_composed_adapter_reads_and_places_its_error() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(json::ReadJson, Debug)]
        struct Deep {
            m: Got<Adapted, Stamps>,
        }

        let good = r#"{"m":{"a":["2026-11-22T10:00:00Z",null]}}"#;
        let deep = json::read::<Deep>(good).unwrap();
        assert_eq!(deep.m.0, BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]));

        let doc = r#"{"m":{"a":["2026-11-22T10:00:00Z",null,"2026-11-22T10:0X:00Z"]}}"#;
        let e = json::read::<Deep>(doc).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(54..54), "at `m.a[2]`: syntax error at byte 54: expected '0'..='9', found `X`".to_string()));
    }

    /// A map of references writes: the adapter's, its keys borrowed as
    /// `&K`, and a `BTreeMap<&String, u8>` itself, the `TextKey` impl
    /// for `&T` writing the keys.
    #[test]
    fn a_map_of_references_writes() {
        let stamps = BTreeMap::from([("a".to_string(), Stamp::of(22))]);
        let mut out = String::new();
        <BTreeMap<String, Text<Rfc3339>> as WriteAs<json::Json, BTreeMap<String, Stamp>>>::write_as(&stamps, &mut out).unwrap();
        assert_eq!(out, r#"{"a":"2026-11-22T10:00:00Z"}"#);
        let nums = BTreeMap::from([("a".to_string(), 1u8), ("b".to_string(), 2u8)]);
        let by_ref: BTreeMap<&String, u8> = nums.iter().map(|(k, v)| (k, *v)).collect();
        assert_eq!(json::write(&by_ref).unwrap(), r#"{"a":1,"b":2}"#);
    }

    /// A derived field's adapter: `#[parso(as = A)]` reads and writes
    /// the field through `ReadAs` and `WriteAs`, the round trip the
    /// `Got` row makes and the error it places, `m.a[2]` — the
    /// prototype's e01 and e02 rows, now said by the derive.
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
        struct Deep {
            #[parso(as = Adapted)]
            m: Stamps,
        }

        let deep = Deep { m: BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]) };
        assert_eq!(json::read::<Deep>(&json::write(&deep).unwrap()).unwrap(), deep);

        let doc = r#"{"m":{"a":["2026-11-22T10:00:00Z",null,"2026-11-22T10:0X:00Z"]}}"#;
        let e = json::read::<Deep>(doc).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(54..54), "at `m.a[2]`: syntax error at byte 54: expected '0'..='9', found `X`".to_string()));
    }
}

#[cfg(feature = "toml")]
mod toml {
    use crate::{Rfc3339, Stamp};
    use parso::toml::{self, Got, Text, TextAt};
    use std::collections::BTreeMap;

    #[derive(toml::ReadToml, Debug)]
    struct Ev<'t> {
        at: TextAt<'t>,
    }

    /// The text's bad byte and a range of it, at where it stood: every
    /// kind of TOML string, the line a `"""` opens on not the text's.
    #[test]
    fn a_texts_byte_is_where_it_stood() {
        let rows = [
            ("at = \"2026-11-22X10:00:00Z\"\n", "2026-11-22X10:00:00Z", 10..10, 16..16),
            ("at = \"\\u0032026\\x2d11-22X10:00:00Z\"\n", "2026-11-22X10:00:00Z", 10..10, 24..24),
            ("at = \"\\U00000032026-11-22X10:00:00Z\"\n", "2026-11-22X10:00:00Z", 10..10, 25..25),
            ("at = '2026-11-22X10:00:00Z'\n", "2026-11-22X10:00:00Z", 10..10, 16..16),
            ("at = \"\"\"\n2026-11-22X10:00:00Z\"\"\"\n", "2026-11-22X10:00:00Z", 10..10, 19..19),
            ("at = \"\"\"\n\\u0032026-11-\\\n     22X10:00:00Z\"\"\"\n", "2026-11-22X10:00:00Z", 10..10, 31..31),
            ("at = \"\"\"\r\n\\u0032026-11-22X10:00:00Z\"\"\"\n", "2026-11-22X10:00:00Z", 10..10, 25..25),
            ("at = '''\n2026-11-22X10:00:00Z'''\n", "2026-11-22X10:00:00Z", 10..10, 19..19),
            ("at = \"2026-\\u0031\\u0033-22T10:00:00Z\"\n", "2026-13-22T10:00:00Z", 5..7, 11..23),
        ];
        for (text_of, text, inner, at) in rows {
            let doc = toml::Document::parse(text_of).unwrap();
            let ev: Ev = doc.read().unwrap();
            assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text, at), "{}", text_of.escape_debug());
        }
    }

    /// The composed adapter reads a table's map of `Vec`s of stamps, and
    /// its error is placed inside the escaped text: the prototype's
    /// `m.a[1]` row, its span pinned.
    #[test]
    fn a_composed_adapter_reads_and_places_its_error() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(toml::ReadToml, Debug)]
        struct Deep {
            m: Got<Adapted, Stamps>,
        }

        let good = "[m]\na = [\"2026-11-22T10:00:00Z\"]\n";
        let deep = toml::read::<Deep>(good).unwrap();
        assert_eq!(deep.m.0, BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22))])]));

        let doc = "[m]\na = [\"2026-11-22T10:00:00Z\", \"2026-11-2\\u0032T10:0X:00Z\"]\n";
        let e = toml::read::<Deep>(doc).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(53..53), "at `m.a[1]`: syntax error at byte 53: expected '0'..='9', found `X`".to_string()));
    }

    /// A derived field's adapter: `#[parso(as = A)]` reads and writes
    /// the field through `ReadAs` and `WriteAs`, the round trip the
    /// `Got` row makes — no `None` in TOML's array — and the error it
    /// places, `m.a[1]` (the prototype's e01 and e02 rows, now said by
    /// the derive).
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(Debug, PartialEq, toml::ReadToml, toml::WriteToml)]
        struct Deep {
            #[parso(as = Adapted)]
            m: Stamps,
        }

        let deep = Deep { m: BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22))])]) };
        assert_eq!(toml::read::<Deep>(&toml::write(&deep).unwrap()).unwrap(), deep);
        assert_eq!(toml::read::<Deep>("[m]\na = [\"2026-11-22T10:00:00Z\"]\n").unwrap(), deep);
    }
}

#[cfg(feature = "msgpack")]
mod msgpack {
    use crate::{Rfc3339, Stamp};
    use parso::msgpack::{self, Got, Text, TextAt};
    use std::collections::BTreeMap;

    #[derive(msgpack::ReadMsgpack, Debug)]
    struct Ev<'i> {
        at: TextAt<'i>,
    }

    #[derive(msgpack::WriteMsgpack)]
    struct Raw {
        at: String,
    }

    /// The text's bad byte and a range of it, at where it stood: the
    /// value whole, and one long enough for a `str16` header.
    #[test]
    fn a_texts_byte_is_where_it_stood() {
        let bad = "2026-11-22X10:00:00Z";
        for (text, inner, at) in [
            (bad.to_string(), 10..10, 15..15),
            (format!("{bad}{}", " ".repeat(300)), 10..10, 17..17),
            ("2026-13-22T10:00:00Z".to_string(), 5..7, 10..12),
        ] {
            let b = msgpack::write(&Raw { at: text.clone() }).unwrap();
            let ev: Ev = msgpack::read(&b).unwrap();
            assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text.as_str(), at));
        }
    }

    /// The composed adapter reads a map's `Vec`s of stamps out of the
    /// written map, and its error is placed at the text's bad byte: the
    /// prototype's `m[2]` row, its span pinned.
    #[test]
    fn a_composed_adapter_reads_and_places_its_error() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(msgpack::ReadMsgpack, Debug)]
        struct Deep {
            m: Got<Adapted, Stamps>,
        }

        #[derive(msgpack::WriteMsgpack)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let good = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None])]) };
        let deep = msgpack::read::<Deep>(&msgpack::write(&good).unwrap()).unwrap();
        assert_eq!(deep.m.0, BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]));

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = msgpack::read::<Deep>(&msgpack::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(44..44), "at `m[2]`: syntax error at byte 44: expected '0'..='9', found `X`".to_string()));
    }

    /// A derived field's adapter: `#[parso(as = A)]` reads and writes
    /// the field through `ReadAs` and `WriteAs`, the round trip the
    /// `Got` row makes and the error it places, `m[2]` (the
    /// prototype's e01 and e02 rows, now said by the derive).
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(Debug, PartialEq, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
        struct Deep {
            #[parso(as = Adapted)]
            m: Stamps,
        }

        let deep = Deep { m: BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]) };
        assert_eq!(msgpack::read::<Deep>(&msgpack::write(&deep).unwrap()).unwrap(), deep);

        #[derive(msgpack::WriteMsgpack)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = msgpack::read::<Deep>(&msgpack::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(44..44), "at `m[2]`: syntax error at byte 44: expected '0'..='9', found `X`".to_string()));
    }
}

#[cfg(feature = "cbor")]
mod cbor {
    use crate::{Rfc3339, Stamp};
    use parso::cbor::{self, Got, Text, TextAt};
    use std::collections::BTreeMap;

    #[derive(cbor::ReadCbor, Debug)]
    struct Ev<'i> {
        at: TextAt<'i>,
    }

    #[derive(cbor::WriteCbor)]
    struct Raw {
        at: String,
    }

    /// The text's bad byte and a range of it, at where it stood: the
    /// value whole, and one in chunks, its bytes past each header.
    #[test]
    fn a_texts_byte_is_where_it_stood() {
        let rows = [
            ("2026-11-22X10:00:00Z".to_string(), 10..10, 15..15),
            ("2026-13-22T10:00:00Z".to_string(), 5..7, 10..12),
        ];
        for (text, inner, at) in rows {
            let b = cbor::write(&Raw { at: text.clone() }).unwrap();
            let ev: Ev = cbor::read(&b).unwrap();
            assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text.as_str(), at));
        }
        // A string in chunks, the bad char in the second: past the
        // first, and the header of the second.
        let mut b = vec![0xa1, 0x62, b'a', b't', 0x7f, 0x65];
        b.extend(b"2026-");
        b.push(0x78);
        b.push(15);
        b.extend(b"11-22X10:00:00Z");
        b.push(0xff);
        let ev: Ev = cbor::read(&b).unwrap();
        assert_eq!((ev.at.text.as_ref(), ev.at.source(10..10)), ("2026-11-22X10:00:00Z", 18..18));
        // A range over two chunks: the header between is part of where.
        let mut b = vec![0xa1, 0x62, b'a', b't', 0x7f, 0x66];
        b.extend(b"2026-1");
        b.push(0x6e);
        b.extend(b"3-22T10:00:00Z");
        b.push(0xff);
        let ev: Ev = cbor::read(&b).unwrap();
        assert_eq!((ev.at.text.as_ref(), ev.at.source(5..7)), ("2026-13-22T10:00:00Z", 11..14));
    }

    /// The composed adapter reads a map's `Vec`s of stamps out of the
    /// written map, and its error is placed at the text's bad byte: the
    /// prototype's `m[2]` row, its span pinned.
    #[test]
    fn a_composed_adapter_reads_and_places_its_error() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(cbor::ReadCbor, Debug)]
        struct Deep {
            m: Got<Adapted, Stamps>,
        }

        #[derive(cbor::WriteCbor)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let good = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None])]) };
        let deep = cbor::read::<Deep>(&cbor::write(&good).unwrap()).unwrap();
        assert_eq!(deep.m.0, BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]));

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = cbor::read::<Deep>(&cbor::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(44..44), "at `m[2]`: syntax error at byte 44: expected '0'..='9', found `X`".to_string()));
    }

    /// A derived field's adapter: `#[parso(as = A)]` reads and writes
    /// the field through `ReadAs` and `WriteAs`, the round trip the
    /// `Got` row makes and the error it places, `m[2]` (the
    /// prototype's e01 and e02 rows, now said by the derive).
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(Debug, PartialEq, cbor::ReadCbor, cbor::WriteCbor)]
        struct Deep {
            #[parso(as = Adapted)]
            m: Stamps,
        }

        let deep = Deep { m: BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]) };
        assert_eq!(cbor::read::<Deep>(&cbor::write(&deep).unwrap()).unwrap(), deep);

        #[derive(cbor::WriteCbor)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = cbor::read::<Deep>(&cbor::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(44..44), "at `m[2]`: syntax error at byte 44: expected '0'..='9', found `X`".to_string()));
    }
}

#[cfg(feature = "bson")]
mod bson {
    use crate::{Rfc3339, Stamp};
    use parso::bson::{self, Got, Text, TextAt};
    use std::collections::BTreeMap;

    #[derive(bson::ReadBson, Debug)]
    struct Ev<'i> {
        at: TextAt<'i>,
    }

    #[derive(bson::WriteBson)]
    struct Raw {
        at: String,
    }

    /// The text's bad byte and a range of it, at where it stood.
    #[test]
    fn a_texts_byte_is_where_it_stood() {
        let rows = [
            ("2026-11-22X10:00:00Z".to_string(), 10..10, 22..22),
            ("2026-13-22T10:00:00Z".to_string(), 5..7, 17..19),
        ];
        for (text, inner, at) in rows {
            let b = bson::write(&Raw { at: text.clone() }).unwrap();
            let ev: Ev = bson::read(&b).unwrap();
            assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text.as_str(), at));
        }
    }

    /// The composed adapter reads a document's map of `Vec`s of stamps
    /// out of the written one, and its error is placed at the text's bad
    /// byte: the prototype's `m.a[2]` row, its span pinned.
    #[test]
    fn a_composed_adapter_reads_and_places_its_error() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(bson::ReadBson, Debug)]
        struct Deep {
            m: Got<Adapted, Stamps>,
        }

        #[derive(bson::WriteBson)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let good = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None])]) };
        let deep = bson::read::<Deep>(&bson::write(&good).unwrap()).unwrap();
        assert_eq!(deep.m.0, BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]));

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = bson::read::<Deep>(&bson::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(70..70), "at `m.a[2]`: syntax error at byte 70: expected '0'..='9', found `X`".to_string()));
    }

    /// A derived field's adapter: `#[parso(as = A)]` reads and writes
    /// the field through `ReadAs` and `WriteAs`, the round trip the
    /// `Got` row makes and the error it places, `m.a[2]` (the
    /// prototype's e01 and e02 rows, now said by the derive).
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        type Adapted = BTreeMap<String, Vec<Option<Text<Rfc3339>>>>;
        type Stamps = BTreeMap<String, Vec<Option<Stamp>>>;

        #[derive(Debug, PartialEq, bson::ReadBson, bson::WriteBson)]
        struct Deep {
            #[parso(as = Adapted)]
            m: Stamps,
        }

        let deep = Deep { m: BTreeMap::from([("a".to_string(), vec![Some(Stamp::of(22)), None])]) };
        assert_eq!(bson::read::<Deep>(&bson::write(&deep).unwrap()).unwrap(), deep);

        #[derive(bson::WriteBson)]
        struct RawDeep {
            m: BTreeMap<String, Vec<Option<String>>>,
        }

        let deep = RawDeep { m: BTreeMap::from([("a".to_string(), vec![Some("2026-11-22T10:00:00Z".to_string()), None, Some("2026-11-22T10:0X:00Z".to_string())])]) };
        let e = bson::read::<Deep>(&bson::write(&deep).unwrap()).unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(70..70), "at `m.a[2]`: syntax error at byte 70: expected '0'..='9', found `X`".to_string()));
    }
}

#[cfg(feature = "xml")]
mod xml {
    use crate::{Rfc3339, Stamp};
    use parso::xml::{self, Text, Xml};

    /// A field read and written through its adapter, on an attribute,
    /// the element's text and a text child — the same stamp through
    /// `Text<Rfc3339>` each way — the round trip the runtime `Got` rows
    /// make and the error each places at the byte of the document the
    /// byte it is about stood at: an attribute's value through
    /// references, the element's text through one, a child's in a CDATA
    /// section (the prototype's e03 rows, now said by the derive).
    #[test]
    fn a_derived_field_is_read_and_written_by_its_adapter() {
        #[derive(Debug, PartialEq, xml::ReadXml, xml::WriteXml)]
        struct E {
            #[xml(attr)]
            #[parso(as = Text<Rfc3339>)]
            at: Stamp,
            #[xml(text)]
            #[parso(as = Text<Rfc3339>)]
            when: Stamp,
            #[parso(as = Text<Rfc3339>)]
            made: Stamp,
        }

        let e = E { at: Stamp::of(22), when: Stamp::of(22), made: Stamp::of(22) };
        assert_eq!(xml::read::<E>(&xml::write(&e, "e").unwrap(), "e").unwrap(), e);

        // An attribute through references: `&#x32;` and `&#x30;` are
        // `2` and `0`, so the `X` of `2026-11-22X10:00:00Z` stands six
        // bytes past where the text says it is.
        let doc = r#"<e at="&#x32;&#x30;26-11-22X10:00:00Z"/>"#;
        let e = xml::read::<E>(doc, "e").unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(27..27), "at `e`: syntax error at byte 27: expected '-', '0'..=':', 'T' or 'Z', found `X`".to_string()));

        // The element's text, a run with a reference in it.
        let doc = r#"<e at="2026-11-22T10:00:00Z">2026&#45;11-22X10:00:00Z<made>2026-11-22T10:00:00Z</made></e>"#;
        let e = xml::read::<E>(doc, "e").unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(43..43), "at `e`: syntax error at byte 43: expected '-', '0'..=':', 'T' or 'Z', found `X`".to_string()));

        // A text child whose content is a CDATA section: verbatim, a
        // byte of the text a byte of the document, the grammar's error
        // one byte into the seconds as the JSON row's is.
        let doc = r#"<eve>2026-11-22T10:00:00Z<made><![CDATA[2026-11-22T10:0X:00Z]]></made></eve>"#;
        let e = xml::read::<E>(doc, "eve").unwrap_err();
        assert_eq!((e.span(), e.to_string()), (Some(54..54), "at `eve.made`: syntax error at byte 54: expected '0'..='9', found `X`".to_string()));

        // The end of a short text: at where the text ends, the markup
        // that follows it.
        let doc = r#"<e at="2026-11-22T10:00:00Z">2026-11-22T10:00<made>2026-11-22T10:00:00Z</made></e>"#;
        let e = xml::read::<E>(doc, "e").unwrap_err();
        assert_eq!((e.span(), e.message()), (Some(45..45), "expected ':', found end of input inside `stamp`".to_string()));
    }

    /// A streaming source holds no bytes of the document: the error at
    /// the attribute's name, or at the element's `<` — the child's own
    /// element for a child, the reader's own for the text.
    #[test]
    fn a_streaming_source_places_at_the_name_or_the_element() {
        #[derive(Debug, xml::ReadXml)]
        #[allow(dead_code, reason = "the rows read the errors, not the values")]
        struct E {
            #[xml(attr)]
            #[parso(as = Text<Rfc3339>)]
            at: Stamp,
            #[xml(text)]
            #[parso(as = Text<Rfc3339>)]
            when: Stamp,
            #[parso(as = Text<Rfc3339>)]
            made: Stamp,
        }

        let read = |doc: &str, root: &str| {
            parso::xml::Typed::new(Xml::new().events_reader(doc.as_bytes())).element::<E>(root)
        };
        let e = read(r#"<e at="&#x32;&#x30;26-11-22X10:00:00Z"/>"#, "e").unwrap_err();
        assert_eq!(e.span(), Some(3..3));
        let e = read(r#"<e at="2026-11-22T10:00:00Z">2026&#45;11-22X10:00:00Z<made>2026-11-22T10:00:00Z</made></e>"#, "e").unwrap_err();
        assert_eq!(e.span(), Some(0..0));
        let e = read(r#"<eve>2026-11-22T10:00:00Z<made><![CDATA[2026-11-22T10:0X:00Z]]></made></eve>"#, "eve").unwrap_err();
        assert_eq!(e.span(), Some(25..25));
    }
}
