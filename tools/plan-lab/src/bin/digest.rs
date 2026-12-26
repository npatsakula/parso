//! A digest of every surface's full result on real documents and on seeded
//! damage to them. Two builds with the same output tokenize the same way, and
//! read the same values and report the same errors where a document has a struct.
//! usage: `digest CORPORA_DIR`
use parso_plan_lab::docs::*;
use parso_plan_lab::{corpora, MANIFEST};
use std::fmt::Debug;

fn digest(v: &impl Debug) -> u64 {
    let text = format!("{v:?}");
    text.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// The typed read of a document that has a struct: the value, or the error with its
/// offset and path, so two builds can be held to the same messages.
fn typed(name: &str, text: &str) -> Option<(bool, u64)> {
    fn one<T: for<'i> parso_json::Read<'i, parso_json::Json> + Debug>(text: &str) -> Option<(bool, u64)> {
        let r = parso_json::read::<T>(text).map_err(|e| e.to_string());
        Some((r.is_ok(), digest(&r)))
    }
    match name {
        "twitter.json" | "twitterescaped.json" => one::<Twitter>(text),
        "citm_catalog.json" => one::<Citm>(text),
        "canada.json" => one::<Canada>(text),
        "numbers.json" => one::<Vec<f64>>(text),
        "mesh.json" | "mesh.pretty.json" => one::<Mesh>(text),
        "github_events.json" => one::<Vec<GithubEvent>>(text),
        "random.json" => one::<RandomDoc>(text),
        _ => None,
    }
}

fn runs(grammar: &str, name: &str, text: &str) -> Vec<(&'static str, String, u64)> {
    let show = |name, ok: bool, d| (name, if ok { "ok".to_string() } else { "err".to_string() }, d);
    match grammar {
        "json" => {
            let s = parso_json::grammar::json::token::structural(text).map(|s| (s.spans, s.kinds));
            let l = parso_json::grammar::scan(text);
            let mut out = vec![show("structural", s.is_ok(), digest(&s)), show("lex", l.is_ok(), digest(&l))];
            let skipped = parso_json::read::<Skipped>(text).map(drop).map_err(|e| e.to_string());
            out.push(show("skip", skipped.is_ok(), digest(&skipped)));
            if let Some((ok, d)) = typed(name, text) {
                out.push(show("typed", ok, d));
            }
            out
        }
        _ => {
            let s = parso_xml::grammar::xml::token::structural(text).map(|s| (s.spans, s.kinds));
            let xml = parso_xml::Xml::new();
            let mut ev = xml.events(text);
            let mut seen = Vec::new();
            let e = loop {
                match ev.next_event() {
                    Ok(Some(x)) => seen.push(format!("{x:?}")),
                    Ok(None) => break Ok(seen),
                    Err(e) => break Err((seen, format!("{e:?}"))),
                }
            };
            vec![
                show("structural", s.is_ok(), digest(&s)),
                show("events", e.is_ok(), digest(&e)),
            ]
        }
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("corpora directory");
    let (mut ok, mut err) = (0, 0);
    for d in corpora(dir.as_ref(), MANIFEST) {
        let mut seed = 0x9E3779B97F4A7C15u64 ^ d.name.len() as u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut docs = vec![d.text.clone()];
        let head: String = d.text.chars().take(32 * 1024).collect();
        for _ in 0..200 {
            let mut t = head.clone();
            let mut at = next(t.len() + 1);
            while !t.is_char_boundary(at) {
                at -= 1;
            }
            match next(3) {
                0 => t.truncate(at),
                1 => t.insert(at, ['<', '&', '"', '\'', '>', '-', '?', ']', 'é', '\\'][next(10)]),
                _ => {
                    if at < t.len() {
                        t.remove(at);
                    }
                }
            }
            docs.push(t);
        }
        for (i, t) in docs.iter().enumerate() {
            for (surface, outcome, h) in runs(&d.grammar, &d.name, t) {
                if outcome == "ok" { ok += 1 } else { err += 1 }
                println!("{} {} {i} {surface} {outcome} {h:016x}", d.grammar, d.name);
            }
        }
    }
    eprintln!("{ok} ok, {err} errors");
}
