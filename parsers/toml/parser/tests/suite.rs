//! The format's own test suite, `toml-test`, for version 1.1.0: every
//! valid document read to what the suite says it is, and to what the
//! `toml` crate reads it as; every invalid one refused.

use parso_toml::{Datetime, Document, Offset, Value};
use serde_json::Value as Json;
use std::collections::HashSet;
use std::path::Path;

fn in_version() -> HashSet<&'static Path> {
    toml_test_data::version("1.1.0").collect()
}

/// A date or time as the `toml` crate has it, which is what ours is held to.
fn same_datetime(ours: &Datetime, theirs: &toml::value::Datetime) -> bool {
    let date = match (ours.date(), theirs.date) {
        (Some(a), Some(b)) => (a.year(), a.month(), a.day()) == (b.year, b.month, b.day),
        (None, None) => true,
        _ => false,
    };
    let time = match (ours.time(), theirs.time) {
        (Some(a), Some(b)) => {
            (a.hour(), a.minute(), a.second(), a.nanosecond()) == (b.hour, b.minute, b.second.unwrap_or(0), b.nanosecond.unwrap_or(0))
        }
        (None, None) => true,
        _ => false,
    };
    let offset = match (ours.offset(), theirs.offset) {
        (Some(a), Some(toml::value::Offset::Z)) => a == Offset::Z,
        (Some(a), Some(toml::value::Offset::Custom { minutes })) => a.as_minutes() == Some(minutes),
        (None, None) => true,
        _ => false,
    };
    date && time && offset
}

/// Whether `ours` is what the suite's tagged JSON says.
fn agrees(ours: &Value, expected: &Json) -> bool {
    match (ours, expected) {
        (Value::Table(table), Json::Object(map)) if !map.contains_key("type") || !map.contains_key("value") || map.len() != 2 || !map["type"].is_string() => {
            table.len() == map.len() && table.iter().all(|(k, v)| map.get(&**k).is_some_and(|e| agrees(v, e)))
        }
        (Value::Array(items), Json::Array(list)) => items.len() == list.len() && items.iter().zip(list).all(|(v, e)| agrees(v, e)),
        (scalar, Json::Object(map)) => {
            let (Some(kind), Some(text)) = (map["type"].as_str(), map["value"].as_str()) else {
                return false;
            };
            match (scalar, kind) {
                (Value::String(s), "string") => s == text,
                (Value::Integer(n), "integer") => text.parse() == Ok(*n),
                (Value::Float(f), "float") => {
                    let e: f64 = text.parse().unwrap();
                    (f.is_nan() && e.is_nan()) || *f == e
                }
                (Value::Boolean(b), "bool") => text.parse() == Ok(*b),
                (Value::Datetime(d), "datetime" | "datetime-local" | "date-local" | "time-local") => {
                    same_datetime(d, &text.parse().unwrap())
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Whether `ours` is what the `toml` crate read.
fn agrees_with_crate(ours: &Value, theirs: &toml::Value) -> bool {
    match (ours, theirs) {
        (Value::String(a), toml::Value::String(b)) => a == b,
        (Value::Integer(a), toml::Value::Integer(b)) => a == b,
        (Value::Float(a), toml::Value::Float(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
        (Value::Boolean(a), toml::Value::Boolean(b)) => a == b,
        (Value::Datetime(a), toml::Value::Datetime(b)) => same_datetime(a, b),
        (Value::Array(a), toml::Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| agrees_with_crate(a, b)),
        (Value::Table(a), toml::Value::Table(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(&**k).is_some_and(|b| agrees_with_crate(v, b)))
        }
        _ => false,
    }
}

#[test]
fn every_valid_document_reads_as_the_suite_says() {
    let version = in_version();
    let (mut count, mut failed) = (0, Vec::new());
    for case in toml_test_data::valid().filter(|case| version.contains(case.name())) {
        count += 1;
        let input = std::str::from_utf8(case.fixture()).expect("a valid document is UTF-8");
        let expected: Json = serde_json::from_slice(case.expected()).unwrap();
        let doc = match Document::parse(input) {
            Ok(doc) => doc,
            Err(e) => {
                failed.push(format!("{}: refused, {e}", case.name().display()));
                continue;
            }
        };
        let value: Value = doc.read().unwrap();
        if !agrees(&value, &expected) {
            failed.push(format!("{}: read as {value:?}", case.name().display()));
        }
        match toml::from_str::<toml::Table>(input) {
            Ok(theirs) if !agrees_with_crate(&value, &toml::Value::Table(theirs.clone())) => {
                failed.push(format!("{}: the `toml` crate read {theirs:?}", case.name().display()));
            }
            _ => {}
        }
    }
    assert!(count > 150, "{count} cases");
    assert!(failed.is_empty(), "{} of {count}:\n{}", failed.len(), failed.join("\n"));
}

#[test]
fn every_invalid_document_is_refused() {
    let version = in_version();
    let (mut count, mut failed) = (0, Vec::new());
    for case in toml_test_data::invalid().filter(|case| version.contains(case.name())) {
        count += 1;
        // A document that is not UTF-8 is refused by being no `&str`.
        let Ok(input) = std::str::from_utf8(case.fixture()) else {
            continue;
        };
        if let Ok(doc) = Document::parse(input) {
            failed.push(format!("{}: read as {:?}", case.name().display(), doc.read::<Value>().unwrap()));
        }
    }
    assert!(count > 300, "{count} cases");
    assert!(failed.is_empty(), "{} of {count}:\n{}", failed.len(), failed.join("\n"));
}

/// `input` read with the line ends beside a `=` taken out, the first of
/// them at `offset`, where it was refused for one.
fn joined(input: &str, mut offset: usize) -> Option<Value<'static>> {
    let mut input = input.to_string();
    for _ in 0..8 {
        let blank = input[offset..].len() - input[offset..].trim_start().len();
        let beside = input[..offset].trim_end().ends_with('=') || input[offset + blank..].starts_with('=');
        if blank == 0 || !beside {
            return None;
        }
        input.replace_range(offset..offset + blank, " ");
        match Document::parse(&input) {
            Ok(doc) => return Some(owned(doc.read().unwrap())),
            Err(e) => offset = e.offset().unwrap(),
        }
    }
    None
}

fn owned(value: Value) -> Value<'static> {
    match value {
        Value::String(text) => Value::String(text.into_owned().into()),
        Value::Integer(n) => Value::Integer(n),
        Value::Float(f) => Value::Float(f),
        Value::Boolean(b) => Value::Boolean(b),
        Value::Datetime(d) => Value::Datetime(d),
        Value::Array(items) => Value::Array(items.into_iter().map(owned).collect()),
        Value::Table(table) => Value::Table(table.into_iter().map(|(k, v)| (k.into_owned().into(), owned(v))).collect()),
    }
}

/// Documents of the suite with a byte changed, dropped or doubled: read
/// alike by this crate and the `toml` crate, or refused by both.
#[test]
fn damage_is_read_alike_or_refused_alike() {
    let version = in_version();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut count, mut both, mut failed) = (0, 0, Vec::new());
    for case in toml_test_data::valid().filter(|case| version.contains(case.name())) {
        let fixture = case.fixture();
        if fixture.is_empty() {
            continue;
        }
        for _ in 0..300 {
            let mut bytes = fixture.to_vec();
            let at = next() as usize % bytes.len();
            match next() % 4 {
                0 => {
                    bytes.remove(at);
                }
                1 => bytes.insert(at, bytes[at]),
                2 => bytes[at] = b"\n\"'[]{}=.,#\\ -:0TZ_ex+"[next() as usize % 22],
                _ => bytes.swap(at, next() as usize % fixture.len()),
            }
            let Ok(input) = std::str::from_utf8(&bytes) else {
                continue;
            };
            count += 1;
            let ours = Document::parse(input);
            let theirs = toml::from_str::<toml::Table>(input);
            match (&ours, &theirs) {
                (Ok(doc), Ok(theirs)) => {
                    both += 1;
                    let value: Value = doc.read().unwrap();
                    if !agrees_with_crate(&value, &toml::Value::Table(theirs.clone())) {
                        failed.push(format!("{input:?}: {value:?} here, {theirs:?} there"));
                    }
                }
                (Err(_), Err(_)) => {}
                (Ok(_), Err(e)) => failed.push(format!("{input:?}: read here, refused there: {}", e.message())),
                // The one thing known to be read there and not here: a line's end
                // beside the `=` of an inline table's key, where the format's
                // grammar has spaces and no more. Without it both read the same.
                (Err(e), Ok(theirs)) => match joined(input, e.offset().unwrap()) {
                    Some(value) if agrees_with_crate(&value, &toml::Value::Table(theirs.clone())) => {}
                    _ => failed.push(format!("{input:?}: read there, refused here: {e}")),
                },
            }
        }
    }
    assert!(count > 20_000 && both > 2_000, "{count} cases, {both} read by both");
    failed.truncate(12);
    assert!(failed.is_empty(), "of {count}:\n{}", failed.join("\n"));
}

/// The scan `lexer!` emits against the engine it is the emission of, on
/// the suite and on damage: the same tokens, or the same refusal. Two of
/// the lexer's modes are scanned from their automaton's tables, which
/// nothing else in the workspace is.
#[test]
fn the_emitted_scan_is_the_engines() {
    use parso_toml::grammar::toml::token as tomllex;
    let stepper = &tomllex::IR;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let fixtures: Vec<Vec<u8>> = toml_test_data::valid()
        .map(|case| case.fixture().to_vec())
        .chain(toml_test_data::invalid().map(|case| case.fixture().to_vec()))
        .collect();
    let (mut count, mut refused) = (0, 0);
    for fixture in &fixtures {
        for round in 0..40 {
            let mut bytes = fixture.clone();
            if round > 0 && !bytes.is_empty() {
                let at = next() as usize % bytes.len();
                bytes[at] = b"\n\"'[]{}=.,#\\ -:0TZ_ex+\r\t"[next() as usize % 24];
            }
            let Ok(input) = std::str::from_utf8(&bytes) else {
                continue;
            };
            count += 1;
            match (tomllex::structural(input), stepper.spans(input)) {
                (Ok(emitted), Ok(engine)) => {
                    let emitted: Vec<(usize, usize, usize)> =
                        emitted.kinds.iter().zip(&emitted.spans).map(|(&k, &(from, to))| (k as usize, from as usize, to as usize)).collect();
                    let engine: Vec<(usize, usize, usize)> = engine.iter().map(|s| (s.kind, s.start, s.start + s.len)).collect();
                    assert_eq!(emitted, engine, "{input:?}");
                }
                (Err(emitted), Err(engine)) => {
                    refused += 1;
                    assert_eq!(emitted, engine, "{input:?}");
                }
                (emitted, engine) => panic!("{input:?}: {:?} emitted, {:?} by the engine", emitted.map(|_| ()), engine.map(|_| ())),
            }
        }
    }
    assert!(count > 20_000 && refused > 3_000, "{count} cases, {refused} refused");
}
