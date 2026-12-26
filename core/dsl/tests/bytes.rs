//! A byte lexer described as a value, with no macro: what it lowers to,
//! what it is refused for and where.

use parso_core::counted::{Count, Then};
use parso_dsl::bytes::{Action, Bytes, End, Form, Let, Lexer, Token};
use parso_dsl::At;

fn form(pos: u32, header: Bytes, action: Action) -> Form {
    Form { pos: At { at: pos, source: 0 }, header, action, action_pos: At { at: pos + 1, source: 0 } }
}

fn token(name: &str, pos: u32, forms: Vec<Form>) -> Token {
    Token { name: name.to_string(), pos: At { at: pos, source: 0 }, forms, top: false }
}

fn lexer(tokens: Vec<Token>) -> Lexer {
    Lexer { name: "T".to_string(), pos: At { at: 100, source: 0 }, lets: Vec::new(), tokens, end: None }
}

fn byte(b: u8) -> Bytes {
    Bytes::Text(vec![b])
}

/// A count's field is bytes the header ends with, added where the form
/// is lowered; `last` says the header has them already.
#[test]
fn a_field_is_added_to_its_header() {
    let any = |n| Bytes::Times(Box::new(Bytes::Any), n);
    let lowered = |action| form(1, byte(0xD9), action).lowered(&[]).unwrap();
    let field = lowered(Action::Bytes(Count::field(2), false));
    assert_eq!((field.header, field.then), (Bytes::Concat(vec![byte(0xD9), any(2)]), Then::Bytes(Count::field(2))));
    let last = lowered(Action::Bytes(Count::field(1), true));
    assert_eq!((last.header, last.then), (byte(0xD9), Then::Bytes(Count::field(1))));
    let tag = lowered(Action::Items(Count::tag(0x0F), false));
    assert_eq!((tag.header, tag.then), (byte(0xD9), Then::Items(Count::tag(0x0F))));
    let alone = form(1, Bytes::Concat(Vec::new()), Action::Extent(Count::little(4).plus(-4), false)).lowered(&[]).unwrap();
    assert_eq!((alone.header, alone.then), (Bytes::Concat(vec![any(4)]), Then::extent(Count::little(4).plus(-4))));

    let e = form(1, byte(1), Action::Extent(Count::field(1).times(2), false)).lowered(&[]).unwrap_err();
    assert_eq!((e.at.at, e.message.as_str()), (2, "a length in bytes is not multiplied"));
}

/// A lexer of two tokens and a container, built and reading bytes.
#[test]
fn a_described_lexer_is_built() {
    let mut described = lexer(vec![
        token("Nil", 1, vec![form(2, Bytes::Named("nil".to_string()), Action::Plain)]),
        token("Str", 3, vec![form(4, byte(0xD9), Action::Bytes(Count::field(1), false))]),
        token("Arr", 5, vec![form(6, byte(0xDC), Action::Items(Count::field(1), false))]),
    ]);
    described.lets.push(Let { name: "nil".to_string(), pos: At { at: 7, source: 0 }, bytes: byte(0xC0) });
    described.end = Some(End { name: "End".to_string(), pos: At { at: 8, source: 0 }, close: None });
    let lowered = described.lower().unwrap();
    assert_eq!(lowered.tokens[0].forms[0].header, byte(0xC0));
    assert_eq!(lowered.forms().iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [0, 1, 2]);
    let built = lowered.checked().unwrap();
    let kinds: Vec<usize> = built.lex(&[0xDC, 2, 0xC0, 0xD9, 1, b'a']).unwrap().iter().map(|token| token.kind).collect();
    assert_eq!(kinds, [2, 0, 1, 3]);
}

/// What a lexer is refused for, at the form or the name it is about.
#[test]
fn a_refusal_stands_where_it_was_said() {
    let said = |lexer: &Lexer| {
        let e = lexer.lower().and_then(|lowered| lowered.checked().map(|_| ())).unwrap_err();
        (e.at.at, e.message)
    };
    let items = lexer(vec![token("Arr", 1, vec![form(2, byte(0xDC), Action::Items(Count::field(1), false))])]);
    assert_eq!(said(&items), (2, "a container closes with an end token: name it with `end End;`".to_string()));

    let mut ends = lexer(vec![token("Nil", 1, vec![form(2, byte(0xC0), Action::Plain)])]);
    ends.end = Some(End { name: "End".to_string(), pos: At { at: 8, source: 0 }, close: None });
    assert_eq!(said(&ends), (8, "no token has `items(…)` or `extent(…)`, so nothing ends".to_string()));

    let open = lexer(vec![token("Arr", 1, vec![form(2, byte(0x9F), Action::Open)])]);
    assert_eq!(said(&open).0, 2);

    let prefix = lexer(vec![
        token("A", 1, vec![form(2, byte(1), Action::Plain)]),
        token("B", 3, vec![form(4, Bytes::Text(vec![1, 2]), Action::Plain)]),
    ]);
    let (at, message) = said(&prefix);
    assert_eq!(at, 4);
    assert!(message.starts_with("the lexer fails construction: a `A` can be the start of a `B`"), "{message}");

    let twice = lexer(vec![token("A", 1, vec![form(2, byte(1), Action::Plain), form(4, byte(1), Action::Plain)])]);
    assert_eq!(said(&twice), (4, "the lexer fails construction: two forms of `A` match the same bytes".to_string()));

    let unknown = lexer(vec![token("A", 1, vec![form(2, Bytes::Named("part".to_string()), Action::Plain)])]);
    assert_eq!(said(&unknown).0, 2);

    assert_eq!(said(&lexer(Vec::new())), (100, "the lexer has no tokens".to_string()));
}
