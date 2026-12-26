//! The `lexer!` proc macro: a token-definition DSL whose grammars are
//! validated **at compile time** by the same construction checks the
//! runtime engine uses (`parso_core::lex::Lexer::new` — the six
//! reversibility checks). A grammar that would fail construction
//! becomes a compile error pointing at the DSL.
//!
//! ```ignore
//! parso::lexer! {
//!     Kind {
//!         ws    = [' ' '\n' '\t'];
//!         Ident = ['a'..='z'] ['a'..='z' '0'..='9']*;
//!         Int   = ['0'..='9']+;
//!         Let   = "let";
//!     }
//! }
//! ```
//!
//! Emits: an enum with one variant per token (declaration order) and
//! `fn lex(&str) -> Result<Structural, LexError>` — the
//! struct-of-arrays scan result (`spans: Vec<(u32, u32)>` beside one
//! kind byte per token, index form; `kind_of` maps back) — over
//! **byte** spans, using the byte-level UTF-8 automata. The whitespace
//! must be a plain character set; its smallest character becomes the
//! separator the checks require.
//!
//! Expression syntax, by precedence: alternation `a | b`, sequence by
//! juxtaposition, postfix `*` `+` `?`, and atoms: string literals
//! `"let"`, character literals `'x'`, classes `['a'..='z' '_']` with
//! optional negation `[^'"' '\\']`, and groups `( ... )`.
//!
//! With `bytes` before the name the lexer is over bytes and not text,
//! for a binary format: no whitespace, tokens abutting, and a token's
//! length or a container's item count read from the input. See
//! `bytes.rs`.
//!
//! ```ignore
//! parso::lexer! {
//!     pub bytes Frames {
//!         Nil  = 0xC0;
//!         Text = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8);
//!         List = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16);
//!         end End;
//!     }
//! }
//! ```

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Lit, Token};

use parso_dsl::grammar::{Item as SeqItem, Named, NEXT_TIER};
use parso_dsl::lexer::{expand_ranges, Expr, ExprKind, Then};
use parso_dsl::At;
use parso_dsl::text::Tree;

mod ast;
mod bytes;
mod descent;
mod file;
mod handle;
mod parser;
mod reader;
mod steps;
mod stub;
mod lr_arms;
mod ir_arms;

/// What a token that ended does: pushed, the scan going on, or returned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tail {
    Batch,
    Pull,
}

mod derive_scan;

/// `#[derive(Scan)]`: a record, a line of fields, read by the pattern
/// in `#[scan("{ip} - {user} [{time}] {status}")]` on the type. A field
/// that is text is ended by what follows it; any other type ends itself
/// and is a `Scan`; what would let a record be read two ways is refused
/// where the type is compiled (attribute syntax in `derive_scan.rs`).
#[proc_macro_derive(Scan, attributes(scan))]
pub fn derive_scan(input: TokenStream) -> TokenStream {
    derive_scan::expand_scan(input.into()).into()
}

/// `#[derive(Print)]`: a record written by the pattern `#[derive(Scan)]`
/// reads it by, a space of the pattern as one space.
#[proc_macro_derive(Print, attributes(scan))]
pub fn derive_print(input: TokenStream) -> TokenStream {
    derive_scan::expand_print(input.into()).into()
}

// ---------------------------------------------------------------------
// The DSL's abstract syntax

struct LexerInput {
    /// How many states are code, forced by `#[plan(...)]` before the lexer.
    overrides: Option<usize>,
    vis: syn::Visibility,
    name: Ident,
    ws: Expr,
    /// (variant name, expression) in declaration order.
    tokens: Vec<(Ident, Expr)>,
    /// Parallel to `tokens`: what each does to the mode stack.
    thens: Vec<Then>,
    /// `mode x { … }` blocks, in declaration order. A lexer with none,
    /// and no `=>` either, takes the plain path untouched.
    modes: Vec<ModeInput>,
    /// What all of the above was read off: the lexer as `parso-dsl`
    /// lowers it, which the checks are run on.
    lowered: parso_dsl::lexer::Lowered,
    spans: Spans,
    /// The lexer as it is written, for `DSL`.
    model: parso_dsl::lexer::Lexer,
}

/// `PARSO_DUMP` set, to anything but `explain` or `ir`: what was planned
/// and what is emitted, in full, to stderr.
pub(crate) fn dumping() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what != "explain" && what != "ir")
}

/// `PARSO_DUMP=ir`: a lexer's IR, `parso_core::ir::LexIr::dump`, and
/// nothing else.
fn dumping_ir() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what == "ir")
}

/// `PARSO_DUMP=explain`: what the description costs, `parso::dsl::report`'s
/// account of it, and nothing else.
fn explaining() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what == "explain")
}

/// `DSL`, the item every expansion has: its own description, as text
/// `parso::dsl::text` reads back.
/// `IR`, the item a lexer of text has where it has an IR: the tables a
/// lexer built while a program runs is run by, as a constant, held to
/// `verify` here.
fn ir_static(ir: Option<&parso_core::ir::LexIr>, runtime: &TokenStream2) -> TokenStream2 {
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
fn literals_static(lowered: &parso_dsl::lexer::Lowered) -> TokenStream2 {
    let literals = lowered.modes.iter().flat_map(|mode| &mode.tokens).map(|token| {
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

fn dsl_const(what: &str, text: &str) -> TokenStream2 {
    let doc = format!(
        " This {what} as it is written, comments and layout aside: what the macro was given, and what \
         `parso::dsl::text` reads back to the same description."
    );
    quote! {
        #[doc = #doc]
        pub const DSL: &str = #text;
    }
}

/// A `mode x { … }` block.
struct ModeInput {
    /// `None` is a raw mode: nothing is skipped, its tokens abut.
    ws: Option<Expr>,
    tokens: Vec<(Ident, Expr, Then)>,
}

/// The spans of what a macro read, a [`At`] of the description being
/// the place of one: `parso-dsl` knows no span, and says where an error
/// is by the position it was given.
#[derive(Default, Clone)]
struct Spans {
    spans: Vec<Span>,
}

impl Spans {
    fn at(&mut self, span: Span) -> At {
        self.spans.push(span);
        At(self.spans.len() as u32 - 1)
    }

    fn span(&self, pos: impl Into<parso_dsl::Pos>) -> Span {
        self.spans[pos.into().0 as usize]
    }

    /// A refusal as plain lines, `note: …` and `help: …` after its
    /// message, at its place; each other place it is about an error of
    /// its own there, a macro's error having one span.
    fn error(&self, e: &parso_dsl::Error) -> syn::Error {
        let mut error = syn::Error::new(self.span(e.at), e.to_string());
        for (at, said) in &e.labels {
            error.combine(syn::Error::new(self.span(*at), said));
        }
        error
    }

    /// The identifier a description kept as its text.
    fn ident(&self, name: &str, pos: At) -> Ident {
        match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, self.span(pos)),
            None => Ident::new(name, self.span(pos)),
        }
    }

    /// `input` read by `read`, one of `parso_dsl::text`'s readers of
    /// trees: the tokens made trees, each at its span, a group's close
    /// at the span of its closing bracket, as `syn` says the end of a
    /// group, and the end of the input at the call.
    fn read<T>(&mut self, input: TokenStream2, read: fn(&[Tree], At) -> Result<T, parso_dsl::Error>) -> syn::Result<T> {
        let trees = self.trees(input);
        let end = self.at(Span::call_site());
        read(&trees, end).map_err(|e| self.error(&e))
    }

    fn trees(&mut self, input: TokenStream2) -> Vec<Tree> {
        let mut out = Vec::new();
        for token in input {
            self.tree(token, &mut out);
        }
        out
    }

    fn tree(&mut self, token: proc_macro2::TokenTree, out: &mut Vec<Tree>) {
        use parso_dsl::tree::{Delim, Kind, Lit as L};
        use proc_macro2::{Delimiter, Spacing, TokenTree};
        let kind = match token {
            TokenTree::Group(group) => {
                let delim = match group.delimiter() {
                    Delimiter::Parenthesis => Delim::Paren,
                    Delimiter::Bracket => Delim::Bracket,
                    Delimiter::Brace => Delim::Brace,
                    // What a `macro_rules!` passed in, as if written here.
                    Delimiter::None => {
                        group.stream().into_iter().for_each(|token| self.tree(token, out));
                        return;
                    }
                };
                let at = self.at(group.span());
                let inner = self.trees(group.stream());
                let close = self.at(group.span_close());
                out.push(Tree { at, kind: Kind::Group(delim, inner, close) });
                return;
            }
            TokenTree::Ident(ref ident) => Kind::Ident(ident.to_string()),
            TokenTree::Punct(ref punct) => Kind::Punct(punct.as_char(), punct.spacing() == Spacing::Joint),
            TokenTree::Literal(ref literal) => Kind::Lit(match Lit::new(literal.clone()) {
                Lit::Str(s) if s.suffix() == "i" => L::Folded(s.value()),
                Lit::Str(s) => L::Str(s.value()),
                Lit::Char(c) if c.suffix() == "i" => L::Folded(c.value().to_string()),
                Lit::Char(c) => L::Char(c.value()),
                Lit::Byte(b) => L::Byte(b.value()),
                Lit::ByteStr(b) => L::ByteStr(b.value()),
                Lit::Int(n) if !matches!(n.suffix(), "f32" | "f64") => L::Int(n.base10_digits().to_string()),
                // A float, or a literal no description has.
                _ => L::Float,
            }),
        };
        let at = self.at(token.span());
        out.push(Tree { at, kind });
    }
}

/// `#[plan(states = N)]` before a lexer: how many states of a mode its
/// scanner has as code, the rest walked by the IR's tables, where the
/// macro would decide. For testing and measurement: the tokens and the
/// errors are the same of any. Inside the braces any `ident = expr` is a
/// token, so options can't live there.
fn parse_plan_attr(input: ParseStream) -> syn::Result<Option<usize>> {
    if !input.peek(Token![#]) {
        return Ok(None);
    }
    input.parse::<Token![#]>()?;
    let attr;
    syn::bracketed!(attr in input);
    let name: Ident = attr.parse()?;
    if name != "plan" {
        return Err(syn::Error::new(name.span(), "the only attribute here is `#[plan(...)]`"));
    }
    let items;
    syn::parenthesized!(items in attr);
    let key: Ident = items.parse()?;
    if key != "states" {
        return Err(syn::Error::new(key.span(), "`#[plan]` has one key, `states`"));
    }
    items.parse::<Token![=]>()?;
    let states = items.parse::<syn::LitInt>()?.base10_parse::<usize>()?;
    if !items.is_empty() {
        items.parse::<Token![,]>()?;
    }
    Ok(Some(states))
}

/// A lexer as it was read, before anything is made of it.
struct LexerSource {
    overrides: Option<usize>,
    vis: syn::Visibility,
    name: Ident,
    model: parso_dsl::lexer::Lexer,
    spans: Spans,
}

impl Parse for LexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        LexerSource::read(input.parse()?)?.input()
    }
}

/// What stands before a description, the macro's alone: `#[plan(…)]`
/// for a lexer of text, and the visibility; and the rest.
fn macro_head(input: TokenStream2, plan: bool) -> syn::Result<(Option<usize>, syn::Visibility, TokenStream2)> {
    use syn::parse::Parser as _;
    (|input: ParseStream| {
        let overrides = if plan { parse_plan_attr(input)? } else { None };
        Ok((overrides, input.parse()?, input.parse()?))
    })
    .parse2(input)
}

impl LexerSource {
    /// Reads a lexer by `parso_dsl::text`.
    fn read(input: TokenStream2) -> syn::Result<Self> {
        let (overrides, vis, rest) = macro_head(input, true)?;
        let mut spans = Spans::default();
        let model = spans.read(rest, parso_dsl::text::lexer_in)?;
        Ok(LexerSource { overrides, vis, name: spans.ident(&model.name, model.pos), model, spans })
    }
}

impl LexerSource {
    /// What the expansion reads, of the lexer lowered.
    fn input(self) -> syn::Result<LexerInput> {
        let LexerSource { overrides, vis, name, model, spans } = self;
        if model.tokens.is_empty() {
            return Err(syn::Error::new(name.span(), "the lexer has no tokens"));
        }
        let lowered = model.lower().map_err(|e| spans.error(&e))?;
        let named = |tokens: &[parso_dsl::lexer::Token]| -> Vec<(Ident, Expr, Then)> {
            tokens.iter().map(|t| (spans.ident(&t.name, t.pos), t.expr.clone(), t.then.clone())).collect()
        };
        let (main, rest) = lowered.modes.split_first().expect("the top level is a mode");
        let (mut tokens, mut thens) = (Vec::new(), Vec::new());
        for (ident, expr, then) in named(&main.tokens) {
            tokens.push((ident, expr));
            thens.push(then);
        }
        let modes = rest
            .iter()
            .map(|mode| ModeInput { ws: mode.ws.clone(), tokens: named(&mode.tokens) })
            .collect();
        let ws = main.ws.clone().expect("the top level has whitespace");
        Ok(LexerInput { overrides, vis, name, ws, tokens, thens, modes, lowered, spans, model })
    }
}

/// `S_<Token>` for every token that is one literal: the text a writer
/// has to produce for the lexer to read that token back. A token with a
/// class, a choice or a repetition in it has no one spelling and gets no
/// const, so naming it is a compile error.
fn spelling_consts<'a>(tokens: impl Iterator<Item = (&'a Ident, &'a Expr)>) -> TokenStream2 {
    let consts = tokens.filter_map(|(v, e)| {
        let text = match &e.kind {
            ExprKind::Sym(c) => c.to_string(),
            ExprKind::Str(s) => s.clone(),
            // Written as it was declared, read in any case.
            ExprKind::Fold(s) => s.clone(),
            _ => return None,
        };
        let name = format_ident!("S_{}", v);
        let doc = match &e.kind {
            ExprKind::Fold(_) => format!("How `{v}` is spelled: this text, which the token is in any case."),
            _ => format!("How `{v}` is spelled: the token is this text and nothing else."),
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

fn to_tokens(expr: &Expr, runtime: &TokenStream2) -> TokenStream2 {
    match &expr.kind {
        ExprKind::Sym(c) => quote! { #runtime::re::Re::sym(#c) },
        ExprKind::Str(s) => quote! { #runtime::re::Re::string(#s.chars()) },
        ExprKind::Fold(s) => quote! { #runtime::re::Re::string_ci(#s.chars()) },
        ExprKind::Class(ranges, false) => {
            let chars = expand_ranges(ranges);
            quote! { #runtime::re::Re::set([#(#chars),*]) }
        }
        ExprKind::Class(ranges, true) => {
            let chars = expand_ranges(ranges);
            quote! { #runtime::re::Re::not_set([#(#chars),*]) }
        }
        ExprKind::Concat(parts) => {
            let parts = parts.iter().map(|p| to_tokens(p, runtime));
            quote! { #runtime::re::Re::concat_all([#(#parts),*]) }
        }
        ExprKind::Alt(parts) => {
            let parts = parts.iter().map(|p| to_tokens(p, runtime));
            quote! { #runtime::re::Re::union_all([#(#parts),*]) }
        }
        ExprKind::Diff(parts) => {
            let parts = parts.iter().map(|p| to_tokens(p, runtime));
            quote! {{
                let mut iter = [#(#parts),*].into_iter();
                let mut acc = iter.next().expect("nonempty");
                for sub in iter {
                    acc = acc.inter(sub.complement());
                }
                acc
            }}
        }
        ExprKind::Star(inner) => {
            let inner = to_tokens(inner, runtime);
            quote! { #inner.star() }
        }
        ExprKind::Plus(inner) => {
            let inner = to_tokens(inner, runtime);
            quote! { #inner.plus() }
        }
        ExprKind::Opt(inner) => {
            let inner = to_tokens(inner, runtime);
            quote! { #inner.opt() }
        }
        ExprKind::Named(name) => unreachable!("`{name}` in a lowered expression"),
    }
}

/// The loop past whitespace, by the table `WS`. Guarded kernels lost to
/// it on real gaps, which are a few bytes (the receipts in BENCHMARKS.md).
fn ws_skip_code(pos: TokenStream2) -> TokenStream2 {
    quote! {
        while #pos < bytes.len() && WS[bytes[#pos] as usize] {
            #pos += 1;
        }
    }
}

// ---------------------------------------------------------------------
// The macro

/// Resolves where the runtime's modules are for emitted code: the
/// facade's hidden `__private` (the user may have renamed the `parso`
/// dependency), or `parso-core` itself.
///
/// Inside our own workspace the facade is `Itself`, where `::parso`
/// does not resolve — but `parso-core` is always a dependency there,
/// so fall through to it.
fn resolve_runtime() -> Result<TokenStream2, syn::Error> {
    let parso_lookup = proc_macro_crate::crate_name("parso");
    let core_lookup = proc_macro_crate::crate_name("parso-core");
    match (&parso_lookup, &core_lookup) {
        (Ok(proc_macro_crate::FoundCrate::Name(name)), _)
        | (_, Ok(proc_macro_crate::FoundCrate::Name(name))) => {
            let ident = Ident::new(name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident::__private })
        }
        _ => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!(
                "parso: cannot resolve the runtime crate \
                 (parso: {parso_lookup:?}, parso-core: {core_lookup:?})"
            ),
        )),
    }
}

/// Where the record tier is for what `derive(Scan)` and `derive(Print)`
/// emit: `record` of the facade where the user names that, the crate
/// itself in our own workspace.
pub(crate) fn resolve_record() -> Result<TokenStream2, syn::Error> {
    use proc_macro_crate::FoundCrate;
    if let Ok(FoundCrate::Name(name)) = proc_macro_crate::crate_name("parso") {
        let ident = Ident::new(&name, proc_macro2::Span::call_site());
        return Ok(quote! { ::#ident::record::__private });
    }
    match proc_macro_crate::crate_name("parso-record") {
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident::__private })
        }
        // Its own tests and examples, which see it by its name.
        Ok(FoundCrate::Itself) => Ok(quote! { ::parso_record::__private }),
        Err(e) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("parso: cannot resolve the record tier's crate, `parso` or `parso-record` ({e})"),
        )),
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
                kinds.push(#kind);
                out.push((start as u32, i as u32));
                continue 'outer;
            },
            Tail::Pull => quote! {
                return ::core::result::Result::Ok(::core::option::Option::Some((#kind, i - start)));
            },
        }
    }

    fn refuse(&self) -> TokenStream2 {
        quote! { return ::core::result::Result::Err(IR.refusal(0, bytes, start)); }
    }

    fn resume(&self) -> TokenStream2 {
        quote! { IR.resume(0, __from, bytes, i) }
    }

    fn runtime(&self) -> &TokenStream2 {
        self.runtime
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

#[proc_macro]
pub fn lexer(input: TokenStream) -> TokenStream {
    lexer_tokens(input.into()).into()
}

/// `lexer!` on tokens, which a test can make.
fn lexer_tokens(raw: TokenStream2) -> TokenStream2 {
    if let Some(out) = file::expand(&raw, file::Kind::Lexer, lexer_tokens) {
        return out;
    }
    let input = raw.clone();
    let mut out = if bytes::is_byte_lexer(&raw) {
        match (syn::parse2::<bytes::ByteLexerInput>(input), resolve_runtime()) {
            (Ok(parsed), Ok(runtime)) => bytes::expand(parsed, &runtime),
            (Err(e), _) | (_, Err(e)) => e.to_compile_error(),
        }
    } else {
        match syn::parse2::<LexerInput>(input) {
            Ok(parsed) => expand_lexer(parsed),
            Err(e) => e.to_compile_error(),
        }
    };
    // A refusal keeps the names: see `stub`.
    if stub::is_only_error(&out) {
        out.extend(stub::lexer(raw, resolve_runtime().ok()));
    }
    out
}

/// The lexer! lowering (the `expand_grammar` shape — the proc-macro
/// entry is bridge-locked outside an invocation, so the emission is
/// unit-testable through this fn).
fn expand_lexer(parsed: LexerInput) -> TokenStream2 {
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
    let runtime = match resolve_runtime() {
        Ok(r) => r,
        Err(e) => return e.to_compile_error(),
    };
    // The kind ABI's cap, a kind being a byte and 255 the none sentinel
    // (FIRST_KIND/TK_END): an emitted lexer's own, a runtime one has none.
    if let Err(e) = parsed.lowered.fits_a_byte() {
        return parsed.spans.error(&e).to_compile_error();
    }
    // The checked lexer, built once: the construction checks run here,
    // and its IR is of the same instance.
    let parso_dsl::lexer::Plain { ws_chars, checked } = match parsed.lowered.build() {
        Ok(parso_dsl::lexer::Built::Plain(plain)) => plain,
        Ok(parso_dsl::lexer::Built::Moded(moded)) => return expand_moded_lexer(parsed, moded, &runtime),
        Err(e) => return parsed.spans.error(&e).to_compile_error(),
    };
    let ws_out = *ws_chars.iter().min().expect("ws_chars is nonempty");
    let ir = parso_core::ir::LexIr::of_text(&checked).ok();

    // -----------------------------------------------------------------
    // Emission.
    let vis = &parsed.vis;
    let name = &parsed.name;
    // The module carries the name's span, so an editor goes from `module::…` to the DSL.
    let module = Ident::new(&name.to_string().to_lowercase(), name.span());
    let variants: Vec<&Ident> = parsed.tokens.iter().map(|(n, _)| n).collect();
    let runtime_regexes: Vec<TokenStream2> =
        parsed.tokens.iter().map(|(_, e)| to_tokens(e, &runtime)).collect();
    let runtime_ws = to_tokens(&parsed.ws, &runtime);
    let kind_arms: Vec<TokenStream2> = variants
        .iter()
        .enumerate()
        .map(|(i, v)| quote! { #i => #name::#v, })
        .collect();
    // The named kind ABI: the enum's own discriminants, spelled —
    // `K_X` IS `X as u8`, sourced from the enum (declaration order),
    // never an agreeing literal. Patterns cannot contain casts, so
    // const paths are how raw kinds match names; every other use
    // takes the enum directly.
    let k_consts: Vec<TokenStream2> = variants
        .iter()
        .map(|v| {
            let k = format_ident!("K_{}", v);
            quote! {
                #[doc(hidden)]
                #[allow(dead_code, non_upper_case_globals)]
                pub const #k: u8 = #name::#v as u8;
            }
        })
        .collect();
    let kind_index_arms: Vec<TokenStream2> = variants
        .iter()
        .map(|v| {
            let k = format_ident!("K_{}", v);
            quote! { #name::#v => #k, }
        })
        .collect();
    let kind_count = variants.len();
    let s_consts = spelling_consts(parsed.tokens.iter().map(|(n, e)| (n, e)));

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
        (ws_skip_code(quote! { *pos }), quote! {})
    } else {
        (
            quote! { *pos = IR.mode(0).skip(bytes, *pos); },
            quote! {
                #[inline]
                fn skip_ws(b: &[u8], p: usize) -> usize {
                    IR.mode(0).skip(b, p)
                }
            },
        )
    };
    let structural_ws_skip =
        ws_skip_code(quote! { i });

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
        let site = |tail| PlainSite { runtime: &runtime, tail };
        Some((ir_arms::token(a, &site(Tail::Batch), budget)?, ir_arms::token(a, &site(Tail::Pull), budget)?))
    });
    if parsed.overrides.is_some() && printed.is_none() {
        return syn::Error::new(parsed.name.span(), "`#[plan]` has nothing to force: this lexer's scanner is not printed, it is lexed by its `IR`")
            .to_compile_error();
    }
    let (structural_token, pull_token) = match printed {
        Some((batch, pull)) => (
            quote! {
                'outer: while i < bytes.len() {
                    #structural_ws_skip
                    if i >= bytes.len() {
                        break;
                    }
                    let start = i;
                    #batch
                }
            },
            quote! {
                let mut i = start;
                #pull
            },
        ),
        None => (
            quote! {
                while let ::core::option::Option::Some(s) = IR.next_span(input, &mut i)? {
                    out.push((s.start as u32, (s.start + s.len) as u32));
                    kinds.push(s.kind as u8);
                }
            },
            quote! {
                IR.next_span_at(bytes, start).map(|token| token.map(|(kind, len)| (kind as u8, len)))
            },
        ),
    };

    // The bytes a delimited token's body stops at, the escape tier's
    // STRUCTURAL half: writers join their policy bytes around these
    // (parso_core::escape). Read off the IR: a token whose first byte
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
    let ir = ir_static(ir.as_ref(), &runtime);
    let literals = literals_static(&parsed.lowered);
    let expanded = quote! {
        #vis mod #module {
            #dsl
            #ir

            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
            #[derive(Clone, Debug)]
            pub struct Structural {
                /// `(start, end)` byte pairs, eight bytes each.
                pub spans: ::std::vec::Vec<(u32, u32)>,
                /// The kind of every span, index form.
                pub kinds: ::std::vec::Vec<u8>,
            }

            #(#k_consts)*
            #s_consts

            /// The kind count (declaration order — `K_*` spans
            /// `0 .. KIND_COUNT`).
            #[doc(hidden)]
            #[allow(dead_code)]
            pub const KIND_COUNT: usize = #kind_count;

            /// What this lexer reads.
            #[allow(dead_code)]
            pub type Text = str;

            impl #name {
                /// The variant's kind index (declaration order — the
                /// ABI the `K_*` constants spell).
                #[allow(dead_code)]
                pub const fn kind_index(self) -> u8 {
                    match self {
                        #(#kind_index_arms)*
                    }
                }
            }

            #literals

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

            /// The pull form for direct cursors: inline ws skip
            /// (duplicated per site — extraction cost +23.4% on xml
            /// lex, the standing anti-result), then one token via
            /// [`__parso_scan_at`]. Advances `*pos` past the token;
            /// `Ok(None)` at end of input; the tuple is
            /// `(kind index, start, len)`.
            #[doc(hidden)]
            pub fn next_token(
                bytes: &[u8],
                pos: &mut usize,
            ) -> ::core::result::Result<
                ::core::option::Option<(u8, usize, usize)>,
                #runtime::lex::LexError,
            > {
                #pull_ws_skip
                let start = *pos;
                match __parso_scan_at(bytes, start)? {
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
                ) -> ::core::result::Result<
                    (u8, usize),
                    #runtime::lex::LexError,
                > {
                    match __parso_scan_at(b, from) {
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
                #structural_token
                ::core::result::Result::Ok(())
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
    expanded
}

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
        quote! { IR.resume(#mode, __from, bytes, i) }
    }

    fn runtime(&self) -> &TokenStream2 {
        self.runtime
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
                out: &mut ::std::vec::Vec<(u32, u32)>,
                kinds: &mut ::std::vec::Vec<u8>,
            ) -> ::core::result::Result<usize, #runtime::lex::LexError> {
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
        calls.push(quote! { #m => #f(bytes, i, &mut out, &mut kinds), });
    }
    Some(quote! {
        /// One scan's tokens: spans and flat kinds, side by side.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Structural {
            pub spans: ::std::vec::Vec<(u32, u32)>,
            pub kinds: ::std::vec::Vec<u8>,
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
            const THEN: [#runtime::modes::Transition; #transition_count] = [#(#transitions),*];
            let bytes = input.as_bytes();
            let mut out = ::std::vec::Vec::with_capacity(bytes.len() / 3 + 1);
            let mut kinds = ::std::vec::Vec::with_capacity(bytes.len());
            let mut stack = #runtime::modes::ModeStack::new();
            let mut i = 0usize;
            while i < bytes.len() {
                let mark = kinds.len();
                i = match stack.current() {
                    #(#calls)*
                    _ => ::core::unreachable!("the stack holds modes the macro numbered"),
                }
                .map_err(#runtime::modes::ModedLexError::Stuck)?;
                if kinds.len() > mark {
                    let start = out[out.len() - 1].0 as usize;
                    stack
                        .apply(THEN[kinds[kinds.len() - 1] as usize])
                        .map_err(|_| #runtime::modes::ModedLexError::PopAtBase { offset: start })?;
                }
            }
            ::core::result::Result::Ok((Structural { spans: out, kinds }, stack.depth()))
        }
    })
}

fn expand_moded_lexer(parsed: LexerInput, moded: parso_dsl::lexer::Moded, runtime: &TokenStream2) -> TokenStream2 {
    struct Lowered<'a> {
        ws: Option<&'a Expr>,
        tokens: Vec<(&'a Ident, &'a Expr, &'a Then)>,
    }
    let mut modes = vec![Lowered {
        ws: Some(&parsed.ws),
        tokens: parsed
            .tokens
            .iter()
            .zip(&parsed.thens)
            .map(|((n, e), t)| (n, e, t))
            .collect(),
    }];
    for mode in &parsed.modes {
        modes.push(Lowered {
            ws: mode.ws.as_ref(),
            tokens: mode.tokens.iter().map(|(n, e, t)| (n, e, t)).collect(),
        });
    }
    let ir = parso_core::ir::LexIr::of_modes(&moded.checked).ok();
    let variants: Vec<&Ident> =
        modes.iter().flat_map(|m| m.tokens.iter().map(|t| t.0)).collect();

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
    let mut mode_code = Vec::with_capacity(modes.len());
    let mut thens = transition_codes.iter();
    for (mode, sep) in modes.iter().zip(&moded.seps) {
        let token_code = mode.tokens.iter().zip(thens.by_ref()).map(|((_, expr, _), transition_code)| {
            let re = to_tokens(expr, runtime);
            quote! {
                #runtime::modes::ModeToken { re: #re, then: #transition_code }
            }
        });
        let token_code: Vec<TokenStream2> = token_code.collect();
        let ws_code = match (sep, mode.ws) {
            (Some(sep), Some(expr)) => {
                let re = to_tokens(expr, runtime);
                quote! { ::core::option::Option::Some((#sep, #re)) }
            }
            _ => quote! { ::core::option::Option::None },
        };
        mode_code.push(quote! {
            #runtime::modes::Mode {
                ws: #ws_code,
                tokens: ::std::vec![#(#token_code),*],
            }
        });
    }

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
            return syn::Error::new(parsed.name.span(), "`#[plan]` has nothing to force: this lexer's scanner is not printed, it is lexed by its `IR`")
                .to_compile_error();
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
    let k_consts = variants.iter().map(|v| {
        let k = format_ident!("K_{}", v);
        quote! {
            #[doc(hidden)]
            #[allow(dead_code, non_upper_case_globals)]
            pub const #k: u8 = #name::#v as u8;
        }
    });
    let kind_index_arms = variants.iter().map(|v| {
        let k = format_ident!("K_{}", v);
        quote! { #name::#v => #k, }
    });
    let s_consts = spelling_consts(modes.iter().flat_map(|m| m.tokens.iter().map(|t| (t.0, t.1))));
    let token_trait = token_trait(name, &variants);
    let markers = variants.iter().map(|v| {
        let marker = format_ident!("__token_{}", v);
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub struct #marker;
        }
    });
    let kind_count = variants.len();
    let dsl = dsl_const("lexer", &parso_dsl::print::lexer(&parsed.model));
    let ir = ir_static(ir.as_ref(), runtime);
    let literals = literals_static(&parsed.lowered);
    let expanded = quote! {
        #vis mod #module {
            #dsl
            #ir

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

            #(#k_consts)*
            #s_consts

            /// The kind count, across all modes (declaration order).
            #[doc(hidden)]
            #[allow(dead_code)]
            pub const KIND_COUNT: usize = #kind_count;

            /// What this lexer reads.
            #[allow(dead_code)]
            pub type Text = str;

            impl #name {
                /// The variant's flat kind (declaration order).
                #[allow(dead_code)]
                pub const fn kind_index(self) -> u8 {
                    match self {
                        #(#kind_index_arms)*
                    }
                }
            }

            #literals

            /// The moded lexer over characters, the reference: built
            /// on the call and held to the construction checks again,
            /// which passed as the macro expanded. A caller that asks
            /// often keeps it.
            #[allow(dead_code)]
            pub fn lexer() -> #runtime::modes::ModedLexer<char> {
                #runtime::modes::ModedLexer::new(::std::vec![#(#mode_code),*])
                    .expect("the checks validated this at expansion")
            }

            #structural_code
        }
    };
    if dumping() {
        eprintln!("{expanded}");
    }
    expanded
}

// ---------------------------------------------------------------------
// The `grammar!` DSL: cfg rules over `lexer!` token names, checked at
// compile time.
//
// ```ignore
// parso::grammar! {
//     calc {
//         tokens kind;            // the module a `lexer!` emitted
//         start expr;
//         label Int = "a number";
//         rule expr { term '+' expr = "add",  term = "one" }
//     }
// }
// ```
//
// Terminals are char literals (`'+'` → `Sym::Exact`) or identifiers:
// rule names resolve to `Sym::NonTerm`, anything else to
// `Sym::Payload(name)` — the token is proven to exist by the marker
// type `lexer!` emits. Sugar: `[ x ]` optional, `( … )*` / `( … )+`
// repetition and `( a | b )` groups — each wraps in a fresh
// nonterminal (`empty`/`some`, `one`/`more`, `alt0`/`alt1`…). A bare
// symbol takes the postfix directly (`x*`, `x+`, `x?`) and a group
// takes `?` too. `sep(x, ',')` is items with a separator between them
// and none after the last, `sep1` the same with at least one item:
// the list is one fresh nonterminal (`empty`/`some`) and what follows
// its first item another (`empty`/`more`). Every
// alternative names its production; the node is the rule. `Grammar`
// construction, validation and LR promotion all run here in the macro:
// failures become compile errors at the offending rule.
//
// **The ambiguity stance** (the original's `contextFree`, and the
// stance the design note demands: reject, never silently resolve):
// the DSL is the strict tier. An LR(1)-conflict-free promotion is
// itself an unambiguity proof — those grammars pay nothing more.
// A grammar that derives no terminal string is a compile error (the
// exact productivity fixed point — an LR-promotable grammar can
// still be useless). Anything the promotion declines must pass the
// noncanonical test (`parso_core::nu`), a proof reaching past LR(1).
// Whatever no proof clears is a compile error, naming a witness string
// when the search finds one and the unresolved conflict when it does
// not; a clean bounded search is not acceptance. The core `Grammar` with its forest
// engine remains the permissive tier — ambiguity surfaced as a
// multi-parse, never ordered away — for callers that want it.

struct GrammarInput {
    name: Ident,
    tokens_path: Option<syn::Path>,
    start: Option<Ident>,
    labels: Vec<(char, String)>,
    token_labels: Vec<(String, String)>,
    /// `terminal '<char>' = <Variant>;` — the exact-terminal side of
    /// the scanner↔parser bridge. PRESENCE-GATED discipline: zero
    /// declarations keep today's linkage (payload markers only);
    /// any declaration opts the whole grammar into closure checks.
    terminals: Vec<(char, Ident)>,
    /// `skip rule;` — rules that get a recognizer of their own.
    skips: Vec<Ident>,
    /// `choose rule, rule;` — rules whose choice of production readers ask for.
    chooses: Vec<Ident>,
    /// `nesting N;`: how deep the tree may be, past which a parse is
    /// refused where it would be dropped that deep.
    nesting: Option<u32>,
    /// `tables;`: the LR tables walked as data whatever their size,
    /// where a grammar of few states is otherwise a `match` a state.
    tables: bool,
    /// `ignore Token, Token;`: tokens the lexer makes and no rule sees,
    /// comments, taken out before the tree's parse.
    ignores: Vec<Ident>,
    /// Where each production's label was first written, for the span of
    /// its `Prod` variant.
    label_spans: Vec<(String, proc_macro2::Span)>,
    /// `ast;` — the grammar gets a tree in types of its own.
    ast: Option<proc_macro2::Span>,
    /// `ast spans;`, and always in `parser!`: each node of the tree
    /// carries where it stood.
    ast_spans: bool,
    /// `steps;`: the productions as positions a reader moves through.
    steps: Option<proc_macro2::Span>,
    /// `reader;`: a cursor of the grammar's own for a reader by hand.
    reader: Option<proc_macro2::Span>,
    /// The grammar as it is written, which `parso-dsl` lowers and
    /// checks: every field above is for what is emitted, and says
    /// again something of this.
    model: parso_dsl::grammar::Grammar,
    spans: Spans,
    /// For a parser's grammar, what each exact terminal stands for, as
    /// an error shows it.
    spelling: Vec<(char, String)>,
    /// For a parser's grammar, the tokens of its lexer, which the macro
    /// knows: a name of none is refused here, in words, and not by what
    /// the emission asks of the lexer's module.
    known: Option<Vec<String>>,
}

impl Parse for GrammarInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut spans = Spans::default();
        let model = spans.read(input.parse()?, parso_dsl::text::grammar_in)?;
        Ok(GrammarInput::of(model, spans))
    }
}

impl GrammarInput {
    /// What the emission reads of a grammar as `parso-dsl` read it.
    fn of(model: parso_dsl::grammar::Grammar, spans: Spans) -> GrammarInput {
        let ident = |named: &Named| spans.ident(&named.name, named.pos);
        let tokens_path = model.tokens.as_ref().map(|path| {
            let span = spans.span(path.pos);
            let tokens: TokenStream2 = path.name.parse().expect("a path read is tokens");
            let tokens = tokens.into_iter().map(|mut token| {
                token.set_span(span);
                token
            });
            syn::parse2(tokens.collect()).expect("a path read is a path")
        });
        // Where each production's label is first said, tiers before the rest of a rule.
        let mut label_spans: Vec<(String, Span)> = Vec::new();
        for rule in &model.rules {
            for alt in rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts) {
                if !alt.label.is_empty() && !label_spans.iter().any(|(label, _)| *label == alt.label) {
                    label_spans.push((alt.label.clone(), spans.span(alt.pos)));
                }
            }
        }
        GrammarInput {
            name: spans.ident(&model.name, model.pos),
            tokens_path,
            start: model.start.as_ref().map(ident),
            labels: model.labels.clone(),
            token_labels: model.token_labels.clone(),
            terminals: model.terminals.iter().map(|t| (t.exact, ident(&t.token))).collect(),
            skips: model.skips.iter().map(ident).collect(),
            chooses: model.chooses.iter().map(ident).collect(),
            nesting: model.nesting,
            tables: model.tables,
            ignores: model.ignores.iter().map(ident).collect(),
            label_spans,
            ast: model.ast.map(|at| spans.span(at)),
            ast_spans: model.ast_spans,
            steps: model.steps.map(|at| spans.span(at)),
            reader: model.reader.map(|at| spans.span(at)),
            model,
            spans,
            spelling: Vec::new(),
            known: None,
        }
    }
}

/// The first place each name in `items` is written, sugar looked into.
fn collect_ref_spans(items: &[SeqItem], spans: &Spans, out: &mut Vec<(String, proc_macro2::Span)>) {
    for item in items {
        match item {
            SeqItem::Char(_) | SeqItem::Tier(_) | SeqItem::Text(..) => {}
            SeqItem::Ref(id, pos) => {
                if !out.iter().any(|(n, _)| id == n) {
                    out.push((id.clone(), spans.span(*pos)));
                }
            }
            SeqItem::Opt(inner) | SeqItem::Rep { items: inner, .. } => collect_ref_spans(inner, spans, out),
            SeqItem::Group(alts) => alts.iter().for_each(|alt| collect_ref_spans(&alt.items, spans, out)),
            SeqItem::Named(_, inner) => collect_ref_spans(std::slice::from_ref(&**inner), spans, out),
            SeqItem::Sep { item, sep, .. } => {
                collect_ref_spans(item, spans, out);
                collect_ref_spans(sep, spans, out);
            }
        }
    }
}

/// The key a lexer's `IsToken` knows a token's name by: FNV-1a over
/// the name, 128 bits wide.
fn token_key(name: &str) -> u128 {
    let name = name.strip_prefix("r#").unwrap_or(name);
    name.bytes().fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
    })
}

/// What a lexer answers a grammar with of its tokens: `IsToken<key>`,
/// a token's kind by a key of its name, for anything. A proc macro sees
/// nothing of another's output, so a grammar asks for each token it
/// names, and a name the lexer has none of is an error, in words:
/// "`Number` is no token of the lexer `Vocab`", under the name.
pub(crate) fn token_trait(lexer: &Ident, variants: &[&Ident]) -> TokenStream2 {
    let message = format!("`{{Self}}` is no token of the lexer `{lexer}`");
    let label = format!("no token of `{lexer}`");
    let names: Vec<String> = variants.iter().map(|v| format!("`{}`", v.to_string().trim_start_matches("r#"))).collect();
    let note = match names.as_slice() {
        [] => format!("the lexer `{lexer}` makes no token"),
        [one] => format!("the lexer `{lexer}` makes {one}"),
        [init @ .., last] => format!("the lexer `{lexer}` makes {} and {last}", init.join(", ")),
    };
    let keys = variants.iter().map(|v| proc_macro2::Literal::u128_unsuffixed(token_key(&v.to_string())));
    let kinds = variants.iter().map(|v| format_ident!("K_{}", v));
    quote! {
        /// A token's kind by a key of its name, which a grammar asks for
        /// each token it names.
        #[doc(hidden)]
        #[diagnostic::on_unimplemented(message = #message, label = #label, note = #note)]
        pub trait IsToken<const KEY: u128> {
            const KIND: u8;
        }
        #(impl<T: ?::core::marker::Sized> IsToken<#keys> for T {
            const KIND: u8 = #kinds;
        })*
    }
}

/// The kind of the token `name` the grammar asks its lexer for, by
/// the constant [`token_queries`] makes of it.
fn token_kind(name: &str, span: Span) -> TokenStream2 {
    let name = format_ident!("__TOKEN_{}", name.trim_start_matches("r#"), span = span);
    quote! { #name }
}

/// What a grammar asks the lexer at `path` of each token it names: a
/// constant of its kind, by the lexer's `IsToken`, and so an error under
/// the name where the lexer has no token of it, once a token. The type
/// asked about is a unit struct of the token's name, in a module of the
/// grammar's.
fn token_queries(path: &syn::Path, names: &[(String, Span)]) -> TokenStream2 {
    // Not the first name of the path, which it would hide.
    let first = path.segments.first().map(|segment| segment.ident.to_string());
    let holder = format_ident!("{}", if first.as_deref() == Some("tokens") { "tokens_named" } else { "tokens" });
    let structs = names.iter().map(|(name, span)| {
        let named = match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, *span),
            None => Ident::new(name, *span),
        };
        quote::quote_spanned! {*span=> pub struct #named; }
    });
    let consts = names.iter().map(|(name, span)| {
        let key = proc_macro2::Literal::u128_unsuffixed(token_key(name));
        let constant = token_kind(name, *span);
        let named = match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, *span),
            None => Ident::new(name, *span),
        };
        // Every token of what is asked under the name, so that the error
        // is there and not at the whole macro.
        let (holder, trait_) = (Ident::new(&holder.to_string(), *span), Ident::new("__IsToken", *span));
        let asked = quote::quote_spanned! {*span=> <#holder::#named as #trait_<#key>>::KIND };
        quote! {
            #[doc(hidden)]
            #[allow(non_upper_case_globals, dead_code)]
            const #constant: u8 = {
                #[allow(unused_imports)]
                use super::*;
                use #path::IsToken as #trait_;
                #asked
            };
        }
    });
    quote! {
        #[doc(hidden)]
        #[allow(non_camel_case_types, dead_code)]
        mod #holder {
            #(#structs)*
        }
        #(#consts)*
    }
}

#[proc_macro]
pub fn grammar(input: TokenStream) -> TokenStream {
    grammar_tokens(input.into()).into()
}

/// `grammar!` on tokens, which a test can make.
fn grammar_tokens(raw: TokenStream2) -> TokenStream2 {
    if let Some(out) = file::expand(&raw, file::Kind::Grammar, grammar_tokens) {
        return out;
    }
    let mut out = match syn::parse2::<GrammarInput>(raw.clone()) {
        Ok(parsed) => expand_grammar(parsed),
        Err(e) => e.to_compile_error(),
    };
    // A refusal keeps the names: see `stub`.
    if stub::is_only_error(&out) {
        out.extend(stub::grammar(raw));
    }
    out
}

/// A lexer and a grammar written as one: tokens as in [`lexer!`], rules
/// as in [`grammar!`] with punctuation and keywords written as the text
/// they are, and a module out with the tree's types and
/// `parse(&str) -> Result<Root, Error>`.
///
/// ```text
/// parso::parser! {
///     pub calc {
///         ws  = [' ' '\n'];
///         Num = ['0'..='9']+;
///         start expr;
///         rule expr {
///             expr "+" term = "add",
///             term          = "term",
///         }
///         rule term {
///             Num          = "num",
///             "(" expr ")" = "paren",
///         }
///     }
/// }
/// let tree = calc::parse("1 + (2 + 3)")?;
/// ```
///
/// The tokens are in `calc::token` and the grammar in `calc::grammar`,
/// each what its own macro emits.
///
/// `calc::Reader` is a cursor for a reader written by hand, where a
/// tree is not what is wanted: the tokens one at a time, and for each
/// rule named in `choose rule;` a `next_<rule>` and a `peek_<rule>`
/// that say which production the next token begins, and for each in
/// `skip rule;` a `skip_<rule>` that passes over one by the grammar's
/// recognizer. An error it makes is `expected <what>, found <the
/// token>` at the token's byte, the token called by its `label`.
///
/// `parser!(pub file = "src/calc.parso")` reads the description from a
/// file, from the crate's `CARGO_MANIFEST_DIR`; `lexer!` and `grammar!`
/// take `file = …` alike. Where the crate sees `parso::dsl`, `calc::handle()`
/// is the parser as a run-time `Handle`, made of the tables baked here
/// (docs/runtime.md).
#[proc_macro]
pub fn parser(input: TokenStream) -> TokenStream {
    parser_tokens(input.into()).into()
}

/// `parser!` on tokens, which a test can make: the description read
/// and split by `parso-dsl`, and each half expanded as its own macro
/// expands it. Where anything is refused, the refusal, and beside it the
/// names a refused half has (see `stub`).
fn parser_tokens(input: TokenStream2) -> TokenStream2 {
    use parso_dsl::parser::{Split, Tokens};
    if let Some(out) = file::expand(&input, file::Kind::Parser, parser_tokens) {
        return out;
    }
    let head = stub::head(input.clone());
    let bytes = bytes::is_byte_lexer(&input);
    let mut spans = Spans::default();
    let read = spans.read(input, parso_dsl::text::parser_in).and_then(|written| {
        let split = parso_dsl::parser::split(&written).map_err(|e| spans.error(&e))?;
        Ok((written, split))
    });
    let (written, Split { tokens, grammar: split, spelling }) = match read {
        Ok(read) => read,
        Err(e) => {
            // Nothing read: the names are what the tokens say.
            let mut out = e.to_compile_error();
            if let Some((vis, name, body)) = head {
                let lexer = stub::lexer(quote! { pub Token { #body } }, resolve_runtime().ok());
                let grammar = stub::grammar(quote! { grammar { #body } });
                out.extend(parser::wrap(&vis, &name, lexer, grammar, false, false, None));
            }
            return out;
        }
    };
    let (vis, name, _) = head.expect("a parser read has a name and a body");
    let dsl = parso_dsl::print::parser(&written);

    // The grammar: what `split` made of it, said again for the emission.
    let here = Span::call_site();
    let mut grammar = GrammarInput::of(split, spans.clone());
    grammar.ast = Some(here);
    grammar.reader = grammar.reader.map(|_| here);
    grammar.spelling = spelling;
    let known: Vec<String> = match &tokens {
        Tokens::Text(lexer) => {
            let made = parso_dsl::lexer::Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            lexer.tokens.iter().chain(lexer.modes.iter().flat_map(|mode| &mode.tokens)).map(|token| token.name.clone()).chain(made).collect()
        }
        Tokens::Bytes(lexer) => lexer.tokens.iter().map(|token| token.name.clone()).chain(lexer.end.iter().map(|end| end.name.clone())).collect(),
    };
    grammar.known = Some(known.clone());
    let reader = grammar.reader.is_some();
    let (nodes, prods) = stub::grammar_names(&grammar.model);

    let token_enum = Ident::new("Token", name.span());
    let mut lexer = match tokens {
        Tokens::Text(model) => {
            let source = LexerSource { overrides: None, vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            source.input().map_or_else(|e| e.to_compile_error(), expand_lexer)
        }
        Tokens::Bytes(model) => {
            let source = bytes::ByteSource { vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            match (source.input(), resolve_runtime()) {
                (Ok(parsed), Ok(runtime)) => bytes::expand(parsed, &runtime),
                (Err(e), _) | (_, Err(e)) => e.to_compile_error(),
            }
        }
    };
    let dsl_path = handle::resolve_dsl();
    let (mut grammar, tables) = handle::keeping(dsl_path.is_some(), || expand_grammar(grammar));
    let (lexer_refused, grammar_refused) = (stub::is_only_error(&lexer), stub::is_only_error(&grammar));
    if lexer_refused || grammar_refused {
        // A half refused keeps its names, and the other, whole, would
        // stand on what is refused: it is its names too.
        let names: Vec<Ident> = known.iter().map(|name| Ident::new(name, here)).collect();
        let token_names = || stub::lexer_module(&quote! { pub }, &token_enum, &names, resolve_runtime().ok());
        let grammar_names = || stub::grammar_module(&Ident::new("grammar", here), &nodes, &prods);
        match lexer_refused {
            true => lexer.extend(token_names()),
            false if grammar_refused => {}
            false => lexer = token_names(),
        }
        match grammar_refused {
            true => grammar.extend(grammar_names()),
            false => grammar = grammar_names(),
        }
        return parser::wrap(&vis, &name, lexer, grammar, false, false, None);
    }
    // `handle()`, where the crate sees `parso::dsl` and the grammar has
    // its tables: a lexer of text by its `IR`, which one has where a
    // handle can be had of it at all.
    let ir = !bytes && handle::has_ir(&lexer);
    let handle = match (dsl_path, tables) {
        (Some(path), Some(tables)) if bytes || ir => handle::emit(&path, &tables, ir),
        _ => TokenStream2::new(),
    };
    parser::wrap(&vis, &name, lexer, quote! { #grammar #handle }, true, reader, Some(&dsl))
}

fn expand_grammar(parsed: GrammarInput) -> TokenStream2 {
    let runtime = match resolve_runtime() {
        Ok(r) => r,
        Err(e) => return e.to_compile_error(),
    };
    // What the grammar lowers to, and what is refused of it before the
    // engine sees it: its tiers, its start, a rule twice or out of
    // reach, the scanner↔parser bridge's vocabulary.
    let lowered = match parsed.model.lower() {
        Ok(lowered) => lowered,
        Err(e) => return parsed.spans.error(&e).to_compile_error(),
    };
    let start = parsed.start.as_ref().expect("a lowered grammar has its start");
    let (rows, token_refs, strict_bridge) = (&lowered.rows, &lowered.token_refs, lowered.strict_bridge);
    if let Some(known) = &parsed.known
        && let Some(e) = parsed.model.unknown(known)
    {
        return parsed.spans.error(&e).to_compile_error();
    }

    // Compile-time construction: the same engine the runtime uses.
    use parso_core::cfg::Sym;
    let grammar = match lowered.built() {
        Ok(grammar) => grammar,
        Err(e) => return parsed.spans.error(&e).to_compile_error(),
    };
    let start_str = start.to_string();
    // The ambiguity stance: what no proof clears is a COMPILE ERROR,
    // in `parso-dsl`'s words (`Lowered::refusal`).
    let dump = dumping();
    if explaining()
        && let Ok(report) = parso_dsl::report::grammar(&parsed.model, &parsed.spelling)
    {
        eprint!("{report}");
    }
    let start_nt = start_str.as_str();
    // The parse plan, made once where a tier asks for it.
    let plan_once = std::cell::OnceCell::new();
    let plan = || plan_once.get_or_init(|| grammar.parse_plan(&start_nt));
    if dump {
        // What one token decides top-down, beside the verdict below.
        // Nonterminals print in name order here: this grammar is the
        // macro's own, over strings.
        eprint!("grammar {}: {}", parsed.name, plan().dump());
    }
    // The LR(1) tables built once: the proof first, the direct tier's after.
    let lr = parso_core::lr::Lr::try_compile(&grammar, &start_nt);
    let certificate = grammar.certify_given(&start_nt, lr.is_some());
    if let Some(e) = lowered.refusal(&grammar, &certificate, &parsed.spelling) {
        return parsed.spans.error(&e).to_compile_error();
    }
    match certificate {
        parso_core::nu::Certificate::Lr1 if dump => {
            eprintln!(
                "grammar {}: LR(1)-clean — unambiguous by construction",
                parsed.name
            );
        }
        parso_core::nu::Certificate::Noncanonical { lookahead } if dump => {
            eprintln!(
                "grammar {}: not LR(1); proven unambiguous by the \
                 noncanonical test with {lookahead} lookahead — the \
                 forest engine serves this grammar",
                parsed.name
            );
        }
        _ => {}
    }

    // ---- the typed vocabulary --------------------------------------
    // One enum for the node AND nonterminal namespaces (they coincide:
    // every row's node IS its nt — plain rules and sugar both lower
    // to `(nt, nt, …)`), one for the productions. The matched
    // vocabulary stops being strings: consumers match variants, a
    // renamed rule or prod is a compile error, and no fall-through
    // can quietly swallow a check. `Pn` (payload names) STAYS
    // `&'static str` — its seam to the lexer is already proved (the
    // marker types + the runtime bridge). Variants keep the DSL's
    // spelling (`$` sanitized); `Display` renders the original, so no
    // error message moves. The runtime is already generic over these
    // params (`Grammar<Ex, Pn, Nt, Pr, Nd>`) — the macro now
    // instantiates with types instead of strings; core's string
    // instantiation stays the floor for hand-built grammars.
    // A variant carries the span of what named it in the DSL, a rule's
    // name or a production's label, so an editor goes from `Node::value`
    // or `Prod::array` to where the grammar says it. Names the sugar
    // makes up have none and stay at the call.
    let vocab = |names: &mut Vec<(proc_macro2::Ident, String)>,
                     orig: &str,
                     span: Option<proc_macro2::Span>|
     -> syn::Result<()> {
        if names.iter().any(|(_, o)| o == orig) {
            return Ok(());
        }
        let mut v = variant_of(orig);
        if let Some(span) = span {
            v.set_span(span);
        }
        if let Some((_, other)) = names
            .iter()
            .find(|(id, _)| *id == v)
        {
            return Err(syn::Error::new(
                parsed.name.span(),
                format!(
                    "`{orig}` and `{other}` share the variant `{v}` — \
                     the typed vocabulary is the proof surface, rename \
                     one"
                ),
            ));
        }
        names.push((v, orig.to_string()));
        Ok(())
    };
    let mut node_vocab: Vec<(proc_macro2::Ident, String)> = Vec::new();
    let mut prod_vocab: Vec<(proc_macro2::Ident, String)> = Vec::new();
    for (_, nt, _, _) in rows {
        let span = lowered.rules.iter().find(|(r, _, _)| r == nt).map(|(_, pos, _)| parsed.spans.span(*pos));
        if let Err(e) = vocab(&mut node_vocab, nt, span) {
            return e.to_compile_error();
        }
    }
    for (_, _, prod, _) in rows {
        if let Some(p) = prod
            && let Err(e) = vocab(&mut prod_vocab, p, parsed.label_spans.iter().find(|(l, _)| l == p).map(|(_, s)| *s))
        {
            return e.to_compile_error();
        }
    }
    let node_of = |name: &str| -> &proc_macro2::Ident {
        &node_vocab
            .iter()
            .find(|(_, o)| o == name)
            .expect("every row's nt entered the vocabulary")
            .0
    };

    // Emission.
    let module = Ident::new(&parsed.name.to_string().to_lowercase(), parsed.name.span());
    // A row's node is its nonterminal, by construction (see the vocabulary note).
    let row_code = rows.iter().map(|(_, nt, prod, syms)| {
        let nv = node_of(nt);
        let sym_code = syms.iter().map(|s| match s {
            Sym::Exact(c) => quote! { #runtime::cfg::Sym::Exact(#c) },
            Sym::Payload(p) => quote! { #runtime::cfg::Sym::Payload(#p) },
            Sym::NonTerm(n) => {
                let v = node_of(n);
                quote! { #runtime::cfg::Sym::NonTerm(Node::#v) }
            }
        });
        match prod {
            Some(p) => {
                let pv = &prod_vocab
                    .iter()
                    .find(|(_, o)| o == p)
                    .expect("every prod entered the vocabulary")
                    .0;
                quote! {
                    (Node::#nv, Node::#nv, ::core::option::Option::Some(Prod::#pv), ::std::vec![#(#sym_code),*]),
                }
            }
            None => quote! {
                (Node::#nv, Node::#nv, ::core::option::Option::None, ::std::vec![#(#sym_code),*]),
            },
        }
    });
    let node_variants = node_vocab.iter().map(|(v, _)| quote! { #v });
    let prod_variants = prod_vocab.iter().map(|(v, _)| quote! { #v });
    let node_display = node_vocab.iter().map(|(v, o)| {
        quote! { Self::#v => f.write_str(#o), }
    });
    let prod_display = prod_vocab.iter().map(|(v, o)| {
        quote! { Self::#v => f.write_str(#o), }
    });
    let start_variant = node_of(&start.to_string());
    let label_arms = parsed.labels.iter().map(|(c, text)| {
        quote! { #runtime::lr::ExpectedTerm::Exact(#c) => ::std::format!("{}", #text), }
    });
    // Where each token a rule names is first written. What is emitted
    // to ask the lexer's module for it carries that span, so a name the
    // lexer doesn't have is an error under the name and not under the
    // whole `grammar!`, and an editor goes from it to the token.
    let mut ref_spans: Vec<(String, proc_macro2::Span)> = Vec::new();
    for alts in lowered.rules.iter().map(|(_, _, alts)| alts).chain(lowered.tiers.iter().map(|(_, _, alts)| alts)) {
        for (items, _) in alts {
            collect_ref_spans(items, &parsed.spans, &mut ref_spans);
        }
    }
    let token_span = |name: &str| match parsed.terminals.iter().find(|(_, id)| *id == name) {
        Some((_, id)) => id.span(),
        None => ref_spans.iter().find(|(n, _)| n == name).map_or_else(Span::call_site, |(_, s)| *s),
    };
    let token_label_arms = parsed.token_labels.iter().map(|(name, text)| {
        quote! { #runtime::lr::ExpectedTerm::Payload(#name) => ::std::format!("{}", #text), }
    });
    // A label of a rule's name is the words an error says it in.
    let rule_label_arms = parsed.token_labels.iter().map(|(name, text)| quote! { #name => ::core::option::Option::Some(#text), });
    let ref_span = |name: &str| ref_spans.iter().find(|(n, _)| n == name).map_or_else(Span::call_site, |(_, s)| *s);
    // Each token the grammar names, asked of the lexer once.
    let token_markers: Vec<_> = match parsed.tokens_path.as_ref() {
        Some(path) => {
            let mut names: Vec<(String, Span)> = Vec::new();
            let named = token_refs.iter().map(|t| (t.clone(), ref_span(t)));
            for (name, span) in named.chain(parsed.terminals.iter().map(|(_, id)| (id.to_string(), id.span()))) {
                if !names.iter().any(|(n, _)| *n == name) {
                    names.push((name, span));
                }
            }
            vec![token_queries(path, &names)]
        }
        None => Vec::new(),
    };

    // ---- the bridge tables (C1): declared terminals + their kinds.
    // Payload terminals ride along under strict discipline (their
    // kinds are the same named ABI); the whole mapping is proved
    // closed at RUNTIME construction (parso_core::compat::Bridge)
    // — the macro links names, the runtime proves values.
    let bridge_tables: Vec<TokenStream2> = if strict_bridge {
        // payload terminals in first-use order, then the declared
        // exacts — order is not semantic (the runtime bridge is
        // kind-indexed), only determinism is
        let mut payloads: Vec<&String> = Vec::new();
        for t in token_refs {
            if !payloads.contains(&t) {
                payloads.push(t);
            }
        }
        let term_exprs: Vec<TokenStream2> = payloads
            .iter()
            .map(|p| {
                quote! { #runtime::compat::Term::Payload(#p) }
            })
            .chain(parsed.terminals.iter().map(|(c, _)| {
                quote! { #runtime::compat::Term::Exact(#c) }
            }))
            .collect();
        let kind_exprs: Vec<TokenStream2> = payloads
            .iter()
            .map(|p| token_kind(p, ref_span(p)))
            .chain(parsed.terminals.iter().map(|(_, id)| token_kind(&id.to_string(), id.span())))
            .collect();
        let n = term_exprs.len();
        let tables = vec![quote! {
            /// The scanner↔parser bridge's terminal table (C1):
            /// parallel with [`TERMINAL_KINDS`] — payload terminals
            /// in first-use order, then the declared exacts. Proved
            /// closed against the lexer's rules at construction
            /// (`parso_core::compat::Bridge`).
            pub const TERMINALS:
                [#runtime::compat::Term<char, &'static str>; #n] =
                [#(#term_exprs),*];

            /// The lexer kinds of [`TERMINALS`]' entries (the
            /// named kind ABI the `lexer!` emitted).
            pub const TERMINAL_KINDS: [u8; #n] = {
                use super::*;
                [#(#kind_exprs),*]
            };
        }];
        if dump {
            eprintln!(
                "grammar {}: {} terminals linked ({} payload, {} \
                 exact) — closure proved at construction by \
                 parso_core::compat",
                parsed.name,
                n,
                payloads.len(),
                parsed.terminals.len(),
            );
        }
        tables
    } else {
        Vec::new()
    };

    // A terminal's kind, the lexer's constant of its token: what every
    // tier below names it by.
    let kind_of = |t: &parso_core::lr::ExpectedTerm<char, &str>| {
        let id = match t {
            parso_core::lr::ExpectedTerm::Exact(c) => {
                parsed.terminals.iter().find(|(x, _)| x == c).expect("strict: every exact terminal is declared").1.to_string()
            }
            parso_core::lr::ExpectedTerm::Payload(p) => p.to_string(),
            parso_core::lr::ExpectedTerm::Eof => unreachable!("the end of input has no kind"),
        };
        token_kind(&id, token_span(&id))
    };

    // ---- the direct-coded tier: the LR(1) tables as code, over the
    // lexer's dense kinds. Needs the strict bridge for those kinds; other
    // grammars stay on `Lr::parse` or the forest.
    let direct_tier = if strict_bridge {
        lr.and_then(|lr| {
            // A tier's step to the next makes nothing, so the tables do it in none.
            let lr = lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
            handle::stash(&lr);
            if dump {
                eprintln!("grammar {}: {}", parsed.name, lr.plan().dump());
            }
            let prod_of = |p: &str| {
                prod_vocab
                    .iter()
                    .find(|(_, o)| o == p)
                    .expect("every prod entered the vocabulary")
                    .0
                    .clone()
            };
            lr_arms::direct_lr(&lr, parsed.tables, &runtime, &|n: &str| node_of(n).clone(), &prod_of, &kind_of)
        })
    } else {
        None
    };
    // ---- the predictive tier: a recognizer for each rule the grammar
    // asks one for, emitted from the parse plan. A rule one token doesn't
    // decide is refused here with the plan's own conflicts.
    let mut descent_tier = TokenStream2::new();
    let first_descent =
        parsed.skips.first().or(parsed.chooses.first()).map(|i| i.span()).or(parsed.steps).or(parsed.reader);
    if let Some(first) = first_descent {
        let Some(path) = parsed.tokens_path.as_ref().filter(|_| strict_bridge) else {
            return syn::Error::new(
                first,
                "`skip`, `choose`, `steps` and `reader` read the lexer's kinds, so a grammar with any of them \
                 needs `tokens` and a `terminal` declaration for every exact terminal",
            )
            .to_compile_error();
        };
        let plan = plan();
        descent_tier.extend(descent::kind_consts(&plan, &kind_of));
        let prod_ident = |p: &str| {
            prod_vocab
                .iter()
                .find(|(_, o)| o == p)
                .expect("every prod entered the vocabulary")
                .0
                .clone()
        };
        // What `describe_expected` says at run time, said here.
        let describe_term = |t: &parso_core::lr::ExpectedTerm<char, &str>| match t {
            parso_core::lr::ExpectedTerm::Exact(c) => parsed
                .labels
                .iter()
                .find(|(x, _)| x == c)
                .map_or_else(|| format!("'{c}'"), |(_, text)| text.clone()),
            parso_core::lr::ExpectedTerm::Payload(p) => parsed
                .token_labels
                .iter()
                .find(|(n, _)| n == p)
                .map_or_else(|| p.to_string(), |(_, text)| text.clone()),
            parso_core::lr::ExpectedTerm::Eof => "end of input".to_string(),
        };
        let mut seen = std::collections::BTreeSet::new();
        let declared = parsed.skips.iter().map(|r| ("skip", r)).chain(parsed.chooses.iter().map(|r| ("choose", r)));
        for (what, rule) in declared {
            let name = rule.to_string();
            let Some(nt) = plan.nonterminals().iter().position(|n| *n == name.as_str()) else {
                return syn::Error::new(rule.span(), format!("`{what} {name}`: no such rule"))
                    .to_compile_error();
            };
            if !seen.insert((what, name.clone())) {
                return syn::Error::new(rule.span(), format!("`{what} {name}` is declared twice"))
                    .to_compile_error();
            }
            if !plan.predictive(nt as u32) {
                return syn::Error::new(rule.span(), descent::why_not(&plan, nt as u32))
                    .to_compile_error();
            }
            descent_tier.extend(if what == "skip" {
                descent::skip_fn(&plan, nt as u32, rule, &runtime)
            } else {
                let label = parsed.token_labels.iter().find(|(n, _)| *n == name).map(|(_, t)| t.as_str());
                descent::choose_fn(&plan, nt as u32, rule, &runtime, &prod_ident, &describe_term, label)
            });
        }
        if parsed.reader.is_some() {
            let nt_of = |rule: &Ident| {
                plan.nonterminals().iter().position(|n| *n == rule.to_string().as_str()).expect("checked above") as u32
            };
            let chosen: Vec<reader::Chosen<'_>> = parsed
                .chooses
                .iter()
                .map(|rule| reader::Chosen {
                    rule,
                    takes: reader::begins_with_a_token(&plan, nt_of(rule), &mut Vec::new()),
                })
                .collect();
            let skipped: Vec<reader::Skipped<'_>> = parsed
                .skips
                .iter()
                .map(|rule| {
                    let name = rule.to_string();
                    let words = parsed.token_labels.iter().find(|(n, _)| *n == name).map_or(name.clone(), |(_, t)| t.clone());
                    reader::Skipped { rule, words }
                })
                .collect();
            descent_tier.extend(reader::reader(
                &plan,
                &runtime,
                path,
                &parsed.name,
                &chosen,
                &skipped,
                &|col| describe_term(&plan.term(col)),
            ));
        }
        if let Some(span) = parsed.steps {
            if let Some(nt) = (0..plan.nonterminals().len() as u32).find(|&nt| !plan.predictive(nt)) {
                return syn::Error::new(
                    span,
                    format!("`steps` needs every rule decided by one token: {}", descent::why_not(&plan, nt)),
                )
                .to_compile_error();
            }
            let start_ix = plan
                .nonterminals()
                .iter()
                .position(|n| *n == start_nt)
                .expect("the start is a rule") as u32;
            let label_of = |name: &str| parsed.token_labels.iter().find(|(n, _)| n == name).map(|(_, t)| t.clone());
            descent_tier.extend(steps::steps_mod(&plan, start_ix, &runtime, &prod_ident, &describe_term, &label_of));
        }
    }
    // ---- the typed tree: an enum per rule and a fold from the reduce
    // tape, so it goes where the direct tier goes.
    let ast_tier = match parsed.ast {
        None => TokenStream2::new(),
        Some(span) if direct_tier.is_none() => {
            return syn::Error::new(
                span,
                "`ast` folds the tape of the direct LR tier, which this grammar doesn't have: \
                 it needs `tokens`, a `terminal` declaration for every exact terminal, and \
                 to be LR(1)",
            )
            .to_compile_error();
        }
        Some(span) => {
            let plan = plan();
            let start_ix = plan
                .nonterminals()
                .iter()
                .position(|n| *n == start_nt)
                .expect("the start is a rule") as u32;
            // One token deciding every production, the tree is built as
            // the kinds are read; the walk reads the lexer's kinds by the
            // names the descent tier gave them, or gives them here.
            let one_pass = plan.is_ll1();
            if one_pass && first_descent.is_none() {
                descent_tier.extend(descent::kind_consts(&plan, &kind_of));
            }
            let tokens = parsed.tokens_path.as_ref().expect("the direct tier has `tokens`");
            let rule_spans: Vec<(String, proc_macro2::Span)> =
                lowered.rules.iter().map(|(rule, pos, _)| (rule.clone(), parsed.spans.span(*pos))).collect();
            let spans = ast::NameSpans { rules: &rule_spans, labels: &parsed.label_spans, lowered: &lowered };
            let ignored: Vec<Ident> = parsed.ignores.iter().map(|id| Ident::new(&format!("K_{id}"), id.span())).collect();
            // A limit on nesting is counted by the fold, so the tree is
            // built from the tape where one is said.
            let one_pass = one_pass && parsed.nesting.is_none();
            match ast::ast_mod(&plan, start_ix, &runtime, one_pass, tokens, &spans, &ignored, parsed.nesting, parsed.ast_spans) {
                Ok(m) => m,
                Err(why) => return syn::Error::new(span, why).to_compile_error(),
            }
        }
    };
    // ---- how each exact terminal is written: its token's one spelling,
    // from the lexer, for whoever writes what this grammar reads.
    let spelling_tier = match parsed.tokens_path.as_ref().filter(|_| !parsed.terminals.is_empty()) {
        None => TokenStream2::new(),
        Some(path) => {
            let consts = parsed.terminals.iter().map(|(c, id)| {
                let s = format_ident!("S_{}", id);
                let doc = format!("How the terminal `{c:?}` is written: the text of token `{id}`.");
                quote! {
                    #[doc = #doc]
                    pub const #id: &lexed::Text = {
                        #[allow(unused_imports)]
                        use super::super::*;
                        #path::#s
                    };
                }
            });
            quote! {
                /// The text of each exact terminal, by its token's name: what
                /// a writer puts out for this grammar to read back. They are
                /// the lexer's own, so a writer that takes its punctuation
                /// from here can't spell one the lexer doesn't read, and a
                /// terminal whose token is not one literal doesn't compile.
                #[allow(non_upper_case_globals)]
                pub mod spelling {
                    #[allow(unused_imports)]
                    mod lexed {
                        use super::super::super::*;
                        pub type Text = #path::Text;
                    }
                    #(#consts)*
                }
            }
        }
    };
    let dsl = dsl_const("grammar", &parso_dsl::print::grammar(&parsed.model));
    quote! {
        pub mod #module {
            #dsl

            #spelling_tier

            /// The grammar's node vocabulary — also its nonterminal
            /// vocabulary (every row's node IS its nt). The DSL's
            /// spelling, `$` sanitized; [`fmt::Display`](core::fmt::Display)
            /// renders the original. Match THIS, never a string: a
            /// renamed rule is a compile error here, not a silent
            /// fall-through.
            #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
            #[allow(non_camel_case_types)]
            pub enum Node {
                #(#node_variants),*
            }

            /// The grammar's production vocabulary, shared across
            /// rules (`nil`/`cons` serve every list shape). The DSL's
            /// spelling; Display renders the original.
            #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
            #[allow(non_camel_case_types)]
            pub enum Prod {
                #(#prod_variants),*
            }

            impl ::core::fmt::Display for Node {
                fn fmt(
                    &self,
                    f: &mut ::core::fmt::Formatter<'_>,
                ) -> ::core::fmt::Result {
                    match self {
                        #(#node_display)*
                    }
                }
            }

            impl ::core::fmt::Display for Prod {
                fn fmt(
                    &self,
                    f: &mut ::core::fmt::Formatter<'_>,
                ) -> ::core::fmt::Result {
                    match self {
                        #(#prod_display)*
                    }
                }
            }

            /// The start nonterminal — the one entry point, typed.
            pub const START: Node = Node::#start_variant;

            /// The grammar — construction and validation ran at compile
            /// time; this rebuilds the same checked tables, over the
            /// typed vocabulary (`Node`/`Prod` in the node, nonterminal
            /// and production slots; payload names stay strings — their
            /// lexer seam is the proved bridge's).
            pub fn grammar(
            ) -> #runtime::cfg::Grammar<char, &'static str, Node, Prod, Node> {
                #runtime::cfg::Grammar::from_prods([
                    #(#row_code)*
                ])
                .expect("validated at compile time")
            }

            /// A human name for an expected terminal, from the `label`
            /// declarations.
            pub fn describe_expected(
                t: &#runtime::lr::ExpectedTerm<char, &'static str>,
            ) -> String {
                match t {
                    #(#label_arms)*
                    #(#token_label_arms)*
                    #runtime::lr::ExpectedTerm::Exact(c) => ::std::format!("'{c}'"),
                    #runtime::lr::ExpectedTerm::Payload(p) => ::std::format!("{p}"),
                    #runtime::lr::ExpectedTerm::Eof => "end of input".to_string(),
                }
            }

            /// The words a rule is said in where an error names it, from
            /// its `label`; `None` where it has none and is said by name.
            #[doc(hidden)]
            #[allow(dead_code)]
            pub fn describe_rule(rule: &str) -> ::core::option::Option<&'static str> {
                match rule {
                    #(#rule_label_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            #(#token_markers)*

            #(#bridge_tables)*


            #direct_tier
            #descent_tier
            #ast_tier
        }
    }
}

/// The typed vocabulary's variant: the DSL spelling verbatim, `$`
/// (illegal in identifiers) becomes `_`, keywords ride `r#` (json's
/// `"true"`/`"false"` prods) — Display still renders the original.
fn variant_of(name: &str) -> proc_macro2::Ident {
    // A rule's only production, which has no label.
    if name.is_empty() {
        return proc_macro2::Ident::new("__only", Span::call_site());
    }
    let sanitized = name.replace('$', "_");
    if let Ok(id) = syn::parse_str::<proc_macro2::Ident>(&sanitized) {
        return id;
    }
    syn::parse_str::<proc_macro2::Ident>(&format!("r#{sanitized}"))
        .expect("sanitized names are ident-shaped")
}

#[cfg(test)]
mod expansion_tests {
    use super::*;
    use quote::quote;

    /// A grammar's expansion, or what its parse refused.
    fn grammar(src: TokenStream2) -> String {
        syn::parse2::<GrammarInput>(src).map_or_else(|e| e.to_string(), |g| expand_grammar(g).to_string())
    }

    /// A lexer's expansion, or what its parse refused.
    fn lexer(src: TokenStream2) -> String {
        syn::parse2::<LexerInput>(src).map_or_else(|e| e.to_string(), |l| expand_lexer(l).to_string())
    }

    /// What the macros refuse that no other layer does: the bridge's
    /// terminals, `skip`, `choose`, `steps`, `ast`, separated lists and a
    /// lexer's kind cap; and a grammar parso-dsl refuses, which reaches
    /// `compile_error!` with its words.
    #[test]
    fn what_is_refused_is_said() {
        let decided = |decl: TokenStream2| grammar(quote! {
            g { tokens toks; start e; terminal '+' = Plus; #decl rule e { e '+' Id = "add", Id = "id", } }
        });
        let mut decls = Vec::new();
        for i in 0..255 {
            let (n, lit) = (format_ident!("T{i}"), format!("t{i} "));
            decls.push(quote! { #n = #lit; });
        }
        for (out, want) in [
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; rule s { 'a' 'b' = "two" } } }), "the grammar uses 'b' but no"),
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'b' = B; rule s { 'a' = "one" } } }), "dead vocabulary"),
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'a' = B; rule s { 'a' = "one" } } }), "terminal 'a' is declared twice"),
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'b' = A; rule s { 'a' 'b' = "two" } } }), "`A` backs two terminals"),
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = s; rule s { 'a' = "one" } } }), "`s` is a rule, not a lexer token"),
            (grammar(quote! { g { start s; terminal 'a' = A; rule s { 'a' = "one" } } }), "need a `tokens <module>;` path"),
            (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; rule s { 'a' A = "two" } } }), "cannot be both an exact terminal and a payload"),
            (grammar(quote! { g { start s; rule s { sep(, ';') = "s", } } }), "needs an item"),
            (grammar(quote! { g { start s; rule s { sep(Id) = "s", } } }), "then the separator"),
            (grammar(quote! { g { start s; rule s { sep1(Id, ) = "s", } } }), "needs a separator"),
            (grammar(quote! { g { start s; rule s { sep(Id, ';', Id) = "s", } } }), "after the separator"),
            (decided(quote! { skip e; }), "begins with itself"),
            (grammar(quote! { g { start e; skip e; rule e { Id = "id", } } }), "needs `tokens`"),
            (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; skip f; rule e { Id '+' = "id", } } }), "no such rule"),
            (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; skip e; skip e; rule e { Id '+' = "id", } } }), "declared twice"),
            (decided(quote! { choose e; }), "not decided by one token"),
            (grammar(quote! { g { start e; choose e; rule e { Id = "id", } } }), "needs `tokens`"),
            (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; choose e, f; rule e { Id '+' = "id", } } }), "`choose f`: no such rule"),
            (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; choose e, e; rule e { Id '+' = "id", } } }), "declared twice"),
            (decided(quote! { steps; }), "`steps` needs every rule decided by one token"),
            (grammar(quote! { g { start e; steps; rule e { Id = "id", } } }), "needs `tokens`"),
            (grammar(quote! { g { tokens toks; start e; steps; steps; rule e { Id = "id", } } }), "`steps` is declared twice"),
            (grammar(quote! { g { start e; ast; rule e { Id = "id", } } }), "`ast` folds the tape of the direct LR tier"),
            (grammar(quote! { g { start e; ast; ast; rule e { Id = "id", } } }), "`ast` is declared twice"),
            (grammar(quote! { g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' sep(Id, Op) = "list", } } }), "has a separator that carries text or a rule"),
            (grammar(quote! { g { tokens toks; start a_b; terminal '(' = Open; ast; rule a_b { '(' aB = "x", } rule aB { Id = "y", } } }), "would both be the type `AB`"),
            (grammar(quote! { g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' = "a_b", Id = "aB", } } }), "would both be the variant `AB`"),
            (lexer(quote! { Big { ws = [' ']; #(#decls)* } }), "at most 254 tokens"),
            (lexer(quote! { Bad { ws = [' ']; A = "a" => jump x; } }), "expected"),
            // parso-dsl's refusals, with their words: a witness, the tables'
            // conflict, an empty language, two tokens by name.
            (grammar(quote! { g { start s; rule s { s s = "more", 'a' = "one" } } }), "the grammar is ambiguous"),
            (grammar(quote! { g { start s; rule s { ( Id? )* = "s", } } }), "may be two trees of one sentence"),
            (grammar(quote! { g { start s; rule s { 'a' s 'a' = "aa", 'b' s 'b' = "bb", 'a' = "a", 'b' = "b", = "empty", } } }), "no ambiguous string of up to 8 tokens was found, which is not a proof"),
            (grammar(quote! { g { start s; rule s { 'a' s = "more", } } }), "derives no terminal string"),
            (lexer(quote! { Bad { ws = [' ']; Let = "let"; Id = ['a'..='z']+; } }), "tokens `Let` and `Id` both match some text"),
            (lexer(quote! { Bad { ws = [' ']; A = "a"; B = "a" ' ' "b"; } }), "token `A` with whitespace after it can be read as the start of token `B`"),
            (lexer(quote! { Bad { ws = [' ']; A = "a" => push x; mode x { B = "b" => pop; C = "b"; } } }), "in mode 1"),
        ] {
            assert!(out.contains(want), "{want}: {out}");
        }
    }

    /// The grammar of Safin's post, which a budgeted check once waved
    /// through, is refused with its witness; `:` is `::`, `>` is `==>`,
    /// `!` is `!!`.
    #[test]
    fn the_posts_grammar_is_refused_with_its_witness() {
        let out = grammar(quote! {
            pts {
                start t0;
                rule t0 { t1 = "up", '!' Id ':' t0 '.' t0 = "pi", }
                rule t1 { t2 = "up", t2 '>' t1 = "imp", }
                rule t2 { t3 = "up", }
                rule t3 { t4 = "up", t4 ':' t0 = "ann", '%' Id ':' t0 '.' t3 = "lam", }
                rule t4 { t999 = "up", }
                rule t999 { t1000 = "up", t999 t1000 = "app", }
                rule t1000 { Id = "id", '(' t0 ')' = "par", }
            }
        });
        assert!(out.contains("ambiguous") && out.contains("Id ':' Id '>' Id"), "{out}");
    }

    /// What is taken: a grammar of no bridge, past LR(1), the post's
    /// grammar fixed, a rule called `sep`, a token called `mode`, a rule
    /// both skipped and chosen.
    #[test]
    fn what_is_taken_expands() {
        for out in [
            grammar(quote! { g { tokens lex; start s; rule s { 'x' = "one" } } }),
            grammar(quote! { g { start s; rule s { a 'x' 'y' = "left", b 'x' 'z' = "right", } rule a { 'q' = "q", } rule b { 'q' = "q", } } }),
            grammar(quote! { g { start t3; rule t3 { t1000 = "up", t1000 ':' t3 = "ann", } rule t1000 { Id = "id", } } }),
            grammar(quote! { g { start s; rule s { sep ';' sep = "two", } rule sep { Id = "id", } } }),
            grammar(quote! {
                g { tokens toks; start e; terminal '+' = Plus; skip e; choose e, t; rule e { Id t = "e", } rule t { = "none", '+' Id t = "more", } }
            }),
            lexer(quote! { Small { ws = [' ']; mode = "a"; } }),
        ] {
            assert!(!out.contains("compile_error"), "{out}");
        }
    }

    /// What a grammar's user names: a function per `skip` and `choose`
    /// rule, `steps` and `ast` modules, a spelling per exact terminal,
    /// and the one-pass tree only where one token decides.
    #[test]
    fn what_is_emitted_is_named_by_the_grammar() {
        let out = grammar(quote! {
            g {
                tokens toks; start e; terminal '+' = Plus; terminal '(' = Open; terminal ')' = Close;
                skip atom; choose e, atom; steps; ast; label atom = "an atom";
                rule e { atom t = "e", }
                rule t { = "none", '+' atom t = "more", }
                rule atom { Id = "id", '(' e ')' = "paren", }
            }
        });
        for name in [
            "fn skip_atom ", "fn skip_atom_expected ", "fn choose_e ", "fn choose_e_expected ", "fn choose_e_expected_text ",
            "fn choose_atom ", "pub mod steps", "pub mod ast", "pub mod spelling", "pub fn parse_tokens_by_tape <",
            "pub fn parse_recovering", "pub fn lossless",
        ] {
            assert!(out.contains(name), "{name} in {out}");
        }
        assert!(out.contains("\"an atom\"") && out.contains("toks :: S_Plus"), "{out}");
        // Left recursion is the tables' alone: the fold, and no walk.
        let out = grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; ast; rule e { e '+' Id = "add", Id = "one", } } });
        assert!(out.contains("pub fn fold < 'i >") && !out.contains("parse_tokens_by_tape"), "{out}");
    }

    /// The named kind ABI, with modes as without: a const per token in
    /// declaration order, the count, the inverse, the lexer, and the
    /// spelling of a token that is one literal.
    #[test]
    fn the_kind_abi_is_emitted() {
        let plain = lexer(quote! { Small { ws = [' ']; A = "a"; B = "bb"; Id = ['c'..='z']+; } });
        let moded = lexer(quote! {
            Nested { ws = [' ']; Word = ['a'..='z']+; Open = "(" => push inner; mode inner { Text = ['a'..='z']+; Close = ")" => pop; } }
        });
        for (out, items) in [
            (&plain, ["K_A", "K_B", "pub const S_A : & str = \"a\" ;", "pub const S_B : & str = \"bb\" ;"]),
            (&moded, ["K_Word", "K_Close", "pub const S_Open : & str = \"(\" ;", "pub const S_Close : & str = \")\" ;"]),
        ] {
            for item in items.iter().chain(&["KIND_COUNT", "kind_index", "pub fn lexer"]) {
                assert!(out.contains(item), "{item}");
            }
            assert!(!out.contains("compile_error") && !out.contains("const S_Id") && !out.contains("const S_Word"));
        }
    }
}

#[cfg(test)]
mod plan_attr_tests {
    use super::*;
    use quote::quote;

    fn expand(src: TokenStream2) -> String {
        expand_lexer(syn::parse2::<LexerInput>(src).expect("parses")).to_string()
    }

    /// `let` names a part of a token: what says the name is what wrote the
    /// part out, in the top level and in a mode, and the name is no token.
    #[test]
    fn a_named_part_is_what_it_names() {
        let named = expand(quote! {
            T {
                let digit = ['0'..='9'];
                let hex = digit | ['a'..='f'];
                ws = [' '];
                Num = digit+ ('.' digit+)?;
                Open = '<' => push tag;
                mode tag { ws = [' ']; Code = '#' hex hex; Close = '>' => pop; }
            }
        });
        let written = expand(quote! {
            T {
                ws = [' '];
                Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
                Open = '<' => push tag;
                mode tag { ws = [' ']; Code = '#' (['0'..='9'] | ['a'..='f']) (['0'..='9'] | ['a'..='f']); Close = '>' => pop; }
            }
        });
        // All but `DSL`, which says what was written: the names.
        let item = |out: &str| out[out.find("pub const DSL").unwrap()..].split_once(" ; ").map(|(dsl, rest)| (dsl.to_string(), rest.to_string())).unwrap();
        let ((named_dsl, named), (written_dsl, written)) = (item(&named), item(&written));
        assert_eq!(named, written);
        assert!(named_dsl.contains("let hex = digit | ['a'..='f'];") && !written_dsl.contains("let "), "{named_dsl}");
        assert!(!named.contains("compile_error") && !named.contains("K_digit"), "{named}");
        let refused = |src: TokenStream2| syn::parse2::<LexerInput>(src).err().expect("refused").to_string();
        assert_eq!(
            refused(quote! { T { ws = [' ']; Num = digit+; let digit = ['0'..='9']; } }),
            "nothing is named `digit`: say `let digit = …;` on a line before this one"
        );
        assert_eq!(
            refused(quote! { T { let d = ['0'..='9']; let d = ['1'..='9']; ws = [' ']; Num = d+; } }),
            "`d` is named twice"
        );
    }

    /// A mode whose tokens start alike, two with the same digits, is
    /// code as any is, a function of its own, and nothing of the lexer
    /// is a table of an automaton's rows.
    #[test]
    fn a_mode_of_tokens_that_start_alike_is_code() {
        let out = expand(quote! {
            T {
                ws = [' '];
                Eq = '=' => push value;
                Key = ['a'..='z']+;
                mode value {
                    ws = [' '];
                    Int = ['0'..='9']+ => pop;
                    Date = ['0'..='9'] ['0'..='9'] '-' ['0'..='9'] ['0'..='9'] => pop;
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("pub fn structural_open") && out.contains("fn __mode_1"), "{out}");
        assert!(!out.contains("__PARSO_M_T") && !out.contains("IR . resume"), "{out}");
    }

    /// A string's body is searched for where the state is come to: come
    /// back to after an escape, the byte there is asked first, and come
    /// to first it is not.
    #[test]
    fn an_escape_asks_the_next_byte_itself() {
        let out = expand(quote! {
            T { ws = [' ' '\n']; Str = '"' ([^'"' '\\'] | '\\' ['"' '\\' 'n'])* '"'; Comma = ','; Open = '['; }
        });
        // In the batch scan and in the pull core, each.
        assert_eq!(out.matches("find_any_of").count(), 4, "{out}");
        assert_eq!(out.matches("if ! (i < bytes . len () && :: core :: matches ! (bytes [i] , 34u8 | 92u8))").count(), 2, "{out}");
    }

    fn numbers(attr: TokenStream2) -> String {
        expand(quote! {
            #attr
            pub Numbers {
                ws = [' '];
                Num = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)?;
                Str = '"' [^'"' '\\']* '"';
                Comma = ',';
                Colon = ':';
                Semi = ';';
            }
        })
    }

    /// Digits a token starts with are a byte a step and those further
    /// in are words; a search reads two words before it asks the
    /// machine; final states of three kinds are one arm and a table.
    #[test]
    fn the_default_is_what_the_printer_decides() {
        let e = numbers(quote! {});
        assert_eq!(e.matches("range_run_end :: < 4 >").count(), 2, "words past the dot only, in each scan: {e}");
        assert!(e.contains("find_any_of :: < 2usize >"));
        assert!(e.contains("__T0 [__b as usize]"), "{e}");
        assert!(!e.contains("IR . resume"), "{e}");
    }

    /// A budget of states forced leaves the rest to the IR's tables.
    #[test]
    fn a_forced_budget_reaches_the_emission() {
        let e = numbers(quote! { #[plan(states = 2)] });
        assert!(e.contains("IR . resume (0"), "{e}");
        assert!(!e.contains("range_run_end"), "{e}");
        let moded = expand(quote! {
            #[plan(states = 1)]
            pub Moded { ws = [' ']; Open = "{" => push inner; mode inner { Word = ['a'..='z']+; Close = "}" => pop; } }
        });
        assert!(moded.contains("IR . resume (1usize"), "{moded}");
    }

    /// States come into at two places of a knot, which no nesting of
    /// blocks and loops lays out, are a `match` of the place gone
    /// round, and a start that is come back to is a loop's head; both
    /// are code, nothing left to the tables.
    #[test]
    fn a_knot_is_a_match_gone_round() {
        let e = expand(quote! { T { ws = [' ']; Pairs = 'x'? ('x' 'y')* 'z'; Dot = '.'; } });
        assert!(e.contains("match __place {") && e.contains("continue '__k"), "{e}");
        assert!(!e.contains("IR . resume"), "{e}");
        let e = expand(quote! { T { ws = [' ']; Round = ('p' 'q')* 'r'; } });
        assert!(e.contains("continue '__l1 ;") && !e.contains("IR . resume"), "{e}");
    }

    #[test]
    fn refusals_name_the_problem() {
        for (attr, want) in [
            (quote! { #[plan(nonsense = 1)] }, "has one key"),
            (quote! { #[plan(states = many)] }, "expected integer literal"),
            (quote! { #[other(states = 1)] }, "the only attribute here"),
        ] {
            let parsed = syn::parse2::<LexerInput>(quote! {
                #attr
                pub Numbers {
                    ws = [' '];
                    Num = '-'? ['1'..='9'] ['0'..='9']*;
                    Comma = ',';
                    Colon = ':';
                }
            });
            let msg = match parsed {
                Ok(p) => expand_lexer(p).to_string(),
                Err(e) => e.to_string(),
            };
            assert!(msg.contains(want), "{want}: {msg}");
        }
    }
}

/// What every `lexer!`, `grammar!` and `parser!` of this repository
/// expands to, as a digest each, held to a file: the pin that the
/// macros' front end is moved under (docs/runtime.md). An expansion
/// that is meant to change is blessed, `PARSO_BLESS=1`, and the file's
/// diff says which ones did.
#[cfg(test)]
mod expansion_digests {
    use super::*;
    use proc_macro2::TokenTree;
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    /// Every macro call in `tokens`, however deep: which macro, and
    /// what it is given.
    fn calls(tokens: TokenStream2, out: &mut Vec<(String, TokenStream2)>) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, tree) in trees.iter().enumerate() {
            let TokenTree::Group(group) = tree else { continue };
            let named = match (at.checked_sub(2).map(|i| &trees[i]), at.checked_sub(1).map(|i| &trees[i])) {
                (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(bang))) if bang.as_char() == '!' => Some(name.to_string()),
                _ => None,
            };
            match named.as_deref() {
                // A description in a file of its own is the file's, and none here.
                Some("lexer" | "grammar" | "parser") if crate::file::is_file_form(&group.stream()) => {}
                Some(name @ ("lexer" | "grammar" | "parser")) => out.push((name.to_string(), group.stream())),
                _ => calls(group.stream(), out),
            }
        }
    }

    fn sources(root: &Path, nix: bool) -> Vec<PathBuf> {
        let mut dirs = vec![root.join("tests"), root.join("examples"), root.join("benches")];
        for entry in std::fs::read_dir(root).unwrap() {
            let dir = entry.unwrap().path();
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            // This crate's own sources are the macros, and their tests'
            // grammars are fragments in `quote!`.
            if name.starts_with("parso-") && name != "parso-macros" && (name == "parso-nix") == nix {
                dirs.extend([dir.join("src"), dir.join("src/bin"), dir.join("tests"), dir.join("benches")]);
            }
        }
        if nix {
            dirs.retain(|dir| dir.starts_with(root.join("parso-nix")));
        }
        let mut files: Vec<PathBuf> = dirs
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flatten()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "rs"))
            .collect();
        files.sort();
        files
    }

    /// FNV-1a, 64 bits: a digest with no dependency.
    fn digest(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    }

    /// `tokens` without each `DSL` item: `#[doc = …] pub const DSL: &str = "…";`.
    fn without_dsl(tokens: TokenStream2) -> TokenStream2 {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let (mut out, mut at) = (Vec::new(), 0);
        while at < trees.len() {
            let is = |k: usize, word: &str| matches!(trees.get(at + k), Some(TokenTree::Ident(id)) if id == word);
            if matches!(&trees[at], TokenTree::Punct(p) if p.as_char() == '#') && is(2, "pub") && is(3, "const") && is(4, "DSL") {
                at += 11;
                continue;
            }
            out.push(match &trees[at] {
                TokenTree::Group(group) => TokenTree::Group(proc_macro2::Group::new(group.delimiter(), without_dsl(group.stream()))),
                other => other.clone(),
            });
            at += 1;
        }
        out.into_iter().collect()
    }

    /// What a macro call describes.
    #[derive(Debug, PartialEq)]
    enum Described {
        Lexer(parso_dsl::lexer::Lexer),
        Bytes(parso_dsl::bytes::Lexer),
        Grammar(parso_dsl::grammar::Grammar),
        Parser(parso_dsl::parser::Parser),
    }

    fn described(name: &str, input: TokenStream2) -> Described {
        read(name, input).unwrap()
    }

    fn read(name: &str, input: TokenStream2) -> syn::Result<Described> {
        let mut spans = Spans::default();
        Ok(match name {
            "lexer" if bytes::is_byte_lexer(&input) => Described::Bytes(bytes::ByteSource::read(input)?.model),
            "lexer" => Described::Lexer(LexerSource::read(input)?.model),
            "grammar" => Described::Grammar(spans.read(input, parso_dsl::text::grammar_in)?),
            _ => Described::Parser(spans.read(input, parso_dsl::text::parser_in)?),
        })
    }

    fn printed(described: &Described) -> String {
        match described {
            Described::Lexer(lexer) => parso_dsl::print::lexer(lexer),
            Described::Bytes(lexer) => parso_dsl::print::bytes(lexer),
            Described::Grammar(grammar) => parso_dsl::print::grammar(grammar),
            Described::Parser(parser) => parso_dsl::print::parser(parser),
        }
    }

    /// Every lexer, grammar and parser in the repository is printed to
    /// text that the macros read back to the same description.
    #[test]
    fn what_is_printed_reads_back_the_same() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut seen = 0;
        for nix in [false, true] {
            for file in sources(root, nix) {
                let text = std::fs::read_to_string(&file).unwrap();
                let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
                let mut found = Vec::new();
                calls(tokens, &mut found);
                for (name, input) in found {
                    // The four in `macro_rules!` are templates, `$name` in them.
                    let Ok(first) = read(&name, input) else {
                        assert!(file.ends_with("tests/plan_forced.rs"), "{}: a {name}! is not read", file.display());
                        continue;
                    };
                    let text = printed(&first);
                    let tokens: TokenStream2 = text.parse().unwrap_or_else(|e| panic!("{}: {e}\n{text}", file.display()));
                    let again = read(&name, tokens).unwrap_or_else(|e| panic!("{}: a {name}! is not read back, {e}\n{text}", file.display()));
                    assert!(first == again, "{}: a {name}! is not what its text reads as\n{text}", file.display());
                    assert_eq!(text, printed(&again));
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 89, "the 93 expansions less the four templates");
    }

    /// What a parser's text is: the tokens, then the rules, a part in
    /// parentheses only where it must be.
    #[test]
    fn a_parser_is_printed_as_it_would_be_written() {
        let calc = described("parser", quote! {
            pub calc {
                // The tokens.
                Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
                let letter = ['a'..='z' 'A'..='Z' '_'];
                Id = letter (letter | ['0'..='9'])* - "let";
                ws = [' ' '\n'];
                Quote = '"' => push string;
                mode string { Chars = [^'"']+; End = '"' => pop; }
                start expr;
                label Num = "a number";
                nesting 64;
                rule expr {
                    left { expr "+" expr = "add", expr "-" expr = "sub" }
                    right pow { expr "^" expr = "pow" }
                    Num = "num",
                    Id "(" sep(expr, ",") ")" = "call",
                    Quote Chars* End = "text",
                    ("(" expr ")" | "[" pow "]")? [ "!" ] = "paren",
                    = "nothing",
                }
            }
        });
        assert_eq!(
            printed(&calc),
            r#"calc {
    let letter = ['a'..='z' 'A'..='Z' '_'];
    ws = [' ' '\n'];
    Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
    Id = letter (letter | ['0'..='9'])* - "let";
    Quote = '"' => push string;
    mode string {
        Chars = [^'"']+;
        End = '"' => pop;
    }
    start expr;
    label Num = "a number";
    nesting 64;
    rule expr {
        left {
            expr "+" expr = "add",
            expr "-" expr = "sub",
        }
        right pow {
            expr "^" expr = "pow",
        }
        Num = "num",
        Id "(" sep(expr, ",") ")" = "call",
        Quote (Chars)* End = "text",
        [("(" expr ")" | "[" pow "]")] ["!"] = "paren",
        = "nothing",
    }
}
"#
        );
        let Described::Parser(parser) = &calc else { unreachable!() };
        assert_eq!(
            parso_dsl::ebnf::parser(parser),
            r#"expr   ::= expr "+" pow
         | expr "-" pow
         | pow
pow    ::= expr_2 "^" pow
         | expr_2
expr_2 ::= Num
         | Id "(" (expr ("," expr)*)? ")"
         | Quote Chars* End
         | ("(" expr ")" | "[" pow "]")? "!"?
         | /* nothing */

/* tokens; `ws` is passed over between them */
Num    ::= [0-9]+ ("." [0-9]+)?
Id     ::= letter (letter | [0-9])* - "let"
Quote  ::= "\""
letter ::= [a-zA-Z_]
ws     ::= [\s\n]

/* tokens in mode `string` */
Chars  ::= [^"]+
End    ::= "\""
"#
        );
    }

    /// What each description of a crate costs, held to a file beside
    /// this one: every lexer, grammar and parser of the file in turn.
    #[test]
    fn reports_are_what_they_were() {
        use parso_dsl::report;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for (golden, file) in [
            ("report_json.txt", "parso-json/src/grammar.rs"),
            ("report_xml.txt", "parso-xml/src/grammar.rs"),
            ("report_toml.txt", "parso-toml/src/grammar.rs"),
            ("report_msgpack.txt", "parso-msgpack/src/grammar.rs"),
            ("report_nix.txt", "parso-nix/src/grammar.rs"),
        ] {
            let source = std::fs::read_to_string(root.join(file)).unwrap();
            let mut found = Vec::new();
            calls(source.parse().unwrap(), &mut found);
            let mut text = String::new();
            for (name, input) in found {
                text += &match described(&name, input) {
                    Described::Lexer(lexer) => report::lexer(&lexer).unwrap().to_string(),
                    Described::Bytes(lexer) => report::bytes(&lexer).unwrap().to_string(),
                    Described::Grammar(grammar) => report::grammar(&grammar, &[]).unwrap().to_string(),
                    Described::Parser(parser) => report::parser(&parser).unwrap().to_string(),
                };
            }
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
            if std::env::var_os("PARSO_BLESS").is_some() {
                std::fs::write(&path, &text).unwrap();
            }
            assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
        }
    }

    /// The IR of each lexer of text a crate has, held to a file beside
    /// this one; and every lexer of text in the repository has an IR
    /// that holds: each way is of its state's row.
    #[test]
    fn irs_are_what_they_were() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let ir = |tokens: &parso_dsl::lexer::Lexer| {
            let ir = tokens.lower().unwrap().ir().unwrap().unwrap_or_else(|e| panic!("{}: {e}", tokens.name));
            ir.verify().unwrap_or_else(|e| panic!("{}: {e}", tokens.name));
            format!("lexer {}\n{}", tokens.name, ir.dump())
        };
        for (golden, file) in [
            ("ir_json.txt", "parso-json/src/grammar.rs"),
            ("ir_xml.txt", "parso-xml/src/grammar.rs"),
            ("ir_toml.txt", "parso-toml/src/grammar.rs"),
            ("ir_nix.txt", "parso-nix/src/grammar.rs"),
        ] {
            let source = std::fs::read_to_string(root.join(file)).unwrap();
            let mut found = Vec::new();
            calls(source.parse().unwrap(), &mut found);
            let mut text = String::new();
            for (name, input) in found {
                match described(&name, input) {
                    Described::Lexer(tokens) | Described::Parser(parso_dsl::parser::Parser { tokens: parso_dsl::parser::Tokens::Text(tokens), .. }) => text += &ir(&tokens),
                    _ => {}
                }
            }
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
            if std::env::var_os("PARSO_BLESS").is_some() {
                std::fs::write(&path, &text).unwrap();
            }
            assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
        }
        let mut held = 0;
        for file in sources(root, false).into_iter().chain(sources(root, true)) {
            let Ok(tokens) = std::fs::read_to_string(&file).unwrap().parse::<TokenStream2>() else { continue };
            let mut found = Vec::new();
            calls(tokens, &mut found);
            for (name, input) in found {
                let Ok(described) = read(&name, input) else { continue };
                match described {
                    Described::Lexer(tokens) | Described::Parser(parso_dsl::parser::Parser { tokens: parso_dsl::parser::Tokens::Text(tokens), .. }) => {
                        // A lexer a test wrote to be refused has none, and
                        // one written to be over the cap of states.
                        if tokens.lower().is_ok_and(|lowered| lowered.ir().is_ok_and(|ir| ir.is_ok())) {
                            ir(&tokens);
                            held += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(held >= 30, "{held} lexers of text held");
    }

    /// The EBNF of a grammar and of a parser a crate has, each held to
    /// a file beside this one.
    #[test]
    fn ebnf_is_what_it_was() {
        use parso_dsl::parser::{Parser, Tokens};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let of = |file: &str, which: &str| {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let mut found = Vec::new();
            calls(text.parse().unwrap(), &mut found);
            let lexer = found.iter().find(|(name, _)| name == "lexer").map(|(name, input)| described(name, input.clone()));
            let (name, input) = found.into_iter().find(|(name, _)| name == which).unwrap();
            // A grammar beside its lexer is shown with it, as a parser is.
            match (described(&name, input), lexer) {
                (Described::Parser(parser), _) => parso_dsl::ebnf::parser(&parser),
                (Described::Grammar(grammar), Some(Described::Lexer(lexer))) => parso_dsl::ebnf::parser(&Parser { tokens: Tokens::Text(lexer), grammar }),
                (Described::Grammar(grammar), _) => parso_dsl::ebnf::grammar(&grammar),
                _ => unreachable!("a grammar or a parser"),
            }
        };
        for (golden, file, which) in [
            ("ebnf_json.txt", "parso-json/src/grammar.rs", "grammar"),
            ("ebnf_nix.txt", "parso-nix/src/grammar.rs", "parser"),
            ("ebnf_msgpack.txt", "parso-msgpack/src/grammar.rs", "parser"),
        ] {
            let text = of(file, which);
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
            if std::env::var_os("PARSO_BLESS").is_some() {
                std::fs::write(&path, &text).unwrap();
            }
            assert_eq!(text, std::fs::read_to_string(&path).unwrap_or_default(), "{golden}");
        }
    }

    /// The size and digest of each expansion in a library crate's
    /// sources: what a user of the crate compiles. A test's, a bench's
    /// or the lab's is held by what it runs.
    fn held(golden: &str, nix: bool) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let library = |file: &Path| {
            let path = file.strip_prefix(root).unwrap();
            let crate_name = path.iter().next().unwrap().to_string_lossy();
            path.parent().is_some_and(|dir| dir.ends_with("src")) && !["parso-plan-lab", "parso-facade-check"].contains(&&*crate_name)
        };
        let mut lines = String::new();
        for file in sources(root, nix).into_iter().filter(|file| library(file)) {
            let text = std::fs::read_to_string(&file).unwrap();
            let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
            let mut found = Vec::new();
            calls(tokens, &mut found);
            for (nth, (name, input)) in found.into_iter().enumerate() {
                let out = match name.as_str() {
                    "lexer" => lexer_tokens(input),
                    "grammar" => grammar_tokens(input),
                    _ => parser_tokens(input),
                };
                // The goldens are of before an expansion had its `DSL`.
                let out = without_dsl(out).to_string();
                let path = file.strip_prefix(root).unwrap().display();
                writeln!(lines, "{path} {nth} {name}! {} bytes {:016x}", out.len(), digest(&out)).unwrap();
            }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(golden);
        if std::env::var_os("PARSO_BLESS").is_some() {
            std::fs::write(&path, &lines).unwrap();
        }
        let kept = std::fs::read_to_string(&path).unwrap_or_default();
        let differ: Vec<&str> = lines.lines().filter(|line| !kept.lines().any(|k| k == *line)).collect();
        assert!(
            differ.is_empty() && lines.lines().count() == kept.lines().count(),
            "{} expansions are not what {golden} has; the first:\n{}",
            differ.len(),
            differ.iter().take(8).copied().collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn every_expansion_is_what_it_was() {
        held("expansion_digests.txt", false);
    }

    /// Nix's is seconds of LR construction: run with `--ignored`.
    #[test]
    #[ignore]
    fn nix_expands_to_what_it_did() {
        held("expansion_digests_nix.txt", true);
    }
}
