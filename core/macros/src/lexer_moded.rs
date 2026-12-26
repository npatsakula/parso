//! A `lexer!` with modes: each mode's scanner a function of its own
//! that runs until a token changes the mode, the kinds flat across
//! them, and the stack the modes move on.

use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use std::sync::Arc;

use parso_dsl::lexer::{Expr, Then};

use crate::Refused;
use crate::abi::kind_abi;
use crate::bridge::token_trait;
use crate::dump::dumping;
use crate::ir_arms;
use crate::lexer::{
    LexerInput, LexerOut, dsl_const, ir_static, literals_static, named, spelling_consts,
    ws_skip_code,
};

/// A mode of a lexer as the place its scanner's code is put: a token
/// pushed with its flat kind, and the loop gone round or, where the
/// token changes the mode, the function left.
struct ModeSite<'a> {
    runtime: &'a TokenStream2,
    mode: usize,
    first_kind: u8,
    leaves: &'a [bool],
}

impl ir_arms::Site for ModeSite<'_> {
    fn accept(&self, kind: ir_arms::Kind) -> TokenStream2 {
        let first = self.first_kind;
        let push = |kind: TokenStream2| quote! {
            kinds.push(#kind);
            out.push((start as u32, i as u32));
        };
        let on = |leaves: bool| if leaves { quote! { return ::core::result::Result::Ok(i); } } else { quote! { continue 'outer; } };
        match kind {
            ir_arms::Kind::Is(kind) => {
                let (push, on) = (push({ let flat = first + kind as u8; quote! { #flat } }), on(self.leaves[kind]));
                quote! { #push #on }
            }
            ir_arms::Kind::In(kind, class) => {
                let (push, on) = (push(quote! { #kind + #first }), on(class == 1));
                quote! { #push #on }
            }
            ir_arms::Kind::Any(kind) => {
                let push = push(quote! { #kind + #first });
                quote! {
                    #push
                    if LEAVES[#kind as usize] {
                        return ::core::result::Result::Ok(i);
                    }
                    continue 'outer;
                }
            }
        }
    }

    fn refuse(&self) -> TokenStream2 {
        let mode = self.mode;
        quote! { return ::core::result::Result::Err(IR.refusal(#mode, bytes, start)); }
    }

    fn class(&self, kind: usize) -> usize {
        self.leaves[kind] as usize
    }

    fn resume(&self) -> TokenStream2 {
        let mode = self.mode;
        quote! { IR.resume(#mode, __from, bytes, i, scan.failed) }
    }

    fn runtime(&self) -> &TokenStream2 {
        self.runtime
    }

    fn learns(&self) -> Option<usize> {
        Some(self.mode)
    }

    fn failed(&self) -> TokenStream2 {
        quote! { scan.failed }
    }
}

/// The emitted scan of a moded lexer, or nothing if some mode has no code: its whitespace
/// no set of bytes, its automaton past the cap of states, or a token of no bytes. Each
/// mode's automaton is printed as code, [`ir_arms`], in a function of its own that runs
/// until a token changes the mode, so a mode that never changes pays nothing for the
/// others, and the stack changes only between those functions.
fn moded_structural_code(
    ir: &parso_core::ir::LexIr,
    leaves: &[Vec<bool>],
    transitions: &[TokenStream2],
    runtime: &TokenStream2,
    budget: usize,
) -> Option<TokenStream2> {
    let transition_count = transitions.len();
    let mut fns = Vec::new();
    let mut calls = Vec::new();
    for (m, leaves) in leaves.iter().enumerate() {
        let mode = ir.mode(m);
        let parso_core::ir::Tables::Merged(a) = mode.tables() else { return None };
        if mode.gap().is_some() {
            return None;
        }
        if dumping() {
            eprintln!("scanner of mode {m}: {}", ir_arms::census(a, budget));
        }
        let site = ModeSite { runtime, mode: m, first_kind: mode.first_kind() as u8, leaves };
        let token = ir_arms::token(a, &site, budget)?;
        let ws_table = mode.whitespace();
        let ws_skip = ws_table.iter().any(|ws| *ws).then(|| ws_skip_code(quote! { i }));
        let leave_table: Vec<bool> =
            (0..256usize).map(|k| leaves.get(k).copied().unwrap_or(false)).collect();
        let f = format_ident!("__mode_{}", m);
        fns.push(quote! {
            #[allow(unused_labels, unused_variables, unused_mut, unused_assignments, unreachable_code)]
            fn #f(
                bytes: &[u8],
                from: usize,
                scan: &mut __Scan<'_>,
            ) -> ::core::result::Result<usize, #runtime::lex::LexError> {
                // The memo through `scan` where it is asked or added to,
                // which is seldom: not a pointer more held by the loop.
                let (out, kinds) = (&mut scan.out, &mut scan.kinds);
                #[allow(non_upper_case_globals, dead_code)]
                const WS: [bool; 256] = [#(#ws_table),*];
                #[allow(dead_code)]
                const LEAVES: [bool; 256] = [#(#leave_table),*];
                let mut i = from;
                'outer: while i < bytes.len() {
                    #ws_skip
                    if i >= bytes.len() {
                        break;
                    }
                    let start = i;
                    #token
                }
                ::core::result::Result::Ok(i)
            }
        });
        calls.push(quote! { #m => #f(bytes, i, &mut scan), });
    }
    Some(quote! {
        /// One scan's tokens: spans and flat kinds, side by side.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Structural {
            pub spans: ::std::vec::Vec<(u32, u32)>,
            pub kinds: ::std::vec::Vec<u8>,
        }

        /// What the scan of one input fills, and what it learns of it, lent
        /// to each mode's scan: one pointer.
        #[doc(hidden)]
        pub struct __Scan<'f> {
            out: ::std::vec::Vec<(u32, u32)>,
            kinds: ::std::vec::Vec<u8>,
            failed: &'f mut #runtime::ir::Failed,
        }

        #(#fns)*

        /// Scans the whole input, the tokens and verdict of [`IR`]'s `spans`, as
        /// emitted code with each mode's own arms.
        pub fn structural(
            input: &str,
        ) -> ::core::result::Result<Structural, #runtime::modes::ModedLexError> {
            match structural_open(input)? {
                (scan, 0) => ::core::result::Result::Ok(scan),
                (_, depth) => ::core::result::Result::Err(
                    #runtime::modes::ModedLexError::Unclosed { depth },
                ),
            }
        }

        /// [`structural`], with an input that ends inside modes reported beside its
        /// tokens instead of as an error, for a caller that can say better what was
        /// left open.
        pub fn structural_open(
            input: &str,
        ) -> ::core::result::Result<(Structural, usize), #runtime::modes::ModedLexError> {
            // Held here, and lent: the scan owns nothing more to drop.
            scan_open(input, &mut #runtime::ir::Failed::default())
        }

        #[inline(never)]
        fn scan_open(
            input: &str,
            failed: &mut #runtime::ir::Failed,
        ) -> ::core::result::Result<(Structural, usize), #runtime::modes::ModedLexError> {
            const THEN: [#runtime::modes::Transition; #transition_count] = [#(#transitions),*];
            let bytes = input.as_bytes();
            let mut scan = __Scan {
                out: ::std::vec::Vec::with_capacity(bytes.len() / 3 + 1),
                kinds: ::std::vec::Vec::with_capacity(bytes.len()),
                failed,
            };
            let mut stack = #runtime::modes::ModeStack::new();
            let mut i = 0usize;
            while i < bytes.len() {
                let mark = scan.kinds.len();
                i = match stack.current() {
                    #(#calls)*
                    _ => ::core::unreachable!("the stack holds modes the macro numbered"),
                }
                .map_err(#runtime::modes::ModedLexError::Stuck)?;
                if scan.kinds.len() > mark {
                    let start = scan.out[scan.out.len() - 1].0 as usize;
                    stack
                        .apply(THEN[scan.kinds[scan.kinds.len() - 1] as usize])
                        .map_err(|_| #runtime::modes::ModedLexError::PopAtBase { offset: start })?;
                }
            }
            ::core::result::Result::Ok((Structural { spans: scan.out, kinds: scan.kinds }, stack.depth()))
        }
    })
}

pub(crate) fn expand_moded_lexer(
    parsed: LexerInput,
    moded: parso_dsl::lexer::Moded,
    runtime: &TokenStream2,
) -> Result<LexerOut, Refused> {
    // The modes as the emission reads them, named by where they stood:
    // the top level first, then the modes as declared.
    struct Mode<'m> {
        ws: Option<&'m Expr>,
        tokens: Vec<(Ident, Expr, Then)>,
    }
    let modes: Vec<Mode> = parsed
        .lowered
        .modes
        .iter()
        .map(|m| Mode {
            ws: m.ws.as_ref(),
            tokens: named(&parsed.spans, &m.tokens),
        })
        .collect();
    let ir = parso_core::ir::LexIr::of_modes(&moded.checked).ok();
    let variants: Vec<&Ident> = modes
        .iter()
        .flat_map(|m| m.tokens.iter().map(|t| &t.0))
        .collect();

    use parso_core::modes::Transition;
    let transition_codes: Vec<TokenStream2> = moded
        .transitions
        .iter()
        .map(|then| match then {
            Transition::Stay => quote! { #runtime::modes::Transition::Stay },
            Transition::Pop => quote! { #runtime::modes::Transition::Pop },
            Transition::Goto(index) => quote! { #runtime::modes::Transition::Goto(#index) },
            Transition::Push(index) => quote! { #runtime::modes::Transition::Push(#index) },
        })
        .collect();
    // The modes' whitespace and tokens, their expressions baked: the
    // value each is, a class one literal however wide (see `Re::bake`).
    let core = runtime.to_string();
    let mut thens = transition_codes.iter();
    let ws_code: Vec<TokenStream2> = modes
        .iter()
        .zip(&moded.seps)
        .map(|(mode, sep)| match (sep, mode.ws) {
            (Some(sep), Some(expr)) => {
                let re = crate::baked(&expr.re().bake(&core));
                quote! { ::core::option::Option::Some((#sep, #re)) }
            }
            _ => quote! { ::core::option::Option::None },
        })
        .collect();
    let token_code: Vec<Vec<TokenStream2>> = modes
        .iter()
        .map(|mode| {
            mode.tokens
                .iter()
                .zip(thens.by_ref())
                .map(|((_, expr, _), transition_code)| {
                    let re = crate::baked(&expr.re().bake(&core));
                    quote! { #runtime::modes::ModeToken { re: #re, then: #transition_code } }
                })
                .collect()
        })
        .collect();

    // The scan tier, when every mode has code: each mode is a scan of its own that
    // returns when one of its tokens changes the mode.
    let structural_code = {
        let mode_thens: Vec<Vec<bool>> = modes
            .iter()
            .map(|m| m.tokens.iter().map(|t| !matches!(t.2, Then::Stay)).collect())
            .collect();
        let budget = parsed.overrides.unwrap_or(ir_arms::CODED_STATES);
        let code = ir.as_ref().and_then(|ir| moded_structural_code(ir, &mode_thens, &transition_codes, runtime, budget));
        if parsed.overrides.is_some() && code.is_none() {
            return Err(syn::Error::new(
                parsed.name.span(),
                "`#[plan]` has nothing to force: this lexer's scanner is not printed, it is lexed by its `IR`",
            )
            .into());
        }
        code
    };

    let vis = &parsed.vis;
    let name = &parsed.name;
    // The module carries the name's span, so an editor goes from `module::…` to the DSL.
    let module = Ident::new(&name.to_string().to_lowercase(), name.span());
    let kind_arms = variants
        .iter()
        .enumerate()
        .map(|(i, v)| quote! { #i => #name::#v, });
    // The kind ABI, flat across the modes: one emitter (see `abi`).
    let abi = kind_abi(name, &variants, true, true);
    let (k_consts, kind_count, text, kind_index) = (&abi.consts, &abi.count, &abi.text, &abi.index);
    let s_consts = spelling_consts(
        modes
            .iter()
            .flat_map(|m| m.tokens.iter().map(|t| (&t.0, &t.1))),
    );
    let token_trait = token_trait(name, &variants);
    let markers = variants.iter().map(|v| {
        let marker = format_ident!("__token_{}", v);
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub struct #marker;
        }
    });
    let dsl = dsl_const("lexer", &parso_dsl::print::lexer(&parsed.model));
    let ir_item = ir_static(ir.as_ref(), runtime);
    let literals = literals_static(&parsed.lowered);
    // `lang;`: the lexer's language as the tables and the `LANG` over
    // them (see `lang`).
    let lang = match parsed.model.lang.is_some() {
        true => {
            let lang = parso_dsl::lang::of_lexer(&parsed.lowered).map_err(|e| Refused::from(parsed.spans.error(&e)))?;
            crate::lang::items(&lang, "lexer")?
        }
        false => TokenStream2::new(),
    };
    let expanded = quote! {
        #vis mod #module {
            #dsl
            #ir_item

            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            #[repr(u8)]
            pub enum #name {
                #(#variants),*
            }

            #(#markers)*
            #token_trait

            /// Flat kind → variant.
            #[inline]
            pub fn kind_of(kind: usize) -> #name {
                match kind {
                    #(#kind_arms)*
                    _ => ::core::unreachable!("kind indices come from the macro"),
                }
            }

            #k_consts
            #s_consts

            #kind_count

            #text

            #kind_index

            #literals

            #lang

            /// The moded lexer over characters, the reference: built
            /// on the call and held to the construction checks again,
            /// which passed as the macro expanded. A caller that asks
            /// often keeps it.
            #[allow(dead_code)]
            pub fn lexer() -> #runtime::modes::ModedLexer<char> {
                #runtime::modes::ModedLexer::new(::std::vec![
                    #(#runtime::modes::Mode { ws: #ws_code, tokens: ::std::vec![#(#token_code),*] }),*
                ])
                    .expect("the checks validated this at expansion")
            }

            #structural_code
        }
    };
    if dumping() {
        eprintln!("{expanded}");
    }
    Ok(LexerOut {
        module: expanded,
        ir: ir.map(Arc::new),
        kinds: abi,
    })
}
