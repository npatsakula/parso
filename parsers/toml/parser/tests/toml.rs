//! Reading and writing, held to the `toml` crate both ways, and what is
//! said of a document that is wrong.

use parso_toml::{read, write, Date, Datetime, Document, Offset, ReadToml, Time, Value, WriteToml};
use proptest::prelude::*;
use std::borrow::Cow;
use std::collections::BTreeMap;

fn datetimes() -> impl Strategy<Value = Datetime> {
    let date = (0u16..=9999, 1u8..=12, 1u8..=28).prop_map(|(year, month, day)| Date::new(year, month, day).unwrap());
    let time = (0u8..24, 0u8..60, 0u8..=60, prop_oneof![Just(0u32), 0u32..1_000_000_000])
        .prop_map(|(hour, minute, second, nanosecond)| Time::new(hour, minute, second, nanosecond).unwrap());
    let offset = prop_oneof![Just(Offset::Z), (-1439i16..=1439).prop_map(|m| Offset::minutes(m).unwrap())];
    prop_oneof![
        date.clone().prop_map(Datetime::LocalDate),
        time.clone().prop_map(Datetime::LocalTime),
        (date.clone(), time.clone()).prop_map(|(date, time)| Datetime::LocalDateTime(date, time)),
        (date, time, offset).prop_map(|(date, time, offset)| Datetime::OffsetDateTime(date, time, offset)),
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

fn tables(of: impl Strategy<Value = Value<'static>>) -> impl Strategy<Value = Vec<(Cow<'static, str>, Value<'static>)>> {
    proptest::collection::btree_map(strings().prop_map(Cow::Owned), of, 0..5).prop_map(|table| table.into_iter().collect())
}

/// `value` with each table's keys in order: a writer puts a table's
/// tables after its other keys, so a document read back has them so.
fn sorted<'t>(value: &Value<'t>) -> Value<'t> {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        Value::Table(table) => {
            let mut table: Vec<_> = table.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
            table.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Table(table)
        }
        other => other.clone(),
    }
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
        prop_assert_eq!(sorted(&doc.read::<Value>().unwrap()), sorted(&value), "{}", text);
        let theirs: toml::Table = toml::from_str(&text).map_err(|e| TestCaseError::fail(format!("{e} in {text:?}")))?;
        prop_assert_eq!(toml::Value::Table(theirs), to_theirs(&value), "{}", text);
    }

    /// What the `toml` crate writes is read as it reads it.
    #[test]
    fn what_the_toml_crate_writes_is_read(table in tables(values())) {
        let value = Value::Table(table);
        let text = toml::to_string(&to_theirs(&value)).unwrap();
        let doc = Document::parse(&text).map_err(|e| TestCaseError::fail(format!("{e} in {text:?}")))?;
        prop_assert_eq!(sorted(&doc.read::<Value>().unwrap()), sorted(&value), "{}", text);
        let pretty = toml::to_string_pretty(&to_theirs(&value)).unwrap();
        let doc = Document::parse(&pretty).map_err(|e| TestCaseError::fail(format!("{e} in {pretty:?}")))?;
        prop_assert_eq!(sorted(&doc.read::<Value>().unwrap()), sorted(&value), "{}", pretty);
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
        #[parso(default)]
        tags: Vec<i64>,
    }
    let doc = Document::parse(text).unwrap();
    let value: Value = doc.read().unwrap();
    let written = write(&value).unwrap();
    assert_eq!(sorted(&Document::parse(&written).unwrap().read::<Value>().unwrap()), sorted(&value));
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
#[parso(rename_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
struct Package {
    name: String,
    version: String,
    #[parso(default)]
    #[serde(default)]
    default_features: bool,
    #[parso(name = "deps")]
    #[parso(alias = "dependencies")]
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
    #[parso(deny_unknown)]
    struct Borrowed<'a> {
        name: &'a str,
        escaped: &'a str,
        all: BTreeMap<&'a str, Cow<'a, str>>,
    }
    let doc = Document::parse("name = 'parso'\nescaped = \"a\\tb\"\n[all]\nx = 'y'").unwrap();
    let read: Borrowed = doc.read().unwrap();
    assert_eq!(read, Borrowed { name: "parso", escaped: "a\tb", all: BTreeMap::from([("x", Cow::Borrowed("y"))]) });
    assert_eq!(doc.get::<&str>("name").unwrap(), "parso");
    assert_eq!(doc.get::<u8>("nope").unwrap_err().to_string(), "missing field `nope` at byte 0");
}

#[test]
fn what_is_wrong_is_said_at_its_byte() {
    #[derive(Debug, ReadToml)]
    #[parso(deny_unknown)]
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
        ("host = ", "expected a value, found end of input at byte 7"),
        ("host = \nport = 1", "syntax error at byte 7: expected a value, found the end of the line"),
        ("host = yes", "syntax error at byte 7: expected a value, found `yes`"),
        ("host = 'a' port = 1", "syntax error at byte 11: expected a comment, a newline or end of input, found `port`"),
        ("host 'a'", "syntax error at byte 5: expected '.' or '=', found `'a'`"),
        ("= 1", "syntax error at byte 0: expected a comment, '[', '[[', a key, a newline or end of input, found `=`"),
        ("[limits", "expected '.' or ']', found end of input at byte 7"),
        ("tags = [1, 2", "expected ',', a value, ']', a newline or a comment, found end of input at byte 12"),
        ("tags = [1 2]", "syntax error at byte 10: expected ',' between an array's items, found `2`"),
        ("tags = [1,,2]", "syntax error at byte 10: expected a value, ']', a newline or a comment, found `,`"),
        ("limits = { rate = 1 burst = 2 }", "syntax error at byte 20: expected ',' between an inline table's keys, found `burst`"),
        ("host = \"a\\qb\"", "syntax error at byte 7: expected '\"', 'U', '\\', 'b', 'e'..='f', 'n', ..., found `q`"),
        ("host = \"a", "the input ends inside this string at byte 9"),
        // What a document may not say.
        ("host = 'a'\nhost = 'b'", "key `host` given twice at byte 11"),
        ("[limits]\n[limits]", "table `limits` given twice at byte 10"),
        ("limits.rate = 1\n[limits]", "table `limits` given twice at byte 17"),
        ("limits = { rate = 1 }\nlimits.burst = 2", "table `limits` given twice at byte 22"),
        ("limits = { rate = 1 }\n[limits.more]", "expected `limits` to be a table to add to, found an inline table, closed where it stands at byte 23"),
        ("tags = []\n[[tags]]", "key `tags` given twice at byte 12"),
        ("[[tags]]\n[tags]", "array of tables `tags` given twice at byte 10"),
        ("port = 99999999999999999999", "99999999999999999999 does not fit a 64-bit integer at byte 7"),
        ("rate = 1e999", "1e999 does not fit a 64-bit float at byte 7"),
        ("d = 2023-02-29", "29 does not fit a day of 2023-02, 01 to 28 at byte 12"),
        ("d = 2023-13-01", "13 does not fit a month, 01 to 12 at byte 9"),
        ("t = 24:00:00", "24 does not fit an hour, 00 to 23 at byte 4"),
        ("d = [2023-01-01 10:00:00Z, 10:00:00Z]", "syntax error at byte 27: expected a date and a space before a time with an offset, found none"),
        ("s = \"\\uD800\"", "syntax error at byte 5: expected a character's code, found `\\uD800`"),
        // What the type refuses of a document that is one.
        ("host = 1\nport = 80\ntags = []\nlimits = { rate = 1 }", "at `host`: expected a string, found an integer (byte 7)"),
        ("host = 'a'\nport = 70000\ntags = []\nlimits = { rate = 1 }", "at `port`: 70000 does not fit u16 (byte 18)"),
        ("host = 'a'\nport = 80\ntags = ['x', 2]\nlimits = { rate = 1 }", "at `tags[1]`: expected a string, found an integer (byte 34)"),
        ("host = 'a'\nport = 80\ntags = []\nlimits = 3", "at `limits`: expected a table, found an integer (byte 40)"),
        ("host = 'a'\nport = 80\ntags = []\n[limits]\nburst = 1", "at `limits`: missing field `rate` (byte 31)"),
        // An unknown key is at the key.
        ("host = 'a'\nport = 80\ntags = []\nextra = 1\n[limits]\nrate = 1", "unknown field `extra` at byte 31"),
        ("port = 80\ntags = []\n[limits]\nrate = 1", "missing field `host` at byte 0"),
    ] {
        assert_eq!(said(text), error);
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

/// `()` is a table of no keys, the format having no null: a unit struct
/// an empty document, a `()` field a table of no keys under its header.
/// A tuple is twelve at the most, as in every format that holds one
/// (four before). A float no `f32` holds is refused where it stood, and
/// not read as the infinity the cast makes — before, `ratio = 1e300`
/// into an `f32` field gave `inf`.
#[test]
fn a_unit_is_an_empty_table_a_tuple_is_twelve_and_a_wide_float_is_refused() {
    #[derive(Debug, PartialEq, ReadToml, WriteToml)]
    struct Unit;
    type Twelve = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    #[derive(Debug, PartialEq, ReadToml, WriteToml)]
    struct Held {
        name: String,
        nothing: (),
        twelve: Twelve,
        ratio: f32,
    }
    assert_eq!(write(&Unit).unwrap(), "");
    assert_eq!(read::<Unit>("").unwrap(), Unit);
    assert_eq!(write(&()).unwrap(), "");
    assert_eq!(read::<()>("").unwrap(), ());
    assert_eq!(read::<()>("[a]\n").unwrap_err().to_string(), "expected an empty table, found a table of 1 key at byte 0");
    assert_eq!(read::<()>("a = {}\n").unwrap_err().to_string(), "expected an empty table, found a table of 1 key at byte 0");
    let v = Held {
        name: "n".to_string(),
        nothing: (),
        twelve: (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11))),
        ratio: 0.1,
    };
    let text = write(&v).unwrap();
    // An `f32` is written as the `f64` it is, which reads back as it.
    assert_eq!(text, "name = \"n\"\ntwelve = [1, -2, 3, -4, 5, -6, 7, -8, true, \"x\", \"nine\", [10, 11]]\nratio = 0.10000000149011612\n\n[nothing]\n");
    assert_eq!(read::<Held>(&text).unwrap(), v);
    assert_eq!(
        read::<Held>("name = \"n\"\nnothing = {}\ntwelve = [1, -2, 3, -4, 5, -6, 7, -8, true, \"x\", \"nine\", [10, 11]]\nratio = 1e300\n").unwrap_err().to_string(),
        format!("at `ratio`: {wide} does not fit an f32 (byte {at})", wide = 1e300_f64, at = "name = \"n\"\nnothing = {}\ntwelve = [1, -2, 3, -4, 5, -6, 7, -8, true, \"x\", \"nine\", [10, 11]]\nratio = ".len())
    );
    assert_eq!(read::<Held>("name = \"n\"\nnothing = {}\ntwelve = [1, -2, 3, -4, 5, -6, 7, -8, true, \"x\", \"nine\", [10, 11]]\nratio = 0.1\n").unwrap(), v);
    // The plain tuple, as a field's value: a document is a table.
    type Dozen = (u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8);
    let dozen: Dozen = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11);
    assert_eq!(read::<BTreeMap<String, Dozen>>(&write(&BTreeMap::from([("t".to_string(), dozen)])).unwrap()).unwrap(), BTreeMap::from([("t".to_string(), dozen)]));
    assert_eq!(
        read::<BTreeMap<String, Dozen>>(&write(&BTreeMap::from([("t", vec![0u8; 13])])).unwrap()).unwrap_err().to_string(),
        "at `t`: expected an array of 12, found one of 13 (byte 4)"
    );
}

/// A date or time is one of the format's four kinds, of parts the format
/// writes: no `Datetime` writes as nothing, no offset or day out of range.
#[test]
fn a_datetime_is_one_of_four_kinds_and_reads_back() {
    assert!(Offset::minutes(i16::MIN).is_none() && Offset::minutes(1440).is_none());
    assert!(Date::new(2024, 2, 30).is_none() && Date::new(10_000, 1, 1).is_none());
    assert!(Time::new(24, 0, 0, 0).is_none() && Time::new(0, 0, 60, 1_000_000_000).is_none());
    let (date, time) = (Date::new(2024, 2, 29).unwrap(), Time::new(23, 59, 60, 5).unwrap());
    for (datetime, text) in [
        (Datetime::OffsetDateTime(date, time, Offset::minutes(-1439).unwrap()), "a = 2024-02-29T23:59:60.000000005-23:59\n"),
        (Datetime::LocalDateTime(date, time), "a = 2024-02-29T23:59:60.000000005\n"),
        (Datetime::LocalDate(date), "a = 2024-02-29\n"),
        (Datetime::LocalTime(time), "a = 23:59:60.000000005\n"),
    ] {
        let map = BTreeMap::from([("a".to_string(), datetime)]);
        assert_eq!(write(&map).unwrap(), text);
        assert_eq!(read::<BTreeMap<String, Datetime>>(text).unwrap(), map);
    }
}

#[test]
fn nesting_has_a_limit_and_no_stack() {
    let deep = |n: usize| format!("a = {}{}", "[".repeat(n), "]".repeat(n));
    assert!(Document::parse(&deep(<parso_toml::Toml as parso_toml::Format>::LIMITS.depth)).is_ok());
    assert_eq!(
        Document::parse(&deep(<parso_toml::Toml as parso_toml::Format>::LIMITS.depth + 1)).unwrap_err().to_string(),
        format!("nesting past the limit of 128 at byte {}", 4 + <parso_toml::Toml as parso_toml::Format>::LIMITS.depth)
    );
    assert!(Document::parse(&format!("a = {}", "[".repeat(100_000))).is_err());
    // A table for each part of a key, before any is made: a dotted key, a
    // header, an array of tables' header, a dotted key in an inline table.
    let limit = <parso_toml::Toml as parso_toml::Format>::LIMITS.depth;
    let key = |n: usize| vec!["a"; n].join(".");
    for (doc, n) in [
        (format!("{} = 1", key(limit + 1)), limit + 1),
        (format!("[{}]", key(limit)), limit),
        // An array-of-tables header adds an Array wrapper around the leaf Table.
        (format!("[[{}]]", key(limit - 1)), limit - 1),
        (format!("x = {{{} = 1}}", key(limit)), limit),
        (format!("[{}]\n{} = 1", key(limit / 2), key(limit / 2 + 1)), limit + 1),
    ] {
        assert!(Document::parse(&doc).is_ok(), "{doc}");
        let over = doc.replacen('a', "a.a", 1);
        assert!(Document::parse(&over).unwrap_err().to_string().starts_with("nesting past the limit of 128"), "{over}");
        assert_eq!(doc.matches('a').count(), n);
    }
    // 10,000 parts once took the stack down, on every path to a document.
    let long = format!("{} = 1", key(10_000));
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let nested = |e: parso_toml::Error| e.to_string().starts_with("nesting past the limit of 128");
            assert!(nested(Document::parse(&long).unwrap_err()));
            assert!(nested(parso_toml::Editor::parse(long.as_str()).unwrap_err()));
            assert!(nested(parso_toml::read::<BTreeMap<String, u32>>(&long).unwrap_err()));
        })
        .unwrap()
        .join()
        .unwrap();
    // A list as long as a file is no nesting: an array of 200,000 and as many lines.
    let long = format!("a = [{}]\n{}", "1,".repeat(200_000), (0..200_000).map(|i| format!("k{i} = {i}\n")).collect::<String>());
    let doc = Document::parse(&long).unwrap();
    assert_eq!(doc.get::<Vec<u8>>("a").unwrap().len(), 200_000);
    assert_eq!(doc.get::<u32>("k199999").unwrap(), 199_999);
}

#[test]
fn document_get_duplicate_parsed_keys_and_escaped_shown() {
    // Document::get passes input (for key_span) and parse_with depth via Reader::of.
    let limits = parso_toml::Limits { depth: 2, ..parso_toml::Limits::DEFAULT };
    let doc = Document::parse_with("a = [[1]]", limits).unwrap();
    assert_eq!(doc.get::<Vec<Vec<u32>>>("a").unwrap(), vec![vec![1]]);
    #[derive(Debug, parso_toml::ReadToml)]
    #[parso(deny_unknown)]
    struct Empty {}
    let doc = Document::parse("[t]\nunknown = 1").unwrap();
    let e = doc.get::<Empty>("t").unwrap_err();
    assert_eq!(e.offset(), Some(4), "{e}");

    // Duplicate parsed FromTextKey ("01" and "1" both parse to 1u32).
    let dup = "\"01\" = 1\n\"1\" = 2\n";
    let e = parso_toml::read::<BTreeMap<u32, u32>>(dup).unwrap_err();
    assert!(matches!(e.kind(), parso_toml::ErrorKind::Duplicate { what: "key", .. }), "{e}");
    let e = parso_toml::read::<std::collections::HashMap<u32, u32>>(dup).unwrap_err();
    assert!(matches!(e.kind(), parso_toml::ErrorKind::Duplicate { what: "key", .. }), "{e}");

    // Duplicate quoted key containing escaped quote shows full key name.
    let escaped = "\"a\\\"b\" = 1\n\"a\\\"b\" = 2\n";
    let e = Document::parse(escaped).unwrap_err();
    assert!(
        matches!(e.kind(), parso_toml::ErrorKind::Duplicate { name, .. } if name.contains(r#"a\"b"#)),
        "{e}"
    );
}

#[test]
fn regression_dotted_table_cannot_be_reopened() {
    let bad = "a.b = 1\n[a.b]\nc = 2\n";
    assert!(Document::parse(bad).is_err(), "reopening dotted-key table [a.b] must fail");
    let bad2 = "a.b.c = 1\n[a.b]\nd = 2\n";
    assert!(Document::parse(bad2).is_err(), "reopening dotted-key parent [a.b] must fail");
}

