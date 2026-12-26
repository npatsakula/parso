//! Do the typed CBOR readers hold to the grammar? On each real document, the JSON one
//! transcoded, and on seeded damage to it, the verdicts that have to line up: the
//! derived struct, the same struct through `ciborium`, a reader that skips the whole
//! document, the grammar's tree, and `ciborium`'s own tree as a second opinion on what
//! is CBOR.
//!
//! What must hold:
//! * the grammar and `ciborium` agree on what is CBOR, but for a simple value, which
//!   `ciborium` has no value for and refuses;
//! * skipping a document succeeds exactly when the grammar takes it;
//! * a struct is only read out of what the grammar takes;
//! * a struct that both derives read is the same struct.
//!
//! One thing is counted and not held: a struct one derive reads and the other refuses.
//! Every such case seen is `ciborium` refusing what parso reads, for two reasons: it
//! takes no integer for an `f64`, and a JSON document's whole numbers are integers
//! here, so canada and mesh are not read by it intact; and it holds a string it skips
//! to UTF-8, where a skip here is the grammar's and looks into no string.
//!
//! usage: cboragree CORPORA_DIR
use parso_cbor::grammar::cbor;
use parso_plan_lab::docs::*;
use parso_plan_lab::cbor_of;
use serde::Deserialize;

#[derive(Default)]
struct Tally {
    read: usize,
    refused: usize,
    one_sided: usize,
    wrong: usize,
}

fn check<T>(name: &str, bytes: &[u8], tally: &mut Tally, say: bool)
where T: for<'i> parso_cbor::Read<'i, parso_cbor::Cbor> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let grammar = cbor::parse(bytes).is_ok();
    let syntax = {
        let mut rest = bytes;
        ciborium::from_reader::<ciborium::Value, _>(&mut rest).is_ok() && rest.is_empty()
    };
    let skipped = parso_cbor::read::<Skipped>(bytes).is_ok();
    let typed = parso_cbor::read::<T>(bytes);
    let serde = ciborium::from_reader::<T, _>(bytes);
    if typed.is_ok() { tally.read += 1 } else { tally.refused += 1 }

    let mut wrong = Vec::new();
    let simple = bytes.iter().any(|b| matches!(b, 0xe0..=0xf3 | 0xf8));
    if grammar != syntax && !(grammar && simple) {
        wrong.push(format!("grammar {grammar}, ciborium {syntax}"));
    }
    if skipped != grammar {
        wrong.push(format!("skip {skipped}, grammar {grammar}"));
    }
    match (&typed, &serde) {
        (Ok(_), _) if !grammar => wrong.push("a struct read out of what the grammar refuses".to_string()),
        (Ok(a), Ok(b)) if format!("{a:?}") != format!("{b:?}") => wrong.push("the structs differ".to_string()),
        (Ok(_), Err(e)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: parso reads, ciborium refuses: {e}");
            }
        }
        (Err(e), Ok(_)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: ciborium reads, parso refuses: {e}");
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

fn run<T>(name: &str, bytes: &[u8]) -> bool
where T: for<'i> parso_cbor::Read<'i, parso_cbor::Cbor> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let mut whole = Tally::default();
    check::<T>(name, bytes, &mut whole, true);
    let intact = whole.read == 1 && whole.wrong == 0;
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
        let mut t = bytes.to_vec();
        let at = next(t.len());
        // A byte that is some tag as often as not: damage to a count or a kind, and
        // not only to the inside of a string.
        let byte = [0x00, 0x18, 0x40, 0x60, 0x80, 0x9f, 0xa0, 0xbf, 0xc1, 0xf6, 0xf9, 0xfb, 0xff, next(256) as u8, next(256) as u8, next(256) as u8][next(16)];
        let what = match next(4) {
            0 => {
                t.truncate(at);
                "cut".to_string()
            }
            1 => {
                t.insert(at, byte);
                format!("insert {byte:#04x}")
            }
            2 => {
                t[at] = byte;
                format!("overwrite with {byte:#04x}")
            }
            _ => format!("delete {:#04x}", t.remove(at)),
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
    let read = |n: &str| cbor_of(&std::fs::read_to_string(dir.join("json").join(n)).unwrap());
    let mut failed = false;
    macro_rules! doc { ($t:ty, $n:literal) => { failed |= run::<$t>($n, &read($n)); }; }
    doc!(Twitter, "twitter.json");
    doc!(Citm, "citm_catalog.json");
    doc!(Canada, "canada.json");
    doc!(Vec<f64>, "numbers.json");
    doc!(Mesh, "mesh.json");
    doc!(Vec<GithubEvent>, "github_events.json");
    doc!(RandomDoc, "random.json");
    std::process::exit(failed as i32);
}
