//! A handle, the parser built of a description while a program runs,
//! against the one the macros emit of the same description: the same
//! kinds, the same spans, and the same error at the same byte; then
//! the same reductions, and where the tokens are refused the same
//! place, the same tokens that could have stood there and the same
//! words; on documents and on documents damaged, by their bytes and by
//! their tokens. The descriptions are the `DSL` of each crate's own
//! module, read back from text.
//!
//! Each grammar's handle is built again with the Cranelift back end in
//! its checked mode, every walk of it held to the interpreter's as it
//! runs, and is held to the emitted parser by the same cases.
//!
//! The lab's corpora are read where they are there; without them the
//! documents are those written here and the repository's own files.

use std::path::Path;

use parso_core::error::Error as SyntaxError;
use parso_core::lr::{ExpectedTerm, ParseError, RuleId, Term};
use parso_core::lossless::{Lossless, Role};
use parso_core::syntax::{unexpected, Lexing};
use parso_core::tape::{Reduction, RuleShape};
use parso_dsl::handle::Handle;
use parso_dsl::text;

/// The back end that compiles the walk, checking itself.
fn compiled() -> std::sync::Arc<dyn parso_core::ir_walk::Backend> {
    std::sync::Arc::new(parso_jit_cranelift::Cranelift::checked())
}

/// The handle with the compiled walk reads the cases as the handle with
/// the interpreter's did; where the back end compiles for this machine
/// it is the compiled walk that ran.
fn again(by_code: Handle, emitted: &Emitted<'_>, docs: &[Vec<u8>], damage: usize, want: (usize, usize)) {
    assert_eq!(by_code.declined().is_none(), cfg!(all(target_arch = "aarch64", target_os = "macos")), "{:?}", by_code.declined());
    assert_eq!(parsed(&by_code, emitted, docs, damage), want);
}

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

/// A lossless tree as the two sides are compared: its S-expression (or a
/// linear-time structural digest for very large trees so deep right-recursive
/// corpora do not blow up quadratic indentation), and whether it prints its
/// input back; refused, both.
type Kept = Result<(String, bool), ()>;

fn kept_tree<Nd: std::fmt::Display + 'static, Pr: std::fmt::Display + 'static, S: parso_core::lossless::Shapes<Nd, Pr>>(
    tree: &Lossless<'_, Nd, Pr, S>,
    doc: &[u8],
) -> (String, bool) {
    let printed = tree.print() == doc;
    if tree.nodes() <= 5_000 {
        return (tree.sexp(), printed);
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut push = |bytes: &[u8]| {
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    };
    tree.walk(|el| match el {
        parso_core::tape::Child::Node(n) => {
            let kind = tree.kind(n).to_string();
            let prod = tree.prod(n).to_string();
            push(&[0]);
            push(&(kind.len() as u64).to_le_bytes());
            push(kind.as_bytes());
            push(&(prod.len() as u64).to_le_bytes());
            push(prod.as_bytes());
            push(&(tree.children(n).len() as u64).to_le_bytes());
        }
        parso_core::tape::Child::Token(t) => {
            let text = tree.token_text(t);
            push(&[1]);
            push(&tree.token_kind(t).to_le_bytes());
            push(&(text.len() as u64).to_le_bytes());
            push(text);
        }
    });
    (format!("digest:{h:016x}:{}:{}", tree.nodes(), tree.tokens()), printed)
}

/// Each document that is text: the handle's lossless tree and the
/// emitted parser's are one tree — the same nodes, the lowered grammar's
/// names, the same tokens, as their S-expressions (or structural digests)
/// say — and each prints the document back; where one is refused the
/// other is. How many trees.
fn trees(handle: &Handle, emitted: &dyn Fn(&str) -> Kept, docs: &[Vec<u8>]) -> usize {
    let mut kept = 0;
    for doc in docs {
        let Some(text) = text_of(doc) else { continue };
        let ours = handle.lossless(doc).map(|tree| kept_tree(&tree, doc)).map_err(|_| ());
        let theirs = (emitted)(text);
        assert_eq!(ours, theirs, "{}", String::from_utf8_lossy(&doc[..doc.len().min(200)]));
        kept += usize::from(ours.is_ok());
    }
    kept
}

/// The emitted parser's lossless tree of a `grammar!` that emits no
/// `lossless` of its own, from what its `RECOVER` would be read with:
/// the lexer's whole scan, the tables' tape over it and `rule_shape`.
fn kept_of<Nd: std::fmt::Display + 'static, Pr: std::fmt::Display + 'static>(
    text: &str,
    scan: Result<(Vec<u8>, Vec<(u32, u32)>), ()>,
    kinds: &dyn Fn(&[u8], &mut Vec<Reduction>) -> Result<(), ParseError<char, &'static str>>,
    shape: fn(RuleId) -> RuleShape<'static, Nd, Pr>,
) -> Kept {
    let (scan_kinds, spans) = scan?;
    let mut tape = Vec::new();
    kinds(&scan_kinds, &mut tape).map_err(|_| ())?;
    let tree = Lossless::build(text.as_bytes(), &scan_kinds, &spans, |_, _| Role::Token, &tape, shape).map_err(|_| ())?;
    Ok(kept_tree(&tree, text.as_bytes()))
}

/// Where tokens are refused and what could have stood there, the names
/// being `&str` of one parser and `String` of the other.
type Refused = (usize, Vec<String>);

fn refused<P: std::fmt::Display>(error: ParseError<char, P>) -> Refused {
    let said = |term: &ExpectedTerm<char, P>| match term {
        ExpectedTerm::Term(Term::Exact(c)) => format!("{c:?}"),
        ExpectedTerm::Term(Term::Payload(p)) => p.to_string(),
        ExpectedTerm::Eof => "the end".to_string(),
    };
    (error.pos, error.expected.iter().map(said).collect())
}

/// What an emitted parser gives the handle to be held to: the
/// reductions of kinds, and what its `parse` refuses an input for, an
/// input that is no text being none of a text parser's.
struct Emitted<'a> {
    kinds: &'a dyn Fn(&[u8], &mut Vec<Reduction>) -> Result<(), Refused>,
    parse: &'a dyn Fn(&[u8]) -> Option<Option<SyntaxError>>,
    /// Whether that `parse` names the rules that could have stood where
    /// it says their tokens, as a `parser!`'s and a handle's do; one
    /// that does not is held to where and what was found, its tokens
    /// held below by `parse_kinds`.
    names_rules: bool,
}

/// Each document and each damaged by its bytes, `damage` times: what
/// the handle's `parse` refuses it for is what the emitted `parse`
/// does, to the word, and the reductions of a tree are those of the
/// emitted `parse_kinds`. Then each document's tokens, and those with a
/// token taken out, put in or changed: the same reductions, or refused
/// at the same token for the same ones. How many cases, and how many
/// were taken.
fn parsed(handle: &Handle, emitted: &Emitted<'_>, docs: &[Vec<u8>], damage: usize) -> (usize, usize) {
    let (mut cases, mut taken) = (0, 0);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below.max(1) as u64) as usize
    };
    let narrow = |kinds: &[u32]| kinds.iter().map(|kind| *kind as u8).collect::<Vec<u8>>();
    let mut bytes = |input: &[u8]| {
        let Some(theirs) = (emitted.parse)(input) else { return };
        let ours = handle.parse_bytes(input);
        let shown = String::from_utf8_lossy(&input[..input.len().min(200)]).into_owned();
        // The same refusal: where, what could have stood there, what was
        // found. The handle says the rules it was in besides, which an
        // emitted `grammar!` reader does not ask after.
        let plain = |e: &SyntaxError| (e.span(), e.expected().filter(|_| emitted.names_rules).cloned(), e.found().cloned());
        assert_eq!(ours.as_ref().err().map(plain), theirs.as_ref().map(plain), "{shown:?}");
        if let Ok(tree) = &ours {
            let mut tape = Vec::new();
            (emitted.kinds)(&narrow(&tree.tokens().kinds), &mut tape).expect("the emitted tables take it");
            assert_eq!(tree.tape(), tape, "{shown:?}");
        }
        cases += 1;
        taken += usize::from(ours.is_ok());
    };
    for doc in docs {
        bytes(doc);
        for _ in 0..damage {
            let mut damaged = doc.clone();
            let at = next(damaged.len());
            match next(3) {
                0 => {
                    damaged.remove(at);
                }
                1 => damaged.insert(at, damaged[at]),
                _ => damaged[at] = doc[next(doc.len())],
            }
            bytes(&damaged);
        }
    }
    let all = handle.kinds().len();
    for doc in docs {
        let Ok(scan) = handle.lex_bytes(doc) else { continue };
        for case in 0..=damage {
            let mut kinds = scan.kinds.clone();
            if case > 0 && !kinds.is_empty() {
                let at = next(kinds.len());
                match next(3) {
                    0 => {
                        kinds.remove(at);
                    }
                    1 => kinds.insert(at, next(all) as u32),
                    _ => kinds[at] = next(all) as u32,
                }
            }
            let (mut ours, mut theirs) = (Vec::new(), Vec::new());
            let ours_said = handle.parse_kinds(&kinds, &mut ours).map_err(refused);
            let theirs_said = (emitted.kinds)(&narrow(&kinds), &mut theirs);
            assert_eq!(ours_said, theirs_said, "case {case}");
            if ours_said.is_ok() {
                assert_eq!(ours, theirs, "case {case}");
            }
            cases += 1;
            taken += usize::from(ours_said.is_ok());
        }
    }
    (cases, taken)
}

#[test]
fn json_is_read_as_emitted() {
    use parso_json::grammar::json::{self, grammar as json_grammar, token as jsontoken};
    let handle = Handle::build(&text::parser(json::DSL).unwrap()).unwrap();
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

    let emitted = Emitted {
        kinds: &|kinds, tape| json_grammar::parse_kinds(kinds, tape).map_err(refused),
        // JSON's grammar asks for no tree, so no `parse` is emitted for
        // it: what one would say, of the pieces that are.
        parse: &|input| {
            let input = text_of(input)?;
            let scan = match jsontoken::structural(input) {
                Ok(scan) => scan,
                Err(e) => return Some(Some(e.into_syntax(input.len()))),
            };
            let Err(e) = json_grammar::parse_kinds(&scan.kinds, &mut Vec::new()) else { return Some(None) };
            let expected: Vec<String> = e.expected.iter().map(json_grammar::describe_expected).collect();
            Some(Some(match scan.spans.get(e.pos) {
                Some(&(from, to)) => unexpected(from as usize, expected.clone(), Some(&input[from as usize..to as usize])),
                None => unexpected(input.len(), expected.clone(), None::<&str>),
            }))
        },
        names_rules: false,
    };
    let (cases, taken) = parsed(&handle, &emitted, &docs, 60);
    again(Handle::build(&text::parser(json::DSL).unwrap()).unwrap().with_backend(compiled()), &emitted, &docs, 60, (cases, taken));
    println!("{taken} parsed of {cases}");
    assert!(cases > 400 && taken >= docs.len() && taken < cases, "{taken} of {cases}");

    // The lossless trees are one tree, and print the documents back.
    let emitted = |text: &str| {
        kept_of(
            text,
            jsontoken::structural(text).map(|scan| (scan.kinds, scan.spans)).map_err(|_| ()),
            &|kinds, tape| json_grammar::parse_kinds(kinds, tape),
            json_grammar::rule_shape,
        )
    };
    let kept = trees(&handle, &emitted, &docs);
    assert_eq!(trees(&handle.with_backend(compiled()), &emitted, &docs), kept);
    println!("{kept} lossless trees of {}", docs.len());
    assert!(kept >= 2 && kept < docs.len(), "{kept}");
}

/// XML's tokens, six modes of them: its grammar is walked by hand, so
/// only the lexing is held.
#[test]
fn xml_is_lexed_as_emitted() {
    use parso_xml::grammar::xml::{self, token as xmllex};
    let handle = Handle::build(&text::parser(xml::DSL).unwrap()).unwrap();
    let mut docs: Vec<Vec<u8>> = [
        "<?xml version=\"1.0\"?><!-- c --><a b=\"c\" d='é'>t &amp; <![CDATA[x]]><e/></a>",
        "<a>\n  <b>ż</b>\n</a>\n",
        "",
    ]
    .iter()
    .map(|doc| doc.as_bytes().to_vec())
    .collect();
    for ext in [".xml", ".svg", ".plist", ".fodt"] {
        docs.extend(corpus("xml", ext, 4).into_iter().filter(|doc| doc.len() < 4_000_000));
    }
    let emitted = |input: &[u8]| {
        let input = text_of(input)?;
        Some(xmllex::structural(input).map(|scan| flat(&scan.kinds, &scan.spans)).map_err(|e| e.into_syntax(input.len())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 40);
    println!("{taken} taken of {cases}");
    assert!(cases > 60 && taken >= 2 && taken < cases, "{taken} of {cases}");
    // And by the compiled scan, checking itself.
    let by_code = handle.with_backend(compiled());
    assert_eq!(by_code.declined().is_none(), cfg!(all(target_arch = "aarch64", target_os = "macos")), "{:?}", by_code.declined());
    assert_eq!(held(&by_code, &emitted, &docs, 40), (cases, taken));
}

#[test]
fn toml_is_read_as_emitted() {
    use parso_toml::grammar::toml::{self, grammar as toml_grammar, token as tomllex};
    let handle = Handle::build(&text::parser(toml::DSL).unwrap()).unwrap();
    // The repository's own manifests and its lock.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    let mut docs: Vec<Vec<u8>> = vec![
        b"a = 1\n[t]\nb = \"s\" # note\nc = [1, 2.5, 1979-05-27T07:32:00Z, {d = '''x'''}]\n\"q\".r = \"\"\"\nmany\n\"\"\"\n".to_vec(),
    ];
    // A crate is at `core/<name>`, `tools/<name>` or `parsers/<format>/<part>`.
    for top in ["core", "parsers", "tools"] {
        for entry in std::fs::read_dir(root.join(top)).unwrap().flatten() {
            docs.extend(std::fs::read(entry.path().join("Cargo.toml")).ok());
            for part in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                docs.extend(std::fs::read(part.path().join("Cargo.toml")).ok());
            }
        }
    }
    docs.extend(std::fs::read(root.join("Cargo.lock")).ok());
    let emitted = |input: &[u8]| {
        let input = text_of(input)?;
        Some(tomllex::structural(input).map(|scan| flat(&scan.kinds, &scan.spans)).map_err(|e| e.into_syntax(input.len())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 40);
    println!("{taken} taken of {cases}");
    assert!(cases > 400 && taken >= docs.len() && taken < cases, "{taken} of {cases}");

    let emitted = Emitted {
        kinds: &|kinds, tape| toml_grammar::parse_kinds(kinds, tape).map_err(refused),
        // TOML's grammar asks for no tree: what a parse would say, as JSON's.
        parse: &|input| {
            let input = text_of(input)?;
            let scan = match tomllex::structural(input) {
                Ok(scan) => scan,
                Err(e) => return Some(Some(e.into_syntax(input.len()))),
            };
            let Err(e) = toml_grammar::parse_kinds(&scan.kinds, &mut Vec::new()) else { return Some(None) };
            let expected: Vec<String> = e.expected.iter().map(toml_grammar::describe_expected).collect();
            Some(Some(match scan.spans.get(e.pos) {
                Some(&(from, to)) => unexpected(from as usize, expected.clone(), Some(&input[from as usize..to as usize])),
                None => unexpected(input.len(), expected.clone(), None::<&str>),
            }))
        },
        names_rules: false,
    };
    let (cases, taken) = parsed(&handle, &emitted, &docs, 40);
    again(Handle::build(&text::parser(toml::DSL).unwrap()).unwrap().with_backend(compiled()), &emitted, &docs, 40, (cases, taken));
    println!("{taken} parsed of {cases}");
    assert!(cases > 800 && taken >= docs.len() && taken < cases, "{taken} of {cases}");

    // The lossless trees are one tree, comments in it, and print the
    // documents back.
    let emitted = |text: &str| {
        kept_of(
            text,
            tomllex::structural(text).map(|scan| (scan.kinds, scan.spans)).map_err(|_| ()),
            &|kinds, tape| toml_grammar::parse_kinds(kinds, tape),
            toml_grammar::rule_shape,
        )
    };
    let kept = trees(&handle, &emitted, &docs);
    assert_eq!(trees(&handle.with_backend(compiled()), &emitted, &docs), kept);
    println!("{kept} lossless trees of {}", docs.len());
    assert!(kept >= 1, "{kept}");
}

#[test]
fn nix_is_read_as_emitted() {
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
            return Some(Err(SyntaxError::unclosed(input.len(), if open == 1 { "1 mode".to_string() } else { format!("{open} modes") }, None)));
        }
        let kept: Vec<usize> = (0..scan.kinds.len()).filter(|at| !ignored.contains(&scan.kinds[*at])).collect();
        Some(Ok((kept.iter().map(|at| scan.kinds[*at] as u32).collect(), kept.iter().map(|at| scan.spans[*at]).collect())))
    };
    let (cases, taken) = held(&handle, &emitted, &docs, 30);
    println!("{taken} taken of {cases}");
    assert!(cases > 250 && taken >= 6 && taken < cases, "{taken} of {cases}");

    // A tree a level past the grammar's `nesting`, and one at it.
    for deep in [510, 511, 512, 513, 3000] {
        docs.push(format!("{}x{}", "(".repeat(deep), ")".repeat(deep)).into_bytes());
        docs.push(format!("{}x{}", "[".repeat(deep), "]".repeat(deep)).into_bytes());
    }
    let emitted = Emitted {
        kinds: &|kinds, tape| nix::grammar::parse_kinds(kinds, tape).map_err(refused),
        parse: &|input| Some(nix::grammar::ast::parse(text_of(input)?).err()),
        names_rules: true,
    };
    let (cases, taken) = parsed(&handle, &emitted, &docs, 30);
    again(Handle::build(&text::parser(nix::DSL).unwrap()).unwrap().with_backend(compiled()), &emitted, &docs, 30, (cases, taken));
    println!("{taken} parsed of {cases}");
    assert!(cases > 500 && taken >= 6 && taken < cases, "{taken} of {cases}");
    let too_deep = handle.parse(&format!("{}x{}", "(".repeat(3000), ")".repeat(3000))).err().expect("past the limit");
    assert_eq!(too_deep.message(), "nesting past the limit of 512");

    // The lossless trees are one tree, the comments trivia in it, past
    // the nesting of a typed tree too, and print the documents back.
    let emitted = |text: &str| parso_nix::lossless(text).map(|tree| kept_tree(&tree, text.as_bytes())).map_err(|_| ());
    let kept = trees(&handle, &emitted, &docs);
    assert_eq!(trees(&handle.with_backend(compiled()), &emitted, &docs), kept);
    println!("{kept} lossless trees of {}", docs.len());
    assert!(kept >= 6, "{kept}");
}

/// A handle of Nix made of its tables written out, as a `parser!`'s
/// `handle()` is, and of the scanner's `IR` the macro baked: the same
/// trees and the same refusals as the handle built, for a part of the
/// cost. Printed with `--nocapture`.
#[test]
fn a_handle_of_baked_tables_is_the_built_one() {
    use parso_nix::grammar::nix::{self, token};
    let time = |f: &dyn Fn() -> Handle| {
        let start = std::time::Instant::now();
        let handle = f();
        (handle, start.elapsed().as_secs_f64() * 1e3)
    };
    let parser = text::parser(nix::DSL).unwrap();
    let (built, built_ms) = time(&|| Handle::build(&parser).unwrap());
    let tables = built.baked_tables();
    let (baked, baked_ms) = time(&|| Handle::from_baked(nix::DSL, Some(&token::IR), &tables));
    println!("nix: Handle::build {built_ms:.1} ms, of its baked parts {baked_ms:.2} ms; the tables {} bytes as text", tables.len());
    assert_eq!(baked.baked_tables(), tables);
    let mut docs: Vec<Vec<u8>> = vec![b"let f = x: if x == 1 then \"one ${toString x}\" else 2; in f 1".to_vec(), b"{ a = 1 }".to_vec()];
    docs.extend(corpus("nix", ".nix", 60));
    for doc in &docs {
        match (built.parse_bytes(doc), baked.parse_bytes(doc)) {
            (Ok(a), Ok(b)) => assert_eq!(a.sexpr(doc, true), b.sexpr(doc, true)),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
            _ => panic!("one of the two refused {}", String::from_utf8_lossy(doc)),
        }
        // The lossless trees too, the baked handle's rules the built one's.
        match (built.lossless(doc), baked.lossless(doc)) {
            (Ok(a), Ok(b)) => assert_eq!(a.sexp(), b.sexp()),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
            _ => panic!("one of the two refused {} losslessly", String::from_utf8_lossy(doc)),
        }
    }
}

#[test]
fn msgpack_is_read_as_emitted() {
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

    let emitted = Emitted {
        kinds: &|kinds, tape| msgpack::grammar::parse_kinds(kinds, tape).map_err(refused),
        parse: &|input| Some(msgpack::grammar::ast::parse(input).err()),
        names_rules: true,
    };
    let (cases, taken) = parsed(&handle, &emitted, &docs, 60);
    again(Handle::build(&text::parser(msgpack::DSL).unwrap()).unwrap().with_backend(compiled()), &emitted, &docs, 60, (cases, taken));
    println!("{taken} parsed of {cases}");
    assert!(cases > 200 && taken >= docs.len() && taken < cases, "{taken} of {cases}");
}
