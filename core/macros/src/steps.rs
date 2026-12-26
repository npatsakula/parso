//! `steps;`: the order a production is read in, as types.
//!
//! `choose_<rule>` tells a hand-written reader which production a token
//! begins and leaves the rest to it, so a reader that forgets a `:` still
//! compiles. Here every place inside a production is a type of its own,
//! and the only way from one to the next is the method that reads what
//! the grammar has there. A position is not `Copy` and nothing outside
//! the module can make one, so a token is read once, in order, or the
//! reader doesn't get the value it has to give back.
//!
//! Two places with the same symbols left to read are one type, named for
//! the first: after its comma `',' item rest` is where `item rest` starts.
//!
//! A terminal is read off the cursor, `take`, or from a token the reader
//! pulled before it knew what the token was, `accept`: a cursor made for
//! pulling parks a token it is asked to look at, and the readers this is
//! for pull first and decide after.
//!
//! Every position carries `K`, what the reader is owed when the
//! production it stands in is done: the position after the nonterminal
//! in the production that entered this one, or [`Root`] at the top. A
//! nonterminal in last position passes its own `K` down, so a list
//! written `item rest` comes round to the same type and a loop over it
//! type-checks with nothing nested.

use std::collections::BTreeMap;

use parso_core::gplan::PlanSym;
use parso_core::lr::{Col, ExpectedTerm, Nt, RuleId, Term};
use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};

use super::descent::{expected_term, in_words, kind_const, MacroPlan};

/// A nonterminal's name as part of an identifier: what sugar lowered to
/// is `rule$sep1`.
fn clean(name: &str) -> String {
    name.replace('$', "_")
}

struct Cx<'a, 'g> {
    plan: &'a MacroPlan<'g>,
    runtime: &'a TokenStream2,
    prod_of: &'a dyn Fn(&str) -> Ident,
    /// The place each place is the same type as: the first, in the plan's
    /// order, with the same symbols left to read. `',' pair rest` after
    /// its comma and `pair rest` at its start are one position, so a
    /// reader's loop over a separated list has one type at its head.
    same: BTreeMap<(u32, usize), (u32, usize)>,
}

impl Cx<'_, '_> {
    fn nt_name(&self, nt: u32) -> String {
        clean(self.plan.nonterminals()[nt as usize])
    }

    fn prod(&self, r: u32) -> Ident {
        (self.prod_of)(self.plan.rule_prod(r).expect("no nonterminal owns rule 0"))
    }

    fn at(&self, r: u32, d: usize) -> Ident {
        let (r, d) = self.same[&(r, d)];
        format_ident!("At_{}_{}_{}", self.nt_name(self.plan.rule_lhs(r)), self.prod(r), d)
    }

    fn enter(&self, nt: u32) -> Ident {
        format_ident!("Enter_{}", self.nt_name(nt))
    }

    fn choice(&self, nt: u32) -> Ident {
        format_ident!("Choice_{}", self.nt_name(nt))
    }

    /// The type of position `d` of rule `r` under continuation `k`, and
    /// the expression that makes it from a `k`: past the last symbol both
    /// are the continuation itself.
    fn place(&self, r: u32, d: usize, k_ty: &TokenStream2, k: &TokenStream2) -> (TokenStream2, TokenStream2) {
        if d == self.plan.rule_syms(r).len() {
            (k_ty.clone(), k.clone())
        } else {
            let at = self.at(r, d);
            (quote! { #at<#k_ty> }, quote! { #at(#k) })
        }
    }

    fn pattern(&self, col: u32) -> TokenStream2 {
        if col == self.plan.eof_col() {
            let runtime = self.runtime;
            quote! { #runtime::source::TK_END }
        } else {
            let k = kind_const(col);
            quote! { super::#k }
        }
    }
}

/// The `steps` module of a grammar that is predictive throughout, which
/// the caller checks. `describe` and `label_of` are the words
/// `choose_<rule>_expected_text` uses, a terminal's and a rule's.
pub(super) fn steps_mod(
    plan: &MacroPlan<'_>,
    start: u32,
    runtime: &TokenStream2,
    prod_of: &dyn Fn(&str) -> Ident,
    describe: &dyn Fn(&ExpectedTerm<char, &str>) -> String,
    label_of: &dyn Fn(&str) -> Option<String>,
) -> TokenStream2 {
    assert!(plan.is_ll1(), "the caller checks");
    let mut rules_of: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for r in 1..plan.rules() as u32 {
        rules_of.entry(plan.rule_lhs(r)).or_default().push(r);
    }
    let mut first_with: Vec<(Vec<PlanSym>, (u32, usize))> = Vec::new();
    let mut same = BTreeMap::new();
    for &r in rules_of.values().flatten() {
        let syms = plan.rule_syms(r);
        for d in 0..syms.len() {
            let left = &syms[d..];
            let at = match first_with.iter().find(|(l, _)| l == left) {
                Some(&(_, at)) => at,
                None => {
                    first_with.push((left.to_vec(), (r, d)));
                    (r, d)
                }
            };
            same.insert((r, d), at);
        }
    }
    let cx = Cx { plan, runtime, prod_of, same };
    let k_ty = quote! { K };
    let k = quote! { self.0 };
    let mut items = Vec::new();

    // What a refusal says: one row per terminal met in a production, one
    // per nonterminal.
    let refused_term = |col: u32| format_ident!("REFUSED_AT_{}", col);
    let refused_nt = |nt: u32| format_ident!("REFUSED_IN_{}", cx.nt_name(nt));
    let row = |name: &Ident, cols: &[u32], words: String| {
        let terms = cols.iter().map(|&c| expected_term(plan, c, runtime));
        quote! {
            static #name: Refused = Refused { expected: &[#(#terms),*], words: #words };
        }
    };
    let mut term_rows: BTreeMap<u32, TokenStream2> = BTreeMap::new();

    for (&a, rules) in &rules_of {
        let name = plan.nonterminals()[a as usize];
        let (enter, choice, refused) = (cx.enter(a), cx.choice(a), refused_nt(a));
        let starts = plan.starts(a);
        let words = label_of(name)
            .unwrap_or_else(|| in_words(starts.iter().map(|&c| describe(&plan.term(c))).collect()));
        items.push(row(&refused, &starts, words));

        // The row of the plan: every kind that selects a production, to
        // that production's first position.
        let mut variants = Vec::new();
        let mut arms = Vec::new();
        for &r in rules {
            let prod = cx.prod(r);
            let (first_ty, first) = cx.place(r, 0, &k_ty, &k);
            variants.push(quote! { #prod(#first_ty), });
            let pats: Vec<TokenStream2> = starts
                .iter()
                .filter(|&&c| plan.predicted(Nt(a), Col(c)) == Some(RuleId(r as u16)))
                .map(|&c| cx.pattern(c))
                .collect();
            if !pats.is_empty() {
                arms.push(quote! {
                    #(#pats)|* => ::core::result::Result::Ok(#choice::#prod(#first)),
                });
            }
        }
        // One production is no choice: its first position without a look.
        let only = match rules[..] {
            [r] => {
                let (first_ty, first) = cx.place(r, 0, &k_ty, &k);
                quote! {
                    /// The rule's one production, at its first position.
                    /// Nothing is looked at: the step that reads its first
                    /// token is what refuses another.
                    #[inline(always)]
                    pub fn only(self) -> #first_ty {
                        #first
                    }
                }
            }
            _ => TokenStream2::new(),
        };
        // Nothing or one thing: the kinds that select the empty production
        // tell them apart, and any other token is the other's to refuse.
        let empty: Vec<u32> = rules.iter().copied().filter(|&r| plan.rule_syms(r).is_empty()).collect();
        let unless_empty = match (rules.len(), &empty[..]) {
            (2, &[nil]) => {
                let other = *rules.iter().find(|&&r| r != nil).expect("two rules");
                let (nil_prod, other_prod) = (cx.prod(nil), cx.prod(other));
                let (first_ty, first) = cx.place(other, 0, &k_ty, &k);
                let _ = first_ty;
                let pats: Vec<TokenStream2> = starts
                    .iter()
                    .filter(|&&c| plan.predicted(Nt(a), Col(c)) == Some(RuleId(nil as u16)))
                    .map(|&c| cx.pattern(c))
                    .collect();
                quote! {
                    /// [`choose`](Self::choose) without the refusal, for a
                    /// rule that is nothing or one thing: the empty
                    /// production on a kind that selects it, and on any
                    /// other the one production there is, whose own first
                    /// step refuses a token that doesn't start it. One
                    /// compare where `choose` asks about every kind.
                    #[inline(always)]
                    pub fn unless_empty(self, kind: u8) -> #choice<K> {
                        match kind {
                            #(#pats)|* => #choice::#nil_prod(self.0),
                            _ => #choice::#other_prod(#first),
                        }
                    }
                }
            }
            _ => TokenStream2::new(),
        };
        let begin = format_ident!("begin_{}", cx.nt_name(a));
        let enter_doc = format!(
            "Before a `{name}`: [`choose`](Self::choose) says which production the next \
             token selects."
        );
        let choice_doc = format!("The productions of `{name}`, each at its first position.");
        let begin_doc = format!("Before a `{name}` that nothing in this grammar is waiting for.");
        items.push(quote! {
            #[doc = #enter_doc]
            #[must_use = "a position that isn't moved on from is a token that isn't read"]
            pub struct #enter<K>(K);

            #[doc = #choice_doc]
            #[must_use = "a position that isn't moved on from is a token that isn't read"]
            pub enum #choice<K> {
                #(#variants)*
            }

            impl<K> #enter<K> {
                /// The production a token of this kind selects: the one it
                /// begins, or an empty one it may follow. Nothing is read.
                #[inline(always)]
                pub fn choose(self, kind: u8) -> ::core::result::Result<#choice<K>, &'static Refused> {
                    match kind {
                        #(#arms)*
                        _ => ::core::result::Result::Err(&#refused),
                    }
                }

                #only

                #unless_empty
            }

            #[doc = #begin_doc]
            #[inline(always)]
            pub fn #begin() -> #enter<Root> {
                #enter(Root(()))
            }
        });

        for &r in rules {
            let syms = plan.rule_syms(r);
            for (d, sym) in syms.iter().enumerate() {
                if cx.same[&(r, d)] != (r, d) {
                    continue;
                }
                let at = cx.at(r, d);
                let (next_ty, next) = cx.place(r, d + 1, &k_ty, &k);
                let prod = plan.rule_prod(r).expect("no nonterminal owns rule 0");
                let method = match *sym {
                    PlanSym::Term(col) => {
                        let term = plan.term(col);
                        let refused = refused_term(col);
                        term_rows.entry(col).or_insert_with(|| row(&refused, &[col], describe(&term)));
                        let pat = cx.pattern(col);
                        match term {
                            ExpectedTerm::Term(Term::Payload(_)) => quote! {
                                /// Reads the token that stands here and hands it over
                                /// with the position after it.
                                #[inline(always)]
                                pub fn take<S: #runtime::source::Toks>(
                                    self,
                                    cur: &mut S,
                                ) -> ::core::result::Result<(#runtime::source::Tok, #next_ty), &'static Refused> {
                                    if #runtime::source::Kinds::peek_kind(cur) == #pat {
                                        ::core::result::Result::Ok((#runtime::source::Toks::take(cur), #next))
                                    } else {
                                        ::core::result::Result::Err(&#refused)
                                    }
                                }

                                /// Reads a token already pulled, if it is the one
                                /// that stands here, and hands it over with the
                                /// position after it.
                                #[inline(always)]
                                pub fn accept(
                                    self,
                                    held: Held,
                                ) -> ::core::result::Result<(#runtime::source::Tok, #next_ty), (&'static Refused, #runtime::source::Tok)> {
                                    if held.0.kind == #pat {
                                        ::core::result::Result::Ok((held.0, #next))
                                    } else {
                                        ::core::result::Result::Err((&#refused, held.0))
                                    }
                                }
                            },
                            _ => quote! {
                                /// Reads the token that stands here.
                                #[inline(always)]
                                pub fn take<S: #runtime::source::Kinds>(
                                    self,
                                    cur: &mut S,
                                ) -> ::core::result::Result<#next_ty, &'static Refused> {
                                    if #runtime::source::Kinds::peek_kind(cur) == #pat {
                                        #runtime::source::Kinds::advance(cur);
                                        ::core::result::Result::Ok(#next)
                                    } else {
                                        ::core::result::Result::Err(&#refused)
                                    }
                                }

                                /// Reads a token already pulled, if it is the one
                                /// that stands here.
                                #[inline(always)]
                                pub fn accept(
                                    self,
                                    held: Held,
                                ) -> ::core::result::Result<#next_ty, (&'static Refused, #runtime::source::Tok)> {
                                    if held.0.kind == #pat {
                                        ::core::result::Result::Ok(#next)
                                    } else {
                                        ::core::result::Result::Err((&#refused, held.0))
                                    }
                                }
                            },
                        }
                    }
                    PlanSym::Nt(b) => {
                        let enter_b = cx.enter(b);
                        let inner = plan.nonterminals()[b as usize];
                        let delegated_doc = format!(
                            "Says that one `{inner}` was read from the cursor by something else: \
                             another reader, a skip. Nothing checks it here."
                        );
                        quote! {
                            /// Goes into the rule that stands here; reading it
                            /// to its end gives the position after it.
                            #[inline(always)]
                            pub fn enter(self) -> #enter_b<#next_ty> {
                                #enter_b(#next)
                            }

                            #[doc = #delegated_doc]
                            #[inline(always)]
                            pub fn delegated(self) -> #next_ty {
                                #next
                            }
                        }
                    }
                };
                let also = cx.same.iter().filter(|&(&here, &first)| first == (r, d) && here != first).count();
                let doc = format!(
                    "In `{name}`'s production `{prod}`, before its symbol {d}{}.",
                    match also {
                        0 => String::new(),
                        n => format!(", and the {n} other places with the same symbols left to read"),
                    }
                );
                // A place a rule was read up to is where a reader that
                // hands control back between tokens is when it is called
                // again, and no value can carry it there.
                let resumed = match d.checked_sub(1).map(|before| syms[before]) {
                    Some(PlanSym::Nt(b)) => {
                        let inner = plan.nonterminals()[b as usize];
                        let resumed_doc = format!(
                            "Says that the reader is back here: that calls before this one read                              `{prod}` up to its `{inner}` and that `{inner}` since. It is for a                              reader whose caller comes back between tokens, which can keep no                              position across the calls, or copies itself to look ahead. Like                              [`delegated`](Self::delegated) on the place before, nothing checks it."
                        );
                        quote! {
                            impl #at<Root> {
                                #[doc = #resumed_doc]
                                #[inline(always)]
                                pub fn resumed() -> Self {
                                    #at(Root(()))
                                }
                            }
                        }
                    }
                    _ => TokenStream2::new(),
                };
                items.push(quote! {
                    #[doc = #doc]
                    #[must_use = "a position that isn't moved on from is a token that isn't read"]
                    pub struct #at<K>(K);

                    impl<K> #at<K> {
                        #method
                    }

                    #resumed
                });
            }
        }
    }

    let term_rows = term_rows.values();
    let enter_start = cx.enter(start);
    let begin_start = format_ident!("begin_{}", cx.nt_name(start));
    quote! {
        /// The grammar's productions as positions a reader moves through:
        /// each is a type, and the one way on from it reads what the
        /// grammar has there. `K` is what the reader is owed when the
        /// production is done.
        #[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]
        pub mod steps {
            /// What stood where a step wanted something else: the terminals
            /// it would have taken, and the same in words for a message.
            #[derive(Debug, PartialEq)]
            pub struct Refused {
                pub expected: &'static [#runtime::lr::ExpectedTerm<char, &'static str>],
                pub words: &'static str,
            }

            /// What a reader that began at the top is owed: nothing more.
            #[derive(Debug)]
            pub struct Root(());

            /// A token pulled from the cursor that no step has read yet.
            /// A cursor made for pulling pays for a look ahead, so a reader
            /// may pull first: `choose` on the
            /// token's kind, then `accept` at the position that reads it.
            /// It is not `Copy` and only [`pull`] makes one, so the token a
            /// step accepts is one the cursor gave, once.
            #[must_use = "a token pulled and dropped is a token nothing read"]
            pub struct Held(#runtime::source::Tok);

            impl Held {
                /// The token's kind, for `choose`.
                #[inline(always)]
                pub fn kind(&self) -> u8 {
                    self.0.kind
                }

                /// The token, for an error about it.
                #[inline(always)]
                pub fn tok(&self) -> #runtime::source::Tok {
                    self.0
                }
            }

            /// Takes the next token off the cursor, to be read by a step.
            #[inline(always)]
            pub fn pull<S: #runtime::source::Toks>(cur: &mut S) -> Held {
                Held(#runtime::source::Toks::take(cur))
            }

            impl Root {
                /// Spends what reading a whole rule yields to hand back what
                /// was made of it. A reader that ends in this can't stop
                /// short of its rule's end: it would have no `Root` to
                /// spend.
                #[inline(always)]
                pub fn give<T>(self, value: T) -> T {
                    value
                }
            }

            /// Before the start rule.
            #[inline(always)]
            pub fn begin() -> #enter_start<Root> {
                #begin_start()
            }

            #(#term_rows)*
            #(#items)*
        }
    }
}
