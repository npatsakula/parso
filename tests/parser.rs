//! `parser!`: a lexer and a grammar written as one, held to the same
//! pair written apart.

#![cfg(feature = "macros")]

parso::parser! {
    pub calc {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        Id  = ['a'..='z']+;
        start expr;
        label Num = "a number";
        label Id = "a name";
        rule expr {
            expr "+" term = "add",
            expr "-" term = "sub",
            term          = "term",
        }
        rule term {
            term "*" atom = "mul",
            atom          = "atom",
        }
        rule atom {
            Num               = "num",
            Id                = "id",
            "(" expr ")"      = "paren",
            "@" Id ":=" atom  = "bind",
        }
    }
}

// The same language as two macros, every terminal declared by hand.
parso::lexer! {
    Apart {
        ws = [' ' '\n'];
        Plus = "+";
        Minus = "-";
        Star = "*";
        Open = "(";
        Close = ")";
        At = "@";
        Assign = ":=";
        Num = ['0'..='9']+;
        Id = ['a'..='z']+;
    }
}

parso::grammar! {
    apart_grammar {
        tokens apart;
        start expr;
        terminal '+' = Plus;
        terminal '-' = Minus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal '@' = At;
        terminal 'a' = Assign;
        ast;
        rule expr {
            expr '+' term = "add",
            expr '-' term = "sub",
            term = "term",
        }
        rule term {
            term '*' atom = "mul",
            atom = "atom",
        }
        rule atom {
            Num = "num",
            Id = "id",
            '(' expr ')' = "paren",
            '@' Id 'a' atom = "bind",
        }
    }
}

// Names on symbols: a production that names them is a struct variant,
// a rule of one production with no label a struct, and a group's
// alternatives labelled as a rule's productions are.
parso::parser! {
    pub named {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        Id  = ['a'..='z']+;
        start expr;
        rule expr {
            right { "if" cond:expr "then" then:expr "else" else:expr = "if" }
            left  { lhs:expr op:("+" = "plus" | "-" = "minus") rhs:expr = "binary" }
            Num                = "num",
            name:Id            = "var",
            "(" expr ")"       = "paren",
            call:call          = "call",
        }
        rule call {
            func:Id "(" args:sep(expr, ",") ")"
        }
    }
}

// A separator after the last item, if one likes.
parso::parser! {
    pub trailing {
        ws  = [' '];
        Num = ['0'..='9']+;
        start list;
        rule list {
            "[" items:sep_trailing(Num, ",") "]" = "any",
            "(" items:sep1_trailing(item, ";") ")" = "some",
        }
        rule item {
            Num = "num",
            list = "list",
        }
    }
}

const TEXTS: [&str; 13] = [
    "1", "x", "1 + 2", "1 + 2 * 3 - x", "(1)", "((a + b) * c)", "@x := 3", "@ @ := 3", "@x = 3", "1 +", "+ 1",
    "(1 + 2", "1 $ 2",
];

/// The tree is in types of the rules' own names, at the module's top:
/// a rule's a struct of where it stood and its `kind`, an enum of its
/// productions.
#[test]
fn the_tree_is_the_grammars() {
    use calc::{Atom, AtomKind, Expr, ExprKind, Term, TermKind};
    let num = |n| Term::from(TermKind::Atom(Atom::from(AtomKind::Num(n))));
    assert_eq!(calc::parse("1 + 2").unwrap(), Expr::from(ExprKind::Add(Box::new(Expr::from(ExprKind::Term(num("1")))), num("2"))));
    assert_eq!(
        calc::parse("@x := 7").unwrap(),
        Expr::from(ExprKind::Term(Term::from(TermKind::Atom(Atom::from(AtomKind::Bind("x", Box::new(Atom::from(AtomKind::Num("7")))))))))
    );
}

/// Every node says where it stood: from its first token to its last,
/// the layout around it left out.
#[test]
fn every_node_has_its_span() {
    use calc::{AtomKind, ExprKind, TermKind};
    let text = " (1 + 2) * x ";
    let tree = calc::parse(text).unwrap();
    assert_eq!(tree.span().range(), 1..12);
    let ExprKind::Term(term) = &tree.kind else { panic!("{tree:?}") };
    let TermKind::Mul(left, atom) = &term.kind else { panic!("{term:?}") };
    assert_eq!(&text[left.span().range()], "(1 + 2)");
    assert_eq!(&text[atom.span().range()], "x");
    let TermKind::Atom(paren) = &left.kind else { panic!() };
    let AtomKind::Paren(inner) = &paren.kind else { panic!() };
    assert_eq!(&text[inner.span().range()], "1 + 2");
    let AtomKind::Id(x) = atom.kind else { panic!() };
    assert_eq!(parso::Span::within(text, x).range(), 11..12);
}

/// The same tree with no places in it: `Expr<'_, ()>`, by `parse_as`,
/// each node as small as its kind, the fold looking no token's span up.
#[test]
fn a_tree_may_keep_no_spans() {
    use calc::{AtomKind, Expr, ExprKind, TermKind};
    let text = " (1 + 2) * x ";
    let bare: Expr<'_, ()> = calc::parse_as(text).unwrap();
    let ExprKind::Term(term) = &bare.kind else { panic!("{bare:?}") };
    let TermKind::Mul(left, atom) = &term.kind else { panic!("{term:?}") };
    assert!(matches!(atom.kind, AtomKind::Id("x")));
    let () = left.span();
    // The same sentence as the tree with spans.
    let (mut one, mut two) = (Vec::new(), Vec::new());
    calc::leaves(&bare, &mut |l| one.push(format!("{l:?}")));
    calc::leaves(&calc::parse(text).unwrap(), &mut |l| two.push(format!("{l:?}")));
    assert_eq!(one, two);
    assert!(std::mem::size_of::<Expr<'static, ()>>() < std::mem::size_of::<Expr<'static>>());
    // Refused alike.
    assert_eq!(calc::parse_as::<()>("1 +").unwrap_err().to_string(), calc::parse("1 +").unwrap_err().to_string());
}

/// A named symbol is a field, a rule of one unlabelled production a
/// struct, a group named by its field and its alternatives by their labels.
#[test]
fn names_make_fields_and_structs() {
    use named::{Call, ExprKind, ExprOp, ExprOpKind};
    let text = "if f(1, x) then a - 2 else 3";
    let tree = named::parse(text).unwrap();
    let ExprKind::If { cond, then, r#else } = &tree.kind else { panic!("{tree:?}") };
    let ExprKind::Call { call: Call { func, args, span } } = &cond.kind else { panic!("{cond:?}") };
    assert_eq!((*func, args.len(), &text[span.range()]), ("f", 2, "f(1, x)"));
    assert!(matches!(args[1].kind, ExprKind::Var { name: "x" }));
    let ExprKind::Binary { lhs, op, rhs } = &then.kind else { panic!("{then:?}") };
    assert!(matches!((&lhs.kind, &rhs.kind), (ExprKind::Var { name: "a" }, ExprKind::Num("2"))));
    assert_eq!(*op, ExprOp::from(ExprOpKind::Minus));
    assert_eq!(&text[op.span().range()], "-");
    assert!(matches!(r#else.kind, ExprKind::Num("3")));
    // The leaves are the sentence, names or none.
    let mut leaves = 0;
    named::leaves(&tree, &mut |_| leaves += 1);
    assert_eq!(leaves, 13);
    // Names are said back as they were written, and read back.
    assert!(named::DSL.contains("\"if\" cond:expr \"then\" then:expr \"else\" else:expr = \"if\","), "{}", named::DSL);
    assert!(named::DSL.contains("lhs:expr op:(\"+\" = \"plus\" | \"-\" = \"minus\") rhs:expr = \"binary\","), "{}", named::DSL);
    assert!(named::DSL.contains("rule call {\n        func:Id \"(\" args:sep(expr, \",\") \")\",\n    }"), "{}", named::DSL);
    use parso::dsl::{print, text};
    assert_eq!(print::parser(&text::parser(named::DSL).unwrap()), named::DSL);
}

#[test]
fn a_list_may_end_in_its_separator() {
    use trailing::ListKind;
    let items = |text: &str| match trailing::parse(text).map(|tree| tree.kind) {
        Ok(ListKind::Any { items }) => Ok(items.len()),
        Ok(ListKind::Some { items }) => Ok(items.len()),
        Err(e) => Err(e.to_string()),
    };
    assert_eq!(items("[]"), Ok(0));
    assert_eq!(items("[1]"), Ok(1));
    assert_eq!(items("[1, 2]"), Ok(2));
    assert_eq!(items("[1, 2,]"), Ok(2));
    assert_eq!(items("(1; [2,]; 3;)"), Ok(3));
    assert_eq!(items("(1)"), Ok(1));
    assert!(items("[,]").is_err() && items("[1,,]").is_err() && items("()").is_err() && items("(;)").is_err());
    // The leaves have the separators between the items; one after the
    // last is not kept.
    let mut leaves = Vec::new();
    trailing::leaves(&trailing::parse("[1, 2,]").unwrap(), &mut |leaf| leaves.push(format!("{leaf:?}")));
    assert_eq!(leaves.len(), 5, "{leaves:?}");
    assert!(trailing::DSL.contains("sep_trailing(Num, \",\")") && trailing::DSL.contains("sep1_trailing(item, \";\")"), "{}", trailing::DSL);
    use parso::dsl::{print, text};
    assert_eq!(print::parser(&text::parser(trailing::DSL).unwrap()), trailing::DSL);
}

/// One macro reads what the two read, to the same leaves, and refuses
/// what they refuse at the same byte.
#[test]
fn one_macro_is_the_two() {
    for text in TEXTS {
        let leaves = |walk: &dyn Fn(&mut dyn FnMut(&str))| {
            let mut out = Vec::new();
            walk(&mut |text: &str| out.push(text.to_string()));
            out
        };
        match (calc::parse(text), apart_grammar::parse(text)) {
            (Ok(one), Ok(two)) => {
                let one = leaves(&|f| calc::leaves(&one, &mut |l| if let calc::Leaf::Payload(_, t) = l { f(t) }));
                let two = leaves(&|f| apart_grammar::ast::leaves(&two, &mut |l| if let apart_grammar::ast::Leaf::Payload(_, t) = l { f(t) }));
                assert_eq!(one, two, "{text}");
            }
            (Err(one), Err(two)) => assert_eq!(one.offset(), two.offset(), "{text}: {one} / {two}"),
            (one, two) => panic!("{text}: {:?} / {:?}", one.is_ok(), two.is_ok()),
        }
    }
}

/// An error calls a piece of text by the text, a keyword too, and a
/// named token by its label.
#[test]
fn errors_are_in_the_grammars_words() {
    let said = |text: &str| calc::parse(text).unwrap_err().to_string();
    assert_eq!(said("1 +"), "expected `term`, found end of input inside `expr` at byte 3");
    // A rule's production by its label, where it has one.
    assert_eq!(said("@ 3"), "syntax error at byte 2: expected a name, found `3` while parsing `bind` (`atom`)");
    // Text of two characters is one terminal, called by its text.
    assert_eq!(said("@x 3"), "syntax error at byte 3: expected ':=', found `3` while parsing `bind` (`atom`)");
    assert_eq!(said("(1 2"), "syntax error at byte 3: expected ')', '*', '+' or '-', found `2` while parsing `paren` (`atom`)");
}

/// What each half emits is there under its own name.
#[test]
fn both_halves_are_reachable() {
    let scan = calc::token::structural("@x := 1").unwrap();
    assert_eq!(scan.kinds, [calc::token::K_At, calc::token::K_Id, calc::token::K_ColonEq, calc::token::K_Num]);
    assert_eq!(calc::grammar::Prod::bind.to_string(), "bind");
}

// ---- the reader `parser!` gives a grammar -------------------------------

parso::parser! {
    pub lists {
        ws   = [' ' '\n'];
        Num  = ['0'..='9']+;
        Word = ['a'..='z']+;
        start item;
        choose item;
        skip item;
        label Num = "a number";
        label item = "an item";
        rule item {
            Num           = "num",
            Word          = "word",
            "[" item* "]" = "list",
        }
    }
}

mod by_hand {
    use super::lists::grammar::Prod;
    use super::lists::token::K_RBracket;
    use super::lists::Reader;
    use parso::Error as SyntaxError;

    /// The numbers of an item added up: a reader written by hand over
    /// the grammar's own cursor.
    pub fn sum(cur: &mut Reader<'_>) -> Result<u64, SyntaxError> {
        let at = cur.pos();
        match cur.next_item("an item")? {
            (Prod::num, token) => cur.text(token).parse().map_err(|_| cur.error_at(at, "a number of 64 bits", "one too long")),
            (Prod::word, _) => Ok(0),
            (_, _) => {
                let mut total = 0;
                while cur.peek_item().is_some() {
                    total += sum(cur)?;
                }
                cur.expect(K_RBracket, "an item or ']'")?;
                Ok(total)
            }
        }
    }

    /// The same of a list's own numbers, the lists in it passed over.
    pub fn shallow(cur: &mut Reader<'_>) -> Result<u64, SyntaxError> {
        let mut total = 0;
        match cur.next_item("a list")? {
            (Prod::list, _) => {}
            (_, token) => return Err(cur.unexpected(token, "a list")),
        }
        while let Some(prod) = cur.peek_item() {
            match prod {
                Prod::list => cur.skip_item()?,
                _ => total += sum(cur)?,
            }
        }
        cur.expect(K_RBracket, "an item or ']'")?;
        Ok(total)
    }

    /// One item and then the end of the input.
    pub fn whole(text: &str) -> Result<u64, SyntaxError> {
        let mut cur = Reader::new(text);
        let total = sum(&mut cur)?;
        match cur.is_done()? {
            true => Ok(total),
            false => Err(cur.error_here("the end of the input", "more after the item")),
        }
    }
}

#[test]
fn a_reader_by_hand_asks_the_grammar_what_a_token_begins() {
    assert_eq!(by_hand::whole("7"), Ok(7));
    assert_eq!(by_hand::whole("[1 [2 x] 3]"), Ok(6));
    assert_eq!(by_hand::whole(" [ ] "), Ok(0));
    let mut cur = lists::Reader::new("[1 [2 [x 9]] 3 [] y]");
    assert_eq!(by_hand::shallow(&mut cur), Ok(4));
    assert_eq!(cur.is_done(), Ok(true));
    // A token not taken is still there.
    let mut cur = lists::Reader::new("x 5");
    assert_eq!(cur.peek_item(), Some(lists::grammar::Prod::word));
    assert!(cur.expect(lists::token::K_Num, "a number").is_err());
    assert_eq!(cur.pos(), 0);
    assert_eq!(by_hand::sum(&mut cur), Ok(0));
    assert_eq!((cur.pos(), cur.is_done()), (2, Ok(false)));
    assert_eq!(by_hand::sum(&mut cur), Ok(5));
    assert_eq!((cur.pos(), cur.is_done()), (3, Ok(true)));
}

#[test]
fn a_readers_errors_are_where_and_what() {
    let said = |text: &str| by_hand::whole(text).unwrap_err().to_string();
    assert_eq!(said("]"), "syntax error at byte 0: expected an item, found `]`");
    assert_eq!(said(""), "expected an item, found end of input at byte 0");
    assert_eq!(said("[1 2"), "expected an item or ']', found end of input at byte 4");
    assert_eq!(said("1 2"), "syntax error at byte 2: expected the end of the input, found more after the item");
    // What the lexer refuses is its error, where it is, whoever asks.
    for text in ["[1 ? 2]", "?", "[1 2] ?"] {
        assert_eq!(by_hand::whole(text).unwrap_err(), lists::parse(text).unwrap_err(), "{text}");
    }
    // A skip is the grammar's verdict on what it passes over.
    let skipped = |text: &str| {
        let mut cur = lists::Reader::new(text);
        by_hand::shallow(&mut cur).map_err(|e| e.to_string())
    };
    assert_eq!(skipped("[[1 [2] x] 3]"), Ok(3));
    assert_eq!(skipped("[[1 [2 x] 3]").unwrap_err(), "expected an item or ']', found end of input at byte 12");
    assert_eq!(skipped("[[1 ? ] 3]").unwrap_err(), lists::parse("[[1 ? ] 3]").unwrap_err().to_string());
    assert_eq!(skipped("7").unwrap_err(), "syntax error at byte 0: expected a list, found `7`");
}

/// The reader by hand takes exactly what the grammar takes: every text
/// of up to five of these pieces.
#[test]
fn a_reader_by_hand_and_the_grammar_agree_on_what_is_in_the_language() {
    let pieces = ["[", "]", "1", "x", " ", "?", "23"];
    let mut texts = vec![String::new()];
    for _ in 0..5 {
        let longer: Vec<String> =
            texts.iter().flat_map(|t| pieces.iter().map(move |p| format!("{t}{p}"))).collect();
        texts.extend(longer);
        texts.sort();
        texts.dedup();
    }
    assert!(texts.len() > 10_000, "{}", texts.len());
    let mut taken = 0;
    for text in &texts {
        let (by_hand, by_grammar) = (by_hand::whole(text), lists::parse(text));
        assert_eq!(by_hand.is_ok(), by_grammar.is_ok(), "{text:?}: {by_hand:?} and {by_grammar:?}");
        // And refuses it at the same byte, but where the text doesn't
        // lex: `parse` lexes all of it before it reads any, and a reader
        // stops at the first thing wrong, of either kind.
        if let (Err(by_hand), Err(by_grammar)) = (&by_hand, &by_grammar) {
            match lists::token::lex(text) {
                Ok(_) => assert_eq!(by_hand.offset(), by_grammar.offset(), "{text:?}: {by_hand} and {by_grammar}"),
                Err(_) => assert!(by_hand.offset() <= by_grammar.offset(), "{text:?}: {by_hand} and {by_grammar}"),
            }
        }
        taken += usize::from(by_hand.is_ok());
    }
    assert!(taken > 100, "{taken}");
}

#[test]
fn every_parser_reads_past_its_errors_and_keeps_every_byte() {
    let text = "1 +  (2 * x";
    let r = calc::parse_recovering(text);
    let said: Vec<String> = r.errors.iter().map(|e| e.to_string()).collect();
    // The first error is `parse`'s, its help the repair.
    assert_eq!(said, [format!("{}; the parse went on as if: insert ')' here", calc::parse(text).unwrap_err())]);
    assert!(r.tree.is_some());
    assert_eq!(r.lossless.unwrap().print(), text.as_bytes());
    let whole = calc::lossless("1 + 2 ").unwrap();
    assert_eq!((whole.print(), whole.tokens()), (b"1 + 2 ".to_vec(), 3));
    assert_eq!(calc::lossless(text).err().map(|e| e.to_string()), calc::parse(text).err().map(|e| e.to_string()));
}

#[test]
fn recovery_insert_and_delete_preserves_exact_input() {
    for text in ["1 + * 2", "1 ) + 2", "(1 + ) 2", "1 + + 2"] {
        let r = calc::parse_recovering(text);
        if let Some(lossless) = r.lossless {
            assert_eq!(lossless.print(), text.as_bytes(), "{text:?}");
        }
    }
}

// ---- Inline modifiers, labels, ignore, no_ast;, default & unlimited nesting ----

parso::parser! {
    pub inline_dsl {
        ws = [' ' '\n'];
        ignore Comment "a comment" = '#' [^'\n']*;
        Num "a number" = ['0'..='9']+;
        start doc;
        semantics;
        no_ast;
        choose skip rule doc "a document" {
            item doc = "cons",
            = "nil",
        }
        rule item "an item" {
            Num = "num",
            lparen doc rparen = "group",
        }
        silent rule lparen { "(" = "l", }
        silent rule rparen { ")" = "r", }
    }
}

struct InlineSum;
impl<'i> inline_dsl::semantics::Semantics<'i> for InlineSum {
    type Error = &'static str;
    type Doc = u64;
    type Item = u64;
    fn item_num(&mut self, _: parso::Span, n: &'i str) -> Result<u64, &'static str> {
        Ok(n.parse().unwrap())
    }
    fn item_group(&mut self, _: parso::Span, d: u64) -> Result<u64, &'static str> {
        Ok(d)
    }
    fn doc_cons(&mut self, _: parso::Span, head: u64, tail: u64) -> Result<u64, &'static str> {
        Ok(head + tail)
    }
    fn doc_nil(&mut self, _: parso::Span) -> Result<u64, &'static str> {
        Ok(0)
    }
}

#[test]
fn inline_modifiers_labels_ignore_and_no_ast_work() {
    let input = "# lead\n1 (2 # inner\n 3) 4";
    assert_eq!(inline_dsl::semantics::parse(input, &mut InlineSum).unwrap(), 10);
    // Inline token & rule labels surface in expected errors.
    let err = inline_dsl::semantics::parse("(", &mut InlineSum).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("a document") || msg.contains("a number"), "{msg}");
    // Handle works without an `ast` module.
    let handle = inline_dsl::handle();
    assert!(handle.parse(input).is_ok());
    assert!(handle.parse("(").is_err());
}

parso::parser! {
    pub default_nested {
        ws = [' '];
        start node;
        rule node {
            "(" node ")" = "wrap",
            "x" = "leaf",
        }
    }
}

parso::parser! {
    pub unlimited_nested {
        ws = [' '];
        start node;
        nesting unlimited;
        rule node {
            "(" node ")" = "wrap",
            "x" = "leaf",
        }
    }
}

#[test]
fn default_nesting_is_512_and_unlimited_opts_out() {
    let make = |d: usize| format!("{}x{}", "(".repeat(d), ")".repeat(d));
    // Note: depth 512 has 512 wrap nodes + 1 leaf; verify boundary around 512.
    let at_ok = make(511);
    let at_over = make(513);
    assert!(default_nested::parse(&at_ok).is_ok());
    let err = default_nested::parse(&at_over).unwrap_err();
    assert!(matches!(err.kind(), parso::ErrorKind::Limit { what: "nesting", limit: 512 }), "{err}");
    let h = default_nested::handle();
    assert!(h.parse(&at_ok).is_ok());
    let herr = h.parse(&at_over).unwrap_err();
    assert!(matches!(herr.kind(), parso::ErrorKind::Limit { what: "nesting", limit: 512 }), "{herr}");

    // `nesting unlimited;` parses 2,000-deep input cleanly on a normal thread.
    let deep = make(2_000);
    assert!(unlimited_nested::parse(&deep).is_ok());
}
