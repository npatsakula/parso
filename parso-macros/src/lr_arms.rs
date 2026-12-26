//! The direct-coded LR tier: the tables `Lr::try_compile` builds, emitted
//! as one `match` per state over dense token kinds. Safe Rust, a heap
//! stack, and the same decisions and errors as `Lr::parse`, which stays
//! the reference tier.

use parso_core::lr::{Action, ExpectedTerm, Lr};
use parso_core::tape::RuleSym;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};

/// Past this many states the emitted `match` costs more compile time and
/// memory than a compiler should be asked for, so the same tables are
/// written out as data and walked by one loop: a language's grammar,
/// where a format's is code.
const MAX_DIRECT_STATES: usize = 2048;

type MacroLr<'g> = Lr<char, &'g str, &'g str, &'g str>;

/// The module items of the direct tier, or `None` for tables past what
/// their written-out form can number. `kind_of` is the pattern for a
/// terminal's lexer kind.
pub(super) fn direct_lr(
    lr: &MacroLr<'_>,
    runtime: &TokenStream2,
    node_of: &dyn Fn(&str) -> proc_macro2::Ident,
    prod_of: &dyn Fn(&str) -> proc_macro2::Ident,
    kind_of: &dyn Fn(&ExpectedTerm<char, &str>) -> TokenStream2,
) -> Option<TokenStream2> {
    let plan = lr.plan();
    let states = plan.states();
    let tabled = states > MAX_DIRECT_STATES;
    if states >= 0x8000 || plan.rules() >= 0x7FFF || plan.cols() >= 255 {
        return None;
    }
    let goto_fn = |nt: usize| format_ident!("__parso_goto_{}", nt);
    let kind_const = |col: usize| format_ident!("__PARSO_KIND_{}", col);
    // Kinds are named through the parent's scope, and only here: a glob
    // import inside `parse_kinds` would let a consumer's own `fn kinds`
    // shadow the parameter of that name.
    let kind_consts = (0..plan.cols()).filter_map(|c| {
        let term = plan.term(c);
        if matches!(term, ExpectedTerm::Eof) {
            return None;
        }
        let (name, k) = (kind_const(c), kind_of(&term));
        Some(quote! {
            const #name: u8 = {
                #[allow(unused_imports)]
                use super::*;
                #k
            };
        })
    });

    // A reduction's effect on the stack, shared by every state that
    // reduces by this rule.
    let reduce = |rule: usize| -> TokenStream2 {
        let id = rule as u16;
        let n = plan.rule_len(rule);
        let goto = goto_fn(plan.rule_lhs(rule));
        let pop = if n == 0 {
            quote! { let top = state; }
        } else {
            quote! {
                let at = stack.len() - #n;
                let top = stack[at];
                stack.truncate(at);
            }
        };
        quote! {
            tape.push(#runtime::tape::Reduction { rule: #id, end: pos as u32 });
            #pop
            stack.push(top);
            state = #goto(top);
        }
    };

    let state_arms = (0..states).map(|s| {
        let sid = s as u16;
        let mut arms = Vec::new();
        for c in 0..plan.cols() {
            let term = plan.term(c);
            let pat = if matches!(term, ExpectedTerm::Eof) {
                quote! { ::core::option::Option::None }
            } else {
                let k = kind_const(c);
                quote! { ::core::option::Option::Some(#k) }
            };
            match plan.action(s, c) {
                Action::Error => {}
                Action::Shift(next) => {
                    let next = next as u16;
                    arms.push(quote! {
                        #pat => {
                            stack.push(state);
                            state = #next;
                            pos += 1;
                        }
                    });
                }
                Action::Reduce(r) => {
                    let code = reduce(r as usize);
                    arms.push(quote! { #pat => { #code } });
                }
                Action::Accept => {
                    arms.push(quote! { #pat => return ::core::result::Result::Ok(()), });
                }
            }
        }
        quote! {
            #sid => match kind {
                #(#arms)*
                _ => return ::core::result::Result::Err(__parso_error(#sid, pos)),
            },
        }
    });

    let goto_fns = (0..plan.nonterminals()).map(|nt| {
        let name = goto_fn(nt);
        let arms = (0..states).filter_map(|s| {
            plan.goto(s, nt).map(|next| {
                let (s, next) = (s as u16, next as u16);
                quote! { #s => #next, }
            })
        });
        quote! {
            #[inline(always)]
            #[allow(dead_code)]
            fn #name(top: u16) -> u16 {
                match top {
                    #(#arms)*
                    _ => ::core::unreachable!("goto exists for reachable reduction"),
                }
            }
        }
    });

    // Expected sets in column order, as `Lr::parse` reports them.
    let expected_rows = (0..states).map(|s| {
        let cells = (0..plan.cols())
            .filter(|&c| !matches!(plan.action(s, c), Action::Error))
            .map(|c| match plan.term(c) {
                ExpectedTerm::Eof => quote! { #runtime::lr::ExpectedTerm::Eof },
                ExpectedTerm::Exact(e) => quote! { #runtime::lr::ExpectedTerm::Exact(#e) },
                ExpectedTerm::Payload(p) => quote! { #runtime::lr::ExpectedTerm::Payload(#p) },
            });
        quote! { &[#(#cells),*], }
    });

    let rule_syms = (0..plan.rules()).map(|r| {
        let syms = plan.rule_syms(r).into_iter().map(|s| match s {
            RuleSym::Exact => quote! { #runtime::tape::RuleSym::Exact },
            RuleSym::Payload => quote! { #runtime::tape::RuleSym::Payload },
            RuleSym::Nt => quote! { #runtime::tape::RuleSym::Nt },
        });
        quote! { &[#(#syms),*], }
    });
    let rule_nodes = (0..plan.rules()).map(|r| {
        // The augmented start has a synthetic left side and is never
        // reduced, so any node serves for it.
        let lhs = if plan.rule_is_start(r) { 0 } else { plan.rule_lhs(r) };
        let v = node_of(plan.node(lhs));
        quote! { Node::#v, }
    });
    let rule_prods = (0..plan.rules()).map(|r| match plan.rule_prod(r) {
        Some(p) => {
            let v = prod_of(p);
            quote! { ::core::option::Option::Some(Prod::#v), }
        }
        None => quote! { ::core::option::Option::None, },
    });
    let rules = plan.rules();
    let initial = plan.initial() as u16;

    // What a state expected, by its number: the direct tier's.
    let state_expected = (!tabled).then(|| {
        quote! {
            const __PARSO_EXPECTED: &[&[#runtime::lr::ExpectedTerm<char, &'static str>]] =
                &[#(#expected_rows)*];
        }
    });
    let state_error = (!tabled).then(|| {
        quote! {
        #[cold]
        #[inline(never)]
        fn __parso_error(
            state: u16,
            pos: usize,
        ) -> #runtime::lr::ParseError<char, &'static str> {
            #runtime::lr::ParseError {
                pos,
                expected: __PARSO_EXPECTED[state as usize].to_vec(),
            }
        }
        }
    });
    let parse_kinds = if tabled {
        // A state's row of actions, and of gotos, is one of far fewer
        // than there are states, the states of canonical LR(1) differing
        // in what they reduce on and little else: each row once. A state
        // is then nothing but its two rows, and the walk keeps those and
        // no number of it: an action or a goto says the rows of the state
        // it leads to, the stack holds a state's row of gotos, which is
        // all a reduction asks of what is under it, and an error is said
        // by the row of actions it stopped in. So a step is two loads one
        // after the other, the action and the goto, where a state's
        // number would be looked up for its rows each time.
        fn rows(states: usize, width: usize, cell: &dyn Fn(usize, usize) -> u32) -> (Vec<u32>, Vec<u32>, Vec<usize>) {
            let mut seen: std::collections::BTreeMap<Vec<u32>, u32> = std::collections::BTreeMap::new();
            let (mut of_state, mut cells, mut first) = (Vec::new(), Vec::new(), Vec::new());
            for s in 0..states {
                let row: Vec<u32> = (0..width).map(|c| cell(s, c)).collect();
                let next = seen.len() as u32;
                let at = *seen.entry(row.clone()).or_insert_with(|| {
                    cells.extend(row);
                    first.push(s);
                    next
                });
                of_state.push(at);
            }
            (of_state, cells, first)
        }
        let (cols, nts) = (plan.cols(), plan.nonterminals());
        // The rows by what a cell is of: its kind and where it leads, the
        // rows it leads to filled in once both are numbered.
        let (action_row, _, action_first) = rows(states, cols, &|s, c| match plan.action(s, c) {
            Action::Error => 0,
            Action::Shift(next) => 1 | (next << 2),
            Action::Reduce(r) => 2 | (r << 2),
            Action::Accept => 3,
        });
        let (goto_row, _, goto_first) = rows(states, nts, &|s, nt| plan.goto(s, nt).map_or(u32::MAX, |next| next));
        let longest = (0..plan.rules()).map(|r| plan.rule_len(r)).max().unwrap_or(0);
        if action_first.len() >= 1 << 14 || goto_first.len() >= 1 << 14 || longest >= 1 << 6 || nts >= 1 << 8 || plan.rules() >= 1 << 14 {
            return None;
        }
        // Both rows of a state in one word: actions low, gotos high.
        let both = |state: u32| action_row[state as usize] | (goto_row[state as usize] << 16);
        let actions: Vec<u32> = action_first
            .iter()
            .flat_map(|&s| (0..cols).map(move |c| (s, c)))
            .map(|(s, c)| match plan.action(s, c) {
                Action::Error => 0,
                // Two bits of kind, then fourteen for each row.
                Action::Shift(next) => 1 | (action_row[next as usize] << 2) | (goto_row[next as usize] << 16),
                // Two bits of kind, the rule, how long it is, and whose it is.
                Action::Reduce(r) => {
                    let r = r as usize;
                    let lhs = if plan.rule_is_start(r) { 0 } else { plan.rule_lhs(r) };
                    2 | ((r as u32) << 2) | ((plan.rule_len(r) as u32) << 16) | ((lhs as u32) << 22)
                }
                Action::Accept => 3,
            })
            .collect();
        let gotos: Vec<u32> = goto_first
            .iter()
            .flat_map(|&s| (0..nts).map(move |nt| (s, nt)))
            .map(|(s, nt)| plan.goto(s, nt).map_or(u32::MAX, both))
            .collect();
        let eof = (0..cols).find(|&c| matches!(plan.term(c), ExpectedTerm::Eof)).expect("the end of input is a column") as u8;
        let col_sets = (0..cols).filter(|&c| !matches!(plan.term(c), ExpectedTerm::Eof)).map(|c| {
            let (k, c) = (kind_const(c), c as u8);
            quote! { cols[#k as usize] = #c; }
        });
        // What could have stood there, by the row of actions: the states
        // of one row expect the same.
        let expected_of_row = action_first.iter().map(|&s| {
            let cells = (0..cols).filter(|&c| !matches!(plan.action(s, c), Action::Error)).map(|c| match plan.term(c) {
                ExpectedTerm::Eof => quote! { #runtime::lr::ExpectedTerm::Eof },
                ExpectedTerm::Exact(e) => quote! { #runtime::lr::ExpectedTerm::Exact(#e) },
                ExpectedTerm::Payload(p) => quote! { #runtime::lr::ExpectedTerm::Payload(#p) },
            });
            quote! { &[#(#cells),*], }
        });
        let (n_actions, n_gotos) = (actions.len(), gotos.len());
        let initial = both(plan.initial());
        if std::env::var_os("PARSO_DUMP").is_some() {
            eprintln!(
                "lr: {states} states walked from tables: {} rows of actions, {} of gotos, {} bytes",
                action_first.len(),
                goto_first.len(),
                4 * (n_actions + n_gotos)
            );
        }
        quote! {
            /// The grammar's column of a lexer's kind, 255 for a kind no rule names.
            static __PARSO_COL: [u8; 256] = {
                let mut cols = [255u8; 256];
                #(#col_sets)*
                cols
            };
            static __PARSO_ACTIONS: [u32; #n_actions] = [#(#actions),*];
            static __PARSO_GOTOS: [u32; #n_gotos] = [#(#gotos),*];
            const __PARSO_ROW_EXPECTED: &[&[#runtime::lr::ExpectedTerm<char, &'static str>]] =
                &[#(#expected_of_row)*];

            #[cold]
            #[inline(never)]
            fn __parso_row_error(
                row: u32,
                pos: usize,
            ) -> #runtime::lr::ParseError<char, &'static str> {
                #runtime::lr::ParseError {
                    pos,
                    expected: __PARSO_ROW_EXPECTED[(row & 0x3FFF) as usize].to_vec(),
                }
            }

            /// Parses dense token kinds into a reduce tape, appending to
            /// `tape`: this grammar's LR(1) tables, written out and walked,
            /// with the decisions and errors of `Lr::parse`. `pos` in an
            /// error indexes `kinds`, and a kind this grammar doesn't use
            /// is an error there. Inputs past `u32::MAX` tokens panic.
            pub fn parse_kinds(
                kinds: &[u8],
                tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
            ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
                ::core::assert!(kinds.len() <= u32::MAX as usize);
                // The rows of gotos of the states under the one the walk is in.
                let mut stack: ::std::vec::Vec<u16> = ::std::vec::Vec::with_capacity(64);
                // The state the walk is in: its row of actions, and of gotos above it.
                let mut rows: u32 = #initial;
                let mut pos = 0usize;
                let column = |pos: usize| match kinds.get(pos) {
                    ::core::option::Option::Some(&kind) => __PARSO_COL[kind as usize],
                    ::core::option::Option::None => #eof,
                };
                let mut col = column(0);
                loop {
                    if col == 255 {
                        return ::core::result::Result::Err(__parso_row_error(rows, pos));
                    }
                    let action = __PARSO_ACTIONS[(rows & 0x3FFF) as usize * #cols + col as usize];
                    match action & 3 {
                        1 => {
                            stack.push((rows >> 16) as u16);
                            rows = (action >> 2) & 0x3FFF | (action >> 16) << 16;
                            pos += 1;
                            col = column(pos);
                        }
                        2 => {
                            tape.push(#runtime::tape::Reduction { rule: ((action >> 2) & 0x3FFF) as u16, end: pos as u32 });
                            let len = ((action >> 16) & 0x3F) as usize;
                            if len == 0 {
                                stack.push((rows >> 16) as u16);
                            } else {
                                stack.truncate(stack.len() + 1 - len);
                            }
                            let under = stack[stack.len() - 1] as usize;
                            rows = __PARSO_GOTOS[under * #nts + (action >> 22) as usize];
                        }
                        3 => return ::core::result::Result::Ok(()),
                        _ => return ::core::result::Result::Err(__parso_row_error(rows, pos)),
                    }
                }
            }
        }
    } else {
        quote! {
        #(#goto_fns)*

        /// Parses dense token kinds into a reduce tape, appending to
        /// `tape`: the direct-coded form of this grammar's LR(1) tables,
        /// with the decisions and errors of `Lr::parse`. `pos` in an error
        /// indexes `kinds`, and a kind this grammar doesn't use is an
        /// error there. Inputs past `u32::MAX` tokens panic.
        pub fn parse_kinds(
            kinds: &[u8],
            tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
        ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
            ::core::assert!(kinds.len() <= u32::MAX as usize);
            let mut stack: ::std::vec::Vec<u16> = ::std::vec::Vec::with_capacity(64);
            let mut state: u16 = #initial;
            let mut pos = 0usize;
            loop {
                let kind = kinds.get(pos).copied();
                #[allow(unreachable_patterns)]
                match state {
                    #(#state_arms)*
                    _ => ::core::unreachable!("states are closed under the tables"),
                }
            }
        }
        }
    };

    Some(quote! {
        #(#kind_consts)*

        #state_expected
        const __PARSO_RULE_SYMS: [&[#runtime::tape::RuleSym]; #rules] = [#(#rule_syms)*];
        static __PARSO_RULE_NODES: [Node; #rules] = [#(#rule_nodes)*];
        static __PARSO_RULE_PRODS: [::core::option::Option<Prod>; #rules] = [#(#rule_prods)*];

        /// One rule's shape, by a tape's rule id.
        pub fn rule_shape(rule: u16) -> #runtime::tape::RuleShape<'static, Node, Prod> {
            let r = rule as usize;
            #runtime::tape::RuleShape {
                node: &__PARSO_RULE_NODES[r],
                prod: __PARSO_RULE_PRODS[r].as_ref(),
                syms: __PARSO_RULE_SYMS[r],
            }
        }

        /// Every rule shape, indexed by a tape's rule ids, as `Tree::fold`
        /// and `Tree::to_ast` read them.
        pub fn rule_shapes() -> [#runtime::tape::RuleShape<'static, Node, Prod>; #rules] {
            ::core::array::from_fn(|r| rule_shape(r as u16))
        }

        #state_error

        #parse_kinds
    })
}
