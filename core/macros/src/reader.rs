//! `reader;`: the grammar's own cursor for a reader written by hand.
//!
//! It is `parso_core::read::Reader` over the lexer's `Ahead`, in a type
//! of the grammar's with a method a rule: `next_<rule>` and
//! `peek_<rule>` for each `choose`, which ask the plan's row what the
//! token ahead begins, and `skip_<rule>` for each `skip`, which runs
//! the recognizer. Nothing is decided here that `choose` and `skip`
//! didn't decide.

use crate::descent::{kind_const, MacroPlan};
use parso_core::gplan::PlanSym;
use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};

/// Whether every production of `nt` begins with a token, so that the
/// token `choose` goes by is the production's own first and never one
/// an empty production is followed by.
pub(super) fn begins_with_a_token(plan: &MacroPlan<'_>, nt: u32, seen: &mut Vec<u32>) -> bool {
    if seen.contains(&nt) {
        return false;
    }
    seen.push(nt);
    let every = (1..plan.rules() as u32).filter(|&r| plan.rule_lhs(r) == nt).all(|r| {
        match plan.rule_syms(r).first() {
            None => false,
            Some(PlanSym::Term(_)) => true,
            Some(PlanSym::Nt(first)) => begins_with_a_token(plan, *first, seen),
        }
    });
    seen.pop();
    every
}

/// A `choose` rule: its name and whether it gets a `next_<rule>`.
pub(super) struct Chosen<'a> {
    pub rule: &'a Ident,
    pub takes: bool,
}

/// A `skip` rule: its name and what an error says was expected.
pub(super) struct Skipped<'a> {
    pub rule: &'a Ident,
    pub words: String,
}

/// The line of the reader's doc that says which rules have no
/// `next_<rule>`, so that one looked for and not found is explained
/// where the type is hovered over.
fn peek_alone(chosen: &[Chosen<'_>]) -> String {
    let alone: Vec<String> = chosen.iter().filter(|c| !c.takes).map(|c| format!("`{}`", c.rule)).collect();
    if alone.is_empty() {
        return String::new();
    }
    format!(
        "\n\nNo `next_<rule>` for {}: a production of it begins with no token of its own, so the \
         token ahead may be what follows the rule. It has `peek_<rule>`.",
        alone.join(", ")
    )
}

pub(super) fn reader(
    plan: &MacroPlan<'_>,
    runtime: &TokenStream2,
    tokens: &syn::Path,
    grammar: &Ident,
    chosen: &[Chosen<'_>],
    skipped: &[Skipped<'_>],
    words: &dyn Fn(u32) -> String,
) -> TokenStream2 {
    let read = quote! { #runtime::read };
    let syntax_error = quote! { #runtime::error::Error };
    let kinds = (0..plan.eof_col()).map(|col| {
        let (kind, said) = (kind_const(col), words(col));
        quote! { #kind => #said, }
    });
    let chooses = chosen.iter().map(|Chosen { rule, takes }| {
        let (choose, peek, next) =
            (format_ident!("choose_{}", rule), format_ident!("peek_{}", rule), format_ident!("next_{}", rule));
        let peek_doc = format!(
            "The production of `{rule}` the next token selects, the token not taken: \
             [`{choose}`] of its kind. `None` where no `{rule}` can be read, the end of \
             the input and a lexing error among them."
        );
        let next_doc = format!(
            "Takes the token a `{rule}` begins with and says which production it begins. \
             Any other token is an error, `expected <what>, found <the token>`, and is not taken."
        );
        let next = takes.then(|| quote! {
            #[doc = #next_doc]
            #[inline]
            pub fn #next(&mut self, what: &str) -> ::core::result::Result<(Prod, Token), #syntax_error> {
                let token = self.0.lexer().token();
                match #choose(self.0.lexer().kind()) {
                    ::core::option::Option::Some(prod) => {
                        self.0.bump();
                        ::core::result::Result::Ok((prod, token))
                    }
                    ::core::option::Option::None => ::core::result::Result::Err(self.refused(what)),
                }
            }
        });
        quote! {
            #[doc = #peek_doc]
            #[inline]
            pub fn #peek(&self) -> ::core::option::Option<Prod> {
                #choose(self.0.lexer().kind())
            }

            #next
        }
    });
    let skips = skipped.iter().map(|Skipped { rule, words }| {
        let skip = format_ident!("skip_{}", rule);
        let doc = format!(
            "Passes over one `{rule}` by the grammar's recognizer for it, [`{skip}`], so \
             what nobody reads is held to the rules that what somebody reads is."
        );
        let over = format_ident!("__skip_{}_ahead", rule);
        quote! {
            #[doc = #doc]
            pub fn #skip(&mut self) -> ::core::result::Result<(), #syntax_error> {
                match self.0.recognize(#over) {
                    ::core::result::Result::Ok(()) => ::core::result::Result::Ok(()),
                    ::core::result::Result::Err(_) => ::core::result::Result::Err(self.refused(#words)),
                }
            }
        }
    });
    // Each recognizer over this lexer, as a function of no type
    // parameter: compiled once, where the grammar is, and not again in
    // every crate that reads with an error type of its own.
    let recognizers = skipped.iter().map(|Skipped { rule, .. }| {
        let (skip, over) = (format_ident!("skip_{}", rule), format_ident!("__skip_{}_ahead", rule));
        quote! {
            #[doc(hidden)]
            #[inline(never)]
            pub fn #over(
                ahead: &mut read_lexed::Ahead<'_>,
                stack: &mut ::std::vec::Vec<u16>,
            ) -> ::core::result::Result<(), u16> {
                #skip(ahead, stack)
            }
        }
    });
    let doc = format!(
        "A cursor over one input of `{grammar}`, for a reader written by hand: the tokens \
         one at a time, and for the rules the grammar has `choose` and `skip` for, what \
         the next token begins and a way past what nobody reads; a read is refused with \
         an [`Error`]({}).\n\n\
         It derefs to the cursor every grammar has, `parso::read::Reader`, with `pos`, \
         `next`, `peek`, `text`, `is_done` and `error_here`, and `lexer` for what the lexer has of its own.{}",
        "::parso::Error",
        peek_alone(chosen)
    );
    quote! {
        #[allow(unused_imports)]
        mod read_lexed {
            use super::super::*;
            pub type Ahead<'i> = #tokens::Ahead<'i>;
            pub type Text = #tokens::Text;
            #[inline]
            pub fn ahead(input: &Text) -> Ahead<'_> {
                #tokens::ahead(input)
            }
        }

        /// What an error calls a token of this kind: its `label`, or
        /// the name it is written by in the grammar.
        #[cold]
        #[allow(unreachable_patterns)]
        pub fn kind_words(kind: u8) -> &'static str {
            match kind {
                #(#kinds)*
                _ => "end of input",
            }
        }

        #(#recognizers)*

        #[allow(unused_imports)]
        use #read::Lookahead as _;

        /// A token as [`Reader`] hands one out.
        pub type Token = <read_lexed::Ahead<'static> as #read::Lookahead<'static>>::Token;

        #[doc = #doc]
        pub struct Reader<'i>(#read::Reader<'i, read_lexed::Ahead<'i>>);

        /// A copy of the cursor where its lexer can be copied: a place
        /// to come back to.
        impl<'i> ::core::clone::Clone for Reader<'i>
        where
            #read::Reader<'i, read_lexed::Ahead<'i>>: ::core::clone::Clone,
        {
            fn clone(&self) -> Self {
                Reader(::core::clone::Clone::clone(&self.0))
            }
        }

        impl<'i> Reader<'i> {
            /// A cursor at the start of `input`.
            pub fn new(input: &'i read_lexed::Text) -> Self {
                Reader(#read::Reader::over(read_lexed::ahead(input)))
            }

            /// A cursor over a pre-constructed lexer lookahead.
            #[doc(hidden)]
            #[inline]
            pub fn from_ahead(ahead: read_lexed::Ahead<'i>) -> Self {
                Reader(#read::Reader::over(ahead))
            }

            /// The error for a token taken that is not `what`:
            /// `expected <what>, found <the token>`, at the token.
            #[cold]
            pub fn unexpected(&self, token: Token, what: &str) -> #syntax_error {
                self.0.unexpected(token, what, kind_words(<read_lexed::Ahead<'i> as #read::Lookahead<'i>>::kind_of(token)))
            }

            /// The error for a token taken that is a value of another
            /// kind than a typed read wants: `expected <what>, found
            /// <the token>`, a [`parso::ErrorKind::Type`](::parso::ErrorKind::Type).
            #[cold]
            pub fn mismatch(&self, token: Token, what: &str) -> #syntax_error {
                self.0.mismatch(token, what, kind_words(<read_lexed::Ahead<'i> as #read::Lookahead<'i>>::kind_of(token)))
            }

            /// [`Reader::unexpected`] for the next token, not taken: the
            /// lexer's error where it failed there, and the end of the
            /// input said as such.
            #[cold]
            pub fn refused(&self, what: &str) -> #syntax_error {
                self.0.refused(what, kind_words(self.0.lexer().kind()))
            }

            /// [`Reader::refused`] of a typed read: the next token, not
            /// taken, is a value of another kind than `what`.
            #[cold]
            pub fn mistyped(&self, what: &str) -> #syntax_error {
                self.0.mistyped(what, kind_words(self.0.lexer().kind()))
            }

            /// Takes the next token if it is of `kind`, one of the
            /// lexer's `K_*`. Any other is an error, `expected <what>,
            /// found <the token>`, and is not taken.
            #[inline]
            pub fn expect(&mut self, kind: u8, what: &str) -> ::core::result::Result<Token, #syntax_error> {
                let token = self.0.lexer().token();
                if self.0.lexer().kind() != kind || kind == #runtime::source::TK_END {
                    return ::core::result::Result::Err(self.refused(what));
                }
                self.0.bump();
                ::core::result::Result::Ok(token)
            }

            #(#chooses)*

            #(#skips)*
        }

        impl<'i> ::core::ops::Deref for Reader<'i> {
            type Target = #read::Reader<'i, read_lexed::Ahead<'i>>;

            #[inline]
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl<'i> ::core::ops::DerefMut for Reader<'i> {
            #[inline]
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.0
            }
        }
    }
}
