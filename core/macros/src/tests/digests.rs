//! What every `lexer!`, `grammar!` and `parser!` of this repository
//! expands to, as a digest each, held to a file: the pin that the
//! macros' front end is moved under (docs/runtime.md). An expansion
//! that is meant to change is blessed, `PARSO_BLESS=1`, and the file's
//! diff says which ones did.
use crate::bytes;
use crate::grammar::grammar_tokens;
use crate::lexer::LexerSource;
use crate::lexer::lexer_tokens;
use crate::parser::parser_tokens;
use crate::spans::Spans;
use proc_macro2::{TokenStream as TokenStream2, TokenTree};
use quote::quote;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Every macro call in `tokens`, however deep: which macro, and
/// what it is given.
fn calls(tokens: TokenStream2, out: &mut Vec<(String, TokenStream2)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        let TokenTree::Group(group) = tree else { continue };
        let named = match (at.checked_sub(2).map(|i| &trees[i]), at.checked_sub(1).map(|i| &trees[i])) {
            (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(bang))) if bang.as_char() == '!' => Some(name.to_string()),
            _ => None,
        };
        match named.as_deref() {
            // A description in a file of its own is the file's, and none here.
            Some("lexer" | "grammar" | "parser") if crate::file::is_file_form(&group.stream()) => {}
            Some(name @ ("lexer" | "grammar" | "parser")) => out.push((name.to_string(), group.stream())),
            _ => calls(group.stream(), out),
        }
    }
}

/// The repository's root: this crate is `core/macros` in it.
fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap()
}

/// Each crate's directory: `core/<name>`, `tools/<name>` and
/// `parsers/<format>/<part>`.
fn crates(root: &Path) -> Vec<PathBuf> {
    let below = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().map(|entry| entry.unwrap().path());
    let mut dirs: Vec<PathBuf> = below(root.join("core")).chain(below(root.join("tools"))).chain(below(root.join("parsers")).flat_map(below)).collect();
    dirs.retain(|dir| dir.join("Cargo.toml").is_file());
    dirs.sort();
    dirs
}

fn sources(root: &Path, nix: bool) -> Vec<PathBuf> {
    let mut dirs = vec![root.join("tests"), root.join("examples"), root.join("benches")];
    let nix_dir = root.join("parsers/nix/parser");
    for dir in crates(root) {
        // This crate's own sources are the macros, and their tests'
        // grammars are fragments in `quote!`.
        if dir != Path::new(env!("CARGO_MANIFEST_DIR")) && (dir == nix_dir) == nix {
            dirs.extend([dir.join("src"), dir.join("src/bin"), dir.join("tests"), dir.join("benches")]);
        }
    }
    if nix {
        dirs.retain(|dir| dir.starts_with(&nix_dir));
    }
    let mut files: Vec<PathBuf> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    files
}

/// FNV-1a, 64 bits: a digest with no dependency.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// `tokens` without each `DSL` item: `#[doc = …] pub const DSL: &str = "…";`.
fn without_dsl(tokens: TokenStream2) -> TokenStream2 {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < trees.len() {
        let is = |k: usize, word: &str| matches!(trees.get(at + k), Some(TokenTree::Ident(id)) if id == word);
        if matches!(&trees[at], TokenTree::Punct(p) if p.as_char() == '#') && is(2, "pub") && is(3, "const") && is(4, "DSL") {
            at += 11;
            continue;
        }
        out.push(match &trees[at] {
            TokenTree::Group(group) => TokenTree::Group(proc_macro2::Group::new(group.delimiter(), without_dsl(group.stream()))),
            other => other.clone(),
        });
        at += 1;
    }
    out.into_iter().collect()
}

/// What a macro call describes.
#[derive(Debug, PartialEq)]
enum Described {
    Lexer(parso_dsl::lexer::Lexer),
    Bytes(parso_dsl::bytes::Lexer),
    Grammar(parso_dsl::grammar::Grammar),
    Parser(parso_dsl::parser::Parser),
}

fn described(name: &str, input: TokenStream2) -> Described {
    read(name, input).unwrap()
}

fn read(name: &str, input: TokenStream2) -> syn::Result<Described> {
    let mut spans = Spans::default();
    Ok(match name {
        "lexer" if bytes::is_byte_lexer(&input) => Described::Bytes(bytes::ByteSource::read(input)?.model),
        "lexer" => Described::Lexer(LexerSource::read(input)?.model),
        "grammar" => Described::Grammar(spans.read(input, parso_dsl::text::grammar_in)?),
        _ => Described::Parser(spans.read(input, |trees, end| parso_dsl::text::parser_in(trees, end, &|_| None))?),
    })
}

fn printed(described: &Described) -> String {
    match described {
        Described::Lexer(lexer) => parso_dsl::print::lexer(lexer),
        Described::Bytes(lexer) => parso_dsl::print::bytes(lexer),
        Described::Grammar(grammar) => parso_dsl::print::grammar(grammar),
        Described::Parser(parser) => parso_dsl::print::parser(parser),
    }
}

/// The parsers a file has, for the `use`s of one of them: a `use`'s
/// path names one by its last segment, as the include lane's fetch
/// round resolves it, here without the rounds — the parser read with
/// the others of the file.
struct Peers<'a> {
    of: &'a [(String, TokenStream2)],
    reading: std::cell::RefCell<Vec<String>>,
}

impl Peers<'_> {
    /// The parser a `use`'s path names, read of the file's own — its
    /// `use`s resolved the same way, a cycle of them no parser, as the
    /// fetch rounds leave a refusal.
    fn resolve(&self, path: &str) -> Option<parso_dsl::parser::Parser> {
        let name = path.rsplit("::").next().unwrap_or(path);
        if self.reading.borrow().iter().any(|read| read == name) {
            return None;
        }
        let peer = self.of.iter().find(|(kind, input)| {
            kind == "parser" && crate::head::head(input.clone()).is_some_and(|(_, found, _)| found == name)
        });
        let text = peer?.1.to_string();
        self.reading.borrow_mut().push(name.to_string());
        let parser = parso_dsl::text::parser_with(&text, &|path| self.resolve(path));
        self.reading.borrow_mut().pop();
        parser.ok()
    }
}

/// Every lexer, grammar and parser in the repository is printed to
/// text that the macros read back to the same description.
#[test]
fn what_is_printed_reads_back_the_same() {
    let root = repository();
    let mut seen = 0;
    for nix in [false, true] {
        for file in sources(root, nix) {
            let text = std::fs::read_to_string(&file).unwrap();
            let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
            let mut found = Vec::new();
            calls(tokens, &mut found);
            for (name, input) in &found {
                // A parser whose `use` names a parser of the file is
                // read with it: the includer as the include lane
                // expands it, its `use`s resolved. The four in
                // `macro_rules!` are templates, `$name` in them.
                let read_in = |input: TokenStream2| match read(name, input.clone()) {
                    Ok(described) => Ok(described),
                    Err(e) if name == "parser" => {
                        let peers = Peers { of: &found, reading: std::cell::RefCell::new(Vec::new()) };
                        let mut spans = Spans::default();
                        spans
                            .read(input, |trees, end| parso_dsl::text::parser_in(trees, end, &|path| peers.resolve(path)))
                            .map(Described::Parser)
                            .map_err(|_| e)
                    }
                    Err(e) => Err(e),
                };
                let Ok(first) = read_in(input.clone()) else {
                    assert!(file.ends_with("tests/plan_forced.rs"), "{}: a {name}! is not read", file.display());
                    continue;
                };
                let text = printed(&first);
                let tokens: TokenStream2 = text.parse().unwrap_or_else(|e| panic!("{}: {e}\n{text}", file.display()));
                let again = read(name, tokens).unwrap_or_else(|e| panic!("{}: a {name}! is not read back, {e}\n{text}", file.display()));
                assert!(first == again, "{}: a {name}! is not what its text reads as\n{text}", file.display());
                assert_eq!(text, printed(&again));
                seen += 1;
            }
        }
    }
    assert_eq!(seen, 136, "the 140 expansions less the four templates");
}

/// What a parser's text is: the tokens, then the rules, a part in
/// parentheses only where it must be.
#[test]
fn a_parser_is_printed_as_it_would_be_written() {
    let calc = described("parser", quote! {
        pub calc {
            // The tokens.
            Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
            let letter = ['a'..='z' 'A'..='Z' '_'];
            Id = letter (letter | ['0'..='9'])* - "let";
            ws = [' ' '\n'];
            Quote = '"' => push string;
            mode string { Chars = [^'"']+; End = '"' => pop; }
            start expr;
            label Num = "a number";
            nesting 64;
            rule expr {
                left { expr "+" expr = "add", expr "-" expr = "sub" }
                right pow { expr "^" expr = "pow" }
                Num = "num",
                Id "(" sep(expr, ",") ")" = "call",
                Quote Chars* End = "text",
                ("(" expr ")" | "[" pow "]")? [ "!" ] = "paren",
                = "nothing",
            }
        }
    });
    assert_eq!(
        printed(&calc),
            r#"calc {
    let letter = ['a'..='z' 'A'..='Z' '_'];
    ws = [' ' '\n'];
    Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
    Id = letter (letter | ['0'..='9'])* - "let";
    Quote = '"' => push string;
    mode string {
        Chars = [^'"']+;
        End = '"' => pop;
    }
    start expr;
    label Num = "a number";
    nesting 64;
    rule expr {
        left {
            expr "+" expr = "add",
            expr "-" expr = "sub",
        }
        right pow {
            expr "^" expr = "pow",
        }
        Num = "num",
        Id "(" sep(expr, ",") ")" = "call",
        Quote (Chars)* End = "text",
        [("(" expr ")" | "[" pow "]")] ["!"] = "paren",
        = "nothing",
    }
}
"#
    );
    let Described::Parser(parser) = &calc else { unreachable!() };
    assert_eq!(
        parso_dsl::ebnf::parser(parser),
            r#"expr   ::= expr "+" pow
         | expr "-" pow
         | pow
pow    ::= expr_2 "^" pow
         | expr_2
expr_2 ::= Num
         | Id "(" (expr ("," expr)*)? ")"
         | Quote Chars* End
         | ("(" expr ")" | "[" pow "]")? "!"?
         | /* nothing */

/* tokens; `ws` is passed over between them */
Num    ::= [0-9]+ ("." [0-9]+)?
Id     ::= letter (letter | [0-9])* - "let"
Quote  ::= "\""
letter ::= [a-zA-Z_]
ws     ::= [\s\n]

/* tokens in mode `string` */
Chars  ::= [^"]+
End    ::= "\""
"#
    );
}

/// What each description of a crate costs, held to a file beside
/// this one: every lexer, grammar and parser of the file in turn.
#[test]
fn reports_are_what_they_were() {
    use parso_dsl::report;
    let root = repository();
    for (golden, file) in [
        ("report_json.txt", "parsers/json/parser/src/grammar.rs"),
        ("report_xml.txt", "parsers/xml/parser/src/grammar.rs"),
        ("report_toml.txt", "parsers/toml/parser/src/grammar.rs"),
        ("report_msgpack.txt", "parsers/msgpack/parser/src/grammar.rs"),
        ("report_nix.txt", "parsers/nix/parser/src/grammar.rs"),
    ] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        let mut found = Vec::new();
        calls(source.parse().unwrap(), &mut found);
        let mut text = String::new();
        for (name, input) in found {
            text += &match described(&name, input) {
                Described::Lexer(lexer) => report::lexer(&lexer).unwrap().to_string(),
                Described::Bytes(lexer) => report::bytes(&lexer).unwrap().to_string(),
                Described::Grammar(grammar) => report::grammar(&grammar, &[]).unwrap().to_string(),
                Described::Parser(parser) => report::parser(&parser).unwrap().to_string(),
            };
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
        if std::env::var_os("PARSO_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
    }
}

/// The IR of each lexer of text a crate has, held to a file beside
/// this one; and every lexer of text in the repository has an IR
/// that holds: each way is of its state's row.
#[test]
fn irs_are_what_they_were() {
    let root = repository();
    let ir = |tokens: &parso_dsl::lexer::Lexer| {
        let ir = tokens.lower().unwrap().ir().unwrap().unwrap_or_else(|e| panic!("{}: {e}", tokens.name));
        ir.verify().unwrap_or_else(|e| panic!("{}: {e}", tokens.name));
        format!("lexer {}\n{}", tokens.name, ir.dump())
    };
    for (golden, file) in [
        ("ir_json.txt", "parsers/json/parser/src/grammar.rs"),
        ("ir_xml.txt", "parsers/xml/parser/src/grammar.rs"),
        ("ir_toml.txt", "parsers/toml/parser/src/grammar.rs"),
        ("ir_nix.txt", "parsers/nix/parser/src/grammar.rs"),
    ] {
        let source = std::fs::read_to_string(root.join(file)).unwrap();
        let mut found = Vec::new();
        calls(source.parse().unwrap(), &mut found);
        let mut text = String::new();
        for (name, input) in found {
            match described(&name, input) {
                Described::Lexer(tokens) | Described::Parser(parso_dsl::parser::Parser { tokens: parso_dsl::parser::Tokens::Text(tokens), .. }) => text += &ir(&tokens),
                _ => {}
            }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
        if std::env::var_os("PARSO_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
    }
    let mut held = 0;
    for file in sources(root, false).into_iter().chain(sources(root, true)) {
        let Ok(tokens) = std::fs::read_to_string(&file).unwrap().parse::<TokenStream2>() else { continue };
        let mut found = Vec::new();
        calls(tokens, &mut found);
        for (name, input) in found {
            let Ok(described) = read(&name, input) else { continue };
            match described {
                Described::Lexer(tokens) | Described::Parser(parso_dsl::parser::Parser { tokens: parso_dsl::parser::Tokens::Text(tokens), .. }) => {
                    // A lexer a test wrote to be refused has none, and
                    // one written to be over the cap of states.
                    if tokens.lower().is_ok_and(|lowered| lowered.ir().is_ok_and(|ir| ir.is_ok())) {
                        ir(&tokens);
                        held += 1;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(held >= 30, "{held} lexers of text held");
}

/// The EBNF of a grammar and of a parser a crate has, each held to
/// a file beside this one.
#[test]
fn ebnf_is_what_it_was() {
    use parso_dsl::parser::{Parser, Tokens};
    let root = repository();
    let of = |file: &str, which: &str| {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let mut found = Vec::new();
        calls(text.parse().unwrap(), &mut found);
        let lexer = found.iter().find(|(name, _)| name == "lexer").map(|(name, input)| described(name, input.clone()));
        let (name, input) = found.into_iter().find(|(name, _)| name == which).unwrap();
        // A grammar beside its lexer is shown with it, as a parser is.
        match (described(&name, input), lexer) {
            (Described::Parser(parser), _) => parso_dsl::ebnf::parser(&parser),
            (Described::Grammar(grammar), Some(Described::Lexer(lexer))) => parso_dsl::ebnf::parser(&Parser { tokens: Tokens::Text(lexer), grammar, uses: Vec::new(), text: None }),
            (Described::Grammar(grammar), _) => parso_dsl::ebnf::grammar(&grammar),
            _ => unreachable!("a grammar or a parser"),
        }
    };
    for (golden, file, which) in [
        ("ebnf_json.txt", "parsers/json/parser/src/grammar.rs", "grammar"),
        ("ebnf_nix.txt", "parsers/nix/parser/src/grammar.rs", "parser"),
        ("ebnf_msgpack.txt", "parsers/msgpack/parser/src/grammar.rs", "parser"),
    ] {
        let text = of(file, which);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
        if std::env::var_os("PARSO_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
    }
}

/// The size and digest of each expansion in a library crate's
/// sources: what a user of the crate compiles. A test's, a bench's
/// or the lab's is held by what it runs.
fn held(golden: &str, nix: bool) {
    let root = repository();
    let library = |file: &Path| {
        let path = file.strip_prefix(root).unwrap();
        path.parent().is_some_and(|dir| dir.ends_with("src")) && !path.starts_with("tools/plan-lab") && !path.starts_with("tools/facade-check")
    };
    let mut lines = String::new();
    for file in sources(root, nix).into_iter().filter(|file| library(file)) {
        let text = std::fs::read_to_string(&file).unwrap();
        let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
        let mut found = Vec::new();
        calls(tokens, &mut found);
        for (nth, (name, input)) in found.into_iter().enumerate() {
            let out = match name.as_str() {
                "lexer" => lexer_tokens(input),
                "grammar" => grammar_tokens(input),
                _ => parser_tokens(input),
            };
            // The goldens are of before an expansion had its `DSL`.
            let out = without_dsl(out).to_string();
            let path = file.strip_prefix(root).unwrap().display();
            writeln!(lines, "{path} {nth} {name}! {} bytes {:016x}", out.len(), digest(&out)).unwrap();
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
    if std::env::var_os("PARSO_BLESS").is_some() {
        std::fs::write(&path, &lines).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    let differ: Vec<&str> = lines.lines().filter(|line| !kept.lines().any(|k| k == *line)).collect();
    assert!(
        differ.is_empty() && lines.lines().count() == kept.lines().count(),
        "{} expansions are not what {golden} has; the first:\n{}",
        differ.len(),
        differ.iter().take(8).copied().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn every_expansion_is_what_it_was() {
    held("expansion_digests.txt", false);
}

/// Nix's is seconds of LR construction: run with `--ignored`.
#[test]
#[ignore]
fn nix_expands_to_what_it_did() {
    held("expansion_digests_nix.txt", true);
}
