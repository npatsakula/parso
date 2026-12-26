//! The compiled walk held to the interpreter's: the same tapes, the
//! same token refused, at the ends of its buffers and under threads.

#![cfg(all(target_arch = "aarch64", target_os = "macos"))]

use parso_core::tape::Reduction;
use parso_dsl::handle::Handle;
use parso_dsl::text;
use parso_jit_cranelift::Cranelift;
use std::sync::Arc;

const CALC: &str = r#"calc {
    ws      = [' ' '\n'];
    Num     = ['0'..='9']+;
    Id      = ['a'..='z']+;
    start expr;
    rule expr {
        left { expr "+" expr = "add" }
        left { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren", "[" list "]" = "list",
    }
    rule list { = "none", expr = "one", list "," expr = "more" }
}"#;

fn handles(text: &str) -> [Handle; 3] {
    let parser = text::parser(text).unwrap();
    let [interp, jit, checked] =
        [Handle::build(&parser), Handle::build_with(&parser, Arc::new(Cranelift::new())), Handle::build_with(&parser, Arc::new(Cranelift::checked()))].map(Result::unwrap);
    assert_eq!((interp.declined(), jit.declined(), checked.declined()), (None, None, None));
    [interp, jit, checked]
}

fn walked(handle: &Handle, kinds: &[u32]) -> Result<Vec<Reduction>, (usize, String)> {
    // A tape that has something in it already, which a walk leaves.
    let mut tape = vec![Reduction { rule: 7, end: 7 }];
    match handle.parse_kinds(kinds, &mut tape) {
        Ok(()) => {
            assert_eq!(tape[0], Reduction { rule: 7, end: 7 });
            Ok(tape)
        }
        Err(e) => Err((e.pos, format!("{:?}", e.expected))),
    }
}

/// Rules a state is left by alone, one after another: a shift by `Num`
/// writes three, more than the checked mode's first room.
const CHAIN: &str = r#"chain {
    ws      = [' '];
    Num     = ['0'..='9']+;
    start e;
    rule e { t = "et", e "+" t = "plus" }
    rule t { f = "tf" }
    rule f { Num = "num" }
}"#;

/// Every run of up to six kinds, one of them the first past the
/// grammar's, which the compiled walk once took as the end, and one
/// further past the table: the three handles answer alike, the tape or
/// the token refused and what could have stood there.
#[test]
fn every_short_input_is_walked_as_the_interpreter_walks_it() {
    let (taken, refused) = every_short_input(CALC, 6);
    assert!(taken > 200 && refused > 1_000_000, "{taken} taken, {refused} refused");
    // The checked mode once gave no step more than two reductions of room.
    let (taken, refused) = every_short_input(CHAIN, 7);
    // `1`, `1+1`, `1+1+1` and `1+1+1+1`.
    assert!(taken == 4 && refused > 20_000, "{taken} taken, {refused} refused");
}

fn every_short_input(grammar: &str, most: u32) -> (usize, usize) {
    let [interp, jit, checked] = handles(grammar);
    let kinds = interp.kinds().len() as u32;
    let alphabet: Vec<u32> = (0..kinds).chain([kinds, kinds + 3]).collect();
    let (mut taken, mut refused) = (0, 0);
    for len in 0..=most {
        for mut code in 0..alphabet.len().pow(len) {
            let input: Vec<u32> = (0..len)
                .map(|_| {
                    let kind = alphabet[code % alphabet.len()];
                    code /= alphabet.len();
                    kind
                })
                .collect();
            let want = walked(&interp, &input);
            // And as the tables say it, walked a token at a time.
            let mut tape = vec![Reduction { rule: 7, end: 7 }];
            let by_tables = interp.parse_kinds_by_tables(&input, &mut tape).map(|()| tape).map_err(|e| (e.pos, format!("{:?}", e.expected)));
            assert_eq!(by_tables, want, "{input:?}");
            assert_eq!(walked(&jit, &input), want, "{input:?}");
            assert_eq!(walked(&checked, &input), want, "{input:?}");
            match want {
                Ok(_) => taken += 1,
                Err(_) => refused += 1,
            }
        }
    }
    (taken, refused)
}

/// The back end's own walk, with no handle to walk again where it
/// refuses: a grammar's tables by the interpreter and by code, on
/// every run of up to seven columns, one of them of no column.
#[test]
fn the_walk_alone_answers_as_the_interpreter() {
    use parso_core::cfg::{Grammar, Sym::{Exact as E, NonTerm as N, Payload as P}};
    use parso_core::ir_walk::{Backend, Interp, ParseIr};
    use parso_core::lr::Lr;
    let grammar = Grammar::from_prods([
        ("sum", "sum", Some(0u8), vec![N("sum"), E('+'), N("product")]),
        ("sum", "sum", Some(1), vec![N("product")]),
        ("product", "product", Some(2), vec![N("product"), E('*'), N("atom")]),
        ("product", "product", Some(3), vec![N("atom")]),
        ("atom", "atom", Some(4), vec![P("n")]),
        ("atom", "atom", Some(5), vec![E('('), N("sum"), E(')')]),
        ("atom", "atom", Some(6), vec![E('('), E(')')]),
    ])
    .unwrap();
    let lr: Lr<char, &str, u8, &str> = Lr::try_compile(&grammar, &"sum").unwrap();
    let ir = ParseIr::of(&lr).unwrap();
    // A kind a column, the last the end's, which no kind is, and one
    // more that is of no column.
    let col_of: Vec<u32> = (0..ir.cols() as u32 + 1).collect();
    let (interp, code, checked) = (Interp.walk(&ir, &col_of).unwrap(), Cranelift::new().walk(&ir, &col_of).unwrap(), Cranelift::checked().walk(&ir, &col_of).unwrap());
    let (mut taken, n) = (0, col_of.len());
    for len in 0..=7u32 {
        for mut code_of in 0..n.pow(len) {
            let input: Vec<u32> = (0..len)
                .map(|_| {
                    let kind = (code_of % n) as u32;
                    code_of /= n;
                    kind
                })
                .collect();
            let (mut want, mut got, mut held) = (Vec::new(), Vec::new(), Vec::new());
            let answer = interp.walk(&input, &mut want);
            assert_eq!(code.walk(&input, &mut got), answer, "{input:?}");
            assert_eq!(checked.walk(&input, &mut held), answer, "{input:?}");
            // The stack a refusal is said from, no end after the kinds.
            let stack = interp.stack(&input);
            assert!(code.stack(&input) == stack && checked.stack(&input) == stack, "{input:?}");
            if answer.is_ok() {
                assert!(got == want && held == want, "{input:?}");
                taken += 1;
            }
        }
    }
    assert!(taken > 100, "{taken}");
}

/// Past the first room of the stack and of the tape: brackets five
/// thousand deep, and a sum of forty thousand names, each three
/// reductions, are gone on with from where the walk stopped, to the
/// same tape; and refused deep, the error is the tables'.
#[test]
fn a_buffer_that_is_full_is_made_longer() {
    let [interp, jit, checked] = handles(CALC);
    let deep = format!("{}a{}", "(".repeat(5_000), ")".repeat(5_000));
    let wide = vec!["a"; 40_000].join("+");
    let listed = format!("[{}]", vec!["[]"; 3_000].join(","));
    let cut = format!("{}a{}", "(".repeat(5_000), ")".repeat(4_999));
    for input in [&deep, &wide, &listed, &cut] {
        let scan = interp.lex(input).unwrap();
        let want = walked(&interp, &scan.kinds);
        assert!(want.as_ref().map_or(true, |tape| tape.len() > scan.kinds.len() / 3));
        assert_eq!(walked(&jit, &scan.kinds), want);
        assert_eq!(walked(&checked, &scan.kinds), want);
        let mut tape = vec![Reduction { rule: 7, end: 7 }];
        let by_tables = interp.parse_kinds_by_tables(&scan.kinds, &mut tape).map(|()| tape).map_err(|e| (e.pos, format!("{:?}", e.expected)));
        assert_eq!(by_tables, want);
    }
    assert!(walked(&jit, &interp.lex(&cut).unwrap().kinds).is_err());
}

/// Long inputs damaged at every token, one dropped, doubled or put a
/// kind of no use in its place: the token refused and what could have
/// stood there are the tables', said from the compiled walk's stack,
/// deep in the stack and the tape past their first room.
#[test]
fn a_damaged_input_is_refused_as_the_tables_refuse_it() {
    let [interp, jit, checked] = handles(CALC);
    let input = format!("[{}]", (0..60).map(|i| format!("{}a{i} + {i} * (b{})", "(".repeat(i % 7), ")".repeat(i % 7))).collect::<Vec<_>>().join(", "));
    let kinds = interp.lex(&input).unwrap().kinds;
    let stray = interp.kinds().len() as u32 + 1;
    let mut refused = 0;
    for at in 0..kinds.len() {
        let dropped = [&kinds[..at], &kinds[at + 1..]].concat();
        let doubled = [&kinds[..=at], &kinds[at..]].concat();
        let stranger = [&kinds[..at], &[stray], &kinds[at + 1..]].concat();
        for damaged in [dropped, doubled, stranger] {
            let mut tape = vec![Reduction { rule: 7, end: 7 }];
            let want = interp.parse_kinds_by_tables(&damaged, &mut tape).map(|()| tape).map_err(|e| (e.pos, format!("{:?}", e.expected)));
            for handle in [&interp, &jit, &checked] {
                assert_eq!(walked(handle, &damaged), want, "{at}");
            }
            refused += want.is_err() as usize;
        }
    }
    assert!(refused > kinds.len() * 2, "{refused} of {}", kinds.len() * 3);
}

/// A whole parse through the compiled walk is the interpreter's: the
/// tree's tape, and an error's place and words.
#[test]
fn a_handle_parses_as_it_did() {
    let [interp, jit, checked] = handles(CALC);
    for input in ["a + 12 * (b)", "[a, b + c, []] * d", "", "a +", "a + * b", "(a", "[a,, b]", "a ? b"] {
        let want = interp.parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset(), e.message()));
        for handle in [&jit, &checked] {
            assert_eq!(handle.parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset(), e.message())), want, "{input:?}");
        }
    }
    // A handle extended keeps its back end.
    let more = jit.extend(r#"more { rule expr { "{" expr "}" = "braced" } }"#).unwrap();
    assert_eq!(more.declined(), None);
    assert!(more.parse("{ a + b }").is_ok() && jit.parse("{ a }").is_err());
}

/// Threads: half walk by one handle's code while the other half build
/// a handle, walk by it and drop it, the code compiled and freed
/// beside code that runs.
#[test]
fn walks_run_while_others_are_compiled_and_freed() {
    let [interp, jit, _] = handles(CALC);
    let parser = text::parser(CALC).unwrap();
    let inputs: Vec<Vec<u32>> = ["a + 12 * (b)", "[a, b + c, []] * d", "a + * b", "((((a))))"].iter().map(|input| interp.lex(input).unwrap().kinds).collect();
    let want: Vec<_> = inputs.iter().map(|kinds| walked(&interp, kinds)).collect();
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let (jit, parser, inputs, want) = (&jit, &parser, &inputs, &want);
            scope.spawn(move || {
                for round in 0..300 {
                    let own;
                    let handle = if thread % 2 == 0 {
                        own = Handle::build_with(parser, Arc::new(Cranelift::new())).unwrap();
                        &own
                    } else {
                        jit
                    };
                    for _ in 0..if thread % 2 == 0 { 1 } else { 200 } {
                        for (kinds, want) in inputs.iter().zip(want) {
                            assert_eq!(&walked(handle, kinds), want, "thread {thread} round {round}");
                        }
                    }
                }
            });
        }
    });
}
