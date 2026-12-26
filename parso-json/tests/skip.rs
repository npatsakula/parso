//! `skip_value` is the grammar's recognizer for `value`, emitted by `grammar!`. Over a
//! batch it reads the kinds alone, otherwise it pulls. Its result, position and error must
//! be the same both ways on every sequence, well formed or not, so each case here runs on
//! the same tokens with the batch hidden. And it must be the grammar: what it passes over
//! is a value by the LR tables, and a document that is a value is passed over whole.

use parso_core::source::Tok;
use parso_core::lex::Spanned;
use parso_json::{BatchSource, Error, JsonSource, JsonTyped, StructuralSource, TokSource};
use proptest::prelude::*;

/// The structural source with its batch hidden, which leaves only the token loop.
struct PullOnly<'a>(StructuralSource<'a>);

impl<'i, 'a: 'i> TokSource<'i, Error> for PullOnly<'a> {
    fn next_tok(&mut self) -> Tok {
        self.0.next_tok()
    }
    fn offset(&self) -> usize {
        self.0.offset()
    }
    fn text(&self, span: Spanned) -> &str {
        self.0.text(span)
    }
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'i str {
        self.0.input()
    }
    fn index(&self) -> usize {
        self.0.index()
    }
    fn set_index(&mut self, i: usize) {
        self.0.set_index(i)
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        self.0.path_here(at)
    }
}

/// Skips repeatedly from the document's start and records what each skip left.
fn trace<'i, S: JsonSource<'i>>(src: S) -> Vec<(Result<(), String>, usize, usize)> {
    let mut cur = JsonTyped::new(src);
    let mut out = Vec::new();
    for _ in 0..4 {
        let r = cur.skip_value().map_err(|e| e.to_string());
        let stop = r.is_err();
        out.push((r, cur.pos(), cur.error_here("here").to_string().len()));
        if stop {
            break;
        }
    }
    out
}

/// The skip against the LR tables on the same kinds.
fn is_the_grammar(doc: &str) {
    let kinds = parso_json::scan_structural(doc).unwrap().kinds;
    let is_value = |k: &[u8]| parso_json::json_grammar::parse_kinds(k, &mut Vec::new()).is_ok();
    let mut cur = JsonTyped::new(StructuralSource::new(doc).unwrap());
    match cur.skip_value() {
        Ok(()) => assert!(is_value(&kinds[..cur.pos()]), "skipped {} tokens of {doc:?}", cur.pos()),
        // A value is never the proper prefix of another, so a refusal means the
        // document isn't one either, nor is any prefix of it.
        Err(e) => {
            for n in 0..=kinds.len() {
                assert!(!is_value(&kinds[..n]), "refused {doc:?} ({e}), and {n} tokens are a value");
            }
        }
    }
    if is_value(&kinds) {
        let mut cur = JsonTyped::new(StructuralSource::new(doc).unwrap());
        assert!(cur.skip_value().is_ok() && cur.pos() == kinds.len(), "{doc:?} is a value");
    }
}

fn agree(doc: &str) {
    let Ok(batch) = StructuralSource::new(doc) else { return };
    is_the_grammar(doc);
    let pull = trace(PullOnly(StructuralSource::new(doc).unwrap()));
    assert_eq!(trace(batch), pull, "structural on {doc:?}");
    if let Ok(lazy) = BatchSource::new(doc) {
        assert_eq!(trace(lazy), pull, "batch on {doc:?}");
    }
}

#[test]
fn malformed_sequences() {
    for doc in [
        "", " ", "1", "null", "\"a\"", "[", "]", "{", "}", ",", ":", "[]", "{}", "[[]", "[]]",
        "[1 2 :]", "}", "{\"a\":1}}", "[1,]", ",,1", ":[]", ",]", "[}", "{]", "[1}2", "{\"a\" 1",
        "true false", "[[[[", "]]]]",
    ] {
        agree(doc);
    }
}

/// Long lists at every depth, closed right, closed wrong, cut short and followed by more.
#[test]
fn closes_around_every_chunk_boundary() {
    for depth in 1..=20 {
        for filler in 0..=70 {
            let doc = format!("{}{}{}{}", "[".repeat(depth), "1,".repeat(filler), "2", "]".repeat(depth));
            agree(&doc);
            agree(&format!("{doc} 7"));
            agree(&format!("{doc}]"));
            agree(&doc[..doc.len() - 1]);
            let mixed = format!("{}{}{}", "[".repeat(depth), "[],".repeat(filler), "]".repeat(depth));
            agree(&mixed);
            let swapped = format!("{}{}{}", "{".repeat(depth), "\"k\":1,".repeat(filler), "]".repeat(depth));
            agree(&swapped);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_token_sequence(toks in proptest::collection::vec(
        prop_oneof![
            4 => Just("["), 4 => Just("]"), 2 => Just("{"), 2 => Just("}"),
            3 => Just(","), 1 => Just(":"), 3 => Just("1"), 2 => Just("\"s\""),
            1 => Just("true"), 1 => Just("null"), 1 => Just("false"),
        ],
        0..120,
    )) {
        agree(&toks.join(" "));
    }

    #[test]
    fn a_lex_error_after_a_prefix(n in 0usize..80, close in 0usize..40) {
        let doc = format!("[{}{}@", "1,".repeat(n), "]".repeat(close));
        agree(&doc);
    }
}
