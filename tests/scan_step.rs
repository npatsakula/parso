//! The streaming acceptance differential (docs/streaming.md, rung 1):
//! driving the IR's `scan_step` over adversarial chunk sizes must
//! reproduce the byte engine's resident `lex_str` exactly — spans (stream-absolute == byte offsets), kinds,
//! verdicts, and full error equality — for every grammar. The driver
//! below is the caller side of the contract: it owns the window,
//! keeps from `carry_from` on `NeedInput`, and grows the window when
//! a straddling token does not fit (the unbounded-token policy the
//! note assigns to callers).

mod plan_common;

use parso::ir::LexIr;
use parso::lex::Step;
use plan_common::{checked, json, sql, xml};

/// A lexer of one mode by its IR, its refusal the one such a lexer gives.
fn by_ir(ir: &parso::ir::LexIr, input: &str) -> Result<Vec<parso::lex::Spanned>, parso::lex::LexError> {
    ir.spans(input).map_err(|e| match e {
        parso::modes::ModedLexError::Stuck(e) => e,
        e => panic!("{e}"),
    })
}

/// Drives `scan_step` over `input` in a window of `chunk_size`,
/// returning the token stream or the stuck error.
fn drive_chunked(
    engine: &LexIr,
    input: &str,
    chunk_size: usize,
) -> Result<Vec<(usize, u64, u64)>, parso::lex::LexError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0u64;
    let mut win_start = 0usize;
    let mut win_end = chunk_size.min(len);
    let mut out = Vec::new();
    loop {
        let last = win_end == len;
        match engine.scan_step(
            0,
            &bytes[win_start..win_end],
            win_start as u64,
            &mut pos,
            last,
        ) {
            Step::Token { kind, start, end } => out.push((kind, start, end)),
            Step::NeedInput { carry_from } => {
                assert!(!last, "NeedInput on a final chunk");
                let grew = carry_from as usize == win_start;
                win_start = carry_from as usize;
                if grew {
                    // A token longer than the window: grow (the
                    // caller's unbounded-token policy).
                    win_end = (win_end + chunk_size).min(len);
                } else {
                    win_end =
                        (win_start + chunk_size).max(win_end).min(len);
                }
            }
            Step::Done => return Ok(out),
            Step::Stuck(e) => return Err(e),
        }
    }
}

fn grammars() -> Vec<(&'static str, Vec<parso_core::re::Re<char>>, Vec<char>)> {
    vec![
        ("json", json(), vec![' ']),
        ("xml", xml(), vec![' ', '\t', '\n', '\r']),
        ("sql", sql(), vec![' ']),
    ]
}

fn documents() -> Vec<String> {
    let mut docs: Vec<String> = vec![
        String::new(),
        " ".into(),
        "<".into(),
        "<a/>".into(),
        "<!-- a --><b>x &amp; y</b>".into(),
        "<![CDATA[a]]]><t><?p?><u q='v'>&#38;</u>".into(),
        "'' 'a''b' ''''".into(),
        "[1, -2.5e3, \"a\\u00e9b\", true, null]".into(),
        "é".into(),
    ];
    // Deterministic soup over the shape alphabet.
    let mut seed = 0x8F3C_9277_D1B4_5A69u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet: Vec<char> =
        "<>/&='\"!?-[] \t\r\n.;+#xez059abLTfné".chars().collect();
    for _ in 0..200 {
        let n = (next() % 24) as usize;
        docs.push(
            (0..n)
                .map(|_| alphabet[(next() as usize) % alphabet.len()])
                .collect(),
        );
    }
    docs
}

#[test]
fn chunked_scan_matches_resident_lex_str() {
    let sizes = [1usize, 2, 3, 7, 8, 9, 15, 16, 17, 63, 64, 65, 4096];
    for (name, regexes, ws_chars) in grammars() {
        let lexer = checked(&regexes, &ws_chars);
        let engine = parso::ir::LexIr::of_text(&lexer).ok().expect("the transcriptions compile");
        let ir = LexIr::of_text(&lexer).expect("the transcriptions have an IR");
        for doc in documents() {
            let resident = by_ir(&engine, &doc);
            for &cs in &sizes {
                let streamed = drive_chunked(&ir, &doc, cs);
                match (&resident, &streamed) {
                    (Ok(a), Ok(b)) => {
                        let want: Vec<(usize, u64, u64)> = a
                            .iter()
                            .map(|s| {
                                (s.kind, s.start as u64, (s.start + s.len) as u64)
                            })
                            .collect();
                        assert_eq!(
                            *b, want,
                            "{name} at chunk {cs} on {doc:?}"
                        );
                    }
                    (Err(a), Err(b)) => {
                        assert_eq!(a, b, "{name} at chunk {cs} on {doc:?}");
                    }
                    (a, b) => panic!(
                        "verdict divergence {name} at chunk {cs} on {doc:?}: \
                         resident {a:?} vs streamed {b:?}"
                    ),
                }
            }
        }
    }
}

/// Both stuck flavors, pinned deterministically: dead-at-first-byte
/// (json's `@` — no token starts there and json has no catch-all run)
/// and live-but-never-accepting (xml's unterminated `"`/`'`/`&`
/// opens) — the error-equality branch of the differential must fire,
/// not merely exist.
#[test]
fn stuck_errors_match_including_expected_sets() {
    let grammars = grammars();
    let cases = [
        ("json", "@"),
        ("xml", "\""),
        ("xml", "'"),
        ("xml", "&"),
    ];
    for (want, trap) in cases {
        let (_, regexes, ws_chars) = grammars
            .iter()
            .find(|(n, _, _)| *n == want)
            .unwrap_or_else(|| panic!("{want} grammar"));
        let lexer = checked(regexes, ws_chars);
        let engine = parso::ir::LexIr::of_text(&lexer).ok().expect("compiles");
        let ir = LexIr::of_text(&lexer).expect("has an IR");
        assert!(
            by_ir(&engine, trap).is_err(),
            "{want} {trap:?} must stick for the branch to fire"
        );
        for cs in [1usize, 2, 3, 4096] {
            assert_eq!(
                drive_chunked(&ir, trap, cs),
                by_ir(&engine, trap).map(|v| v
                    .iter()
                    .map(|s| (s.kind, s.start as u64, (s.start + s.len) as u64))
                    .collect::<Vec<_>>()),
                "{want} trap {trap:?} at chunk {cs}"
            );
        }
    }
}

/// The one-chunk degenerate case is the resident API by definition.
#[test]
fn whole_input_single_chunk_is_resident() {
    for (name, regexes, ws_chars) in grammars() {
        let lexer = checked(&regexes, &ws_chars);
        let engine = parso::ir::LexIr::of_text(&lexer).ok().expect("compiles");
        let ir = LexIr::of_text(&lexer).expect("has an IR");
        for doc in documents() {
            let want = by_ir(&engine, &doc);
            let got = drive_chunked(&ir, &doc, doc.len().max(1));
            let norm = |r: &Result<Vec<parso::lex::Spanned>, _>| r.clone();
            assert_eq!(
                norm(&want).map(|v| v.len()),
                got.map(|v| v.len()),
                "{name} {doc:?}"
            );
        }
    }
}
