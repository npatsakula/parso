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

use parso_core::modes::Transition;

/// A mode of a lexer as the place its scanner's code is put (Path B:
/// per-mode functions for very large moded lexers): pushes directly
/// into `out`/`kinds` (no per-call stack buffer init/flush overhead)
/// and returns `Err(start)` in a register.
struct ModeSite<'a> {
    runtime: &'a TokenStream2,
    mode: usize,
    first_kind: u8,
    flat_kinds: &'a [u8],
    shared: bool,
    leaves: &'a [bool],
    ws_bytes: &'a [u8],
}

impl ModeSite<'_> {
    fn flat_expr(&self, kind: &TokenStream2) -> TokenStream2 {
        if self.shared {
            quote! { FLAT_KINDS[#kind as usize] }
        } else {
            let first = self.first_kind;
            quote! { #kind + #first }
        }
    }
}

impl ir_arms::Site for ModeSite<'_> {
    fn accept(&self, kind: ir_arms::Kind) -> TokenStream2 {
        let on = |leaves: bool| {
            if leaves {
                quote! { return ::core::result::Result::Ok(i); }
            } else {
                quote! { continue 'outer; }
            }
        };
        match kind {
            ir_arms::Kind::Is(local) => {
                let flat = self.flat_kinds[local];
                let set_local = if self.leaves[local] { quote! { scan.left_local = ::core::option::Option::Some(#local); } } else { quote! {} };
                let on = on(self.leaves[local]);
                quote! {
                    kinds.push(#flat);
                    out.push((start as u32, i as u32));
                    #set_local
                    #on
                }
            }
            ir_arms::Kind::In(kind, class) => {
                let flat = self.flat_expr(&kind);
                let set_local = if class == 1 { quote! { scan.left_local = ::core::option::Option::Some(#kind as usize); } } else { quote! {} };
                let on = on(class == 1);
                quote! {
                    kinds.push(#flat);
                    out.push((start as u32, i as u32));
                    #set_local
                    #on
                }
            }
            ir_arms::Kind::Any(kind) => {
                let flat = self.flat_expr(&kind);
                quote! {
                    kinds.push(#flat);
                    out.push((start as u32, i as u32));
                    if LEAVES[#kind as usize] {
                        scan.left_local = ::core::option::Option::Some(#kind as usize);
                        return ::core::result::Result::Ok(i);
                    }
                    continue 'outer;
                }
            }
        }
    }

    fn refuse(&self) -> TokenStream2 {
        quote! { return ::core::result::Result::Err(start); }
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

    fn ws(&self) -> Option<&[u8]> {
        (!self.ws_bytes.is_empty()).then_some(self.ws_bytes)
    }

    fn skip_ws(&self) -> TokenStream2 {
        let rt = self.runtime;
        quote! {
            i += 1;
            if i < bytes.len() && WS[bytes[i] as usize] {
                i = #rt::scan::skip_ws_run(bytes, i, &WS);
            }
            continue 'outer;
        }
    }
}

/// Single-function fused moded scanner (Path A: `total_states <= 128`).
/// Keeps `out`, `kinds`, `bs`, `bk`, `bn`, `i`, and `stack` live in registers
/// across mode transitions with zero per-transition function call overhead.
struct FusedModeSite<'a> {
    runtime: &'a TokenStream2,
    mode: usize,
    n_modes: usize,
    first_kind: u8,
    flat_kinds: &'a [u8],
    shared: bool,
    trans: &'a [Transition],
    ws_bytes: &'a [u8],
}

impl FusedModeSite<'_> {
    fn flat_expr(&self, kind: &TokenStream2) -> TokenStream2 {
        if self.shared {
            let fk = format_ident!("FLAT_KINDS_{}", self.mode);
            quote! { #fk[#kind as usize] }
        } else {
            let first = self.first_kind;
            quote! { #kind + #first }
        }
    }

    fn mode_loop(&self) -> syn::Lifetime {
        syn::Lifetime::new(&format!("'__mode_{}", self.mode), proc_macro2::Span::call_site())
    }

    fn emit_transition(&self, tr: Transition) -> TokenStream2 {
        let mloop = self.mode_loop();
        match tr {
            Transition::Stay => quote! { continue #mloop; },
            Transition::Goto(t) => quote! {
                cur_mode = #t;
                stack.set_current(#t);
                continue 'modes;
            },
            Transition::Push(t) => quote! {
                stack.push_mode(#t);
                cur_mode = #t;
                continue 'modes;
            },
            Transition::Pop => quote! {
                match stack.pop_mode() {
                    ::core::result::Result::Ok(__next) => {
                        cur_mode = __next;
                        continue 'modes;
                    }
                    ::core::result::Result::Err(_) => {
                        if bn > 0 {
                            __flush(out, kinds, &bs[..bn], &bk[..bn]);
                        }
                        return ::core::result::Result::Err(__refuse_pop(start));
                    }
                }
            },
        }
    }

    fn decode_class(&self, class: usize) -> Transition {
        if class == 0 {
            Transition::Stay
        } else if class == 1 {
            Transition::Pop
        } else if class < 2 + self.n_modes {
            Transition::Goto(class - 2)
        } else {
            Transition::Push(class - 2 - self.n_modes)
        }
    }
}

impl ir_arms::Site for FusedModeSite<'_> {
    fn accept(&self, kind: ir_arms::Kind) -> TokenStream2 {
        let push = |kind: TokenStream2| quote! {
            let __slot = bn & 31;
            bk[__slot] = #kind;
            bs[__slot] = (start as u32, i as u32);
            bn += 1;
            if bn == 32 {
                __flush(out, kinds, &bs, &bk);
                bn = 0;
            }
        };
        match kind {
            ir_arms::Kind::Is(kind) => {
                let flat = self.flat_kinds[kind];
                let push = push(quote! { #flat });
                let trans = self.trans[kind];
                if matches!(trans, Transition::Pop) {
                    quote! {
                        match stack.pop_mode() {
                            ::core::result::Result::Ok(__next) => {
                                #push
                                cur_mode = __next;
                                continue 'modes;
                            }
                            ::core::result::Result::Err(_) => {
                                if bn > 0 {
                                    __flush(out, kinds, &bs[..bn], &bk[..bn]);
                                }
                                return ::core::result::Result::Err(__refuse_pop(start));
                            }
                        }
                    }
                } else {
                    let on = self.emit_transition(trans);
                    quote! { #push #on }
                }
            }
            ir_arms::Kind::In(kind, class) => {
                let flat = self.flat_expr(&kind);
                let push = push(flat);
                let trans = self.decode_class(class);
                if matches!(trans, Transition::Pop) {
                    quote! {
                        match stack.pop_mode() {
                            ::core::result::Result::Ok(__next) => {
                                #push
                                cur_mode = __next;
                                continue 'modes;
                            }
                            ::core::result::Result::Err(_) => {
                                if bn > 0 {
                                    __flush(out, kinds, &bs[..bn], &bk[..bn]);
                                }
                                return ::core::result::Result::Err(__refuse_pop(start));
                            }
                        }
                    }
                } else {
                    let on = self.emit_transition(trans);
                    quote! { #push #on }
                }
            }
            ir_arms::Kind::Any(kind) => {
                let flat = self.flat_expr(&kind);
                let push = push(flat);
                let then_table = format_ident!("THEN_{}", self.mode);
                quote! {
                    match stack.apply(#then_table[#kind as usize]) {
                        ::core::result::Result::Ok(()) => {
                            #push
                            cur_mode = stack.current();
                            continue 'modes;
                        }
                        ::core::result::Result::Err(_) => {
                            if bn > 0 {
                                __flush(out, kinds, &bs[..bn], &bk[..bn]);
                            }
                            return ::core::result::Result::Err(__refuse_pop(start));
                        }
                    }
                }
            }
        }
    }

    fn refuse(&self) -> TokenStream2 {
        let mode = self.mode;
        quote! {
            if bn > 0 {
                __flush(out, kinds, &bs[..bn], &bk[..bn]);
            }
            return ::core::result::Result::Err(__refuse_stuck(#mode, bytes, start));
        }
    }

    fn class(&self, kind: usize) -> usize {
        match self.trans[kind] {
            Transition::Stay => 0,
            Transition::Pop => 1,
            Transition::Goto(t) => 2 + t,
            Transition::Push(t) => 2 + self.n_modes + t,
        }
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

    fn ws(&self) -> Option<&[u8]> {
        (!self.ws_bytes.is_empty()).then_some(self.ws_bytes)
    }

    fn skip_ws(&self) -> TokenStream2 {
        let rt = self.runtime;
        let mloop = self.mode_loop();
        let ws_ident = format_ident!("WS_{}", self.mode);
        quote! {
            i += 1;
            if i < bytes.len() && #ws_ident[bytes[i] as usize] {
                i = #rt::scan::skip_ws_run(bytes, i, &#ws_ident);
            }
            continue #mloop;
        }
    }
}

/// The emitted scan of a moded lexer, or nothing if some mode has no code: its whitespace
/// no set of bytes, its automaton past the cap of states, or a token of no bytes.
/// Moded lexers up to `total_states <= 512` compile into one fused function with
/// register-resident loop state and direct transition jumps (covering Nix, XML,
/// and TOML); larger ones keep one function per mode with direct `Vec` pushes
/// and register error returns.
fn moded_structural_code(
    ir: &parso_core::ir::LexIr,
    leaves: &[Vec<bool>],
    mode_transitions: &[Vec<Transition>],
    mode_transition_codes: &[Vec<TokenStream2>],
    mode_flat_kinds: &[Vec<u8>],
    shared: bool,
    runtime: &TokenStream2,
    budget: usize,
) -> Option<TokenStream2> {
    let n_modes = leaves.len();
    let mut total_states = 0usize;
    for m in 0..n_modes {
        let mode = ir.mode(m);
        let parso_core::ir::Tables::Merged(a) = mode.tables() else { return None };
        if mode.gap().is_some() {
            return None;
        }
        total_states += a.states();
    }
    let fused = total_states <= 512;

    let helpers = if fused {
        quote! {
            #[cold]
            #[inline(never)]
            fn __flush(
                out: &mut ::std::vec::Vec<(u32, u32)>,
                kinds: &mut ::std::vec::Vec<u8>,
                bs: &[(u32, u32)],
                bk: &[u8],
            ) {
                out.extend_from_slice(bs);
                kinds.extend_from_slice(bk);
            }

            #[cold]
            #[inline(never)]
            fn __refuse_stuck(mode: usize, bytes: &[u8], start: usize) -> #runtime::modes::ModedLexError {
                #runtime::modes::ModedLexError::Stuck(IR.refusal(mode, bytes, start))
            }

            #[cold]
            #[inline(never)]
            fn __refuse_pop(offset: usize) -> #runtime::modes::ModedLexError {
                #runtime::modes::ModedLexError::PopAtBase { offset }
            }
        }
    } else {
        quote! {
            #[cold]
            #[inline(never)]
            fn __refuse_stuck(mode: usize, bytes: &[u8], start: usize) -> #runtime::modes::ModedLexError {
                #runtime::modes::ModedLexError::Stuck(IR.refusal(mode, bytes, start))
            }

            #[cold]
            #[inline(never)]
            fn __refuse_pop(offset: usize) -> #runtime::modes::ModedLexError {
                #runtime::modes::ModedLexError::PopAtBase { offset }
            }
        }
    };

    let engine = if fused {
        let mut ws_consts = Vec::new();
        let mut mode_consts = Vec::new();
        let mut mode_arms = Vec::new();
        for (m, trans) in mode_transitions.iter().enumerate() {
            let mode = ir.mode(m);
            let parso_core::ir::Tables::Merged(a) = mode.tables() else { return None };
            if dumping() {
                eprintln!("scanner of mode {m} (fused): {}", ir_arms::census(a, budget));
            }
            let ws_table = mode.whitespace();
            let ws_bytes: Vec<u8> = (0..=255u8).filter(|&b| ws_table[b as usize]).collect();
            let has_ws = !ws_bytes.is_empty();
            let ws_ident = format_ident!("WS_{m}");
            if has_ws {
                ws_consts.push(quote! {
                    #[allow(non_upper_case_globals, dead_code)]
                    const #ws_ident: [bool; 256] = [#(#ws_table),*];
                });
            }
            let then_ident = format_ident!("THEN_{m}");
            let tcodes = &mode_transition_codes[m];
            let tlen = tcodes.len();
            mode_consts.push(quote! {
                #[allow(non_upper_case_globals, dead_code)]
                const #then_ident: [#runtime::modes::Transition; #tlen] = [#(#tcodes),*];
            });
            let flat_kinds = &mode_flat_kinds[m];
            if shared {
                let fk_ident = format_ident!("FLAT_KINDS_{m}");
                let fk_len = flat_kinds.len();
                mode_consts.push(quote! {
                    #[allow(non_upper_case_globals, dead_code)]
                    const #fk_ident: [u8; #fk_len] = [#(#flat_kinds),*];
                });
            }
            let site = FusedModeSite {
                runtime,
                mode: m,
                n_modes,
                first_kind: mode.first_kind() as u8,
                flat_kinds,
                shared,
                trans,
                ws_bytes: &ws_bytes,
            };
            let (token, folded_ws) = ir_arms::token_ws(a, &site, budget)?;
            let mloop = site.mode_loop();
            let loop_ws_skip = if !has_ws || folded_ws {
                quote! {}
            } else {
                quote! {
                    if i < bytes.len() && #ws_ident[bytes[i] as usize] {
                        i += 1;
                        if i < bytes.len() && #ws_ident[bytes[i] as usize] {
                            i = #runtime::scan::skip_ws_run(bytes, i, &#ws_ident);
                        }
                    }
                    if i >= bytes.len() {
                        break;
                    }
                }
            };
            mode_arms.push(quote! {
                #m => {
                    #mloop: while i < bytes.len() {
                        if CHUNKED && kinds.len() + bn >= stop {
                            break 'modes;
                        }
                        #loop_ws_skip
                        let start = i;
                        #token
                    }
                    break 'modes;
                }
            });
        }
        quote! {
            #helpers

            #[inline(never)]
            #[allow(unused_labels, unused_variables, unused_mut, unused_assignments, unreachable_code)]
            fn scan_chunk<const CHUNKED: bool>(
                bytes: &[u8],
                from: usize,
                scan: &mut __Scan<'_>,
                stack: &mut #runtime::modes::ModeStack,
                stop: usize,
            ) -> ::core::result::Result<usize, #runtime::modes::ModedLexError> {
                #(#mode_consts)*
                #(#ws_consts)*
                let (out, kinds) = (&mut *scan.out, &mut *scan.kinds);
                let mut bs = [(0u32, 0u32); 32];
                let mut bk = [0u8; 32];
                let mut bn = 0usize;
                let mut i = from;
                let mut cur_mode = stack.current();
                'modes: loop {
                    if CHUNKED && kinds.len() + bn >= stop {
                        break 'modes;
                    }
                    if i >= bytes.len() {
                        break 'modes;
                    }
                    match cur_mode {
                        #(#mode_arms)*
                        _ => ::core::unreachable!("the stack holds modes the macro numbered"),
                    }
                }
                if bn > 0 {
                    __flush(out, kinds, &bs[..bn], &bk[..bn]);
                }
                ::core::result::Result::Ok(i)
            }
        }
    } else {
        let mut fns = Vec::new();
        let mut calls = Vec::new();
        let mut then_consts = Vec::new();
        let mut then_arms = Vec::new();
        for (m, leaves) in leaves.iter().enumerate() {
            let mode = ir.mode(m);
            let parso_core::ir::Tables::Merged(a) = mode.tables() else { return None };
            if dumping() {
                eprintln!("scanner of mode {m}: {}", ir_arms::census(a, budget));
            }
            let ws_table = mode.whitespace();
            let ws_bytes: Vec<u8> = (0..=255u8).filter(|&b| ws_table[b as usize]).collect();
            let has_ws = !ws_bytes.is_empty();
            let flat_kinds = &mode_flat_kinds[m];
            let fk_const = if shared {
                let fk_len = flat_kinds.len();
                quote! {
                    #[allow(non_upper_case_globals, dead_code)]
                    const FLAT_KINDS: [u8; #fk_len] = [#(#flat_kinds),*];
                }
            } else {
                quote! {}
            };
            let site = ModeSite {
                runtime,
                mode: m,
                first_kind: mode.first_kind() as u8,
                flat_kinds,
                shared,
                leaves,
                ws_bytes: &ws_bytes,
            };
            let (token, folded_ws) = ir_arms::token_ws(a, &site, budget)?;
            let loop_ws_skip = if !has_ws || folded_ws {
                quote! {}
            } else {
                let ws_skip = ws_skip_code(quote! { i }, runtime);
                quote! {
                    #ws_skip
                    if i >= bytes.len() {
                        break;
                    }
                }
            };
            let leave_table: Vec<bool> =
                (0..256usize).map(|k| leaves.get(k).copied().unwrap_or(false)).collect();
            let f = format_ident!("__mode_{}", m);
            let then_ident = format_ident!("THEN_{m}");
            let tcodes = &mode_transition_codes[m];
            let tlen = tcodes.len();
            then_consts.push(quote! {
                #[allow(non_upper_case_globals, dead_code)]
                const #then_ident: [#runtime::modes::Transition; #tlen] = [#(#tcodes),*];
            });
            then_arms.push(quote! { #m => #then_ident[__local], });
            fns.push(quote! {
                #[allow(unused_labels, unused_variables, unused_mut, unused_assignments, unreachable_code)]
                fn #f<const CHUNKED: bool>(
                    bytes: &[u8],
                    from: usize,
                    scan: &mut __Scan<'_>,
                    stop: usize,
                ) -> ::core::result::Result<usize, usize> {
                    let (out, kinds) = (&mut *scan.out, &mut *scan.kinds);
                    #[allow(non_upper_case_globals, dead_code)]
                    const WS: [bool; 256] = [#(#ws_table),*];
                    #[allow(dead_code)]
                    const LEAVES: [bool; 256] = [#(#leave_table),*];
                    #fk_const
                    let mut i = from;
                    'outer: while i < bytes.len() {
                        if CHUNKED && kinds.len() >= stop {
                            break;
                        }
                        #loop_ws_skip
                        let start = i;
                        #token
                    }
                    ::core::result::Result::Ok(i)
                }
            });
            calls.push(quote! { #m => #f::<CHUNKED>(bytes, i, scan, stop), });
        }
        quote! {
            #helpers

            #(#fns)*

            #[inline(never)]
            fn scan_chunk<const CHUNKED: bool>(
                bytes: &[u8],
                from: usize,
                scan: &mut __Scan<'_>,
                stack: &mut #runtime::modes::ModeStack,
                stop: usize,
            ) -> ::core::result::Result<usize, #runtime::modes::ModedLexError> {
                #(#then_consts)*
                let mut i = from;
                while i < bytes.len() {
                    scan.left_local = ::core::option::Option::None;
                    let __cur = stack.current();
                    i = match __cur {
                        #(#calls)*
                        _ => ::core::unreachable!("the stack holds modes the macro numbered"),
                    }
                    .map_err(|start| __refuse_stuck(__cur, bytes, start))?;
                    if let ::core::option::Option::Some(__local) = scan.left_local {
                        let start = scan.out[scan.out.len() - 1].0 as usize;
                        let __tr = match __cur {
                            #(#then_arms)*
                            _ => ::core::unreachable!("the stack holds modes the macro numbered"),
                        };
                        if stack.apply(__tr).is_err() {
                            scan.out.pop();
                            scan.kinds.pop();
                            return ::core::result::Result::Err(__refuse_pop(start));
                        }
                    }
                    if CHUNKED && scan.kinds.len() >= stop {
                        break;
                    }
                }
                ::core::result::Result::Ok(i)
            }
        }
    };
    Some(quote! {
        /// One scan's tokens: spans and flat kinds, side by side.
        #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        pub struct Structural {
            pub spans: ::std::vec::Vec<(u32, u32)>,
            pub kinds: ::std::vec::Vec<u8>,
        }

        /// How a call of [`TokenSource::next_chunk`] ended.
        #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        #[must_use]
        pub enum Chunk {
            /// The chunk's bound was reached, and the input goes on.
            More,
            /// The input ended, `depth` modes still open: what
            /// [`structural_open`] reports as its depth, and no error.
            End(usize),
        }

        /// The input as a resident stream of tokens, a chunk at a time:
        /// the cursor, the memo of where walks lead nowhere, the stack of
        /// modes and a sticky error, all the source's own; the tokens go
        /// into the caller's [`Structural`], emptied and filled again
        /// each call. [`next_chunk`] scans up to [`Self::CHUNK`] tokens
        /// by the same code [`structural`] scans the whole input with.
        #[derive(::core::fmt::Debug)]
        pub struct TokenSource<'i> {
            bytes: &'i [u8],
            pos: usize,
            failed: #runtime::ir::Failed,
            stack: #runtime::modes::ModeStack,
            error: ::core::option::Option<#runtime::modes::ModedLexError>,
        }

        impl<'i> TokenSource<'i> {
            /// How many tokens one [`next_chunk`](Self::next_chunk) scans at most.
            pub const CHUNK: usize = 64;

            /// At the start of `input`, in the top mode.
            pub fn new(input: &'i str) -> Self {
                TokenSource {
                    bytes: input.as_bytes(),
                    pos: 0,
                    failed: #runtime::ir::Failed::default(),
                    stack: #runtime::modes::ModeStack::new(),
                    error: ::core::option::Option::None,
                }
            }

            /// At the start of `input` again, on the same source: the
            /// memo the last input taught is dropped, being of its bytes
            /// alone, the stack is back at the base in the top mode, its
            /// allocation kept, and a sticky error is forgotten.
            pub fn reset(&mut self, input: &'i str) {
                self.bytes = input.as_bytes();
                self.pos = 0;
                self.failed = #runtime::ir::Failed::default();
                // Popped to the base, which a goto may have moved: back
                // to the top mode there, the stack's own buffer kept.
                while self.stack.depth() > 0 {
                    let _ = self.stack.apply(#runtime::modes::Transition::Pop);
                }
                let _ = self.stack.apply(#runtime::modes::Transition::Goto(0));
                self.error = ::core::option::Option::None;
            }

            /// Up to [`Self::CHUNK`] tokens into `out`, emptied first;
            /// its capacity is kept, so a buffer filled once is not
            /// allocated in again. [`Chunk::More`] where the input goes
            /// on, [`Chunk::End`] where it ended, with how many modes it
            /// ends inside. An error is sticky: a scan that fails after
            /// the chunk has tokens gives them with `More`, the error on
            /// the next call; one that fails before any gives the error
            /// now; and every call after gives the same error and no
            /// tokens.
            pub fn next_chunk(
                &mut self,
                out: &mut Structural,
            ) -> ::core::result::Result<Chunk, #runtime::modes::ModedLexError> {
                self.next_chunk_with_limit(out, Self::CHUNK)
            }

            /// [`next_chunk`](Self::next_chunk) with a bound of the
            /// caller's, one token at least: what the tests cut an input
            /// at every size with.
            #[doc(hidden)]
            pub fn next_chunk_with_limit(
                &mut self,
                out: &mut Structural,
                limit: usize,
            ) -> ::core::result::Result<Chunk, #runtime::modes::ModedLexError> {
                ::core::assert!(limit > 0, "a chunk scans at least one token");
                out.spans.clear();
                out.kinds.clear();
                if let ::core::option::Option::Some(e) = &self.error {
                    return ::core::result::Result::Err(e.clone());
                }
                let mut scan = __Scan { out: &mut out.spans, kinds: &mut out.kinds, failed: &mut self.failed, left_local: ::core::option::Option::None };
                match scan_chunk::<true>(self.bytes, self.pos, &mut scan, &mut self.stack, limit) {
                    ::core::result::Result::Ok(pos) => self.pos = pos,
                    ::core::result::Result::Err(e) => {
                        self.error = ::core::option::Option::Some(e.clone());
                        return match out.kinds.is_empty() {
                            true => ::core::result::Result::Err(e),
                            false => ::core::result::Result::Ok(Chunk::More),
                        };
                    }
                }
                ::core::result::Result::Ok(match self.pos < self.bytes.len() {
                    true => Chunk::More,
                    false => Chunk::End(self.stack.depth()),
                })
            }
        }

        /// What one scan fills and what it learns of it, lent to each
        /// mode's scan: the caller's buffers and the source's memo.
        #[doc(hidden)]
        pub struct __Scan<'a> {
            out: &'a mut ::std::vec::Vec<(u32, u32)>,
            kinds: &'a mut ::std::vec::Vec<u8>,
            failed: &'a mut #runtime::ir::Failed,
            #[allow(dead_code)]
            left_local: ::core::option::Option<usize>,
        }

        #engine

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
            let bytes = input.as_bytes();
            let (mut spans, mut kinds) = (
                ::std::vec::Vec::with_capacity(bytes.len() / 3 + 1),
                ::std::vec::Vec::with_capacity(bytes.len()),
            );
            let mut scan = __Scan { out: &mut spans, kinds: &mut kinds, failed, left_local: ::core::option::Option::None };
            let mut stack = #runtime::modes::ModeStack::new();
            scan_chunk::<false>(bytes, 0, &mut scan, &mut stack, usize::MAX)?;
            ::core::result::Result::Ok((Structural { spans, kinds }, stack.depth()))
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
    let mut seen_var: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut variants: Vec<&Ident> = Vec::new();
    let mut unique_spellings: Vec<(&Ident, &Expr)> = Vec::new();
    let has_literal = |e: &Expr| matches!(e.kind, parso_dsl::lexer::ExprKind::Fold(_)) || e.literal().is_some();
    for m in &modes {
        for (id, expr, _) in &m.tokens {
            let key = id.to_string();
            if let Some(&idx) = seen_var.get(&key) {
                if !has_literal(unique_spellings[idx].1) && has_literal(expr) {
                    unique_spellings[idx] = (id, expr);
                }
            } else {
                let idx = unique_spellings.len();
                seen_var.insert(key, idx);
                variants.push(id);
                unique_spellings.push((id, expr));
            }
        }
    }

    use parso_core::modes::Transition;
    let mode_transition_codes: Vec<Vec<TokenStream2>> = moded
        .mode_transitions
        .iter()
        .map(|thens| {
            thens
                .iter()
                .map(|then| match then {
                    Transition::Stay => quote! { #runtime::modes::Transition::Stay },
                    Transition::Pop => quote! { #runtime::modes::Transition::Pop },
                    Transition::Goto(index) => quote! { #runtime::modes::Transition::Goto(#index) },
                    Transition::Push(index) => quote! { #runtime::modes::Transition::Push(#index) },
                })
                .collect()
        })
        .collect();
    let mode_flat_kinds: Vec<Vec<u8>> = moded
        .mode_kinds
        .iter()
        .map(|ks| ks.iter().map(|&k| k as u8).collect())
        .collect();
    // The modes' whitespace and tokens, their expressions baked: the
    // value each is, a class one literal however wide (see `Re::bake`).
    let core = runtime.to_string();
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
        .zip(&mode_transition_codes)
        .map(|(mode, tcodes)| {
            mode.tokens
                .iter()
                .zip(tcodes)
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
        let code = ir.as_ref().and_then(|ir| {
            moded_structural_code(
                ir,
                &mode_thens,
                &moded.mode_transitions,
                &mode_transition_codes,
                &mode_flat_kinds,
                moded.shared,
                runtime,
                budget,
            )
        });
        if parsed.overrides.is_some() && code.is_none() {
            return Err(syn::Error::new(
                parsed.name.span(),
                "`#[plan]` has nothing to force: this lexer's scanner is not printed, it is lexed by its `IR`",
            )
            .into());
        }
        code.or_else(|| {
            ir.as_ref().map(|_| {
                quote! {
                    /// One scan's tokens: spans and flat kinds, side by side.
                    #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::core::cmp::Eq)]
                    pub struct Structural {
                        pub spans: ::std::vec::Vec<(u32, u32)>,
                        pub kinds: ::std::vec::Vec<u8>,
                    }

                    /// How a call of [`TokenSource::next_chunk`] ended.
                    #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
                    #[must_use]
                    pub enum Chunk {
                        /// The chunk's bound was reached, and the input goes on.
                        More,
                        /// The input ended, `depth` modes still open.
                        End(usize),
                    }

                    /// The input as a resident stream of tokens, a chunk at a time,
                    /// backed by [`IR`].
                    #[derive(::core::fmt::Debug)]
                    pub struct TokenSource<'i> {
                        bytes: &'i [u8],
                        pos: usize,
                        failed: #runtime::ir::Failed,
                        stack: #runtime::modes::ModeStack,
                        error: ::core::option::Option<#runtime::modes::ModedLexError>,
                    }

                    impl<'i> TokenSource<'i> {
                        pub const CHUNK: usize = 64;

                        pub fn new(input: &'i str) -> Self {
                            TokenSource {
                                bytes: input.as_bytes(),
                                pos: 0,
                                failed: #runtime::ir::Failed::default(),
                                stack: #runtime::modes::ModeStack::new(),
                                error: ::core::option::Option::None,
                            }
                        }

                        pub fn reset(&mut self, input: &'i str) {
                            self.bytes = input.as_bytes();
                            self.pos = 0;
                            self.failed = #runtime::ir::Failed::default();
                            while self.stack.depth() > 0 {
                                let _ = self.stack.apply(#runtime::modes::Transition::Pop);
                            }
                            let _ = self.stack.apply(#runtime::modes::Transition::Goto(0));
                            self.error = ::core::option::Option::None;
                        }

                        pub fn next_chunk(
                            &mut self,
                            out: &mut Structural,
                        ) -> ::core::result::Result<Chunk, #runtime::modes::ModedLexError> {
                            self.next_chunk_with_limit(out, Self::CHUNK)
                        }

                        #[doc(hidden)]
                        pub fn next_chunk_with_limit(
                            &mut self,
                            out: &mut Structural,
                            limit: usize,
                        ) -> ::core::result::Result<Chunk, #runtime::modes::ModedLexError> {
                            ::core::assert!(limit > 0, "a chunk scans at least one token");
                            out.spans.clear();
                            out.kinds.clear();
                            if let ::core::option::Option::Some(e) = &self.error {
                                return ::core::result::Result::Err(e.clone());
                            }
                            while out.kinds.len() < limit {
                                match IR.next_moded_span(self.bytes, &mut self.pos, &mut self.stack, &mut self.failed) {
                                    ::core::result::Result::Ok(::core::option::Option::Some(s)) => {
                                        out.spans.push((s.start as u32, (s.start + s.len) as u32));
                                        out.kinds.push(s.kind as u8);
                                    }
                                    ::core::result::Result::Ok(::core::option::Option::None) => {
                                        return ::core::result::Result::Ok(Chunk::End(self.stack.depth()));
                                    }
                                    ::core::result::Result::Err(e) => {
                                        self.error = ::core::option::Option::Some(e.clone());
                                        return match out.kinds.is_empty() {
                                            true => ::core::result::Result::Err(e),
                                            false => ::core::result::Result::Ok(Chunk::More),
                                        };
                                    }
                                }
                            }
                            ::core::result::Result::Ok(match self.pos < self.bytes.len() {
                                true => Chunk::More,
                                false => Chunk::End(self.stack.depth()),
                            })
                        }
                    }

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

                    pub fn structural_open(
                        input: &str,
                    ) -> ::core::result::Result<(Structural, usize), #runtime::modes::ModedLexError> {
                        let (mut spans, mut kinds) = (
                            ::std::vec::Vec::with_capacity(input.len() / 8 + 1),
                            ::std::vec::Vec::with_capacity(input.len() / 8 + 1),
                        );
                        let mut pos = 0usize;
                        let mut stack = #runtime::modes::ModeStack::new();
                        let mut failed = #runtime::ir::Failed::default();
                        while let ::core::option::Option::Some(s) = IR.next_moded_span(input.as_bytes(), &mut pos, &mut stack, &mut failed)? {
                            spans.push((s.start as u32, (s.start + s.len) as u32));
                            kinds.push(s.kind as u8);
                        }
                        ::core::result::Result::Ok((Structural { spans, kinds }, stack.depth()))
                    }
                }
            })
        })
    };

    let vis = &parsed.vis;
    let name = &parsed.name;
    // The module carries the name's span, so an editor goes from `module::…` to the DSL.
    let module = crate::head::module_ident(name, true)?;
    let kind_arms = variants
        .iter()
        .enumerate()
        .map(|(i, v)| quote! { #i => #name::#v, });
    // The kind ABI, flat across the modes: one emitter (see `abi`).
    let abi = kind_abi(name, &variants, true, true);
    let (k_consts, kind_count, text, kind_index) = (&abi.consts, &abi.count, &abi.text, &abi.index);
    let s_consts = spelling_consts(unique_spellings.into_iter());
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
    let lexer_ctor = if moded.shared {
        let kind_vecs: Vec<TokenStream2> = moded
            .mode_kinds
            .iter()
            .map(|ks| quote! { ::std::vec![#(#ks),*] })
            .collect();
        let num_kinds = moded.num_kinds;
        quote! {
            #runtime::modes::ModedLexer::with_kinds(
                ::std::vec![
                    #(#runtime::modes::Mode { ws: #ws_code, tokens: ::std::vec![#(#token_code),*] }),*
                ],
                ::std::vec![#(#kind_vecs),*],
                #num_kinds,
            )
        }
    } else {
        quote! {
            #runtime::modes::ModedLexer::new(::std::vec![
                #(#runtime::modes::Mode { ws: #ws_code, tokens: ::std::vec![#(#token_code),*] }),*
            ])
        }
    };
    let expanded = quote! {
        #vis mod #module {
            #dsl
            #ir_item

            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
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
                #lexer_ctor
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
