//! What a description costs, said from the description alone.

use parso_core::shape::Decline;
use parso_dsl::report::{self, Scan};
use parso_dsl::text;

/// A parser's report: its tokens by how they are scanned, the tables'
/// sizes, and that a grammar of tiers is not decided from the top.
#[test]
fn a_parser_is_explained() {
    let parser = text::parser(
        r#"calc {
            ws  = [' ' '\n'];
            Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
            Id  = ['a'..='z']+;
            Str = '"' [^'"']* '"';
            start expr;
            rule expr {
                left  { expr "+" expr = "add", expr "-" expr = "sub" }
                left  { expr "*" expr = "mul" }
                Num = "num", Id = "id", Str = "str", "(" expr ")" = "paren",
            }
        }"#,
    )
    .unwrap();
    let report = report::parser(&parser).unwrap();
    let lexer = report.lexer.as_ref().unwrap();
    assert_eq!(lexer.modes.len(), 1);
    assert_eq!(lexer.modes[0].shapes, Ok(()));
    let scans: Vec<(&str, Scan)> = lexer.modes[0].tokens.iter().map(|token| (token.name.as_str(), token.emitted)).collect();
    assert_eq!(
        scans,
        [
            ("Plus", Scan::Literal),
            ("Minus", Scan::Literal),
            ("Star", Scan::Literal),
            ("LParen", Scan::Literal),
            ("RParen", Scan::Literal),
            ("Num", Scan::Staged),
            ("Id", Scan::Staged),
            ("Str", Scan::Delimited)
        ]
    );
    // A string's body and a name are states that go round, passed over by words.
    assert_eq!(lexer.modes[0].tokens[7].run, Some(true));
    assert_eq!(lexer.modes[0].tokens[0].run, Some(false));
    let tables = report.grammar.tables.as_ref().unwrap();
    assert!(tables.merged <= tables.canonical && tables.cells == tables.walked * (tables.columns + report.grammar.nonterminals));
    assert_eq!(report.grammar.nonterminals, 3);
    assert_eq!(report.grammar.undecided, ["expr", "expr$lvl1", "expr$lvl2"]);
    assert_eq!(report.grammar.certificate.as_deref(), Ok("unambiguous, being LR(1); parsed in one pass"));
    let said = report.to_string();
    assert!(said.starts_with("lexer Token\n  mode main: 8 tokens; at run time one automaton of "), "{said}");
    assert!(said.contains("    emitted: a shape a token, by its first byte\n"), "{said}");
    assert!(said.contains("\n  one token does not decide from the top, at expr, expr$lvl1, expr$lvl2: parsed by the tables\n"), "{said}");
}

/// Why a lexer is not scanned by shapes is said by its tokens' names.
#[test]
fn a_lexer_with_no_shapes_says_which_token() {
    // Pairs of letters over and over: no run, no stages, nothing delimited.
    let odd = text::lexer("L { ws = ' '; Odd = ('a' 'b' | 'c' 'd')+ 'x'; Dot = '.'; }").unwrap();
    let report = report::lexer(&odd).unwrap();
    assert_eq!(report.modes[0].shapes, Err(Decline::Shape(0)));
    assert!(report.modes[0].tokens.iter().all(|token| token.emitted == Scan::Automaton));
    assert!(report.to_string().contains("emitted: the automaton, since `Odd` is no literal, run, delimited or staged shape"), "{report}");

    // A number and a word that begin with one letter, told apart only after it.
    let shared = text::lexer("L { ws = ' '; Reg = 'r' ['0'..='9']+; Ret = \"ret\"; }").unwrap();
    let report = report::lexer(&shared).unwrap();
    assert!(matches!(&report.modes[0].shapes, Err(Decline::Shared { kinds, .. }) if kinds == &[0, 1]), "{:?}", report.modes[0].shapes);

    // A lexer with modes has shapes in all of them or in none.
    let moded = text::lexer(
        "L { ws = ' '; Open = '<' => push tag; Word = ['a'..='z']+;
             mode tag { Odd = ('a' 'b' | 'c' 'd')+ 'x'; Close = '>' => pop; } }",
    )
    .unwrap();
    let report = report::lexer(&moded).unwrap();
    assert_eq!((report.modes[0].shapes.clone(), report.modes[1].shapes.clone()), (Ok(()), Err(Decline::Shape(0))));
    assert!(report.modes.iter().flat_map(|mode| &mode.tokens).all(|token| token.emitted == Scan::Automaton));
}

/// A grammar that is not LR(1) says where the construction stops: what
/// is read to there, the token that does not decide, and the two moves.
#[test]
fn a_grammar_that_is_not_lr1_says_where() {
    let dangling = text::parser(
        r#"p {
            ws = ' ';
            Id = ['a'..='z']+ - "if" - "then" - "else";
            start s;
            rule s { "if" Id "then" s = "if", "if" Id "then" s "else" s = "ifelse", Id = "id" }
        }"#,
    )
    .unwrap();
    let report = report::parser(&dangling).unwrap();
    assert_eq!(
        report.grammar.tables,
        Err("after `'if' Id 'then' 'if' Id 'then' s`, 'else' does not decide: `s → 'if' Id 'then' s` ends or it is read".to_string())
    );
    let refused = report.grammar.certificate.unwrap_err();
    // Its shortest sentence of two trees is nine tokens, one past the search.
    assert!(refused.starts_with("cannot prove the grammar unambiguous: it is not LR(1), and the positions `s → 'if' Id 'then' s • 'else' s`"), "{refused}");

    // What cannot be built at all is refused, as it is everywhere.
    let unreachable = text::grammar("g { start a; rule a { X = \"x\" } rule b { Y = \"y\" } }").unwrap();
    assert!(report::grammar(&unreachable, &[]).is_err());
}

/// A lexer over bytes by its forms.
#[test]
fn a_byte_lexer_is_counted() {
    let lexer = text::bytes("bytes T { Nil = 0xC0; Str = 0xD9 bytes(u8) | 0xDA bytes(u16); List = 0xDC items(u16); end End; }").unwrap();
    let report = report::bytes(&lexer).unwrap();
    assert_eq!((report.tokens, report.forms, report.plain, report.counted, report.containers), (4, 4, 1, 2, 1));
    assert_eq!(report.to_string(), "byte lexer T\n  4 tokens in 4 forms: 1 a header alone, 2 with counted bytes, 1 containers\n");
}
