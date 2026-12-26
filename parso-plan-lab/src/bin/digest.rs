//! A digest of every surface's full result on real documents and on seeded
//! damage to them. Two builds with the same output tokenize the same way.
//! usage: digest CORPORA_DIR
use parso_plan_lab::{corpora, MANIFEST};
use std::fmt::Debug;

fn digest(v: &impl Debug) -> u64 {
    let text = format!("{v:?}");
    text.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

fn runs(grammar: &str, text: &str) -> Vec<(&'static str, String, u64)> {
    let show = |name, ok: bool, d| (name, if ok { "ok".to_string() } else { "err".to_string() }, d);
    match grammar {
        "json" => {
            let s = parso_json::scan_structural(text).map(|s| (s.spans, s.kinds));
            let l = parso_json::scan(text);
            vec![show("structural", s.is_ok(), digest(&s)), show("lex", l.is_ok(), digest(&l))]
        }
        _ => {
            let s = parso_xml::xmllex::structural(text).map(|s| (s.spans, s.kinds));
            let l = parso_xml::xmllex::lex(text).map(|s| (s.spans, s.kinds));
            let xml = parso_xml::Xml::new().unwrap();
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
                show("lex", l.is_ok(), digest(&l)),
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
            for (surface, outcome, h) in runs(&d.grammar, t) {
                if outcome == "ok" { ok += 1 } else { err += 1 }
                println!("{} {} {i} {surface} {outcome} {h:016x}", d.grammar, d.name);
            }
        }
    }
    eprintln!("{ok} ok, {err} errors");
}
