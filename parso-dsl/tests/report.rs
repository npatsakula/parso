//! What a description costs, said from the description alone.

use parso_dsl::report;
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
    let parso_dsl::report::TokensReport::Text(lexer) = &report.tokens else { panic!("a lexer over text") };
    assert_eq!(lexer.modes.len(), 1);
    assert_eq!(lexer.modes[0].emitted, Ok(()));
    let names: Vec<&str> = lexer.modes[0].tokens.iter().map(|token| token.name.as_str()).collect();
    assert_eq!(names, ["Plus", "Minus", "Star", "LParen", "RParen", "Num", "Id", "Str"]);
    // A string's body and a name are states that go round, passed over by words.
    assert_eq!(lexer.modes[0].tokens[7].run, Some(true));
    assert_eq!(lexer.modes[0].tokens[0].run, Some(false));
    let tables = report.grammar.tables.as_ref().unwrap();
    assert!(tables.merged <= tables.canonical && tables.cells == tables.walked * (tables.columns + report.grammar.nonterminals));
    assert_eq!(report.grammar.nonterminals, 3);
    assert_eq!(report.grammar.undecided, ["expr", "expr$lvl1", "expr$lvl2"]);
    assert_eq!(report.grammar.certificate.as_deref(), Ok("unambiguous, being LR(1); parsed in one pass"));
    let said = report.to_string();
    assert!(said.starts_with("lexer Token\n  mode main: 8 tokens; one automaton of "), "{said}");
    assert!(said.contains("    emitted: the automaton as code, a state a block\n"), "{said}");
    assert!(said.contains("\n  one token does not decide from the top, at expr, expr$lvl1, expr$lvl2: parsed by the tables\n"), "{said}");
}

/// Tokens of any form have a scanner, their automaton as code; a lexer
/// whose whitespace is no set of ASCII bytes has none, in any mode, and
/// says so.
#[test]
fn a_lexer_says_whether_its_scanner_is_emitted() {
    // Pairs of letters over and over, and two tokens that begin alike.
    let odd = text::lexer("L { ws = ' '; Odd = ('a' 'b' | 'c' 'd')+ 'x'; Reg = 'r' ['0'..='9']+; Ret = \"ret\"; }").unwrap();
    let report = report::lexer(&odd).unwrap();
    assert_eq!(report.modes[0].emitted, Ok(()));
    assert!(report.to_string().contains("emitted: the automaton as code, a state a block"), "{report}");

    let moded = text::lexer(
        "L { ws = ' '; Open = '<' => push tag; Word = ['a'..='z']+;
             mode tag { ws = '\u{a0}'; Name = ['a'..='z']+; Close = '>' => pop; } }",
    )
    .unwrap();
    let report = report::lexer(&moded).unwrap();
    assert_eq!(report.modes[1].emitted, Err("its whitespace is no set of ASCII bytes".to_string()));
    assert_eq!(report.modes[0].emitted, Err("a mode's scanner is not emitted: its whitespace is no set of ASCII bytes".to_string()));
    assert!(report.to_string().contains("emitted: no scanner, the IR's tables walked: its whitespace is no set of ASCII bytes"), "{report}");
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
