//! The emitted LR walk: the grammar's `ParseIr`, printed as one `match`
//! per state over dense token kinds, or past `MAX_DIRECT_STATES` baked
//! and walked by `ParseIr::walk`. Safe Rust, a heap stack, and the same
//! decisions and errors as `Lr::parse`, which stays the reference. The
//! tables are written out as data beside it for what an error says.

use parso_core::ir_walk::{Cell, Landing, ParseIr};
use parso_core::lr::{Col, ExpectedTerm, Lr, Nt, RuleId, Term};
use parso_core::tape::RuleSym;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};

/// Past this many states the emitted `match` costs more compile time and
/// memory than a compiler should be asked for, so the same IR is baked
/// and walked as data. The states counted are the merged ones:
/// a language's grammar is some hundreds and under this.
const MAX_DIRECT_STATES: usize = 2048;

type MacroLr<'g> = Lr<char, &'g str, &'g str, &'g str>;

/// The module items of the direct tier, or `None` for tables past what
/// their written-out form can number. `tables` is the grammar asking to
/// be walked from them. `kind_of` is the pattern for a terminal's lexer
/// kind.
pub(super) fn direct_lr(
    lr: &MacroLr<'_>,
    tables: bool,
    runtime: &TokenStream2,
    node_of: &dyn Fn(&str) -> proc_macro2::Ident,
    prod_of: &dyn Fn(&str) -> proc_macro2::Ident,
    kind_of: &dyn Fn(&ExpectedTerm<char, &str>) -> TokenStream2,
) -> Option<TokenStream2> {
    let plan = lr.plan();
    let states = plan.states();
    let tabled = tables || states > MAX_DIRECT_STATES;
    if states >= 0x8000 || plan.rules() >= 0x7FFF || plan.cols() >= 255 {
        return None;
    }
    // A state's row of actions, and of gotos, each row there once: what
    // the tables as data are packed into, by `core` and not here.
    let packed = plan.rows()?;
    // What the `match` of the states is printed from: the IR a handle
    // walks and a JIT compiles, a shift and a goto with the rules of one
    // symbol that follow of themselves.
    let ir = ParseIr::of(lr)?;
    let goto_fn = |nt: usize| format_ident!("__parso_goto_{}", nt);
    // The rules written on the way to a landing, each ending where the
    // walk is, and the state it ends in.
    let landed = |landing: Landing<'_>| -> TokenStream2 {
        let (rules, next) = (landing.rules, landing.state as u16);
        quote! {
            #(tape.push(#runtime::tape::Reduction { rule: #runtime::lr::RuleId(#rules), end: pos as u32 });)*
            #next
        }
    };
    let kind_const = |col: usize| format_ident!("__PARSO_KIND_{}", col);
    // Kinds are named through the parent's scope, and only here: a glob
    // import inside `parse_kinds` would let a consumer's own `fn kinds`
    // shadow the parameter of that name.
    let kind_consts = (0..plan.cols()).filter_map(|c| {
        let term = plan.term(Col(c as u32));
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
        let n = plan.rule_len(RuleId(id));
        let goto = goto_fn(plan.rule_lhs(RuleId(id)).0 as usize);
        // The stack is the states under the one the walk is in.
        let pop = if n == 0 {
            quote! {
                stack.push(state);
                let top = state;
            }
        } else {
            quote! {
                let at = stack.len() - #n;
                let top = stack[at];
                stack.truncate(at + 1);
            }
        };
        quote! {
            tape.push(#runtime::tape::Reduction { rule: #runtime::lr::RuleId(#id), end: pos as u32 });
            #pop
            state = #goto(top, pos, tape);
        }
    };

    let state_arms = (0..states).map(|s| {
        let sid = s as u16;
        // One arm a step: a state reduces by one rule on many tokens.
        let mut by_cell: Vec<(Cell<'_>, Vec<TokenStream2>)> = Vec::new();
        for c in 0..plan.cols() {
            let cell = ir.cell(s, Col(c as u32));
            if cell == Cell::Refuse {
                continue;
            }
            let pat = if matches!(plan.term(Col(c as u32)), ExpectedTerm::Eof) {
                quote! { ::core::option::Option::None }
            } else {
                let k = kind_const(c);
                quote! { ::core::option::Option::Some(#k) }
            };
            match by_cell.iter_mut().find(|(a, _)| *a == cell) {
                Some((_, pats)) => pats.push(pat),
                None => by_cell.push((cell, vec![pat])),
            }
        }
        let arms = by_cell.into_iter().map(|(cell, pats)| match cell {
            Cell::Refuse => unreachable!("a refusal is no arm"),
            Cell::Shift(landing) => {
                let land = landed(landing);
                quote! {
                    #(#pats)|* => {
                        stack.push(state);
                        pos += 1;
                        state = { #land };
                    }
                }
            }
            Cell::Reduce { rule, .. } => {
                let code = reduce(rule.0 as usize);
                quote! { #(#pats)|* => { #code } }
            }
            Cell::Accept => quote! { #(#pats)|* => break 'walk ::core::result::Result::Ok(()), },
        });
        quote! {
            #sid => match kind {
                #(#arms)*
                _ => break 'walk ::core::result::Result::Err(__parso_error(kinds, pos)),
            },
        }
    });

    // A goto is a `match` on the state under: in each reduction that
    // asks it where the states are few, and a function of its own, for
    // the compiler to place, where they are a language's.
    let inline = (states <= 256).then(|| quote! { #[inline(always)] });
    let goto_fns = (0..plan.nonterminals()).map(|nt| {
        let name = goto_fn(nt);
        let arms = (0..states).filter_map(|s| {
            ir.goto(s, Nt(nt as u32)).map(|landing| {
                let (s, land) = (s as u16, landed(landing));
                quote! { #s => { #land } }
            })
        });
        quote! {
            #inline
            #[allow(dead_code, unused_variables)]
            fn #name(top: u16, pos: usize, tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>) -> u16 {
                match top {
                    #(#arms)*
                    _ => ::core::unreachable!("goto exists for reachable reduction"),
                }
            }
        }
    });

    let rule_syms = (0..plan.rules()).map(|r| {
        let syms = plan.rule_syms(RuleId(r as u16)).into_iter().map(|s| match s {
            RuleSym::Exact => quote! { #runtime::tape::RuleSym::Exact },
            RuleSym::Payload => quote! { #runtime::tape::RuleSym::Payload },
            RuleSym::Nt => quote! { #runtime::tape::RuleSym::Nt },
        });
        quote! { &[#(#syms),*], }
    });
    let rule_nodes = (0..plan.rules()).map(|r| {
        // The augmented start has a synthetic left side and is never
        // reduced, so any node serves for it.
        let lhs = if plan.rule_is_start(RuleId(r as u16)) { 0 } else { plan.rule_lhs(RuleId(r as u16)).0 as usize };
        let v = node_of(plan.node(Nt(lhs as u32)));
        quote! { Node::#v, }
    });
    let rule_prods = (0..plan.rules()).map(|r| match plan.rule_prod(RuleId(r as u16)) {
        Some(p) => {
            let v = prod_of(p);
            quote! { ::core::option::Option::Some(Prod::#v), }
        }
        None => quote! { ::core::option::Option::None, },
    });
    let rules = plan.rules();
    let initial = plan.initial() as u16;

    let (cols, nts) = (plan.cols(), plan.nonterminals());
    let (actions, gotos, initial_rows) = (&packed.actions, &packed.gotos, packed.initial);
    let col_sets = (0..cols).filter(|&c| !matches!(plan.term(Col(c as u32)), ExpectedTerm::Eof)).map(|c| {
        let (k, c) = (kind_const(c), c as u8);
        quote! { cols[#k as usize] = #c; }
    });
    let terms = (0..cols).map(|c| match plan.term(Col(c as u32)) {
        ExpectedTerm::Eof => quote! { #runtime::lr::ExpectedTerm::Eof },
        ExpectedTerm::Term(Term::Exact(e)) => quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Exact(#e)) },
        ExpectedTerm::Term(Term::Payload(p)) => quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Payload(#p)) },
    });
    let node_names: Vec<&str> = (0..nts).map(|nt| *plan.node(Nt(nt as u32))).collect();
    let start_name: &str = plan.node(plan.start());
    // What an error names: of each nonterminal what it begins with and
    // how far down the left corners it is, and of each rule its label.
    let (first, rank) = lr.rule_facts(|name| parso_core::lr::said_rule(name));
    let first = first.iter().map(|cs| quote! { &[#(#cs),*] });
    let labels = (0..plan.rules()).map(|r| match plan.rule_prod(RuleId(r as u16)) {
        Some(p) if !plan.rule_is_start(RuleId(r as u16)) => *p,
        _ => "",
    });
    let (n_actions, n_gotos) = (actions.len(), gotos.len());
    let (action_rows, goto_rows) = (packed.action_rows, packed.goto_rows);
    if crate::dump::dumping() {
        eprintln!(
            "lr: {states} states, {}: {} rows of actions, {} of gotos, {} bytes",
            if tabled { "its IR walked" } else { "a `match` each" },
            action_rows,
            goto_rows,
            4 * (n_actions + n_gotos)
        );
    }
    // The tables as data: what an error is said from, cold, a step at a
    // time as the tables take them and not as the fold does.
    let tables = quote! {
        /// The grammar's column of a lexer's kind, 255 for a kind no rule names.
        static __PARSO_COL: [u8; 256] = {
            let mut cols = [255u8; 256];
            #(#col_sets)*
            cols
        };
        static __PARSO_ACTIONS: [u32; #n_actions] = [#(#actions),*];
        static __PARSO_GOTOS: [u32; #n_gotos] = [#(#gotos),*];
        static __PARSO_ROWS: #runtime::lr::Rows<'static> = #runtime::lr::Rows::baked(
            &__PARSO_ACTIONS,
            &__PARSO_GOTOS,
            #initial_rows,
            #action_rows,
            #goto_rows,
        );
        const __PARSO_TERMS: [#runtime::lr::ExpectedTerm<char, &'static str>; #cols] = [#(#terms),*];
        /// Each nonterminal's rule, as an error names what it was parsing.
        #[allow(dead_code)]
        static __PARSO_NODES: [&str; #nts] = [#(#node_names),*];
        /// The start rule, which an error says no more of than the input.
        #[allow(dead_code)]
        static __PARSO_START: &str = #start_name;
        /// Of each nonterminal the columns it begins with, and its rank
        /// as an error says it in place of them (`u16::MAX` never).
        #[allow(dead_code)]
        static __PARSO_FIRST: [&[u16]; #nts] = [#(#first),*];
        #[allow(dead_code)]
        static __PARSO_RANK: [u16; #nts] = [#(#rank),*];
        /// Each rule's label, as an error names the production it was in.
        #[allow(dead_code)]
        static __PARSO_LABELS: [&str; #rules] = [#(#labels),*];

        /// What could have stood at `pos`: the tokens before it walked
        /// again and each terminal asked of the tables.
        #[cold]
        #[inline(never)]
        fn __parso_error(
            kinds: &[u8],
            pos: usize,
        ) -> #runtime::lr::ParseError<char, &'static str> {
            let expected = #runtime::lr::Walk::expected(&__PARSO_ROWS, #cols, pos, |i| __PARSO_COL[kinds[i] as usize] as usize);
            #runtime::lr::ParseError {
                pos,
                expected: expected.into_iter().map(|c| __PARSO_TERMS[c].clone()).collect(),
            }
        }

        /// What an error at `pos` says: what could have stood there, the
        /// rules that stand for some of it and the rules in progress,
        /// innermost first, of the tokens before it walked again once.
        /// Asked only where an error is said, so a `ParseError` stays as
        /// small as it was.
        #[cold]
        #[inline(never)]
        #[allow(dead_code)]
        fn __parso_explain(kinds: &[u8], pos: usize) -> #runtime::lr::Explained {
            #runtime::lr::Walk::explain(&__PARSO_ROWS, #cols, pos, |i: usize| __PARSO_COL[kinds[i] as usize] as usize, &__PARSO_FIRST, &__PARSO_RANK)
                .unwrap_or_default()
        }

        /// The tables as data, the lexer's kinds as their columns and
        /// each column as an error says it: what a parse that goes on
        /// past its errors, and a catalogue of messages, walk. Cold.
        #[doc(hidden)]
        #[allow(dead_code)]
        pub fn __parso_tables() -> #runtime::recover::Tables<'static> {
            #runtime::recover::Tables {
                rows: __PARSO_ROWS,
                col: &__PARSO_COL,
                terms: &__PARSO_TERMS,
            }
        }
    };
    let parse_kinds = if tabled {
        // The IR the direct form is printed from, baked and walked.
        if let Err(why) = ir.verify() {
            panic!("the grammar's walk is not its tables: {why}");
        }
        let baked: TokenStream2 = ir.bake(&runtime.to_string()).parse().expect("an expression");
        quote! {
            /// This grammar's walk: its tables in cells that say a whole
            /// step, a rule of one symbol that follows a shift or a goto
            /// of itself written with it. Checked as the macro expanded.
            static __PARSO_WALK: #runtime::ir_walk::ParseIr = #baked;

            /// Parses dense token kinds into a reduce tape, appending to
            /// `tape`: this grammar's LR(1) tables walked as data, with
            /// the decisions and errors of `Lr::parse`. `pos` in an error
            /// indexes `kinds`, and a kind this grammar doesn't use is an
            /// error there. Inputs past `u32::MAX` tokens panic.
            ///
            /// What a refused input leaves in `tape` is not what the tables
            /// would have: a rule of one symbol that always follows a shift
            /// or a goto is written with it, before the token after it is
            /// looked at. A caller that reads the tape after an error reads
            /// no parse.
            pub fn parse_kinds(
                kinds: &[u8],
                tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
            ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
                ::core::assert!(kinds.len() <= u32::MAX as usize);
                // Room for two reductions a token, so the walk seldom grows it.
                tape.reserve(kinds.len() * 2);
                __PARSO_WALK.walk(kinds, &__PARSO_COL, tape).map_err(|pos| __parso_error(kinds, pos))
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
        ///
        /// What a refused input leaves in `tape` is not what the tables
        /// would have: a rule of one symbol that always follows a shift
        /// or a goto is written with it, before the token after it is
        /// looked at. A caller that reads the tape after an error reads
        /// no parse.
        pub fn parse_kinds(
            kinds: &[u8],
            tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
        ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
            ::core::assert!(kinds.len() <= u32::MAX as usize);
            // Room for two reductions a token, so the walk seldom grows it.
            tape.reserve(kinds.len() * 2);
            let mut stack: ::std::vec::Vec<u16> = ::std::vec::Vec::with_capacity(64);
            let mut state: u16 = #initial;
            let mut pos = 0usize;
            // The tape is the walk's own while it walks, its length and
            // its room in the walk's hands and not behind the caller's.
            let out = tape;
            let mut own = ::core::mem::take(out);
            let tape = &mut own;
            let walked = 'walk: loop {
                let kind = kinds.get(pos).copied();
                #[allow(unreachable_patterns)]
                match state {
                    #(#state_arms)*
                    _ => ::core::unreachable!("states are closed under the tables"),
                }
            };
            *out = own;
            walked
        }
        }
    };

    Some(quote! {
        #(#kind_consts)*

        #tables
        const __PARSO_RULE_SYMS: [&[#runtime::tape::RuleSym]; #rules] = [#(#rule_syms)*];
        static __PARSO_RULE_NODES: [Node; #rules] = [#(#rule_nodes)*];
        static __PARSO_RULE_PRODS: [::core::option::Option<Prod>; #rules] = [#(#rule_prods)*];

        /// One rule's shape, by a tape's rule id.
        pub fn rule_shape(rule: #runtime::lr::RuleId) -> #runtime::tape::RuleShape<'static, Node, Prod> {
            let r = rule.0 as usize;
            #runtime::tape::RuleShape {
                node: &__PARSO_RULE_NODES[r],
                prod: __PARSO_RULE_PRODS[r].as_ref(),
                syms: __PARSO_RULE_SYMS[r],
            }
        }

        /// Every rule shape, indexed by a tape's rule ids, as `Tree::fold`
        /// and `Tree::to_ast` read them.
        pub fn rule_shapes() -> [#runtime::tape::RuleShape<'static, Node, Prod>; #rules] {
            ::core::array::from_fn(|r| rule_shape(#runtime::lr::RuleId(r as u16)))
        }

        #parse_kinds
    })
}
