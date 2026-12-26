//! One wrong field, five formats, one error: the same struct read from
//! JSON, TOML, MessagePack, CBOR and BSON that has the same thing wrong
//! in the same place says the same kind of error at the same path.

use parso::error::{ErrorKind, Segment};

/// A struct deriving the read and write of all five formats.
macro_rules! five {
    ($($item:item)*) => {$(
        #[derive(Debug, PartialEq)]
        #[derive(parso::json::ReadJson, parso::json::WriteJson)]
        #[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        $item
    )*};
}

five! {
    pub struct Server { pub host: String, pub port: u16 }
    pub struct Config { pub servers: Vec<Server> }

    // What is written: a port too wide for a `u16`, a port that is text,
    // a server with no host.
    pub struct Wide { pub host: String, pub port: u32 }
    pub struct WideConfig { pub servers: Vec<Wide> }
    pub struct Named { pub host: String, pub port: String }
    pub struct NamedConfig { pub servers: Vec<Named> }
    pub struct Hostless { pub port: u16 }
    pub struct HostlessConfig { pub servers: Vec<Hostless> }
}

/// The kind and the path each format's read of `Config` gives, the
/// format's name with them.
macro_rules! each {
    ($doc:expr) => {{
        let doc = $doc;
        let json = parso::json::write(&doc).unwrap();
        let toml = parso::toml::write(&doc).unwrap();
        let msgpack = parso::msgpack::write(&doc).unwrap();
        let cbor = parso::cbor::write(&doc).unwrap();
        let bson = parso::bson::write(&doc).unwrap();
        vec![
            ("json", parso::json::read::<Config>(&json).unwrap_err()),
            ("toml", parso::toml::read::<Config>(&toml).unwrap_err()),
            ("msgpack", parso::msgpack::read::<Config>(&msgpack).unwrap_err()),
            ("cbor", parso::cbor::read::<Config>(&cbor).unwrap_err()),
            ("bson", parso::bson::read::<Config>(&bson).unwrap_err()),
        ]
    }};
}

fn servers<T>(third: T, good: impl Fn() -> T) -> Vec<T> {
    vec![good(), good(), third]
}

fn field(name: &'static str) -> Segment {
    Segment::Field(name.into())
}

#[test]
fn a_number_that_does_not_fit_is_a_range_error_at_its_field() {
    let wide = |port| Wide { host: "a".into(), port };
    let errors = each!(WideConfig { servers: servers(wide(70000), || wide(80)) });
    for (format, e) in errors {
        let ErrorKind::Range { value, target } = e.kind() else { panic!("{format}: {e:?}") };
        assert_eq!((value.as_str(), &**target), ("70000", "u16"), "{format}: {e}");
        assert_eq!(e.path(), [field("servers"), Segment::Index(2), field("port")], "{format}: {e}");
        assert!(e.to_string().starts_with("at `servers[2].port`: 70000 does not fit u16"), "{format}: {e}");
    }
}

#[test]
fn a_value_of_another_kind_is_a_type_error_at_its_field() {
    // Every port is text, so the first server is the one refused.
    let named = |port: &str| Named { host: "a".into(), port: port.into() };
    let errors = each!(NamedConfig { servers: servers(named("http"), || named("80")) });
    for (format, e) in errors {
        assert!(matches!(e.kind(), ErrorKind::Type { .. }), "{format}: {e:?}");
        assert_eq!(e.path(), [field("servers"), Segment::Index(0), field("port")], "{format}: {e}");
    }
}

#[test]
fn an_absent_field_is_missing_in_the_struct_it_belongs_to() {
    let errors = each!(HostlessConfig { servers: servers(Hostless { port: 1 }, || Hostless { port: 2 }) });
    for (format, e) in errors {
        assert_eq!(e.kind(), &ErrorKind::Missing { field: "host".into() }, "{format}: {e}");
        assert_eq!(e.path(), [field("servers"), Segment::Index(0)], "{format}: {e}");
        assert!(e.message().contains("`host`"), "{format}: {e}");
    }
}

#[test]
fn an_error_says_its_line_and_column_and_shows_them() {
    let wide = |port| Wide { host: "a".into(), port };
    let toml = parso::toml::write(&WideConfig { servers: servers(wide(70000), || wide(80)) }).unwrap();
    let e = parso::toml::read::<Config>(&toml).unwrap_err();
    let at = e.line_col(toml.as_bytes()).unwrap();
    let line = toml.lines().nth(at.line - 1).unwrap();
    assert_eq!(&line[at.utf8..at.utf8 + 5], "70000", "{toml}");
    let shown = e.render(toml.as_bytes());
    assert!(shown.contains(&format!("[input:{}:{}]", at.line, at.column)), "{shown}");
    assert!(shown.contains(&format!(" {} | {line}", at.line)), "{shown}");
}

// docs/errors.md, as it says: a grammar of calc, as examples/calc.rs has it.

#[derive(Debug, parso::json::ReadJson)]
#[allow(dead_code)]
pub struct DocServer { pub host: String, pub port: u16 }
#[derive(Debug, parso::json::ReadJson)]
#[allow(dead_code)]
pub struct DocConfig { pub servers: Vec<DocServer> }

parso::parser! {
    calc {
        ws  = [' ' '\t' '\n'];
        Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
        label Num = "a number";
        start expr;
        rule expr {
            expr "+" term = "add",
            expr "-" term = "sub",
            term          = "term",
        }
        rule term {
            term "*" atom = "mul",
            term "/" atom = "div",
            atom          = "atom",
        }
        rule atom {
            Num          = "num",
            "(" expr ")" = "paren",
            "-" atom     = "neg",
        }
    }
}

/// A grammar's error says the rules it was in, innermost first, as
/// docs/errors.md has it.
#[test]
fn a_grammar_says_the_rules_it_was_parsing() {
    let e = calc::parse("2 * (3 + )").unwrap_err();
    assert_eq!(
        e.to_string(),
        "syntax error at byte 9: expected `term`, found `)` while parsing `add` (`expr`) in `atom` in `term`"
    );
    let ErrorKind::Syntax { contexts, .. } = e.kind() else { panic!("{e}") };
    assert_eq!(contexts.iter().map(|c| (&*c.rule, c.at)).collect::<Vec<_>>(), [("expr", Some(5)), ("atom", Some(4)), ("term", Some(0))]);
}

/// docs/errors.md's examples, as it says them.
#[test]
fn the_docs_say_what_the_errors_say() {
    use parso::diagnostic::{render, Config};
    let text = r#"{"servers": [{"host": "a", "port": 80}, {"host": "b", "port": 70000}]}"#;
    let e = parso::json::read::<DocConfig>(text).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Range { value, target } if value == "70000" && target == "u16"));
    assert_eq!(e.path_text(), "servers[1].port");
    assert_eq!(e.to_string(), "at `servers[1].port`: 70000 does not fit u16 (byte 62)");
    let at = e.line_col(text.as_bytes()).unwrap();
    assert_eq!((at.line, at.column, at.utf8, at.utf16), (1, 63, 62, 62));

    let src = "[server]\nport = 80\n\n[server]\nport = 81\n";
    let e = parso::toml::Document::parse(src).map(|_| ()).unwrap_err();
    assert_eq!(
        render(&e, src, "in.toml", &Config::default()),
        "\
Error[parso::duplicate]: table `server` given twice
   ╭─[in.toml:4:2]
   │
 1 │ [server]
   │ ┬
   │ ╰── first given here
   ┆
 4 │ [server]
   │  ┬
   │  ╰── given again here
───╯
"
    );

    let e = parso::Error::unknown_near(1, "field", "hots", &["host".to_string(), "port".to_string()]);
    assert_eq!(
        render(&e, "{hots = 1}", "in.toml", &Config::default()),
        "\
Error[parso::unknown]: unknown field `hots`, perhaps `host`
   ╭─[in.toml:1:2]
   │
 1 │ {hots = 1}
   │  ┬
   │  ╰── unknown field
   │
   │ Help: did you mean `host`?
───╯
"
    );
}
