//! The direct-coded tier against the reference: `parse_kinds`, the tape
//! and the tree must agree with `Lr::parse` on trees and on errors. Token
//! streams are walked from `Lr::parse`'s own expected sets, so nearly all
//! of them are valid, then some get one token broken.
//!
//! The emitted tier exists per `grammar!`, so random grammars can't reach
//! it here. These grammars cover the shapes that change the emitted code.
//! The tape and tree alone are tested on random grammars below, which is
//! also where transparent links are covered: only the runtime `Grammar`
//! can write them, because every `grammar!` alternative names a production.

#![cfg(feature = "macros")]

use parso_core::cfg::{Ast, CfgError, Grammar, Sym, Tok};
use parso::lr::{ExpectedTerm, Lr, ParseError, RuleId, Term};
use parso::tape::{Reduction, RuleShape, RuleSym, Tree};
use proptest::prelude::*;

parso::lexer! {
    Words {
        ws = [' '];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        Plus = "+";
        Star = "*";
        Open = "(";
        Close = ")";
        Comma = ",";
        Bang = "!";
    }
}

parso::grammar! {
    nested {
        tokens words;
        start expr;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        rule atom {
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
        rule product {
            atom = "one",
            product '*' atom = "times",
        }
        rule expr {
            product = "one",
            expr '+' product = "plus",
        }
    }
}

parso::grammar! {
    lists {
        tokens words;
        start list;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        rule list {
            '(' items ')' = "list",
            Id = "id",
        }
        rule items {
            = "nil",
            list rest = "cons",
        }
        rule rest {
            = "nil",
            ',' list rest = "more",
        }
    }
}

// The same, walked from its tables: what a grammar of thousands of
// states is, asked for.
parso::grammar! {
    tabled {
        tokens words;
        start expr;
        tables;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        rule atom {
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
        rule product {
            atom = "one",
            product '*' atom = "times",
        }
        rule expr {
            product = "one",
            expr '+' product = "plus",
        }
    }
}

// Tiers, whose steps from one to the next the tables take in no
// reduction, as code and from tables.
parso::grammar! {
    tiers {
        tokens words;
        start expr;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        rule expr {
            right { Id ',' expr = "then" }
            left { expr '+' expr = "plus" }
            left { expr '*' expr = "times" }
            right { '!' expr = "not" }
            left { expr atom = "apply" }
            right atom { expr '!' = "sure" }
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
    }
}

parso::grammar! {
    tiers_tabled {
        tokens words;
        start expr;
        tables;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        rule expr {
            right { Id ',' expr = "then" }
            left { expr '+' expr = "plus" }
            left { expr '*' expr = "times" }
            right { '!' expr = "not" }
            left { expr atom = "apply" }
            right atom { expr '!' = "sure" }
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
    }
}

// Right recursion: the stack grows with the input before any reduction.
parso::grammar! {
    right {
        tokens words;
        start seq;
        terminal '!' = Bang;
        rule seq {
            Id = "end",
            Id '!' seq = "more",
        }
    }
}

// Needs LR(1) lookahead to choose the reduction, and has a rule of only
// exact terminals.
parso::grammar! {
    lookahead {
        tokens words;
        start s;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '!' = Bang;
        rule s {
            a '+' = "first",
            b '*' = "second",
            '!' '!' = "bangs",
        }
        rule a { Id = "a", }
        rule b { Id = "b", }
    }
}

const KIND_COUNT: u8 = words::K_Bang + 2;

/// A pseudo-random source, for the loops over many random grammars.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Choices proptest drew, taken in turn, the first once they run out:
/// a failing walk shrinks to the fewest and smallest.
struct Draws<'a>(std::slice::Iter<'a, usize>);

impl Draws<'_> {
    fn below(&mut self, n: usize) -> usize {
        self.0.next().map_or(0, |d| d % n)
    }
}

macro_rules! differential {
    ($test:ident, $m:ident) => {
        proptest! {
            #![proptest_config(ProptestConfig::with_cases(512))]
            #[test]
            fn $test(draws in proptest::collection::vec(any::<usize>(), 0..64), len in 0usize..48, breaks in any::<bool>()) {
                let kinds_of = |t: &ExpectedTerm<char, &'static str>| -> Option<u8> {
                    let term = match t {
                        ExpectedTerm::Eof => return None,
                        ExpectedTerm::Term(Term::Exact(c)) => parso_core::compat::Term::Exact(*c),
                        ExpectedTerm::Term(Term::Payload(p)) => parso_core::compat::Term::Payload(*p),
                    };
                    let i = $m::TERMINALS.iter().position(|x| *x == term)?;
                    Some($m::TERMINAL_KINDS[i])
                };
                let to_tok = |i: usize, k: u8| -> Tok<char, (u32, &'static str)> {
                    let i2 = $m::TERMINAL_KINDS.iter().position(|x| *x == k);
                    match i2.map(|i2| &$m::TERMINALS[i2]) {
                        Some(parso_core::compat::Term::Exact(c)) => Tok::Exact(*c),
                        Some(parso_core::compat::Term::Payload(p)) => Tok::Payload((i as u32, *p)),
                        None => Tok::Payload((i as u32, "unused")),
                    }
                };
                let convert = |p: &(u32, &'static str)| p.1;
                let grammar = $m::grammar();
                // As `grammar!` has them: a tier's step to the next taken out.
                let lr = Lr::try_compile(&grammar.checked(&$m::START).unwrap())
                    .unwrap()
                    .without_units(|prod| prod.is_some_and(|p| p.to_string() == "$next"));
                let mut rng = Draws(draws.iter());
                let mut kinds: Vec<u8> = Vec::new();
                loop {
                    let toks: Vec<_> =
                        kinds.iter().enumerate().map(|(i, k)| to_tok(i, *k)).collect();
                    let expected: Vec<_> = match lr.parse(&convert, &toks) {
                        Ok(_) if kinds.len() >= len => break,
                        Ok(_) => {
                            // Complete but short: extend it, if some
                            // terminal can follow.
                            let mut more = Vec::new();
                            for k in 0..KIND_COUNT {
                                let mut t = toks.clone();
                                t.push(to_tok(toks.len(), k));
                                if let Err(ParseError { pos, expected }) = lr.parse(&convert, &t) {
                                    if pos == toks.len() {
                                        more = expected;
                                        break;
                                    }
                                }
                            }
                            more
                        }
                        Err(ParseError { expected, .. }) => expected,
                    };
                    let choices: Vec<u8> = expected.iter().filter_map(kinds_of).collect();
                    if choices.is_empty() {
                        break;
                    }
                    kinds.push(choices[rng.below(choices.len())]);
                    if kinds.len() > 400 {
                        break;
                    }
                }
                if breaks && !kinds.is_empty() {
                    let at = rng.below(kinds.len());
                    kinds[at] = rng.below(KIND_COUNT as usize) as u8;
                }

                let toks: Vec<_> = kinds.iter().enumerate().map(|(i, k)| to_tok(i, *k)).collect();
                let want = lr.parse(&convert, &toks);
                let mut tape: Vec<Reduction> = Vec::new();
                let got = $m::parse_kinds(&kinds, &mut tape);
                match (&want, &got) {
                    (Ok(ast), Ok(())) => {
                        let shapes = $m::rule_shapes();
                        let mut tree = Tree::new();
                        tree.fold(&shapes, &tape);
                        let rebuilt = tree.to_ast(&shapes, |t| match toks[t as usize] {
                            Tok::Payload(p) => p,
                            Tok::Exact(_) => panic!("exact terminals are not children"),
                        });
                        prop_assert_eq!(&rebuilt, ast);
                    }
                    (Err(a), Err(b)) => prop_assert_eq!(a, b),
                    _ => prop_assert!(false, "verdicts differ on {:?}: {:?} vs {:?}", kinds, want.is_ok(), got),
                }
            }
        }
    };
}

differential!(nested_agrees, nested);
differential!(lists_agree, lists);
differential!(right_recursion_agrees, right);
differential!(lookahead_agrees, lookahead);
differential!(tables_agree, tabled);
differential!(tiers_agree, tiers);
differential!(tiers_from_tables_agree, tiers_tabled);

/// The tables are built of a checked grammar only: a symbol naming no
/// nonterminal, or a start that is none, is refused where it is checked
/// and never reaches the construction (which indexed by both).
#[test]
fn tables_are_built_only_from_a_checked_grammar() {
    type G = Grammar<char, char, &'static str, &'static str, &'static str>;
    let dangling = G::from_prods([("n", "s", Some("p"), vec![Sym::NonTerm("missing")])]).unwrap();
    assert_eq!(dangling.checked(&"s").err(), Some(CfgError::NtNotFound("missing")));
    let one = G::from_prods([("n", "s", Some("p"), vec![Sym::Exact('a')])]).unwrap();
    assert_eq!(one.checked(&"nostart").err(), Some(CfgError::StartNotFound("nostart")));
    assert!(Lr::try_compile(&one.checked(&"s").unwrap()).is_some());
}

#[test]
fn a_kind_outside_the_grammar_is_an_error_not_end_of_input() {
    let mut tape = Vec::new();
    // `seq` is complete after an Id, so treating 255 as the end of input
    // would accept here.
    let err = right::parse_kinds(&[words::K_Id, 255], &mut tape).unwrap_err();
    assert_eq!(err.pos, 1);
}

#[test]
fn deep_nesting_stays_off_the_call_stack() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Id, words::K_Bang].repeat(depth);
    kinds.push(words::K_Id);
    let mut tape = Vec::new();
    right::parse_kinds(&kinds, &mut tape).unwrap();
    let shapes = right::rule_shapes();
    let mut tree = Tree::new();
    tree.fold(&shapes, &tape);
    assert_eq!(tree.len(), depth + 1);
    // A value computed through `visit` needs no recursion either.
    let count = tree.visit(|_| 0usize, |_, args: &mut Vec<usize>| 1 + args.iter().sum::<usize>());
    assert_eq!(count, depth + 1);
}

// ---- the tape and tree on random grammars, through the table tier ----

type G = Grammar<u8, u8, u8, u8, u8>;

/// A random grammar: a few nonterminals with exact, payload and
/// nonterminal symbols, where a third of the rules that can be
/// transparent links are. Many aren't valid or LR(1), and are skipped.
fn random_grammar(r: &mut Rng) -> Option<G> {
    let mut rows = Vec::new();
    // Half start from a chain of links, which pure chance rarely builds.
    if r.below(2) == 0 {
        rows.push((0, 0, None, vec![Sym::NonTerm(1)]));
        rows.push((0, 1, None, vec![Sym::Exact(0), Sym::NonTerm(0), Sym::Exact(1)]));
        rows.push((0, 1, Some(100), vec![Sym::Payload(0)]));
    }
    for key in 0..1 + r.below(6) as u8 {
        let nt = r.below(4) as u8;
        let mut syms = Vec::new();
        for _ in 0..r.below(4) {
            syms.push(match r.below(3) {
                0 => Sym::Exact(r.below(3) as u8),
                1 => Sym::Payload(r.below(2) as u8),
                _ => Sym::NonTerm(r.below(4) as u8),
            });
        }
        let nts = syms.iter().filter(|s| matches!(s, Sym::NonTerm(_))).count();
        let payloads = syms.iter().filter(|s| matches!(s, Sym::Payload(_))).count();
        let link = nts == 1 && payloads == 0 && r.below(3) > 0;
        // One node for all: a link has to stay inside its node.
        rows.push((0, nt, (!link).then_some(key), syms));
    }
    let g = G::from_prods(rows).ok()?;
    g.validate(&0).is_ok().then_some(g)
}

#[test]
fn the_tree_rebuilds_lr_parse_on_random_grammars() {
    let (mut parsed, mut links, mut errors) = (0usize, 0usize, 0usize);
    let convert = |p: &(u32, u8)| p.1;
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..200_000 {
        let Some(g) = random_grammar(&mut r) else { continue };
        let Some(lr) = Lr::try_compile(&g.checked(&0).unwrap()) else { continue };
        let mut toks: Vec<Tok<u8, (u32, u8)>> = Vec::new();
        // Walk the expected sets, stopping at a complete parse.
        while let Err(e) = lr.parse(&convert, &toks) {
            let choices: Vec<_> = e
                .expected
                .iter()
                .filter(|t| !matches!(t, ExpectedTerm::Eof))
                .collect();
            if choices.is_empty() || toks.len() > 200 {
                break;
            }
            let pos = toks.len() as u32;
            toks.push(match choices[r.below(choices.len())] {
                ExpectedTerm::Term(Term::Exact(e)) => Tok::Exact(*e),
                ExpectedTerm::Term(Term::Payload(p)) => Tok::Payload((pos, *p)),
                ExpectedTerm::Eof => unreachable!(),
            });
        }
        // Some inputs get one extra token, so errors are compared too.
        if r.below(4) == 0 {
            toks.push(Tok::Exact(r.below(3) as u8));
        }
        let mut tape = Vec::new();
        match (lr.parse(&convert, &toks), lr.parse_tape(&convert, &toks, &mut tape)) {
            (Ok(ast), Ok(())) => {
                let plan = lr.plan();
                let syms: Vec<Vec<RuleSym>> =
                    (0..plan.rules()).map(|r| plan.rule_syms(RuleId(r as u16))).collect();
                let shapes: Vec<RuleShape<'_, u8, u8>> = plan.shapes(&syms);
                let mut tree = Tree::new();
                tree.fold(&shapes, &tape);
                let rebuilt: Ast<(u32, u8), u8, u8> =
                    tree.to_ast(&shapes, |t| match toks[t as usize] {
                        Tok::Payload(p) => p,
                        Tok::Exact(_) => panic!("exact terminals are not children"),
                    });
                assert_eq!(rebuilt, ast);
                parsed += 1;
                links += usize::from(tape.iter().any(|x| shapes[x.rule.0 as usize].prod.is_none()));
            }
            (Err(a), Err(b)) => {
                assert_eq!(a, b);
                errors += 1;
            }
            (a, b) => panic!("verdicts differ: {:?} vs {:?}", a.is_ok(), b.is_ok()),
        }
    }
    // Not vacuous: all three outcomes must actually occur.
    assert!(parsed > 1000 && links > 100 && errors > 100, "{parsed} {links} {errors}");
    eprintln!("{parsed} parsed, {links} through links, {errors} errors");
}

/// The tables kept are not the canonical ones: states of one core are
/// merged, and a link's reduction can be taken out. Both are held to the
/// canonical tables, tree for tree and error for error.
#[test]
fn merged_tables_and_tables_without_units_are_the_canonical_ones() {
    let (mut fewer, mut elided, mut parsed, mut errors) = (0usize, 0usize, 0usize, 0usize);
    let convert = |p: &(u32, u8)| p.1;
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    for _ in 0..200_000 {
        let Some(g) = random_grammar(&mut r) else { continue };
        let Some(canonical) = Lr::try_compile_canonical(&g.checked(&0).unwrap()) else {
            assert!(Lr::try_compile(&g.checked(&0).unwrap()).is_none());
            continue;
        };
        let merged = Lr::try_compile(&g.checked(&0).unwrap()).expect("LR(1) by the canonical states");
        let units = Lr::try_compile(&g.checked(&0).unwrap()).unwrap().without_units(|prod| prod.is_none());
        assert!(merged.plan().states() <= canonical.plan().states());
        fewer += usize::from(merged.plan().states() < canonical.plan().states());
        for _ in 0..4 {
            let mut toks: Vec<Tok<u8, (u32, u8)>> = Vec::new();
            while let Err(e) = canonical.parse(&convert, &toks) {
                let choices: Vec<_> = e.expected.iter().filter(|t| !matches!(t, ExpectedTerm::Eof)).collect();
                if choices.is_empty() || toks.len() > 60 {
                    break;
                }
                let pos = toks.len() as u32;
                toks.push(match choices[r.below(choices.len())] {
                    ExpectedTerm::Term(Term::Exact(e)) => Tok::Exact(*e),
                    ExpectedTerm::Term(Term::Payload(p)) => Tok::Payload((pos, *p)),
                    ExpectedTerm::Eof => unreachable!(),
                });
            }
            // Damage: a token put in, taken out or changed, some of the time.
            if !toks.is_empty() && r.below(2) == 0 {
                let at = r.below(toks.len());
                match r.below(3) {
                    0 => drop(toks.remove(at)),
                    1 => toks.insert(at, Tok::Exact(r.below(4) as u8)),
                    _ => toks[at] = Tok::Payload((at as u32, r.below(4) as u8)),
                }
            }
            let want = canonical.parse(&convert, &toks);
            assert_eq!(merged.parse(&convert, &toks), want);
            assert_eq!(units.parse(&convert, &toks), want);
            let (mut all, mut some) = (Vec::new(), Vec::new());
            let (a, b) = (merged.parse_tape(&convert, &toks, &mut all), units.parse_tape(&convert, &toks, &mut some));
            assert_eq!(a.is_ok(), want.is_ok());
            assert_eq!(b.is_ok(), want.is_ok());
            if want.is_ok() {
                parsed += 1;
                elided += usize::from(some.len() < all.len());
            } else {
                errors += 1;
            }
        }
    }
    assert!(fewer > 100 && elided > 100 && parsed > 1000 && errors > 1000, "{fewer} merged, {elided} elided, {parsed} parsed, {errors} errors");
    eprintln!("{fewer} grammars merged, {elided} parses with units elided, {parsed} parsed, {errors} errors");
}

/// LR(1) and not LALR(1): `c` is an `A` before `d` after `a` and before
/// `e` after `b`, and a `B` the other way, so the two states that hold
/// `A → c ·` and `B → c ·` have one core and cannot be one state. The
/// merge leaves them two and merges what it can.
#[test]
fn states_that_would_conflict_are_not_merged() {
    let (a, b, c, d, e) = (Sym::Exact(0u8), Sym::Exact(1), Sym::Exact(2), Sym::Exact(3), Sym::Exact(4));
    let (big_a, big_b) = (Sym::NonTerm(1u8), Sym::NonTerm(2));
    let g: G = Grammar::from_prods([
        (0, 0, Some(0), vec![a.clone(), big_a.clone(), d.clone()]),
        (0, 0, Some(1), vec![b.clone(), big_b.clone(), d.clone()]),
        (0, 0, Some(2), vec![a.clone(), big_b.clone(), e.clone()]),
        (0, 0, Some(3), vec![b.clone(), big_a.clone(), e.clone()]),
        (1, 1, Some(4), vec![c.clone()]),
        (2, 2, Some(5), vec![c.clone()]),
    ])
    .unwrap();
    let canonical = Lr::try_compile_canonical(&g.checked(&0).unwrap()).expect("LR(1)");
    let merged = Lr::try_compile(&g.checked(&0).unwrap()).expect("LR(1)");
    assert_eq!(merged.plan().states(), canonical.plan().states());
    let convert = |p: &(u32, u8)| p.1;
    for text in [&[0u8, 2, 3][..], &[1, 2, 3], &[0, 2, 4], &[1, 2, 4], &[0, 2], &[2, 3], &[0, 2, 2], &[]] {
        let toks: Vec<Tok<u8, (u32, u8)>> = text.iter().map(|t| Tok::Exact(*t)).collect();
        assert_eq!(merged.parse(&convert, &toks), canonical.parse(&convert, &toks), "{text:?}");
    }
    assert!(merged.parse(&convert, &[Tok::Exact(1), Tok::Exact(2), Tok::Exact(4)]).is_ok());
}
