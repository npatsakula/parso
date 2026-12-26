//! Do the TOML readers hold to the `toml` crate? On each document, this
//! workspace's `Cargo.lock` and the JSON corpus's objects written as TOML, and on
//! seeded damage to it, the verdicts that have to line up: the document put
//! together and the `toml` crate's table, the derived struct and the same struct
//! through `serde`.
//!
//! What must hold:
//! * a document is read here exactly when the `toml` crate reads it, and to the
//!   same tree;
//! * a struct is only read out of a document that is one;
//! * a struct that both derives read is the same struct.
//!
//! Counted and not held: a struct one derive reads and the other refuses, which is
//! a difference of the derives and not of the format. The `toml` crate takes a
//! line's end beside the `=` of an inline table's key, which the format's grammar
//! does not; damage that makes one is passed over.
//!
//! usage: tomlagree CORPORA_DIR
use parso_plan_lab::docs::*;
use parso_plan_lab::toml_of;
use parso_toml::{Document, Value};
use serde::Deserialize;

#[derive(Default)]
struct Tally {
    read: usize,
    refused: usize,
    one_sided: usize,
    wrong: usize,
}

fn same(ours: &Value, theirs: &toml::Value) -> bool {
    match (ours, theirs) {
        (Value::String(a), toml::Value::String(b)) => a == b,
        (Value::Integer(a), toml::Value::Integer(b)) => a == b,
        (Value::Float(a), toml::Value::Float(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
        (Value::Boolean(a), toml::Value::Boolean(b)) => a == b,
        // Theirs keeps how many digits a fraction was written in, so each is read from the other's text.
        (Value::Datetime(a), toml::Value::Datetime(b)) => a.to_string().parse::<toml::value::Datetime>().is_ok_and(|a| a == *b),
        (Value::Array(a), toml::Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Table(a), toml::Value::Table(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.get(&**k).is_some_and(|b| same(v, b))),
        _ => false,
    }
}

fn check<T>(name: &str, text: &str, tally: &mut Tally, say: bool)
where T: for<'t> parso_toml::Read<'t, parso_toml::Toml> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let doc = Document::parse(text);
    let theirs = toml::from_str::<toml::Table>(text);
    let typed = doc.as_ref().map_err(Clone::clone).and_then(|doc| doc.read::<T>());
    let serde = toml::from_str::<T>(text);
    if typed.is_ok() { tally.read += 1 } else { tally.refused += 1 }

    let mut wrong = Vec::new();
    match (&doc, &theirs) {
        (Ok(doc), Ok(theirs)) => {
            if !same(&doc.read::<Value>().expect("a tree of any document"), &toml::Value::Table(theirs.clone())) {
                wrong.push("the trees differ".to_string());
            }
        }
        (Err(_), Err(_)) => {}
        (Ok(_), Err(e)) => wrong.push(format!("read here, refused there: {}", e.message())),
        (Err(e), Ok(_)) => {
            let at = e.offset().unwrap_or(0).min(text.len());
            let beside = text[..at].trim_end().ends_with('=') || text[at..].trim_start().starts_with('=');
            if !(beside && text[at..].starts_with(['\n', '\r'])) {
                wrong.push(format!("read there, refused here: {e}"));
            }
        }
    }
    match (&typed, &serde) {
        (Ok(a), Ok(b)) if a != b => wrong.push("the structs differ".to_string()),
        (Ok(_), Err(e)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: parso reads, toml refuses: {}", e.message());
            }
        }
        (Err(e), Ok(_)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: toml reads, parso refuses: {e}");
            }
        }
        _ => {}
    }
    if !wrong.is_empty() {
        tally.wrong += 1;
        if say {
            println!("  {name}: {}", wrong.join("; "));
        }
    }
}

fn run<T>(name: &str, text: &str) -> bool
where T: for<'t> parso_toml::Read<'t, parso_toml::Toml> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let mut whole = Tally::default();
    check::<T>(name, text, &mut whole, true);
    let intact = whole.read == 1 && whole.one_sided == 0 && whole.wrong == 0;
    println!("{name}: {}", if intact { "reads the same through every reader" } else { "DISAGREES INTACT" });

    let mut seed = 0x9E3779B97F4A7C15u64 ^ name.len() as u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut tally = Tally::default();
    for i in 0..200 {
        let mut t = text.as_bytes().to_vec();
        let at = next(t.len());
        // A byte the format gives a meaning as often as not.
        let byte = b"\n\"'[]{}=.,#\\ -:0TZ_e+x"[next(22)];
        let what = match next(4) {
            0 => {
                t.truncate(at);
                "cut".to_string()
            }
            1 => {
                t.insert(at, byte);
                format!("insert {:?}", byte as char)
            }
            2 => {
                t[at] = byte;
                format!("overwrite with {:?}", byte as char)
            }
            _ => format!("delete {:?}", t.remove(at) as char),
        };
        let Ok(t) = String::from_utf8(t) else {
            continue;
        };
        let say = tally.wrong < 3;
        check::<T>(&format!("damage {i} ({what} at byte {at})"), &t, &mut tally, say);
    }
    println!(
        "  damage: {} read, {} refused, {} read by one derive alone, {} disagree",
        tally.read, tally.refused, tally.one_sided, tally.wrong
    );
    !intact || tally.wrong > 0
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("corpora directory"));
    let read = |n: &str| toml_of(&std::fs::read_to_string(dir.join("json").join(n)).unwrap());
    let mut failed = run::<Lock>("Cargo.lock", &lock());
    macro_rules! doc { ($t:ty, $n:literal) => { failed |= run::<$t>(concat!($n, ".toml"), &read(concat!($n, ".json"))); }; }
    doc!(Twitter, "twitter");
    doc!(Citm, "citm_catalog");
    doc!(Canada, "canada");
    doc!(Mesh, "mesh");
    doc!(RandomDoc, "random");
    std::process::exit(failed as i32);
}
