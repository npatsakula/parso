//! A parser from a grammar, start to finish: `cargo run --features macros
//! --example calc -- "2 * (3 + 4) - 1"`.
//!
//! `parser!` takes the tokens and the rules and gives back a module with
//! the tree's types, one enum a rule and one variant a production, and
//! `parse`. Nothing below it is written about parsing.

parso::parser! {
    calc {
        // What separates tokens, and the tokens that carry text.
        ws  = [' ' '\t' '\n'];
        Num = ['0'..='9']+ ('.' ['0'..='9']+)?;

        // What an error calls a token.
        label Num = "a number";

        // The rules. Text in quotes is a token of exactly that text; the
        // name after `=` is the production's, and its variant's.
        start expr;
        rule expr {
            expr "+" term = "add",
            expr "-" term = "sub",
            term          = "term",
        }
        rule term {
            term "*" atom = "mul",
            term "/" atom = "div",
            atom          = "atom",
        }
        rule atom {
            Num          = "num",
            "(" expr ")" = "paren",
            "-" atom     = "neg",
        }
    }
}

use calc::{Atom, Expr, Term};

fn expr(e: &Expr) -> f64 {
    match e {
        Expr::Add(l, r) => expr(l) + term(r),
        Expr::Sub(l, r) => expr(l) - term(r),
        Expr::Term(t) => term(t),
    }
}

fn term(t: &Term) -> f64 {
    match t {
        Term::Mul(l, r) => term(l) * atom(r),
        Term::Div(l, r) => term(l) / atom(r),
        Term::Atom(a) => atom(a),
    }
}

fn atom(a: &Atom) -> f64 {
    match a {
        // A token that carries text is that text, borrowed from the input.
        Atom::Num(text) => text.parse().expect("the lexer read a number"),
        Atom::Paren(e) => expr(e),
        Atom::Neg(a) => -atom(a),
    }
}

fn main() {
    let input = std::env::args().nth(1).unwrap_or_else(|| "2 * (3 + 4) - 1".to_string());
    match calc::parse(&input) {
        Ok(tree) => println!("{input} = {}", expr(&tree)),
        // `syntax error at byte 4: expected '(', '-' or a number, found `*``,
        // and the line with a caret under the `*`.
        Err(e) => {
            eprintln!("{}", e.render(input.as_bytes()));
            std::process::exit(1);
        }
    }
}
