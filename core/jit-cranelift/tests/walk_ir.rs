//! Differential and safety tests for the Cranelift `WalkIr` JIT backend.
//!
//! Exercises all five `SccKind`s (`Acyclic`, `TailLoop`, `CollectLoop`,
//! `Cyclic`, and `LrSubwalk`), leaf-inlined & empty-child `PushFrame` fast
//! paths, multi-context nullable follow sets (`FollowRef::Static` & `Union`),
//! empty-only start rules, multi-rule `CollectLoop`, wide alphabets
//! (`num_kinds + 2 > 64`), corrupted `WalkIr` rejection, deep nesting off the
//! Rust stack, and concurrent compilation/execution.

#![cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]

use parso_core::cfg::{Grammar, Sym};
use parso_core::gplan::ParsePlan;
use parso_core::ir_walk::{Backend, Interp, ParseIr};
use parso_core::lr::{ExpectedTerm, Lr, Term};
use parso_core::tape::Reduction;
use parso_core::walk_ir::{NtKind, SccKind, WalkEvent, WalkIr};
use parso_dsl::handle::Handle;
use parso_dsl::text;
use parso_jit_cranelift::Cranelift;
use std::sync::Arc;

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;

fn ex(s: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::Exact(s)
}

fn nt(s: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::NonTerm(s)
}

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

fn check_walk_ir_vs_interp(
    plan: &ParsePlan<&'static str, &'static str, &'static str, &'static str>,
    lr: &Lr<&'static str, &'static str, &'static str, &'static str>,
    wir: &WalkIr,
    col_of: &[u32],
    inputs: &[Vec<u32>],
    check_tape_against_parse_ir: bool,
) {
    let pir = ParseIr::of(lr).expect("ParseIr::of");
    let jit = Cranelift::new().walk_structured(wir, &pir, col_of).expect("jit compiles");
    let checked = Cranelift::checked().walk_structured(wir, &pir, col_of).expect("checked compiles");
    let interp = Interp.walk(&pir, col_of).expect("interp");
    let _ = plan;

    for input in inputs {
        let mut t_jit = Vec::new();
        let mut t_chk = Vec::new();
        let mut t_ref = Vec::new();
        let r_jit = jit.walk(input, &mut t_jit);
        let r_chk = checked.walk(input, &mut t_chk);
        let r_ref = interp.walk(input, &mut t_ref);
        assert_eq!(r_jit, r_ref, "jit result mismatch for {input:?}");
        assert_eq!(r_chk, r_ref, "checked result mismatch for {input:?}");
        if check_tape_against_parse_ir && r_ref.is_ok() {
            assert_eq!(t_jit, t_ref, "jit tape mismatch for {input:?}");
            assert_eq!(t_chk, t_ref, "checked tape mismatch for {input:?}");
        }
        assert_eq!(jit.stack(input), interp.stack(input), "stack mismatch for {input:?}");
    }
}

/// JSON grammar via `Handle`: exercises `Cyclic` + leaf-inlined `PushFrame`,
/// empty children (`members`/`elements`), deep nesting, and damage at every token.
#[test]
fn json_predictive_deep_and_damaged() {
    let src = r#"json {
        ws = [' ' '\n' '\r' '\t'];
        Str = '"' [^'"']* '"';
        Num = ['0'..='9']+;
        start value;
        rule value {
            "{" members "}" = "object",
            "[" elements "]" = "array",
            Str = "str",
            Num = "num",
            "true" = "true",
            "false" = "false",
            "null" = "null",
        }
        rule members { = "nil", pair members_rest = "cons" }
        rule members_rest { = "nil", "," pair members_rest = "more" }
        rule pair { Str ":" value = "pair" }
        rule elements { = "nil", value elements_rest = "cons" }
        rule elements_rest { = "nil", "," value elements_rest = "more" }
    }"#;
    let parser = text::parser(src).unwrap();
    let interp = Handle::build(&parser).unwrap();
    let jit = interp.with_backend(Arc::new(Cranelift::new()));
    let checked = interp.with_backend(Arc::new(Cranelift::checked()));
    assert_eq!((jit.declined(), checked.declined()), (None, None));

    let deep_arr = format!("{}42{}", "[".repeat(4_000), "]".repeat(4_000));
    let wide_obj = format!("{{{}}}", (0..2_000).map(|i| format!("\"k{i}\":{i}")).collect::<Vec<_>>().join(","));
    let samples = [
        "null",
        "true",
        "false",
        "0",
        "\"hello\"",
        "[]",
        "{}",
        "[1,2,3,true,false,null,\"a\",{},[]]",
        r#"{"a":1,"b":[2,{"c":null}],"d":true}"#,
        deep_arr.as_str(),
        wide_obj.as_str(),
        "",
        "[1,]",
        "{\"a\":}",
        "[1 2]",
        "{\"a\":1,}",
        "[[1]",
    ];
    for doc in samples {
        let want = interp.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message()));
        assert_eq!(jit.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message())), want, "{doc:.40}");
        assert_eq!(checked.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message())), want, "{doc:.40}");
    }

    // Damage every token of a compound JSON document.
    let doc = r#"{"users":[{"id":1,"ok":true},{"id":2,"ok":false,"x":null}],"n":[1,2,3]}"#;
    let kinds = interp.lex(doc).unwrap().kinds;
    let stray = interp.kinds().len() as u32 + 1;
    for at in 0..kinds.len() {
        for damaged in [
            [&kinds[..at], &kinds[at + 1..]].concat(),
            [&kinds[..=at], &kinds[at..]].concat(),
            [&kinds[..at], &[stray], &kinds[at + 1..]].concat(),
        ] {
            let (mut w, mut j, mut c) = (Vec::new(), Vec::new(), Vec::new());
            let rw = interp.parse_kinds(&damaged, &mut w);
            assert_eq!(jit.parse_kinds(&damaged, &mut j), rw);
            assert_eq!(checked.parse_kinds(&damaged, &mut c), rw);
            if rw.is_ok() {
                assert_eq!(j, w);
                assert_eq!(c, w);
            }
        }
    }
}

/// Hybrid grammar: predictive outer (`prog` -> `stmt` list) delegating to a
/// left-recursive, precedence-tiered `LrSubwalk` (`expr`).
#[test]
fn hybrid_predictive_outer_with_lr_subwalk() {
    let src = r#"lang {
        ws = [' ' '\n'];
        Num = ['0'..='9']+;
        Id = ['a'..='z']+;
        start prog;
        rule prog { stmts = "prog" }
        rule stmts { = "nil", stmt stmts = "cons" }
        rule stmt { Id "=" expr ";" = "assign", "return" expr ";" = "ret" }
        rule expr {
            left { expr "+" expr = "add" }
            left { expr "*" expr = "mul" }
            Num = "num",
            Id = "id",
            "(" expr ")" = "paren",
        }
    }"#;
    let parser = text::parser(src).unwrap();
    let interp = Handle::build(&parser).unwrap();
    let jit = interp.with_backend(Arc::new(Cranelift::new()));
    let checked = interp.with_backend(Arc::new(Cranelift::checked()));
    assert_eq!((jit.declined(), checked.declined()), (None, None));

    let long_prog = (0..500).map(|i| format!("x = {i} + 1 * (2 + 3);")).collect::<Vec<_>>().join(" ");
    let deep_expr = format!("return {}1{};", "(".repeat(1_000), ")".repeat(1_000));
    let docs = [
        "",
        "x = 1;",
        "x = 1 + 2 * 3; return (x + 4) * 5;",
        long_prog.as_str(),
        deep_expr.as_str(),
        "x = 1 + ;",
        "return ();",
        "x = 1",
    ];
    for doc in docs {
        let want = interp.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message()));
        assert_eq!(jit.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message())), want, "{doc:.40}");
        assert_eq!(checked.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| (e.offset(), e.message())), want, "{doc:.40}");
    }
}

/// Empty-only start rule.
#[test]
fn empty_only_start_rule() {
    let g: G = Grammar::from_prods([("s", "s", Some("empty"), vec![])]).unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let inputs = vec![vec![], vec![0], vec![99]];
    check_walk_ir_vs_interp(&plan, &lr, &wir, &col_of, &inputs, true);
}

/// Multi-context nullable nonterminal (`FollowRef::Static` & `FollowRef::Union`)
/// plus non-empty `nullable_rule`.
#[test]
fn multi_context_nullable_and_nullable_rule() {
    // s -> opt ";" | "[" opt "]" | "(" opt ")"
    // opt -> a b        (non-empty nullable_rule: both `a` and `b` are nullable)
    // a -> "a" | ε
    // b -> "b" | ε
    let g: G = Grammar::from_prods([
        ("s", "s", Some("semi"), vec![nt("opt"), ex(";")]),
        ("s", "s", Some("brack"), vec![ex("["), nt("opt"), ex("]")]),
        ("s", "s", Some("paren"), vec![ex("("), nt("opt"), ex(")")]),
        ("opt", "opt", Some("ab"), vec![nt("a"), nt("b")]),
        ("a", "a", Some("a1"), vec![ex("a")]),
        ("a", "a", Some("a0"), vec![]),
        ("b", "b", Some("b1"), vec![ex("b")]),
        ("b", "b", Some("b0"), vec![]),
    ])
    .unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();

    let alphabet = [";", "[", "]", "(", ")", "a", "b"];
    let mut inputs = Vec::new();
    for len in 0..=4u32 {
        for mut code in 0..alphabet.len().pow(len) {
            let mut seq = Vec::new();
            for _ in 0..len {
                seq.push(alphabet[code % alphabet.len()]);
                code /= alphabet.len();
            }
            inputs.push(cols_of(&plan, &seq));
        }
    }
    check_walk_ir_vs_interp(&plan, &lr, &wir, &col_of, &inputs, true);
}

/// Multi-rule `CollectLoop` (2+ self-tail rules pushing rule IDs onto stack).
#[test]
fn multi_rule_collect_loop() {
    let g: G = Grammar::from_prods([
        ("list", "list", Some("end"), vec![ex(".")]),
        ("list", "list", Some("a"), vec![ex("a"), nt("list")]),
        ("list", "list", Some("b"), vec![ex("b"), nt("list")]),
        ("list", "list", Some("c"), vec![ex("c"), ex("x"), nt("list")]),
    ])
    .unwrap();
    let checked_g = g.checked(&"list").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    assert_eq!(wir.nts[wir.start as usize].scc_kind, SccKind::CollectLoop);

    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let mut long = vec!["a", "b", "c", "x"].repeat(500);
    long.push(".");
    let inputs = vec![
        cols_of(&plan, &["."]),
        cols_of(&plan, &["a", "."]),
        cols_of(&plan, &["b", "a", "c", "x", "."]),
        cols_of(&plan, &["a", "b", "c"]),
        cols_of(&plan, &["c", "a", "."]),
        cols_of(&plan, &long),
    ];
    check_walk_ir_vs_interp(&plan, &lr, &wir, &col_of, &inputs, true);
}

/// Direct `WalkIr` test covering `TailLoop` (`NtKind::List`) and `Cyclic`
/// O(1) `TailJump` (`NtKind::Silent`), checked against `WalkIr::interp` events.
#[test]
fn tail_loop_and_silent_tail_jump() {
    // s -> items
    // items (List, TailLoop) -> "x" items | ε
    // cyc (Silent, Cyclic) -> "a" cyc | "b" cyc2 | "."
    // cyc2 (Silent, Cyclic) -> "c" cyc | ε
    let g: G = Grammar::from_prods([
        ("s", "s", Some("s"), vec![nt("items"), nt("cyc")]),
        ("items", "items", Some("cons"), vec![ex("x"), nt("items")]),
        ("items", "items", Some("nil"), vec![]),
        ("cyc", "cyc", Some("ca"), vec![ex("a"), nt("cyc")]),
        ("cyc", "cyc", Some("cb"), vec![ex("b"), nt("cyc2")]),
        ("cyc", "cyc", Some("cd"), vec![ex(".")]),
        ("cyc2", "cyc2", Some("c2c"), vec![ex("c"), nt("cyc")]),
        ("cyc2", "cyc2", Some("c2e"), vec![]),
    ])
    .unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds: Vec<NtKind> = plan
        .nonterminals()
        .iter()
        .map(|name| match *name {
            "items" => NtKind::List,
            "cyc" | "cyc2" => NtKind::Silent,
            _ => NtKind::Rule,
        })
        .collect();
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let pir = ParseIr::of(&lr).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::new().walk_structured(&wir, &pir, &col_of).unwrap();

    let mut deep = vec!["x"; 1_000];
    deep.extend(vec!["a"; 1_000]);
    deep.extend(["b", "c", "b", "c", "."]);
    let inputs = [
        cols_of(&plan, &["."]),
        cols_of(&plan, &["x", "x", "b"]),
        cols_of(&plan, &["x", "b", "c", "."]),
        cols_of(&plan, &deep),
        vec![plan.eof_col() + 5],
    ];
    for input in inputs {
        let mut events: Vec<WalkEvent> = Vec::new();
        let ref_res = wir.interp(&input, &col_of, None, &mut events);
        let mut tape: Vec<Reduction> = Vec::new();
        let jit_res = jit.walk(&input, &mut tape);
        assert_eq!(jit_res.is_ok(), ref_res.is_ok(), "{input:?}");
        if ref_res.is_ok() {
            let want_rules: Vec<_> = events.iter().map(|e| e.rule).collect();
            let got_rules: Vec<_> = tape.iter().map(|r| r.rule).collect();
            assert_eq!(got_rules, want_rules, "non-silent rules mismatch for {input:?}");
        }
    }
}

/// Hybrid nullable `LrSubwalk` called from predictive outer rule.
#[test]
fn hybrid_nullable_lr_subwalk() {
    // s -> "[" sub "]" | "(" sub ")"
    // sub -> sub "x" | ε    (left-recursive AND nullable -> LrSubwalk)
    let g: G = Grammar::from_prods([
        ("s", "s", Some("brack"), vec![ex("["), nt("sub"), ex("]")]),
        ("s", "s", Some("paren"), vec![ex("("), nt("sub"), ex(")")]),
        ("sub", "sub", Some("more"), vec![nt("sub"), ex("x")]),
        ("sub", "sub", Some("empty"), vec![]),
    ])
    .unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let inputs = vec![
        cols_of(&plan, &["[", "]"]),
        cols_of(&plan, &["(", ")"]),
        cols_of(&plan, &["[", "x", "x", "]"]),
        cols_of(&plan, &["(", "x", ")"]),
        cols_of(&plan, &["[", ")"]),
        cols_of(&plan, &["[", "x", ")"]),
        cols_of(&plan, &[]),
    ];
    check_walk_ir_vs_interp(&plan, &lr, &wir, &col_of, &inputs, true);
}

/// Wide alphabet with > 64 token kinds (`kind_words >= 2`) exercising multi-word
/// bitmasks and dynamic `FollowRef::Union` save/restore on `PushFrame`.
#[test]
fn wide_alphabet_multi_word_masks() {
    let mut prods: Vec<(&'static str, &'static str, Option<&'static str>, Vec<Sym<&'static str, &'static str, &'static str>>)> =
        Vec::new();
    let names: Vec<&'static str> = (0..70).map(|i| Box::leak(format!("t{i}").into_boxed_str()) as &'static str).collect();
    prods.push(("s", "s", Some("wrap"), vec![ex("("), nt("seq"), ex(")")]));
    prods.push(("s", "s", Some("alt"), vec![ex("["), nt("seq"), ex("]")]));
    prods.push(("seq", "seq", Some("empty"), vec![]));
    for &name in &names {
        prods.push(("seq", "seq", Some(name), vec![ex(name), nt("seq")]));
    }
    let g: G = Grammar::from_prods(prods).unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    assert!(plan.eof_col() >= 70);
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let mut long = vec!["("];
    long.extend(names.iter().copied());
    long.push(")");
    let inputs = vec![
        cols_of(&plan, &["(", ")"]),
        cols_of(&plan, &["[", "]"]),
        cols_of(&plan, &["(", "t0", "t63", "t64", "t69", ")"]),
        cols_of(&plan, &["[", "t68", "t1", "]"]),
        cols_of(&plan, &long),
        cols_of(&plan, &["(", "t69", "]"]),
    ];
    check_walk_ir_vs_interp(&plan, &lr, &wir, &col_of, &inputs, true);
}

/// Corrupted `WalkIr` is cleanly rejected with `Err(Declined)`.
#[test]
fn invalid_walk_ir_is_declined() {
    let g: G = Grammar::from_prods([("s", "s", Some("a"), vec![ex("a")])]).unwrap();
    let checked_g = g.checked(&"s").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let mut bad = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let pir = ParseIr::of(&lr).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    bad.start = u32::MAX;
    assert!(Cranelift::new().walk_structured(&bad, &pir, &col_of).is_err());
}

/// Concurrent compilation, execution, and drop across threads.
#[test]
fn concurrent_walk_ir_compile_and_run() {
    let src = r#"calc {
        ws = [' '];
        Num = ['0'..='9']+;
        start prog;
        rule prog { = "nil", expr ";" prog = "cons" }
        rule expr {
            left { expr "+" expr = "add" }
            Num = "num",
            "(" expr ")" = "paren",
        }
    }"#;
    let parser = text::parser(src).unwrap();
    let interp = Handle::build(&parser).unwrap();
    let shared = interp.with_backend(Arc::new(Cranelift::new()));
    let inputs = ["", "1;", "1 + (2 + 3); 4;", "1 + ;"];
    let want: Vec<_> = inputs.iter().map(|s| interp.parse(s).map(|t| t.tape().to_vec()).map_err(|e| e.offset())).collect();
    std::thread::scope(|scope| {
        for tid in 0..8 {
            let (parser, shared, inputs, want) = (&parser, &shared, &inputs, &want);
            scope.spawn(move || {
                for _ in 0..100 {
                    let own;
                    let h = if tid % 2 == 0 {
                        own = Handle::build(parser).unwrap().with_backend(Arc::new(Cranelift::new()));
                        &own
                    } else {
                        shared
                    };
                    for (doc, w) in inputs.iter().zip(want) {
                        assert_eq!(&h.parse(doc).map(|t| t.tape().to_vec()).map_err(|e| e.offset()), w);
                    }
                }
            });
        }
    });
}

/// Randomized differential test across all five `SccKind`s (`Acyclic`,
/// `TailLoop`, `CollectLoop`, `Cyclic` with chain fusion + nullable follow
/// union, and `LrSubwalk` precedence expressions inside nested records/lists).
/// Compares `WalkIr::interp`, verified `ParseIr` (`Interp`), `Cranelift::new`,
/// and `Cranelift::checked` on 300+ valid, truncated, mutated, and deep inputs.
#[test]
fn differential_multi_scc_walk_ir_vs_parse_ir_and_jit() {
    let g: G = Grammar::from_prods([
        // Acyclic root delegating to cyclic `node`
        ("root", "root", Some("doc"), vec![nt("node")]),
        // Cyclic mutual recursion with single-entry chain fusion (`box` -> `inner`)
        ("node", "node", Some("box"), vec![ex("{"), nt("inner"), ex("}")]),
        ("node", "node", Some("arr"), vec![ex("["), nt("items"), ex("]")]),
        ("node", "node", Some("expr"), vec![nt("expr")]),
        // Single-prod cyclic chain containing nullable `opt` before `}`
        ("inner", "inner", Some("inner"), vec![nt("pair"), nt("opt_semi"), nt("node")]),
        ("pair", "pair", Some("pair"), vec![ex("k"), ex("=")]),
        ("opt_semi", "opt_semi", Some("none"), vec![]),
        ("opt_semi", "opt_semi", Some("semi"), vec![ex(";")]),
        // CollectLoop / TailLoop list of nodes
        ("items", "items", Some("empty"), vec![]),
        ("items", "items", Some("cons"), vec![nt("node"), nt("items_tail")]),
        ("items_tail", "items_tail", Some("end"), vec![]),
        ("items_tail", "items_tail", Some("more"), vec![ex(","), nt("node"), nt("items_tail")]),
        // Left-recursive LrSubwalk precedence expression
        ("expr", "expr", Some("add"), vec![nt("expr"), ex("+"), nt("term")]),
        ("expr", "expr", Some("base"), vec![nt("term")]),
        ("term", "term", Some("mul"), vec![nt("term"), ex("*"), nt("atom")]),
        ("term", "term", Some("tbase"), vec![nt("atom")]),
        ("atom", "atom", Some("num"), vec![ex("n")]),
        ("atom", "atom", Some("paren"), vec![ex("("), nt("expr"), ex(")")]),
    ])
    .unwrap();
    let checked_g = g.checked(&"root").unwrap();
    let plan = checked_g.plan();
    let lr = Lr::try_compile(&checked_g).unwrap();
    let nt_kinds: Vec<NtKind> = plan
        .nonterminals()
        .iter()
        .map(|name| match *name {
            "items" | "items_tail" => NtKind::List,
            _ => NtKind::Rule,
        })
        .collect();
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).expect("WalkIr::build");
    assert_eq!(wir.verify(), Ok(()));
    let kinds: Vec<SccKind> = wir.nts.iter().map(|n| n.scc_kind).collect();
    assert!(kinds.contains(&SccKind::Acyclic), "expected Acyclic: {kinds:?}");
    assert!(kinds.contains(&SccKind::Cyclic), "expected Cyclic: {kinds:?}");
    assert!(kinds.contains(&SccKind::LrSubwalk), "expected LrSubwalk: {kinds:?}");

    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let pir = ParseIr::of(&lr).expect("ParseIr::of");
    let jit = Cranelift::new().walk_structured(&wir, &pir, &col_of).expect("jit");
    let jit_chk = Cranelift::checked().walk_structured(&wir, &pir, &col_of).expect("checked");
    let ref_interp = Interp.walk(&pir, &col_of).expect("interp");

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }
    fn gen_expr(rng: &mut Rng, depth: usize, out: &mut Vec<&'static str>) {
        let terms = 1 + rng.below(3);
        for t in 0..terms {
            if t > 0 {
                out.push("+");
            }
            let factors = 1 + rng.below(2);
            for f in 0..factors {
                if f > 0 {
                    out.push("*");
                }
                if depth > 0 && rng.below(4) == 0 {
                    out.push("(");
                    gen_expr(rng, depth - 1, out);
                    out.push(")");
                } else {
                    out.push("n");
                }
            }
        }
    }
    fn gen_node(rng: &mut Rng, depth: usize, out: &mut Vec<&'static str>) {
        if depth == 0 {
            gen_expr(rng, 1, out);
            return;
        }
        match rng.below(3) {
            0 => {
                out.push("{");
                out.push("k");
                out.push("=");
                if rng.below(2) == 0 {
                    out.push(";");
                }
                gen_node(rng, depth - 1, out);
                out.push("}");
            }
            1 => {
                out.push("[");
                let count = rng.below(4);
                for i in 0..count {
                    if i > 0 {
                        out.push(",");
                    }
                    gen_node(rng, depth - 1, out);
                }
                out.push("]");
            }
            _ => gen_expr(rng, depth.min(2), out),
        }
    }

    let alphabet = ["{", "}", "[", "]", "k", "=", ";", ",", "+", "*", "n", "(", ")"];
    let mut rng = Rng(0xD1FF_E4E4_71A1_BEEF);
    let mut inputs: Vec<Vec<u32>> = Vec::with_capacity(320);

    // 160 valid nested inputs + 80 truncated + 80 mutated
    for i in 0..160 {
        let mut syms = Vec::new();
        gen_node(&mut rng, 1 + (i % 5), &mut syms);
        let tok = cols_of(&plan, &syms);
        inputs.push(tok.clone());
        if i % 2 == 0 {
            let cut = rng.below(tok.len().max(1));
            inputs.push(tok[..cut].to_vec());
        } else {
            let mut mut_tok = tok;
            if !mut_tok.is_empty() {
                let pos = rng.below(mut_tok.len());
                mut_tok[pos] = cols_of(&plan, &[alphabet[rng.below(alphabet.len())]])[0];
            }
            inputs.push(mut_tok);
        }
    }

    // Plus one deep nesting case (500 levels of `{k= ... }`).
    let mut deep = Vec::new();
    for _ in 0..500 {
        deep.extend(["{", "k", "="]);
    }
    deep.push("n");
    for _ in 0..500 {
        deep.push("}");
    }
    inputs.push(cols_of(&plan, &deep));

    for input in &inputs {
        let mut walk_events = Vec::new();
        let r_walk = wir.interp(input, &col_of, None, &mut walk_events);
        let mut t_ref = Vec::new();
        let mut t_jit = Vec::new();
        let mut t_chk = Vec::new();
        let r_ref = ref_interp.walk(input, &mut t_ref);
        let r_jit = jit.walk(input, &mut t_jit);
        let r_chk = jit_chk.walk(input, &mut t_chk);

        assert_eq!(r_walk.is_ok(), r_ref.is_ok(), "WalkIr::interp vs ParseIr mismatch for {input:?}");
        assert_eq!(r_jit, r_ref, "jit result mismatch for {input:?}");
        assert_eq!(r_chk, r_ref, "checked result mismatch for {input:?}");
        if r_ref.is_ok() {
            let walk_rules: Vec<_> = walk_events.iter().map(|e| e.rule).collect();
            let ref_rules: Vec<_> = t_ref.iter().map(|r| r.rule).collect();
            assert_eq!(walk_rules, ref_rules, "WalkIr::interp vs ParseIr rule order mismatch for {input:?}");
            assert_eq!(t_jit, t_ref, "jit tape mismatch for {input:?}");
            assert_eq!(t_chk, t_ref, "checked tape mismatch for {input:?}");
        }
        assert_eq!(jit.stack(input), ref_interp.stack(input), "stack mismatch for {input:?}");
    }
}

/// An empty-only child NT (`Op::EmptyChild`) when `any_dynamic_follow == false`
/// must compile cleanly without indexing an empty `cur_follow` slice.
#[test]
fn empty_only_child_without_dynamic_follow_compiles_and_matches() {
    let g: G = Grammar::from_prods([
        ("s", "s", Some("wrap"), vec![ex("("), nt("opt"), ex(")")]),
        ("opt", "opt", Some("none"), vec![]),
    ])
    .unwrap();
    let checked = g.checked(&"s").expect("checked");
    let plan = checked.plan();
    let lr = checked.lr().expect("lr");
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).expect("WalkIr::build");
    let pir = ParseIr::of(&lr).expect("ParseIr::of");
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::checked().walk_structured(&wir, &pir, &col_of).expect("jit checked");
    let input = cols_of(&plan, &["(", ")"]);
    let mut tape = Vec::new();
    assert_eq!(jit.walk(&input, &mut tape), Ok(()));
    assert_eq!(tape.len(), 2);
}

/// `Cranelift::checked().walk_structured` must succeed on grammars with
/// `silent` rules (both predictive root and `LrSubwalk` root).
#[test]
fn checked_walk_structured_handles_silent_rules_and_lr_subwalk_root() {
    // Predictive root with a silent helper NT.
    let g_pred: G = Grammar::from_prods([
        ("s", "s", Some("pair"), vec![ex("("), nt("mid"), ex(")")]),
        ("mid", "mid", Some("m"), vec![ex("a")]),
    ])
    .unwrap();
    let checked = g_pred.checked(&"s").expect("checked");
    let plan = checked.plan();
    let lr = checked.lr().expect("lr");
    let mid_idx = plan.nonterminals().iter().position(|n| *n == "mid").unwrap();
    let mut nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    nt_kinds[mid_idx] = NtKind::Silent;
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).expect("WalkIr::build");
    let pir = ParseIr::of(&lr).expect("ParseIr::of");
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::checked().walk_structured(&wir, &pir, &col_of).expect("jit checked");
    let input = cols_of(&plan, &["(", "a", ")"]);
    let mut tape = Vec::new();
    assert_eq!(jit.walk(&input, &mut tape), Ok(()));
    assert_eq!(tape.len(), 1);

    // Left-recursive (`LrSubwalk`) root with a silent helper NT.
    let g_lr: G = Grammar::from_prods([
        ("e", "e", Some("add"), vec![nt("e"), ex("+"), nt("atom")]),
        ("e", "e", Some("one"), vec![nt("atom")]),
        ("atom", "atom", Some("n"), vec![ex("n")]),
    ])
    .unwrap();
    let checked = g_lr.checked(&"e").expect("checked");
    let plan = checked.plan();
    let lr = checked.lr().expect("lr");
    let atom_idx = plan.nonterminals().iter().position(|n| *n == "atom").unwrap();
    let mut nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    nt_kinds[atom_idx] = NtKind::Silent;
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).expect("WalkIr::build");
    assert_eq!(wir.nts[wir.start as usize].scc_kind, SccKind::LrSubwalk);
    let pir = ParseIr::of(&lr).expect("ParseIr::of");
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::checked().walk_structured(&wir, &pir, &col_of).expect("jit checked");
    let input = cols_of(&plan, &["n", "+", "n"]);
    let mut tape = Vec::new();
    assert_eq!(jit.walk(&input, &mut tape), Ok(()));
    assert!(
        tape.iter().all(|r| !wir.rules[r.rule.0 as usize].silent),
        "silent rules must not appear on tape: {tape:?}"
    );
}

/// Regression tests for JIT `walk_structured`:
/// 1. Out-of-range token kinds are refused even in single-action (`alone`) states.
/// 2. `CollectLoop` with a nullable element rule never skips the first shift.
/// 3. `CallAcyclic` under `ActiveFollow::Dyn` with a `FollowRef::Union` and
///    `PushFrame` from `Const` caller follow into a `Dynamic` frame match `Interp`.
#[test]
fn regression_alone_oob_collect_nullable_and_dyn_follow() {
    // 1. Single-rule state (`alone`) must refuse out-of-range kind.
    let g_alone: G = Grammar::from_prods([
        ("s", "s", Some("one"), vec![nt("t")]),
        ("t", "t", Some("leaf"), vec![ex("a")]),
    ])
    .unwrap();
    let checked = g_alone.checked(&"s").unwrap();
    let plan = checked.plan();
    let lr = checked.lr().unwrap();
    let wir = WalkIr::build(&plan, &lr, &vec![NtKind::Rule; plan.nonterminals().len()], None).unwrap();
    let pir = ParseIr::of(&lr).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::checked().walk_structured(&wir, &pir, &col_of).unwrap();
    let oob = col_of.len() as u32;
    let mut tape = Vec::new();
    assert_eq!(jit.walk(&[oob], &mut tape), Err(0));
    let mut valid_in = cols_of(&plan, &["a"]);
    valid_in.push(oob);
    tape.clear();
    assert_eq!(jit.walk(&valid_in, &mut tape), Err(1));

    // 2. CollectLoop where the list tail can match empty AND shift.
    let g_collect: G = Grammar::from_prods([
        ("s", "s", Some("doc"), vec![nt("items")]),
        ("items", "items", Some("empty"), vec![]),
        ("items", "items", Some("cons"), vec![nt("item"), nt("items")]),
        ("item", "item", Some("opt"), vec![nt("maybe"), ex(";")]),
        ("maybe", "maybe", Some("none"), vec![]),
        ("maybe", "maybe", Some("yes"), vec![ex("x")]),
    ])
    .unwrap();
    let checked = g_collect.checked(&"s").unwrap();
    let plan = checked.plan();
    let lr = checked.lr().unwrap();
    let nt_kinds = vec![NtKind::Rule; plan.nonterminals().len()];
    let wir = WalkIr::build(&plan, &lr, &nt_kinds, None).unwrap();
    let items_idx = plan.nonterminals().iter().position(|n| *n == "items").unwrap();
    assert_eq!(wir.nts[items_idx].scc_kind, SccKind::CollectLoop);
    let pir = ParseIr::of(&lr).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::new().walk_structured(&wir, &pir, &col_of).unwrap();
    let jit_chk = Cranelift::checked().walk_structured(&wir, &pir, &col_of).unwrap();
    let interp = Interp.walk(&pir, &col_of).unwrap();
    for syms in [&[][..], &[";"][..], &["x", ";"][..], &[";", "x", ";", ";"][..], &["x"][..]] {
        let input = cols_of(&plan, syms);
        let (mut t0, mut t1, mut t2) = (Vec::new(), Vec::new(), Vec::new());
        let want = interp.walk(&input, &mut t1);
        assert_eq!(jit.walk(&input, &mut t0), want, "{syms:?}");
        assert_eq!(jit_chk.walk(&input, &mut t2), want, "{syms:?}");
        assert_eq!(t0, t1, "{syms:?}");
        assert_eq!(t2, t1, "{syms:?}");
    }

    // 3. Cyclic rule calling an acyclic helper with dynamic follow union.
    let g_dyn: G = Grammar::from_prods([
        ("s", "s", Some("root"), vec![nt("wrap")]),
        ("wrap", "wrap", Some("nest"), vec![ex("("), nt("wrap"), ex(")")]),
        ("wrap", "wrap", Some("base"), vec![nt("helper")]),
        ("helper", "helper", Some("some"), vec![ex("a"), nt("opt")]),
        ("opt", "opt", Some("none"), vec![]),
        ("opt", "opt", Some("comma"), vec![ex(",")]),
    ])
    .unwrap();
    let checked = g_dyn.checked(&"s").unwrap();
    let plan = checked.plan();
    let lr = checked.lr().unwrap();
    let wir = WalkIr::build(&plan, &lr, &vec![NtKind::Rule; plan.nonterminals().len()], None).unwrap();
    let pir = ParseIr::of(&lr).unwrap();
    let col_of: Vec<u32> = (0..=plan.eof_col()).collect();
    let jit = Cranelift::new().walk_structured(&wir, &pir, &col_of).unwrap();
    let jit_chk = Cranelift::checked().walk_structured(&wir, &pir, &col_of).unwrap();
    let interp = Interp.walk(&pir, &col_of).unwrap();
    for syms in [
        &["a"][..],
        &["a", ","][..],
        &["(", "a", ")"][..],
        &["(", "a", ",", ")"][..],
        &["(", "(", "a", ",", ")", ")"][..],
        &["(", "a", ",", ",", ")"][..],
    ] {
        let input = cols_of(&plan, syms);
        let (mut t0, mut t1, mut t2) = (Vec::new(), Vec::new(), Vec::new());
        let want = interp.walk(&input, &mut t1);
        assert_eq!(jit.walk(&input, &mut t0), want, "{syms:?}");
        assert_eq!(jit_chk.walk(&input, &mut t2), want, "{syms:?}");
        assert_eq!(t0, t1, "{syms:?}");
        assert_eq!(t2, t1, "{syms:?}");
    }
}
