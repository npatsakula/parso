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

const TEXTS: [&str; 13] = [
    "1", "x", "1 + 2", "1 + 2 * 3 - x", "(1)", "((a + b) * c)", "@x := 3", "@ @ := 3", "@x = 3", "1 +", "+ 1",
    "(1 + 2", "1 $ 2",
];

/// The tree is in types of the rules' own names, at the module's top.
#[test]
fn the_tree_is_the_grammars() {
    use calc::{Atom, Expr, Term};
    let num = |n| Term::Atom(Atom::Num(n));
    assert_eq!(calc::parse("1 + 2").unwrap(), Expr::Add(Box::new(Expr::Term(num("1"))), num("2")));
    assert_eq!(
        calc::parse("@x := 7").unwrap(),
        Expr::Term(Term::Atom(Atom::Bind("x", Box::new(Atom::Num("7")))))
    );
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
            (Err(one), Err(two)) => assert_eq!(one.offset, two.offset, "{text}: {one} / {two}"),
            (one, two) => panic!("{text}: {:?} / {:?}", one.is_ok(), two.is_ok()),
        }
    }
}

/// An error calls a piece of text by the text, a keyword too, and a
/// named token by its label.
#[test]
fn errors_are_in_the_grammars_words() {
    let said = |text: &str| calc::parse(text).unwrap_err().to_string();
    assert_eq!(said("1 +"), "syntax error at byte 3: expected '(', '@', a name or a number, found end of input");
    assert_eq!(said("@ 3"), "syntax error at byte 2: expected a name, found `3`");
    // Text of two characters is one terminal, called by its text.
    assert_eq!(said("@x 3"), "syntax error at byte 3: expected ':=', found `3`");
    assert_eq!(said("(1 2"), "syntax error at byte 3: expected ')', '*', '+' or '-', found `2`");
}

/// What each half emits is there under its own name.
#[test]
fn both_halves_are_reachable() {
    let scan = calc::token::structural("@x := 1").unwrap();
    assert_eq!(scan.kinds, [calc::token::K_At, calc::token::K_Id, calc::token::K_ColonEq, calc::token::K_Num]);
    assert_eq!(calc::grammar::Prod::bind.to_string(), "bind");
}
