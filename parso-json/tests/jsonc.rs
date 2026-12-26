//! JSONC (comments and trailing commas) read into the types JSON reads,
//! and JSON Pointer: `at` over the text against `Value::pointer` over the
//! value read whole, and both against serde_json's `pointer`.

use parso_json::{ReadJson, Value};
use proptest::prelude::*;

#[derive(ReadJson, Debug, PartialEq)]
struct Settings<'a> {
    name: &'a str,
    tab: u32,
    words: Vec<String>,
    nested: Option<Inner>,
}

#[derive(ReadJson, Debug, PartialEq)]
struct Inner {
    on: bool,
}

#[test]
fn a_derived_type_reads_jsonc() {
    let text = "// the editor's
{
    /* a name */ \"name\": \"ed\", // and its tab
    \"tab\": 4,
    \"words\": [\"a\", /* between */ \"b\",],
    \"nested\": {\"on\": true,},
}
// the end, with no line end after it";
    let s: Settings = parso_json::jsonc::read(text).unwrap();
    assert_eq!(s, Settings { name: "ed", tab: 4, words: vec!["a".into(), "b".into()], nested: Some(Inner { on: true }) });
    // JSON's reader refuses it, at the first comment.
    assert_eq!(parso_json::read::<Settings>(text).unwrap_err().offset(), Some(0));
}

#[test]
fn a_value_reads_jsonc() {
    let v: Value = parso_json::jsonc::read("[1, /**/ 2, {\"a\": [],},]").unwrap();
    assert_eq!(parso_json::write(&v).unwrap(), r#"[1,2,{"a":[]}]"#);
    let v: Value = parso_json::jsonc::read("/* only */ null /* comments ** around */").unwrap();
    assert!(v.is_null());
    // A comment's text is no token: `/*` in a string is text.
    let v: Value = parso_json::jsonc::read(r#"["/* not */", "// nor"]"#).unwrap();
    assert_eq!(v[0].as_str(), Some("/* not */"));
    assert_eq!(v[1].as_str(), Some("// nor"));
}

#[test]
fn what_jsonc_refuses() {
    for (text, at) in [
        ("[,]", 1),
        ("[1,,]", 3),
        ("{,}", 1),
        ("{\"a\":,}", 5),
        ("[1,] ,", 5),
        ("/* open", 0),
        ("[1 /* a */ 2]", 11),
        ("[1] x", 4),
    ] {
        let e = parso_json::jsonc::read::<Value>(text).unwrap_err();
        assert_eq!(e.offset(), Some(at), "{text}: {e}");
    }
    // A bare comma after a key is still no member.
    assert!(parso_json::jsonc::read::<Value>("{\"a\",}").is_err());
}

#[test]
fn an_error_is_at_its_byte_in_the_text_with_comments() {
    #[derive(ReadJson, Debug)]
    #[allow(dead_code)]
    struct P {
        x: u8,
    }
    let text = "{ // x is a byte\n  \"x\": 300, }";
    let e = parso_json::jsonc::read::<P>(text).unwrap_err();
    assert_eq!(e.offset(), Some(text.find("300").unwrap()));
    assert_eq!(e.path_text(), "x");
}

#[derive(ReadJson, Debug, PartialEq)]
struct User<'a> {
    name: &'a str,
    #[parso(default)]
    age: u32,
}

#[test]
fn at_reads_what_a_pointer_names() {
    let doc = r#"{"users": [{"name": "ann"}, {"name": "bo", "age": 3}], "a/b": {"m~n": 7}, "": 1, "n": 2}"#;
    assert_eq!(parso_json::at::<User>(doc, "/users/1").unwrap(), Some(User { name: "bo", age: 3 }));
    assert_eq!(parso_json::at::<u32>(doc, "/users/1/age").unwrap(), Some(3));
    assert_eq!(parso_json::at::<&str>(doc, "/users/0/name").unwrap(), Some("ann"));
    assert_eq!(parso_json::at::<u32>(doc, "/a~1b/m~0n").unwrap(), Some(7));
    assert_eq!(parso_json::at::<u32>(doc, "/").unwrap(), Some(1));
    assert_eq!(parso_json::at::<u32>(doc, "/n").unwrap(), Some(2));
    // What is not there.
    for missing in ["/users/2", "/users/-", "/users/01", "/users/x", "/nope", "/n/0", "/users/0/age"] {
        assert_eq!(parso_json::at::<Value>(doc, missing).unwrap(), None, "{missing}");
    }
    // The whole document.
    assert!(parso_json::at::<Value>(doc, "").unwrap().is_some());
    // A pointer that is none.
    assert!(parso_json::at::<Value>(doc, "users").is_err());
    assert!(parso_json::at::<Value>(doc, "/a~2").is_err());
    // A value of another type than asked, with its path.
    let e = parso_json::at::<u32>(doc, "/users/0/name").unwrap_err();
    assert_eq!(e.path_text(), "users[0].name");
    // The rest of the document is held to the grammar after the value is
    // found, and before it.
    assert!(parso_json::at::<u32>(r#"{"a": 1, "b": [1,,2]}"#, "/a").is_err());
    assert!(parso_json::at::<u32>(r#"{"b": [1,,2], "a": 1}"#, "/a").is_err());
    assert!(parso_json::at::<u32>(r#"{"a": 1} 2"#, "/a").is_err());
    // An escaped key is read before it is compared.
    assert_eq!(parso_json::at::<u32>(r#"{"a": 5}"#, "/a").unwrap(), Some(5));
    // Two of a key: the first.
    assert_eq!(parso_json::at::<u32>(r#"{"a": 1, "a": 2}"#, "/a").unwrap(), Some(1));
    // And of JSONC.
    assert_eq!(parso_json::jsonc::at::<u32>("{/*x*/\"a\": [1, 2,],}", "/a/1").unwrap(), Some(2));
}

#[test]
fn value_accessors() {
    let v: Value = parso_json::read(r#"{"a": {"b": [10, -2, 3.5, "s", true, null]}, "k": 1, "k": 2}"#).unwrap();
    assert_eq!(v["a"]["b"][0].as_u64(), Some(10));
    assert_eq!(v["a"]["b"][1].as_i64(), Some(-2));
    assert_eq!(v["a"]["b"][1].as_u64(), None);
    assert_eq!(v["a"]["b"][2].as_i64(), None);
    assert_eq!(v["a"]["b"][2].as_f64(), Some(3.5));
    assert_eq!(v["a"]["b"][2].as_number().map(|n| n.as_str()), Some("3.5"));
    assert_eq!(v["a"]["b"][3].as_str(), Some("s"));
    assert_eq!(v["a"]["b"][4].as_bool(), Some(true));
    assert!(v["a"]["b"][5].is_null());
    assert!(v["a"]["b"][9].is_null());
    assert!(v["nope"]["deeper"][3].is_null());
    assert_eq!(v["a"]["b"].as_array().map(Vec::len), Some(6));
    assert_eq!(v.get("k").and_then(Value::as_u64), Some(1));
    assert_eq!(v.as_object().map(Vec::len), Some(3));
    assert_eq!(v.pointer("/a/b/3"), Some(&Value::String("s".into())));
    assert_eq!(v.pointer(""), Some(&v));
    assert_eq!(v.pointer("a"), None);
    let mut v = v;
    *v.pointer_mut("/a/b/0").unwrap() = Value::Bool(false);
    v.get_mut("k").map(|k| *k = Value::Null);
    assert_eq!(parso_json::write(&v).unwrap(), r#"{"a":{"b":[false,-2,3.5,"s",true,null]},"k":null,"k":2}"#);
}

// --- properties ------------------------------------------------------

/// A JSON value with no key twice in an object, where serde_json keeps
/// the last and the pointer here the first.
fn value() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::Bool),
        any::<i32>().prop_map(|n| serde_json::Value::from(n)),
        "[a-c~/ ]{0,3}".prop_map(serde_json::Value::String),
    ];
    leaf.prop_recursive(4, 40, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(serde_json::Value::Array),
            prop::collection::btree_map("[a-c~/]{0,2}", inner, 0..5)
                .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
        ]
    })
}

/// Every pointer into `v`, and some into nothing beside each.
fn pointers(v: &serde_json::Value, at: String, out: &mut Vec<String>) {
    out.push(at.clone());
    let escape = |k: &str| k.replace('~', "~0").replace('/', "~1");
    match v {
        serde_json::Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                pointers(item, format!("{at}/{i}"), out);
            }
            out.push(format!("{at}/{}", items.len()));
            out.push(format!("{at}/-"));
        }
        serde_json::Value::Object(map) => {
            for (k, item) in map {
                pointers(item, format!("{at}/{}", escape(k)), out);
            }
            out.push(format!("{at}/zz"));
        }
        _ => out.push(format!("{at}/0")),
    }
}

/// `text` with a comment between every two tokens of it, as a JSONC
/// file might have them, and a trailing comma in every container that
/// has an item, by `seed`'s bits.
fn commented(v: &serde_json::Value, seed: u64, out: &mut String, n: &mut u32) {
    fn bit(seed: u64, n: &mut u32) -> bool {
        *n = n.wrapping_add(1);
        seed.rotate_left(*n) & 1 == 1
    }
    let comment = |out: &mut String, on: bool, line: bool| match (on, line) {
        (false, _) => out.push(' '),
        (true, true) => out.push_str(" // a /* line */ comment\n"),
        (true, false) => out.push_str("/* a ** block // */"),
    };
    match v {
        serde_json::Value::Array(items) => {
            out.push('[');
            for item in items {
                { let (on, line) = (bit(seed, n), bit(seed, n)); comment(out, on, line); }
                commented(item, seed, out, n);
                out.push(',');
            }
            if !items.is_empty() && !bit(seed, n) {
                out.pop();
            }
            { let (on, line) = (bit(seed, n), bit(seed, n)); comment(out, on, line); }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            out.push('{');
            for (k, item) in map {
                { let (on, line) = (bit(seed, n), bit(seed, n)); comment(out, on, line); }
                out.push_str(&serde_json::to_string(k).unwrap());
                { let (on, line) = (bit(seed, n), bit(seed, n)); comment(out, on, line); }
                out.push(':');
                commented(item, seed, out, n);
                { let (on, line) = (bit(seed, n), bit(seed, n)); comment(out, on, line); }
                out.push(',');
            }
            if !map.is_empty() && !bit(seed, n) {
                out.pop();
            }
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn jsonc_reads_what_json_reads_of_it(v in value(), seed in any::<u64>()) {
        let plain = serde_json::to_string(&v).unwrap();
        let mut text = String::from("// head\n");
        commented(&v, seed, &mut text, &mut 0);
        text.push_str("/* tail */");
        let ours: Value = parso_json::jsonc::read(&text).unwrap();
        let theirs: Value = parso_json::read(&plain).unwrap();
        prop_assert_eq!(&ours, &theirs);
        // A trailing comma or a comment is JSON's error, unless none was put.
        prop_assert_eq!(parso_json::read::<Value>(&text).is_ok(), false);
    }

    #[test]
    fn a_pointer_is_what_serde_json_says(v in value()) {
        let text = serde_json::to_string(&v).unwrap();
        let whole: Value = parso_json::read(&text).unwrap();
        let mut all = Vec::new();
        pointers(&v, String::new(), &mut all);
        for p in &all {
            let theirs = v.pointer(p).map(|t| serde_json::to_string(t).unwrap());
            let by_text = parso_json::at::<Value>(&text, p).unwrap().map(|o| parso_json::write(&o).unwrap());
            let by_value = whole.pointer(p).map(|o| parso_json::write(o).unwrap());
            prop_assert_eq!(&by_text, &theirs, "at {}", p);
            prop_assert_eq!(&by_value, &theirs, "pointer {}", p);
        }
    }
}
