//! The direct-coded LR tier: the tables `Lr::try_compile` builds, emitted
//! as one `match` per state over dense token kinds. Safe Rust, a heap
//! stack, and the same decisions and errors as `Lr::parse`, which stays
//! the reference tier.

use parso_core::lr::{Action, ExpectedTerm, Lr};
use parso_core::tape::RuleSym;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};

/// Past this many states the emitted `match` costs more compile time and
/// code than the tier is worth, so the grammar stays on the tables.
const MAX_DIRECT_STATES: usize = 2048;

type MacroLr<'g> = Lr<char, &'g str, &'g str, &'g str>;

/// The module items of the direct tier, or `None` past the state limit.
/// `kind_of` is the pattern for a terminal's lexer kind.
pub(super) fn direct_lr(
    lr: &MacroLr<'_>,
    runtime: &TokenStream2,
    node_of: &dyn Fn(&str) -> proc_macro2::Ident,
    prod_of: &dyn Fn(&str) -> proc_macro2::Ident,
    kind_of: &dyn Fn(&ExpectedTerm<char, &str>) -> TokenStream2,
) -> Option<TokenStream2> {
    let plan = lr.plan();
    let states = plan.states();
    if states > MAX_DIRECT_STATES {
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

    Some(quote! {
        #(#kind_consts)*

        const __PARSO_EXPECTED: &[&[#runtime::lr::ExpectedTerm<char, &'static str>]] =
            &[#(#expected_rows)*];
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
    })
}
