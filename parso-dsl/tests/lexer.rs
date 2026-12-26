//! A lexer described as a value, with no macro: what it lowers to, what
//! it is refused for and where.

use parso_dsl::lexer::{Expr, ExprKind, Let, Lexer, Mode, Then, Token};
use parso_dsl::lexer::Built;
use parso_dsl::At;

fn at(pos: u32, kind: ExprKind) -> Expr {
    Expr { pos: At(pos), kind }
}

fn letters() -> ExprKind {
    ExprKind::Plus(Box::new(at(0, ExprKind::Class(vec![('a', 'z')], false))))
}

fn token(name: &str, pos: u32, kind: ExprKind) -> Token {
    Token { name: name.to_string(), pos: At(pos), expr: at(pos, kind), then: Then::Stay }
}

fn lexer(tokens: Vec<Token>) -> Lexer {
    Lexer {
        name: "T".to_string(),
        pos: At(100),
        lets: Vec::new(),
        ws: at(101, ExprKind::Sym(' ')),
        tokens,
        modes: Vec::new(),
        keywords: false,
        comments: Vec::new(),
    }
}

/// Two descriptions that say the same are equal wherever they say it.
#[test]
fn a_position_is_no_part_of_what_is_said() {
    let (mut a, b) = (lexer(vec![token("Id", 1, letters())]), lexer(vec![token("Id", 7, letters())]));
    assert_eq!(a, b);
    a.tokens[0].name = "Name".to_string();
    assert_ne!(a, b);
}

/// A name stands for what its `let` said, at the place the name is
/// used; and the lexer built of it reads what the written-out one does.
#[test]
fn a_name_is_what_it_was_given() {
    let mut named = lexer(vec![token("Id", 1, ExprKind::Named("word".to_string()))]);
    named.lets.push(Let { name: "word".to_string(), pos: At(2), expr: at(3, letters()) });
    let lowered = named.lower().unwrap();
    assert_eq!(lowered.modes[0].tokens[0].expr, at(1, letters()));
    assert_eq!(lowered.modes[0].tokens[0].expr.pos.0, 1);
    assert_eq!(lowered, lexer(vec![token("Id", 1, letters())]).lower().unwrap());
    let Built::Plain(plain) = lowered.build().unwrap() else { panic!("a lexer of no modes") };
    assert_eq!(plain.ws_chars, vec![' ']);
    assert_eq!(plain.checked.lex("ab  c".chars()).map(|tokens| tokens.len()), Ok(2));
}

/// A name is known from its line on: not before it, not in its own
/// `let`, and once.
#[test]
fn a_name_is_known_from_its_line_on() {
    let unknown = lexer(vec![token("Id", 1, ExprKind::Named("word".to_string()))]);
    let e = unknown.lower().unwrap_err();
    assert_eq!((e.at.0, e.message.as_str()), (1, "nothing is named `word`: say `let word = …;` on a line before this one"));

    let mut own = lexer(vec![token("Id", 1, letters())]);
    own.lets.push(Let { name: "word".to_string(), pos: At(2), expr: at(3, ExprKind::Named("word".to_string())) });
    assert_eq!(own.lower().unwrap_err().at.0, 3);

    let mut twice = lexer(vec![token("Id", 1, letters())]);
    twice.lets.push(Let { name: "word".to_string(), pos: At(2), expr: at(3, letters()) });
    twice.lets.push(Let { name: "word".to_string(), pos: At(4), expr: at(5, letters()) });
    let e = twice.lower().unwrap_err();
    assert_eq!((e.at.0, e.message.as_str()), (4, "`word` is named twice"));
}

/// `keywords;` takes a token that is one piece of text out of each
/// other token of its mode that matches it, and out of no other.
#[test]
fn keywords_are_taken_out_of_the_tokens_that_match_them() {
    let tokens = vec![
        token("Let", 1, ExprKind::Str("let".to_string())),
        token("Id", 2, letters()),
        token("Plus", 3, ExprKind::Sym('+')),
    ];
    let mut with = lexer(tokens);
    assert!(with.lower().unwrap().build().is_err());
    with.keywords = true;
    let lowered = with.lower().unwrap();
    let id = &lowered.modes[0].tokens[1].expr;
    assert_eq!(id.kind, ExprKind::Diff(vec![at(2, letters()), at(1, ExprKind::Str("let".to_string()))]));
    assert_eq!(lowered.modes[0].tokens[2].expr.kind, ExprKind::Sym('+'));
    let Built::Plain(plain) = lowered.build().unwrap() else { panic!("a lexer of no modes") };
    assert!(plain.checked.regexes()[1].matches("lets".chars()) && !plain.checked.regexes()[1].matches("let".chars()));
}

/// A refusal is under the later of the two tokens it is about, by their
/// names.
#[test]
fn a_refusal_names_its_tokens_and_stands_at_the_later() {
    let overlap = lexer(vec![token("Let", 1, ExprKind::Str("let".to_string())), token("Id", 2, letters())]);
    let e = overlap.lower().unwrap().build().err().unwrap();
    assert_eq!(e.at.0, 2);
    assert!(e.message.starts_with("the lexer fails construction: tokens `Let` and `Id` both match some text"), "{e}");

    let mut ws = lexer(vec![token("Id", 1, letters())]);
    ws.ws = at(9, ExprKind::Str("  ".to_string()));
    let e = ws.lower().unwrap().build().err().unwrap();
    assert_eq!((e.at.0, e.message.as_str()), (9, "`ws` must be a plain character set (literals, classes, `|`)"));
}

/// Modes: a token goes to a mode by its name, `main` being the top
/// level; what is refused is refused where it was said.
#[test]
fn modes_are_named_and_checked() {
    let quote = || ExprKind::Sym('"');
    let string = Mode {
        name: "string".to_string(),
        pos: At(20),
        ws: None,
        tokens: vec![
            token("Chars", 21, ExprKind::Plus(Box::new(at(0, ExprKind::Class(vec![('"', '"')], true))))),
            Token { then: Then::Pop, ..token("End", 22, quote()) },
        ],
    };
    let open = |mode: &str| Token { then: Then::Push(mode.to_string(), At(11)), ..token("Quote", 10, quote()) };
    let mut moded = lexer(vec![open("string"), token("Id", 12, letters())]);
    moded.modes.push(string.clone());
    let lowered = moded.lower().unwrap();
    assert_eq!(lowered.modes.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["main", "string"]);
    let Built::Moded(built) = lowered.build().unwrap() else { panic!("a lexer of modes") };
    assert_eq!(built.seps, [Some(' '), None]);
    use parso_core::modes::Transition;
    assert_eq!(built.transitions, [Transition::Push(1), Transition::Stay, Transition::Stay, Transition::Pop]);

    let mut nowhere = lexer(vec![open("text"), token("Id", 12, letters())]);
    nowhere.modes.push(string.clone());
    let e = nowhere.lower().unwrap().build().err().unwrap();
    assert_eq!((e.at.0, e.message.as_str()), (11, "no mode is named `text`"));

    let mut twice = moded.clone();
    twice.modes.push(Mode { pos: At(30), tokens: Vec::new(), ..string.clone() });
    let e = twice.lower().unwrap().build().err().unwrap();
    assert_eq!((e.at.0, e.message.as_str()), (30, "mode `string` is declared twice (`main` is the top level)"));

    let mut shared = moded.clone();
    shared.modes[0].tokens.push(token("Id", 23, ExprKind::Sym('x')));
    let e = shared.lower().unwrap().build().err().unwrap();
    assert_eq!((e.at.0, e.message.as_str()), (23, "duplicate token name: a token belongs to exactly one mode"));
}
