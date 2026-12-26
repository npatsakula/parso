//! A handle, the parser built of a description while a program runs,
//! against the one the macros emit of the same description: the same
//! kinds, the same spans, and the same error at the same byte, on
//! documents and on documents damaged. The descriptions are the `DSL`
//! of each crate's own module, read back from text.
//!
//! The lab's corpora are read where they are there; without them the
//! documents are those written here and the repository's own files.

use std::path::Path;

use parso_core::syntax::{Lexing, SyntaxError};
use parso_dsl::handle::Handle;
use parso_dsl::parser::Tokens;
use parso_dsl::text;

type Scan = Result<(Vec<u32>, Vec<(u32, u32)>), SyntaxError>;

fn flat(kinds: &[u8], spans: &[(u32, u32)]) -> (Vec<u32>, Vec<(u32, u32)>) {
    (kinds.iter().map(|kind| *kind as u32).collect(), spans.to_vec())
}

/// The files under `dir` of the lab's corpora that end in `ext`, the
/// first `most` of them by name.
fn corpus(dir: &str, ext: &str, most: usize) -> Vec<Vec<u8>> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => walk(&path, ext, out),
                false if path.to_string_lossy().ends_with(ext) => out.push(path),
                false => {}
            }
        }
    }
    let mut files = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("corpora").join(dir), ext, &mut files);
    files.sort();
    files.iter().take(most).filter_map(|file| std::fs::read(file).ok()).collect()
}

/// Each document, and each with a byte taken out, a byte said twice or
/// another byte in its place, `damage` times: the handle's tokens or
/// its error are the emitted scanner's. How many were taken whole.
fn held(handle: &Handle, emitted: &dyn Fn(&[u8]) -> Option<Scan>, docs: &[Vec<u8>], damage: usize) -> (usize, usize) {
    let (mut cases, mut taken) = (0, 0);
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below.max(1) as u64) as usize
    };
    let mut check = |input: &[u8]| {
        // Text that is not UTF-8 is no input of an emitted text parser.
        let Some(theirs) = emitted(input) else { return };
        let ours = handle.lex_bytes(input).map(|scan| (scan.kinds, scan.spans));
        assert!(ours == theirs, "the handle and the emitted scanner part on {:?}", String::from_utf8_lossy(&input[..input.len().min(200)]));
        cases += 1;
        taken += usize::from(ours.is_ok());
    };
    for doc in docs {
        check(doc);
        for _ in 0..damage {
            let mut damaged = doc.clone();
            if damaged.is_empty() {
                continue;
            }
            let at = next(damaged.len());
            match next(3) {
                0 => {
                    damaged.remove(at);
                }
                1 => damaged.insert(at, damaged[at]),
                _ => damaged[at] = doc[next(doc.len())],
            }
            check(&damaged);
        }
    }
    (cases, taken)
}

fn text_of(input: &[u8]) -> Option<&str> {
    std::str::from_utf8(input).ok()
}

#[test]
fn json_is_lexed_as_emitted() {
    use parso_json::grammar::{json_grammar, jsontoken};
    let lexer = Tokens::Text(text::lexer(jsontoken::DSL).unwrap());
    let handle = Handle::from_parts(&lexer, &text::grammar(json_grammar::DSL).unwrap()).unwrap();
    let mut docs: Vec<Vec<u8>> = [
        r#"{"a": [1, 2.5e-3, -0, true, false, null], "b\né": {"c": "d\"e"}}"#,
        "[]",
        "  \n",
        r#"[1, 2, [3, [4, {"k": "v"}]], "x"]"#,
    ]
    .iter()
    .map(|doc| doc.as_bytes().to_vec())
    .collect();
    docs.extend(corpus("json", ".json", 12));
    let emitted = |input: &[u8]| {
        let input = text_of(input)?;
        Some(jsontoken::structural(input).map(|scan| flat(&scan.kinds, &scan.spans)).map_err(|e| e.into_syntax(input.len())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 60);
    println!("{taken} taken of {cases}");
    assert!(cases > 200 && taken >= docs.len() && taken < cases, "{taken} of {cases}");
}

#[test]
fn toml_is_lexed_as_emitted() {
    use parso_toml::grammar::{toml_grammar, tomllex};
    let lexer = Tokens::Text(text::lexer(tomllex::DSL).unwrap());
    let handle = Handle::from_parts(&lexer, &text::grammar(toml_grammar::DSL).unwrap()).unwrap();
    // The repository's own manifests and its lock.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut docs: Vec<Vec<u8>> = vec![
        b"a = 1\n[t]\nb = \"s\" # note\nc = [1, 2.5, 1979-05-27T07:32:00Z, {d = '''x'''}]\n\"q\".r = \"\"\"\nmany\n\"\"\"\n".to_vec(),
    ];
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        docs.extend(std::fs::read(entry.path().join("Cargo.toml")).ok());
    }
    docs.extend(std::fs::read(root.join("Cargo.lock")).ok());
    let emitted = |input: &[u8]| {
        let input = text_of(input)?;
        Some(tomllex::structural(input).map(|scan| flat(&scan.kinds, &scan.spans)).map_err(|e| e.into_syntax(input.len())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 40);
    println!("{taken} taken of {cases}");
    assert!(cases > 400 && taken >= docs.len() && taken < cases, "{taken} of {cases}");
}

#[test]
fn nix_is_lexed_as_emitted() {
    use parso_nix::grammar::nix::{self, token};
    let handle = Handle::build(&text::parser(nix::DSL).unwrap()).unwrap();
    let mut docs: Vec<Vec<u8>> = [
        "x: y: x + y * 2 - z",
        "{ a, b ? 2, ... }@args: a // b ++ [ 1 2.5 ./p <q> ]",
        "let f = x: if x == 1 then \"one ${toString x}\" else ''\n  two ''${x} ${x}\n''; in f 1",
        "rec { inherit a; inherit (b) c d; e.f.\"g\".${h} = !i -> j || k && l; }",
        "with a; assert b ? c.d; a.b or c (-d) e.f # to the end",
        "a /* and no end",
        "a # a comment is the last thing there is",
        "\"a string nothing ends",
        "[ ] /* one */ /* two",
    ]
    .iter()
    .map(|doc| doc.as_bytes().to_vec())
    .collect();
    docs.extend(corpus("nix", ".nix", 400));
    // What the emitted `parse` makes of a scan before the rules see it.
    let ignored = [token::K_Hash, token::K_Words, token::K_EndLine, token::K_Block];
    let emitted = |input: &[u8]| {
        let input = text_of(input)?;
        let (scan, open) = match token::structural_open(input) {
            Ok(scan) => scan,
            Err(e) => return Some(Err(e.into_syntax(input.len()))),
        };
        if open > 1 || (open == 1 && !scan.kinds.last().is_some_and(|kind| ignored.contains(kind))) {
            return Some(Err(SyntaxError { offset: input.len(), message: format!("the input ends with {open} still open") }));
        }
        let kept: Vec<usize> = (0..scan.kinds.len()).filter(|at| !ignored.contains(&scan.kinds[*at])).collect();
        Some(Ok((kept.iter().map(|at| scan.kinds[*at] as u32).collect(), kept.iter().map(|at| scan.spans[*at]).collect())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 30);
    println!("{taken} taken of {cases}");
    assert!(cases > 250 && taken >= 6 && taken < cases, "{taken} of {cases}");
}

#[test]
fn msgpack_is_lexed_as_emitted() {
    use parso_msgpack::grammar::msgpack::{self, token};
    let handle = Handle::build(&text::parser(msgpack::DSL).unwrap()).unwrap();
    let mut docs: Vec<Vec<u8>> = Vec::new();
    let mut json: Vec<Vec<u8>> = vec![
        br#"{"a": [1, -2, 2.5, true, null, "text"], "b": {"c": [[], {}]}, "d": 70000, "e": -70000}"#.to_vec(),
        br#"[1, [2, [3, [4]]], "a longer string than thirty-one bytes of text"]"#.to_vec(),
    ];
    json.extend(corpus("json", ".json", 12));
    for doc in &json {
        let value: serde_json::Value = serde_json::from_slice(doc).unwrap();
        docs.push(rmp_serde::to_vec(&value).unwrap());
    }
    let emitted = |input: &[u8]| Some(token::structural(input).map(|scan| flat(&scan.kinds, &scan.spans)).map_err(|e| e.into_syntax(input.len())));
    let (cases, taken) = held(&handle, &emitted, &docs, 60);
    println!("{taken} taken of {cases}");
    assert!(cases > 100 && taken >= docs.len() && taken < cases, "{taken} of {cases}");
}
