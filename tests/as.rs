//! `TextAt`: a text read out of a value with where it stood, so the
//! error of a parse of the text is said where in the document the byte
//! it is about stands — the escape that made the byte, where the string
//! was written with one. Each format's rows are held to the plan's
//! prototype output `D/out/l1/e02_error_places.txt`: `source` of the
//! text's byte gives the span the example's placed error showed.

#[cfg(feature = "json")]
mod json {
    use parso::json::{self, TextAt};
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
}

#[cfg(feature = "toml")]
mod toml {
    use parso::toml::{self, TextAt};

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
}

#[cfg(feature = "msgpack")]
mod msgpack {
    use parso::msgpack::{self, TextAt};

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
}

#[cfg(feature = "cbor")]
mod cbor {
    use parso::cbor::{self, TextAt};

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
}

#[cfg(feature = "bson")]
mod bson {
    use parso::bson::{self, TextAt};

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
}
