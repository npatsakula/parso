//! A parser built while a program runs, from its text: what it lexes
//! and the tree it parses to.

use parso_dsl::handle::{Child, Event, Handle, Side, Tree};
use parso_dsl::text;

const CALC: &str = r#"calc {
    ws      = [' ' '\n'];
    Num     = ['0'..='9']+;
    Id      = ['a'..='z']+;
    Comment = '#' [^'\n']*;
    start expr;
    ignore Comment;
    rule expr {
        left { expr "+" expr = "add" }
        left { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren",
    }
}"#;

/// Tokens by their names and their bytes, the ones a rule's text made
/// before the declared ones, and an ignored token not among them.
#[test]
fn a_parser_of_text_lexes() {
    let handle = Handle::build(&text::parser(CALC).unwrap()).unwrap();
    assert_eq!(handle.kinds(), ["Plus", "Star", "LParen", "RParen", "Num", "Id", "Comment"]);
    let input = "a + 12 * (b) # the rest";
    let scan = handle.lex(input).unwrap();
    let names: Vec<&str> = scan.kinds.iter().map(|kind| handle.kinds()[*kind as usize].as_str()).collect();
    assert_eq!(names, ["Id", "Plus", "Num", "Star", "LParen", "Id", "RParen"]);
    let texts: Vec<&str> = scan.spans.iter().map(|(start, end)| &input[*start as usize..*end as usize]).collect();
    assert_eq!(texts, ["a", "+", "12", "*", "(", "b", ")"]);
    assert_eq!(handle.lex_bytes(input.as_bytes()).unwrap(), scan);

    let refused = handle.lex("a + ?").unwrap_err();
    assert_eq!(refused.offset().unwrap(), 4);
    assert_eq!(handle.lex_bytes(b"a + \xFF").unwrap_err().offset().unwrap(), 4);
}

/// `comment "#";` and `comment "/*" "*/";` while a program runs: the
/// tokens and the mode the long form is, none of them seen by a rule,
/// an input ending in a line comment whole; and the shorthand printed
/// back as itself.
#[test]
fn a_comment_is_ignored() {
    let src = r##"conf {
    ws = [' ' '\n'];
    Num = ['0'..='9']+;
    comment "#";
    comment "/*" "*/";
    start list;
    rule list { = "none", list Num = "more" }
}"##;
    let parser = text::parser(src).unwrap();
    let printed = parso_dsl::print::parser(&parser);
    assert!(printed.contains("    comment \"#\";\n    comment \"/*\" \"*/\";\n"), "{printed}");
    assert_eq!(parso_dsl::print::parser(&text::parser(&printed).unwrap()), printed);
    let handle = Handle::build(&parser).unwrap();
    assert!(handle.kinds().ends_with(&["Comment", "Comment1", "CommentText", "CommentEnd"].map(String::from)), "{:?}", handle.kinds());
    let input = "1 # one\n/* two */ 2 # three";
    let scan = handle.lex(input).unwrap();
    let texts: Vec<&str> = scan.spans.iter().map(|(start, end)| &input[*start as usize..*end as usize]).collect();
    assert_eq!(texts, ["1", "2"]);
    assert!(handle.lex("1 /* two").is_err());
}

/// What a handle is refused for before it lexes anything.
#[test]
fn a_description_is_refused() {
    let refused = |text: &str| match Handle::build(&text::parser(text).unwrap()) {
        Ok(_) => panic!("taken: {text}"),
        Err(error) => error.message,
    };
    let ignores = CALC.replace("ignore Comment;", "ignore Remark;");
    assert_eq!(refused(&ignores), "`Remark` is no token of the lexer");
    let ambiguous = CALC.replace("left { expr \"*\" expr = \"mul\" }", "").replace("left { expr \"+\" expr = \"add\" }", "").replace("Num = \"num\",", "expr \"+\" expr = \"add\", Num = \"num\",");
    assert!(refused(&ambiguous).starts_with("the grammar is ambiguous: `Id '+' Id '+' Id` parses to two or more trees"));
    let unknown = CALC.replace("Id = \"id\"", "Name = \"id\"");
    assert_eq!(refused(&unknown), "`Name` is no rule and no token of the lexer");
}

/// A refusal of a grammar says why in the grammar's words, at the
/// productions it is about: both trees of the sentence, where the
/// tables stop, and what to write, drawn over the description's text.
/// A grammar proven unambiguous that one token of lookahead does not
/// decide is refused where the tables stop, both productions marked —
/// before, at the description's start and with nothing more said.
#[test]
fn a_grammar_not_lr1_is_refused_where_the_tables_stop() {
    let src = r#"two {
    ws = [' '];
    C = 'c'; X = 'x'; Y = 'y'; Z = 'z';
    start s;
    rule s { a X Y = "one", b X Z = "two", }
    rule a { C = "a", }
    rule b { C = "b", }
}"#;
    let Err(error) = Handle::build(&text::parser(src).unwrap()) else { panic!("taken") };
    assert_eq!(error.message, "the grammar is not LR(1), and its tree is built by LR(1) tables");
    assert_eq!(&src[error.at.at as usize..][..3], "\"a\"");
    assert_eq!(&src[error.labels[0].0.at as usize..][..3], "\"b\"");
    let notes = error.notes.join("\n");
    assert!(notes.contains("after `'c'`, with 'x' next") && notes.contains("a handle parses by LR(1) tables only"), "{notes}");
}

#[test]
fn a_refusal_is_drawn_over_the_description() {
    let src = r#"logic {
    ws = [' '];
    Id = ['a'..='z']+;
    start e;
    rule e {
        e "and" e = "and",
        "not" e = "not",
        Id = "id",
    }
}"#;
    let Err(error) = Handle::build(&text::parser(src).unwrap()) else { panic!("taken") };
    assert_eq!(error.message, "the grammar is ambiguous: `'not' Id 'and' Id` parses to two or more trees");
    assert_eq!(&src[error.at.at as usize..][..5], "\"and\"");
    assert_eq!(error.labels.len(), 1);
    assert_eq!(&src[error.labels[0].0.at as usize..][..5], "\"not\"");
    let shown = error.render(src, "logic.parso", &parso_core::diagnostic::Config::ascii());
    let expected = [
        "Error[parso::refused]: the grammar is ambiguous: `'not' Id 'and' Id` parses to two or more trees",
        " 6 |         e \"and\" e = \"and\",",
        "   |                     --^--",
        "   |                       `-- a production of a tree of it: `e → e 'and' e` (\"and\")",
        " 7 |         \"not\" e = \"not\",",
        "   |                     `-- a production of another tree of it: `e → 'not' e` (\"not\")",
        "('not' Id) 'and' Id",
        "'not' (Id 'and' Id)",
        "after `'not' e`, with 'and' next",
        "Help: put them in tiers at the head of `rule e { … }`",
        "`left { e \"and\" e = \"and\" } right { \"not\" e = \"not\" }`",
    ];
    for line in expected {
        assert!(shown.contains(line), "{line:?} is not in\n{shown}");
    }
    // Nothing the lowering makes is said.
    for made in ["$", "\u{e000}", "__token", "K_"] {
        assert!(!shown.contains(made), "{made:?} in\n{shown}");
    }
}

/// A tree as text: a node its rule and label around its children, a
/// token its kind and its text.
fn shown(tree: &Tree<'_>, input: &str) -> String {
    let mut out = String::new();
    for event in tree.events() {
        match event {
            Event::Enter(node) => out.push_str(&format!("({}.{} ", tree.rule(node), tree.label(node))),
            Event::Token(token) => {
                let (from, to) = tree.token_span(token);
                out.push_str(&format!("{}:{} ", tree.kind(token), &input[from as usize..to as usize]));
            }
            Event::Leave(_) => {
                out.truncate(out.trim_end().len());
                out.push_str(") ");
            }
        }
    }
    out.trim_end().to_string()
}

/// Nodes by the names the description says: a tier's production is its
/// rule's, text a rule says is no child, and what sugar holds are
/// children of the production it is written in.
#[test]
fn a_parser_of_text_parses_to_a_tree() {
    let handle = Handle::build(&text::parser(CALC).unwrap()).unwrap();
    let input = "a + 12 * (b + c) # the rest";
    let tree = handle.parse(input).unwrap();
    assert_eq!(
        shown(&tree, input),
        "(expr.add (expr.id Id:a) (expr.mul (expr.num Num:12) (expr.paren (expr.add (expr.id Id:b) (expr.id Id:c)))))"
    );
    let root = tree.root();
    assert_eq!((tree.rule(root), tree.label(root)), ("expr", "add"));
    assert_eq!(tree.span(root), (0, 16));
    let [Child::Node(left), Child::Node(right)] = tree.children(root)[..] else { panic!("two operands") };
    assert_eq!((tree.span(left), tree.span(right)), ((0, 1), (4, 16)));
    assert_eq!(tree.tokens().kinds.len(), 9);
    assert_eq!(handle.parse_bytes(input.as_bytes()).unwrap().tape(), tree.tape());

    let lists = text::parser(
        r#"list {
            ws = [' '];
            Id = ['a'..='z']+;
            start items;
            rule items { "[" sep(item, ",") "]" = "all" }
            rule item { Id ("=" Id)? = "pair", "[" Id* "]" = "many" }
        }"#,
    )
    .unwrap();
    let handle = Handle::build(&lists).unwrap();
    let input = "[a, b = c, [d e f], []]";
    let tree = handle.parse(input).unwrap();
    assert_eq!(
        shown(&tree, input),
        "(items.all (item.pair Id:a) (item.pair Id:b Id:c) (item.many Id:d Id:e Id:f) (item.many))"
    );
    let last = *tree.children(tree.root()).last().unwrap();
    let Child::Node(last) = last else { panic!("a node") };
    assert_eq!(tree.span(last), (20, 22));
}

/// An input the rules refuse, where it is and by the grammar's words.
#[test]
fn an_input_is_refused_in_the_grammars_words() {
    let labelled = CALC.replace("start expr;", "start expr;\n    label Num = \"a number\";\n    label Id = \"a name\";");
    let handle = Handle::build(&text::parser(&labelled).unwrap()).unwrap();
    let refused = |input: &str| {
        let error = handle.parse(input).err().expect("refused");
        (error.offset().unwrap(), error.message())
    };
    assert_eq!(refused("a + * b"), (4, "expected `expr`, found `*`".to_string()));
    // Inside a tier of `expr`, which an error calls `expr`.
    assert_eq!(refused("(a"), (2, "expected ')', '*' or '+', found end of input inside `expr`".to_string()));
    assert_eq!(refused("a b # and a comment"), (2, "expected '*', '+' or end of input, found `b`".to_string()));
    assert_eq!(refused("a ? b").0, 2);
}

const TIERS: &str = r#"calc {
    ws  = [' ' '\n'];
    Num = ['0'..='9']+;
    Id  = ['a'..='z']+;
    start expr;
    rule expr {
        left sum  { expr "+" expr = "add" }
        left prod { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren",
    }
}"#;

/// A handle extended is the handle of the text with the statements
/// added: a production in a tier said by its name, one in none, a
/// token, a rule. The handle it was made of is as it was.
#[test]
fn a_handle_is_extended() {
    let base = Handle::build(&text::parser(TIERS).unwrap()).unwrap();
    let more = r#"more {
        Str = '"' [^'"']* '"';
        keywords;
        rule expr {
            left prod { expr "%" expr = "rem" }
            Str = "str", "let" Id "=" expr "end" = "bind", call = "call",
        }
        rule call { Id "(" sep(expr, ",") ")" = "of" }
    }"#;
    let extended = base.extend(more).unwrap();
    let whole = r#"calc {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        Id  = ['a'..='z']+;
        Str = '"' [^'"']* '"';
        keywords;
        start expr;
        rule expr {
            left sum  { expr "+" expr = "add" }
            left prod { expr "*" expr = "mul", expr "%" expr = "rem" }
            Num = "num", Id = "id", "(" expr ")" = "paren",
            Str = "str", "let" Id "=" expr "end" = "bind", call = "call",
        }
        rule call { Id "(" sep(expr, ",") ")" = "of" }
    }"#;
    let written = text::parser(whole).unwrap();
    assert_eq!(text::parser(TIERS).unwrap().extended(&text::extension(more).unwrap()).unwrap(), written);
    let written = Handle::build(&written).unwrap();
    assert_eq!(extended.kinds(), written.kinds());
    for input in ["a + b % 2 * f(x, \"s\", g())", "(let x = 1 end % y) + 2", "a % ", "let let = 1 end", "f(a,)", "a + b * c"] {
        match (extended.parse(input), written.parse(input)) {
            (Ok(ours), Ok(theirs)) => {
                assert_eq!(shown(&ours, input), shown(&theirs, input));
                assert_eq!(ours.tape(), theirs.tape());
            }
            (Err(ours), Err(theirs)) => assert_eq!(ours, theirs),
            _ => panic!("the two part on {input}"),
        }
    }
    let input = "a + b % 2 * f(x)";
    assert_eq!(
        shown(&extended.parse(input).unwrap(), input),
        "(expr.add (expr.id Id:a) (expr.mul (expr.rem (expr.id Id:b) (expr.num Num:2)) (expr.call (call.of Id:f (expr.id Id:x)))))"
    );
    // The handle that was extended does not know `%`.
    assert_eq!(base.parse(input).err().map(|e| e.offset().unwrap()), Some(6));
    assert_eq!(base.parse("a + b * c").unwrap().tape(), base.extend("none { }").unwrap().parse("a + b * c").unwrap().tape());
}

/// An extension can add an action when the parser it extends already has
/// semantics: the action lowers into the union like one written there.
#[test]
fn an_extension_can_add_an_action_to_a_parser_with_semantics() {
    let base = Handle::build(&text::parser(
        r#"e { ws = [' ']; Id = ['a'..='z']+; start e; semantics; rule e { Id = "id", } }"#,
    )
    .unwrap())
    .unwrap();
    let extended = base
        .extend(r#"more { Num = ['0'..='9']+; rule e { Num @seen = "seen", } }"#)
        .unwrap();
    assert!(extended.parse("1").is_ok());
    assert!(extended.parse("a").is_ok());
    assert!(base.parse("1").is_err());
}

/// What an extension is refused for, and that it is said of its own text.
#[test]
fn an_extension_is_refused() {
    let base = Handle::build(&text::parser(TIERS).unwrap()).unwrap();
    let refused = |more: &str| {
        let Err(refused) = base.extend(more) else { panic!("taken: {more}") };
        assert_eq!(refused.side, Side::Extension, "{refused}");
        let at = refused.error.at.at as usize;
        (more[at..more.len().min(at + 6)].to_string(), refused.error.to_string())
    };
    let cases = [
        ("more { rule expr { expr \"-\" expr = \"sub\" } }", "\"sub\" ", "the grammar is ambiguous: `Id '*' Id '-' Id` parses to two or more trees"),
        ("more { ws = [' ']; }", "[' '];", "an extension says no `ws`: it is the parser's"),
        ("more { start expr; }", "expr; ", "an extension says no `start`: it is the parser's"),
        ("more { nesting 4; }", "more {", "an extension says no `nesting`: it is the parser's"),
        (
            "more { rule expr { left { expr \"-\" expr = \"sub\" } } }",
            "expr {",
            "a tier of `expr`, a rule of the parser, is said by its name: `left name { … }`",
        ),
        ("more { rule expr { left diff { expr \"-\" expr = \"sub\" } } }", "diff {", "`expr` has no tier `diff`"),
        ("more { rule expr { right sum { expr \"-\" expr = \"sub\" } } }", "sum { ", "tier `sum` of `expr` is `left`"),
        ("more { Num = ['0'..='7']+; }", "Num = ", "`Num` is a token of the parser already"),
        (
            "more { Oct = ['0'..='7']+; rule expr { Oct = \"oct\" } }",
            "Oct = ",
            "the lexer fails construction: tokens `Num` and `Oct` both match `0`",
        ),
        ("more { rule expr { Num = \"num\" } }", "more {", "the grammar fails construction: production `num` used twice"),
        ("more { rule other { Id = \"id\" } }", "other ", "unreachable rule"),
        ("more { rule expr { Id Id = } }", "} }", "unexpected end of input, expected string literal"),
        ("more { rule expr { Word = \"word\" } }", "Word =", "`Word` is no rule and no token of the lexer"),
    ];
    for (more, at, message) in cases {
        let (said_at, said) = refused(more);
        assert_eq!(said_at, at, "{more}");
        assert!(said.starts_with(message), "{more}: {said}");
    }
    // Drawn over the extension's text, as any refusal of a description is.
    let more = "more { start expr; }";
    let Err(refused) = base.extend(more) else { panic!("taken") };
    let drawn = refused.error.render(more, "more", &parso_core::diagnostic::Config::default());
    assert!(drawn.contains("more:1:14") && drawn.contains("start expr;"), "{drawn}");
    let apart = Handle::from_parts(
        &parso_dsl::parser::Tokens::Text(text::lexer("T { ws = [' ']; A = \"a\"; }").unwrap()),
        &text::grammar("g { start s; terminal 'a' = A; tokens T; rule s { 'a' = \"a\" } }").unwrap(),
    );
    let refused = apart.unwrap().extend("more { }").err().expect("a handle of parts");
    assert_eq!(refused.side, Side::Parser);
    assert_eq!(refused.to_string(), "the parser extended is refused: a handle of a lexer and a grammar written apart is not extended");
}

/// A grammar written apart from its lexer is refused as `grammar!`
/// refuses it, in the same words and at the same places: an exact
/// terminal no `terminal` declares, at the character, naming the token
/// the lexer spells as it; a rule derived of itself again, as a cycle,
/// at the productions that come back; `skip` of no rule, and twice; and
/// a lexer with no tokens.
#[test]
fn a_grammar_apart_is_refused_as_the_macro_refuses_it() {
    let lexer = "T { ws = [' ']; Plus = \"+\"; A = \"a\"; }";
    let apart = |grammar: &str| {
        Handle::from_parts(&parso_dsl::parser::Tokens::Text(text::lexer(lexer).unwrap()), &text::grammar(grammar).unwrap())
    };
    // The refusal, and the text it stands at.
    let said = |grammar: &str| match apart(grammar) {
        Ok(_) => panic!("taken: {grammar}"),
        Err(error) => {
            let at = grammar[error.at.at as usize..][..5].to_string();
            (error, at)
        }
    };
    let (refused, at) = said("g { start s; tokens T; rule s { A '+' A = \"add\" } }");
    assert_eq!(refused.message, "'+' names no token: say `terminal '+' = Plus;`");
    assert_eq!(at, "'+' A");
    assert!(apart("g { start s; tokens T; terminal '+' = Plus; rule s { A '+' A = \"add\" } }").is_ok());
    // The macro's words too, where the lexer spells no token as it.
    let (refused, at) = said("g { start s; tokens T; terminal '+' = Plus; rule s { A '-' A = \"sub\" } }");
    assert_eq!(refused.message, "'-' names no token: say `terminal '-' = …;`");
    assert_eq!(at, "'-' A");

    // A rule that is itself through nothing: a cycle, not a grammar no
    // proof clears.
    let (refused, at) = said("g { start s; tokens T; rule s { s = \"again\", A = \"a\" } }");
    assert_eq!(
        refused.message,
        "the grammar has a cycle: `s` derives `s` again through `s → s` (\"again\"), so a sentence of `s` has trees without number"
    );
    assert_eq!(at, "\"agai");
    assert_eq!(refused.label, "a production of the cycle: `s → s` (\"again\")");
    assert_eq!(refused.labels, []);
    assert_eq!(refused.help.as_deref(), Some("a production of `s` that is `s` alone, or made of what derives the empty text, brings `s` back to itself: give it a token, or drop it"));
    // Through an empty production, `s → s s | ε`; through the sugar, `s?`,
    // as the item it is written as.
    let (refused, _) = said("g { start s; tokens T; rule s { s s = \"two\", = \"none\" } }");
    assert!(refused.message.contains("cycle") && refused.message.contains("`s → s s` (\"two\")"), "{refused}");
    let (refused, _) = said("g { start s; tokens T; rule s { s? = \"opt\", A = \"a\" } }");
    assert!(refused.message.contains("`s → s?` (\"opt\"), `s? → s`"), "{refused}");

    let (refused, at) = said("g { start s; tokens T; skip f; rule s { A = \"a\" } }");
    assert_eq!((refused.message.as_str(), at.as_str()), ("`skip f`: no such rule", "f; ru"));
    let (refused, _) = said("g { start s; tokens T; skip s; skip s; rule s { A = \"a\" } }");
    assert_eq!(refused.message, "`skip s` is declared twice");
    let (refused, _) = said("g { start s; tokens T; choose s, s; rule s { A = \"a\" } }");
    assert_eq!(refused.message, "`choose s` is declared twice");
    // A lexer with no tokens, at its name.
    let Err(refused) = text::lexer("T { ws = [' ']; }").unwrap().lower() else { panic!("taken") };
    assert_eq!((refused.at.at, refused.message.as_str()), (0, "the lexer has no tokens"));
}

/// Tokens printed back to the text that lexes to them: a mode's
/// separator between them, a keyword spelled as a name refused (`None`),
/// a text of another kind and a kind past the last too.
#[test]
fn tokens_print_to_the_text_that_lexes_back() {
    let src = r#"if {
        ws  = [' '];
        If  = "if";
        keywords;
        Num = ['0'..='9']+;
        Id  = ['a'..='z']+;
        start e;
        rule e { If e = "then", Num = "num", Id = "id" }
    }"#;
    let handle = Handle::build(&text::parser(src).unwrap()).unwrap();
    assert_eq!(handle.kinds(), ["If", "Num", "Id"]);
    let (r#if, num, id) = (0u32, 1, 2);
    assert_eq!(handle.print(&[(r#if, b"if"), (id, b"x")]).as_deref(), Some(&b"if x"[..]));
    assert_eq!(handle.print(&[(r#if, b"if"), (num, b"12"), (r#if, b"if"), (id, b"y")]).as_deref(), Some(&b"if 12 if y"[..]));
    // An `if` read as an identifier: the lexer makes `If` of its text,
    // `keywords;` having taken it out of `Id`.
    assert_eq!(handle.print(&[(id, b"if"), (id, b"x")]), None);
    assert_eq!(handle.print(&[(num, b"x")]), None);
    assert_eq!(handle.print(&[(id, b"x"), (3, b"?")]), None);
    assert_eq!(handle.print(&[]).as_deref(), Some(&b""[..]));
    // The tokens of a scan, printed: each run of whitespace one separator.
    let input = "if  12   if x";
    let scan = handle.lex(input).unwrap();
    let tokens: Vec<(u32, &[u8])> = scan.kinds.iter().zip(&scan.spans).map(|(kind, &(from, to))| (*kind, &input[from as usize..to as usize].as_bytes()[..])).collect();
    assert_eq!(handle.print(&tokens).as_deref(), Some(&b"if 12 if x"[..]));
}

/// The lossless tree of an input keeps every token, the comments and the
/// layout between them, and prints back to the input byte for byte:
/// comments in a mode, trailing trivia, and a comment nothing closes
/// whole. A node is the grammar as it was lowered, a token the lexer's
/// kind; refused as `parse` refuses, in the same words; and past the
/// `nesting` of a typed tree it is still built, its walks not recursing.
#[test]
fn the_lossless_tree_prints_back_what_was_written() {
    use parso_core::lossless::Piece;
    use parso_core::tape::Child;
    let src = r##"conf {
        ws = [' ' '\n'];
        Num = ['0'..='9']+;
        comment "#";
        comment "/*" "*/";
        start list;
        rule list { = "none", list Num = "more" }
    }"##;
    let handle = Handle::build(&text::parser(src).unwrap()).unwrap();
    for input in ["1 # one\n/* two */ 2 # three", "1/* two */2", "", " # only a comment", "1 # two", "1 /* two */# three\n"] {
        assert_eq!(handle.lossless(input.as_bytes()).unwrap().print(), input.as_bytes(), "{input:?}");
    }
    // A block comment nothing closes is no whole input.
    assert!(handle.lossless(b"1 /* two").is_err());
    // A tree outlives the handle: its shapes are the handle's tables, kept.
    let tree = {
        let handle = Handle::build(&text::parser(src).unwrap()).unwrap();
        handle.lossless(b"1 2").unwrap()
    };
    let Child::Node(root) = tree.root() else { panic!("a node") };
    assert_eq!(tree.print(), b"1 2");
    assert_eq!((tree.kind(root), tree.prod(root)), (&"list".to_string(), &"more".to_string()));

    let handle = Handle::build(&text::parser(src).unwrap()).unwrap();
    let input = "1 # one\n/* two */ 2 # three";
    let tree = handle.lossless(input.as_bytes()).unwrap();
    assert_eq!(tree.print(), input.as_bytes());
    assert_eq!((tree.tokens(), tree.nodes()), (2, 3));
    assert_eq!(tree.sexp(), "(list:more\n  (list:more\n    (list:none)\n    \"1\")\n  \"2\")");
    let Child::Node(root) = tree.root() else { panic!("a node") };
    assert_eq!(tree.parent(tree.root()), None);
    assert_eq!(tree.parent(Child::Token(1)), Some(root));
    assert_eq!((tree.token_kind(0), tree.token_text(0)), (0, &b"1"[..]));
    // A line comment is three tokens of its mode, a block comment one;
    // the layout between them is no token's.
    let said = |pieces: &[Piece]| pieces.iter().map(|p| (&input[p.span.range()], p.kind())).collect::<Vec<_>>();
    assert_eq!(said(tree.leading(0)), []);
    assert_eq!(
        said(tree.leading(1)),
        [(" ", None), ("#", Some(1)), (" one", Some(3)), ("\n", Some(4)), ("/* two */", Some(2)), (" ", None)]
    );
    assert_eq!(said(tree.trailing()), [(" ", None), ("#", Some(1)), (" three", Some(3))]);
    // Refused as `parse` refuses, in the same words; and built where a
    // typed tree is past its `nesting`, the lossless walk not recursing.
    let input = "1 2 ?";
    let (ours, theirs) = (handle.lossless(input.as_bytes()).err().unwrap(), handle.parse(input).unwrap_err());
    assert_eq!((ours.offset(), ours.message()), (theirs.offset(), theirs.message()));
    let deep = Handle::build(&text::parser(&src.replace("start list;", "nesting 3; start list;")).unwrap()).unwrap();
    let input = "1 2 3 4 5 6";
    assert_eq!(deep.parse(input).unwrap_err().message(), "nesting past the limit of 3");
    assert_eq!(deep.lossless(input.as_bytes()).unwrap().print(), input.as_bytes());
}

/// A lexer built while a program runs counts its kinds in `u32`, so the
/// byte an emitted lexer holds a kind in bounds it not: 300 words, each a
/// token a rule names, lexed and parsed, the last of them kind 299; and
/// the same lexer is one `lexer!` refuses, by `fits_a_byte`.
#[test]
fn a_runtime_lexer_has_more_than_254_tokens() {
    let letter = |n: usize| (b'a' + (n % 26) as u8) as char;
    let word = |i: usize| format!("w{}{}{}", letter(i / 676), letter(i / 26), letter(i));
    let alternatives: Vec<String> = (0..300).map(|i| format!("\"{}\" = \"l{i}\"", word(i))).collect();
    let src = format!(
        "big {{\n    ws = [' '];\n    start words;\n    rule words {{ = \"none\", words word = \"more\" }}\n    rule word {{ {} }}\n}}",
        alternatives.join(", ")
    );
    let parser = text::parser(&src).unwrap();
    let handle = Handle::build(&parser).unwrap();
    assert_eq!(handle.kinds().len(), 300);
    let input = format!("{} {} {}", word(0), word(299), word(254));
    let scan = handle.lex(&input).unwrap();
    let texts: Vec<&str> = scan.spans.iter().map(|(start, end)| &input[*start as usize..*end as usize]).collect();
    assert_eq!(texts, [word(0), word(299), word(254)]);
    assert!(scan.kinds.iter().any(|kind| *kind > 254), "{:?}", scan.kinds);
    assert_eq!(handle.lex_bytes(input.as_bytes()).unwrap(), scan);
    let tree = handle.parse(&input).unwrap();
    let shown = shown(&tree, &input);
    assert_eq!(shown, "(words.more (words.more (words.more (words.none) (word.l0)) (word.l299)) (word.l254))");
    // The lossless tree holds the kinds the lexer counts in `u32`.
    let lossless = handle.lossless(input.as_bytes()).unwrap();
    assert_eq!(lossless.print(), input.as_bytes());
    assert_eq!((0..lossless.tokens() as u32).map(|t| lossless.token_kind(t)).collect::<Vec<_>>(), scan.kinds);
    assert_eq!(handle.print(&scan.kinds.iter().zip(&scan.spans).map(|(kind, &(from, to))| (*kind, &input[from as usize..to as usize].as_bytes()[..])).collect::<Vec<_>>()).as_deref(), Some(&input.as_bytes()[..]));

    let split = parso_dsl::parser::split(&parser).unwrap();
    let parso_dsl::parser::Tokens::Text(lexer) = split.tokens else { panic!("a lexer of text") };
    let refused = lexer.lower().unwrap().fits_a_byte().unwrap_err();
    assert!(refused.to_string().contains("at most 254 tokens, this one 300"), "{refused}");
}
