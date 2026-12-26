//! A description in a file of its own, `parser!(pub file = "…")`, and a
//! parser's `handle()`: the run-time handle made of what the macro baked.

#![cfg(feature = "macros")]

use parso::dsl::handle::Handle;
use parso::dsl::{print, text};

parso::parser!(pub file = "tests/parso/calc.parso");

const INPUTS: &[&str] = &[
    "1 - 2 - 3",
    "a -> b -> c",
    "1 + 2 * 3 - 4",
    "1 * 2 + 3 == 4 -> 5 < 6",
    "f x y * - g z",
    "- - 1",
    "f a.b c.d.e",
    "(1 + 2) * 3",
    "x => y => x + y",
    "? a : b : c + 1",
    "[f x (g y) 1]",
];

const REFUSED: &[&str] = &["1 == 2 == 3", "1 + x => x", "1 +", "(1", ")"];

/// The file is read as the braces would be: the same description, the
/// same parse.
#[test]
fn a_file_is_its_description() {
    let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/parso/calc.parso")).unwrap();
    assert_eq!(calc::DSL, print::parser(&text::parser(&file).unwrap()));
    let tree = calc::parse("1 + 2 * 3").unwrap();
    assert!(matches!(tree.kind, calc::ExprKind::Add(..)), "{tree:?}");
    assert!(calc::parse("1 == 2 == 3").unwrap_err().to_string().contains("found `==`"));
}

parso::lexer!(pub file = "tests/parso/words.lexer");
parso::grammar!(file = "tests/parso/lists.grammar");

/// A lexer and a grammar are read from files alike.
#[test]
fn a_lexer_and_a_grammar_are_read_from_files() {
    let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/parso/words.lexer")).unwrap();
    assert_eq!(words::DSL, print::lexer(&text::lexer(&file).unwrap()));
    let scan = words::structural("ab 12 3").unwrap();
    assert_eq!(scan.kinds, [words::K_Id, words::K_Int, words::K_Int]);
    assert!(lists::DSL.contains("start list;"), "{}", lists::DSL);
    assert_eq!(lists::START.to_string(), "list");
    assert!(lists::grammar().checked(&lists::START).is_ok_and(|checked| checked.lr().is_some()));
}

parso::lexer!(pub file = "tests/parso/spelled.lexer");
parso::grammar!(file = "tests/parso/spelled.grammar");

/// A token of literals beside each other is one text, and the lexer's
/// spelling const is emitted for it, so the grammar's spelling tier
/// compiles: the parent emitted no `S_Tok` for `Tok = "a" "b";` and the
/// tier's `two::S_Tok` was a compile error ("cannot find `S_Tok`").
#[test]
fn a_token_of_two_literals_has_one_spelling() {
    assert_eq!(spelled::spelling::Tok, "ab");
    let scan = two::structural("ab ab").unwrap();
    assert_eq!(scan.kinds, [two::K_Tok, two::K_Tok]);
}

/// `handle()` parses as the handle built of the description: the same
/// trees, the same refusals in the same words, and the tables the same
/// tables.
#[test]
fn the_baked_handle_is_the_built_one() {
    let built = Handle::build(&text::parser(calc::DSL).unwrap()).unwrap();
    let baked = calc::handle();
    assert_eq!(baked.baked_tables(), built.baked_tables());
    assert_eq!(baked.kinds(), built.kinds());
    for input in INPUTS {
        let (a, b) = (baked.parse(input).unwrap(), built.parse(input).unwrap());
        assert_eq!(a.sexpr(input.as_bytes(), true), b.sexpr(input.as_bytes(), true), "{input}");
        assert_eq!(a.tape(), b.tape(), "{input}");
    }
    for input in REFUSED {
        let (a, b) = (baked.parse(input).err().unwrap(), built.parse(input).err().unwrap());
        assert_eq!(a.to_string(), b.to_string(), "{input}");
    }
    // It is extended as a built one is.
    let more = baked.extend("more { rule expr { \"{\" expr \"}\" = \"brace\" } }").unwrap();
    let tree = more.parse("{1}").unwrap();
    assert_eq!(tree.label(tree.root()), "brace");
}

/// A tree as S-expressions, for a snapshot.
#[test]
fn a_tree_is_said_as_s_expressions() {
    let input = "f (1 + 2)";
    let tree = calc::handle().parse(input).unwrap();
    assert_eq!(
        tree.sexpr(input.as_bytes(), false),
        "(expr:apply\n  (expr:id (Id \"f\"))\n  (expr:paren\n    (expr:add\n      (expr:num (Num \"1\"))\n      (expr:num (Num \"2\")))))\n"
    );
    assert!(tree.sexpr(input.as_bytes(), true).starts_with("(expr:apply @0..9\n  (expr:id @0..1 (Id @0..1 \"f\"))"));
}

/// What `handle()` saves: a handle built proves the grammar and makes
/// its tables, one baked reads them. Printed with `--nocapture`.
#[test]
fn the_baked_handle_is_cheaper() {
    let parser = text::parser(calc::DSL).unwrap();
    let time = |f: &dyn Fn()| {
        let rounds = 200;
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            f();
        }
        start.elapsed().as_secs_f64() * 1e6 / rounds as f64
    };
    let built = time(&|| drop(std::hint::black_box(Handle::build(&parser).unwrap())));
    let tables = calc::handle().baked_tables();
    let baked = time(&|| drop(std::hint::black_box(Handle::from_baked(calc::DSL, Some(&calc::token::IR), &tables))));
    eprintln!("calc: Handle::build {built:.0} µs, from what parser! baked {baked:.0} µs");
    assert!(baked < built, "{baked} µs baked, {built} µs built");
}
