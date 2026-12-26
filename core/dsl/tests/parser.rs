//! A parser read from text: the lexer and the grammar it is split into.

use parso_dsl::grammar::Item;
use parso_dsl::lexer::ExprKind;
use parso_dsl::parser::{split, Tokens};
use parso_dsl::{text, At};

/// Where `needle` first stands in `src`.
fn at(src: &str, needle: &str) -> u32 {
    src.find(needle).unwrap() as u32
}

/// Text a rule says is a token made for it, a terminal and the words
/// for an error; a token declared as text is that text's, by its text
/// and by its name, where it was declared.
#[test]
fn text_is_a_token_a_terminal_and_a_label() {
    let src = r#"calc {
        ws = [' '];
        Num = ['0'..='9']+;
        Minus = "-";
        start e;
        label Minus = "a minus";
        label Num = "a number";
        rule e {
            e "+" e = "add",
            Minus e = "neg",
            "true" "+" "-" "1" = "word",
            Num = "num",
        }
    }"#;
    let halves = split(&text::parser(src).unwrap()).unwrap();
    let Tokens::Text(lexer) = &halves.tokens else { panic!("a text lexer") };
    assert_eq!((lexer.name.as_str(), lexer.keywords), ("Token", false));
    // `"1"`, written in a rule, is taken out of the token that matches it.
    assert!(matches!(&lexer.tokens[3].expr.kind, ExprKind::Diff(terms) if terms[1].kind == ExprKind::Str("1".to_string())));
    // Made tokens first, in the order the rules say them, each once.
    let names: Vec<(&str, u32)> = lexer.tokens.iter().map(|t| (t.name.as_str(), t.pos.at)).collect();
    let (plus, truth, one) = (at(src, r#""+" e"#), at(src, r#""true""#), at(src, r#""1""#));
    let (num, minus) = (at(src, "Num = ['0'"), at(src, "Minus = \"-\""));
    assert_eq!(names, [("Plus", plus), ("True", truth), ("N1", one), ("Num", num), ("Minus", minus)]);
    assert_eq!(lexer.tokens[1].expr.kind, ExprKind::Str("true".to_string()));

    let grammar = &halves.grammar;
    let path = grammar.tokens.as_ref().map(|path| path.name.as_str());
    assert_eq!((grammar.name.as_str(), path, grammar.ast.is_some(), grammar.reader.is_some()), ("grammar", Some("token"), true, true));
    let terminals: Vec<(char, &str, u32)> = grammar.terminals.iter().map(|t| (t.exact, t.token.name.as_str(), t.token.pos.at)).collect();
    assert_eq!(terminals, [('+', "Plus", plus), ('-', "Minus", minus), ('\u{e002}', "True", truth), ('1', "N1", one)]);
    // A token that is text is called by its `label`'s words, or by its text.
    let words = |shown: &[(char, &str)]| shown.iter().map(|(c, w)| (*c, w.to_string())).collect::<Vec<_>>();
    assert_eq!(grammar.labels, words(&[('+', "'+'"), ('-', "a minus"), ('\u{e002}', "'true'"), ('1', "'1'")]));
    assert_eq!(grammar.token_labels, [("Num".to_string(), "a number".to_string())]);
    assert_eq!(halves.spelling, words(&[('+', "'+'"), ('-', "'-'"), ('\u{e002}', "'true'"), ('1', "'1'")]));
    let (c, r) = (|c: char| Item::Char(c, At { at: 0, source: 0 }), |name: &str| Item::Ref(name.to_string(), At { at: 0, source: 0 }));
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
    let src = r#"calc { ws = [' ']; True = ['0'..='9']+; start s; rule s { "true" True = "s", } }"#;
    let taken = text::parser(src).unwrap();
    let Tokens::Text(lexer) = split(&taken).unwrap().tokens else { panic!("a text lexer") };
    assert_eq!(lexer.tokens[0].name, "True1");

    let moded = r#"calc { ws = [' ']; Quote = '"' => push string; mode string { End = '"' => pop; } start s; rule s { Quote End = "s", } }"#;
    assert!(split(&text::parser(moded).unwrap()).unwrap().grammar.reader.is_none());

    let e = taken.grammar.lower().unwrap_err();
    assert_eq!(e.at.at, at(src, r#""true""#));
    assert!(e.message.starts_with("text in a rule is a parser's"), "{e}");
}

/// Text a rule writes is taken out of a declared token that matches it;
/// a declared token said only by its name is not, and where it overlaps
/// another declared token the parser is refused as a lexer is, unless
/// `keywords;` is written — before, every token of one piece of text was
/// taken out of the others.
#[test]
fn only_the_text_rules_write_is_taken_out_of_other_tokens() {
    let parser = |head: &str, rule: &str| format!("p {{ {head} ws = [' ']; Id = ['a'..='z']+; Kw = \"if\"; start s; rule s {{ {rule} Id = \"s\", }} }}");
    let built = |src: &str| parso_dsl::handle::Handle::build(&text::parser(src).unwrap()).map(drop).map_err(|e| e.message);
    assert_eq!(built(&parser("", "\"if\"")), Ok(()));
    let refused = built(&parser("", "Kw")).unwrap_err();
    assert!(refused.contains("tokens `Id` and `Kw` both match `if`"), "{refused}");
    assert_eq!(built(&parser("keywords;", "Kw")), Ok(()));
}

#[test]
fn pua_literal_does_not_collide_with_synthetic_terminal_and_moded_reader_refused() {
    // Both orders: "\u{E000}" before "==" and "==" before "\u{E000}".
    for pair in [r#""\u{E000}" "==" "#, r#""==" "\u{E000}" "#] {
        let src = format!(r#"p {{ ws = [' ']; start s; rule s {{ {pair} = "s", }} }}"#);
        let parsed = text::parser(&src).unwrap();
        let s = split(&parsed).unwrap();
        assert_eq!(s.grammar.terminals.len(), 2);
        assert_ne!(s.grammar.terminals[0].exact, s.grammar.terminals[1].exact, "{pair}");
    }

    let moded = r#"p { ws = [' ']; reader; Quote = '"' => push s; mode s { End = '"' => pop; } start r; rule r { Quote End = "r", } }"#;
    let err = split(&text::parser(moded).unwrap()).unwrap_err();
    assert_eq!(err.message, "`reader;` is not supported on a parser with modes");
}
