//! BSON's own values' methods, `doc!`, `project` and Extended JSON,
//! against the `bson` crate.

use bson::{Bson, Document as Theirs};
use parso_bson::extjson::Mode;
use parso_bson::{
    doc, project, read, write, Binary, DateTime, Decimal128, Document, ObjectId, Regex, Timestamp, Uuid, Value,
};
use proptest::prelude::*;
use std::borrow::Cow;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// What `bson` reads, if it reads all of the input.
fn theirs_read(mut input: &[u8]) -> Option<Theirs> {
    let doc = Theirs::from_reader(&mut input).ok()?;
    input.is_empty().then_some(doc)
}

/// A value as `bson` has it, or `None` for a pointer, which that crate
/// reads and gives no way to make.
fn as_theirs(value: &Value<'_>) -> Option<Bson> {
    Some(match value {
        Value::Double(f) => Bson::Double(*f),
        Value::String(text) => Bson::String(text.to_string()),
        Value::Document(elements) => Bson::Document(as_their_document(elements)?),
        Value::Array(values) => Bson::Array(values.iter().map(as_theirs).collect::<Option<_>>()?),
        Value::Binary(binary) => {
            Bson::Binary(bson::Binary { subtype: binary.subtype.into(), bytes: binary.bytes.to_vec() })
        }
        Value::Undefined => Bson::Undefined,
        Value::ObjectId(id) => Bson::ObjectId(bson::oid::ObjectId::from_bytes(id.0)),
        Value::Boolean(b) => Bson::Boolean(*b),
        Value::DateTime(time) => Bson::DateTime(bson::DateTime::from_millis(time.0)),
        Value::Null => Bson::Null,
        Value::Regex(regex) => {
            // The options as they stand in the input here, and sorted
            // when `bson` reads them.
            let mut options: Vec<char> = regex.options.chars().collect();
            options.sort_unstable();
            Bson::RegularExpression(bson::Regex {
                pattern: (&*regex.pattern).try_into().ok()?,
                options: options.into_iter().collect::<String>().try_into().ok()?,
            })
        }
        Value::DbPointer(..) => return None,
        Value::JavaScript(code) => Bson::JavaScriptCode(code.to_string()),
        Value::Symbol(text) => Bson::Symbol(text.to_string()),
        Value::JavaScriptWithScope(code, scope) => Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
            code: code.to_string(),
            scope: theirs_read(scope)?,
        }),
        Value::Int32(n) => Bson::Int32(*n),
        Value::Timestamp(stamp) => Bson::Timestamp(bson::Timestamp { time: stamp.time, increment: stamp.increment }),
        Value::Int64(n) => Bson::Int64(*n),
        Value::Decimal128(decimal) => Bson::Decimal128(bson::Decimal128::from_bytes(decimal.0)),
        Value::MaxKey => Bson::MaxKey,
        Value::MinKey => Bson::MinKey,
    })
}

fn as_their_document(elements: &Document<'_>) -> Option<Theirs> {
    let mut doc = Theirs::new();
    for (name, value) in elements {
        doc.insert(name.to_string(), as_theirs(value)?);
    }
    Some(doc)
}

fn text() -> impl Strategy<Value = Cow<'static, str>> {
    ".{0,12}".prop_map(Cow::Owned)
}

fn leaf() -> impl Strategy<Value = Value<'static>> {
    // Every kind of bytes but 2, which `bson` writes a second length into.
    let subtype = prop_oneof![Just(0u8), Just(1), 3u8..10, 0x80u8..=0xFF];
    prop_oneof![
        any::<f64>().prop_map(Value::Double),
        text().prop_map(Value::String),
        (subtype, proptest::collection::vec(any::<u8>(), 0..20))
            .prop_map(|(subtype, bytes)| Value::Binary(Binary { subtype, bytes: Cow::Owned(bytes) })),
        Just(Value::Undefined),
        any::<[u8; 12]>().prop_map(|id| Value::ObjectId(ObjectId(id))),
        any::<bool>().prop_map(Value::Boolean),
        any::<i64>().prop_map(|ms| Value::DateTime(DateTime(ms))),
        Just(Value::Null),
        ("[a-z/.é]{0,8}", "i?l?m?s?u?x?")
            .prop_map(|(pattern, options)| Value::Regex(Regex { pattern: pattern.into(), options: options.into() })),
        text().prop_map(Value::JavaScript),
        text().prop_map(Value::Symbol),
        any::<i32>().prop_map(Value::Int32),
        any::<(u32, u32)>().prop_map(|(time, increment)| Value::Timestamp(Timestamp { time, increment })),
        any::<i64>().prop_map(Value::Int64),
        any::<[u8; 16]>().prop_map(|bytes| Value::Decimal128(Decimal128(bytes))),
        Just(Value::MaxKey),
        Just(Value::MinKey),
    ]
}

/// Elements of names no two of which are one, `bson`'s document being
/// a map.
fn elements(of: impl Strategy<Value = Value<'static>>) -> impl Strategy<Value = Document<'static>> {
    proptest::collection::vec(("[a-zA-Z0-9_ é]{0,6}", of), 0..6).prop_map(|mut elements| {
        let mut seen = std::collections::HashSet::new();
        elements.retain(|(name, _)| seen.insert(name.clone()));
        elements.into_iter().map(|(name, value)| (Cow::Owned(name), value)).collect()
    })
}

fn document() -> impl Strategy<Value = Document<'static>> {
    let value = leaf().prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            elements(inner.clone()).prop_map(Value::Document),
            (text(), elements(inner)).prop_map(|(code, scope)| {
                Value::JavaScriptWithScope(code, Cow::Owned(write(&Value::Document(scope)).expect("writes")))
            }),
        ]
    });
    elements(value)
}

/// One value four ways, as the one element of a document: both writers

/// A `serde_json` value with each `$numberDouble`'s text made the float
/// it says, so two writers' notations for one float compare alike.
fn floats_read(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        J::Object(m) if m.len() == 1 && m.contains_key("$numberDouble") => {
            let t = m["$numberDouble"].as_str().unwrap().to_string();
            let f: f64 = match t.as_str() {
                "NaN" | "-NaN" => return J::String("NaN".into()),
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => t.parse().unwrap(),
            };
            J::String(format!("{:?}/{}", f, f.is_sign_negative()))
        }
        J::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap();
            J::String(format!("{:?}/{}", f, f.is_sign_negative()))
        }
        J::Object(m) => J::Object(m.into_iter().map(|(k, v)| (k, floats_read(v))).collect()),
        J::Array(a) => J::Array(a.into_iter().map(floats_read).collect()),
        other => other,
    }
}

/// The value with every date past 9999 brought before it.
fn tame(v: Value<'static>) -> Value<'static> {
    match v {
        Value::DateTime(at) => Value::DateTime(DateTime::from_millis(at.timestamp_millis() % 253_402_300_800_000)),
        Value::Document(e) => Value::Document(e.into_iter().map(|(k, v)| (k, tame(v))).collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(tame).collect()),
        Value::JavaScriptWithScope(c, s) => {
            let scope = tame(read::<Value>(&s).unwrap().into_owned());
            Value::JavaScriptWithScope(c, Cow::Owned(write(&scope).unwrap()))
        }
        other => other,
    }
}

fn to_serde(v: &parso_json::Value<'_>) -> serde_json::Value {
    use parso_json::Value as P;
    use serde_json::Value as J;
    match v {
        P::Null => J::Null,
        P::Bool(b) => J::Bool(*b),
        P::Number(n) => match (n.parse::<i64>(), n.parse::<u64>()) {
            (Ok(i), _) => J::from(i),
            (_, Ok(u)) => J::from(u),
            _ => J::from(n.parse::<f64>().unwrap()),
        },
        P::String(t) => J::String(t.to_string()),
        P::Array(a) => J::Array(a.iter().map(to_serde).collect()),
        P::Object(e) => J::Object(e.iter().map(|(k, v)| (k.to_string(), to_serde(v))).collect()),
    }
}

/// Whether a value holds a relaxed `-0.0`, where the spec and `bson` part.
fn has_negative_zero(v: &Value<'_>) -> bool {
    match v {
        Value::Double(f) => *f == 0.0 && f.is_sign_negative(),
        Value::Document(e) => e.iter().any(|(_, v)| has_negative_zero(v)),
        Value::Array(a) => a.iter().any(has_negative_zero),
        Value::JavaScriptWithScope(_, s) => has_negative_zero(&read::<Value>(s).unwrap()),
        _ => false,
    }
}

/// Whether a value holds what `bson` can't hold or write back alike: a
/// pointer, which it gives no way to make, and a date past 9999, which
/// it writes as another (pinned below).
fn bson_has_it(v: &Value<'_>) -> bool {
    match v {
        Value::DbPointer(..) => false,
        Value::DateTime(at) => at.timestamp_millis() < 253_402_300_800_000,
        Value::Document(e) => e.iter().all(|(_, v)| bson_has_it(v)),
        Value::Array(a) => a.iter().all(bson_has_it),
        Value::JavaScriptWithScope(_, s) => bson_has_it(&read::<Value>(s).unwrap()),
        _ => true,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn extended_json_is_bson_s(doc in document()) {
        let ours = tame(Value::Document(doc));
        prop_assert!(bson_has_it(&ours));
        let theirs = Bson::Document(as_theirs(&ours).unwrap().as_document().unwrap().clone());
        for mode in [Mode::Canonical, Mode::Relaxed] {
            // `serde_json` reads a float's text to a near one, not always
            // the one (no `float_roundtrip` here), so ours is made its value
            // by `str::parse`, which is exact.
            let json = to_serde(&ours.to_extjson(mode).unwrap());
            let their_json = match mode {
                Mode::Canonical => theirs.clone().into_canonical_extjson(),
                Mode::Relaxed => theirs.clone().into_relaxed_extjson(),
            };
            if !(mode == Mode::Relaxed && has_negative_zero(&ours)) {
                prop_assert_eq!(floats_read(json.clone()), floats_read(their_json.clone()), "{:?}", mode);
            }
            // Each reads the other's back to the same document; a relaxed
            // number comes back as the narrowest integer that holds it,
            // and a float that is a whole number as a float.
            let back = Value::parse_extjson(&serde_json::to_string(&their_json).unwrap()).unwrap();
            let their_back = Bson::try_from(json).unwrap();
            // Ours read back is the document, its bytes as they were (in
            // canonical form; a relaxed number comes back as the narrowest
            // type that holds it).
            if mode == Mode::Canonical {
                let again = Value::parse_extjson(&ours.to_extjson_string(mode).unwrap()).unwrap();
                // (A decimal's sixteen bytes that are not its canonical
                // encoding come back as the canonical one of its value.)
                prop_assert_eq!(again.to_extjson_string(mode).unwrap(), ours.to_extjson_string(mode).unwrap());
            }
            // `serde_json`'s objects here sort their keys, so `bson`'s
            // document read from one is in their order: compared as
            // canonical JSON, whose objects sort alike.
            let back_json: serde_json::Value = serde_json::from_str(&back.to_extjson_string(Mode::Canonical).unwrap()).unwrap();
            prop_assert_eq!(floats_read(back_json), floats_read(their_back.into_canonical_extjson()));
        }
    }

    #[test]
    fn a_decimal_s_text_is_bson_s(bytes in any::<[u8; 16]>()) {
        let ours = Decimal128::from_bytes(bytes);
        let theirs = bson::Decimal128::from_bytes(bytes);
        let text = ours.to_string();
        // Past 10^34 - 1 a coefficient is zero, to both.
        let zero = text.trim_start_matches('-').split('E').next().unwrap().chars().all(|c| c == '0' || c == '.');
        prop_assert!(!past_the_coefficient(bytes) || zero, "{}", text);
        prop_assert_eq!(&text, &theirs.to_string());
        let back: Decimal128 = text.parse().unwrap();
        prop_assert_eq!(back.bytes(), text.parse::<bson::Decimal128>().unwrap().bytes());
        prop_assert_eq!(back.to_string(), text);
    }

    #[test]
    fn a_decimal_read_from_text_is_bson_s(
        sign in "[-+]?", whole in "[0-9]{0,20}", frac in proptest::option::of("[0-9]{0,20}"), exp in proptest::option::of(-6200i32..6200)
    ) {
        let whole = if whole.is_empty() && frac.as_ref().is_none_or(|f| f.is_empty()) { "0".to_string() } else { whole };
        let mut text = format!("{sign}{whole}");
        if let Some(f) = &frac { text += &format!(".{f}"); }
        if let Some(e) = exp { text += &format!("E{e}"); }
        let theirs = text.parse::<bson::Decimal128>();
        match text.parse::<Decimal128>() {
            Ok(ours) => prop_assert_eq!(ours.bytes(), theirs.unwrap().bytes(), "{}", text),
            // Refused where only rounding holds it, which `bson` does
            // and the spec forbids: what it makes is not the text's value.
            Err(e) => {
                prop_assert!(e.to_string().contains("rounding") || e.to_string().contains("past"), "{}: {}", text, e);
                if let Ok(t) = theirs {
                    let digits = |s: &str| s.chars().filter(|c| c.is_ascii_digit() && *c != '0').count();
                    prop_assert!(digits(&t.to_string()) < digits(&text) || e.to_string().contains("past"), "{} {}", text, t);
                }
            }
        }
    }

    #[test]
    fn a_date_s_text_is_bson_s(ms in -62_167_219_200_000i64..253_402_300_800_000) {
        let ours = DateTime::from_millis(ms);
        let theirs = bson::DateTime::from_millis(ms);
        let text = ours.to_rfc3339().unwrap();
        prop_assert_eq!(&text, &theirs.try_to_rfc3339_string().unwrap());
        prop_assert_eq!(DateTime::parse_rfc3339(&text).unwrap(), ours);
        prop_assert_eq!(ours.to_system_time(), Some(theirs.to_system_time()));
        prop_assert_eq!(DateTime::from_system_time(theirs.to_system_time()), ours);
    }

    #[test]
    fn a_projection_is_the_fields_asked_for(doc in document(), picks in proptest::collection::vec((0usize..8, 0usize..8), 1..4)) {
        let bytes = write(&Value::Document(doc.clone())).unwrap();
        // Paths of names that are there, one level or two, and some that are not.
        let mut paths: Vec<String> = Vec::new();
        for (i, j) in picks {
            match doc.get(i) {
                Some((name, Value::Document(inner))) if !name.contains('.') => match inner.get(j) {
                    Some((n, _)) if !n.contains('.') => paths.push(format!("{name}.{n}")),
                    _ => paths.push(format!("{name}.none")),
                },
                // Into an array: of the documents in it, a name one of them has.
                Some((name, Value::Array(items))) if !name.contains('.') && j % 2 == 0 => {
                    let inner = items.iter().filter_map(|v| match v { Value::Document(d) => d.get(j / 2), _ => None }).next();
                    match inner {
                        Some((n, _)) if !n.contains('.') => paths.push(format!("{name}.{n}")),
                        _ => paths.push(format!("{name}.none")),
                    }
                }
                Some((name, _)) if !name.contains('.') => paths.push(name.to_string()),
                _ => paths.push("absent".into()),
            }
        }
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let got: Value = project(&bytes, &refs).unwrap();
        prop_assert_eq!(got, expected(&doc, &refs));
    }
}

/// What a projection of `doc` by `paths` is, made by walking it whole.
fn expected(doc: &Document<'_>, paths: &[&str]) -> Value<'static> {
    let paths: Vec<Vec<&str>> = paths.iter().map(|p| p.split('.').collect()).collect();
    expected_in(doc, &paths.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

fn expected_in(doc: &Document<'_>, paths: &[&[&str]]) -> Value<'static> {
    let mut out = Vec::new();
    for (name, value) in doc {
        let here: Vec<&[&str]> = paths.iter().filter(|p| p[0] == name).map(|p| &p[1..]).collect();
        if here.is_empty() || out.iter().any(|(n, _): &(Cow<'static, str>, Value<'static>)| n == name) {
            continue;
        }
        let owned = Cow::Owned(name.to_string());
        if here.iter().any(|p| p.is_empty()) {
            out.push((owned, value.clone().into_owned()));
        } else if let Value::Document(inner) = value {
            out.push((owned, expected_in(inner, &here)));
        } else if let Value::Array(items) = value {
            let docs = items.iter().filter_map(|v| match v { Value::Document(d) => Some(expected_in(d, &here)), _ => None }).collect();
            out.push((owned, Value::Array(docs)));
        }
    }
    Value::Document(out)
}

/// A projection read as a `Value`, owned.
fn pv(bytes: &[u8], paths: &[&str]) -> Result<Value<'static>, parso_bson::Error> {
    Ok(project::<Value>(bytes, paths)?.into_owned())
}

#[test]
fn a_projection_into_a_struct_reads_its_fields() {
    #[derive(parso_bson::ReadBson, Debug, PartialEq)]
    struct Row {
        a: i32,
        b: Option<Inner>,
    }
    #[derive(parso_bson::ReadBson, Debug, PartialEq)]
    struct Inner {
        c: String,
    }
    let bytes = write(&doc! { "b": { "d": 1, "c": "x" }, "q": [1], "a": 7 }).unwrap();
    let row: Row = project(&bytes, &["a", "b.c"]).unwrap();
    assert_eq!(row, Row { a: 7, b: Some(Inner { c: "x".into() }) });
}

#[test]
fn a_projection_stops_where_it_has_what_it_asked_for() {
    let mut bytes = write(&doc! { "a": 1, "b": { "c": "x", "d": [1, 2] }, "z": "after" }).unwrap();
    // What is after `b` damaged: a type no element has. `read` refuses it;
    // a projection of `a` and `b.c` never gets to it.
    let z = bytes.windows(2).position(|w| w == b"z\0").unwrap() - 1;
    bytes[z] = 0x42;
    assert!(read::<Value>(&bytes).is_err());
    let got = pv(&bytes, &["a", "b.c"]).unwrap();
    assert_eq!(got, doc! { "a": 1, "b": { "c": "x" } });
    // One that asks for what is not there walks to it, and says where.
    let e = pv(&bytes, &["a", "nothing"]).unwrap_err();
    assert!(e.to_string().contains(&format!("at byte {z}")) || e.to_string().contains(&z.to_string()), "{e}");
    // A length past its document's is refused, not followed.
    let mut long = write(&doc! { "s": "abc", "t": 1 }).unwrap();
    long[7] = 0x7F;
    assert!(pv(&long, &["t"]).is_err());
    // Arrays of documents are projected element by element, what is no document left out.
    let bytes = write(&doc! { "xs": [{ "k": 1, "j": 2 }, 5, { "j": 3 }] }).unwrap();
    assert_eq!(pv(&bytes, &["xs.j"]).unwrap(), doc! { "xs": [{ "j": 2 }, { "j": 3 }] });
    // A name there twice: the first.
    let twice = write(&Value::Document(vec![("a".into(), Value::Int32(1)), ("a".into(), Value::Int32(2))])).unwrap();
    assert_eq!(pv(&twice, &["a"]).unwrap(), doc! { "a": 1 });
}

#[test]
fn a_projection_borrows_from_its_input() {
    #[derive(parso_bson::ReadBson, Debug, PartialEq)]
    struct User<'a> {
        name: &'a str,
        email: Option<&'a str>,
        last: Option<Login<'a>>,
        logins: Vec<Login<'a>>,
    }
    #[derive(parso_bson::ReadBson, Debug, PartialEq)]
    struct Login<'a> {
        ip: &'a str,
        agent: Option<&'a str>,
    }
    let bytes = write(&doc! {
        "name": "ada",
        "email": "ada@example.org",
        "last": { "agent": "curl", "ip": "10.0.0.1" },
        "logins": [{ "ip": "10.0.0.2", "agent": "wget" }, 3, { "agent": "lynx", "ip": "10.0.0.3" }],
    })
    .unwrap();
    let user: User = project(&bytes, &["name", "last.ip", "logins.ip"]).unwrap();
    let ip = |ip| Login { ip, agent: None };
    assert_eq!(user, User { name: "ada", email: None, last: Some(ip("10.0.0.1")), logins: vec![ip("10.0.0.2"), ip("10.0.0.3")] });
    // Each text is the input's bytes, not a copy of them.
    let within = |text: &str| bytes.as_ptr_range().contains(&text.as_ptr());
    assert!(within(user.name) && within(user.last.as_ref().unwrap().ip) && user.logins.iter().all(|l| within(l.ip)));
    // Asked for whole, what is under a name is all there.
    let user: User = project(&bytes, &["name", "last", "logins.ip", "logins.agent"]).unwrap();
    assert_eq!(user.last, Some(Login { ip: "10.0.0.1", agent: Some("curl") }));
    assert_eq!(user.logins[1], Login { ip: "10.0.0.3", agent: Some("lynx") });
}

#[test]
fn a_projection_s_errors_are_at_bytes_of_its_input() {
    #[derive(parso_bson::ReadBson, Debug)]
    #[allow(dead_code)]
    struct Row<'a> {
        b: Inner<'a>,
    }
    #[derive(parso_bson::ReadBson, Debug)]
    #[allow(dead_code)]
    struct Inner<'a> {
        c: &'a str,
        n: Option<i32>,
    }
    let mut bytes = write(&doc! { "a": "first", "b": { "x": 1, "c": "text", "n": "not a number" } }).unwrap();
    // Text that is not UTF-8, at its own byte of the whole input.
    let t = bytes.windows(4).position(|w| w == b"text").unwrap();
    bytes[t + 1] = 0xFF;
    let e = project::<Row>(&bytes, &["b.c"]).unwrap_err();
    assert!(e.to_string().contains(&format!("at byte {}", t + 1)), "{e}");
    assert_eq!(e.offset(), Some(t + 1));
    // A value of another type than the field's, at its element's first byte.
    bytes[t + 1] = b'e';
    let n = bytes.windows(3).position(|w| w == [0x02, b'n', 0]).unwrap();
    let e = project::<Row>(&bytes, &["b.c", "b.n"]).unwrap_err();
    assert_eq!(e.offset(), Some(n), "{e}");
    // Asked for alone, what is wrong in what is not asked for is not seen.
    let row: Row = project(&bytes, &["b.c"]).unwrap();
    assert_eq!(row.b.c, "text");
}

#[test]
fn a_projection_does_not_look_into_what_it_passes_over() {
    // A document not asked for, damaged inside: a type no element has.
    let mut bytes = write(&doc! { "skip": { "k": 1, "deep": [1, 2] }, "a": 1, "arr": [{ "k": 2 }] }).unwrap();
    let k = bytes.windows(2).position(|w| w == b"k\0").unwrap() - 1;
    bytes[k] = 0x42;
    assert!(read::<Value>(&bytes).is_err());
    assert_eq!(pv(&bytes, &["a"]).unwrap(), doc! { "a": 1 });
    // Its length past its document's is still refused.
    let mut long = write(&doc! { "skip": { "k": 1 }, "a": 1 }).unwrap();
    long[9] = 0x7F;
    assert!(pv(&long, &["a"]).is_err());
}

#[test]
fn doc_is_bson_s() {
    let id = ObjectId::parse_str("5f2b8c1e9d1e8a3b4c5d6e7f").unwrap();
    let their_id = bson::oid::ObjectId::parse_str("5f2b8c1e9d1e8a3b4c5d6e7f").unwrap();
    let name = String::from("ada");
    let key = "k";
    let ours = doc! {
        "_id": id,
        "name": name.as_str(),
        "n": -3,
        "big": 1i64 << 40,
        "f": 2.5,
        "ok": true,
        "none": null,
        "opt": Option::<i32>::None,
        "tags": ["a", 1, [2, { "x": "y" }], null],
        "at": DateTime::from_millis(1_000),
        "empty": {},
        "arr": [],
        [key]: { "deep": { "deeper": 1 + 2 } },
    };
    let theirs = bson::doc! {
        "_id": their_id,
        "name": "ada",
        "n": -3,
        "big": 1i64 << 40,
        "f": 2.5,
        "ok": true,
        "none": null,
        "opt": Bson::Null,
        "tags": ["a", 1, [2, { "x": "y" }], null],
        "at": bson::DateTime::from_millis(1_000),
        "empty": {},
        "arr": [],
        "k": { "deep": { "deeper": 3 } },
    };
    assert_eq!(write(&ours).unwrap(), bson::serialize_to_vec(&theirs).unwrap());
    assert_eq!(ours.get_path("tags.2.1.x"), Some(&Value::String("y".into())));
}

#[test]
fn an_object_id_is_bson_s() {
    let before = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    let (a, b) = (ObjectId::new(), ObjectId::new());
    assert_ne!(a, b);
    assert_eq!(a.bytes()[4..9], b.bytes()[4..9], "one process");
    let count = |id: ObjectId| u32::from_be_bytes([0, id.0[9], id.0[10], id.0[11]]);
    assert_eq!(count(b), (count(a) + 1) & 0xFF_FFFF);
    assert!(a.timestamp() >= before && a.timestamp() <= std::time::SystemTime::now());
    let theirs = bson::oid::ObjectId::from_bytes(a.bytes());
    assert_eq!(a.to_hex(), theirs.to_hex());
    assert_eq!(a.timestamp(), theirs.timestamp().to_system_time());
    assert_eq!(ObjectId::parse_str(&a.to_hex().to_uppercase()).unwrap(), a);
    assert_eq!(a.to_string().parse::<ObjectId>().unwrap(), a);
    for bad in ["", "5f2b8c1e9d1e8a3b4c5d6e7", "5f2b8c1e9d1e8a3b4c5d6e7g", "5f2b8c1e9d1e8a3b4c5d6e7f0"] {
        assert!(ObjectId::parse_str(bad).is_err(), "{bad}");
        assert!(bson::oid::ObjectId::parse_str(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_uuid_is_bson_s() {
    let text = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    let ours = Uuid::parse_str(text).unwrap();
    let theirs = bson::Uuid::parse_str(text).unwrap();
    assert_eq!(ours.bytes(), theirs.bytes());
    assert_eq!(ours.to_string(), theirs.to_string());
    assert_eq!(Uuid::parse_str(&text.replace('-', "").to_uppercase()).unwrap(), ours);
    #[derive(parso_bson::ReadBson, parso_bson::WriteBson, Debug, PartialEq)]
    struct Row {
        id: Uuid,
    }
    #[derive(serde::Serialize)]
    struct TheirRow {
        id: bson::Uuid,
    }
    let bytes = write(&Row { id: ours }).unwrap();
    assert_eq!(bytes, bson::serialize_to_vec(&TheirRow { id: theirs }).unwrap());
    assert_eq!(read::<Row>(&bytes).unwrap(), Row { id: ours });
    // Bytes of another subtype or length are no UUID.
    let other = write(&doc! { "id": Binary { subtype: 3, bytes: Cow::Owned(ours.bytes().to_vec()) } }).unwrap();
    assert!(read::<Row>(&other).unwrap_err().to_string().contains("subtype 3"));
    let v4 = Uuid::new();
    assert_eq!((v4.0[6] >> 4, v4.0[8] >> 6), (4, 2));
    assert_ne!(v4, Uuid::new());
    for bad in ["67e55044-10b1-426f-9247-bb680e5fe0c", "67e5504410b1-426f-9247-bb680e5fe0c8-", "x7e55044-10b1-426f-9247-bb680e5fe0c8"] {
        assert!(Uuid::parse_str(bad).is_err(), "{bad}");
    }
}

/// Whether sixteen bytes hold a coefficient of the first form past
/// 10^34 - 1, which the spec (after IEEE 754-2008 §3.5.2) has be zero.
fn past_the_coefficient(bytes: [u8; 16]) -> bool {
    let bits = u128::from_le_bytes(bytes);
    (bits >> 125) & 3 != 3 && (bits >> 122) & 0x1F < 0x1E && bits & ((1 << 113) - 1) > 10u128.pow(34) - 1
}

#[test]
fn a_date_past_9999_is_canonical_where_bson_writes_another() {
    // 10000-01-01T00:00:00Z: Extended JSON's relaxed `$date` is RFC 3339
    // for the years 1970 to 9999 and the canonical form past them; `bson`
    // turns the date into `time`'s, saturating at its greatest, and
    // writes that one, a nanosecond before.
    let at = DateTime::from_millis(253_402_300_800_000);
    let ours = doc! { "d": at }.to_extjson_string(Mode::Relaxed).unwrap();
    assert_eq!(ours, r#"{"d":{"$date":{"$numberLong":"253402300800000"}}}"#);
    let theirs = Bson::Document(bson::doc! { "d": bson::DateTime::from_millis(253_402_300_800_000) }).into_relaxed_extjson();
    assert_eq!(serde_json::to_string(&theirs).unwrap(), r#"{"d":{"$date":"9999-12-31T23:59:59.999999999Z"}}"#);
}

#[test]
fn dates_and_decimals_at_their_edges() {
    // RFC 3339 with an offset, and a fraction cut to the millisecond.
    assert_eq!(DateTime::parse_rfc3339("2012-12-24T13:15:30.5019+01:00").unwrap(), DateTime::from_millis(1_356_351_330_501));
    for bad in ["2012-02-30T00:00:00Z", "2012-12-24 12:15:30Z", "2012-12-24T12:15:30", "2012-12-24T24:00:00Z", "2012-12-24T12:15:30.Z"] {
        assert!(DateTime::parse_rfc3339(bad).is_err(), "{bad}");
    }
    assert_eq!(DateTime::from_millis(-1).to_rfc3339().unwrap(), "1969-12-31T23:59:59.999Z");
    assert_eq!(DateTime::from_millis(253_402_300_800_000).to_rfc3339(), None);
    assert_eq!(DateTime::MAX.to_string(), format!("{} ms", i64::MAX));
    // The spec's corpus's texts (bson-corpus decimal128-1.json and -7.json).
    for (text, shown) in [
        ("0", "0"), ("-0", "-0"), ("1.000", "1.000"), ("0.0000001", "1E-7"), ("1E+3", "1E+3"),
        ("1234567890123456789012345678901234E+1", "1.234567890123456789012345678901234E+34"),
        ("12345678901234567890123456789012345", "error"),
        ("1E+6144", "1.000000000000000000000000000000000E+6144"), ("0E+9999", "0E+6111"), ("0E-9999", "0E-6176"),
        ("-Infinity", "-Infinity"), ("inf", "Infinity"), ("-NaN", "NaN"), (".5", "0.5"), ("1.", "1"),
    ] {
        match text.parse::<Decimal128>() {
            Ok(d) => assert_eq!(d.to_string(), shown, "{text}"),
            Err(_) => assert_eq!("error", shown, "{text}"),
        }
    }
    let _ = "12345678901234567890123456789012345".parse::<Decimal128>().map(|d| d.to_string());
    for bad in ["", ".", "E3", "1E", "1.2.3", "0x1", "1E+6145", "1E-6177", "1234567890123456789012345678901234E+6112", "12345678901234567890123456789012341"] {
        assert!(bad.parse::<Decimal128>().is_err(), "{bad}");
    }
    assert_eq!(Decimal128::ZERO.to_string(), "0");
}

#[test]
fn extended_json_s_wrappers_held_to_their_shapes() {
    let canonical = r#"{"a":{"$uuid":"67e55044-10b1-426f-9247-bb680e5fe0c8"},"b":{"$regularExpression":{"pattern":"x","options":"mi"}},"c":{"$dbPointer":{"$ref":"db.c","$id":{"$oid":"5f2b8c1e9d1e8a3b4c5d6e7f"}}},"d":{"$date":"1960-01-01T00:00:00Z"},"e":{"$x":1}}"#;
    let v = Value::parse_extjson(canonical).unwrap();
    assert_eq!(v.get("a"), Some(&Value::Binary(Uuid::parse_str("67e55044-10b1-426f-9247-bb680e5fe0c8").unwrap().into())));
    assert_eq!(v.get("d"), Some(&Value::DateTime(DateTime::from_millis(-315_619_200_000))));
    assert!(matches!(v.get("e"), Some(Value::Document(_))));
    // Written back, the options in their letters' order, a date before 1970 canonical in relaxed too.
    let relaxed = v.to_extjson_string(Mode::Relaxed).unwrap();
    assert!(relaxed.contains(r#""options":"im""#) && relaxed.contains(r#"{"$date":{"$numberLong":"-315619200000"}}"#), "{relaxed}");
    for bad in [
        r#"{"$oid":"5f2b"}"#, r#"{"$numberInt":"1.5"}"#, r#"{"$numberInt":"2147483648"}"#, r#"{"$numberLong":" 1"}"#,
        r#"{"$binary":{"base64":"AA==","subType":"100"}}"#, r#"{"$binary":{"base64":"A","subType":"00"}}"#,
        // Bits under the padding that are not zero: two texts of one value.
        r#"{"$binary":{"base64":"AB==","subType":"00"}}"#,
        r#"{"$timestamp":{"t":-1,"i":0}}"#, r#"{"$minKey":2}"#, r#"{"$date":"yesterday"}"#, r#"{"$numberDouble":"one"}"#,
        r#"{"$code":"x","$scope":1}"#,
    ] {
        assert!(Value::parse_extjson(bad).is_err(), "{bad}");
        let theirs: serde_json::Value = serde_json::from_str(bad).unwrap();
        assert!(Bson::try_from(theirs).is_err() || bad.contains("subType\":\"100") || bad.contains("$numberLong"), "bson takes {bad}");
    }
    // Relaxed `-0.0` is the canonical form (the spec's conversion table:
    // relaxed is canonical for a float not finite or negative zero); `bson`
    // writes the number.
    let z = doc! { "z": -0.0 };
    assert_eq!(z.to_extjson_string(Mode::Relaxed).unwrap(), r#"{"z":{"$numberDouble":"-0.0"}}"#);
    let theirs = Bson::Document(bson::doc! { "z": -0.0 }).into_relaxed_extjson();
    assert_eq!(serde_json::to_string(&theirs).unwrap(), r#"{"z":-0.0}"#);
    // And a float in the corpus's notation where `bson` writes its digits.
    assert_eq!(doc! { "f": 1e300 }.to_extjson_string(Mode::Canonical).unwrap(), r#"{"f":{"$numberDouble":"1.0E+300"}}"#);
}

#[allow(dead_code)]
fn unused(_: Timestamp, _: Regex<'_>) {}
