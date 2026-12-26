//! Do the typed JSON readers hold to the grammar? On each real document and on seeded
//! damage to it, four verdicts that have to line up: the derived struct, the same struct
//! through serde, a reader that skips the whole document, and the grammar. serde_json
//! reading and ignoring everything stands beside the grammar as a second opinion on syntax.
//!
//! What must hold:
//! * the grammar and serde_json agree on what is JSON;
//! * skipping a document succeeds exactly when it is JSON;
//! * a struct is only read out of JSON;
//! * a struct reads the same through both derives, or fails through both.
//!
//! usage: jsonagree CORPORA_DIR
use parso_json::grammar::JsonGrammar;
use parso_plan_lab::docs::*;
use parso_plan_lab::same_debug;
use serde::Deserialize;
use serde::de::IgnoredAny;

/// Whether a reader that accepts malformed input where it skips is tolerated. It was while
/// `skip_value` counted brackets and looked at nothing between them; the skip is the
/// grammar's recognizer now, so such a case fails like any other disagreement.
const LENIENT_SKIP_IS_KNOWN: bool = false;

#[derive(Default)]
struct Tally {
    read: usize,
    refused: usize,
    lenient: usize,
    lenient_typed: usize,
    wrong: usize,
}

fn check<T>(name: &str, text: &str, tally: &mut Tally, say: bool)
where T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    // The grammar path's tables, built once a thread: the lab's, not the library's.
    thread_local!(static BY_GRAMMAR: JsonGrammar = JsonGrammar::new().unwrap());
    let grammar = BY_GRAMMAR.with(|g| g.parse_ast(text).is_ok());
    let syntax = serde_json::from_str::<IgnoredAny>(text).is_ok();
    let skipped = parso_json::read::<Skipped>(text).is_ok();
    let typed = parso_json::read::<T>(text);
    let serde = serde_json::from_str::<T>(text);
    if typed.is_ok() { tally.read += 1 } else { tally.refused += 1 }

    let mut wrong = Vec::new();
    let mut lenient = false;
    if grammar != syntax {
        wrong.push(format!("grammar {grammar}, serde_json syntax {syntax}"));
    }
    if skipped && !grammar {
        lenient = true;
    } else if skipped != grammar {
        wrong.push(format!("skip {skipped}, grammar {grammar}"));
    }
    match (&typed, &serde) {
        (Ok(_), _) if !grammar => {
            lenient = true;
            tally.lenient_typed += 1;
        }
        (Ok(a), Ok(b)) if !same_debug(a, b) => wrong.push("the structs differ".to_string()),
        (Ok(_), Err(e)) => wrong.push(format!("parso reads, serde refuses: {e}")),
        (Err(e), Ok(_)) => wrong.push(format!("serde reads, parso refuses: {e}")),
        _ => {}
    }
    if lenient {
        tally.lenient += 1;
        if !LENIENT_SKIP_IS_KNOWN {
            wrong.push(format!("read out of malformed input: skip {skipped}, typed {}", typed.is_ok()));
        }
    }
    if !wrong.is_empty() {
        tally.wrong += 1;
        if say {
            println!("  {name}: {}", wrong.join("; "));
        }
    }
}

fn run<T>(name: &str, text: &str) -> bool
where T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let mut whole = Tally::default();
    check::<T>(name, text, &mut whole, true);
    let intact = whole.read == 1 && whole.wrong == 0 && whole.lenient == 0;
    println!("{name}: {}", if intact { "reads the same through every reader" } else { "DISAGREES INTACT" });

    let mut seed = 0x9E3779B97F4A7C15u64 ^ name.len() as u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    // The whole document is damaged, not a head of it: a reader can only be too lenient
    // about a document that is otherwise in order.
    let mut tally = Tally::default();
    for i in 0..200 {
        let mut t = text.to_string();
        let mut at = next(t.len() + 1);
        while !t.is_char_boundary(at) {
            at -= 1;
        }
        let what = match next(4) {
            0 => {
                t.truncate(at);
                "cut".to_string()
            }
            1 | 2 => {
                let c = [',', ':', '{', '}', '[', ']', '"', '\\', '0', ' ', '-', 'é'][next(12)];
                t.insert(at, c);
                format!("insert {c:?}")
            }
            _ => {
                if at < t.len() {
                    format!("delete {:?}", t.remove(at))
                } else {
                    "nothing".to_string()
                }
            }
        };
        let before = (tally.wrong, tally.lenient);
        let say = tally.wrong < 3;
        check::<T>(&format!("damage {i} ({what} at byte {at})"), &t, &mut tally, say);
        if tally.lenient > before.1 && tally.wrong == before.0 && tally.lenient <= 2 {
            let from = (0..=at.saturating_sub(30)).rev().find(|&i| t.is_char_boundary(i)).unwrap_or(0);
            let to = (at + 30..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(t.len());
            println!("  lenient: {what} at byte {at}: …{}…", t[from..to].escape_debug());
        }
    }
    println!(
        "  damage: {} read, {} refused, {} malformed but skipped clean ({} of them read as the struct), {} disagree",
        tally.read, tally.refused, tally.lenient, tally.lenient_typed, tally.wrong
    );
    !intact || tally.wrong > 0
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("corpora directory"));
    let read = |n: &str| std::fs::read_to_string(dir.join("json").join(n)).unwrap();
    let mut failed = false;
    macro_rules! json { ($t:ty, $n:literal) => { failed |= run::<$t>($n, &read($n)); }; }
    json!(Twitter, "twitter.json");
    json!(Twitter, "twitterescaped.json");
    json!(Citm, "citm_catalog.json");
    json!(Canada, "canada.json");
    json!(Vec<f64>, "numbers.json");
    json!(Mesh, "mesh.json");
    json!(Mesh, "mesh.pretty.json");
    json!(Vec<GithubEvent>, "github_events.json");
    json!(RandomDoc, "random.json");
    std::process::exit(failed as i32);
}
