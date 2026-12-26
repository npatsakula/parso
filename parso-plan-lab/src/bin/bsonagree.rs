//! Do the typed BSON readers hold to the grammar? On each real document that is an
//! object, the JSON one transcoded, and on seeded damage to it, the verdicts that have
//! to line up: the derived struct, the same struct through the `bson` crate, a reader
//! that skips the whole document, the grammar's tree, our tree of values, and `bson`'s
//! own tree as a second opinion on what is BSON.
//!
//! What must hold:
//! * what `bson` reads as a tree our tree reads, and what our tree reads the grammar
//!   takes: the grammar looks into no string, and a tree holds each to its closing
//!   zero and to UTF-8;
//! * skipping a document succeeds exactly when the grammar takes it;
//! * a struct is only read out of what the grammar takes;
//! * a struct that both derives read is the same struct.
//!
//! Two things are counted and not held: a tree one crate reads and the other refuses,
//! which is `bson` holding the names in an array to UTF-8 where they are not looked
//! at here; and a struct one derive reads and the other refuses, which is `bson`
//! holding a string it skips to UTF-8, where a skip here is the grammar's.
//!
//! usage: bsonagree CORPORA_DIR
use parso_bson::grammar::bson as grammar;
use parso_plan_lab::bson_of;
use parso_plan_lab::docs::*;
use serde::Deserialize;

#[derive(Default)]
struct Tally {
    read: usize,
    refused: usize,
    one_sided: usize,
    one_tree: usize,
    wrong: usize,
}

fn check<T>(name: &str, bytes: &[u8], tally: &mut Tally, say: bool)
where T: for<'i> parso_bson::Read<'i, parso_bson::Bson> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let grammar = grammar::parse(bytes).is_ok();
    let syntax = {
        let mut rest = bytes;
        bson::Document::from_reader(&mut rest).is_ok() && rest.is_empty()
    };
    let tree = parso_bson::read::<parso_bson::Value>(bytes).is_ok();
    let skipped = parso_bson::read::<Skipped>(bytes).is_ok();
    let typed = parso_bson::read::<T>(bytes);
    let serde = bson::deserialize_from_slice::<T>(bytes);
    if typed.is_ok() { tally.read += 1 } else { tally.refused += 1 }

    let mut wrong = Vec::new();
    if syntax && !tree {
        wrong.push("bson reads a tree and parso refuses".to_string());
    }
    if tree && !syntax {
        tally.one_tree += 1;
    }
    if tree && !grammar {
        wrong.push("a tree read out of what the grammar refuses".to_string());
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
                println!("  {name}: parso reads, bson refuses: {e}");
            }
        }
        (Err(e), Ok(_)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: bson reads, parso refuses: {e}");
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
where T: for<'i> parso_bson::Read<'i, parso_bson::Bson> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let mut whole = Tally::default();
    check::<T>(name, bytes, &mut whole, true);
    let intact = whole.read == 1 && whole.wrong == 0 && whole.one_sided == 0;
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
        // A byte that is some element's tag or a small length as often as not: damage
        // to a kind or a length, and not only to the inside of a string.
        let byte = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x08, 0x0a, 0x10, 0x12, 0x7f, 0xff, 0x20, next(256) as u8, next(256) as u8, next(256) as u8][next(16)];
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
        "  damage: {} read, {} refused, {} read by one derive alone, {} trees by parso alone, {} disagree",
        tally.read, tally.refused, tally.one_sided, tally.one_tree, tally.wrong
    );
    !intact || tally.wrong > 0
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("corpora directory"));
    let read = |n: &str| bson_of(&std::fs::read_to_string(dir.join("json").join(n)).unwrap());
    let mut failed = false;
    macro_rules! doc { ($t:ty, $n:literal) => { failed |= run::<$t>($n, &read($n)); }; }
    doc!(Twitter, "twitter.json");
    doc!(Citm, "citm_catalog.json");
    doc!(Canada, "canada.json");
    doc!(Mesh, "mesh.json");
    doc!(RandomDoc, "random.json");
    std::process::exit(failed as i32);
}
