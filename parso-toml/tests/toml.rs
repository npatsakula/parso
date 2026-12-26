//! Reading and writing, held to the `toml` crate both ways, and what is
//! said of a document that is wrong.

use parso_toml::{read, write, Date, Datetime, Document, Offset, ReadToml, Time, Value, WriteToml};
use proptest::prelude::*;
use std::borrow::Cow;
use std::collections::BTreeMap;

fn datetimes() -> impl Strategy<Value = Datetime> {
    let date = (0u16..=9999, 1u8..=12, 1u8..=28).prop_map(|(year, month, day)| Date { year, month, day });
    let time = (0u8..24, 0u8..60, 0u8..=60, prop_oneof![Just(0u32), 0u32..1_000_000_000])
        .prop_map(|(hour, minute, second, nanosecond)| Time { hour, minute, second, nanosecond });
    let offset = prop_oneof![Just(Offset::Z), (-1439i16..=1439).prop_map(Offset::Minutes)];
    prop_oneof![
        date.clone().prop_map(|date| Datetime { date: Some(date), time: None, offset: None }),
        time.clone().prop_map(|time| Datetime { date: None, time: Some(time), offset: None }),
        (date, time, proptest::option::of(offset))
            .prop_map(|(date, time, offset)| Datetime { date: Some(date), time: Some(time), offset }),
    ]
}

fn strings() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z_-]{0,6}",
        "[ -~]{0,12}",
        // Quotes, escapes, control characters, line ends, what is past ASCII.
        proptest::collection::vec(
            prop_oneof![
                Just('"'),
                Just('\''),
                Just('\\'),
                Just('\n'),
                Just('\r'),
                Just('\t'),
                Just('\u{0}'),
                Just('\u{7f}'),
                Just('\u{1b}'),
                Just('é'),
                Just('日'),
                Just('🦀'),
                any::<char>(),
            ],
            0..8,
        )
        .prop_map(|chars| chars.into_iter().collect()),
    ]
}

fn values() -> impl Strategy<Value = Value<'static>> {
    let leaf = prop_oneof![
        strings().prop_map(|s| Value::String(Cow::Owned(s))),
        any::<i64>().prop_map(Value::Integer),
        any::<f64>().prop_filter("a NaN is no value to compare", |f| !f.is_nan()).prop_map(Value::Float),
        any::<bool>().prop_map(Value::Boolean),
        datetimes().prop_map(Value::Datetime),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            tables(inner).prop_map(Value::Table),
        ]
    })
}

fn tables(of: impl Strategy<Value = Value<'static>>) -> impl Strategy<Value = BTreeMap<Cow<'static, str>, Value<'static>>> {
    proptest::collection::btree_map(strings().prop_map(Cow::Owned), of, 0..5)
}

fn to_theirs(value: &Value) -> toml::Value {
    match value {
        Value::String(s) => toml::Value::String(s.to_string()),
        Value::Integer(n) => toml::Value::Integer(*n),
        Value::Float(f) => toml::Value::Float(*f),
        Value::Boolean(b) => toml::Value::Boolean(*b),
        Value::Datetime(d) => toml::Value::Datetime(d.to_string().parse().unwrap()),
        Value::Array(items) => toml::Value::Array(items.iter().map(to_theirs).collect()),
        Value::Table(table) => toml::Value::Table(table.iter().map(|(k, v)| (k.to_string(), to_theirs(v))).collect()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// What is written reads back as it was, here and by the `toml` crate.
    #[test]
    fn a_document_written_reads_back(table in tables(values())) {
        let value = Value::Table(table);
        let text = write(&value).unwrap();
        let doc = Document::parse(&text).map_err(|e| TestCaseError::fail(format!("{e} in {text:?}")))?;
        prop_assert_eq!(&doc.read::<Value>().unwrap(), &value, "{}", text);
        let theirs: toml::Table = toml::from_str(&text).map_err(|e| TestCaseError::fail(format!("{e} in {text:?}")))?;
        prop_assert_eq!(toml::Value::Table(theirs), to_theirs(&value), "{}", text);
    }

    /// What the `toml` crate writes is read as it reads it.
    #[test]
    fn what_the_toml_crate_writes_is_read(table in tables(values())) {
        let value = Value::Table(table);
        let text = toml::to_string(&to_theirs(&value)).unwrap();
        let doc = Document::parse(&text).map_err(|e| TestCaseError::fail(format!("{e} in {text:?}")))?;
        prop_assert_eq!(&doc.read::<Value>().unwrap(), &value, "{}", text);
        let pretty = toml::to_string_pretty(&to_theirs(&value)).unwrap();
        let doc = Document::parse(&pretty).map_err(|e| TestCaseError::fail(format!("{e} in {pretty:?}")))?;
        prop_assert_eq!(&doc.read::<Value>().unwrap(), &value, "{}", pretty);
    }

    /// Any text at all is read alike or refused alike.
    #[test]
    fn any_text_is_read_alike_or_refused_alike(text in "[a-c0-2 =.,\\[\\]{}\"'#\n_:TZ+-]{0,24}") {
        let ours = Document::parse(&text);
        let theirs = toml::from_str::<toml::Table>(&text);
        match (&ours, &theirs) {
            (Ok(doc), Ok(theirs)) => prop_assert_eq!(to_theirs(&doc.read::<Value>().unwrap()), toml::Value::Table(theirs.clone())),
            (Err(_), Err(_)) => {}
            // A line's end beside an inline table's `=` (tests/suite.rs).
            (Err(_), Ok(_)) if text.contains('{') && (text.contains("=\n") || text.contains("\n=")) => {}
            _ => prop_assert!(false, "{:?}: {:?} here, {:?} there", text, ours.as_ref().map(|_| ()), theirs.as_ref().map(|_| ())),
        }
    }
}

#[test]
fn a_document_is_laid_out_as_one_is_written_by_hand() {
    let text = "\
title = \"parso\"
ports = [8000, 8001]
ratio = 0.5
origin = { x = 1, \"y z\" = [] }
when = 1979-05-27T07:32:00-08:00

[owner]
name = \"Tom\"

[owner.address]
city = \"Oslo\"

[[servers]]
host = \"alpha\"

[[servers]]
host = \"beta\"
tags = [{ a = 1 }, 2]
";
    #[derive(Debug, PartialEq, ReadToml, WriteToml)]
    struct Owner {
        name: String,
        address: BTreeMap<String, String>,
    }
    #[derive(Debug, PartialEq, ReadToml, WriteToml)]
    struct Server {
        host: String,
        #[default]
        tags: Vec<i64>,
    }
    let doc = Document::parse(text).unwrap();
    let value: Value = doc.read().unwrap();
    let written = write(&value).unwrap();
    assert_eq!(Document::parse(&written).unwrap().read::<Value>().unwrap(), value);
    // A struct's fields are written in their order, plain ones first.
    #[derive(Debug, PartialEq, ReadToml, WriteToml)]
    struct Small {
        title: String,
        owner: Owner,
        ports: Vec<u16>,
        servers: Vec<Server>,
        nickname: Option<String>,
    }
    let small = Small {
        title: "parso".into(),
        owner: Owner { name: "Tom".into(), address: BTreeMap::from([("city".into(), "Oslo".into())]) },
        ports: vec![8000, 8001],
        servers: vec![Server { host: "alpha".into(), tags: vec![] }, Server { host: "beta".into(), tags: vec![2] }],
        nickname: None,
    };
    let written = write(&small).unwrap();
    assert_eq!(
        written,
        "title = \"parso\"\nports = [8000, 8001]\n\n[owner]\nname = \"Tom\"\n\n[owner.address]\ncity = \"Oslo\"\n\n\
         [[servers]]\nhost = \"alpha\"\ntags = []\n\n[[servers]]\nhost = \"beta\"\ntags = [2]\n"
    );
    assert_eq!(read::<Small>(&written).unwrap(), small);
}

#[derive(Debug, Clone, PartialEq, ReadToml, WriteToml, serde::Serialize, serde::Deserialize)]
#[rename_all = "kebab-case"]
#[serde(rename_all = "kebab-case")]
struct Package {
    name: String,
    version: String,
    #[default]
    #[serde(default)]
    default_features: bool,
    #[field = "deps"]
    #[alias = "dependencies"]
    #[serde(rename = "deps", alias = "dependencies")]
    dependencies: BTreeMap<String, Dependency>,
    edition: Option<u16>,
    kind: Kind,
    targets: Vec<Target>,
}

#[derive(Debug, Clone, PartialEq, ReadToml, WriteToml, serde::Serialize, serde::Deserialize)]
struct Dependency {
    version: String,
    features: Vec<String>,
    optional: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, ReadToml, WriteToml, serde::Serialize, serde::Deserialize)]
enum Kind {
    Lib,
    Bin { path: String },
    Example(String),
    Pair(u8, f64),
}

#[derive(Debug, Clone, PartialEq, ReadToml, WriteToml, serde::Serialize, serde::Deserialize)]
struct Target {
    triple: String,
    weight: f64,
}

fn packages() -> impl Strategy<Value = Package> {
    let dependency = ("[0-9.]{1,5}", proptest::collection::vec("[a-z]{1,4}", 0..3), any::<Option<bool>>())
        .prop_map(|(version, features, optional)| Dependency { version, features, optional });
    let kind = prop_oneof![
        Just(Kind::Lib),
        "[a-z/]{1,8}".prop_map(|path| Kind::Bin { path }),
        "[a-z]{1,8}".prop_map(Kind::Example),
        (any::<u8>(), -1e9f64..1e9).prop_map(|(a, b)| Kind::Pair(a, b)),
    ];
    let target = ("[a-z0-9-]{1,10}", -1e6f64..1e6).prop_map(|(triple, weight)| Target { triple, weight });
    (
        "[a-z-]{1,8}",
        "[0-9.]{1,6}",
        any::<bool>(),
        proptest::collection::btree_map("[a-z_ .]{1,6}", dependency, 0..4),
        any::<Option<u16>>(),
        kind,
        proptest::collection::vec(target, 0..4),
    )
        .prop_map(|(name, version, default_features, dependencies, edition, kind, targets)| Package {
            name,
            version,
            default_features,
            dependencies,
            edition,
            kind,
            targets,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// A derived type is written as `serde` and the `toml` crate would
    /// read it, and reads what they write.
    #[test]
    fn a_derived_type_is_the_toml_crates(package in packages()) {
        let ours = write(&package).unwrap();
        prop_assert_eq!(&toml::from_str::<Package>(&ours).map_err(|e| TestCaseError::fail(format!("{e} in {ours}")))?, &package, "{}", ours);
        prop_assert_eq!(&read::<Package>(&ours).unwrap(), &package, "{}", ours);
        let theirs = toml::to_string(&package).unwrap();
        prop_assert_eq!(&read::<Package>(&theirs).map_err(|e| TestCaseError::fail(format!("{e} in {theirs}")))?, &package, "{}", theirs);
    }
}

#[test]
fn a_type_may_borrow_the_document() {
    #[derive(Debug, PartialEq, ReadToml)]
    #[deny_unknown]
    struct Borrowed<'a> {
        name: &'a str,
        escaped: &'a str,
        all: BTreeMap<&'a str, Cow<'a, str>>,
    }
    let doc = Document::parse("name = 'parso'\nescaped = \"a\\tb\"\n[all]\nx = 'y'").unwrap();
    let read: Borrowed = doc.read().unwrap();
    assert_eq!(read, Borrowed { name: "parso", escaped: "a\tb", all: BTreeMap::from([("x", Cow::Borrowed("y"))]) });
    assert_eq!(doc.get::<&str>("name").unwrap(), "parso");
    assert_eq!(doc.get::<u8>("nope").unwrap_err().to_string(), "syntax error at byte 0: the document has no key `nope`");
}

#[test]
fn what_is_wrong_is_said_at_its_byte() {
    #[derive(Debug, ReadToml)]
    #[deny_unknown]
    #[allow(dead_code)]
    struct Server {
        host: String,
        port: u16,
        tags: Vec<String>,
        limits: Limits,
    }
    #[derive(Debug, ReadToml)]
    #[allow(dead_code)]
    struct Limits {
        rate: f64,
    }
    let said = |text: &str| read::<Server>(text).unwrap_err().to_string();
    let good = "host = 'a'\nport = 80\ntags = []\nlimits = { rate = 1 }\n";
    assert!(read::<Server>(good).is_ok());
    for (text, error) in [
        // What the lexer and the grammar refuse.
        ("host = ", "syntax error at byte 7: expected a value, found end of input"),
        ("host = \nport = 1", "syntax error at byte 7: expected a value, found the end of the line"),
        ("host = yes", "syntax error at byte 7: expected a value, found `yes`"),
        ("host = 'a' port = 1", "syntax error at byte 11: expected a comment, a newline or end of input, found `port`"),
        ("host 'a'", "syntax error at byte 5: expected '.' or '=', found `'a'`"),
        ("= 1", "syntax error at byte 0: expected a comment, a key, '[', a newline, '[[' or end of input, found `=`"),
        ("[limits", "syntax error at byte 7: expected '.' or ']', found end of input"),
        ("tags = [1, 2", "syntax error at byte 12: expected ']', ',', a value, a newline or a comment, found end of input"),
        ("tags = [1 2]", "syntax error at byte 10: expected ',' between an array's items"),
        ("tags = [1,,2]", "syntax error at byte 10: expected ']', a value, a newline or a comment, found `,`"),
        ("limits = { rate = 1 burst = 2 }", "syntax error at byte 20: expected ',' between an inline table's keys"),
        ("host = \"a\\qb\"", "syntax error at byte 7: in this string, expected '\"', 'U', '\\', 'b', 'e'..='f', 'n', ..., found `q`"),
        ("host = \"a", "syntax error at byte 7: this string is not closed"),
        // What a document may not say.
        ("host = 'a'\nhost = 'b'", "syntax error at byte 11: `host` is defined twice"),
        ("[limits]\n[limits]", "syntax error at byte 10: `limits` is a table defined before"),
        ("limits.rate = 1\n[limits]", "syntax error at byte 17: `limits` is a table a dotted key defined"),
        ("limits = { rate = 1 }\nlimits.burst = 2", "syntax error at byte 22: `limits` is a table defined before, and a dotted key can't add to it"),
        ("limits = { rate = 1 }\n[limits.more]", "syntax error at byte 23: `limits` can't hold a table: it is a table"),
        ("tags = []\n[[tags]]", "syntax error at byte 12: `tags` is an array defined before"),
        ("[[tags]]\n[tags]", "syntax error at byte 10: `tags` is an array of tables"),
        ("port = 99999999999999999999", "syntax error at byte 7: 99999999999999999999 does not fit a 64-bit integer"),
        ("rate = 1e999", "syntax error at byte 7: 1e999 does not fit a 64-bit float"),
        ("d = 2023-02-29", "syntax error at byte 12: 2023-02 has 28 days, and this is day 29"),
        ("d = 2023-13-01", "syntax error at byte 9: a month is 01 to 12, and this is 13"),
        ("t = 24:00:00", "syntax error at byte 4: an hour is 00 to 23, and this is 24"),
        ("d = [2023-01-01 10:00:00Z, 10:00:00Z]", "syntax error at byte 27: a time with an offset stands a space after a date, and here is none"),
        ("s = \"\\uD800\"", "syntax error at byte 5: `\\uD800` is no character"),
        // What the type refuses of a document that is one.
        ("host = 1\nport = 80\ntags = []\nlimits = { rate = 1 }", "syntax error at byte 7: expected a string, found an integer"),
        ("host = 'a'\nport = 70000\ntags = []\nlimits = { rate = 1 }", "syntax error at byte 18: 70000 does not fit u16"),
        ("host = 'a'\nport = 80\ntags = ['x', 2]\nlimits = { rate = 1 }", "syntax error at byte 34: expected a string, found an integer"),
        ("host = 'a'\nport = 80\ntags = []\nlimits = 3", "syntax error at byte 40: expected a table, found an integer"),
        ("host = 'a'\nport = 80\ntags = []\n[limits]\nburst = 1", "syntax error at byte 31: `Limits` is missing its field `rate`"),
        ("host = 'a'\nport = 80\ntags = []\nextra = 1\n[limits]\nrate = 1", "syntax error at byte 39: `Server` has no field `extra`"),
        ("port = 80\ntags = []\n[limits]\nrate = 1", "syntax error at byte 0: `Server` is missing its field `host`"),
    ] {
        assert_eq!(said(text), error, "{text:?}");
    }
}

#[test]
fn what_cannot_be_written_is_refused() {
    let said = |e: parso_toml::Error| e.to_string();
    assert_eq!(said(write(&3u8).unwrap_err()), "a document is a table, and this is an integer");
    assert_eq!(said(write(&vec![1]).unwrap_err()), "a document is a table, and this is an array");
    assert_eq!(
        said(write(&BTreeMap::from([("a", vec![Some(1), None])])).unwrap_err()),
        "an array can't hold `None`: the format has no value for it"
    );
    assert_eq!(
        said(write(&BTreeMap::from([("a", u64::MAX)])).unwrap_err()),
        "18446744073709551615 does not fit a 64-bit integer, the format's only one"
    );
    // `None` is a key not written, and reads back as `None`.
    let map = BTreeMap::from([("a", None), ("b", Some(1))]);
    assert_eq!(write(&map).unwrap(), "b = 1\n");
    assert_eq!(write(&BTreeMap::from([("nan", f64::NAN), ("inf", f64::NEG_INFINITY), ("one", 1.0)])).unwrap(), "inf = -inf\nnan = nan\none = 1.0\n");
}

#[test]
fn nesting_has_a_limit_and_no_stack() {
    let deep = |n: usize| format!("a = {}{}", "[".repeat(n), "]".repeat(n));
    assert!(Document::parse(&deep(parso_toml::MAX_DEPTH)).is_ok());
    assert_eq!(
        Document::parse(&deep(parso_toml::MAX_DEPTH + 1)).unwrap_err().to_string(),
        format!("syntax error at byte {}: nested deeper than 128", 4 + parso_toml::MAX_DEPTH)
    );
    assert!(Document::parse(&format!("a = {}", "[".repeat(100_000))).is_err());
    // A list as long as a file is no nesting: an array of 200,000 and as many lines.
    let long = format!("a = [{}]\n{}", "1,".repeat(200_000), (0..200_000).map(|i| format!("k{i} = {i}\n")).collect::<String>());
    let doc = Document::parse(&long).unwrap();
    assert_eq!(doc.get::<Vec<u8>>("a").unwrap().len(), 200_000);
    assert_eq!(doc.get::<u32>("k199999").unwrap(), 199_999);
}

/// A type that derives `WriteToml` alone may carry the attributes its
/// read twin takes; they were not registered and it did not compile.
#[test]
fn write_alone_takes_the_read_attributes() {
    #[derive(WriteToml)]
    #[deny_unknown]
    struct OnlyWritten {
        #[default]
        #[alias = "n"]
        name: String,
    }
    assert_eq!(write(&OnlyWritten { name: "a".into() }).unwrap(), "name = \"a\"\n");
}
