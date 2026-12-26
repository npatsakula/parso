//! A description read from text while a program runs.

use parso_core::nu::Certificate;
use parso_dsl::lexer::Built;
use parso_dsl::bytes::{Action, Bytes};
use parso_dsl::grammar::{Assoc, By, Item};
use parso_dsl::lexer::ExprKind;
use parso_dsl::parser::{split, Tokens};
use parso_dsl::{print, text};

const CALC: &str = r##"
// A calculator, as a file would have it.
pub calc {
    ws  = [' ' '\n' '\t'];
    let digit = ['0'..='9'];
    Num = digit+ ('.' digit+)?;      /* a number /* with a point */ or none */
    Id  = ['a'..='z' '_'] ['a'..='z' '_' '0'..='9']* - "let";
    Str = '"' [^'"' '\\' '\u{7f}']* '\x22';
    start expr;
    label Num = "a number";
    nesting 0x4_0;
    rule expr {
        right     { r#"let"# Id '=' expr = "let" }
        left      { expr "+" expr = "add", expr "-" expr = "sub" }
        left      { expr "*" expr = "mul" }
        right pow { expr "^" expr = "pow" }
        Num                        = "num",
        Id "(" sep(expr, ",") ")"  = "call",
        "(" expr ")"               = "paren",
    }
}
"##;

/// A parser's text is the description the macro would have of it, each
/// part at its byte; it prints to text that reads as the same, and the
/// engine takes its halves.
#[test]
fn a_parser_is_read_from_text() {
    let parser = text::parser(CALC).unwrap();
    let Tokens::Text(lexer) = &parser.tokens else { panic!("a lexer over text") };
    assert_eq!(lexer.lets.len(), 1);
    assert_eq!(lexer.tokens.iter().map(|token| token.name.as_str()).collect::<Vec<_>>(), ["Num", "Id", "Str"]);
    // Escapes are Rust's, in a class and out of one.
    let ExprKind::Concat(parts) = &lexer.tokens[2].expr.kind else { panic!("a sequence") };
    assert_eq!(parts[0].kind, ExprKind::Sym('"'));
    assert_eq!(parts[2].kind, ExprKind::Sym('"'));
    let ExprKind::Star(class) = &parts[1].kind else { panic!("a star") };
    assert_eq!(class.kind, ExprKind::Class(vec![('"', '"'), ('\\', '\\'), ('\u{7f}', '\u{7f}')], true));
    // A position is a byte of the text.
    let at = |pos: parso_dsl::At| &CALC[pos.at as usize..];
    assert!(at(lexer.tokens[1].pos).starts_with("Id  = "));
    assert!(at(parser.grammar.pos).starts_with("calc {"));

    let rule = &parser.grammar.rules[0];
    assert_eq!(parser.grammar.nesting, parso_dsl::grammar::Nesting::Limit(64));
    assert_eq!(rule.tiers.iter().map(|tier| tier.assoc).collect::<Vec<_>>(), [Assoc::Right, Assoc::Left, Assoc::Left, Assoc::Right]);
    assert_eq!(rule.tiers[3].name.as_ref().map(|name| name.name.as_str()), Some("pow"));
    assert!(matches!(&rule.tiers[0].alts[0].items[0], Item::Text(text, pos) if text == "let" && at(*pos).starts_with("r#\"let\"#")));
    assert!(matches!(&rule.tiers[0].alts[0].items[2], Item::Text(text, _) if text == "="));

    let printed = print::parser(&parser);
    assert_eq!(text::parser(&printed).unwrap(), parser);
    assert_eq!(print::parser(&text::parser(&printed).unwrap()), printed);

    let halves = split(&parser).unwrap();
    let Tokens::Text(tokens) = &halves.tokens else { panic!("a lexer over text") };
    let Built::Plain(plain) = tokens.lower().unwrap().build().unwrap() else { panic!("a lexer of no modes") };
    assert_eq!(plain.checked.lex("let x = f(1, 2.5) ^ 2".chars()).map(|tokens| tokens.len()), Ok(11));
    assert_eq!(halves.grammar.lower().unwrap().prove(&halves.grammar, &[], By::Forest).unwrap().certificate, Certificate::Lr1);
}

/// A lexer over bytes and a grammar beside it, each from its own text.
#[test]
fn a_byte_lexer_and_a_grammar_are_read_from_text() {
    let lexer = text::bytes(
        r#"pub(crate) bytes Tok {
            let len = [0x00..=0x7F];
            Nil = 0xC0;
            Str = b's' len bytes(last) | b"S\x00" bytes(u16 + 1);
            List = 0x90 items(..) | [0x91..=0x9F] items(tag & 0x0F);
            end End = 0xFF;
        }"#,
    )
    .unwrap();
    assert_eq!(lexer.tokens[1].forms[1].header, Bytes::Text(vec![b'S', 0]));
    assert!(matches!(lexer.tokens[1].forms[0].action, Action::Bytes(_, true)));
    assert!(matches!(lexer.tokens[2].forms[0].action, Action::Open));
    assert_eq!(lexer.end.as_ref().and_then(|end| end.close.as_ref()).map(|(_, bytes)| bytes.clone()), Some(Bytes::Text(vec![0xFF])));
    assert_eq!(text::bytes(&print::bytes(&lexer)).unwrap(), lexer);
    assert!(lexer.lower().unwrap().checked().is_ok());

    let grammar = text::grammar(
        "g { tokens crate::lex::Tok; start list; terminal '(' = Open; terminal ')' = Close; ignore Note, Blank;
             rule list { '(' item* ')' = \"list\" } rule item { Word = \"word\", list = \"nested\" } }",
    )
    .unwrap();
    assert_eq!(grammar.tokens.as_ref().map(|path| path.name.as_str()), Some("crate::lex::Tok"));
    assert_eq!(grammar.ignores.len(), 2);
    assert_eq!(text::grammar(&print::grammar(&grammar)).unwrap(), grammar);
}

/// What is refused is refused in the macros' words, at a byte of the
/// text; and text that is no tokens is refused before anything is read.
#[test]
fn what_is_refused_is_said_at_its_byte() {
    let refused = |src: &str, read: &dyn Fn(&str) -> Option<parso_dsl::Error>| {
        let e = read(src).expect("refused");
        (e.message, src[e.at.at as usize..].chars().take(6).collect::<String>())
    };
    let lexer = |src: &str| text::lexer(src).err();
    let grammar = |src: &str| text::grammar(src).err();
    let parser = |src: &str| text::parser(src).err();
    let said = |message: &str, at: &str| (message.to_string(), at.to_string());

    assert_eq!(refused("L { ws = ' '; A = digit+; }", &lexer), said("nothing is named `digit`: say `let digit = …;` on a line before this one", "digit+"));
    assert_eq!(refused("L { A = 'a'; }", &lexer), said("the lexer must define `ws = …` (whitespace)", "L { A "));
    assert_eq!(refused("L { ws = ' '; A = ['z'..='a']; }", &lexer), said("range end precedes its start", "'a']; "));
    assert_eq!(refused("L { ws = ' '; A = 'a' }", &lexer), said("expected `;`", "}"));
    assert_eq!(refused("L { ws = ' '; A = ('a' ; 'b'); }", &lexer), said("unexpected token, expected `)`", "; 'b')"));
    assert_eq!(refused("L { ws = ' '; A = 'a' => jump m; }", &lexer), said("expected `push <mode>`, `goto <mode>` or `pop`", "jump m"));
    assert_eq!(refused("L { ws = ' '; } more", &lexer), said("unexpected token", "more"));
    assert_eq!(refused("L", &lexer), said("unexpected end of input, expected curly braces", ""));
    assert_eq!(refused("#[plan(x = y)] L { ws = ' '; }", &lexer).1, "#[plan");
    assert_eq!(refused("L { ws = ' '; A = 'ab'; }", &lexer).0, "a quote opens nothing");
    assert_eq!(refused("L { ws = ' '; A = \"a; }", &lexer).0, "a string is not closed");
    assert_eq!(refused("L { ws = ' '; A = 'a'; ", &lexer).0, "a bracket is not closed");
    // A word in any case is a token's; a rule says it as it is.
    assert_eq!(
        refused("p { ws = ' '; S = \"select\"i; start q; rule q { \"from\"i S = \"q\" } }", &parser),
        said(parso_dsl::lexer::FOLDED_IN_RULE, "\"from\"")
    );
    assert_eq!(text::lexer("L { ws = ' '; A = \"ab\"i 'c'i 'd'; }").unwrap().tokens[0].expr.kind, ExprKind::Concat(vec![
        parso_dsl::lexer::Expr { pos: parso_dsl::At { at: 18, source: 0 }, kind: ExprKind::Fold("ab".to_string()) },
        parso_dsl::lexer::Expr { pos: parso_dsl::At { at: 24, source: 0 }, kind: ExprKind::Fold("c".to_string()) },
        parso_dsl::lexer::Expr { pos: parso_dsl::At { at: 29, source: 0 }, kind: ExprKind::Sym('d') },
    ]));

    assert_eq!(refused("g { start e; rule e { } }", &grammar), said("a rule needs at least one alternative", "e { } "));
    assert_eq!(refused("g { start e; rule e { (A , B) = \"x\" } }", &grammar), said("expected a symbol, `|` or `)`", ", B) ="));
    assert_eq!(refused("g { start e; rule e { sep(A) = \"x\" } }", &grammar), said("unexpected end of input, expected `,` and then the separator", ") = \"x"));
    assert_eq!(refused("g { start e; rule e { \"a\" = \"x\" } }", &grammar), said("expected identifier", "\"a\" = "));
    assert_eq!(refused("g { start e; nesting 5000000000; }", &grammar), said("number too large to fit in target type", "500000"));
    assert_eq!(refused("g { start let; }", &grammar), said("expected identifier, found keyword `let`", "let; }"));

    assert_eq!(refused("p { ws = ' '; start e; tokens T; rule e { \"a\" = \"x\" } }", &parser).1, "tokens");
    assert_eq!(refused("p { ws = ' '; start e; rule e { \"a\" = \"x\" } A = 'b' }", &parser), said("this statement has no `;` to end it", "A = 'b"));
    assert_eq!(refused("1 p { ws = ' '; }", &parser), said("expected `name { … }` or `pub name { … }`", ""));
}

/// `output` names the methods a session stops after: read where it stands,
/// printed as it was read, nothing where it was not written; refused where
/// it stands without `semantics;`, is declared twice, names one method
/// twice, or stands in an extension, whose stops are the parser's own.
#[test]
fn output_names_are_read_printed_and_refused() {
    let src = r#"g { start e; semantics; output head, tail; rule e { @head A @tail = "x", A = "y", } }"#;
    let grammar = text::grammar(src).unwrap();
    let (at, names) = grammar.output.as_ref().expect("`output` is read");
    assert_eq!(names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["head", "tail"]);
    assert!(src[at.at as usize..].starts_with("output"));
    assert!(src[names[1].pos.at as usize..].starts_with("tail"));
    let printed = print::grammar(&grammar);
    assert!(printed.contains("output head, tail;"), "{printed}");
    assert_eq!(text::grammar(&printed).unwrap(), grammar);
    assert_eq!(print::grammar(&text::grammar(&printed).unwrap()), printed);
    assert!(text::grammar(r#"g { start e; semantics; rule e { A = "y", } }"#).unwrap().output.is_none());

    let refused = |src: &str| {
        let e = text::grammar(src).and_then(|g| g.lower()).unwrap_err();
        (e.message, src[e.at.at as usize..].chars().take(6).collect::<String>())
    };
    let said = |message: &str, at: &str| (message.to_string(), at.to_string());
    assert_eq!(refused(r#"g { start e; output head; rule e { A = "y", } }"#).0, "`output` names the methods a session stops after: say `semantics;`");
    assert_eq!(
        refused(r#"g { start e; semantics; output head; output tail; rule e { @head A @tail = "x", } }"#),
        said("`output` is declared twice", "output")
    );
    assert_eq!(
        refused(r#"g { start e; semantics; output head, head; rule e { @head A = "x", } }"#),
        said("`output` names `head` twice", "head; ")
    );
    assert_eq!(refused(r#"g { start e; semantics; output; rule e { A = "y", } }"#), said("expected identifier", "; rule"));
    let parser = text::parser(r#"e { ws = [' ']; Id = ['a'..='z']+; start e; semantics; output id; rule e { Id = "id", } }"#).unwrap();
    let extended = text::extension(r#"more { output id; rule e { Id Id = "two", } }"#).unwrap_err();
    assert_eq!(extended.message, "`output;` is the parser's: an extension adds rules to a parser whose stops are its own");
    let _ = parser;
}

/// `silent` names structural rules omitted from `Semantics`: read where it
/// stands, round-tripped through `print`, and refused without `semantics;`,
/// for unknown/duplicate rules, for `start`, or inside an extension.
#[test]
fn silent_rules_are_read_printed_and_refused() {
    let src = r#"g { start e; semantics; silent a, b; rule e { a b = "e", } rule a { A = "a", } rule b { B = "b", } }"#;
    let grammar = text::grammar(src).unwrap();
    assert_eq!(grammar.silents.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    let printed = print::grammar(&grammar);
    assert!(printed.contains("silent a, b;"), "{printed}");
    assert_eq!(text::grammar(&printed).unwrap(), grammar);
    assert_eq!(print::grammar(&text::grammar(&printed).unwrap()), printed);
    assert!(text::grammar(r#"g { start e; semantics; rule e { A = "y", } }"#).unwrap().silents.is_empty());

    let refused = |src: &str| {
        let e = text::grammar(src).and_then(|g| g.lower()).unwrap_err();
        e.message
    };
    assert_eq!(
        refused(r#"g { start e; silent a; rule e { a = "e", } rule a { A = "a", } }"#),
        "`silent` omits rules from `Semantics`: say `semantics;`"
    );
    assert_eq!(
        refused(r#"g { start e; semantics; silent nope; rule e { A = "e", } }"#),
        "`silent nope`: no such rule"
    );
    assert_eq!(
        refused(r#"g { start e; semantics; silent a, a; rule e { a = "e", } rule a { A = "a", } }"#),
        "`silent a` is declared twice"
    );
    assert_eq!(
        refused(r#"g { start e; semantics; silent e; rule e { A = "e", } }"#),
        "`silent e`: the start rule cannot be silent"
    );
    let extended = text::extension(r#"more { silent a; rule e { Id Id = "two", } }"#).unwrap_err();
    assert_eq!(extended.message, "`silent` is the parser's: an extension adds rules to a parser whose semantics are its own");
}

#[test]
fn exclusive_char_range_is_refused() {
    let err = text::lexer(r#"L { ws = [' ']; A = ['a'..'z']+; }"#).unwrap_err();
    assert_eq!(err.message, "character ranges are inclusive: write `'a'..='z'`");
}

#[test]
fn inline_modifiers_labels_and_ignore_roundtrip_and_refuse() {
    let src = r#"p {
        ws = [' '];
        ignore Comment "a comment" = '#' [^'\n']*;
        Id "an identifier" = ['a'..='z']+;
        Open = '{' => push inner;
        mode inner {
            ws = [' '];
            ignore Note = "//" [^'\n']*;
            Val "a value" = ['0'..='9']+;
            Close = '}' => pop;
        }
        start doc;
        semantics;
        no_ast;
        nesting unlimited;
        silent choose skip rule doc "a document" {
            item* = "items",
        }
        rule item {
            Id = "id",
            Open Val Close = "box",
        }
    }"#;
    let parsed = text::parser(src).unwrap();
    assert_eq!(parsed.grammar.nesting, parso_dsl::grammar::Nesting::Unlimited);
    assert!(parsed.grammar.no_ast.is_some());
    assert!(parsed.grammar.ignores.iter().any(|n| n.name == "Comment"));
    assert!(parsed.grammar.ignores.iter().any(|n| n.name == "Note"));
    assert!(parsed.grammar.token_labels.contains(&("Id".to_string(), "an identifier".to_string())));
    assert!(parsed.grammar.token_labels.contains(&("Val".to_string(), "a value".to_string())));
    assert!(parsed.grammar.token_labels.contains(&("doc".to_string(), "a document".to_string())));
    assert!(parsed.grammar.silents.iter().any(|n| n.name == "doc"));
    assert!(parsed.grammar.chooses.iter().any(|n| n.name == "doc"));
    assert!(parsed.grammar.skips.iter().any(|n| n.name == "doc"));

    let printed = print::parser(&parsed);
    assert_eq!(text::parser(&printed).unwrap(), parsed, "round-trip:\n{printed}");
    assert_eq!(print::parser(&text::parser(&printed).unwrap()), printed);

    // Byte parser: inline ignore & label round-trip, default nesting stays Nesting::Default.
    let bsrc = r#"bytes bp {
        ignore Pad "padding" = 0x00;
        Val "a byte value" = 0x01;
        start s;
        rule s { Val+ = "vals", }
    }"#;
    let bparsed = text::parser(bsrc).unwrap();
    assert_eq!(split(&bparsed).unwrap().grammar.nesting, parso_dsl::grammar::Nesting::Default);
    let bprinted = print::parser(&bparsed);
    assert_eq!(text::parser(&bprinted).unwrap(), bparsed, "byte round-trip:\n{bprinted}");

    // Refusals.
    assert!(text::lexer(r#"L { ws = [' ']; ignore C = '#'; A = 'a'; }"#).is_err());
    assert!(text::lexer(r#"L { ws = [' ']; A "an a" = 'a'; }"#).is_err());
    assert!(text::parser(r#"p { ws = [' ']; ignore ws = [' ']; A = 'a'; start s; rule s { A = "a", } }"#).is_err());
    assert!(text::parser(r#"p { ws = [' ']; A = 'a'; start s; silent silent rule s { A = "a", } }"#).is_err());
    assert!(text::parser(r#"p { ws = [' ']; A "x" = 'a'; start s; label A = "y"; rule s { A = "a", } }"#).is_err());
    assert!(text::parser(r#"p { ws = [' ']; A = 'a'; start s; ast; no_ast; rule s { A = "a", } }"#).is_err());
    assert!(text::grammar(r#"g { start s; no_ast; rule s { A = "a", } }"#).is_err());
    assert!(text::extension(r#"m { no_ast; rule s { A = "a", } }"#).is_err());
    assert!(text::parser(r#"p { ws = [' ']; A = 'a'; start s; semantics; rule s { sep(A, @bad ",") = "x", } }"#)
        .and_then(|p| split(&p))
        .and_then(|s| s.grammar.lower())
        .is_err());
}
