//! Comprehensive verification and differential tests for `parso_core::walk_ir`.

use parso_core::cfg::{Grammar, Sym};
use parso_core::gplan::ParsePlan;
use parso_core::lr::{ExpectedTerm, Lr, RuleId, Term};
use parso_core::tape::Reduction;
use parso_core::walk_ir::{NtKind, SccKind, WalkError, WalkEvent, WalkIr};
use proptest::prelude::*;

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;

fn ex(s: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::Exact(s)
}
fn nt(s: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::NonTerm(s)
}

/// Maps exact terminal names to column IDs (with identity `col_of`).
fn cols_of(plan: &ParsePlan<&'static str, &'static str, &'static str, &'static str>, syms: &[&str]) -> Vec<u32> {
    let eof = plan.eof_col();
    syms.iter()
        .map(|s| {
            (0..eof)
                .find(|&c| matches!(plan.term(c), ExpectedTerm::Term(Term::Exact(t)) if t == *s))
                .unwrap_or_else(|| panic!("unknown terminal {s:?}"))
        })
        .collect()
}

fn identity_col_of(plan: &ParsePlan<&'static str, &'static str, &'static str, &'static str>) -> Vec<u32> {
    (0..=plan.eof_col()).collect()
}

/// Reference LR(1) fold producing `(WalkEvent, Result)` matching `WalkIr::interp`
/// for all non-silent reductions (with optional nesting limit).
fn lr_ref_fold(
    lr: &Lr<&'static str, &'static str, &'static str, &'static str>,
    plan: &ParsePlan<&'static str, &'static str, &'static str, &'static str>,
    nt_kinds: &[NtKind],
    kinds: &[u32],
    nesting: Option<u32>,
) -> (Vec<WalkEvent>, Result<(), WalkError>) {
    let mut tape: Vec<Reduction> = Vec::new();
    let parse_ir = parso_core::ir_walk::ParseIr::of(lr).expect("ParseIr::of");
    let col_of = identity_col_of(plan);
    let syntax_err = parse_ir.walk(kinds, &col_of, &mut tape).err();

    // Fold tape with exact per-NT (began, deep) stacks, matching `semantics.rs`.
    let n_nts = plan.nonterminals().len();
    let mut stacks: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n_nts];
    let mut events: Vec<WalkEvent> = Vec::new();
    for red in tape {
        let r = red.rule.0 as u32;
        if r == 0 {
            continue;
        }
        let end = red.end;
        let lhs = plan.rule_lhs(r);
        let syms = plan.rule_syms(r);
        let mut pos = end;
        let mut deep0 = 0u32;
        for sym in syms.iter().rev() {
            match *sym {
                parso_core::gplan::PlanSym::Term(_) => {
                    pos = pos.saturating_sub(1);
                }
                parso_core::gplan::PlanSym::Nt(b) => {
                    let (began_b, deep_b) = stacks[b as usize].pop().expect("child before parent");
                    pos = began_b;
                    deep0 = deep0.max(deep_b);
                }
            }
        }
        let kind = nt_kinds[lhs as usize];
        let bump = u32::from(kind == NtKind::Rule);
        let deep = match nesting {
            None => deep0,
            Some(limit) => match deep0.checked_add(bump) {
                Some(d) => d,
                None => {
                    return (
                        events,
                        Err(WalkError::Nesting {
                            offset: end.saturating_sub(1) as usize,
                            limit,
                        }),
                    );
                }
            },
        };
        if kind != NtKind::Silent {
            events.push(WalkEvent {
                rule: RuleId(r as u16),
                began: pos,
                end,
                deep,
            });
        }
        if let Some(limit) = nesting
            && deep > limit
        {
            return (
                events,
                Err(WalkError::Nesting {
                    offset: end.saturating_sub(1) as usize,
                    limit,
                }),
            );
        }
        stacks[lhs as usize].push((pos, deep));
    }

    match syntax_err {
        Some(pos) => (events, Err(WalkError::Syntax(pos))),
        None => (events, Ok(())),
    }
}

fn default_kinds(plan: &ParsePlan<&'static str, &'static str, &'static str, &'static str>, silent: &[&str], list: &[&str]) -> Vec<NtKind> {
    plan.nonterminals()
        .iter()
        .map(|name| {
            if silent.contains(name) {
                NtKind::Silent
            } else if list.contains(name) {
                NtKind::List
            } else {
                NtKind::Rule
            }
        })
        .collect()
}

fn build_and_verify(
    g: &G,
    start: &'static str,
    silent: &[&str],
    list: &[&str],
) -> (
    ParsePlan<&'static str, &'static str, &'static str, &'static str>,
    Lr<&'static str, &'static str, &'static str, &'static str>,
    Vec<NtKind>,
    WalkIr,
) {
    let checked = g.checked(&start).unwrap();
    let plan = checked.plan();
    let lr = checked.lr().expect("grammar must be LR(1)");
    let kinds = default_kinds(&plan, silent, list);
    let ir = WalkIr::build(&plan, &lr, &kinds, None).expect("WalkIr::build succeeds");
    ir.verify().expect("WalkIr::verify succeeds");
    (plan, lr, kinds, ir)
}

/// Blocker 1 regression: multi-NT cycle with a nonzero-depth sibling before a
/// fused single-entry cyclic child under `nesting = Some(2)`.
#[test]
fn blocker1_nesting_depth_does_not_leak_across_fused_cycle() {
    let g: G = Grammar::from_prods([
        ("a", "a", Some("wrap"), vec![nt("sib"), nt("b")]),
        ("b", "b", Some("only"), vec![nt("c")]),
        ("c", "c", Some("rec"), vec![ex("("), nt("a"), ex(")")]),
        ("c", "c", Some("leaf"), vec![ex("x")]),
        ("sib", "sib", Some("s"), vec![ex("s")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "a", &[], &[]);
    let col_of = identity_col_of(&plan);

    // `s x`: sib has depth 1; c(leaf) has depth 1; b(only) has depth 2; a(wrap) has depth 3.
    let input = cols_of(&plan, &["s", "x"]);
    for limit in [0, 1, 2, 3, 4] {
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, Some(limit));
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, Some(limit), &mut ir_events).map(|_| ());
        assert_eq!(ir_res, lr_res, "limit={limit}");
        if ir_res.is_ok() {
            assert_eq!(ir_events, lr_events, "limit={limit}");
        }
    }

    // Two-level nested with sibling: `s ( s x )`.
    let input2 = cols_of(&plan, &["s", "(", "s", "x", ")"]);
    for limit in [3, 4, 5, 6, 7] {
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input2, Some(limit));
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input2, &col_of, Some(limit), &mut ir_events).map(|_| ());
        assert_eq!(ir_res, lr_res, "nested limit={limit}");
        if ir_res.is_ok() {
            assert_eq!(ir_events, lr_events, "nested limit={limit}");
        }
    }
}

/// Binary cyclic rule with nonzero-depth sibling before a second cyclic child.
#[test]
fn binary_cycle_preserves_exact_sibling_depth() {
    let g: G = Grammar::from_prods([
        ("t", "t", Some("pair"), vec![ex("("), nt("t"), nt("t"), ex(")")]),
        ("t", "t", Some("leaf"), vec![ex("x")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "t", &[], &[]);
    let col_of = identity_col_of(&plan);

    // `( x ( x x ) )`: true max depth = 3.
    let input = cols_of(&plan, &["(", "x", "(", "x", "x", ")", ")"]);
    for limit in [1, 2, 3, 4] {
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, Some(limit));
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, Some(limit), &mut ir_events).map(|_| ());
        assert_eq!(ir_res, lr_res, "limit={limit}");
        if ir_res.is_ok() {
            assert_eq!(ir_events, lr_events, "limit={limit}");
        }
    }
}

/// Blocker 2 regression: multi-context nullable wrapper MUST refuse invalid
/// follow context BEFORE emitting any semantic events.
#[test]
fn blocker2_multi_context_nullable_wrapper_refuses_without_spurious_events() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("one"), vec![ex("1"), nt("wrap"), ex("p")]),
        ("doc", "doc", Some("two"), vec![ex("2"), nt("wrap"), ex("q")]),
        ("wrap", "wrap", Some("wrap"), vec![nt("inner")]),
        ("inner", "inner", Some("nil"), vec![]),
        ("inner", "inner", Some("x"), vec![ex("x")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &[], &[]);
    let col_of = identity_col_of(&plan);

    // Invalid context: `"1 q"` must refuse at pos 1 with ZERO events emitted!
    let bad = cols_of(&plan, &["1", "q"]);
    let mut events = Vec::new();
    let res = ir.interp(&bad, &col_of, None, &mut events);
    assert_eq!(res, Err(WalkError::Syntax(1)));
    assert!(events.is_empty(), "must emit zero events on invalid follow context, got {events:?}");

    let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &bad, None);
    assert_eq!(lr_res, Err(WalkError::Syntax(1)));
    assert!(lr_events.is_empty());

    // Valid contexts must agree completely.
    for toks in [&["1", "p"][..], &["1", "x", "p"][..], &["2", "q"][..], &["2", "x", "q"][..]] {
        let input = cols_of(&plan, toks);
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, None);
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, None, &mut ir_events).map(|_| ());
        assert_eq!(ir_res, lr_res, "{toks:?}");
        assert_eq!(ir_events, lr_events, "{toks:?}");
    }
}

/// O(1) tail-jump & bounded call depth on an XML-like cyclic grammar with
/// `silent` structural rules (`content`, `after`, `element`, `child`, `tag`).
#[test]
fn silent_tail_jump_uses_constant_frames_on_flat_siblings() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![nt("elem")]),
        ("elem", "elem", Some("elem"), vec![ex("<"), nt("tag")]),
        ("child", "child", Some("child"), vec![ex("("), nt("tag")]),
        ("tag", "tag", Some("tag"), vec![ex("N"), nt("attrs"), nt("close")]),
        ("close", "close", Some("pair"), vec![ex(">"), nt("content"), ex("</"), ex("E"), ex(")")]),
        ("close", "close", Some("empty"), vec![ex("/>")]),
        ("attrs", "attrs", Some("nil"), vec![]),
        ("attrs", "attrs", Some("cons"), vec![ex("K"), ex("="), ex("V"), nt("attrs")]),
        ("content", "content", Some("nil"), vec![]),
        ("content", "content", Some("text"), vec![ex("T"), nt("more"), nt("after")]),
        ("content", "content", Some("markup"), vec![nt("markup"), nt("content")]),
        ("after", "after", Some("nil"), vec![]),
        ("after", "after", Some("markup"), vec![nt("markup"), nt("content")]),
        ("more", "more", Some("nil"), vec![]),
        ("more", "more", Some("text"), vec![ex("T"), nt("more")]),
        ("markup", "markup", Some("elem"), vec![nt("child")]),
        ("markup", "markup", Some("comment"), vec![ex("C")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(
        &g,
        "doc",
        &["content", "after", "elem", "child", "tag", "markup"],
        &["attrs", "more"],
    );
    let col_of = identity_col_of(&plan);

    // Flat self-closing sibling children inside `<r> ... </r>`: frame count
    // must be identical for 100 vs 50,000 siblings (O(1) stack).
    let run_flat = |n_siblings: usize| {
        let mut toks: Vec<&str> = Vec::with_capacity(n_siblings * 3 + 6);
        toks.extend_from_slice(&["<", "N", ">"]);
        for _ in 0..n_siblings {
            toks.extend_from_slice(&["(", "N", "/>"]);
        }
        toks.extend_from_slice(&["</", "E", ")"]);
        let input = cols_of(&plan, &toks);
        let mut events = Vec::new();
        let stats = ir.interp(&input, &col_of, None, &mut events).expect("flat siblings succeed");
        stats
    };
    let stats_100 = run_flat(100);
    let stats_50k = run_flat(50_000);
    assert_eq!(
        stats_50k.max_frames, stats_100.max_frames,
        "expected O(1) frames independent of sibling count: 100={}, 50k={}",
        stats_100.max_frames, stats_50k.max_frames
    );
    assert!(
        stats_50k.max_frames <= 4,
        "expected <= 4 frames on 50,000 flat siblings, got max_frames={}",
        stats_50k.max_frames
    );
    assert!(
        stats_50k.max_call_depth <= plan.nonterminals().len(),
        "expected bounded call depth, got {}",
        stats_50k.max_call_depth
    );

    // 5,000-deep nested elements: call depth MUST stay bounded by grammar size!
    let depth = 5_000usize;
    let mut nested_toks: Vec<&str> = Vec::with_capacity(depth * 6 + 6);
    nested_toks.extend_from_slice(&["<", "N", ">"]);
    for _ in 0..depth {
        nested_toks.extend_from_slice(&["(", "N", ">"]);
    }
    for _ in 0..depth {
        nested_toks.extend_from_slice(&["</", "E", ")"]);
    }
    nested_toks.extend_from_slice(&["</", "E", ")"]);
    let nested_input = cols_of(&plan, &nested_toks);
    let mut events = Vec::new();
    let nested_stats = ir
        .interp(&nested_input, &col_of, None, &mut events)
        .expect("5k nesting succeeds");
    assert!(
        nested_stats.max_call_depth <= plan.nonterminals().len(),
        "expected bounded call depth on 5k nesting, got {}",
        nested_stats.max_call_depth
    );

    // Exact differential agreement with LR on a mixed document (with attributes,
    // comments, text runs, empty and paired elements).
    let sample = [
        "<", "N", "K", "=", "V", "K", "=", "V", ">",
        "T", "T", "T",
        "C",
        "(", "N", "K", "=", "V", "/>",
        "(", "N", ">", "T", "</", "E", ")",
        "</", "E", ")",
    ];
    let sample_input = cols_of(&plan, &sample);
    let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &sample_input, Some(10));
    events.clear();
    let ir_res = ir.interp(&sample_input, &col_of, Some(10), &mut events).map(|_| ());
    assert_eq!(ir_res, lr_res);
    // Filter out `List` (`attrs`, `more`) whose order is intentionally iterative left-to-right.
    let filter_non_list = |evs: &[WalkEvent]| -> Vec<WalkEvent> {
        evs.iter()
            .copied()
            .filter(|e| nt_kinds[plan.rule_lhs(e.rule.0 as u32) as usize] != NtKind::List)
            .collect()
    };
    assert_eq!(filter_non_list(&events), filter_non_list(&lr_events));
}

/// Empty cyclic child closes inline with zero extra continuation frames.
#[test]
fn empty_cyclic_child_pushes_zero_extra_frames() {
    let g: G = Grammar::from_prods([
        ("e", "e", Some("open"), vec![ex("<"), nt("c"), ex(">")]),
        ("c", "c", Some("nil"), vec![]),
        ("c", "c", Some("one"), vec![nt("e"), nt("c")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "e", &["c"], &[]);
    let col_of = identity_col_of(&plan);

    let input = cols_of(&plan, &["<", ">"]);
    let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, None);
    let mut events = Vec::new();
    let stats = ir.interp(&input, &col_of, None, &mut events).unwrap();
    assert_eq!(stats.max_frames, 0, "empty cyclic child `< >` should push 0 frames");
    assert!(lr_res.is_ok());
    assert_eq!(events, lr_events);
}

/// Native `TailLoop` list uses O(1) frames on 20,000 items.
#[test]
fn tail_loop_list_uses_constant_frames() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![nt("list"), ex(";")]),
        ("list", "list", Some("nil"), vec![]),
        ("list", "list", Some("cons"), vec![ex("a"), nt("list")]),
    ])
    .unwrap();
    let (plan, _lr, _nt_kinds, ir) = build_and_verify(&g, "doc", &[], &["list"]);
    let list_idx = plan.nonterminals().iter().position(|n| *n == "list").unwrap();
    assert_eq!(ir.nts[list_idx].scc_kind, SccKind::TailLoop);
    let col_of = identity_col_of(&plan);

    let mut toks = vec!["a"; 20_000];
    toks.push(";");
    let input = cols_of(&plan, &toks);
    let mut events = Vec::new();
    let stats = ir.interp(&input, &col_of, None, &mut events).unwrap();
    assert_eq!(stats.max_frames, 0);
}

/// Linear single-entry chain fusion keeps frame & op counts strictly linear
/// even on a cyclic grammar with 4-way branching.
#[test]
fn linear_fusion_prevents_exponential_frame_explosion() {
    let g: G = Grammar::from_prods([
        ("n", "n", Some("a"), vec![ex("a"), nt("mid"), ex(")")]),
        ("n", "n", Some("b"), vec![ex("b"), nt("mid"), ex(")")]),
        ("n", "n", Some("c"), vec![ex("c"), nt("mid"), ex(")")]),
        ("n", "n", Some("d"), vec![ex("d"), nt("mid"), ex(")")]),
        ("n", "n", Some("x"), vec![ex("x")]),
        ("mid", "mid", Some("m"), vec![nt("n")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "n", &[], &[]);
    assert!(
        ir.frames.len() <= 2 * ir.rules.len(),
        "expected linear frame count, got {} frames for {} rules",
        ir.frames.len(),
        ir.rules.len()
    );
    let col_of = identity_col_of(&plan);
    let input = cols_of(&plan, &["a", "b", "c", "d", "x", ")", ")", ")", ")"]);
    let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, None);
    let mut events = Vec::new();
    let ir_res = ir.interp(&input, &col_of, None, &mut events).map(|_| ());
    assert_eq!(ir_res, lr_res);
    assert_eq!(events, lr_events);
}

/// CollectLoop (`Rule` tail-self-recursion) preserves exact LR right-to-left
/// reduction order and `Lazy` lookahead checks.
#[test]
fn collect_loop_preserves_right_to_left_order() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![nt("items"), ex(".")]),
        ("items", "items", Some("nil"), vec![]),
        ("items", "items", Some("cons"), vec![ex("a"), nt("items")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &[], &[]);
    let items_idx = plan.nonterminals().iter().position(|n| *n == "items").unwrap();
    assert_eq!(ir.nts[items_idx].scc_kind, SccKind::CollectLoop);
    let col_of = identity_col_of(&plan);

    for n in [0, 1, 5] {
        let mut toks = vec!["a"; n];
        toks.push(".");
        let input = cols_of(&plan, &toks);
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, Some(4));
        let mut events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, Some(4), &mut events).map(|_| ());
        assert_eq!(ir_res, lr_res, "n={n}");
        if ir_res.is_ok() {
            assert_eq!(events, lr_events, "n={n}");
        }
    }
}

// Proptest differential fuzzing over a family of LL(1) grammars with cycles,
// nullable wrappers, lists, and silent rules against the LR(1) reference fold.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn differential_fuzz_ll1_grammar_matches_lr_fold(
        ops in proptest::collection::vec(0u8..8, 0..32),
        nesting in proptest::option::of(0u32..16),
    ) {
        // Grammar exercises: Acyclic, CollectLoop, TailLoop(List & Silent),
        // Cyclic, single-entry fusion, nullable wrapper, and multi-context follow.
        let g: G = Grammar::from_prods([
            ("doc", "doc", Some("one"), vec![ex("1"), nt("wrap"), ex("p")]),
            ("doc", "doc", Some("two"), vec![ex("2"), nt("expr"), ex("q")]),
            ("wrap", "wrap", Some("wrap"), vec![nt("opt")]),
            ("opt", "opt", Some("nil"), vec![]),
            ("opt", "opt", Some("some"), vec![ex("x")]),
            ("expr", "expr", Some("paren"), vec![ex("("), nt("list"), ex(")")]),
            ("expr", "expr", Some("atom"), vec![ex("x")]),
            ("list", "list", Some("nil"), vec![]),
            ("list", "list", Some("cons"), vec![nt("expr"), nt("list")]),
        ])
        .unwrap();
        let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &["list"], &[]);
        let col_of = identity_col_of(&plan);

        let vocab = ["1", "2", "x", "(", ")", "p", "q"];
        let toks: Vec<&str> = ops.iter().map(|&b| vocab[(b as usize) % vocab.len()]).collect();
        let input = cols_of(&plan, &toks);

        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, nesting);
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, nesting, &mut ir_events).map(|_| ());
        prop_assert_eq!(ir_res, lr_res);
        if ir_res.is_ok() {
            prop_assert_eq!(ir_events, lr_events);
        } else if matches!(ir_res, Err(WalkError::Syntax(_))) {
            // Exact same non-silent events emitted before syntax refusal!
            prop_assert_eq!(ir_events, lr_events);
        }
    }
}

/// Hybrid grammar: predictive outer (`doc -> stmt*`, cyclic `stmt` with `if`
/// blocks) delegating left-recursive `expr` to a verified `LrSubwalk`.
#[test]
fn hybrid_predictive_outer_with_left_recursive_expr_subwalk() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![nt("stmts")]),
        ("stmts", "stmts", Some("nil"), vec![]),
        ("stmts", "stmts", Some("cons"), vec![nt("stmt"), nt("stmts")]),
        ("stmt", "stmt", Some("let"), vec![ex("let"), ex("x"), ex("="), nt("expr"), ex(";")]),
        ("stmt", "stmt", Some("if"), vec![ex("if"), nt("expr"), ex("{"), nt("stmts"), ex("}")]),
        ("expr", "expr", Some("add"), vec![nt("expr"), ex("+"), nt("term")]),
        ("expr", "expr", Some("term"), vec![nt("term")]),
        ("term", "term", Some("mul"), vec![nt("term"), ex("*"), nt("atom")]),
        ("term", "term", Some("atom"), vec![nt("atom")]),
        ("atom", "atom", Some("paren"), vec![ex("("), nt("expr"), ex(")")]),
        ("atom", "atom", Some("num"), vec![ex("n")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &["stmts"], &[]);
    let nt_kind_of = |name: &str| {
        let idx = plan.nonterminals().iter().position(|n| *n == name).unwrap();
        ir.nts[idx].scc_kind
    };
    assert_eq!(nt_kind_of("doc"), SccKind::Acyclic);
    assert_eq!(nt_kind_of("stmts"), SccKind::Cyclic);
    assert_eq!(nt_kind_of("stmt"), SccKind::Cyclic);
    assert_eq!(nt_kind_of("expr"), SccKind::LrSubwalk);
    assert_eq!(nt_kind_of("term"), SccKind::LrSubwalk);
    assert_eq!(nt_kind_of("atom"), SccKind::LrSubwalk);
    assert_eq!(ir.subwalks.len(), 1);
    let col_of = identity_col_of(&plan);

    let cases: &[&[&str]] = &[
        &[],
        &["let", "x", "=", "n", ";"],
        &["let", "x", "=", "n", "+", "n", "*", "(", "n", "+", "n", ")", ";"],
        &["if", "n", "+", "n", "{", "let", "x", "=", "n", ";", "}"],
        &["if", "n", "{", "if", "n", "*", "n", "{", "let", "x", "=", "n", "+", "n", ";", "}", "}"],
        // Syntax errors inside and outside subwalk.
        &["let", "x", "=", "+", ";"],
        &["let", "x", "=", "n", "+", ";"],
        &["let", "x", "=", "n", "n", ";"],
        &["if", "n", "{", "let", "x", "=", "n"],
        &["}"],
    ];
    let filter_non_list = |evs: &[WalkEvent]| -> Vec<WalkEvent> {
        evs.iter()
            .copied()
            .filter(|e| nt_kinds[plan.rule_lhs(e.rule.0 as u32) as usize] != NtKind::List)
            .collect()
    };
    for &toks in cases {
        let input = cols_of(&plan, toks);
        for limit in [None, Some(2), Some(5), Some(8), Some(20)] {
            let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, limit);
            let mut ir_events = Vec::new();
            let ir_res = ir.interp(&input, &col_of, limit, &mut ir_events).map(|_| ());
            assert_eq!(ir_res, lr_res, "toks={toks:?} limit={limit:?}");
            if ir_res.is_ok() {
                assert_eq!(filter_non_list(&ir_events), filter_non_list(&lr_events), "toks={toks:?} limit={limit:?}");
            }
        }
    }

    // O(1) frame count on 10,000 flat statements.
    let run_flat = |n: usize| {
        let mut toks = Vec::with_capacity(n * 5);
        for _ in 0..n {
            toks.extend_from_slice(&["let", "x", "=", "n", ";"]);
        }
        let input = cols_of(&plan, &toks);
        let mut events = Vec::new();
        ir.interp(&input, &col_of, None, &mut events).expect("flat hybrid succeeds")
    };
    let s100 = run_flat(100);
    let s10k = run_flat(10_000);
    assert_eq!(s10k.max_frames, s100.max_frames);
    assert!(s10k.max_call_depth <= plan.nonterminals().len());

    // Bounded call depth on deeply nested `if` blocks.
    let depth = 1_000usize;
    let mut deep_toks = Vec::with_capacity(depth * 4 + 5);
    for _ in 0..depth {
        deep_toks.extend_from_slice(&["if", "n", "{"]);
    }
    deep_toks.extend_from_slice(&["let", "x", "=", "n", ";"]);
    for _ in 0..depth {
        deep_toks.push("}");
    }
    let deep_input = cols_of(&plan, &deep_toks);
    let mut events = Vec::new();
    let deep_stats = ir.interp(&deep_input, &col_of, None, &mut events).expect("deep hybrid succeeds");
    assert!(deep_stats.max_call_depth <= plan.nonterminals().len());
}

/// Multi-context nullable `LrSubwalk` must refuse invalid caller follow
/// contexts BEFORE emitting any semantic events.
#[test]
fn hybrid_multi_context_nullable_subwalk_refuses_without_spurious_events() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("one"), vec![ex("1"), nt("e"), ex("p")]),
        ("doc", "doc", Some("two"), vec![ex("2"), nt("e"), ex("q")]),
        ("e", "e", Some("nil"), vec![]),
        ("e", "e", Some("more"), vec![nt("e"), ex("x")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &[], &[]);
    let doc_idx = plan.nonterminals().iter().position(|n| *n == "doc").unwrap();
    let e_idx = plan.nonterminals().iter().position(|n| *n == "e").unwrap();
    assert_eq!(ir.nts[doc_idx].scc_kind, SccKind::Acyclic);
    assert_eq!(ir.nts[e_idx].scc_kind, SccKind::LrSubwalk);
    let col_of = identity_col_of(&plan);

    // Invalid context: `"1 q"` refuses at pos 1 with ZERO events.
    let bad = cols_of(&plan, &["1", "q"]);
    let mut events = Vec::new();
    assert_eq!(ir.interp(&bad, &col_of, None, &mut events), Err(WalkError::Syntax(1)));
    assert!(events.is_empty(), "expected zero events on invalid follow, got {events:?}");

    // `"1 x q"` refuses at pos 2.
    let bad2 = cols_of(&plan, &["1", "x", "q"]);
    events.clear();
    assert_eq!(ir.interp(&bad2, &col_of, None, &mut events), Err(WalkError::Syntax(2)));

    // Valid contexts match LR completely.
    for toks in [
        &["1", "p"][..],
        &["1", "x", "x", "p"][..],
        &["2", "q"][..],
        &["2", "x", "q"][..],
    ] {
        let input = cols_of(&plan, toks);
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, None);
        events.clear();
        let ir_res = ir.interp(&input, &col_of, None, &mut events).map(|_| ());
        assert_eq!(ir_res, lr_res, "{toks:?}");
        assert_eq!(events, lr_events, "{toks:?}");
    }
}

/// A left-recursive root grammar runs directly via `WalkIr::interp` and
/// matches the LR(1) reference fold on valid, syntax-error, and nesting cases.
#[test]
fn root_lr_subwalk_interp_agrees_with_lr() {
    let g: G = Grammar::from_prods([
        ("e", "e", Some("add"), vec![nt("e"), ex("+"), ex("n")]),
        ("e", "e", Some("num"), vec![ex("n")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "e", &[], &[]);
    assert_eq!(ir.nts[ir.start as usize].scc_kind, SccKind::LrSubwalk);
    assert_eq!(ir.subwalks.len(), 1);
    let col_of = identity_col_of(&plan);

    for toks in [&["n"][..], &["n", "+", "n", "+", "n"][..], &["n", "+"][..], &["+"][..]] {
        let input = cols_of(&plan, toks);
        for limit in [None, Some(1), Some(2), Some(5)] {
            let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, limit);
            let mut ir_events = Vec::new();
            let ir_res = ir.interp(&input, &col_of, limit, &mut ir_events).map(|_| ());
            assert_eq!(ir_res, lr_res, "{toks:?} limit={limit:?}");
            if ir_res.is_ok() {
                assert_eq!(ir_events, lr_events, "{toks:?} limit={limit:?}");
            }
        }
    }
}

/// FIRST/FIRST conflict in a child NT stays isolated in an `LrSubwalk`.
#[test]
fn hybrid_first_first_conflict_subwalk() {
    let g: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![nt("items")]),
        ("items", "items", Some("nil"), vec![]),
        ("items", "items", Some("cons"), vec![nt("item"), nt("items")]),
        ("item", "item", Some("item"), vec![ex("a"), nt("sub"), ex(";")]),
        ("sub", "sub", Some("xy"), vec![ex("x"), ex("y")]),
        ("sub", "sub", Some("xz"), vec![ex("x"), ex("z")]),
    ])
    .unwrap();
    let (plan, lr, nt_kinds, ir) = build_and_verify(&g, "doc", &[], &["items"]);
    let sub_idx = plan.nonterminals().iter().position(|n| *n == "sub").unwrap();
    let item_idx = plan.nonterminals().iter().position(|n| *n == "item").unwrap();
    assert_eq!(ir.nts[item_idx].scc_kind, SccKind::Acyclic);
    assert_eq!(ir.nts[sub_idx].scc_kind, SccKind::LrSubwalk);
    let col_of = identity_col_of(&plan);

    for toks in [
        &[][..],
        &["a", "x", "y", ";", "a", "x", "z", ";"][..],
        &["a", "x", "x", ";"][..],
        &["a", "y", ";"][..],
    ] {
        let input = cols_of(&plan, toks);
        let (lr_events, lr_res) = lr_ref_fold(&lr, &plan, &nt_kinds, &input, None);
        let mut ir_events = Vec::new();
        let ir_res = ir.interp(&input, &col_of, None, &mut ir_events).map(|_| ());
        assert_eq!(ir_res, lr_res, "{toks:?}");
        if ir_res.is_ok() {
            let filter_non_list = |evs: &[WalkEvent]| -> Vec<WalkEvent> {
                evs.iter()
                    .copied()
                    .filter(|e| nt_kinds[plan.rule_lhs(e.rule.0 as u32) as usize] != NtKind::List)
                    .collect()
            };
            assert_eq!(filter_non_list(&ir_events), filter_non_list(&lr_events), "{toks:?}");
        }
    }
}

/// `WalkIr::build_without_units` must strip matching unit rules on both root
/// and non-root `LrSubwalk`s without panicking in `WalkIr::interp`.
#[test]
fn build_without_units_root_and_non_root_subwalks() {
    // Root left-recursive subwalk with a unit rule `e -> atom`.
    let g_root: G = Grammar::from_prods([
        ("e", "e", Some("add"), vec![nt("e"), ex("+"), nt("atom")]),
        ("e", "e", Some("one"), vec![nt("atom")]),
        ("atom", "atom", Some("num"), vec![ex("n")]),
    ])
    .unwrap();
    let checked = g_root.checked(&"e").expect("checked");
    let plan = checked.plan();
    let lr = checked.lr().expect("lr");
    let nt_kinds = default_kinds(&plan, &[], &[]);
    let ir = WalkIr::build_without_units(&plan, &lr, &nt_kinds, None, |pr| pr.is_some_and(|p| *p == "one"))
        .expect("build_without_units root");
    ir.verify().expect("verify root");
    let col_of = identity_col_of(&plan);
    let input = cols_of(&plan, &["n", "+", "n"]);
    let mut events = Vec::new();
    ir.interp(&input, &col_of, None, &mut events).expect("interp root");
    assert!(
        events.iter().all(|e| plan.rule_prod(e.rule.0 as u32) != Some(&"one")),
        "unit rule `one` should be stripped: {events:?}"
    );

    // Non-root `LrSubwalk` with a unit rule `sub -> atom` wrapped inside an acyclic outer rule.
    let g_nested: G = Grammar::from_prods([
        ("doc", "doc", Some("doc"), vec![ex("("), nt("sub"), ex(")")]),
        ("sub", "sub", Some("add"), vec![nt("sub"), ex("+"), nt("atom")]),
        ("sub", "sub", Some("one"), vec![nt("atom")]),
        ("atom", "atom", Some("num"), vec![ex("n")]),
    ])
    .unwrap();
    let checked = g_nested.checked(&"doc").expect("checked");
    let plan = checked.plan();
    let lr = checked.lr().expect("lr");
    let nt_kinds = default_kinds(&plan, &[], &[]);
    let ir = WalkIr::build_without_units(&plan, &lr, &nt_kinds, None, |pr| pr.is_some_and(|p| *p == "one"))
        .expect("build_without_units nested");
    ir.verify().expect("verify nested");
    let col_of = identity_col_of(&plan);
    let input = cols_of(&plan, &["(", "n", "+", "n", ")"]);
    let mut events = Vec::new();
    ir.interp(&input, &col_of, None, &mut events).expect("interp nested");
    assert!(
        events.iter().all(|e| plan.rule_prod(e.rule.0 as u32) != Some(&"one")),
        "unit rule `one` should be stripped: {events:?}"
    );
    assert!(
        events.iter().any(|e| plan.rule_prod(e.rule.0 as u32) == Some(&"doc")),
        "outer `doc` should reduce: {events:?}"
    );
}
