//! The tables as `parser!` emits them, the states merged and a tier's
//! step to the next taken out, against the reference: `parse_kinds` and
//! `Lr::parse` over the same tables agree on the tree and on the error,
//! where it is and what could have stood there, and both are what the
//! canonical tables say but for the tiers' nodes.

use parso_core::cfg::Tok;
use parso_core::compat::Term;
use parso_core::lr::Lr;
use parso_core::tape::{Reduction, Tree};
use parso_nix::grammar::nix::{grammar as g, token};

const TEXTS: &[&str] = &[
    "x: y: x + y * 2 - z",
    "{ a, b ? 2, ... }@args: a // b ++ [ 1 2.5 ./p <q> ]",
    "let f = x: if x == 1 then \"one ${toString x}\" else ''\n  two ''${x} ${x}\n''; in f 1",
    "rec { inherit a; inherit (b) c d; e.f.\"g\".${h} = !i -> j || k && l; }",
    "with a; assert b ? c.d; a.b or c (-d) e.f",
    "{ }: { } // { or = 1; }.or",
    "a |> b |> c",
    "[ ]",
];

#[test]
fn the_emitted_tables_are_the_reference_tables() {
    let grammar = g::grammar();
    let canonical = Lr::try_compile_canonical(&grammar.checked(&g::START).unwrap()).expect("LR(1)");
    let lr = Lr::try_compile(&grammar.checked(&g::START).unwrap())
        .expect("LR(1)")
        .without_units(|prod| prod.is_some_and(|p| p.to_string() == "$next"));
    assert!(lr.plan().states() * 4 < canonical.plan().states());
    let shapes = g::rule_shapes();
    let ignored = [token::K_Hash, token::K_Words, token::K_EndLine, token::K_Block];
    let convert = |p: &(u32, &'static str)| p.1;
    let (mut taken, mut refused, mut seed) = (0, 0, 0x2545_F491_4F6C_DD1Du64);
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let all: Vec<u8> = g::TERMINAL_KINDS.to_vec();
    for text in TEXTS {
        let scan = token::structural(text).expect("lexes");
        let whole: Vec<u8> = scan.kinds.iter().copied().filter(|k| !ignored.contains(k)).collect();
        // As it is, then with a token taken out, put in or changed, each many times.
        for case in 0..400 {
            let mut kinds = whole.clone();
            if case > 0 && !kinds.is_empty() {
                let at = next(kinds.len());
                match next(3) {
                    0 => drop(kinds.remove(at)),
                    1 => kinds.insert(at, all[next(all.len())]),
                    _ => kinds[at] = all[next(all.len())],
                }
            }
            let toks: Vec<Tok<char, (u32, &'static str)>> = kinds
                .iter()
                .enumerate()
                .map(|(i, k)| match g::TERMINAL_KINDS.iter().position(|x| x == k).map(|at| &g::TERMINALS[at]) {
                    Some(Term::Exact(c)) => Tok::Exact(*c),
                    Some(Term::Payload(p)) => Tok::Payload((i as u32, *p)),
                    None => Tok::Payload((i as u32, "unused")),
                })
                .collect();
            let want = lr.parse(&convert, &toks);
            // The canonical tables: the same verdict, and the same error.
            match (&want, canonical.parse(&convert, &toks)) {
                (Ok(_), Ok(_)) => {}
                (Err(a), Err(b)) => assert_eq!(*a, b, "{text}: {kinds:?}"),
                _ => panic!("the canonical tables differ on {text}: {kinds:?}"),
            }
            let mut tape: Vec<Reduction> = Vec::new();
            let got = g::parse_kinds(&kinds, &mut tape);
            match (&want, &got) {
                (Ok(ast), Ok(())) => {
                    taken += 1;
                    let mut tree = Tree::new();
                    tree.fold(&shapes, &tape);
                    let rebuilt = tree.to_ast(&shapes, |t| match toks[t as usize] {
                        Tok::Payload(p) => p,
                        Tok::Exact(_) => panic!("exact terminals are not children"),
                    });
                    assert_eq!(&rebuilt, ast, "{text}");
                }
                (Err(a), Err(b)) => {
                    refused += 1;
                    assert_eq!(a, b, "{text}: {kinds:?}");
                }
                _ => panic!("verdicts differ on {text}: {kinds:?}: {:?} against {got:?}", want.is_ok()),
            }
        }
    }
    assert!(taken > 100 && refused > 1000, "{taken} taken, {refused} refused");
}

/// The tables as `Rows` pack them — a state its row of actions and its
/// row of gotos, each row there once, the two the state's number — walk
/// as the tables do, the tables here the ones `parser!` emits: merged by
/// core, a tier's step to the next taken out. From the initial, each
/// pair of a packed state and the state it stands for takes the same
/// step on every column and goes on by the same nonterminal, in
/// lockstep; the tables being built from their initial by just those
/// moves, that reaches every state there is.
#[test]
fn rows_round_trip() {
    use parso_core::lr::{Rows, Step, Walk};
    use std::collections::{HashSet, VecDeque};

    let grammar = g::grammar();
    let lr = Lr::try_compile(&grammar.checked(&g::START).unwrap())
        .expect("LR(1)")
        .without_units(|prod| prod.is_some_and(|p| p.to_string() == "$next"));
    let plan = lr.plan();
    let packed = plan.rows().expect("the tables pack into rows");
    let rows = Rows::baked(
        Box::leak(packed.actions.clone().into_boxed_slice()),
        Box::leak(packed.gotos.clone().into_boxed_slice()),
        packed.initial,
        packed.action_rows,
        packed.goto_rows,
    );
    let first = (Walk::initial(&rows), Walk::initial(&lr));
    let mut seen: HashSet<(u32, u32)> = HashSet::from([first]);
    let mut queue: VecDeque<(u32, u32)> = VecDeque::from([first]);
    while let Some((packed, state)) = queue.pop_front() {
        for col in 0..plan.cols() {
            match (Walk::step(&rows, packed, col), Walk::step(&lr, state, col)) {
                (Step::Shift(one), Step::Shift(two)) => {
                    if seen.insert((one, two)) {
                        queue.push_back((one, two));
                    }
                }
                (Step::Reduce { rule, len, nt }, Step::Reduce { rule: by, len: long, nt: of }) => {
                    assert_eq!((rule, len, nt), (by, long, of), "state {state}, column {col}");
                }
                (Step::Accept, Step::Accept) | (Step::Error, Step::Error) => {}
                (by_rows, by_tables) => panic!("state {state}, column {col}: {by_rows:?} against {by_tables:?}"),
            }
        }
        for nt in 0..plan.nonterminals() {
            assert_eq!(Walk::goes(&rows, packed, nt), Walk::goes(&lr, state, nt), "state {state}, nonterminal {nt}");
            if Walk::goes(&rows, packed, nt) {
                let pair = (Walk::goto(&rows, packed, nt), Walk::goto(&lr, state, nt));
                if seen.insert(pair) {
                    queue.push_back(pair);
                }
            }
        }
    }
    let held: HashSet<u32> = seen.iter().map(|pair| pair.1).collect();
    assert_eq!(held.len(), plan.states(), "every state is walked as its rows");
}
