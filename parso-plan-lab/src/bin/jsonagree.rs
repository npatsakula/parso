//! Do the typed JSON readers hold to the grammar? On each real document, four verdicts
//! that have to line up: the derived struct, the same struct
//! through serde, a reader that skips the whole document, and the grammar. serde_json
//! reading and ignoring everything stands beside the grammar as a second opinion on syntax.
//!
//! What must hold:
//! * the grammar and serde_json agree on what is JSON;
//! * skipping a document succeeds exactly when it is JSON;
//! * a struct is only read out of JSON;
//! * a struct reads the same through both derives, or fails through both.
//!
//! Damage is parso-json's tests', on generated documents.
//!
//! usage: `jsonagree CORPORA_DIR`
use parso_json::grammar::JsonGrammar;
use parso_plan_lab::docs::*;
use parso_plan_lab::same_debug;
use serde::Deserialize;
use serde::de::IgnoredAny;

/// What the readers say of `text` that they should not, or nothing.
fn check<T>(text: &str) -> Vec<String>
where T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let grammar = JsonGrammar::new().unwrap().parse_ast(text).is_ok();
    let syntax = serde_json::from_str::<IgnoredAny>(text).is_ok();
    let skipped = parso_json::read::<Skipped>(text).is_ok();
    let typed = parso_json::read::<T>(text);
    let serde = serde_json::from_str::<T>(text);
    let mut wrong = Vec::new();
    if !(grammar && syntax && skipped) {
        wrong.push(format!("grammar {grammar}, serde_json syntax {syntax}, skip {skipped}"));
    }
    match (&typed, &serde) {
        (Ok(a), Ok(b)) if !same_debug(a, b) => wrong.push("the structs differ".to_string()),
        (Ok(_), Ok(_)) => {}
        (Ok(_), Err(e)) => wrong.push(format!("parso reads, serde refuses: {e}")),
        (Err(e), _) => wrong.push(format!("parso refuses: {e}")),
    }
    wrong
}

fn run<T>(name: &str, text: &str) -> bool
where T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let wrong = check::<T>(text);
    match wrong.is_empty() {
        true => println!("{name}: reads the same through every reader"),
        false => println!("{name}: DISAGREES: {}", wrong.join("; ")),
    }
    !wrong.is_empty()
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
