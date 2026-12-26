//! Tiers: a rule's operators by how tightly they bind and which way
//! they group, in one enum.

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
            right {
                Id "=>" expr              = "lambda",
                "?" expr ":" expr ":" expr = "pick",
            }
            right { expr "->" expr = "implies" }
            none  { expr "==" expr = "eq", expr "<" expr = "less" }
            left  { expr "+" expr = "add", expr "-" expr = "sub" }
            left  { expr "*" expr = "mul" }
            right { "-" expr = "neg" }
            left call { expr atom = "apply" }
            left atom { expr "." Id = "field" }
            Num                 = "num",
            Id                  = "id",
            "(" expr ")"        = "paren",
            "[" atom* "]"       = "list",
        }
    }
}

use calc::Expr;

/// The tree as text with every grouping written.
fn show(e: &Expr<'_>) -> String {
    match e {
        Expr::Lambda(x, body) => format!("({x} => {})", show(body)),
        Expr::Pick(a, b, c) => format!("(? {} : {} : {})", show(a), show(b), show(c)),
        Expr::Implies(a, b) => format!("({} -> {})", show(a), show(b)),
        Expr::Eq(a, b) => format!("({} == {})", show(a), show(b)),
        Expr::Less(a, b) => format!("({} < {})", show(a), show(b)),
        Expr::Add(a, b) => format!("({} + {})", show(a), show(b)),
        Expr::Sub(a, b) => format!("({} - {})", show(a), show(b)),
        Expr::Mul(a, b) => format!("({} * {})", show(a), show(b)),
        Expr::Neg(a) => format!("(-{})", show(a)),
        Expr::Apply(f, x) => format!("({} {})", show(f), show(x)),
        Expr::Field(a, name) => format!("{}.{name}", show(a)),
        Expr::Num(n) => n.to_string(),
        Expr::Id(n) => n.to_string(),
        Expr::Paren(a) => show(a),
        Expr::List(items) => format!("[{}]", items.iter().map(show).collect::<Vec<_>>().join(" ")),
    }
}

fn parsed(text: &str) -> String {
    show(&calc::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")))
}

#[test]
fn operators_group_by_their_tier_and_its_side() {
    assert_eq!(parsed("1 - 2 - 3"), "((1 - 2) - 3)");
    assert_eq!(parsed("a -> b -> c"), "(a -> (b -> c))");
    assert_eq!(parsed("1 + 2 * 3 - 4"), "((1 + (2 * 3)) - 4)");
    assert_eq!(parsed("1 * 2 + 3 == 4 -> 5 < 6"), "((((1 * 2) + 3) == 4) -> (5 < 6))");
    assert_eq!(parsed("f x y * - g z"), "(((f x) y) * (-(g z)))");
    assert_eq!(parsed("- - 1"), "(-(-1))");
    assert_eq!(parsed("f a.b c.d.e"), "((f a.b) c.d.e)");
    assert_eq!(parsed("(1 + 2) * 3"), "((1 + 2) * 3)");
    // What is loosest runs as far as it can.
    assert_eq!(parsed("x => y => x + y"), "(x => (y => (x + y)))");
    assert_eq!(parsed("? a : b : c + 1"), "(? a : b : (c + 1))");
    // A tier by its name: what a list holds is no application.
    assert_eq!(parsed("[f x (g y) 1]"), "[f x (g y) 1]");
}

#[test]
fn what_a_tier_does_not_take_is_refused() {
    let said = |text: &str| calc::parse(text).unwrap_err().to_string();
    // Operators of a tier that doesn't group stand once.
    assert!(said("1 == 2 == 3").starts_with("syntax error at byte 7: expected ") && said("1 == 2 == 3").contains("found `==`"), "{}", said("1 == 2 == 3"));
    assert_eq!(parsed("(1 == 2) == 3"), "((1 == 2) == 3)");
    // A looser form is no operand of a tighter one unless in parentheses.
    assert!(said("1 + x => x").contains("at byte 6"), "{}", said("1 + x => x"));
    assert_eq!(parsed("1 + (x => x)"), "(1 + (x => x))");
}

/// One enum, and nothing in it of the tiers.
#[test]
fn the_tree_is_one_type() {
    let tree = calc::parse("1 + 2").unwrap();
    assert_eq!(tree, Expr::Add(Box::new(Expr::Num("1")), Box::new(Expr::Num("2"))));
    let mut leaves = Vec::new();
    calc::grammar::ast::leaves(&calc::parse("f (1 + 2)").unwrap(), &mut |leaf| leaves.push(format!("{leaf:?}")));
    assert_eq!(leaves.len(), 6, "{leaves:?}");
}

/// A parser has its own description as text, and its halves theirs.
#[test]
fn a_parser_says_what_it_was_written_as() {
    assert!(calc::DSL.starts_with("calc {\n    ws = [' ' '\\n'];\n    Num = ['0'..='9']+;\n"), "{}", calc::DSL);
    assert!(calc::DSL.contains("        left call {\n            expr atom = \"apply\",\n        }\n"), "{}", calc::DSL);
    assert!(calc::DSL.contains("        \"[\" (atom)* \"]\" = \"list\",\n"), "{}", calc::DSL);
    // The halves say the tokens the split made, and no text.
    assert!(calc::token::DSL.contains("MinusGt = \"->\";"), "{}", calc::token::DSL);
    assert!(calc::grammar::DSL.contains("start expr;"), "{}", calc::grammar::DSL);
    // Each is read back while the program runs, to what prints as itself.
    use parso::dsl::{print, text};
    assert_eq!(print::parser(&text::parser(calc::DSL).unwrap()), calc::DSL);
    assert_eq!(print::lexer(&text::lexer(calc::token::DSL).unwrap()), calc::token::DSL);
    assert_eq!(print::grammar(&text::grammar(calc::grammar::DSL).unwrap()), calc::grammar::DSL);
}
