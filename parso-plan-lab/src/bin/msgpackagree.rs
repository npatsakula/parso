//! Do the typed MessagePack readers hold to the grammar? On each real document, the JSON
//! one transcoded, and on seeded damage to it, the verdicts that have to line up: the
//! derived struct, the same struct through `rmp-serde`, a reader that skips the whole
//! document, the grammar's tree, and `rmpv` as a second opinion on what is MessagePack.
//!
//! What must hold:
//! * the grammar and `rmpv` agree on what is MessagePack, but for the reserved byte
//!   `0xc1`, which `rmpv` reads as nil;
//! * skipping a document succeeds exactly when the grammar takes it;
//! * a struct is only read out of what the grammar takes;
//! * a struct that both derives read is the same struct.
//!
//! One thing is counted and not held: a struct one derive reads and the other refuses.
//! Every such case seen is `rmp-serde` reading what parso refuses, for one of two
//! reasons: `from_slice` stops at the value's end and says nothing of bytes after it,
//! where `read` wants the input to end there; and a key or a string nobody asked for
//! may be other than UTF-8 for it, where parso reads every key as text.
//!
//! usage: msgpackagree CORPORA_DIR
use parso_msgpack::grammar::msgpack;
use parso_msgpack::ReadMsgpack;
use parso_plan_lab::docs::*;
use parso_plan_lab::msgpack_of;
use serde::Deserialize;

#[derive(Default)]
struct Tally {
    read: usize,
    refused: usize,
    one_sided: usize,
    wrong: usize,
}

fn check<T>(name: &str, bytes: &[u8], tally: &mut Tally, say: bool)
where T: for<'i> ReadMsgpack<'i> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let grammar = msgpack::parse(bytes).is_ok();
    let syntax = {
        let mut rest = bytes;
        rmpv::decode::read_value_ref(&mut rest).is_ok() && rest.is_empty()
    };
    let skipped = parso_msgpack::read::<Skipped>(bytes).is_ok();
    let typed = parso_msgpack::read::<T>(bytes);
    let serde = rmp_serde::from_slice::<T>(bytes);
    if typed.is_ok() { tally.read += 1 } else { tally.refused += 1 }

    let mut wrong = Vec::new();
    if grammar != syntax && !(syntax && bytes.contains(&0xc1)) {
        wrong.push(format!("grammar {grammar}, rmpv {syntax}"));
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
                println!("  {name}: parso reads, rmp-serde refuses: {e}");
            }
        }
        (Err(e), Ok(_)) => {
            tally.one_sided += 1;
            if say && tally.one_sided <= 2 {
                println!("  {name}: rmp-serde reads, parso refuses: {e}");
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
where T: for<'i> ReadMsgpack<'i> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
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
        // A byte that is some tag as often as not: damage to a count or a kind, and
        // not only to the inside of a string.
        let byte = [0x00, 0x80, 0x90, 0xa0, 0xc0, 0xc1, 0xc4, 0xca, 0xcc, 0xd9, 0xdc, 0xde, 0xff, next(256) as u8, next(256) as u8, next(256) as u8][next(16)];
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
    let read = |n: &str| msgpack_of(&std::fs::read_to_string(dir.join("json").join(n)).unwrap());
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
