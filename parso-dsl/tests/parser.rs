//! A parser described as a value: the lexer and the grammar it is split
//! into.

use parso_dsl::grammar::{Alt, Grammar, Item, Named, Rule};
use parso_dsl::lexer::{Expr, ExprKind, Lexer, Then, Token};
use parso_dsl::parser::{split, Parser, Tokens};
use parso_dsl::At;

fn expr(kind: ExprKind) -> Expr {
    Expr { pos: At(0), kind }
}

fn token(name: &str, pos: u32, kind: ExprKind) -> Token {
    Token { name: name.to_string(), pos: At(pos), expr: expr(kind), then: Then::Stay }
}

fn text(text: &str, pos: u32) -> Item {
    Item::Text(text.to_string(), At(pos))
}

fn r(name: &str) -> Item {
    Item::Ref(name.to_string(), At(0))
}

fn parser(tokens: Vec<Token>, alts: Vec<(Vec<Item>, &str)>) -> Parser {
    let alts = alts.into_iter().map(|(items, label)| Alt { items, label: label.to_string(), pos: At(0) }).collect();
    Parser {
        tokens: Tokens::Text(Lexer {
            name: "calc".to_string(),
            pos: At(100),
            lets: Vec::new(),
            ws: expr(ExprKind::Sym(' ')),
            tokens,
            modes: Vec::new(),
            keywords: false,
            comments: Vec::new(),
        }),
        grammar: Grammar {
            name: "calc".to_string(),
            pos: At(100),
            tokens: None,
            start: Some(Named { name: "e".to_string(), pos: At(101) }),
            labels: Vec::new(),
            token_labels: vec![("Minus".to_string(), "a minus".to_string()), ("Num".to_string(), "a number".to_string())],
            terminals: Vec::new(),
            ignores: Vec::new(),
            nesting: None,
            rules: vec![Rule { name: "e".to_string(), pos: At(1), tiers: Vec::new(), alts }],
            skips: Vec::new(),
            chooses: Vec::new(),
            tables: false,
            ast: None,
            ast_spans: false,
            steps: None,
            reader: None,
        },
    }
}

fn digits() -> ExprKind {
    ExprKind::Plus(Box::new(expr(ExprKind::Class(vec![('0', '9')], false))))
}

/// Text a rule says is a token made for it, a terminal and the words
/// for an error; a token declared as text is that text's, by its text
/// and by its name, where it was declared.
#[test]
fn text_is_a_token_a_terminal_and_a_label() {
    let described = parser(
        vec![token("Num", 10, digits()), token("Minus", 11, ExprKind::Str("-".to_string()))],
        vec![
            (vec![r("e"), text("+", 20), r("e")], "add"),
            (vec![r("Minus"), r("e")], "neg"),
            (vec![text("true", 21), text("+", 22), text("-", 23), text("1", 24)], "word"),
            (vec![r("Num")], "num"),
        ],
    );
    let halves = split(&described).unwrap();
    let Tokens::Text(lexer) = &halves.tokens else { panic!("a text lexer") };
    assert_eq!((lexer.name.as_str(), lexer.keywords), ("Token", true));
    // Made tokens first, in the order the rules say them, each once.
    let names: Vec<(&str, u32)> = lexer.tokens.iter().map(|t| (t.name.as_str(), t.pos.0)).collect();
    assert_eq!(names, [("Plus", 20), ("True", 21), ("N1", 24), ("Num", 10), ("Minus", 11)]);
    assert_eq!(lexer.tokens[1].expr.kind, ExprKind::Str("true".to_string()));

    let grammar = &halves.grammar;
    let path = grammar.tokens.as_ref().map(|path| path.name.as_str());
    assert_eq!((grammar.name.as_str(), path, grammar.ast.is_some(), grammar.reader.is_some()), ("grammar", Some("token"), true, true));
    let terminals: Vec<(char, &str, u32)> = grammar.terminals.iter().map(|t| (t.exact, t.token.name.as_str(), t.token.pos.0)).collect();
    assert_eq!(terminals, [('+', "Plus", 20), ('-', "Minus", 11), ('\u{e002}', "True", 21), ('1', "N1", 24)]);
    // A token that is text is called by its `label`'s words, or by its text.
    let words = |shown: &[(char, &str)]| shown.iter().map(|(c, w)| (*c, w.to_string())).collect::<Vec<_>>();
    assert_eq!(grammar.labels, words(&[('+', "'+'"), ('-', "a minus"), ('\u{e002}', "'true'"), ('1', "'1'")]));
    assert_eq!(grammar.token_labels, [("Num".to_string(), "a number".to_string())]);
    assert_eq!(halves.spelling, words(&[('+', "'+'"), ('-', "'-'"), ('\u{e002}', "'true'"), ('1', "'1'")]));
    let c = Item::Char;
    let rows: Vec<&Vec<Item>> = grammar.rules[0].alts.iter().map(|alt| &alt.items).collect();
    assert_eq!(rows, [&vec![r("e"), c('+'), r("e")], &vec![c('-'), r("e")], &vec![c('\u{e002}'), c('+'), c('-'), c('1')], &vec![r("Num")]]);

    // What it is split into is a lexer and a grammar the engine takes.
    assert!(lexer.lower().unwrap().build().is_ok());
    assert!(grammar.lower().is_ok());
}

/// A made name steps aside for a declared one; a lexer with a mode has
/// no reader; text in a grammar that is no parser's is refused.
#[test]
fn what_a_split_decides() {
    let taken = parser(vec![token("True", 10, digits())], vec![(vec![text("true", 20), r("True")], "s")]);
    let Tokens::Text(lexer) = split(&taken).unwrap().tokens else { panic!("a text lexer") };
    assert_eq!(lexer.tokens[0].name, "True1");

    let mut moded = parser(vec![token("Num", 10, digits())], vec![(vec![r("Num")], "num")]);
    if let Tokens::Text(lexer) = &mut moded.tokens {
        lexer.tokens[0].then = Then::Pop;
    }
    assert!(split(&moded).unwrap().grammar.reader.is_none());

    let e = taken.grammar.lower().unwrap_err();
    assert_eq!(e.at.0, 20);
    assert!(e.message.starts_with("text in a rule is a parser's"), "{e}");
}
