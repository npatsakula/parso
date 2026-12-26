//! The emitted LR walk: the grammar's `ParseIr`, printed as one `match`
//! per state over dense token kinds, or past `MAX_DIRECT_STATES` baked
//! and walked by `ParseIr::step`. Safe Rust, a heap stack, and the same
//! decisions and errors as `Lr::parse`, which stays the reference. The
//! tables are written out as data beside it for what an error says.
//!
//! Either way the walk is one run, [`Parser::advance`] and the batch fold
//! both: a caller's own parser takes a token at a time and passes each
//! reduction to its callback as the walk makes it, and the batch gives the
//! run the tokens itself. Direct-coded, the run is a `match` on the state
//! the cursor keeps; from tables, it is the proved step of `ir_walk` taken
//! from the top of the stack, the same step the interpreter's own batch
//! folds. A refusal is said by walking the kinds again, cold: the batch has
//! them, and a parser keeps the ones it was given.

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

/// Past this many walked states, direct-coded LR factors state dispatch into
/// one call-free `#[inline(never)]` function returning a packed step code,
/// stores gotos/landings in static tables, and routes `__parso_reduce_kinds`
/// through a single non-generic `#[inline(never)]` dyn-callback entry point.
const COMPACT_DIRECT_STATES: usize = 128;

type MacroLr<'g> = Lr<char, &'g str, &'g str, &'g str>;

/// The module items of the direct tier, or `None` for tables past what
/// their written-out form can number. `tables` is the grammar asking to
/// be walked from them. `kind_of` is the pattern for a terminal's lexer
/// kind.
pub(super) fn direct_lr(
    lr: &MacroLr<'_>,
    tables: bool,
    is_bytes: bool,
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
    let mut land_map: std::collections::HashMap<&[u16], u16> = std::collections::HashMap::new();
    let mut lands: Vec<&[u16]> = Vec::new();
    let mut land_ids_ok = true;
    for s in 0..states {
        for c in 0..plan.cols() {
            if let Cell::Shift(landing) = ir.cell(s, Col(c as u32)) {
                if !landing.rules.is_empty() && !land_map.contains_key(landing.rules) {
                    if lands.len() >= 0x7FFF {
                        land_ids_ok = false;
                        break;
                    }
                    let id = (lands.len() + 1) as u16;
                    lands.push(landing.rules);
                    land_map.insert(landing.rules, id);
                }
            }
        }
        if !land_ids_ok {
            break;
        }
        for nt in 0..plan.nonterminals() {
            if let Some(landing) = ir.goto(s, Nt(nt as u32)) {
                if !landing.rules.is_empty() && !land_map.contains_key(landing.rules) {
                    if lands.len() >= 0x7FFF {
                        land_ids_ok = false;
                        break;
                    }
                    let id = (lands.len() + 1) as u16;
                    lands.push(landing.rules);
                    land_map.insert(landing.rules, id);
                }
            }
        }
        if !land_ids_ok {
            break;
        }
    }
    let compact = !tabled && states > COMPACT_DIRECT_STATES && land_ids_ok && plan.rules() < 0x7FFE;
    let goto_fn = |nt: usize| format_ident!("__parso_goto_{}", nt);
    // Where a shift or a goto lands, as the walk takes it: the rules of
    // one symbol on the way, and the state it ends in. The rules are said
    // through `reduce` one by one, straight on, each where the walk makes
    // it; where `reduce` says pause at one, the rules after it are kept
    // (`cursor.landing`) for the step after, and the walk stops with what
    // is left of the landing said then. A shift that lands says them
    // itself; a goto is asked for where it lands and where it was paused,
    // the rule that asked for it having had the say first, and says
    // nothing (`say_rules` false) where that rule paused the walk, keeping
    // them all for the step after.
    let landed = |landing: Landing<'_>, shift: bool| -> TokenStream2 {
        let (rules, next) = (landing.rules, landing.state as u16);
        match (rules.is_empty(), shift) {
            (true, true) => quote! { cursor.state = #next; return Outcome::NeedInput; },
            (true, false) => quote! { (#next, false) },
            (false, true) => {
                let calls = rules.iter().enumerate().map(|(i, &r)| {
                    let rest = &rules[i + 1..];
                    quote! {
                        if let Control::Pause = reduce.reduce(#runtime::lr::RuleId(#r), cursor.pos as u32) {
                            cursor.landing = &[#(#rest),*];
                            return Outcome::Output;
                        }
                    }
                });
                quote! {
                    cursor.state = #next;
                    #(#calls)*
                    return Outcome::NeedInput;
                }
            }
            (false, false) => {
                let calls = rules.iter().enumerate().map(|(i, &r)| {
                    let rest = &rules[i + 1..];
                    quote! {
                        if let Control::Pause = reduce.reduce(#runtime::lr::RuleId(#r), pos as u32) {
                            *landing = &[#(#rest),*];
                            return (#next, true);
                        }
                    }
                });
                quote! {
                    if !say_rules {
                        *landing = &[#(#rules),*];
                        (#next, true)
                    } else {
                        #(#calls)*
                        (#next, false)
                    }
                }
            }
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
            const #name: u16 = {
                #[allow(unused_imports)]
                use super::*;
                #k as u16
            };
        })
    });

    // A reduction as a state makes it: the rule is said, and if that
    // paused the walk its effect is still made, the states taken off and
    // the goto gone on from, with what the goto has to say kept for the
    // step after. Otherwise the goto says it, and the walk goes on to
    // look at the same token from where it landed.
    let reduce = |rule: usize| -> TokenStream2 {
        let id = rule as u16;
        let n = plan.rule_len(RuleId(id));
        let goto = goto_fn(plan.rule_lhs(RuleId(id)).0 as usize);
        // The stack is the states under the one the walk is in; a rule of
        // nothing puts that one under it instead of taking any off, and a
        // rule of one leaves the stack length unchanged.
        let (pop, top) = match n {
            0 => (quote! { stack.push(cursor.state); }, quote! { cursor.state }),
            1 => (quote! { let under = stack[stack.len() - 1]; }, quote! { under }),
            _ => (
                quote! {
                    let at = stack.len() - #n;
                    let under = stack[at];
                    stack.truncate(at + 1);
                },
                quote! { under },
            ),
        };
        quote! {
            let paused = ::core::matches!(reduce.reduce(#runtime::lr::RuleId(#id), cursor.pos as u32), Control::Pause);
            #pop
            // The goto says what it has to say, and keeps the rest where the
            // walk was paused; its `next` is a word, so the walk's state
            // stays one of the known few to the compiler.
            let (next, stopped) = #goto(#top, cursor.pos, reduce, !paused, &mut cursor.landing);
            cursor.state = next;
            if stopped || paused {
                return Outcome::Output;
            }
            continue 'walk;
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
                quote! { __PARSO_EOF }
            } else {
                let k = kind_const(c);
                quote! { #k }
            };
            match by_cell.iter_mut().find(|(a, _)| *a == cell) {
                Some((_, pats)) => pats.push(pat),
                None => by_cell.push((cell, vec![pat])),
            }
        }
        let arms = by_cell.into_iter().map(|(cell, pats)| match cell {
            Cell::Refuse => unreachable!("a refusal is no arm"),
            Cell::Shift(landing) => {
                let land = landed(landing, true);
                quote! {
                    #(#pats)|* => {
                        stack.push(cursor.state);
                        cursor.pos += 1;
                        cursor.la = ::core::option::Option::None;
                        #land
                    }
                }
            }
            Cell::Reduce { rule, .. } => {
                let code = reduce(rule.0 as usize);
                quote! { #(#pats)|* => { #code } }
            }
            Cell::Accept => quote! {
                #(#pats)|* => {
                    cursor.status = Status::Finished;
                    return Outcome::Finished;
                }
            },
        });
        quote! {
            #sid => match kind {
                #(#arms)*
                _ => {
                    cursor.status = Status::Refused;
                    return Outcome::Refused;
                }
            },
        }
    });

    // A goto groups identical landings so shared targets collapse to a single
    // arm, and inlines tiny gotos regardless of total state count.
    let goto_fns = (0..plan.nonterminals()).map(|nt| {
        let name = goto_fn(nt);
        let mut by_landing: Vec<(Landing<'_>, Vec<u16>)> = Vec::new();
        for s in 0..states {
            if let Some(landing) = ir.goto(s, Nt(nt as u32)) {
                match by_landing.iter_mut().find(|(l, _)| *l == landing) {
                    Some((_, pats)) => pats.push(s as u16),
                    None => by_landing.push((landing, vec![s as u16])),
                }
            }
        }
        let inline = (by_landing.len() <= 2).then(|| quote! { #[inline] });
        let body = if by_landing.len() == 1 {
            let (landing, _) = by_landing.into_iter().next().unwrap();
            let land = landed(landing, false);
            quote! { #land }
        } else {
            let arms = by_landing.into_iter().map(|(landing, pats)| {
                let land = landed(landing, false);
                quote! { #(#pats)|* => { #land } }
            });
            quote! {
                match top {
                    #(#arms)*
                    _ => ::core::unreachable!("goto exists for reachable reduction"),
                }
            }
        };
        quote! {
            #inline
            #[allow(dead_code, unused_variables)]
            fn #name<R>(
                top: u16,
                pos: usize,
                reduce: &mut R,
                say_rules: bool,
                landing: &mut &'static [u16],
            ) -> (u16, bool)
            where
                R: Reduce,
            {
                #body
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
        /// again and each terminal asked of the tables. The walk keeps no
        /// stack of the moment it first looked at the token there, and the
        /// reductions the token itself set off before it was refused would
        /// say a different thing of the stack they left; the kinds, which
        /// the batch has and a parser keeps, say it exactly.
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
    // The parser: the walk as a caller's own value, one step at a time.
    // Its scalars are kept apart from the stack's buffer in a `Cursor`,
    // which has no drop of its own: a value holding a buffer is one
    // object to the compiler, kept in memory, and a run's state and
    // position are better in registers, where the walk from tables had
    // them. The batch fold takes the parser apart for just that and
    // gives the run the token itself; a caller of `advance` has the
    // parser whole, and the run is the same.
    //
    // Both tiers have the one session, and differ only in where the walk's
    // state is: direct-coded, in the cursor, a word the compiler keeps in
    // a register and knows to be one of its few, with the stack under it
    // holding the states a symbol was taken in; from tables, on top of the
    // stack, as `ParseIr::step` reads and leaves it, each step taken from
    // the walk the interpreter's batch folds.
    let (stack_elem, cursor_state, cursor_start, stack_new, stack_start, sink_stack_start, walk) = if tabled {
        let stack_new = quote! {{
            let mut stack = ::std::vec::Vec::with_capacity(64);
            stack.push(#initial as u32);
            stack
        }};
        (
            quote! { u32 },
            quote! {},
            quote! {},
            stack_new,
            quote! { self.stack.push(#initial as u32); },
            quote! { stack.push(#initial as u32); },
            quote! {
                /// The walk from the tables, the same run for
                /// [`Parser::advance`] and for the batch fold: the column
                /// of `kind` (`__PARSO_EOF` for the end of input) looked
                /// up, and then the steps, each reduction and each rule of
                /// a landing passed to `reduce` as it is made. Where
                /// `reduce` says pause, at a reduction or among a landing's
                /// rules, the walk stops with what is left of the landing
                /// kept in the cursor, said first by the step after; the
                /// state it goes on from is on top of the stack, where the
                /// step put it. A kind no rule names is refused there.
                #[inline]
                fn __parso_run<R>(cursor: &mut Cursor, stack: &mut ::std::vec::Vec<u32>, kind: u16, reduce: &mut R) -> Outcome
                where
                    R: Reduce,
                {
                    let col = if kind == __PARSO_EOF {
                        __PARSO_WALK.eof()
                    } else {
                        let col = __PARSO_COL[kind as usize] as usize;
                        if col >= __PARSO_WALK.eof() {
                            cursor.status = Status::Refused;
                            return Outcome::Refused;
                        }
                        col
                    };
                    loop {
                        match __PARSO_WALK.step(stack, col) {
                            #runtime::ir_walk::Step::Reduced { rule, landing: after } => {
                                if let Control::Pause = reduce.reduce(rule, cursor.pos as u32) {
                                    cursor.landing = after;
                                    return Outcome::Output;
                                }
                                if let ::core::option::Option::Some(rest) = say(after, cursor.pos, reduce) {
                                    cursor.landing = rest;
                                    return Outcome::Output;
                                }
                            }
                            #runtime::ir_walk::Step::Shifted { landing: after } => {
                                cursor.pos += 1;
                                cursor.la = ::core::option::Option::None;
                                if let ::core::option::Option::Some(rest) = say(after, cursor.pos, reduce) {
                                    cursor.landing = rest;
                                    return Outcome::Output;
                                }
                                return Outcome::NeedInput;
                            }
                            #runtime::ir_walk::Step::Finished => {
                                cursor.status = Status::Finished;
                                return Outcome::Finished;
                            }
                            #runtime::ir_walk::Step::Refused => {
                                cursor.status = Status::Refused;
                                return Outcome::Refused;
                            }
                        }
                    }
                }
            },
        )
    } else if compact {
        let n_lands = lands.len();
        let land_entries = lands.iter().map(|rules| quote! { &[#(#rules),*] });
        let rule_lens = (0..rules).map(|r| plan.rule_len(RuleId(r as u16)) as u16);
        let rule_lhs_ids = (0..rules).map(|r| {
            if plan.rule_is_start(RuleId(r as u16)) {
                0u16
            } else {
                plan.rule_lhs(RuleId(r as u16)).0 as u16
            }
        });
        let mut goto_table: Vec<u32> = Vec::with_capacity(nts * states);
        for nt in 0..nts {
            for s in 0..states {
                let code = match ir.goto(s, Nt(nt as u32)) {
                    Some(landing) => {
                        let lid = if landing.rules.is_empty() { 0u32 } else { land_map[landing.rules] as u32 };
                        (lid << 16) | (landing.state as u32)
                    }
                    None => 0u32,
                };
                goto_table.push(code);
            }
        }
        let n_goto_cells = goto_table.len();
        let dispatch_arms = (0..states).map(|s| {
            let sid = s as u16;
            let mut by_code: Vec<(u32, Vec<TokenStream2>)> = Vec::new();
            for c in 0..plan.cols() {
                let cell = ir.cell(s, Col(c as u32));
                let code = match cell {
                    Cell::Refuse => continue,
                    Cell::Accept => 1u32,
                    Cell::Reduce { rule, .. } => 2u32 + rule.0 as u32,
                    Cell::Shift(landing) => {
                        let lid = if landing.rules.is_empty() { 0u32 } else { land_map[landing.rules] as u32 };
                        0x8000_0000u32 | (lid << 16) | (landing.state as u32)
                    }
                };
                let pat = if matches!(plan.term(Col(c as u32)), ExpectedTerm::Eof) {
                    quote! { __PARSO_EOF }
                } else {
                    let k = kind_const(c);
                    quote! { #k }
                };
                match by_code.iter_mut().find(|(a, _)| *a == code) {
                    Some((_, pats)) => pats.push(pat),
                    None => by_code.push((code, vec![pat])),
                }
            }
            let arms = by_code.into_iter().map(|(code, pats)| quote! { #(#pats)|* => #code, });
            quote! {
                #sid => match kind {
                    #(#arms)*
                    _ => 0u32,
                },
            }
        });
        let lands_lookup = if n_lands == 0 {
            quote! {
                let _ = land_idx;
                if paused {
                    return Outcome::Output;
                }
            }
        } else {
            quote! {
                if land_idx != 0 {
                    let rules = __PARSO_LANDS[land_idx - 1];
                    if paused {
                        cursor.landing = rules;
                        return Outcome::Output;
                    }
                    if let ::core::option::Option::Some(rest) = say(rules, cursor.pos, reduce) {
                        cursor.landing = rest;
                        return Outcome::Output;
                    }
                } else if paused {
                    return Outcome::Output;
                }
            }
        };
        let shift_lands_lookup = if n_lands == 0 {
            quote! {
                let _ = land_idx;
                return Outcome::NeedInput;
            }
        } else {
            quote! {
                if land_idx != 0 {
                    if let ::core::option::Option::Some(rest) = say(__PARSO_LANDS[land_idx - 1], cursor.pos, reduce) {
                        cursor.landing = rest;
                        return Outcome::Output;
                    }
                }
                return Outcome::NeedInput;
            }
        };
        (
            quote! { u16 },
            quote! {
                state: u16,
            },
            quote! {
                state: #initial,
            },
            quote! { ::std::vec::Vec::with_capacity(64) },
            quote! {},
            quote! {},
            quote! {
                static __PARSO_LANDS: [&[u16]; #n_lands] = [#(#land_entries),*];
                static __PARSO_RULE_LEN: [u16; #rules] = [#(#rule_lens),*];
                static __PARSO_RULE_LHS: [u16; #rules] = [#(#rule_lhs_ids),*];
                static __PARSO_GOTO: [u32; #n_goto_cells] = [#(#goto_table),*];

                #[inline(never)]
                fn __parso_dispatch(state: u16, kind: u16) -> u32 {
                    #[allow(unreachable_patterns)]
                    match state {
                        #(#dispatch_arms)*
                        _ => ::core::unreachable!("states are closed under the tables"),
                    }
                }

                /// The walk from the state it is in, on the token `kind`
                /// (`__PARSO_EOF` for the end of input), factored through the
                /// non-generic `__parso_dispatch` table so large grammars stay
                /// small and compile fast.
                #[inline]
                fn __parso_run<R>(cursor: &mut Cursor, stack: &mut ::std::vec::Vec<u16>, kind: u16, reduce: &mut R) -> Outcome
                where
                    R: Reduce,
                {
                    'walk: loop {
                        let step = __parso_dispatch(cursor.state, kind);
                        if step >= 0x8000_0000u32 {
                            stack.push(cursor.state);
                            cursor.pos += 1;
                            cursor.la = ::core::option::Option::None;
                            cursor.state = (step & 0xFFFF) as u16;
                            let land_idx = ((step >> 16) & 0x7FFF) as usize;
                            #shift_lands_lookup
                        } else if step >= 2u32 {
                            let id = (step - 2u32) as u16;
                            let paused = ::core::matches!(
                                reduce.reduce(#runtime::lr::RuleId(id), cursor.pos as u32),
                                Control::Pause
                            );
                            let n = __PARSO_RULE_LEN[id as usize] as usize;
                            let top = match n {
                                0 => {
                                    stack.push(cursor.state);
                                    cursor.state
                                }
                                1 => stack[stack.len() - 1],
                                _ => {
                                    let at = stack.len() - n;
                                    let under = stack[at];
                                    stack.truncate(at + 1);
                                    under
                                }
                            };
                            let g = __PARSO_GOTO[(__PARSO_RULE_LHS[id as usize] as usize) * #states + top as usize];
                            cursor.state = (g & 0xFFFF) as u16;
                            let land_idx = (g >> 16) as usize;
                            #lands_lookup
                            continue 'walk;
                        } else if step == 1u32 {
                            cursor.status = Status::Finished;
                            return Outcome::Finished;
                        } else {
                            cursor.status = Status::Refused;
                            return Outcome::Refused;
                        }
                    }
                }
            },
        )
    } else {
        (
            quote! { u16 },
            quote! {
                state: u16,
            },
            quote! {
                state: #initial,
            },
            quote! { ::std::vec::Vec::with_capacity(64) },
            quote! {},
            quote! {},
            quote! {
                /// The walk from the state it is in, on the token `kind`
                /// (`__PARSO_EOF` for the end of input): the same run for
                /// [`Parser::advance`] and for the batch fold, which keeps
                /// the cursor and the stack in hand and gives the token
                /// itself.
                #[inline]
                fn __parso_run<R>(cursor: &mut Cursor, stack: &mut ::std::vec::Vec<u16>, kind: u16, reduce: &mut R) -> Outcome
                where
                    R: Reduce,
                {
                    'walk: loop {
                        #[allow(unreachable_patterns)]
                        match cursor.state {
                            #(#state_arms)*
                            _ => ::core::unreachable!("states are closed under the tables"),
                        }
                    }
                }

                #(#goto_fns)*
            },
        )
    };
    // What the cursor and the parser are, said for each tier.
    let (cursor_doc, parser_doc) = if tabled {
        (
            quote! {
                /// Where the walk is between steps, apart from its stack,
                /// whose top is the state it is in: the token it looks at
                /// and the one it keeps, and what a landing has still to
                /// say. No buffer of its own, so the compiler keeps it in
                /// registers.
            },
            quote! {
                /// A parse of this grammar's token kinds in progress, its
                /// caller's to keep from one token to the next: the LR(1)
                /// walk from its tables, holding its stack of states, the
                /// position of the token it looks at and the one token of
                /// lookahead it may have, and taken one step at a time by
            },
        )
    } else {
        (
            quote! {
                /// Where the walk is between steps: the state it is in, the token
                /// it looks at and the one it keeps, and what a landing has still
                /// to say. No buffer of its own, so the compiler keeps it in
                /// registers.
            },
            quote! {
                /// A parse of this grammar's token kinds in progress, its
                /// caller's to keep from one token to the next: the direct-coded
                /// LR(1) walk, holding its stack of states, the state it is in,
                /// the position of the token it looks at and the one token of
                /// lookahead it may have, and taken one step at a time by
            },
        )
    };
    let session = quote! {
        /// What a [`Parser`] is given for the token at its position.
        #[doc(hidden)]
        #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        pub enum Input {
            /// The kind of the token at the parser's position, as the lexer
            /// numbers kinds and [`parse_kinds`] reads them: it is taken
            /// by a shift. A kind no rule names is a token refused there.
            Token(u8),
            /// Nothing stands after the tokens so far: taken by the end of
            /// input, which accepts the input, reduces what only the end
            /// reduces, or is refused as any token is.
            Eof,
            /// No input yet: the parser goes on with what it has, and says
            /// [`Progress::NeedInput`] if it has nothing to look at.
            Pending,
        }

        /// What a reduction's callback says back: whether the walk goes on.
        #[doc(hidden)]
        #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        pub enum Control {
            /// Go on: the walk makes the reduction's effect and goes on.
            Continue,
            /// Stop after this reduction: the step returns
            /// [`Progress::Output`] once the reduction's effect is made,
            /// and the next step goes on from there.
            Pause,
        }

        /// What one [`Parser::advance`] did.
        #[doc(hidden)]
        #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        pub enum Progress {
            /// The token given was shifted, so [`Parser::position`] moved
            /// on, or there was none to give and none kept: the token at
            /// the position is needed to go on. Every reduction the walk
            /// made on the way was passed to the callback.
            NeedInput,
            /// The callback said [`Control::Pause`]: the walk stopped after
            /// that reduction, its effect made. The step after, given
            /// [`Input::Pending`], says the rules a landing had still to
            /// say, if it was paused in them, and goes on.
            Output,
            /// The input is accepted, at the end of it. The parser is
            /// finished, and `advance` says so again, whatever it is given.
            Finished,
            /// The token at the position is refused, with what could have
            /// stood there as [`parse_kinds`] says it. The parser stays at
            /// this error, and says it again, until it is
            /// [`reset`](Parser::reset).
            Error(#runtime::lr::ParseError<char, &'static str>),
        }

        /// The end of input as the walk's `kind` says it: past every kind
        /// a lexer has, so one word tells a token from the end.
        const __PARSO_EOF: u16 = 0x100;

        /// The walk's status between steps: going, or done for good.
        #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        enum Status {
            Going,
            Finished,
            Refused,
        }

        #cursor_doc
        struct Cursor {
            #cursor_state
            /// The index of the token looked at: how many have been shifted.
            pos: usize,
            /// The lookahead: the token at `pos` if one was given and not
            /// yet shifted, the end of input if that was given, nothing if
            /// neither.
            la: ::core::option::Option<::core::option::Option<u8>>,
            /// The rules of a landing still to say, where the walk was
            /// paused among them; nothing otherwise.
            landing: &'static [u16],
            status: Status,
        }

        impl Cursor {
            fn start() -> Cursor {
                Cursor {
                    #cursor_start
                    pos: 0,
                    la: ::core::option::Option::None,
                    landing: &[],
                    status: Status::Going,
                }
            }
        }

        #parser_doc
        /// [`advance`](Parser::advance). Each reduction is passed to the
        /// step's callback as it is made,
        /// in the walk's order. The batch [`parse_kinds`] is the same run
        /// with a callback that goes on.
        ///
        /// A parser is reused by [`reset`](Parser::reset), which keeps the
        /// stack's room. It keeps nothing in any storage but itself: it is
        /// a value, where the caller keeps it.
        ///
        /// A refusal is said from the kinds the parser has been given,
        /// walked again cold as [`parse_kinds`] walks the caller's: the
        /// stack the refused token's own reductions leave behind would say
        /// a different thing, and keeping the stack as it stood when the
        /// token was first looked at costs the walk a good part of its
        /// speed. So a parser keeps its kinds, a byte a token, for that
        /// cold path only: a diagnostic cost of this phase, not what a
        /// bounded stream will want.
        #[doc(hidden)]
        pub struct Parser {
            /// The states under the one the walk is in.
            stack: ::std::vec::Vec<#stack_elem>,
            cursor: Cursor,
            /// The kinds the parser has been given, in order: what an
            /// error is said from, cold, as [`parse_kinds`] says one.
            kinds: ::std::vec::Vec<u8>,
        }

        impl ::core::default::Default for Parser {
            fn default() -> Parser {
                Parser::new()
            }
        }

        impl Parser {
            /// A parser at the start of an input, with room for a stack
            /// of 64 states.
            pub fn new() -> Parser {
                Parser { stack: #stack_new, cursor: Cursor::start(), kinds: ::std::vec::Vec::new() }
            }

            /// Back to the start of an input, to parse another with the
            /// same parser: the stack's room is kept.
            pub fn reset(&mut self) {
                self.stack.clear();
                #stack_start
                self.cursor = Cursor::start();
                self.kinds.clear();
            }

            /// Where the parser is: the index, among the tokens it has
            /// been given, of the one it looks at, which moves on by one
            /// with every shift. An error's `pos` is this.
            #[inline]
            pub fn position(&self) -> usize {
                self.cursor.pos
            }

            /// Takes `input` for the token at [`position`](Parser::position)
            /// and goes on until the walk has one thing to say. Every
            /// reduction it makes on the way, with the rules of one symbol
            /// a shift or a goto lands by, is passed to `reduce` as it is
            /// made, with the position after its last token, as
            /// [`parse_kinds`] writes a reduction to a tape; what `reduce`
            /// says back decides whether the walk goes on:
            ///
            /// * [`Progress::NeedInput`]: the token given was shifted, or
            ///   there was none to give and none kept: the token at
            ///   `position` is needed to go on.
            /// * [`Progress::Output`]: `reduce` said [`Control::Pause`].
            ///   The reduction it paused at was made; the walk stopped.
            ///   [`Input::Pending`] goes on from there.
            /// * [`Progress::Finished`]: the input is accepted, on the end
            ///   of input. The parser is finished.
            /// * [`Progress::Error`]: the token at `position` is refused.
            ///   The parser stays at this error until it is
            ///   [`reset`](Parser::reset).
            ///
            /// A token or the end of input is taken only when the parser
            /// has asked for input, nothing being kept: given otherwise,
            /// this panics. Once the parser is finished or has refused, it
            /// takes nothing and says [`Progress::Finished`] or the same
            /// [`Progress::Error`] again.
            #[inline]
            pub fn advance<R>(&mut self, input: Input, reduce: &mut R) -> Progress
            where
                R: ::core::ops::FnMut(#runtime::lr::RuleId, u32) -> Control,
            {
                let (cursor, stack, kinds) = (&mut self.cursor, &mut self.stack, &mut self.kinds);
                if cursor.status != Status::Going {
                    return if cursor.status == Status::Finished {
                        Progress::Finished
                    } else {
                        Progress::Error(__parso_error(kinds, cursor.pos))
                    };
                }
                match input {
                    Input::Token(k) => {
                        ::core::assert!(cursor.la.is_none() && cursor.landing.is_empty(), "a token is given only once the parser has asked for input");
                        kinds.push(k);
                        cursor.la = ::core::option::Option::Some(::core::option::Option::Some(k));
                    }
                    Input::Eof => {
                        ::core::assert!(cursor.la.is_none() && cursor.landing.is_empty(), "the end of input is given only once the parser has asked for input");
                        cursor.la = ::core::option::Option::Some(::core::option::Option::None);
                    }
                    Input::Pending => {}
                }
                // Paused in a landing's rules: the rest are said first.
                if !cursor.landing.is_empty() {
                    if let ::core::option::Option::Some(rest) = say(cursor.landing, cursor.pos, &mut Pausing(&mut *reduce)) {
                        cursor.landing = rest;
                        return Progress::Output;
                    }
                    cursor.landing = &[];
                }
                let kind = match cursor.la {
                    ::core::option::Option::Some(::core::option::Option::Some(k)) => k as u16,
                    ::core::option::Option::Some(::core::option::Option::None) => __PARSO_EOF,
                    ::core::option::Option::None => return Progress::NeedInput,
                };
                match __parso_run(cursor, stack, kind, &mut Pausing(&mut *reduce)) {
                    Outcome::NeedInput => Progress::NeedInput,
                    Outcome::Output => Progress::Output,
                    Outcome::Finished => Progress::Finished,
                    Outcome::Refused => Progress::Error(__parso_error(kinds, cursor.pos)),
                }
            }
        }

        /// What the walk says a reduction through. A callback of the
        /// parser's says back whether the walk goes on; the batch's is one
        /// that says nothing, and the walk always goes on. Said through a
        /// trait so that the batch's adapter is inlined into the walk, as
        /// a closure shim would not be, and each reduction is one call.
        trait Reduce {
            #[inline]
            fn reduce(&mut self, rule: #runtime::lr::RuleId, end: u32) -> Control;
        }

        /// The batch's callback, of the kind that says nothing back: the
        /// walk always goes on, and the walk's code for pausing is folded
        /// away where the callback is known to go on.
        impl<R> Reduce for &mut R
        where
            R: ::core::ops::FnMut(#runtime::lr::RuleId, u32) + ?::core::marker::Sized,
        {
            #[inline]
            fn reduce(&mut self, rule: #runtime::lr::RuleId, end: u32) -> Control {
                (**self)(rule, end);
                Control::Continue
            }
        }

        /// The parser's callback, of the kind that says back whether the
        /// walk goes on, behind a name so the walk sees one kind of both.
        struct Pausing<R>(R);

        impl<R> Reduce for Pausing<R>
        where
            R: ::core::ops::FnMut(#runtime::lr::RuleId, u32) -> Control,
        {
            #[inline]
            fn reduce(&mut self, rule: #runtime::lr::RuleId, end: u32) -> Control {
                (self.0)(rule, end)
            }
        }

        /// Says the rules of a landing, each as the walk would; `Some` of
        /// the rest where `reduce` says pause.
        #[inline]
        fn say<R>(rules: &'static [u16], pos: usize, reduce: &mut R) -> ::core::option::Option<&'static [u16]>
        where
            R: Reduce,
        {
            let mut rest = rules;
            while let [rule, after @ ..] = rest {
                rest = after;
                if let Control::Pause = reduce.reduce(#runtime::lr::RuleId(*rule), pos as u32) {
                    return ::core::option::Option::Some(rest);
                }
            }
            ::core::option::Option::None
        }

        /// How a run of the walk ended: waiting for the token after one it
        /// shifted, paused by the callback, done, or refused.
        #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        enum Outcome {
            NeedInput,
            Output,
            Finished,
            Refused,
        }

        #walk
    };
    // The batch fold: the parser's stack and cursor in hand, the walk's
    // state in registers where the cursor keeps it, and the run given each
    // token itself, as `advance` would.
    let stack_tls = quote! {
        ::std::thread_local! {
            static __PARSO_STACK: ::core::cell::Cell<::std::vec::Vec<#stack_elem>> =
                const { ::core::cell::Cell::new(::std::vec::Vec::new()) };
        }
    };
    let sink_body = quote! {
        let mut stack = __PARSO_STACK.with(|s| s.take());
        stack.clear();
        if stack.capacity() < 64 {
            stack.reserve(64);
        }
        #sink_stack_start
        let mut cursor = Cursor::start();
        let mut kind = kinds.first().map_or(__PARSO_EOF, |&k| k as u16);
        let mut reduce = reduce;
        let res = loop {
            match __parso_run(&mut cursor, &mut stack, kind, &mut reduce) {
                Outcome::NeedInput => kind = kinds.get(cursor.pos).map_or(__PARSO_EOF, |&k| k as u16),
                Outcome::Output => ::core::unreachable!("a callback that goes on does not pause the walk"),
                Outcome::Finished => break ::core::result::Result::Ok(()),
                Outcome::Refused => break ::core::result::Result::Err(__parso_error(kinds, cursor.pos)),
            }
        };
        if stack.capacity() <= 4096 {
            __PARSO_STACK.with(|s| s.set(stack));
        }
        res
    };
    let sink_doc = if tabled {
        quote! {
            /// Parses dense token kinds, calling `reduce` for every reduction
            /// as the walk from the tables makes it: the run of
            /// [`Parser::advance`] with a callback that goes on, given each
            /// token as it is asked for and then the end of input. This is the
            /// reduction sink used by the typed AST and the semantics;
            /// reductions already made before an error are callbacks too, as
            /// they are entries in a refused input's tape.
        }
    } else {
        quote! {
            /// Parses dense token kinds, calling `reduce` for every reduction
            /// as the direct-coded walk makes it: the run of
            /// [`Parser::advance`] with a callback that goes on, given each
            /// token as it is asked for and then the end of input. This is the
            /// reduction sink used by the typed AST and the semantics;
            /// reductions already made before an error are callbacks too, as
            /// they are entries in a refused input's tape.
        }
    };
    let sink = if compact {
        quote! {
            #stack_tls

            #[inline(never)]
            fn __parso_reduce_kinds_dyn(
                kinds: &[u8],
                reduce: &mut dyn ::core::ops::FnMut(#runtime::lr::RuleId, u32),
            ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
                ::core::assert!(kinds.len() <= u32::MAX as usize);
                #sink_body
            }

            #sink_doc
            #[doc(hidden)]
            pub fn __parso_reduce_kinds<R>(
                kinds: &[u8],
                reduce: &mut R,
            ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>>
            where
                R: ::core::ops::FnMut(#runtime::lr::RuleId, u32),
            {
                __parso_reduce_kinds_dyn(kinds, reduce)
            }
        }
    } else {
        quote! {
            #stack_tls

            #sink_doc
            #[doc(hidden)]
            pub fn __parso_reduce_kinds<R>(
                kinds: &[u8],
                reduce: &mut R,
            ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>>
            where
                R: ::core::ops::FnMut(#runtime::lr::RuleId, u32),
            {
                ::core::assert!(kinds.len() <= u32::MAX as usize);
                #sink_body
            }
        }
    };
    let parse_kinds_doc = if tabled {
        quote! {
            /// Parses dense token kinds into a reduce tape, appending to
            /// `tape`: this grammar's LR(1) tables walked as data, with
            /// the decisions and errors of `Lr::parse`. `pos` in an error
            /// indexes `kinds`, and a kind this grammar doesn't use is an
            /// error there. Inputs past `u32::MAX` tokens panic.
            ///
        }
    } else {
        quote! {
            /// Parses dense token kinds into a reduce tape, appending to
            /// `tape`: the direct-coded form of this grammar's LR(1) tables,
            /// with the decisions and errors of `Lr::parse`. `pos` in an error
            /// indexes `kinds`, and a kind this grammar doesn't use is an
            /// error there. Inputs past `u32::MAX` tokens panic.
            ///
        }
    };
    let wir_kinds = if !tabled && !is_bytes {
        let gplan = parso_core::gplan::ParsePlan::from_lr(lr);
        let nt_kinds = vec![parso_core::walk_ir::NtKind::Rule; gplan.nonterminals().len()];
        parso_core::walk_ir::WalkIr::build(&gplan, lr, &nt_kinds, None)
            .filter(|wir| crate::walk_kinds::eligible(wir))
            .map(|wir| crate::walk_kinds::emit_walk_kinds(&wir, runtime))
    } else {
        None
    };
    let parse_kinds_call = if wir_kinds.is_some() {
        quote! { let walked = __wir_parse_kinds(kinds, tape); }
    } else if compact {
        quote! {
            let mut __parso_cb = |rule, end| {
                tape.push(#runtime::tape::Reduction { rule, end });
            };
            let reduce = &mut __parso_cb;
            let walked = { #sink_body };
        }
    } else {
        quote! {
            let walked = __parso_reduce_kinds(kinds, &mut |rule, end| {
                tape.push(#runtime::tape::Reduction { rule, end });
            });
        }
    };
    let parse_kinds = quote! {
        #parse_kinds_doc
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
            tape.reserve(kinds.len().saturating_mul(2));
            let out = tape;
            let mut own = ::core::mem::take(out);
            let tape = &mut own;
            #parse_kinds_call
            *out = own;
            walked
        }

        #wir_kinds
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
            /// of itself written with it. Checked as the macro expanded,
            /// and what [`Parser::advance`], `__parso_reduce_kinds` and
            /// [`parse_kinds`] all take their steps from.
            static __PARSO_WALK: #runtime::ir_walk::ParseIr = #baked;

            #parse_kinds
        }
    } else {
        parse_kinds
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

        #session

        #sink

        #parse_kinds
    })
}
