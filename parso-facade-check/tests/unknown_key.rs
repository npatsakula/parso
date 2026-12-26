//! A key `deny_unknown` refuses, drawn: the arrow under the key and not
//! its value, and the path said without the key it would repeat.

use parso::diagnostic::{Config, render};
use serde::{Deserialize, Serialize};

macro_rules! every {
    ($($item:item)*) => {$(
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[derive(parso::json::ReadJson, parso::json::WriteJson)]
        #[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        $item
    )*};
}

every! {
    #[parso(deny_unknown)]
    #[serde(deny_unknown_fields)]
    struct Db {
        port: i64,
    }

    struct Config0 {
        name: String,
        server: Db,
    }

    #[parso(deny_unknown)]
    #[serde(deny_unknown_fields)]
    struct Flat {
        name: String,
        #[parso(flatten, prefix = "db_")]
        #[serde(skip)]
        db: Db,
    }

    /// What is written for the binary formats: one key too many.
    struct Extra {
        port: i64,
        prot: i64,
    }

    struct Config1 {
        name: String,
        server: Extra,
    }
}


fn drawn(e: &parso::Error, src: &str) -> String {
    render(e, src, "in", &Config::ascii())
}

/// Where `key`, quoted, stands in `src`, the last time it does.
fn quoted(src: &str, key: &str) -> std::ops::Range<usize> {
    let at = src.rfind(&format!("\"{key}\"")).unwrap();
    at..at + key.len() + 2
}

/// JSON: the key, with its quotes, is what is drawn, and the path is
/// the one to the object it is in.
#[test]
fn json_draws_an_unknown_key_at_the_key() {
    let src = r#"{"name":"a","server":{"port":1,"prot":1}}"#;
    let e = parso::json::read::<Config0>(src).unwrap_err();
    assert_eq!(e.span(), Some(quoted(src, "prot")));
    assert_eq!(e.to_string(), "at `server`: unknown field `prot`, perhaps `port` (byte 31)");
    assert_eq!(
        drawn(&e, src),
        concat!(
            "Error[parso::unknown]: unknown field `prot`, perhaps `port`\n",
            "   ,-[in:1:32]\n",
            "   |\n",
            " 1 | {\"name\":\"a\",\"server\":{\"port\":1,\"prot\":1}}\n",
            "   |                                --^---\n",
            "   |                                  `-- unknown field\n",
            "   |\n",
            "   | Note: in `server`\n",
            "   | Help: did you mean `port`?\n",
            "---'\n",
        )
    );
    // At the top no path is said, the key's own name being the message's.
    let src = r#"{"port":1,"prot":1}"#;
    let e = parso::json::read::<Db>(src).unwrap_err();
    assert_eq!(e.span(), Some(quoted(src, "prot")));
    assert!(!drawn(&e, src).contains("Note"), "{}", drawn(&e, src));
    // A key past a flattened struct's, and one with an escape in it.
    let src = r#"{"name":"api","db_port":1,"db_prot":1}"#;
    let e = parso::json::read::<Flat>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (Some(quoted(src, "db_prot")), String::new()));
    let src = "{\"name\":\"a\",\"server\":{\"port\":1,\"pr\\u006ft\":1}}";
    let e = parso::json::read::<Config0>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (Some(quoted(src, "pr\\u006ft")), "server".to_string()));
}

/// TOML: the key as it stands in the line, bare, dotted or quoted.
#[test]
fn toml_draws_an_unknown_key_at_the_key() {
    let at = |src: &str, key: &str| {
        let at = src.rfind(key).unwrap();
        Some(at..at + key.len())
    };
    let src = "port = 1\nprot = 1\n";
    let e = parso::toml::read::<Db>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (at(src, "prot"), String::new()));
    let src = "name = \"a\"\n[server]\nport = 1\nprot = 1\n";
    let e = parso::toml::read::<Config0>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (at(src, "prot"), "server".to_string()));
    assert!(drawn(&e, src).contains(" 4 | prot = 1\n   | -^--\n"), "{}", drawn(&e, src));
    let src = "name = \"a\"\nserver.port = 1\nserver.\"prot\" = 1\n";
    let e = parso::toml::read::<Config0>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (at(src, "prot"), "server".to_string()));
    let src = "name = \"api\"\ndb_port = 1\ndb_prot = 1\n";
    let e = parso::toml::read::<Flat>(src).unwrap_err();
    assert_eq!((e.span(), e.path_said()), (at(src, "db_prot"), String::new()));
    // A key with an escape is made, and stands at its value.
    let src = "name = \"a\"\nserver.port = 1\nserver.\"pr\\u006ft\" = 1\n";
    let e = parso::toml::read::<Config0>(src).unwrap_err();
    assert_eq!(e.span(), Some(src.len() - 2..src.len() - 2));
}

/// The binary formats: the key's first byte, as before, and the path
/// to the map it is in, not the key again.
#[test]
fn binary_formats_draw_an_unknown_key_at_the_key() {
    let v = Config1 { name: "a".into(), server: Extra { port: 1, prot: 1 } };
    let starts = |b: &[u8], e: &parso::Error, skip: usize| {
        let at = e.span().unwrap().start + skip;
        assert_eq!(&b[at..at + 4], b"prot", "{e:?}");
        assert_eq!(e.path_said(), "server");
    };
    let b = parso::msgpack::write(&v).unwrap();
    starts(&b, &parso::msgpack::read::<Config0>(&b).unwrap_err(), 1);
    let b = parso::cbor::write(&v).unwrap();
    starts(&b, &parso::cbor::read::<Config0>(&b).unwrap_err(), 1);
    let b = parso::bson::write(&v).unwrap();
    starts(&b, &parso::bson::read::<Config0>(&b).unwrap_err(), 1);
}

/// A path that ends in the unknown key says it once, in the message.
#[test]
fn a_path_does_not_repeat_the_key() {
    let e = parso::Error::unknown(3, "field", "db_prot").in_field("db_prot").in_field("server");
    assert_eq!((e.path_text(), e.path_said()), ("server.db_prot".to_string(), "server".to_string()));
    assert_eq!(e.to_string(), "at `server`: unknown field `db_prot` (byte 3)");
    let e = parso::Error::unknown(3, "field", "db_prot").in_field("db_prot");
    assert_eq!(e.to_string(), "unknown field `db_prot` at byte 3");
    let e = parso::Error::unknown(3, "field", "x").in_field("y");
    assert_eq!(e.path_said(), "y");
}
