//! Nix read into its tree, and what is taken and refused held to `rnix`.

use parso_nix::{Expr, parse};
use parso_nix::syntax::{ExprKind, ParamKind};

/// Whether `rnix` takes the text: its parser goes on past an error and
/// keeps a list of them.
fn rnix_takes(text: &str) -> bool {
    rnix::Root::parse(text).errors().is_empty()
}

const TAKEN: &[&str] = &[
    "1",
    "a",
    "a-b",
    "a - b",
    "x: x",
    "x: y: x + y",
    "{ a, b ? 2, ... }: a + b",
    "{ a, b, }: a",
    "{ }: 1",
    "{ ... }: 1",
    "args@{ a, ... }: a",
    "{ a, ... }@args: a",
    "{ }",
    "{ a = 1; b.c = 2; \"d e\" = 3; ${f} = 4; }",
    "rec { a = 1; b = a; }",
    "let a = 1; in a",
    "let in 1",
    "let { body = 1; }",
    "with pkgs; [ a b.c (d e) ]",
    "assert a == b; c",
    "if a then b else c",
    "if a then b else if c then d else e",
    "{ inherit a b; inherit (c) d \"e\"; }",
    "a.b.c or d",
    "a.b or c.d or e",
    "a ? b.c",
    "a ? b && a ? c",
    "!a || b && c -> d",
    "a // b // c",
    "a ++ b ++ c",
    "-a + - b",
    "f -1",
    "f a b c",
    "f (-1)",
    "1 + 2 * 3 - 4 / 5",
    "1.5 + .5 + 1.e3",
    "a < b || c >= d",
    "./a/b + /c/d + ~/e + <nixpkgs/lib> + a/b",
    "http://example.org/x?y=z",
    "./a/${b}/c + ./d${e}.f + ~/${g}",
    "\"\"",
    "\"a ${b} c\"",
    "\"a\\n\\\"b\\${c}\"",
    "\"$a $$ $${b} $\"",
    "\"${a + \"${b}\"}\"",
    "''\n  a ${b} c\n  ''$ ''' ''\\n ' $ $$\n''",
    "''''",
    "a # comment\n",
    "a # comment",
    "# only\na",
    "/* a * b */ a /**/ /***/",
    "{ a = 1; } // { b = 2; }",
    "(x: x) 1",
    "[ ]",
    "[ 1 \"a\" ./b { } [ ] (f x) a.b ]",
    "a.\"b\".${c}",
    "{ a.b.c = 1; }.a.b.c",
    "x: { y }: x y",
    "f { a = 1; } [ 2 ] \"3\"",
    "builtins.map (x: x * 2) [ 1 2 3 ]",
    "let f = x: y: x + y; in f 1 2",
    "{ or = 1; }.or",
    "a.or or b",
];

const REFUSED: &[&str] = &[
    "",
    "1 +",
    "a == b == c",
    "a < b < c",
    "{ a = 1 }",
    "{ a }",
    "[ a, b ]",
    "let a = 1 in a",
    "if a then b",
    "x:",
    "(a",
    "a)",
    "\"abc",
    "''abc",
    "{ a = 1; ",
    "}",
    "inherit a;",
    "{ a, b = 1 }: a",
    "/* open",
    "a/b/",
    "import ./a/ (b)",
];

/// Where the two part: `rnix` takes what the language's own grammar
/// refuses, `?` twice with no parentheses and a function with no
/// parentheses as an operand, and we refuse them as that grammar does.
const OURS_ALONE_REFUSED: &[&str] = &["a ? b ? c", "1 + x: x", "a b: c"];

#[test]
fn what_is_nix_is_taken_and_what_is_not_is_refused_as_rnix_does() {
    for text in TAKEN {
        if let Err(e) = parse(text) {
            panic!("{text:?}: {e}");
        }
        assert!(rnix_takes(text), "{text:?}: rnix refuses it: {:?}", rnix::Root::parse(text).errors());
    }
    for text in OURS_ALONE_REFUSED {
        assert!(parse(text).is_err() && rnix_takes(text), "{text:?}");
    }
    let mut parted = Vec::new();
    for text in REFUSED {
        assert!(parse(text).is_err(), "{text:?} is taken: {:?}", parse(text));
        if rnix_takes(text) {
            parted.push(*text);
        }
    }
    assert!(parted.is_empty(), "rnix takes {parted:?}");
}

/// The tree with every grouping written, for the operators.
fn show(e: &Expr<'_>) -> String {
    let two = |op: &str, a: &Expr<'_>, b: &Expr<'_>| format!("({} {op} {})", show(a), show(b));
    match &e.kind {
        ExprKind::Name(n) => n.to_string(),
        ExprKind::Int(n) | ExprKind::Float(n) => n.to_string(),
        ExprKind::Paren(a) => show(a),
        ExprKind::Implies(a, b) => two("->", a, b),
        ExprKind::Or(a, b) => two("||", a, b),
        ExprKind::And(a, b) => two("&&", a, b),
        ExprKind::Eq(a, b) => two("==", a, b),
        ExprKind::Lt(a, b) => two("<", a, b),
        ExprKind::Update(a, b) => two("//", a, b),
        ExprKind::Add(a, b) => two("+", a, b),
        ExprKind::Sub(a, b) => two("-", a, b),
        ExprKind::Mul(a, b) => two("*", a, b),
        ExprKind::Concat(a, b) => two("++", a, b),
        ExprKind::Not(a) => format!("(!{})", show(a)),
        ExprKind::Neg(a) => format!("(-{})", show(a)),
        ExprKind::Apply(f, x) => format!("({} {})", show(f), show(x)),
        ExprKind::Lambda { param, body } => match &param.kind {
            ParamKind::Name { name } => format!("({name}: {})", show(body)),
            _ => format!("({:?}: {})", param.kind, show(body)),
        },
        ExprKind::If { cond, then, r#else } => format!("(if {} then {} else {})", show(cond), show(then), show(r#else)),
        other => format!("{other:?}"),
    }
}

#[test]
fn operators_group_as_nix_has_them() {
    let shown = |text: &str| show(&parse(text).unwrap_or_else(|e| panic!("{text}: {e}")));
    assert_eq!(shown("a -> b -> c"), "(a -> (b -> c))");
    assert_eq!(shown("a || b && c || d"), "((a || (b && c)) || d)");
    assert_eq!(shown("!a == b"), "((!a) == b)");
    assert_eq!(shown("!a // b"), "((!a) // b)");
    assert_eq!(shown("!a + b"), "(!(a + b))");
    assert_eq!(shown("a // b // c"), "(a // (b // c))");
    assert_eq!(shown("a ++ b ++ c"), "(a ++ (b ++ c))");
    assert_eq!(shown("1 - 2 - 3 * 4"), "((1 - 2) - (3 * 4))");
    assert_eq!(shown("-a * b"), "((-a) * b)");
    assert_eq!(shown("f a b + g c"), "(((f a) b) + (g c))");
    assert_eq!(shown("f -1"), "(f - 1)");
    assert_eq!(shown("x: y: x y"), "(x: (y: (x y)))");
    assert_eq!(shown("if a then b else c + d"), "(if a then b else (c + d))");
    assert_eq!(shown("a < b == c < d"), "((a < b) == (c < d))");
}

#[test]
fn the_tree_keeps_what_was_written() {
    use parso_nix::syntax::{Attr, AttrKind, BindKind, Part, PartKind};
    let text = "{ a.b = \"x${y}\"; }";
    let tree = parse(text).unwrap();
    let ExprKind::Set(binds) = &tree.kind else { panic!("{tree:?}") };
    let [bind] = &binds[..] else { panic!("{binds:?}") };
    let BindKind::Set { path, value } = &bind.kind else { panic!("{binds:?}") };
    assert_eq!(path.attrs[..], [Attr::from(AttrKind::Name("a")), Attr::from(AttrKind::Name("b"))]);
    let ExprKind::String(string) = &value.kind else { panic!("{value:?}") };
    assert_eq!(string.parts[..], [Part::from(PartKind::Chars("x")), Part::from(PartKind::Interp(Expr::from(ExprKind::Name("y"))))]);
    // Each node where it stood.
    assert_eq!(&text[bind.span().range()], "a.b = \"x${y}\";");
    assert_eq!(&text[value.span().range()], "\"x${y}\"");
    assert_eq!(&text[string.parts[1].span().range()], "${y}");
}

/// A function is one variant whatever it takes: a name, a pattern, or
/// both; a pattern's names are a list, a comma after the last and `...`
/// as they were written.
#[test]
fn a_function_takes_a_name_a_pattern_or_both() {
    use parso_nix::syntax::{Formal, PatternKind};
    fn param(text: &'static str) -> ParamKind<'static> {
        match parse(text).unwrap().kind {
            ExprKind::Lambda { param, .. } => param.kind,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(param("x: x"), ParamKind::Name { name: "x" });
    let ParamKind::Pattern { pattern } = param("{ a, b ? 2, }: a") else { panic!() };
    let PatternKind::Formals { formals } = &pattern.kind else { panic!("{pattern:?}") };
    let [Formal { name: "a", default: None, .. }, Formal { name: "b", default: Some(two), .. }] = &formals[..] else { panic!("{formals:?}") };
    assert_eq!(two.kind, ExprKind::Int("2"));
    let ParamKind::PatternAt { pattern, name: "args" } = param("{ a, ... }@args: a") else { panic!() };
    assert!(matches!(&pattern.kind, PatternKind::Rest { formals } if formals.len() == 1));
    let ParamKind::AtPattern { name: "args", pattern } = param("args@{ ... }: 1") else { panic!() };
    assert!(matches!(&pattern.kind, PatternKind::Rest { formals } if formals.is_empty()));
    assert!(matches!(param("{ }: 1"), ParamKind::Pattern { pattern } if pattern.kind == PatternKind::Empty));
    // One `inherit`, from a set or not.
    let tree = parse("{ inherit a; inherit (b) c d; }").unwrap();
    let ExprKind::Set(binds) = &tree.kind else { panic!() };
    let parso_nix::syntax::BindKind::Inherit { from: None, attrs } = &binds[0].kind else { panic!("{binds:?}") };
    assert_eq!(attrs.len(), 1);
    let parso_nix::syntax::BindKind::Inherit { from: Some(b), attrs } = &binds[1].kind else { panic!("{binds:?}") };
    assert_eq!((&b.kind, attrs.len()), (&ExprKind::Name("b"), 2));
}

#[test]
fn an_error_says_where_and_what_could_stand_there() {
    let said = |text: &str| parse(text).unwrap_err().to_string();
    // A refusal inside a binding says so, and the expression it is in.
    let missing = said("{ a = 1 }");
    // The catalogue's help after it.
    assert!(missing.starts_with("syntax error at byte 8: expected `expr`, ") && missing.ends_with("found `}` while parsing `set` (`bind`); a binding ends with `;`: `{ a = 1; }`"), "{missing}");
    assert!(said("{ x = f (g 1; }").ends_with("found `;` while parsing `paren` (`expr`) in `bind`"), "{}", said("{ x = f (g 1; }"));
    // At the end, inside the binding `a` began.
    assert_eq!(said("let a = 1; a"), "expected '.' or '=', found end of input inside `bind` at byte 12; a `let` ends with `in` and the body its bindings are for: `let a = 1; in a`");
    let cut = parse("let a = 1; a").unwrap_err();
    let parso_nix::ErrorKind::Eof { open: Some(open), .. } = cut.kind() else { panic!("{cut:?}") };
    assert_eq!((&*open.what, open.at.clone()), ("`bind`", Some(11..11)));
    assert_eq!(said("\"abc"), "the input ends inside 1 mode at byte 4");
}

/// Nesting is counted where the tree is built, whichever way it nests,
/// and nothing is built past the limit.
#[test]
fn nesting_has_a_limit_and_no_stack_to_overflow() {
    let deep = |open: &str, close: &str, n: usize| format!("{}1{}", open.repeat(n), close.repeat(n));
    assert!(parse(&deep("(", ")", 500)).is_ok());
    assert!(parse(&deep("[", "]", 500)).is_ok());
    for text in [deep("(", ")", 200_000), deep("[", "]", 200_000), deep("x: ", "", 200_000), deep("!", "", 200_000), deep("", " + 1", 200_000)] {
        let said = parse(&text).unwrap_err().to_string();
        assert!(said.starts_with("nesting past the limit of 2048"), "{said}");
    }
    // A list is as long as it likes.
    assert!(parse(&format!("[{}]", " 1".repeat(200_000))).is_ok());
}

/// The crate's root is what a user names, and a glob of it shadows
/// nothing of `std`: the tree's types are in `syntax`. They were at the
/// root, and `use parso_nix::*` made `String` the rule's.
mod a_glob_of_the_root {
    use parso_nix::*;

    #[test]
    fn shadows_nothing_of_std() {
        let text: String = String::from("a.b");
        let tree: Expr = parse(&text).unwrap();
        assert!(matches!(tree.kind, syntax::ExprKind::Select { .. }), "{tree:?}");
        let _: Option<parso_nix::Error> = parse("{").err();
    }
}

/// What a refusal is drawn as: one label of what was expected, one of
/// the innermost rule it was in, by its production, and the rest of
/// them in a note; the expression that is the whole input unsaid, and
/// what could stand there said as the rule it is.
#[test]
fn a_refusal_is_drawn_with_its_innermost_rule() {
    use parso_core::diagnostic::{render, Config, Diagnostic};
    let src = "{ x = 1 + * 2; }";
    let e = parse(src).unwrap_err();
    assert_eq!(e.to_string(), "syntax error at byte 10: expected `expr`, found `*` while parsing `add` (`expr`) in `bind`");
    assert_eq!(e.labels().len(), 1);
    assert_eq!(
        render(&e, src, "in.nix", &Config::default()),
        "Error[parso::syntax]: expected `expr`, found `*`
   ╭─[in.nix:1:11]
   │
 1 │ { x = 1 + * 2; }
   │       ┬   ┬
   │       │   ╰── expected `expr`
   │       ╰── in this `add` (`expr`)
   │
   │ Note: while parsing `add` (`expr`) in `bind`
───╯
"
    );
    // A list's production said, and the tokens no rule begins with.
    let src = "{\n  a = [ 1 2 ;\n  b = 3;\n}";
    let e = parse(src).unwrap_err();
    assert_eq!(e.message(), "expected `expr`, '.', ']' or 'or', found `;` while parsing `list` (`expr`) in `bind`");
    let parso_nix::ErrorKind::Syntax { expected: parso_core::error::Expected::Rules { rules, tokens }, contexts, .. } = e.kind() else { panic!("{e:?}") };
    assert_eq!((rules.len(), tokens.len(), contexts.len()), (1, 3, 3));
    assert!(contexts[2].whole && !contexts[0].whole);
}

#[test]
fn the_lossless_tree_prints_back_what_was_written() {
    use parso_core::tape::Child;
    let text = "# head\n{ a = 1; /* b */ b = [ 1 2 ];\n  c = x: x; } # tail";
    let tree = parso_nix::lossless(text).unwrap();
    assert_eq!(tree.print(), text.as_bytes());
    // Every token in the tree, each with its parent; a comment the
    // leading trivia of the token after it, the last one the tree's.
    let mut tokens = 0;
    tree.walk(|e| {
        if let Child::Token(t) = e {
            tokens += 1;
            assert!(tree.parent(e).is_some(), "token {t}");
        }
    });
    assert_eq!(tokens, tree.tokens());
    let b = (0..tree.tokens() as u32).find(|&t| tree.token_text(t) == b"b").unwrap();
    assert!(tree.leading(b).iter().any(|p| &text[p.span.range()] == "/* b */"));
    // A line comment is the lexer's tokens of it, `#`, its words, its newline.
    let said = |pieces: &[parso_core::lossless::Piece]| pieces.iter().map(|p| &text[p.span.range()]).collect::<Vec<_>>();
    assert_eq!(said(tree.trailing()), [" ", "#", " tail"]);
    assert_eq!(said(tree.leading(0)), ["#", " head", "\n"]);
    let dump = tree.sexp();
    assert!(dump.starts_with("(expr"), "{dump}");
    assert!(parso_nix::lossless("{ a = 1 }").is_err());
}

#[test]
fn the_catalogue_reaches_its_states() {
    assert_eq!(parso_nix::messages::check(), Vec::<String>::new());
    assert_eq!(parso_nix::messages::catalogue().len(), parso_nix::messages::ENTRIES.len());
}

#[test]
fn a_let_with_no_in_says_so() {
    let text = "let a = 1; a";
    let e = parso_nix::parse(text).unwrap_err();
    let shown = parso_core::diagnostic::render(&e, text, "a.nix", &parso_core::diagnostic::Config { color: false, unicode: false });
    println!("{e}\n{shown}");
    assert!(e.help_text().unwrap().contains("`in`"), "{e}");
    assert!(shown.contains("`in`"), "{shown}");
    // Elsewhere as deep in a `let`, the same.
    let e = parso_nix::parse("let x = { y = 2; }; y").unwrap_err();
    assert!(e.help_text().is_some_and(|h| h.contains("`in`")), "{e}");
}

#[test]
fn a_damaged_file_says_each_of_its_errors() {
    let text = "{\n  a = 1\n  b = [ 1 2 ;\n  c = x: x;\n  d = if a then b;\n}\n";
    let r = parso_nix::parse_recovering(text);
    let config = parso_core::diagnostic::Config { color: false, unicode: false };
    let shown: String = r.errors.iter().map(|e| parso_core::diagnostic::render(e, text, "damaged.nix", &config)).collect::<Vec<_>>().join("\n");
    println!("{shown}");
    assert!(r.errors.len() >= 3, "{shown}");
    let lossless = r.lossless.expect("every error repaired");
    assert_eq!(lossless.print(), text.as_bytes());
    assert!((0..lossless.tokens() as u32).any(|t| lossless.missing(t)));
    assert!(r.tree.is_some());
    // A text `parse` takes is read with no errors.
    let r = parso_nix::parse_recovering("{ a = 1; }");
    assert!(r.errors.is_empty() && r.tree.is_some());
}
