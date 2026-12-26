//! The plain `lexer!`: what it reads (`LexerInput`), its expressions
//! lowered to code, its kind ABI, its scanner printed as code, and the
//! module all of it is emitted in.

use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use std::sync::Arc;
use syn::parse::{Parse, ParseStream};

use parso_dsl::lexer::{Expr, ExprKind, Then};

use crate::abi::{KindAbi, kind_abi};
use crate::bridge::token_trait;
use crate::dump::{dumping, dumping_ir, explaining};
use crate::head::macro_head;
use crate::ir_arms;
use crate::lexer_moded::expand_moded_lexer;
use crate::paths::resolve_runtime;
use crate::spans::Spans;
use crate::{bytes, file, stub, Refused};

/// What a lexer's expansion gave: the module it emitted, the `IR` it
/// has where it has one, and its kind ABI. The seam a grammar's
/// expansion reads of the lexer beside it.
pub(crate) struct LexerOut {
    /// `pub mod … { … }`, the whole emitted module.
    pub(crate) module: TokenStream2,
    /// The lexer's `IR` where it has one: what a `parser!`'s
    /// `handle()` is built of (see `handle`).
    pub(crate) ir: Option<Arc<parso_core::ir::LexIr>>,
    /// The kind ABI the module emitted.
    pub(crate) kinds: KindAbi,
}

/// What a token that ended does: pushed, the scan going on, or returned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tail {
    Batch,
    Pull,
}

// ---------------------------------------------------------------------
// The DSL's abstract syntax

pub(crate) struct LexerInput {
    /// How many states are code, forced by `#[plan(...)]` before the lexer.
    pub(crate) overrides: Option<usize>,
    pub(crate) vis: syn::Visibility,
    pub(crate) name: Ident,
    /// The lexer as `parso-dsl` lowers it, which the checks are run on
    /// and the emission reads of, each token named by where it stood.
    pub(crate) lowered: parso_dsl::lexer::Lowered,
    pub(crate) spans: Spans,
    /// The lexer as it is written, for `DSL`.
    pub(crate) model: parso_dsl::lexer::Lexer,
}

/// The tokens of a mode, named by where they stood: what the emission
/// reads of the lowered lexer.
pub(crate) fn named(spans: &Spans, tokens: &[parso_dsl::lexer::Token]) -> Vec<(Ident, Expr, Then)> {
    tokens
        .iter()
        .map(|t| (spans.ident(&t.name, t.pos), t.expr.clone(), t.then.clone()))
        .collect()
}

/// `DSL`, the item every expansion has: its own description, as text
/// `parso::dsl::text` reads back.
/// `IR`, the item a lexer of text has where it has an IR: the tables a
/// lexer built while a program runs is run by, as a constant, held to
/// `verify` here.
pub(crate) fn ir_static(ir: Option<&parso_core::ir::LexIr>, runtime: &TokenStream2) -> TokenStream2 {
    let Some(ir) = ir else { return quote! {} };
    if let Err(why) = ir.verify() {
        panic!("the lexer's IR is not its automaton: {why}");
    }
    let baked: TokenStream2 = ir.bake(&runtime.to_string()).parse().expect("an expression");
    quote! {
        /// This lexer's IR: its automaton with the way past a state
        /// where its row has one, what a lexer built while a program
        /// runs is run by, and what reads a stream a piece at a time,
        /// `scan_step`. Checked as the macro expanded.
        pub static IR: #runtime::ir::LexIr = #baked;
    }
}

/// `LITERALS`, the item a lexer of text has: by kind, the one text a
/// token's language is, where it is one.
pub(crate) fn literals_static(lowered: &parso_dsl::lexer::Lowered) -> TokenStream2 {
    let literals = lowered.unique_tokens().into_iter().map(|token| {
        match token.expr.re().literal() {
            Some(chars) => {
                let text: String = chars.into_iter().collect();
                quote! { ::core::option::Option::Some(#text) }
            }
            None => quote! { ::core::option::Option::None },
        }
    });
    quote! {
        /// By kind, the text a token is where its language is one text
        /// and no more: what a `compat::Bridge` is proved against, and
        /// what it prints such a token as.
        pub static LITERALS: &[::core::option::Option<&str>] = &[#(#literals),*];
    }
}

pub(crate) fn dsl_const(what: &str, text: &str) -> TokenStream2 {
    let doc = format!(
        " This {what} as it is written, comments and layout aside: what the macro was given, and what \
         `parso::dsl::text` reads back to the same description."
    );
    quote! {
        #[doc = #doc]
        pub const DSL: &str = #text;
    }
}

/// A lexer as it was read, before anything is made of it.
pub(crate) struct LexerSource {
    pub(crate) overrides: Option<usize>,
    pub(crate) vis: syn::Visibility,
    pub(crate) name: Ident,
    pub(crate) model: parso_dsl::lexer::Lexer,
    pub(crate) spans: Spans,
}

impl Parse for LexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        LexerSource::read(input.parse()?)?.input()
    }
}

impl LexerSource {
    /// Reads a lexer by `parso_dsl::text`.
    pub(crate) fn read(input: TokenStream2) -> syn::Result<Self> {
        let (overrides, vis, rest) = macro_head(input, true)?;
        let mut spans = Spans::default();
        let model = spans.read(rest, parso_dsl::text::lexer_in)?;
        Ok(LexerSource { overrides, vis, name: spans.ident(&model.name, model.pos), model, spans })
    }
}

impl LexerSource {
    /// What the expansion reads, of the lexer lowered.
    pub(crate) fn input(self) -> syn::Result<LexerInput> {
        let LexerSource { overrides, vis, name, model, spans } = self;
        // Lowered, and so refused for what any lexer is: no tokens, a
        // name nothing gave, a mode twice — in `parso-dsl`'s words, as a
        // lexer built while a program runs is.
        let lowered = model.lower().map_err(|e| spans.error(&e))?;
        Ok(LexerInput {
            overrides,
            vis,
            name,
            lowered,
            spans,
            model,
        })
    }
}

/// `S_<Token>` for every token that is one literal: the text a writer
/// has to produce for the lexer to read that token back. A token with a
/// class, a choice or a repetition in it has no one spelling and gets no
/// const, so naming it is a compile error. A token of literals beside
/// each other is the one text they spell (`"a" "b"` the text `"ab"`).
pub(crate) fn spelling_consts<'a>(tokens: impl Iterator<Item = (&'a Ident, &'a Expr)>) -> TokenStream2 {
    let consts = tokens.filter_map(|(v, e)| {
        let (text, folded) = match &e.kind {
            // Written as it was declared, read in any case.
            ExprKind::Fold(s) => (s.clone(), true),
            _ => match e.literal() {
                Some(text) => (text, false),
                None => return None,
            },
        };
        let name = format_ident!("S_{}", v);
        let doc = match folded {
            true => format!("How `{v}` is spelled: this text, which the token is in any case."),
            false => format!("How `{v}` is spelled: the token is this text and nothing else."),
        };
        Some(quote! {
            #[doc = #doc]
            #[allow(dead_code, non_upper_case_globals)]
            pub const #name: &str = #text;
        })
    });
    quote! { #(#consts)* }
}

// ---------------------------------------------------------------------
// Lowering: to runtime values (compile-time checking) and to code.

/// The loop past whitespace, by the table `WS`: 1-byte peek fast path
/// with SWAR-8 identical-byte skipping for indentation runs.
pub(crate) fn ws_skip_code(pos: TokenStream2, runtime: &TokenStream2) -> TokenStream2 {
    quote! {
        if #pos < bytes.len() && WS[bytes[#pos] as usize] {
            #pos += 1;
            if #pos < bytes.len() && WS[bytes[#pos] as usize] {
                #pos = #runtime::scan::skip_ws_run(bytes, #pos, &WS);
            }
        }
    }
}

// ---------------------------------------------------------------------
// The two places a scanner's code is put: the batch loop
// (`structural`, pushes into `out`) and the pull core
// (`__parso_scan_at`, returns one token). The same code of the same
// automaton; the [`Tail`] is the only difference.

/// A lexer of one mode as the place its scanner's code is put: a token
/// pushed and the loop gone round, or returned.
struct PlainSite<'a> {
    runtime: &'a TokenStream2,
    tail: Tail,
    ws_bytes: &'a [u8],
}

impl ir_arms::Site for PlainSite<'_> {
    fn accept(&self, kind: ir_arms::Kind) -> TokenStream2 {
        let kind = match kind {
            ir_arms::Kind::Is(kind) => {
                let kind = kind as u8;
                quote! { #kind }
            }
            ir_arms::Kind::In(kind, _) | ir_arms::Kind::Any(kind) => kind,
        };
        match self.tail {
            Tail::Batch => quote! {
                let __slot = bn & 63;
                bk[__slot] = #kind;
                bs[__slot] = (start as u32, i as u32);
                bn += 1;
                if bn == 64 {
                    __flush(out, kinds, &bs, &bk);
                    bn = 0;
                }
                continue 'outer;
            },
            Tail::Pull => quote! {
                return ::core::result::Result::Ok(::core::option::Option::Some((#kind, i - start)));
            },
        }
    }

    fn refuse(&self) -> TokenStream2 {
        match self.tail {
            Tail::Batch => quote! { break '__scan ::core::option::Option::Some(start); },
            Tail::Pull => quote! { return ::core::result::Result::Err(IR.refusal(0, bytes, start)); },
        }
    }

    fn resume(&self) -> TokenStream2 {
        quote! { IR.resume(0, __from, bytes, i, failed) }
    }

    fn runtime(&self) -> &TokenStream2 {
        self.runtime
    }

    fn learns(&self) -> Option<usize> {
        Some(0)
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

/// The kinds whose first byte leads from the start to a state that is
/// passed by its needles and from which no other kind is come to: such a
/// token's body and the bytes that stop it, by kind.
fn body_exits(a: &parso_core::ir::Automaton) -> Vec<(usize, Vec<u8>)> {
    let kinds_from = |from: usize| {
        let (mut seen, mut queue, mut kinds) = (vec![false; a.states()], vec![from], std::collections::BTreeSet::new());
        seen[from] = true;
        while let Some(s) = queue.pop() {
            kinds.extend(a.accepts(s));
            for &to in a.row(s) {
                let to = to as usize;
                if to != 0 && !seen[to] {
                    seen[to] = true;
                    queue.push(to);
                }
            }
        }
        kinds
    };
    let mut found = std::collections::BTreeMap::new();
    for &to in a.row(a.start()) {
        let to = to as usize;
        let Some(parso_core::ir::Way::Needles { needles, n, .. }) = (to != 0).then(|| a.way(to)).flatten() else { continue };
        if let [kind] = kinds_from(to).into_iter().collect::<Vec<_>>()[..] {
            found.insert(kind, needles[..n as usize].to_vec());
        }
    }
    found.into_iter().collect()
}

/// `lexer!` on tokens, which a test can make.
pub(crate) fn lexer_tokens(raw: TokenStream2) -> TokenStream2 {
    lexer_stayed(raw).unwrap_or_else(|refused| refused.out)
}

/// `lexer!` on tokens: the expansion, or its refusal with the names
/// kept (see `stub`) — what `file` expands of a description's own
/// file, too.
pub(crate) fn lexer_stayed(raw: TokenStream2) -> Result<TokenStream2, Refused> {
    if let Some(out) = file::expand(&raw, file::Kind::Lexer, lexer_stayed_in) {
        return Ok(out);
    }
    lexer_stayed_in(raw, true)
}

pub(crate) fn lexer_stayed_in(raw: TokenStream2, emit_hover: bool) -> Result<TokenStream2, Refused> {
    let runtime = resolve_runtime().ok();
    let is_bytes = bytes::is_byte_lexer(&raw);
    let hover = if emit_hover {
        runtime
            .as_ref()
            .map(|rt| crate::hover::emit(&raw, if is_bytes { crate::hover::Kind::Bytes } else { crate::hover::Kind::Lexer }, rt))
            .unwrap_or_default()
    } else {
        TokenStream2::new()
    };
    let mut recovered_stub: Option<TokenStream2> = None;
    let half = if is_bytes {
        (|| -> Result<LexerOut, Refused> {
            let (_, vis, rest) = macro_head(raw.clone(), false).map_err(Refused::from)?;
            let mut spans = Spans::default();
            let (model, errs) = spans.read_recover(rest, parso_dsl::text::bytes_recover);
            if let Some(err) = errs {
                if let Some(ref m) = model {
                    let name = spans.ident(&m.name, m.pos);
                    let mut seen = std::collections::BTreeSet::new();
                    let mut variants: Vec<Ident> = Vec::new();
                    for t in &m.tokens {
                        if seen.insert(t.name.clone()) {
                            variants.push(spans.ident(&t.name, t.pos));
                        }
                    }
                    if let Some(ref end) = m.end
                        && seen.insert(end.name.clone())
                    {
                        variants.push(spans.ident(&end.name, end.pos));
                    }
                    if let Some((_, _, body)) = crate::head::head(raw.clone()) {
                        let mut raw_names = Vec::new();
                        stub::token_names(body, &mut raw_names);
                        for rn in raw_names {
                            if seen.insert(crate::head::strip_raw(&rn)) {
                                variants.push(rn);
                            }
                        }
                    }
                    recovered_stub = Some(stub::lexer_module(&quote! { #vis }, &name, &variants, runtime.clone()));
                }
                return Err(Refused::from(err));
            }
            let model = model.expect("no errors implies model");
            let source = bytes::ByteSource { vis, name: spans.ident(&model.name, model.pos), model, spans };
            let parsed = source.input().map_err(Refused::from)?;
            let rt = resolve_runtime().map_err(Refused::from)?;
            bytes::expand(parsed, &rt)
        })()
    } else {
        (|| -> Result<LexerOut, Refused> {
            let (overrides, vis, rest) = macro_head(raw.clone(), true).map_err(Refused::from)?;
            let mut spans = Spans::default();
            let (model, errs) = spans.read_recover(rest, parso_dsl::text::lexer_recover);
            if let Some(err) = errs {
                if let Some(ref m) = model {
                    let name = spans.ident(&m.name, m.pos);
                    let mut seen = std::collections::BTreeSet::new();
                    let mut variants: Vec<Ident> = m
                        .tokens
                        .iter()
                        .chain(m.modes.iter().flat_map(|mode| &mode.tokens))
                        .filter(|t| seen.insert(t.name.clone()))
                        .map(|t| spans.ident(&t.name, t.pos))
                        .collect();
                    for (cname, _) in parso_dsl::lexer::Comment::tokens(&m.comments) {
                        if seen.insert(cname.clone()) {
                            variants.push(crate::head::raw_safe_ident(&cname, proc_macro2::Span::call_site()));
                        }
                    }
                    if let Some((_, _, body)) = crate::head::head(raw.clone()) {
                        let mut raw_names = Vec::new();
                        stub::token_names(body, &mut raw_names);
                        for rn in raw_names {
                            if seen.insert(crate::head::strip_raw(&rn)) {
                                variants.push(rn);
                            }
                        }
                    }
                    recovered_stub = Some(stub::lexer_module(&quote! { #vis }, &name, &variants, runtime.clone()));
                }
                return Err(Refused::from(err));
            }
            let model = model.expect("no errors implies model");
            let source = LexerSource { overrides, vis, name: spans.ident(&model.name, model.pos), model, spans };
            source.input().map_err(Refused::from).and_then(expand_lexer)
        })()
    };
    match half {
        Ok(out) => {
            let mut module = out.module;
            module.extend(hover);
            Ok(module)
        }
        Err(mut refused) => {
            let stub = recovered_stub.unwrap_or_else(|| stub::lexer(raw, runtime));
            refused.stayed = quote! { #stub #hover };
            refused.out.extend(refused.stayed.clone());
            Err(refused)
        }
    }
}

/// The lexer! lowering (the `expand_grammar` shape — the proc-macro
/// entry is bridge-locked outside an invocation, so the emission is
/// unit-testable through this fn).
pub(crate) fn expand_lexer(parsed: LexerInput) -> Result<LexerOut, Refused> {
    if explaining()
        && let Ok(report) = parso_dsl::report::lexer(&parsed.model)
    {
        eprint!("{report}");
    }
    if dumping_ir()
        && let Ok(Ok(ir)) = parsed.lowered.ir()
    {
        eprint!("lexer {}\n{}", parsed.model.name, ir.dump());
    }
    let runtime = resolve_runtime()?;
    // The kind ABI's cap, a kind being a byte and 255 the none sentinel
    // (FIRST_KIND/TK_END): an emitted lexer's own, a runtime one has none.
    if let Err(e) = parsed.lowered.fits_a_byte() {
        return Err(parsed.spans.error(&e).into());
    }
    // The checked lexer, built once: the construction checks run here,
    // and its IR is of the same instance.
    let parso_dsl::lexer::Plain { ws_chars, checked } = match parsed.lowered.build() {
        Ok(parso_dsl::lexer::Built::Plain(plain)) => plain,
        Ok(parso_dsl::lexer::Built::Moded(moded)) => return expand_moded_lexer(parsed, moded, &runtime),
        Err(e) => return Err(parsed.spans.error(&e).into()),
    };
    let ws_out = *ws_chars.iter().min().expect("ws_chars is nonempty");
    let ir = match parso_core::ir::LexIr::of_text(&checked) {
        Ok(ir) => Some(ir),
        Err(parso_core::ir::NoIr::States { .. }) => {
            return Err(syn::Error::new(
                parsed.name.span(),
                "this lexer exceeds the IR state cap and cannot be emitted",
            )
            .into());
        }
    };

    // -----------------------------------------------------------------
    // Emission.
    let vis = &parsed.vis;
    let name = &parsed.name;
    // The module carries the name's span, so an editor goes from `module::…` to the DSL.
    let module = crate::head::module_ident(name, true)?;
    // The top mode's tokens, named by where they stood, and its
    // whitespace: what the emission reads of the lowered lexer.
    let main = &parsed.lowered.modes[0];
    let tokens = named(&parsed.spans, &main.tokens);
    let ws = main.ws.as_ref().expect("the top level has whitespace");
    let variants: Vec<&Ident> = tokens.iter().map(|(n, _, _)| n).collect();
    // The lexer's expressions, baked: the value each is, as the Rust of
    // it — a class one literal however wide, so the emitted `lexer()`
    // is not a literal a member of one.
    let core = runtime.to_string();
    let runtime_regexes: Vec<TokenStream2> = tokens
        .iter()
        .map(|(_, e, _)| crate::baked(&e.re().bake(&core)))
        .collect();
    let runtime_ws: TokenStream2 = crate::baked(&ws.re().bake(&core));
    let kind_arms: Vec<TokenStream2> = variants
        .iter()
        .enumerate()
        .map(|(i, v)| quote! { #i => #name::#v, })
        .collect();
    // The named kind ABI: `K_*`, the count, what the lexer reads, and
    // `kind_index` — one emitter, however else this expansion differs
    // (see `abi`).
    let abi = kind_abi(name, &variants, true, true);
    let (k_consts, kind_count, text, kind_index) = (&abi.consts, &abi.count, &abi.text, &abi.index);
    let s_consts = spelling_consts(tokens.iter().map(|(n, e, _)| (n, e)));

    // `lang;`: the lexer's language as the tables and the `LANG` over
    // them (see `lang`).
    let lang = match parsed.model.lang.is_some() {
        true => {
            let lang = parso_dsl::lang::of_lexer(&parsed.lowered).map_err(|e| Refused::from(parsed.spans.error(&e)))?;
            crate::lang::items(&lang, "lexer")?
        }
        false => TokenStream2::new(),
    };

    let ws_all_ascii = ws_chars.iter().all(|c| (*c as u32) < 128);
    let ws_table: Vec<bool> = (0..256u32)
        .map(|b| {
            ws_all_ascii
                && b < 128
                && ws_chars.contains(&char::from_u32(b).expect("ascii"))
        })
        .collect();

    // The kernel form of the ws set and the three skip emissions (the
    // batch loop, the pull wrapper, the structural pass) — see
    // [`ws_skip_code`].
    let ws_set: Vec<u8> = if ws_all_ascii {
        ws_chars.iter().map(|c| *c as u32 as u8).collect()
    } else {
        Vec::new()
    };
    let ws_set_len = ws_set.len();
    // Whitespace of characters past ASCII is no set of bytes: the pull
    // and the scanner pass it by the IR's automaton, as `lex` does.
    let (pull_ws_skip, scanner_ws_skip) = if ws_all_ascii {
        (ws_skip_code(quote! { *pos }, &runtime), quote! {})
    } else {
        (
            quote! { *pos = IR.mode(0).skip_with(bytes, *pos, true); },
            quote! {
                #[inline]
                fn skip_ws(b: &[u8], p: usize) -> usize {
                    IR.mode(0).skip_with(b, p, true)
                }
            },
        )
    };
    let structural_ws_skip = ws_skip_code(quote! { i }, &runtime);

    // -----------------------------------------------------------------
    // The scanner: the mode's automaton printed as code, a token where
    // it ends pushed or returned. A lexer with no automaton of all its
    // tokens, past the cap of states, or with whitespace that is no set
    // of bytes, is lexed by its `IR`.
    let budget = parsed.overrides.unwrap_or(ir_arms::CODED_STATES);
    let printed = ir.as_ref().and_then(|ir| {
        let mode = ir.mode(0);
        let parso_core::ir::Tables::Merged(a) = mode.tables() else { return None };
        if mode.gap().is_some() {
            return None;
        }
        if dumping() {
            eprintln!("scanner: {}", ir_arms::census(a, budget));
        }
        let batch_site = PlainSite {
            runtime: &runtime,
            tail: Tail::Batch,
            ws_bytes: if ws_all_ascii { &ws_set } else { &[] },
        };
        let pull_site = PlainSite {
            runtime: &runtime,
            tail: Tail::Pull,
            ws_bytes: &[],
        };
        Some((
            ir_arms::token_ws(a, &batch_site, budget)?,
            ir_arms::token(a, &pull_site, budget)?,
        ))
    });
    if parsed.overrides.is_some() && printed.is_none() {
        return Err(syn::Error::new(
            parsed.name.span(),
            "`#[plan]` has nothing to force: this lexer's scanner is not printed, it is lexed by its `IR`",
        )
        .into());
    }
    let (structural_token, pull_token) = match printed {
        Some(((batch, folded_ws), pull)) => {
            let loop_ws_skip = if folded_ws {
                quote! {}
            } else {
                quote! {
                    #structural_ws_skip
                    if i >= bytes.len() {
                        break;
                    }
                }
            };
            (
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
                    fn __refuse(bytes: &[u8], start: usize) -> #runtime::lex::LexError {
                        IR.refusal(0, bytes, start)
                    }
                    let mut bs = [(0u32, 0u32); 64];
                    let mut bk = [0u8; 64];
                    let mut bn = 0usize;
                    let __err_at: ::core::option::Option<usize> = '__scan: {
                        'outer: while i < bytes.len() {
                            #loop_ws_skip
                            let start = i;
                            #batch
                        }
                        ::core::option::Option::None
                    };
                    if let ::core::option::Option::Some(start) = __err_at {
                        return ::core::result::Result::Err(__refuse(bytes, start));
                    }
                    if bn > 0 {
                        __flush(out, kinds, &bs[..bn], &bk[..bn]);
                    }
                },
                quote! {
                    let mut i = start;
                    #pull
                },
            )
        }
        None => (
            quote! {
                while let ::core::option::Option::Some(s) = IR.next_span(input, &mut i, failed)? {
                    out.push((s.start as u32, (s.start + s.len) as u32));
                    kinds.push(s.kind as u8);
                }
            },
            quote! {
                IR.next_span_at(bytes, start, ::core::option::Option::Some(failed)).map(|token| token.map(|(kind, len)| (kind as u8, len)))
            },
        ),
    };

    // The bytes a delimited token's body stops at, the escape tier's
    // STRUCTURAL half: writers join their policy bytes around these
    // (parso_format::escape). Read off the IR: a token whose first byte
    // leads to a state of its own passed by its needles, a string's body.
    let escape_needle_decls: Vec<TokenStream2> = ir
        .as_ref()
        .map(|ir| match ir.mode(0).tables() {
            parso_core::ir::Tables::Merged(a) => body_exits(a),
            parso_core::ir::Tables::Apart(all) => all
                .iter()
                .enumerate()
                .flat_map(|(kind, a)| body_exits(a).into_iter().map(move |(_, needles)| (kind, needles)))
                .collect(),
        })
        .unwrap_or_default()
        .into_iter()
        .map(|(kind, needles)| {
            let (name, n) = (format_ident!("ESCAPE_NEEDLES_{}", variants[kind]), needles.len());
            quote! {
                #[doc(hidden)]
                #[allow(non_upper_case_globals)]
                pub const #name: [u8; #n] = [#(#needles),*];
            }
        })
        .collect();

    // Per-token marker types: `grammar!` references these so an unknown
    // token name in a grammar fails to compile with "cannot find type
    // `__token_X` in module …" — proc macros cannot enumerate another
    // macro's output, but they can name its types.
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
    let ir_item = ir_static(ir.as_ref(), &runtime);
    let literals = literals_static(&parsed.lowered);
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

            #[allow(non_upper_case_globals)]
            const WS: [bool; 256] = [#(#ws_table),*];
            /// The ws byte set — the kernel form of `WS` (the scan
            /// primitives compare vector-wide over exactly these
            /// members); empty when the ws names non-ASCII bytes.
            #[allow(non_upper_case_globals)]
            const WS_SET: [u8; #ws_set_len] = [#(#ws_set),*];
            #(#escape_needle_decls)*

            /// Token index → variant (the index form `lex`'s and
            /// `structural`'s `kinds` carry).
            #[inline]
            pub fn kind_of(kind: usize) -> #name {
                match kind {
                    #(#kind_arms)*
                    _ => ::core::unreachable!("kind indices come from the macro"),
                }
            }

            /// The whole-document scan result: byte spans with each
            /// token's kind beside it (struct-of-arrays — `kinds` is
            /// one byte per token, which caps a grammar at 255 token
            /// kinds; map through [`kind_of`]). [`lex`] and — when
            /// the shape gate admits the grammar — `structural` both
            /// return it; struct-of-arrays is what every consumer
            /// walks (the batch token tier serves it verbatim, and an
            /// array-of-structs intermediate cost a remap pass that
            /// profiled at a tenth of the events walk).
            #[derive(::core::clone::Clone, ::core::fmt::Debug)]
            pub struct Structural {
                /// `(start, end)` byte pairs, eight bytes each.
                pub spans: ::std::vec::Vec<(u32, u32)>,
                /// The kind of every span, index form.
                pub kinds: ::std::vec::Vec<u8>,
            }

            #k_consts
            #s_consts

            #kind_count

            #text

            #kind_index

            #literals

            #lang

            /// The lexer over characters, the reference: built on the
            /// call and held to the construction checks again, which
            /// passed as the macro expanded. A caller that asks often
            /// keeps it.
            #[allow(dead_code)]
            pub fn lexer() -> #runtime::lex::Lexer<char> {
                #runtime::lex::Lexer::new(#ws_out, #runtime_ws, ::std::vec![#(#runtime_regexes),*])
                    .expect("the checks validated this at expansion")
            }

            /// One token, as [`structural`] scans it, returned and not
            /// pushed. `start` names a byte position inside `bytes`
            /// that is not whitespace (the caller owns ws and the end
            /// check). The error is [`lex`]'s exact `LexError`;
            /// `Ok(None)` only at/after end of input.
            #[doc(hidden)]
            #[inline]
            #[allow(unused_labels, unused_variables, unused_mut, unused_assignments, unreachable_code)]
            pub fn __parso_scan_at(
                bytes: &[u8],
                start: usize,
                failed: &mut #runtime::ir::Failed,
            ) -> ::core::result::Result<
                ::core::option::Option<(u8, usize)>,
                #runtime::lex::LexError,
            > {
                if start >= bytes.len() {
                    return ::core::result::Result::Ok(
                        ::core::option::Option::None,
                    );
                }
                #pull_token
            }

            /// The pull form for direct cursors: the whitespace skip
            /// inline (written out at each site, since a shared function
            /// measured slower), then one token via
            /// [`__parso_scan_at`]. Advances `*pos` past the token;
            /// `Ok(None)` at end of input; the tuple is
            /// `(kind index, start, len)`.
            #[doc(hidden)]
            pub fn next_token(
                bytes: &[u8],
                pos: &mut usize,
                failed: &mut #runtime::ir::Failed,
            ) -> ::core::result::Result<
                ::core::option::Option<(u8, usize, usize)>,
                #runtime::lex::LexError,
            > {
                #pull_ws_skip
                let start = *pos;
                match __parso_scan_at(bytes, start, failed)? {
                    ::core::option::Option::Some((kind, len)) => {
                        *pos = start + len;
                        ::core::result::Result::Ok(
                            ::core::option::Option::Some((
                                kind, start, len,
                            )),
                        )
                    }
                    ::core::option::Option::None => {
                        ::core::result::Result::Ok(
                            ::core::option::Option::None,
                        )
                    }
                }
            }

            /// The unified scanner (parso_core::scanner::Scanner) over
            /// the COMPILED pull form — the same plan [`lex`] walks,
            /// maximal munch with grammar validation in the single
            /// scan, the engine's own error data (expected set, found
            /// byte) riding the trait.
            impl #runtime::scanner::Scanner for #name {
                fn is_ws(b: u8) -> bool {
                    WS[b as usize]
                }
                fn ws_bytes() -> &'static [u8] {
                    &WS_SET
                }
                #scanner_ws_skip
                fn scan_one(
                    b: &[u8],
                    from: usize,
                    failed: &mut #runtime::ir::Failed,
                ) -> ::core::result::Result<
                    (u8, usize),
                    #runtime::lex::LexError,
                > {
                    match __parso_scan_at(b, from, failed) {
                        ::core::result::Result::Ok(
                            ::core::option::Option::Some(t),
                        ) => ::core::result::Result::Ok(t),
                        // Past the end: the caller's bounds miss —
                        // a position-only error, never a panic.
                        ::core::result::Result::Ok(
                            ::core::option::Option::None,
                        ) => ::core::result::Result::Err(
                            #runtime::lex::LexError::at(from),
                        ),
                        ::core::result::Result::Err(e) => {
                            ::core::result::Result::Err(e)
                        }
                    }
                }
            }

            /// This lexer with one token lexed ahead: what a reader
            /// stands on.
            #[allow(dead_code)]
            pub type Ahead<'i> = #runtime::read::TextAhead<'i, #name>;

            /// [`Ahead`] at the start of `input`.
            #[allow(dead_code)]
            #[inline]
            pub fn ahead(input: &str) -> Ahead<'_> {
                #runtime::read::TextAhead::new(input)
            }

            /// The whole input as tokens: [`structural`], under the
            /// name every lexer has.
            pub fn lex(
                input: &str,
            ) -> ::core::result::Result<
                Structural,
                #runtime::lex::LexError,
            > {
                structural(input)
            }

            /// The whole input in one validating pass: one
            /// `(start, end)` pair per token (eight bytes) with the
            /// token's kind beside it (index form — map through
            /// [`kind_of`]), the lexer's automaton as code. An error
            /// carries the offset its token starts at.
            pub fn structural(
                input: &str,
            ) -> ::core::result::Result<
                Structural,
                #runtime::lex::LexError,
            > {
                let bytes = input.len();
                // One byte per token — the dense grammars
                // (json: a token every ~1.6 bytes) blow the
                // spans heuristic and pay a mid-scan realloc
                // otherwise; a full-length reserve is one
                // byte of input per byte of input and never
                // grows.
                let mut spans = ::std::vec::Vec::with_capacity(bytes / 3 + 1);
                let mut kinds = ::std::vec::Vec::with_capacity(bytes);
                structural_from(input, &mut spans, &mut kinds)?;
                ::core::result::Result::Ok(Structural { spans, kinds })
            }

            /// [`structural`] into two buffers of the caller's,
            /// emptied first and kept for the next input: many
            /// small inputs, a line each, then cost no
            /// allocation. After an error the buffers are empty.
            pub fn structural_into(
                input: &str,
                spans: &mut ::std::vec::Vec<(u32, u32)>,
                kinds: &mut ::std::vec::Vec<u8>,
            ) -> ::core::result::Result<(), #runtime::lex::LexError> {
                spans.clear();
                kinds.clear();
                spans.reserve(input.len() / 3 + 1);
                kinds.reserve(input.len());
                let scanned = structural_from(input, spans, kinds);
                if scanned.is_err() {
                    spans.clear();
                    kinds.clear();
                }
                scanned
            }

            // The loop, once, for the two above, filling buffers
            // it is lent: handed over by value and given back,
            // they were 85 instructions of moving a document.
            // Not inlined into them: tried, and every typed row
            // was 1% to 3% more instructions. Said, because where
            // `structural_into` is not called the compiler inlined
            // it into `structural` anyway, and the one scanner was
            // two codes, timed apart by which binary had which.
            #[inline(never)]
            #[allow(unused_labels, unused_variables, unused_mut, unused_assignments, unreachable_code)]
            fn structural_from(
                input: &str,
                out: &mut ::std::vec::Vec<(u32, u32)>,
                kinds: &mut ::std::vec::Vec<u8>,
            ) -> ::core::result::Result<(), #runtime::lex::LexError> {
                let bytes = input.as_bytes();
                // Said here for the loop to know, as it did when
                // the buffers were made beside it.
                ::core::assert!(kinds.is_empty() && kinds.capacity() >= bytes.len());
                ::core::assert!(out.is_empty() && out.capacity() > bytes.len() / 3);
                let mut i = 0usize;
                let failed = &mut #runtime::ir::Failed::default();
                #structural_token
                ::core::result::Result::Ok(())
            }

            /// How a call of [`TokenSource::next_chunk`] ended.
            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
            #[must_use]
            pub enum Chunk {
                /// The chunk's bound was reached, and the input goes on.
                More,
                /// The input ended, `depth` modes still open, which for a
                /// lexer with none is none: what [`structural_open`]
                /// reports as its depth, and no error.
                End(usize),
            }

            /// The input as a resident stream of tokens, a chunk at a
            /// time: the cursor, the memo of where walks lead nowhere and
            /// a sticky error, all the source's own; the tokens go into
            /// the caller's [`Structural`], emptied and filled again each
            /// call. [`next_chunk`] scans up to [`Self::CHUNK`] tokens by
            /// [`next_token`], the pull form, so gives the tokens and the
            /// errors [`structural`] does, one token's scan at a time.
            #[derive(::core::fmt::Debug)]
            pub struct TokenSource<'i> {
                bytes: &'i [u8],
                pos: usize,
                failed: #runtime::ir::Failed,
                error: ::core::option::Option<#runtime::lex::LexError>,
            }

            impl<'i> TokenSource<'i> {
                /// How many tokens one [`next_chunk`](Self::next_chunk) scans at most.
                pub const CHUNK: usize = 64;

                /// At the start of `input`.
                pub fn new(input: &'i str) -> Self {
                    TokenSource {
                        bytes: input.as_bytes(),
                        pos: 0,
                        failed: #runtime::ir::Failed::default(),
                        error: ::core::option::Option::None,
                    }
                }

                /// At the start of `input` again, on the same source: the
                /// memo the last input taught is dropped, being of its
                /// bytes alone, and a sticky error is forgotten.
                pub fn reset(&mut self, input: &'i str) {
                    self.bytes = input.as_bytes();
                    self.pos = 0;
                    self.failed = #runtime::ir::Failed::default();
                    self.error = ::core::option::Option::None;
                }

                /// Up to [`Self::CHUNK`] tokens into `out`, emptied first;
                /// its capacity is kept, so a buffer filled once is not
                /// allocated in again. [`Chunk::More`] where the input
                /// goes on, [`Chunk::End`] where it ended (no modes to
                /// be open). An error is sticky: a scan that fails after
                /// the chunk has tokens gives them with `More`, the
                /// error on the next call; one that fails before any
                /// gives the error now; and every call after gives the
                /// same error and no tokens.
                pub fn next_chunk(
                    &mut self,
                    out: &mut Structural,
                ) -> ::core::result::Result<Chunk, #runtime::lex::LexError> {
                    self.next_chunk_with_limit(out, Self::CHUNK)
                }

                /// [`next_chunk`](Self::next_chunk) with a bound of the
                /// caller's, one token at least: what the tests cut an
                /// input at every size with.
                #[doc(hidden)]
                pub fn next_chunk_with_limit(
                    &mut self,
                    out: &mut Structural,
                    limit: usize,
                ) -> ::core::result::Result<Chunk, #runtime::lex::LexError> {
                    ::core::assert!(limit > 0, "a chunk scans at least one token");
                    out.spans.clear();
                    out.kinds.clear();
                    if let ::core::option::Option::Some(e) = &self.error {
                        return ::core::result::Result::Err(e.clone());
                    }
                    let (bytes, pos, failed) = (self.bytes, &mut self.pos, &mut self.failed);
                    let mut scanned = 0usize;
                    while scanned < limit {
                        match next_token(bytes, pos, failed) {
                            ::core::result::Result::Ok(
                                ::core::option::Option::Some((kind, start, len)),
                            ) => {
                                out.kinds.push(kind);
                                out.spans.push((start as u32, (start + len) as u32));
                                scanned += 1;
                            }
                            ::core::result::Result::Ok(
                                ::core::option::Option::None,
                            ) => return ::core::result::Result::Ok(Chunk::End(0)),
                            ::core::result::Result::Err(e) => {
                                self.error = ::core::option::Option::Some(e.clone());
                                return match scanned == 0 {
                                    true => ::core::result::Result::Err(e),
                                    false => ::core::result::Result::Ok(Chunk::More),
                                };
                            }
                        }
                    }
                    // A full chunk that used the input up ends it in this
                    // call, past the whitespace after its last token as
                    // the next call would have passed it.
                    #pull_ws_skip
                    ::core::result::Result::Ok(match *pos < bytes.len() {
                        true => Chunk::More,
                        false => Chunk::End(0),
                    })
                }
            }

            /// [`structural`] and how many modes the input ends inside,
            /// which for a lexer with none is none: what a lexer with
            /// modes has under this name, so that one caller serves both.
            pub fn structural_open(
                input: &str,
            ) -> ::core::result::Result<(Structural, usize), #runtime::lex::LexError> {
                structural(input).map(|scan| (scan, 0))
            }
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
