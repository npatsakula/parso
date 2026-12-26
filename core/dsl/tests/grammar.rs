//! A grammar read from text: what its tiers and its sugar lower to, what
//! it is refused for and where.

use parso_core::cfg::Sym;
use parso_core::nu::Certificate;
use parso_dsl::grammar::{Alt, By, Lowered, Made, ACTION, NEXT_TIER};
use parso_dsl::{text, At};

fn lowered(src: &str) -> (parso_dsl::grammar::Grammar, Lowered) {
    let grammar = text::grammar(src).unwrap();
    let lowered = grammar.lower().unwrap();
    (grammar, lowered)
}

/// What a grammar is refused for, and the text from where it says so.
fn said(src: &str) -> (&str, String) {
    let e = text::grammar(src).and_then(|g| g.lower()).unwrap_err();
    (&src[e.at.at as usize..], e.message)
}

/// The rows of a nonterminal, each as its label and its symbols.
fn rows(lowered: &Lowered, nt: &str) -> Vec<(String, String)> {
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
    let (grammar, lowered) = lowered(
        r#"g { start e; rule e {
            left { e '+' e = "add" }
            right pow { e '^' e = "pow" }
            none { e '<' e = "less" }
            Num = "num",
            '(' pow ')' = "paren",
        } }"#,
    );
    assert_eq!(rows(&lowered, "e"), pairs(&[("add", "e '+' e$lvl1"), (NEXT_TIER, "e$lvl1")]));
    assert_eq!(rows(&lowered, "e$lvl1"), pairs(&[("pow", "e$lvl2 '^' e$lvl1"), (NEXT_TIER, "e$lvl2")]));
    assert_eq!(rows(&lowered, "e$lvl2"), pairs(&[("less", "e$lvl3 '<' e$lvl3"), (NEXT_TIER, "e$lvl3")]));
    assert_eq!(rows(&lowered, "e$lvl3"), pairs(&[("num", "Num"), ("paren", "'(' e$lvl1 ')'")]));
    assert_eq!(lowered.token_refs, ["Num"]);

    let proven = lowered.prove(&grammar, &[], By::Forest).ok().unwrap();
    assert_eq!(proven.certificate, Certificate::Lr1);
}

/// The labels of generated tier steps and positioned actions are not
/// writable: they would alias another production's typed `Prod` variant.
#[test]
fn synthetic_production_labels_are_reserved() {
    for label in [NEXT_TIER, ACTION] {
        let (_, message) = said(&format!(r#"g {{ start s; semantics; rule s {{ Id = "{label}", }} }}"#));
        assert_eq!(message, format!("`{label}` is reserved for a production the grammar makes"));
    }
}

/// Each `@name` is a production over the prefix so far, and its output is
/// the symbol the next action or the written production consumes.
#[test]
fn positioned_actions_are_synthetic_prefix_productions() {
    let (_, lowered) = lowered(
        r#"g { start s; semantics; rule s { A @first B @second C = "all", } }"#,
    );
    assert_eq!(rows(&lowered, "s$act1"), [(ACTION.to_string(), "A".to_string())]);
    assert_eq!(rows(&lowered, "s$act2"), [(ACTION.to_string(), "s$act1 B".to_string())]);
    assert_eq!(rows(&lowered, "s"), [("all".to_string(), "s$act2 C".to_string())]);
    let actions: Vec<_> = lowered
        .sugar
        .iter()
        .filter(|sugar| sugar.made == Made::Action)
        .map(|sugar| match &sugar.item {
            parso_dsl::grammar::Item::Action(action) => (sugar.nt.as_str(), action.name.as_str()),
            _ => unreachable!("an action's sugar holds its name"),
        })
        .collect();
    assert_eq!(actions, [("s$act1", "first"), ("s$act2", "second")]);
}

/// `x?`, `x*`, `x+`, `(a | b)` and `sep(x, ',')` are nonterminals named
/// after their rule, numbered as they are met.
#[test]
fn sugar_is_rows_named_after_the_rule() {
    let (_, lowered) = lowered(r#"g { start s; rule s { A? B* C+ (D | E) sep(F, ',') = "all", } }"#);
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
    let one = r#"{ Id = "one", }"#;
    let refused = |src: String| {
        let (at, message) = said(&src);
        (at.split_whitespace().next().unwrap().to_string(), message)
    };
    let is = |at: &str, message: &str| (at.to_string(), message.to_string());
    assert_eq!(refused(format!("g {{ rule a {one} }}")), is("g", "grammar! needs `start <rule>;`"));
    assert_eq!(refused(format!("g {{ start b; rule a {one} }}")), is("b;", "start names no rule"));
    assert_eq!(refused(format!("g {{ start a; rule a {one} rule a {one} }}")), is("a", "duplicate rule"));
    assert_eq!(refused(format!("g {{ start a; rule a {one} rule b {one} }}")), is("b", "unreachable rule"));
    assert_eq!(refused("g { start a; rule a { } }".to_string()), is("a", "a rule needs at least one alternative"));
    assert_eq!(
        refused(r#"g { start a; rule a { Id = "one", Id Id = "one", } }"#.to_string()),
        is("a", "duplicate production `one` in rule `a`")
    );
    assert_eq!(refused(r#"g { start a; rule a { left { a = "same" } Id = "one", } }"#.to_string()).0, "a");
    let named = "a label names a variant: a letter or `_`, then letters, digits and `_`";
    assert_eq!(refused(r#"g { start a; rule a { Id = "x-y", Id Id = "two words", } }"#.to_string()), is(r#""x-y","#, named));
    assert_eq!(refused(r#"g { start a; rule a { (Id = "b c" | Id Id = "d") = "e", } }"#.to_string()), is(r#""b"#, named));
    assert_eq!(refused(r#"g { start a; rule a { Id = "self", Id Id = "two", } }"#.to_string()), is(r#""self","#, named));

    let sum = r#"rule a { Id '+' Id = "add", }"#;
    assert_eq!(refused(format!("g {{ start a; terminal '+' = Plus; {sum} }}")).0, "g");
    assert!(lowered(&format!("g {{ tokens vocab; start a; terminal '+' = Plus; {sum} }}")).1.strict_bridge);
    assert_eq!(
        refused(format!("g {{ tokens vocab; start a; terminal '+' = Plus; terminal '+' = Add; {sum} }}")),
        is("Add;", "terminal '+' is declared twice — one char, one token")
    );
    assert_eq!(
        refused(format!("g {{ tokens vocab; start a; terminal '+' = Plus; terminal '-' = Add; {sum} }}")),
        is("Add;", "terminal '-' (`Add`) is declared but no rule uses it — dead vocabulary")
    );
}

/// An ambiguous grammar is built, and refused by its certificate with
/// the sentence that has two trees: both trees, where the tables stop,
/// at the production, and the tier that says how it groups.
#[test]
fn an_ambiguous_grammar_is_refused_with_its_witness() {
    let src = r#"g { start e; rule e { e '+' e = "add", Id = "one", } }"#;
    let (grammar, lowered) = lowered(src);
    let refusal = lowered.prove(&grammar, &[], By::Forest).err().unwrap().error;
    // At the production, which stands where its label does.
    assert!(src[refusal.at.at as usize..].starts_with("\"add\""));
    // A refusal's place is compared: the same words elsewhere are another.
    assert_ne!(parso_dsl::Error::new(parso_dsl::Pos { at: 7, source: 0 }, "x"), parso_dsl::Error::new(parso_dsl::Pos { at: 8, source: 0 }, "x"));
    // A description's are not: two parts alike but for where they stand
    // are equal.
    let alt = |at| Alt { items: Vec::new(), label: "one".to_string(), pos: At { at, source: 0 } };
    assert_eq!(alt(1), alt(2));
    assert_eq!(refusal.message, "the grammar is ambiguous: `Id '+' Id '+' Id` parses to two or more trees");
    assert_eq!(refusal.label, "a production of a tree of it: `e → e '+' e` (\"add\")");
    assert!(refusal.labels.is_empty(), "{refusal:?}");
    let trees = &refusal.notes[0];
    assert!(trees.contains("(Id '+' Id) '+' Id") && trees.contains("Id '+' (Id '+' Id)"), "{trees}");
    assert!(refusal.notes[1].contains("after `e '+' e`, with '+' next"), "{}", refusal.notes[1]);
    assert!(refusal.notes[1].contains("end `e → e '+' e` (\"add\")"), "{}", refusal.notes[1]);
    assert!(refusal.notes[1].contains("read '+', going on in `e → e • '+' e` (\"add\")"), "{}", refusal.notes[1]);
    assert!(refusal.help.as_deref().is_some_and(|help| help.contains("`left { e '+' e = \"add\" }`")), "{refusal}");
}

/// What the sugar lowers to is said as it is written: `Id*`, and no
/// nonterminal the lowering makes.
#[test]
fn a_conflict_is_said_in_the_grammars_words() {
    let (grammar, lowered) = lowered(r#"g { start s; rule s { Id* Id = "one", Id* Id Id = "two", } }"#);
    let all = lowered.prove(&grammar, &[], By::Forest).err().unwrap().error.to_string();
    assert!(!all.contains('$'), "{all}");
    assert!(all.contains("Id*"), "{all}");
}

#[test]
fn silent_rules_lower_without_changing_grammar() {
    let (grammar, lowered) = lowered(r#"g { start s; semantics; silent skip; rule s { skip Id = "s", } rule skip { A = "a", } }"#);
    let proven = lowered.prove(&grammar, &[], By::Forest).ok().unwrap();
    assert_eq!(proven.certificate, Certificate::Lr1);
    assert_eq!(rows(&lowered, "s"), pairs(&[("s", "skip Id")]));
    assert_eq!(rows(&lowered, "skip"), pairs(&[("a", "A")]));
}

#[test]
fn tier_corner_cases_actions_and_collisions() {
    // Trailing @action still rewrites left-assoc RHS to the next tier.
    let (_, lowered_act) = lowered(
        r#"g { start expr; semantics; rule expr { left { expr '+' expr @add = "add" } Id = "id", } }"#,
    );
    let expr_rows = rows(&lowered_act, "expr");
    assert_eq!(expr_rows, pairs(&[("add", "expr$act1"), ("$next", "expr$lvl1")]), "{expr_rows:?}");
    let act_rows = rows(&lowered_act, "expr$act1");
    assert_eq!(act_rows, pairs(&[("$action", "expr '+' expr$lvl1")]), "{act_rows:?}");

    // Tier named the same as a rule is refused.
    let e = text::grammar(r#"g { start expr; rule expr { left expr { expr '+' expr = "add" } Id = "id", } }"#)
        .and_then(|g| g.lower())
        .unwrap_err();
    assert_eq!(e.message, "tier `expr` has the same name as a rule");

    // Duplicate production label across tiers of the same rule is refused.
    let e = text::grammar(
        r#"g { start expr; rule expr { left { expr '+' expr = "dup" } left { expr '*' expr = "dup" } Id = "id", } }"#,
    )
    .and_then(|g| g.lower())
    .unwrap_err();
    assert_eq!(e.message, "duplicate production `dup` in rule `expr`");

    // Duplicate production label between tier and operand is refused.
    let e = text::grammar(
        r#"g { start expr; rule expr { left { expr '+' expr = "dup" } Id = "dup", } }"#,
    )
    .and_then(|g| g.lower())
    .unwrap_err();
    assert_eq!(e.message, "duplicate production `dup` in rule `expr`");
}
