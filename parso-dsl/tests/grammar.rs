//! A grammar described as a value, with no macro: what its tiers and
//! its sugar lower to, what it is refused for and where.

use parso_core::cfg::Sym;
use parso_core::nu::Certificate;
use parso_dsl::grammar::{Alt, Assoc, Choice, Grammar, Item, Named, Rule, Terminal, Tier, NEXT_TIER};
use parso_dsl::Pos;

fn name(name: &str, pos: u32) -> Named {
    Named { name: name.to_string(), pos: Pos(pos) }
}

fn r(name: &str) -> Item {
    Item::Ref(name.to_string(), Pos(0))
}

fn alt(items: Vec<Item>, label: &str) -> Alt {
    Alt { items, label: label.to_string(), pos: Pos(0) }
}

fn rule(name: &str, pos: u32, alts: Vec<Alt>) -> Rule {
    Rule { name: name.to_string(), pos: Pos(pos), tiers: Vec::new(), alts }
}

fn grammar(start: &str, rules: Vec<Rule>) -> Grammar {
    Grammar {
        name: "g".to_string(),
        pos: Pos(100),
        tokens: None,
        start: Some(name(start, 101)),
        labels: Vec::new(),
        token_labels: Vec::new(),
        terminals: Vec::new(),
        ignores: Vec::new(),
        nesting: None,
        rules,
        skips: Vec::new(),
        chooses: Vec::new(),
        tables: false,
        ast: false,
        ast_spans: false,
        steps: false,
        reader: false,
    }
}

fn said(grammar: &Grammar) -> (u32, String) {
    let e = grammar.lower().unwrap_err();
    (e.at.0, e.message)
}

/// The rows of a nonterminal, each as its label and its symbols.
fn rows(lowered: &parso_dsl::grammar::Lowered, nt: &str) -> Vec<(String, String)> {
    let sym = |sym: &Sym<char, String, String>| match sym {
        Sym::Exact(c) => format!("'{c}'"),
        Sym::Payload(p) | Sym::NonTerm(p) => p.clone(),
    };
    lowered
        .rows
        .iter()
        .filter(|(_, row, _, _)| row == nt)
        .map(|(_, _, label, syms)| (label.clone().unwrap(), syms.iter().map(sym).collect::<Vec<_>>().join(" ")))
        .collect()
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(label, syms)| (label.to_string(), syms.to_string())).collect()
}

/// `left { e '+' e } right pow { e '^' e } none { e '<' e }` and the
/// operand: a nonterminal a tier, the rule on the side a tier groups to
/// and the next tier on the other.
#[test]
fn tiers_are_nonterminals() {
    let binary = |op: char, label: &str| alt(vec![r("e"), Item::Char(op), r("e")], label);
    let mut e = rule("e", 1, vec![alt(vec![r("Num")], "num"), alt(vec![Item::Char('('), r("pow"), Item::Char(')')], "paren")]);
    e.tiers = vec![
        Tier { assoc: Assoc::Left, name: None, alts: vec![binary('+', "add")] },
        Tier { assoc: Assoc::Right, name: Some(name("pow", 2)), alts: vec![binary('^', "pow")] },
        Tier { assoc: Assoc::None, name: None, alts: vec![binary('<', "less")] },
    ];
    let lowered = grammar("e", vec![e]).lower().unwrap();
    assert_eq!(rows(&lowered, "e"), pairs(&[("add", "e '+' e$lvl1"), (NEXT_TIER, "e$lvl1")]));
    assert_eq!(rows(&lowered, "e$lvl1"), pairs(&[("pow", "e$lvl2 '^' e$lvl1"), (NEXT_TIER, "e$lvl2")]));
    assert_eq!(rows(&lowered, "e$lvl2"), pairs(&[("less", "e$lvl3 '<' e$lvl3"), (NEXT_TIER, "e$lvl3")]));
    assert_eq!(rows(&lowered, "e$lvl3"), pairs(&[("num", "Num"), ("paren", "'(' e$lvl1 ')'")]));
    assert_eq!(lowered.token_refs, ["Num"]);

    let built = lowered.built().unwrap();
    let certificate = built.certify(&"e");
    assert_eq!(certificate, Certificate::Lr1);
    assert_eq!(lowered.refusal(&certificate, &[]), None);
}

/// `x?`, `x*`, `x+`, `(a | b)` and `sep(x, ',')` are nonterminals named
/// after their rule, numbered as they are met.
#[test]
fn sugar_is_rows_named_after_the_rule() {
    let items = vec![
        Item::Opt(vec![r("A")]),
        Item::Rep { items: vec![r("B")], plus: false },
        Item::Rep { items: vec![r("C")], plus: true },
        Item::Group(vec![Choice::new(vec![r("D")]), Choice::new(vec![r("E")])]),
        Item::Sep { item: vec![r("F")], sep: vec![Item::Char(',')], plus: false, trailing: false },
    ];
    let lowered = grammar("s", vec![rule("s", 1, vec![alt(items, "all")])]).lower().unwrap();
    assert_eq!(rows(&lowered, "s"), pairs(&[("all", "s$opt1 s$rep2 s$rep3 s$grp4 s$sep5")]));
    assert_eq!(rows(&lowered, "s$opt1"), pairs(&[("empty", ""), ("some", "A")]));
    assert_eq!(rows(&lowered, "s$rep2"), pairs(&[("empty", ""), ("more", "B s$rep2")]));
    assert_eq!(rows(&lowered, "s$rep3"), pairs(&[("one", "C"), ("more", "C s$rep3")]));
    assert_eq!(rows(&lowered, "s$grp4"), pairs(&[("alt0", "D"), ("alt1", "E")]));
    assert_eq!(rows(&lowered, "s$sep5"), pairs(&[("empty", ""), ("some", "F s$tail5")]));
    assert_eq!(rows(&lowered, "s$tail5"), pairs(&[("empty", ""), ("more", "',' F s$tail5")]));
}

/// What a grammar is refused for before the engine sees it, at the name
/// it is about.
#[test]
fn a_refusal_stands_where_it_was_said() {
    let one = |name: &str, pos: u32| rule(name, pos, vec![alt(vec![r("Id")], "one")]);

    let mut none = grammar("a", vec![one("a", 1)]);
    none.start = None;
    assert_eq!(said(&none), (100, "grammar! needs `start <rule>;`".to_string()));
    assert_eq!(said(&grammar("b", vec![one("a", 1)])), (101, "start names no rule".to_string()));
    assert_eq!(said(&grammar("a", vec![one("a", 1), one("a", 2)])), (1, "duplicate rule".to_string()));
    assert_eq!(said(&grammar("a", vec![one("a", 1), one("b", 2)])), (2, "unreachable rule".to_string()));
    assert_eq!(said(&grammar("a", vec![rule("a", 1, Vec::new())])), (1, "a rule needs at least one alternative".to_string()));

    let twice = rule("a", 1, vec![alt(vec![r("Id")], "one"), alt(vec![r("Id"), r("Id")], "one")]);
    assert_eq!(said(&grammar("a", vec![twice])), (1, "duplicate production `one` in rule `a`".to_string()));

    let mut alone = one("a", 1);
    alone.tiers = vec![Tier { assoc: Assoc::Left, name: None, alts: vec![alt(vec![r("a")], "same")] }];
    assert_eq!(said(&grammar("a", vec![alone])).0, 1);

    let plus = Terminal { exact: '+', token: name("Plus", 7) };
    let sum = || rule("a", 1, vec![alt(vec![r("Id"), Item::Char('+'), r("Id")], "add")]);
    let mut bridge = grammar("a", vec![sum()]);
    bridge.terminals = vec![plus.clone()];
    assert_eq!(said(&bridge).0, 100);
    bridge.tokens = Some("vocab".to_string());
    assert!(bridge.lower().unwrap().strict_bridge);
    bridge.terminals.push(Terminal { exact: '+', token: name("Add", 8) });
    assert_eq!(said(&bridge), (8, "terminal '+' is declared twice — one char, one token".to_string()));
    bridge.terminals[1].exact = '-';
    assert_eq!(said(&bridge), (8, "terminal '-' (`Add`) is declared but no rule uses it — dead vocabulary".to_string()));
}

/// An ambiguous grammar is built, and refused by its certificate with
/// the sentence that has two trees.
#[test]
fn an_ambiguous_grammar_is_refused_with_its_witness() {
    let e = rule("e", 1, vec![alt(vec![r("e"), Item::Char('+'), r("e")], "add"), alt(vec![r("Id")], "one")]);
    let lowered = grammar("e", vec![e]).lower().unwrap();
    let built = lowered.built().unwrap();
    let refusal = lowered.refusal(&built.certify(&"e"), &[]).unwrap();
    assert_eq!(refusal.at.0, 100);
    assert!(refusal.message.starts_with("the grammar is ambiguous: `Id '+' Id '+' Id` parses to two or more trees"), "{refusal}");
}
