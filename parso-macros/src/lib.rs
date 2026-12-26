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
use syn::ext::IdentExt as _;
use syn::{Ident, Lit, Token};

use parso_dsl::grammar::{Alt, Assoc, Choice, Item as SeqItem, Named, Rule, Terminal, Tier, NEXT_TIER};
use parso_dsl::lexer::{expand_ranges, Expr, ExprKind, Then};
use parso_dsl::At;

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
fn ir_static(lowered: &parso_dsl::lexer::Lowered, runtime: &TokenStream2) -> TokenStream2 {
    let Ok(Ok(ir)) = lowered.ir() else { return quote! {} };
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
    /// Whether what is being read is a parser's, whose rules say text.
    text: bool,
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
}

/// What reading a lexer keeps as it goes: the spans, and what `let` has
/// named so far.
struct LexerParser {
    spans: Spans,
    lets: Vec<parso_dsl::lexer::Let>,
}

impl LexerParser {
    /// The optional `=> push x` / `=> goto x` / `=> pop` after a token's expression.
    fn then(&mut self, input: ParseStream) -> syn::Result<Then> {
        if !input.peek(Token![=>]) {
            return Ok(Then::Stay);
        }
        input.parse::<Token![=>]>()?;
        let word: Ident = input.parse()?;
        if word == "pop" {
            Ok(Then::Pop)
        } else if word == "push" {
            let mode: Ident = input.parse()?;
            Ok(Then::Push(mode.to_string(), self.spans.at(mode.span())))
        } else if word == "goto" {
            let mode: Ident = input.parse()?;
            Ok(Then::Goto(mode.to_string(), self.spans.at(mode.span())))
        } else {
            Err(syn::Error::new(word.span(), "expected `push <mode>`, `goto <mode>` or `pop`"))
        }
    }

    /// `let name = expr;`: a name for a part of a token, which a later
    /// expression says in place of writing the part out. It is no token, and
    /// is known from its line on, in every mode.
    fn named(&mut self, input: ParseStream) -> syn::Result<bool> {
        if !input.peek(Token![let]) {
            return Ok(false);
        }
        input.parse::<Token![let]>()?;
        let name: Ident = input.parse()?;
        input.parse::<Token![=]>()?;
        let expr = self.top(input)?;
        input.parse::<Token![;]>()?;
        if self.lets.iter().any(|named| name == named.name) {
            return Err(syn::Error::new(name.span(), parso_dsl::lexer::named_twice(&name.to_string())));
        }
        let pos = self.spans.at(name.span());
        self.lets.push(parso_dsl::lexer::Let { name: name.to_string(), pos, expr });
        Ok(true)
    }

    fn token(&mut self, name: &Ident, expr: Expr, then: Then) -> parso_dsl::lexer::Token {
        parso_dsl::lexer::Token { name: name.to_string(), pos: self.spans.at(name.span()), expr, then }
    }

    /// A `mode` block's body, with its braces already open.
    fn mode_body(&mut self, name: Ident, body: ParseStream) -> syn::Result<parso_dsl::lexer::Mode> {
        let mut ws = None;
        let mut tokens = Vec::new();
        while !body.is_empty() {
            if self.named(body)? {
                continue;
            }
            let ident: Ident = body.parse()?;
            body.parse::<Token![=]>()?;
            let expr = self.top(body)?;
            if ident == "ws" {
                body.parse::<Token![;]>()?;
                ws = Some(expr);
            } else {
                let then = self.then(body)?;
                body.parse::<Token![;]>()?;
                tokens.push(self.token(&ident, expr, then));
            }
        }
        Ok(parso_dsl::lexer::Mode { name: name.to_string(), pos: self.spans.at(name.span()), ws, tokens })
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
        input.parse::<LexerSource>()?.input()
    }
}

impl Parse for LexerSource {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        LexerSource::read(input, Spans::default())
    }
}

impl LexerSource {
    /// Reads a lexer, its spans added to those of `spans`.
    fn read(input: ParseStream, spans: Spans) -> syn::Result<Self> {
        let overrides = parse_plan_attr(input)?;
        let vis: syn::Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        if name == "ws" {
            return Err(syn::Error::new(name.span(), "`ws` is reserved"));
        }
        let content;
        syn::braced!(content in input);
        let mut cx = LexerParser { spans, lets: Vec::new() };
        let mut ws: Option<Expr> = None;
        let mut tokens: Vec<parso_dsl::lexer::Token> = Vec::new();
        let mut modes = Vec::new();
        let mut keywords = false;
        let mut comments = Vec::new();
        while !content.is_empty() {
            if cx.named(&content)? {
                continue;
            }
            let ident: Ident = content.parse()?;
            if ident == "keywords" && content.peek(Token![;]) {
                content.parse::<Token![;]>()?;
                keywords = true;
                continue;
            }
            // `comment "#";`, `comment "/*" "*/";`
            if ident == "comment" && content.peek(syn::LitStr) {
                let open: syn::LitStr = content.parse()?;
                let close = match content.peek(syn::LitStr) {
                    true => Some(content.parse::<syn::LitStr>()?.value()),
                    false => None,
                };
                content.parse::<Token![;]>()?;
                let pos = cx.spans.at(ident.span());
                comments.push(parso_dsl::lexer::Comment { pos, open: open.value(), close });
                continue;
            }
            if ident == "mode" && content.peek(Ident) {
                let mode_name: Ident = content.parse()?;
                let body;
                syn::braced!(body in content);
                modes.push(cx.mode_body(mode_name, &body)?);
                continue;
            }
            if ident != "ws" && tokens.iter().any(|t| ident == t.name) {
                return Err(syn::Error::new(ident.span(), "duplicate token name"));
            }
            content.parse::<Token![=]>()?;
            let expr = cx.top(&content)?;
            if ident == "ws" {
                content.parse::<Token![;]>()?;
                ws = Some(expr);
            } else {
                let then = cx.then(&content)?;
                content.parse::<Token![;]>()?;
                tokens.push(cx.token(&ident, expr, then));
            }
        }
        let Some(ws) = ws else {
            return Err(syn::Error::new(
                name.span(),
                "the lexer must define `ws = …` (whitespace)",
            ));
        };
        let LexerParser { mut spans, lets } = cx;
        let model =
            parso_dsl::lexer::Lexer { name: name.to_string(), pos: spans.at(name.span()), lets, ws, tokens, modes, keywords, comments };
        Ok(LexerSource { overrides, vis, name, model, spans })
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

impl LexerParser {
    /// Alternation level: `diff | diff | …`.
    fn top(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let mut branches = vec![self.diff(input)?];
        while input.peek(Token![|]) {
            input.parse::<Token![|]>()?;
            branches.push(self.diff(input)?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().expect("one branch")
        } else {
            let pos = branches.first().expect("nonempty").pos;
            Expr { pos, kind: ExprKind::Alt(branches) }
        })
    }

    /// Difference level: `seq - seq - …` — language subtraction, the
    /// keyword-versus-identifier pattern (`Ident = ['a'..='z']+ - "let"`).
    fn diff(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let first = self.seq(input)?;
        if !input.peek(Token![-]) {
            return Ok(first);
        }
        let mut terms = vec![first];
        while input.peek(Token![-]) {
            input.parse::<Token![-]>()?;
            terms.push(self.seq(input)?);
        }
        let pos = terms.first().expect("nonempty").pos;
        Ok(Expr { pos, kind: ExprKind::Diff(terms) })
    }

    /// Sequence level: juxtaposed postfix atoms.
    fn seq(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let mut parts = Vec::new();
        while !(input.is_empty()
            || input.peek(Token![;])
            || input.peek(Token![|])
            || input.peek(Token![-])
            || input.peek(Token![=>]))
        {
            parts.push(self.postfix(input)?);
        }
        if parts.is_empty() {
            return Err(input.error("expected an expression"));
        }
        Ok(if parts.len() == 1 {
            parts.pop().expect("one part")
        } else {
            let pos = parts.first().expect("nonempty").pos;
            Expr { pos, kind: ExprKind::Concat(parts) }
        })
    }

    fn postfix(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let mut atom = self.atom(input)?;
        loop {
            let kind = if input.peek(Token![*]) {
                input.parse::<Token![*]>()?;
                ExprKind::Star
            } else if input.peek(Token![+]) {
                input.parse::<Token![+]>()?;
                ExprKind::Plus
            } else if input.peek(Token![?]) {
                input.parse::<Token![?]>()?;
                ExprKind::Opt
            } else {
                return Ok(atom);
            };
            let pos = atom.pos;
            atom = Expr { pos, kind: kind(Box::new(atom)) };
        }
    }

    fn atom(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let span = input.span();
        if input.peek(syn::token::Bracket) {
            let inner;
            let group = syn::bracketed!(inner in input);
            let _ = group;
            let mut expr = self.class(&inner)?;
            expr.pos = self.spans.at(span);
            return Ok(expr);
        }
        if input.peek(syn::token::Paren) {
            let inner;
            syn::parenthesized!(inner in input);
            return self.top(&inner);
        }
        if input.peek(Ident) {
            let name: Ident = input.parse()?;
            // The name is kept: what it stands for is put in its place
            // where the lexer is lowered.
            if !self.lets.iter().any(|named| name == named.name) {
                return Err(syn::Error::new(name.span(), parso_dsl::lexer::unnamed(&name.to_string())));
            }
            return Ok(Expr { pos: self.spans.at(name.span()), kind: ExprKind::Named(name.to_string()) });
        }
        let lit: Lit = input.parse()?;
        match lit {
            // `"select"i`: in any case.
            Lit::Str(s) if s.suffix() == "i" => Ok(Expr { pos: self.spans.at(s.span()), kind: ExprKind::Fold(s.value()) }),
            Lit::Char(c) if c.suffix() == "i" => Ok(Expr { pos: self.spans.at(c.span()), kind: ExprKind::Fold(c.value().to_string()) }),
            Lit::Str(s) => Ok(Expr { pos: self.spans.at(s.span()), kind: ExprKind::Str(s.value()) }),
            Lit::Char(c) => Ok(Expr { pos: self.spans.at(c.span()), kind: ExprKind::Sym(c.value()) }),
            other => Err(syn::Error::new(other.span(), "expected a literal, class or group")),
        }
    }

    fn class(&mut self, input: ParseStream) -> syn::Result<Expr> {
        let span = input.span();
        let negated = if input.peek(Token![^]) {
            input.parse::<Token![^]>()?;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        while !input.is_empty() {
            let lo: Lit = input.parse()?;
            let Lit::Char(lo) = lo else {
                return Err(syn::Error::new(lo.span(), "classes contain character literals"));
            };
            let lo = lo.value();
            let hi = if input.peek(Token![..=]) {
                input.parse::<Token![..=]>()?;
                let hi: Lit = input.parse()?;
                let hi_span = hi.span();
                let Lit::Char(hi) = hi else {
                    return Err(syn::Error::new(hi_span, "range end must be a character"));
                };
                let hi = hi.value();
                if hi < lo {
                    return Err(syn::Error::new(hi_span, "range end precedes its start"));
                }
                hi
            } else if input.peek(Token![..]) {
                input.parse::<Token![..]>()?;
                let hi: Lit = input.parse()?;
                let Lit::Char(hi) = hi else {
                    return Err(syn::Error::new(hi.span(), "range end must be a character"));
                };
                let hi_span = hi.span();
                let hi = hi.value();
                if hi < lo {
                    return Err(syn::Error::new(hi_span, "range end precedes its start"));
                }
                hi
            } else {
                lo
            };
            ranges.push((lo, hi));
        }
        if ranges.is_empty() {
            return Err(syn::Error::new(span, "empty character class"));
        }
        Ok(Expr { pos: self.spans.at(span), kind: ExprKind::Class(ranges, negated) })
    }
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

/// The whitespace-skip emission: the plain table loop. Two guarded
/// kernel shapes were MEASURED OUT on real documents (the receipts in
/// BENCHMARKS.md): a per-gap call for the 2–6 byte indents loses to
/// the loop it replaces, and even one hoisted guard branch per gap —
/// the minimal possible guard — costs ~5% of lex, because the kernels
/// never engage on real gap shapes (json 0–1 bytes, xml 2–6: both
/// under every vector width). This is the survey's regime boundary
/// verbatim: the ws skip's win is architectural (classify-once, where
/// the skip stops existing), not a guarded kernel. `first_not_in_set`
/// stays in the scan stratum for that rung. Re-screened over shuffled layouts
/// with a head of 2 and 8 bytes before the kernel: `structural` loses on most real
/// documents, up to 60%.
fn ws_skip_code(
    _runtime: &TokenStream2,
    _ws_all_ascii: bool,
    pos: TokenStream2,
) -> TokenStream2 {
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
        return Ok(quote! { ::#ident::record });
    }
    match proc_macro_crate::crate_name("parso-record") {
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident })
        }
        // Its own tests and examples, which see it by its name.
        Ok(FoundCrate::Itself) => Ok(quote! { ::parso_record }),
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
    if !parsed.modes.is_empty()
        || parsed.thens.iter().any(|t| !matches!(t, Then::Stay))
    {
        return expand_moded_lexer(parsed, &runtime);
    }
    // Compile-time checking: the real construction checks, run on the
    // lowered expressions; and the kind ABI's cap, a kind being a byte
    // and 255 the none sentinel (FIRST_KIND/TK_END).
    // The checked lexer, built once: the construction checks run here,
    // and the same instance feeds the facts the scanner statics read.
    let parso_dsl::lexer::Plain { ws_chars, checked, .. } = match parsed.lowered.plain() {
        Ok(plain) => plain,
        Err(e) => return parsed.spans.error(&e).to_compile_error(),
    };
    let ws_out = *ws_chars.iter().min().expect("ws_chars is nonempty");
    // The ONE analysis: the canonical TokenFacts from the checked
    // lexer — both plans, the merged fallback tables, and the scanner
    // statics all read this instance. The grammar compiles a single
    // time at expansion (the merged automaton for inline emission when
    // it fit the state cap — the fallback becomes const tables and the
    // runtime engine is not built at all; otherwise the runtime
    // fallback stays).
    let facts = parso_core::facts::TokenFacts::analyze(&checked);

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
    let pull_ws_skip =
        ws_skip_code(&runtime, ws_all_ascii, quote! { *pos });
    let structural_ws_skip =
        ws_skip_code(&runtime, ws_all_ascii, quote! { i });

    // -----------------------------------------------------------------
    // The scanner: the mode's automaton printed as code, a token where
    // it ends pushed or returned. A lexer with no automaton of all its
    // tokens, past the cap of states, or with whitespace that is no set
    // of bytes, is lexed by its `IR`.
    let ir = parsed.lowered.ir().ok().and_then(::core::result::Result::ok);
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


    // -----------------------------------------------------------------
    // The scanner static: the first-kind dispatch table, baked from
    // the SAME analysis the plans and the fallback read (the grammar
    // compiled once, above). The alphabet layout is this emission's
    // business: 255 = the none sentinel (the gate caps kinds at 254).
    // (The interpreted per-token DFA statics are gone — rung (b) made
    // `scan_one` compiled; `scan_flat` stays in core as the
    // hand-written default.)
    let scanner_decls: Vec<TokenStream2> = {
        let mut decls = Vec::new();
        if let Some(facts) = &facts {
            // FIRST_KIND: smallest kind whose exact firsts contain b
            let mut table: Vec<u8> = vec![255u8; 256];
            for (kind, set) in facts.firsts.iter().enumerate() {
                for b in 0..=255u8 {
                    if set.contains(b) && table[b as usize] == 255 {
                        table[b as usize] = kind as u8;
                    }
                }
            }
            decls.push(quote! {
                #[doc(hidden)]
                pub const FIRST_KIND: [u8; 256] = [#(#table),*];
            });
        }
        decls
    };

    let dsl = dsl_const("lexer", &parso_dsl::print::lexer(&parsed.model));
    let ir = ir_static(&parsed.lowered, &runtime);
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
            #(#scanner_decls)*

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
                fn first_kind(b: u8) -> ::core::option::Option<u8> {
                    match FIRST_KIND[b as usize] {
                        255 => ::core::option::Option::None,
                        k => ::core::option::Option::Some(k),
                    }
                }
                fn is_ws(b: u8) -> bool {
                    WS[b as usize]
                }
                fn ws_bytes() -> &'static [u8] {
                    &WS_SET
                }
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
        let ws_skip = ws_table.iter().any(|ws| *ws).then(|| ws_skip_code(runtime, true, quote! { i }));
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

fn expand_moded_lexer(parsed: LexerInput, runtime: &TokenStream2) -> TokenStream2 {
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
    // Compile-time checking: the modes' names, a token in one mode only,
    // the kind ABI's cap, and the real construction checks.
    let moded = match parsed.lowered.moded() {
        Ok(moded) => moded,
        Err(e) => return parsed.spans.error(&e).to_compile_error(),
    };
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
        let code = parsed
            .lowered
            .ir()
            .ok()
            .and_then(::core::result::Result::ok)
            .and_then(|ir| moded_structural_code(&ir, &mode_thens, &transition_codes, runtime, budget));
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
    let ir = ir_static(&parsed.lowered, &runtime);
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

/// `left {`, `right name {`: a tier's opening, if one stands here.
fn peek_tier(input: ParseStream<'_>) -> Option<Assoc> {
    let fork = input.fork();
    let kw: Ident = fork.parse().ok()?;
    let assoc = match kw.to_string().as_str() {
        "left" => Assoc::Left,
        "right" => Assoc::Right,
        "none" => Assoc::None,
        _ => return None,
    };
    let _: Option<Ident> = fork.parse().ok()?;
    fork.peek(syn::token::Brace).then_some(assoc)
}

/// The productions of a rule's body or of a tier's: `seq = "label",`.
fn parse_alts(
    body: ParseStream<'_>,
    label_spans: &mut Vec<(String, proc_macro2::Span)>,
    spans: &mut Spans,
) -> syn::Result<Vec<Alt>> {
    // The string after `=` is the production's label, whatever a rule may say.
    let mut alts = Vec::new();
    while !body.is_empty() && peek_tier(body).is_none() {
        let at = body.span();
        let items = parse_seq(body, spans)?;
        // A rule's only production may go without a label.
        if !body.peek(Token![=]) && (body.is_empty() || body.peek(Token![,])) {
            if body.peek(Token![,]) {
                body.parse::<Token![,]>()?;
            }
            alts.push(Alt { items, label: String::new(), pos: spans.at(at) });
            continue;
        }
        body.parse::<Token![=]>()?;
        let prod: syn::LitStr = body.parse()?;
        if body.peek(Token![,]) {
            body.parse::<Token![,]>()?;
        }
        if !label_spans.iter().any(|(l, _)| *l == prod.value()) {
            label_spans.push((prod.value(), prod.span()));
        }
        alts.push(Alt { items, label: prod.value(), pos: spans.at(prod.span()) });
    }
    Ok(alts)
}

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

fn named(spans: &mut Spans, name: &Ident) -> Named {
    Named { name: name.to_string(), pos: spans.at(name.span()) }
}

fn parse_seq(input: ParseStream<'_>, spans: &mut Spans) -> syn::Result<Vec<SeqItem>> {
    let mut items = Vec::new();
    while !(input.is_empty()
        || input.peek(Token![=])
        || input.peek(Token![,])
        || input.peek(Token![|]))
    {
        // `name:item`: the next symbol, named. A keyword may name one.
        let field = if input.peek(Ident::peek_any) && input.peek2(Token![:]) && !input.peek2(Token![::]) {
            let name = input.call(Ident::parse_any)?;
            input.parse::<Token![:]>()?;
            Some(named(spans, &name))
        } else {
            None
        };
        let before = items.len();
        parse_one(input, spans, &mut items)?;
        if let Some(name) = field {
            if items.len() != before + 1 {
                return Err(syn::Error::new(spans.span(name.pos), format!("`{}:` names one symbol", name.name)));
            }
            let item = items.pop().expect("one");
            items.push(SeqItem::Named(name, Box::new(item)));
        }
    }
    Ok(items)
}

/// One symbol and its postfix onto `items`; a group of one alternative
/// with no postfix is its items.
fn parse_one(input: ParseStream<'_>, spans: &mut Spans, items: &mut Vec<SeqItem>) -> syn::Result<()> {
    {
        if input.is_empty() || input.peek(Token![=]) || input.peek(Token![,]) || input.peek(Token![|]) {
            return Err(input.error("expected a symbol"));
        }
        if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            items.push(SeqItem::Opt(parse_seq(&content, spans)?));
        } else if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            let mut alts: Vec<Choice> = vec![Choice::new(Vec::new())];
            while !content.is_empty() {
                if content.peek(Token![|]) {
                    content.parse::<Token![|]>()?;
                    alts.push(Choice::new(Vec::new()));
                    continue;
                }
                let mut inner = Vec::new();
                while !content.is_empty() && !content.peek(Token![|]) {
                    // `a = "label"`: the alternative's name in the group's enum.
                    if content.peek(Token![=]) {
                        content.parse::<Token![=]>()?;
                        let label: syn::LitStr = content.parse()?;
                        alts.last_mut().unwrap().label = Some(Named { name: label.value(), pos: spans.at(label.span()) });
                        continue;
                    }
                    // At `,` nothing more is a symbol: said, and not gone round for ever.
                    let part = parse_seq(&content, spans)?;
                    if part.is_empty() {
                        return Err(content.error("expected a symbol, `|` or `)`"));
                    }
                    inner.extend(part);
                }
                alts.last_mut().unwrap().items.extend(inner);
            }
            let labelled = alts.iter().any(|alt| alt.label.is_some());
            if input.peek(Token![*]) || input.peek(Token![+]) {
                let plus = input.peek(Token![+]);
                if plus {
                    input.parse::<Token![+]>()?;
                } else {
                    input.parse::<Token![*]>()?;
                }
                let mut all = alts;
                if all.len() > 1 || labelled {
                    return Err(syn::Error::new(
                        input.span(),
                        "repetition groups cannot contain `|`",
                    ));
                }
                items.push(SeqItem::Rep { items: all.remove(0).items, plus });
            } else if input.peek(Token![?]) {
                input.parse::<Token![?]>()?;
                items.push(SeqItem::Opt(if alts.len() > 1 || labelled {
                    vec![SeqItem::Group(alts)]
                } else {
                    alts.remove(0).items
                }));
            } else if alts.len() > 1 || labelled {
                items.push(SeqItem::Group(alts));
            } else {
                items.extend(alts.remove(0).items);
            }
        } else if spans.text && (input.peek(syn::LitChar) || input.peek(syn::LitStr)) {
            // A parser's rule says text as itself, in either quotes.
            let (text, span) = match input.parse::<Lit>()? {
                Lit::Str(s) if s.suffix() == "i" => return Err(syn::Error::new(s.span(), parso_dsl::lexer::FOLDED_IN_RULE)),
                Lit::Char(c) if c.suffix() == "i" => return Err(syn::Error::new(c.span(), parso_dsl::lexer::FOLDED_IN_RULE)),
                Lit::Str(s) => (s.value(), s.span()),
                Lit::Char(c) => (c.value().to_string(), c.span()),
                _ => unreachable!("peeked"),
            };
            items.push(postfix(input, SeqItem::Text(text, spans.at(span)))?);
        } else if input.peek(syn::LitChar) {
            let c: syn::LitChar = input.parse()?;
            items.push(postfix(input, SeqItem::Char(c.value()))?);
        } else if let Some((plus, trailing)) = peek_sep(input) {
            input.parse::<Ident>()?;
            let content;
            syn::parenthesized!(content in input);
            let item = parse_seq(&content, spans)?;
            if item.is_empty() {
                return Err(content.error("a separated list needs an item before the `,`"));
            }
            if !content.peek(Token![,]) {
                return Err(content.error("expected `,` and then the separator"));
            }
            content.parse::<Token![,]>()?;
            let sep = parse_seq(&content, spans)?;
            if sep.is_empty() {
                return Err(content.error(
                    "a separated list needs a separator; for none, write `x*` or `x+`",
                ));
            }
            if !content.is_empty() {
                return Err(content.error("expected `)` after the separator"));
            }
            items.push(SeqItem::Sep { item, sep, plus, trailing });
        } else {
            let id: Ident = input.parse()?;
            items.push(postfix(input, SeqItem::Ref(id.to_string(), spans.at(id.span())))?);
        }
    }
    Ok(())
}

/// `sep(`, `sep1(`, `sep_trailing(` or `sep1_trailing(` next: a
/// separated list, whether it needs an item, and whether a separator may
/// end it. A rule may still be called `sep`; only the call shape is taken.
fn peek_sep(input: ParseStream<'_>) -> Option<(bool, bool)> {
    let fork = input.fork();
    let id: Ident = fork.parse().ok()?;
    if !fork.peek(syn::token::Paren) {
        return None;
    }
    match id.to_string().as_str() {
        "sep" => Some((false, false)),
        "sep1" => Some((true, false)),
        "sep_trailing" => Some((false, true)),
        "sep1_trailing" => Some((true, true)),
        _ => None,
    }
}

/// One symbol with its postfix, if any: `x*`, `x+`, `x?`.
fn postfix(input: ParseStream<'_>, item: SeqItem) -> syn::Result<SeqItem> {
    if input.peek(Token![*]) {
        input.parse::<Token![*]>()?;
        Ok(SeqItem::Rep { items: vec![item], plus: false })
    } else if input.peek(Token![+]) {
        input.parse::<Token![+]>()?;
        Ok(SeqItem::Rep { items: vec![item], plus: true })
    } else if input.peek(Token![?]) {
        input.parse::<Token![?]>()?;
        Ok(SeqItem::Opt(vec![item]))
    } else {
        Ok(item)
    }
}

impl Parse for GrammarInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        GrammarInput::read(input, false, Spans::default())
    }
}

impl GrammarInput {
    /// `text`: the grammar is a parser's, and its rules may say text.
    /// Its spans are added to those of `spans`.
    fn read(input: ParseStream<'_>, text: bool, spans: Spans) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        let content;
        syn::braced!(content in input);
        let mut out = GrammarInput {
            name,
            tokens_path: None,
            start: None,
            labels: Vec::new(),
            token_labels: Vec::new(),
            terminals: Vec::new(),
            skips: Vec::new(),
            chooses: Vec::new(),
            ignores: Vec::new(),
            nesting: None,
            tables: false,
            ast: None,
            ast_spans: false,
            steps: None,
            reader: None,
            label_spans: Vec::new(),
            model: parso_dsl::grammar::Grammar {
                name: String::new(),
                pos: At(0),
                tokens: None,
                start: None,
                labels: Vec::new(),
                token_labels: Vec::new(),
                terminals: Vec::new(),
                ignores: Vec::new(),
                nesting: None,
                rules: Vec::new(),
                skips: Vec::new(),
                chooses: Vec::new(),
                tables: false,
                ast: false,
                ast_spans: false,
                steps: false,
                reader: false,
            },
            spans: Spans::default(),
            spelling: Vec::new(),
            known: None,
        };
        let mut spans = Spans { text, ..spans };
        let mut rules: Vec<Rule> = Vec::new();
        while !content.is_empty() {
            let kw: Ident = content.parse()?;
            match kw.to_string().as_str() {
                "tokens" => {
                    out.tokens_path = Some(content.parse()?);
                    content.parse::<Token![;]>()?;
                }
                "start" => {
                    out.start = Some(content.parse()?);
                    content.parse::<Token![;]>()?;
                }
                "label" => {
                    if content.peek(syn::LitChar) {
                        let c: syn::LitChar = content.parse()?;
                        content.parse::<Token![=]>()?;
                        let text: syn::LitStr = content.parse()?;
                        out.labels.push((c.value(), text.value()));
                    } else {
                        let id: Ident = content.parse()?;
                        content.parse::<Token![=]>()?;
                        let text: syn::LitStr = content.parse()?;
                        out.token_labels.push((id.to_string(), text.value()));
                    }
                    content.parse::<Token![;]>()?;
                }
                "rule" => {
                    let rule: Ident = content.parse()?;
                    let body;
                    syn::braced!(body in content);
                    // Tiers, loosest first, each `left { … }`, `right { … }`
                    // or `none { … }`, and after them the productions that
                    // are in none, which bind tightest. In a tier a
                    // production's own rule at its first or last place is
                    // the tier itself on the side its operators group to
                    // and the next tier on the other; anywhere else the
                    // rule is the whole of it.
                    let mut tiers: Vec<Tier> = Vec::new();
                    while let Some(assoc) = peek_tier(&body) {
                        let _: Ident = body.parse()?;
                        let name: Option<Ident> = body.parse()?;
                        let tier;
                        let brace = syn::braced!(tier in body);
                        let alts = parse_alts(&tier, &mut out.label_spans, &mut spans)?;
                        if alts.is_empty() || !tier.is_empty() {
                            return Err(syn::Error::new(brace.span.join(), "a tier is productions, at least one, and no tier"));
                        }
                        tiers.push(Tier { assoc, name: name.map(|name| named(&mut spans, &name)), alts });
                    }
                    let alts = parse_alts(&body, &mut out.label_spans, &mut spans)?;
                    if !body.is_empty() {
                        return Err(body.error("tiers stand before the productions that are in none"));
                    }
                    if alts.is_empty() {
                        let what = if tiers.is_empty() {
                            "a rule needs at least one alternative"
                        } else {
                            "after its tiers a rule needs the productions that are in none: what an operand is at its tightest"
                        };
                        return Err(syn::Error::new(rule.span(), what));
                    }
                    // What its tiers make of a rule is `parso-dsl`'s to say.
                    rules.push(Rule { name: rule.to_string(), pos: spans.at(rule.span()), tiers, alts });
                }
                "terminal" => {
                    let c: syn::LitChar = content.parse()?;
                    content.parse::<Token![=]>()?;
                    let id: Ident = content.parse()?;
                    content.parse::<Token![;]>()?;
                    out.terminals.push((c.value(), id));
                }
                "skip" => {
                    out.skips.push(content.parse()?);
                    content.parse::<Token![;]>()?;
                }
                "ast" => {
                    if out.ast.replace(kw.span()).is_some() {
                        return Err(syn::Error::new(kw.span(), "`ast` is declared twice"));
                    }
                    if content.peek(Ident) {
                        let word: Ident = content.parse()?;
                        if word != "spans" {
                            return Err(syn::Error::new(word.span(), "expected `;` or `spans`: `ast;` or `ast spans;`"));
                        }
                        out.ast_spans = true;
                    }
                    content.parse::<Token![;]>()?;
                }
                "steps" => {
                    if out.steps.replace(kw.span()).is_some() {
                        return Err(syn::Error::new(kw.span(), "`steps` is declared twice"));
                    }
                    content.parse::<Token![;]>()?;
                }
                "reader" => {
                    if out.reader.replace(kw.span()).is_some() {
                        return Err(syn::Error::new(kw.span(), "`reader` is declared twice"));
                    }
                    content.parse::<Token![;]>()?;
                }
                "tables" => {
                    out.tables = true;
                    content.parse::<Token![;]>()?;
                }
                "nesting" => {
                    let limit: syn::LitInt = content.parse()?;
                    out.nesting = Some(limit.base10_parse()?);
                    content.parse::<Token![;]>()?;
                }
                "ignore" => {
                    loop {
                        out.ignores.push(content.parse()?);
                        if content.parse::<Token![,]>().is_err() {
                            break;
                        }
                    }
                    content.parse::<Token![;]>()?;
                }
                "choose" => {
                    loop {
                        out.chooses.push(content.parse()?);
                        if content.parse::<Token![,]>().is_err() {
                            break;
                        }
                    }
                    content.parse::<Token![;]>()?;
                }
                other => {
                    return Err(syn::Error::new(
                        kw.span(),
                        format!(
                            "expected `tokens`, `start`, `label`, \
                             `terminal`, `skip`, `choose`, `ignore`, `nesting`, `tables`, `steps`, `reader`, `ast` or `rule`, got `{other}`"
                        ),
                    ));
                }
            }
        }
        let path = out.tokens_path.as_ref().map(|path| quote! { #path }.to_string().replace(' ', ""));
        out.model = parso_dsl::grammar::Grammar {
            name: out.name.to_string(),
            pos: spans.at(out.name.span()),
            tokens: path,
            start: out.start.as_ref().map(|start| named(&mut spans, start)),
            labels: out.labels.clone(),
            token_labels: out.token_labels.clone(),
            terminals: out.terminals.iter().map(|(c, id)| Terminal { exact: *c, token: named(&mut spans, id) }).collect(),
            ignores: out.ignores.iter().map(|id| named(&mut spans, id)).collect(),
            nesting: out.nesting,
            rules,
            skips: out.skips.iter().map(|id| named(&mut spans, id)).collect(),
            chooses: out.chooses.iter().map(|id| named(&mut spans, id)).collect(),
            tables: out.tables,
            ast: out.ast.is_some(),
            ast_spans: out.ast_spans,
            steps: out.steps.is_some(),
            reader: out.reader.is_some(),
        };
        out.spans = spans;
        Ok(out)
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

/// `parser!` on tokens, which a test can make.
fn parser_tokens(input: TokenStream2) -> TokenStream2 {
    if let Some(out) = file::expand(&input, file::Kind::Parser, parser_tokens) {
        return out;
    }
    // The one description, split by `parso-dsl`, is what a parser that
    // is taken expands from. One that is refused goes the other way,
    // by its tokens, which asks less of it: a half that does not read
    // leaves the other whole, and an editor its names.
    if let Some(taken) = parser_by_model(input.clone()) {
        return taken;
    }
    let lowered = match parser::lower(input) {
        Ok(l) => l,
        Err(e) => return e.to_compile_error(),
    };
    let mut lexer = if lowered.bytes {
        match (syn::parse2::<bytes::ByteLexerInput>(lowered.lexer.clone()), resolve_runtime()) {
            (Ok(parsed), Ok(runtime)) => bytes::expand(parsed, &runtime),
            (Err(e), _) | (_, Err(e)) => e.to_compile_error(),
        }
    } else {
        match syn::parse2::<LexerInput>(lowered.lexer.clone()) {
            Ok(parsed) => expand_lexer(parsed),
            Err(e) => e.to_compile_error(),
        }
    };
    let mut grammar = match syn::parse2::<GrammarInput>(lowered.grammar.clone()) {
        Ok(parsed) => expand_grammar(GrammarInput {
            spelling: lowered.spelling,
            known: Some(stub::lexer_tokens(lowered.lexer.clone())),
            ..parsed
        }),
        Err(e) => e.to_compile_error(),
    };
    // A refusal of either half keeps that half's names: see `stub`.
    let (lexer_refused, grammar_refused) = (stub::is_only_error(&lexer), stub::is_only_error(&grammar));
    if lexer_refused {
        lexer.extend(stub::lexer(lowered.lexer, resolve_runtime().ok()));
    }
    if grammar_refused {
        grammar.extend(stub::grammar(lowered.grammar));
    }
    parser::wrap(&lowered.vis, &lowered.name, lexer, grammar, !grammar_refused, lowered.reader, None)
}

/// `parser!` by its description: both halves read into one table of
/// spans, split by `parso_dsl::parser::split`, and each expanded as its
/// own macro expands it. `None` where anything is refused.
fn parser_by_model(input: TokenStream2) -> Option<TokenStream2> {
    use parso_dsl::parser::{Parser, Split, Tokens};
    use syn::parse::Parser as _;
    enum Source {
        Text(LexerSource),
        Bytes(bytes::ByteSource),
    }
    let halves = parser::halves(input).ok()?;
    let (lexer, rules) = halves.sources();
    let mut source = match halves.bytes {
        true => Source::Bytes((|input: ParseStream<'_>| bytes::ByteSource::read(input, Spans::default())).parse2(lexer).ok()?),
        false => Source::Text((|input: ParseStream<'_>| LexerSource::read(input, Spans::default())).parse2(lexer).ok()?),
    };
    let (tokens, spans) = match &mut source {
        Source::Text(source) => (Tokens::Text(source.model.clone()), std::mem::take(&mut source.spans)),
        Source::Bytes(source) => (Tokens::Bytes(source.model.clone()), std::mem::take(&mut source.spans)),
    };
    let mut grammar = (|input: ParseStream<'_>| GrammarInput::read(input, true, spans)).parse2(rules).ok()?;
    let written = Parser { tokens, grammar: parso_dsl::grammar::Grammar { name: halves.name.to_string(), ..grammar.model.clone() } };
    let Split { tokens, grammar: split, spelling } = parso_dsl::parser::split(&written).ok()?;
    let dsl = parso_dsl::print::parser(&written);

    // The grammar: what `split` made of it, said again for the emission.
    let here = Span::call_site();
    grammar.tokens_path = Some(syn::parse_quote!(token));
    grammar.ast = Some(here);
    grammar.ast_spans = true;
    grammar.reader = split.reader.then_some(here);
    grammar.terminals = split.terminals.iter().map(|t| (t.exact, grammar.spans.ident(&t.token.name, t.token.pos))).collect();
    grammar.labels = split.labels.clone();
    grammar.token_labels = split.token_labels.clone();
    // A comment's tokens, which `split` ignores beside those written.
    grammar.ignores = split.ignores.iter().map(|named| grammar.spans.ident(&named.name, named.pos)).collect();
    grammar.spelling = spelling;
    grammar.known = Some(match &tokens {
        Tokens::Text(lexer) => {
            let made = parso_dsl::lexer::Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            lexer.tokens.iter().chain(lexer.modes.iter().flat_map(|mode| &mode.tokens)).map(|token| token.name.clone()).chain(made).collect()
        }
        Tokens::Bytes(lexer) => lexer.tokens.iter().map(|token| token.name.clone()).chain(lexer.end.iter().map(|end| end.name.clone())).collect(),
    });
    let reader = split.reader;
    grammar.model = split;
    let spans = grammar.spans.clone();

    let lexer = match (source, tokens) {
        (Source::Text(source), Tokens::Text(model)) => expand_lexer(LexerSource { model, spans, ..source }.input().ok()?),
        (Source::Bytes(source), Tokens::Bytes(model)) => {
            bytes::expand(bytes::ByteSource { model, spans, ..source }.input().ok()?, &resolve_runtime().ok()?)
        }
        _ => unreachable!("a lexer is split to one of its kind"),
    };
    let dsl_path = handle::resolve_dsl();
    let (grammar, tables) = handle::keeping(dsl_path.is_some(), || expand_grammar(grammar));
    if stub::is_only_error(&lexer) || stub::is_only_error(&grammar) {
        return None;
    }
    // `handle()`, where the crate sees `parso::dsl` and the grammar has
    // its tables: a lexer of text by its `IR`, which one has where a
    // handle can be had of it at all.
    let ir = !halves.bytes && handle::has_ir(&lexer);
    let handle = match (dsl_path, tables) {
        (Some(path), Some(tables)) if halves.bytes || ir => handle::emit(&path, &tables, ir),
        _ => TokenStream2::new(),
    };
    Some(parser::wrap(&halves.vis, &halves.name, lexer, quote! { #grammar #handle }, true, reader, Some(&dsl)))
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
    let row_code = rows.iter().map(|(node, nt, prod, syms)| {
        // node == nt by construction (see the vocabulary note)
        let _ = node;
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
    let (bridge_tables, bridge_markers): (
        Vec<TokenStream2>,
        Vec<TokenStream2>,
    ) = if strict_bridge {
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
        // The terminals are asked of the lexer with the rest.
        let markers = Vec::new();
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
        (tables, markers)
    } else {
        (Vec::new(), Vec::new())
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
            let exact_ids = &parsed.terminals;
            let kind_of = |t: &parso_core::lr::ExpectedTerm<char, &str>| {
                let id = match t {
                    parso_core::lr::ExpectedTerm::Exact(c) => {
                        let (_, id) = exact_ids
                            .iter()
                            .find(|(x, _)| x == c)
                            .expect("strict: every exact terminal is declared");
                        id.to_string()
                    }
                    parso_core::lr::ExpectedTerm::Payload(p) => p.to_string(),
                    parso_core::lr::ExpectedTerm::Eof => {
                        unreachable!("the end of input has no kind")
                    }
                };
                token_kind(&id, token_span(&id))
            };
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
        let exact_ids = &parsed.terminals;
        let kind_of = |t: &parso_core::lr::ExpectedTerm<char, &str>| {
            let id = match t {
                parso_core::lr::ExpectedTerm::Exact(c) => exact_ids
                    .iter()
                    .find(|(x, _)| x == c)
                    .expect("strict: every exact terminal is declared")
                    .1
                    .to_string(),
                parso_core::lr::ExpectedTerm::Payload(p) => p.to_string(),
                parso_core::lr::ExpectedTerm::Eof => unreachable!("the end of input has no kind"),
            };
            token_kind(&id, token_span(&id))
        };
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
                let exact_ids = &parsed.terminals;
                let kind_of = |t: &parso_core::lr::ExpectedTerm<char, &str>| {
                    let id = match t {
                        parso_core::lr::ExpectedTerm::Exact(c) => exact_ids
                            .iter()
                            .find(|(x, _)| x == c)
                            .expect("strict: every exact terminal is declared")
                            .1
                            .to_string(),
                        parso_core::lr::ExpectedTerm::Payload(p) => p.to_string(),
                        parso_core::lr::ExpectedTerm::Eof => unreachable!("the end of input has no kind"),
                    };
                    token_kind(&id, token_span(&id))
                };
                descent_tier.extend(descent::kind_consts(&plan, &kind_of));
            }
            let tokens = parsed.tokens_path.as_ref().expect("the direct tier has `tokens`");
            let rule_spans: Vec<(String, proc_macro2::Span)> =
                lowered.rules.iter().map(|(rule, pos, _)| (rule.clone(), parsed.spans.span(*pos))).collect();
            let spans = ast::NameSpans { rules: &rule_spans, labels: &parsed.label_spans, fields: &lowered.fields };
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

            #(#bridge_markers)*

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
mod grammar_tests {
    use super::*;
    use quote::quote;

    fn expand(src: proc_macro2::TokenStream) -> String {
        let parsed: GrammarInput = syn::parse2(src).expect("parses");
        expand_grammar(parsed).to_string()
    }

    /// The ambiguity stance: an LR-declined, genuinely ambiguous
    /// grammar is a COMPILE ERROR naming a witness string (the
    /// original's `ContextFreeCtorAmbiguous`, wired into the DSL).
    /// The dangling-else shape — `s ::= 'x' | 'x' 'e' | if ...` in
    /// its minimal form: two derivations of `a` below.
    #[test]
    fn ambiguous_grammar_is_a_compile_error() {
        // s ::= s s | 'a' — the minimal ambiguous shape: "a a a"
        // splits two ways.
        let out = expand(quote! {
            Amb {
                start s;
                rule s { s s = "more", 'a' = "one" }
            }
        });
        assert!(
            out.contains("the grammar is ambiguous"),
            "got: {out}"
        );
        assert!(out.contains("'a'"), "the witness names its tokens: {out}");
    }

    /// A grammar whose start derives nothing is rejected at
    /// construction too (the original's `ContextFreeCtorEmptyLang`).
    #[test]
    fn empty_language_is_a_compile_error() {
        let out = expand(quote! {
            Empty {
                start s;
                rule s { 'a' s = "more" }
            }
        });
        assert!(
            out.contains("derives no terminal string"),
            "got: {out}"
        );
    }

    // ---- the scanner↔parser bridge (C1): the terminal gates -----

    #[test]
    fn terminal_declarations_emit_the_bridge() {
        let out = expand(quote! {
            Tk {
                tokens lex;
                start s;
                terminal 'a' = A;
                rule s { 'a' P = "one" }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        // each token asked of the lexer once, by its `IsToken`
        assert_eq!(out.matches("const __TOKEN_A").count(), 1, "{out}");
        assert_eq!(out.matches("const __TOKEN_P").count(), 1, "{out}");
        assert!(out.contains("use lex :: IsToken as __IsToken"), "{out}");
        // the parallel tables, payload-first-use then exacts
        assert!(out.contains("TERMINALS"), "{out}");
        assert!(out.contains("TERMINAL_KINDS"), "{out}");
        assert!(out.contains("Term :: Payload (\"P\")"), "{out}");
        assert!(out.contains("Term :: Exact ('a')"), "{out}");
    }

    /// Presence-gated discipline: a `tokens` grammar with UNDECLARED
    /// exact chars and zero declarations still expands (payload
    /// markers only) — the compat-preserving pin that keeps
    /// not-yet-migrated formats (parso-xml, pure-CFG test grammars)
    /// green; migration adds declarations and inherits the checks.
    #[test]
    fn undeclared_grammars_still_expand() {
        let out = expand(quote! {
            Legacy {
                tokens lex;
                start s;
                rule s { 'x' = "one" }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(
            !out.contains("TERMINALS"),
            "no declarations, no bridge tables: {out}"
        );
    }

    #[test]
    fn undeclared_exact_terminal_is_a_compile_error() {
        let out = expand(quote! {
            Gap {
                tokens lex;
                start s;
                terminal 'a' = A;
                rule s { 'a' 'b' = "two" }
            }
        });
        assert!(
            out.contains("the grammar uses 'b' but no") && out.contains("declare every exact terminal"),
            "{out}"
        );
    }

    #[test]
    fn declared_but_unused_terminal_is_a_compile_error() {
        let out = expand(quote! {
            Dead {
                tokens lex;
                start s;
                terminal 'a' = A;
                terminal 'b' = B;
                rule s { 'a' = "one" }
            }
        });
        assert!(
            out.contains("dead vocabulary") && out.contains("'b'"),
            "{out}"
        );
    }

    #[test]
    fn duplicate_terminal_char_and_variant_error() {
        let out = expand(quote! {
            Dup1 {
                tokens lex;
                start s;
                terminal 'a' = A;
                terminal 'a' = B;
                rule s { 'a' = "one" }
            }
        });
        assert!(
            out.contains("terminal 'a' is declared twice"),
            "{out}"
        );
        let out = expand(quote! {
            Dup2 {
                tokens lex;
                start s;
                terminal 'a' = A;
                terminal 'b' = A;
                rule s { 'a' 'b' = "two" }
            }
        });
        assert!(
            out.contains("`A` backs two terminals"),
            "{out}"
        );
    }

    #[test]
    fn terminal_naming_a_rule_is_rejected() {
        let out = expand(quote! {
            NotTok {
                tokens lex;
                start s;
                terminal 'a' = s;
                rule s { 'a' = "one" }
            }
        });
        assert!(
            out.contains("`s` is a rule, not a lexer token"),
            "{out}"
        );
    }

    #[test]
    fn terminal_declarations_need_tokens_path() {
        let out = expand(quote! {
            NoPath {
                start s;
                terminal 'a' = A;
                rule s { 'a' = "one" }
            }
        });
        assert!(
            out.contains("need a `tokens <module>;` path"),
            "{out}"
        );
    }

    #[test]
    fn a_variant_cannot_be_exact_and_payload() {
        // A is used BARE (payload) and declared exact — one token
        // cannot be both halves of the bridge.
        let out = expand(quote! {
            Both {
                tokens lex;
                start s;
                terminal 'a' = A;
                rule s { 'a' A = "two" }
            }
        });
        assert!(
            out.contains("cannot be both an exact terminal and a payload"),
            "{out}"
        );
    }
}

#[cfg(test)]
mod rejection_tests {
    use super::*;
    use quote::quote;

    fn expand(src: proc_macro2::TokenStream) -> String {
        let parsed: GrammarInput = syn::parse2(src).expect("parses");
        expand_grammar(parsed).to_string()
    }

    /// The grammar of Safin's post, which the old budgeted check waved
    /// through as `SeemsUnambiguous`. `:` is `::`, `>` is `==>`, `!` is
    /// `!!`.
    #[test]
    fn the_posts_grammar_is_rejected_with_its_witness() {
        let out = expand(quote! {
            pts {
                start t0;
                rule t0 {
                    t1 = "up",
                    '!' Id ':' t0 '.' t0 = "pi",
                }
                rule t1 {
                    t2 = "up",
                    t2 '>' t1 = "imp",
                }
                rule t2 { t3 = "up", }
                rule t3 {
                    t4 = "up",
                    t4 ':' t0 = "ann",
                    '%' Id ':' t0 '.' t3 = "lam",
                }
                rule t4 { t999 = "up", }
                rule t999 {
                    t1000 = "up",
                    t999 t1000 = "app",
                }
                rule t1000 {
                    Id = "id",
                    '(' t0 ')' = "par",
                }
            }
        });
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("ambiguous"), "{out}");
        assert!(out.contains("Id ':' Id '>' Id"), "{out}");
    }

    #[test]
    fn the_fixed_grammar_is_accepted() {
        let out = expand(quote! {
            pts {
                start t3;
                rule t3 {
                    t1000 = "up",
                    t1000 ':' t3 = "ann",
                }
                rule t1000 { Id = "id", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
    }

    fn refusal(src: proc_macro2::TokenStream) -> String {
        match syn::parse2::<GrammarInput>(src) {
            Ok(_) => panic!("parses"),
            Err(e) => e.to_string(),
        }
    }

    /// A separated list says what it is missing.
    #[test]
    fn malformed_separated_lists_are_refused_by_name() {
        let e = refusal(quote! { g { start s; rule s { sep(, ';') = "s", } } });
        assert!(e.contains("needs an item"), "{e}");
        let e = refusal(quote! { g { start s; rule s { sep(Id) = "s", } } });
        assert!(e.contains("then the separator"), "{e}");
        let e = refusal(quote! { g { start s; rule s { sep1(Id, ) = "s", } } });
        assert!(e.contains("needs a separator"), "{e}");
        let e = refusal(quote! { g { start s; rule s { sep(Id, ';', Id) = "s", } } });
        assert!(e.contains("after the separator"), "{e}");
    }

    /// A rule can still be called `sep`: only the call shape is the list.
    #[test]
    fn a_rule_named_sep_is_still_a_rule() {
        let out = expand(quote! {
            g {
                start s;
                rule s { sep ';' sep = "two", }
                rule sep { Id = "id", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
    }

    /// A list of things that can be empty has two readings of nothing,
    /// and sugar doesn't hide that from the proof.
    #[test]
    fn a_star_over_an_optional_is_still_ambiguous() {
        let out = expand(quote! {
            g {
                start s;
                rule s { ( Id? )* = "s", }
            }
        });
        assert!(out.contains("compile_error"), "{out}");
    }

    /// `skip` is refused where one token doesn't decide the rule, and the
    /// refusal carries the plan's own reason.
    #[test]
    fn skip_is_refused_with_the_conflict() {
        let out = expand(quote! {
            g {
                tokens toks;
                start e;
                terminal '+' = Plus;
                skip e;
                rule e { e '+' Id = "add", Id = "id", }
            }
        });
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("not decided by one token"), "{out}");
        assert!(out.contains("begins with itself"), "{out}");
    }

    /// It reads lexer kinds, so it needs the bridge; and it names a rule,
    /// once.
    #[test]
    fn skip_needs_the_bridge_and_a_rule() {
        let out = expand(quote! { g { start e; skip e; rule e { Id = "id", } } });
        assert!(out.contains("needs `tokens`"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; skip f; rule e { Id '+' = "id", } }
        });
        assert!(out.contains("no such rule"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; skip e; skip e; rule e { Id '+' = "id", } }
        });
        assert!(out.contains("declared twice"), "{out}");
    }

    /// `choose` is held to what `skip` is: a rule one token decides, named
    /// once, in a grammar with the bridge. It takes several rules at once
    /// and emits the choice, the set and the words for each.
    #[test]
    fn choose_is_refused_as_skip_is_and_emits_three_functions() {
        let out = expand(quote! { g { start e; choose e; rule e { Id = "id", } } });
        assert!(out.contains("needs `tokens`"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; choose e, f; rule e { Id '+' = "id", } }
        });
        assert!(out.contains("`choose f`: no such rule"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; choose e, e; rule e { Id '+' = "id", } }
        });
        assert!(out.contains("declared twice"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; choose e; rule e { e '+' Id = "add", Id = "id", } }
        });
        assert!(out.contains("not decided by one token"), "{out}");
        // A rule may be skipped and chosen both; that is not a repeat.
        let out = expand(quote! {
            g {
                tokens toks; start e; terminal '+' = Plus;
                skip e; choose e, t; label t = "a tail";
                rule e { Id t = "e", }
                rule t { = "none", '+' Id t = "more", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for name in ["choose_e", "choose_e_expected", "choose_e_expected_text", "choose_t", "skip_e"] {
            assert!(out.contains(&format!("fn {name} ")), "{name} in {out}");
        }
        assert!(out.contains("\"a tail\""), "{out}");
    }

    /// `steps` needs the bridge as `skip` does, every rule decided by one
    /// token and not only the ones named, and is said once. What it emits:
    /// a position per place inside a production, an entry and a choice per
    /// rule, sugar included, with the method each place has.
    #[test]
    fn steps_is_refused_by_name_and_emits_a_type_per_position() {
        let out = expand(quote! { g { start e; steps; rule e { Id = "id", } } });
        assert!(out.contains("needs `tokens`"), "{out}");
        let e = refusal(quote! { g { tokens toks; start e; steps; steps; rule e { Id = "id", } } });
        assert!(e.contains("`steps` is declared twice"), "{e}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '+' = Plus; steps; rule e { e '+' Id = "add", Id = "id", } }
        });
        assert!(out.contains("`steps` needs every rule decided by one token"), "{out}");
        assert!(out.contains("not decided by one token"), "{out}");
        let out = expand(quote! {
            g {
                tokens toks; start e; terminal '+' = Plus; terminal ',' = Comma;
                terminal '(' = Open; terminal ')' = Close;
                steps; label t = "a tail";
                rule e { Id t = "e", '(' sep(e, ',') ')' = "list", }
                rule t { = "none", '+' Id t = "more", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("pub mod steps"), "{out}");
        let has = |ty: &str| out.contains(&format!("pub struct {ty} < K >")) || out.contains(&format!("pub enum {ty} < K >"));
        for ty in [
            "Enter_e", "Choice_e", "At_e_e_0", "At_e_e_1", "At_e_list_0", "At_e_list_1", "At_e_list_2",
            "Enter_t", "Choice_t", "At_t_more_0",
            "Enter_e_sep1", "Choice_e_sep1", "At_e_sep1_some_0", "At_e_sep1_some_1",
            "Enter_e_tail1", "At_e_tail1_more_0",
        ] {
            assert!(has(ty), "{ty} in {out}");
        }
        // Places with the same symbols left to read are one type, the first
        // by rule: after its comma a tail is where the list began, and
        // after its `+` a `t` is where `e` began.
        for ty in ["At_e_tail1_more_1", "At_e_tail1_more_2", "At_t_more_1", "At_t_more_2"] {
            assert!(!has(ty), "{ty} in {out}");
        }
        assert!(out.contains("-> :: core :: result :: Result < At_e_sep1_some_0 < K > , & 'static Refused >"), "{out}");
        assert!(out.contains("-> :: core :: result :: Result < At_e_e_0 < K > , & 'static Refused >"), "{out}");
        assert!(out.contains("more (At_e_tail1_more_0 < K >) ,"), "{out}");
        // An empty production has no position: its variant is what is owed.
        assert!(out.contains("none (K) ,"), "{out}");
        assert!(!out.contains("At_t_none"), "{out}");
        for f in ["begin", "begin_e", "begin_t", "begin_e_sep1"] {
            assert!(out.contains(&format!("pub fn {f} ()")), "{f} in {out}");
        }
        // A payload token is handed over, an exact one is only read; a rule
        // in last position passes on what is owed, one in the middle the
        // position after it.
        assert!(out.contains("-> :: core :: result :: Result < (:: parso_core :: __private :: source :: Tok , At_e_e_1 < K >) , & 'static Refused >"), "{out}");
        assert!(out.contains("-> :: core :: result :: Result < At_e_list_1 < K > , & 'static Refused >"), "{out}");
        assert!(out.contains("pub fn enter (self) -> Enter_t < K >"), "{out}");
        assert!(out.contains("pub fn enter (self) -> Enter_e_sep1 < At_e_list_2 < K > >"), "{out}");
        assert!(out.contains("pub fn delegated (self) -> At_e_list_2 < K >"), "{out}");
        assert!(out.contains("words : \"a tail\""), "{out}");
        // A pulled token and the step that accepts it; a rule with one
        // production entered without a look; nothing-or-one-thing told
        // apart in one compare, only where a rule is that; the value
        // handed back for `Root`.
        assert!(out.contains("pub struct Held (:: parso_core :: __private :: source :: Tok) ;"), "{out}");
        assert!(out.contains("pub fn pull < S : :: parso_core :: __private :: source :: Toks > (cur : & mut S) -> Held"), "{out}");
        assert!(out.contains("pub fn accept (self , held : Held ,)"), "{out}");
        assert!(out.contains("pub fn unless_empty (self , kind : u8) -> Choice_t < K >"), "{out}");
        // `t` and the two rules the list lowers to are nothing or one
        // thing; `e` is two things and no rule here has one production.
        assert_eq!(out.matches("pub fn unless_empty").count(), 3, "{out}");
        assert_eq!(out.matches("pub fn only (self)").count(), 0, "{out}");
        assert!(out.contains("pub fn give < T > (self , value : T) -> T"), "{out}");
        assert!(!out.contains("whole_"), "{out}");
        // A reader called again can say it is back where a rule was read
        // up to: after the list in `'(' sep(e, ',') ')'`, after `Id t`'s
        // `Id` nowhere, that being a token.
        assert!(out.contains("impl At_e_list_2 < Root > {"), "{out}");
        assert!(!out.contains("impl At_e_e_1 < Root > {"), "{out}");
        assert_eq!(out.matches("pub fn resumed () -> Self").count(), 2, "{out}");
    }

    /// `ast` goes where the direct LR tier goes and says so elsewhere, and
    /// refuses what it would have to lose or couldn't name.
    #[test]
    fn ast_is_refused_by_name() {
        let out = expand(quote! { g { start e; ast; rule e { Id = "id", } } });
        assert!(out.contains("`ast` folds the tape of the direct LR tier"), "{out}");
        let e = refusal(quote! { g { start e; ast; ast; rule e { Id = "id", } } });
        assert!(e.contains("`ast` is declared twice"), "{e}");
        // A separator with text in it has nowhere to go in a `Vec` of items.
        let out = expand(quote! {
            g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' sep(Id, Op) = "list", } }
        });
        assert!(out.contains("has a separator that carries text or a rule"), "{out}");
        // Two rules, one type name; two productions, one variant name.
        let out = expand(quote! {
            g { tokens toks; start a_b; terminal '(' = Open; ast; rule a_b { '(' aB = "x", } rule aB { Id = "y", } }
        });
        assert!(out.contains("would both be the type `AB`"), "{out}");
        let out = expand(quote! {
            g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' = "a_b", Id = "aB", } }
        });
        assert!(out.contains("would both be the variant `AB`"), "{out}");
    }

    /// What it emits: an enum per rule, a group's enum, and the three
    /// functions, with a box only where a rule holds itself.
    #[test]
    fn ast_emits_types_and_the_fold() {
        let out = expand(quote! {
            g {
                tokens toks; start e; terminal '(' = Open; terminal ')' = Close; terminal ',' = Comma;
                terminal '+' = Plus; terminal '-' = Minus;
                ast;
                rule e { '(' sep(e, ',') ')' = "list", ( Id | '+' e ) = "leaf", '-' Id? = "opt", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for want in [
            "pub mod ast",
            "pub enum E < 'i >",
            "List (:: std :: vec :: Vec < E < 'i > >)",
            "pub enum EGroup",
            "Alt1 (:: std :: boxed :: Box < E < 'i > >)",
            ":: core :: option :: Option < & 'i Text >",
            // The text is what the lexer reads, `str` here by its module.
            "pub type Text = toks :: Text ;",
            "pub fn fold < 'i >",
            "pub fn parse_tokens < 'i >",
            "pub fn leaves < 'i >",
        ] {
            assert!(out.contains(want), "{want} in {out}");
        }
        // One token decides this grammar, so the tree is built in one
        // pass: the walk, the two-pass parse kept beside it, and a method
        // per production that the walk and the fold both call.
        for want in [
            "fn __parso_ast_descend",
            "pub fn parse_tokens_by_tape < 'i >",
            "pub (super) struct Build < 'i , 's >",
            "b . r1 (s . at as u32) ;",
            "=> b . r1 (red . end) ,",
            "const __PARSO_DESCENT_KIND_0 : u8",
        ] {
            assert!(out.contains(want), "{want} in {out}");
        }
        assert_eq!(out.matches("const __PARSO_DESCENT_KIND_0 : u8").count(), 1, "{out}");
        // With `skip` beside it the kinds are named once, by whichever.
        let out = expand(quote! {
            g {
                tokens toks; start e; terminal '(' = Open; terminal ')' = Close;
                ast; skip e;
                rule e { '(' e ')' = "paren", Id = "id", }
            }
        });
        assert!(!out.contains("compile_error") && out.contains("fn __parso_ast_descend"), "{out}");
        assert_eq!(out.matches("const __PARSO_DESCENT_KIND_0 : u8").count(), 1, "{out}");
        // Left recursion is the tables' alone: the fold, and no walk.
        let out = expand(quote! {
            g {
                tokens toks; start e; terminal '+' = Plus;
                ast;
                rule e { e '+' Id = "add", Id = "one", }
            }
        });
        assert!(!out.contains("compile_error") && out.contains("pub fn fold < 'i >"), "{out}");
        assert!(!out.contains("__parso_ast_descend") && !out.contains("parse_tokens_by_tape"), "{out}");
        assert!(out.contains("=> b . r1 (red . end) ,"), "{out}");
    }

    /// A rule below a conflict is still skippable: predictive is per rule.
    #[test]
    fn skip_is_emitted_below_a_conflict() {
        let out = expand(quote! {
            g {
                tokens toks;
                start e;
                terminal '+' = Plus;
                terminal '(' = Open;
                terminal ')' = Close;
                skip atom;
                rule e { e '+' atom = "add", atom = "one", }
                rule atom { Id = "id", '(' Id ')' = "paren", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("fn skip_atom"), "{out}");
        // Each exact terminal's text, from its token's spelling.
        assert!(out.contains("pub mod spelling"), "{out}");
        assert!(out.contains("pub const Plus : & lexed :: Text = {"), "{out}");
        assert!(out.contains("toks :: S_Plus"), "{out}");
    }

    /// Past LR(1): the proof accepts what the tables cannot.
    #[test]
    fn an_lr2_grammar_is_accepted() {
        let out = expand(quote! {
            two {
                start s;
                rule s {
                    a 'x' 'y' = "left",
                    b 'x' 'z' = "right",
                }
                rule a { 'q' = "q", }
                rule b { 'q' = "q", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
    }

    /// No proof and no witness is still a rejection: it names the
    /// conflict and says the clean search proves nothing.
    #[test]
    fn an_unprovable_grammar_is_rejected_with_its_conflict() {
        let out = expand(quote! {
            pal {
                start s;
                rule s {
                    'a' s 'a' = "aa",
                    'b' s 'b' = "bb",
                    'a' = "a",
                    'b' = "b",
                    = "empty",
                }
            }
        });
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("cannot prove"), "{out}");
        assert!(out.contains("•"), "{out}");
        assert!(out.contains("not a proof"), "{out}");
    }

    #[test]
    fn an_empty_language_is_rejected() {
        let out = expand(quote! {
            none {
                start s;
                rule s { 'a' s = "more", }
            }
        });
        assert!(out.contains("empty language"), "{out}");
    }
}

#[cfg(test)]
mod lexer_tests {
    use super::*;
    use quote::quote;

    fn expand(src: proc_macro2::TokenStream) -> String {
        let parsed: LexerInput = syn::parse2(src).expect("parses");
        expand_lexer(parsed).to_string()
    }

    /// A refusal names the tokens it is about, not their numbers.
    #[test]
    fn a_refused_lexer_names_its_tokens() {
        let keyword = expand(quote! { Bad { ws = [' ']; Let = "let"; Num = ['0'..='9']+; Id = ['a'..='z']+; } });
        assert!(keyword.contains("fails construction: tokens `Let` and `Id` both match some text"), "{keyword}");
        let spaced = expand(quote! { Bad { ws = [' ']; A = "a"; B = "a" ' ' "b"; } });
        assert!(spaced.contains("token `A` with whitespace after it can be read as the start of token `B`"), "{spaced}");
        let blank = expand(quote! { Bad { ws = [' ']; A = ' ' "a"; } });
        assert!(blank.contains("token `A` and whitespace can each be read as the start of the other"), "{blank}");
    }

    /// The named kind ABI: one const per variant in declaration
    /// order, the count, the enum's inverse, and the runtime lexer
    /// fn — all from the same parsed rules.
    #[test]
    fn the_kind_abi_is_emitted() {
        let out = expand(quote! {
            Small {
                ws = [' '];
                A = "a";
                B = 'b' 'b';
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("K_A"), "{out}");
        assert!(out.contains("K_B"), "{out}");
        assert!(out.contains("KIND_COUNT"), "{out}");
        assert!(out.contains("kind_index"), "{out}");
        assert!(out.contains("pub fn lexer"), "{out}");
    }

    #[test]
    fn modes_emit_the_same_kind_abi_over_the_runtime_engine() {
        let out = expand(quote! {
            Nested {
                ws = [' '];
                Word = ['a'..='z']+;
                Open = "(" => push inner;
                mode inner {
                    Text = ['a'..='z']+;
                    Close = ")" => pop;
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for item in ["K_Word", "K_Close", "KIND_COUNT", "kind_index", "__token_Close"] {
            assert!(out.contains(item), "{item}: {out}");
        }
        assert!(out.contains("ModedLexer"), "{out}");
        assert!(!out.contains("Scanner"), "{out}");
    }

    #[test]
    fn a_plain_lexer_stays_on_the_plain_path() {
        let out = expand(quote! { Small { ws = [' ']; A = "a"; } });
        assert!(!out.contains("ModedLexer"), "{out}");
        assert!(out.contains("Scanner"), "{out}");
    }

    #[test]
    fn a_token_may_still_be_called_mode() {
        let out = expand(quote! { Small { ws = [' ']; mode = "a"; } });
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("K_mode"), "{out}");
    }

    #[test]
    fn mode_mistakes_are_named() {
        let unknown = expand(quote! {
            Bad { ws = [' ']; A = "a" => push nowhere; }
        });
        assert!(unknown.contains("no mode is named"), "{unknown}");

        let twice = expand(quote! {
            Bad {
                ws = [' '];
                A = "a" => push x;
                mode x { B = "b" => pop; }
                mode x { C = "c" => pop; }
            }
        });
        assert!(twice.contains("declared twice"), "{twice}");

        let shadow = expand(quote! {
            Bad {
                ws = [' '];
                A = "a" => push main;
                mode main { B = "b" => pop; }
            }
        });
        assert!(shadow.contains("declared twice"), "{shadow}");

        let shared = expand(quote! {
            Bad {
                ws = [' '];
                A = "a" => push x;
                mode x { A = "b" => pop; }
            }
        });
        assert!(shared.contains("exactly one mode"), "{shared}");

        let overlap = expand(quote! {
            Bad {
                ws = [' '];
                A = "a" => push x;
                mode x { B = "b" => pop; C = "b"; }
            }
        });
        assert!(overlap.contains("fails construction"), "{overlap}");
        assert!(overlap.contains("in mode 1"), "{overlap}");

        let bad_word = syn::parse2::<LexerInput>(quote! {
            Bad { ws = [' ']; A = "a" => jump x; }
        });
        assert!(bad_word.is_err());
    }

    /// A kind is a byte and 255 is the none sentinel (FIRST_KIND/
    /// TK_END) — the cap is a named error here, not a const-overflow
    /// at the host crate.
    #[test]
    fn the_kind_cap_is_a_named_error() {
        let mut decls = Vec::new();
        for i in 0..255 {
            let n = format_ident!("T{i}");
            let lit = format!("t{i} ");
            decls.push(quote! { #n = #lit; });
        }
        let out = expand(quote! {
            Big {
                ws = [' '];
                #(#decls)*
            }
        });
        assert!(out.contains("at most 254 tokens"), "{out}");
    }
}

#[cfg(test)]
mod plan_attr_tests {
    use super::*;
    use quote::quote;

    fn expand(src: TokenStream2) -> String {
        expand_lexer(syn::parse2::<LexerInput>(src).expect("parses")).to_string()
    }

    /// A token that is one literal has its spelling as a const, for a
    /// writer; one with a class or a repetition in it has none, with
    /// modes as without, and a grammar gives each exact terminal its
    /// token's.
    #[test]
    fn a_literal_token_has_a_spelling() {
        let out = expand(quote! { T { ws = [' ']; Id = ['a'..='z']+; Open = '('; Arrow = "->"; Sign = '+' | '-'; } });
        assert!(out.contains("pub const S_Open : & str = \"(\" ;"), "{out}");
        assert!(out.contains("pub const S_Arrow : & str = \"->\" ;"), "{out}");
        assert!(!out.contains("const S_Id") && !out.contains("const S_Sign"), "{out}");
        let out = expand(quote! {
            T { ws = [' ']; Open = '<' => push tag; mode tag { ws = [' ']; Name = ['a'..='z']+; Close = "/>" => pop; } }
        });
        assert!(out.contains("pub const S_Open : & str = \"<\" ;"), "{out}");
        assert!(out.contains("pub const S_Close : & str = \"/>\" ;"), "{out}");
        assert!(!out.contains("const S_Name"), "{out}");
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

    /// The lexer and the grammar of a `parser!` two ways: `parser::lower`'s
    /// rewrite of its tokens read by the two macros' parsers, and the
    /// one description split by `parso-dsl`.
    fn two_ways(input: TokenStream2) -> (parso_dsl::parser::Split, parso_dsl::parser::Split) {
        use parso_dsl::parser::{Parser, Split, Tokens};
        use syn::parse::Parser as _;
        let read = |lexer: TokenStream2, grammar: TokenStream2, bytes: bool, text: bool| {
            let tokens = match bytes {
                true => Tokens::Bytes(syn::parse2::<bytes::ByteSource>(lexer).unwrap().model),
                false => Tokens::Text(syn::parse2::<LexerSource>(lexer).unwrap().model),
            };
            let grammar = (|input: ParseStream<'_>| GrammarInput::read(input, text, Spans::default())).parse2(grammar).unwrap().model;
            Parser { tokens, grammar }
        };
        let lowered = parser::lower(input.clone()).unwrap();
        let Parser { tokens, grammar } = read(lowered.lexer, lowered.grammar, lowered.bytes, false);
        let halves = parser::halves(input).unwrap();
        let (lexer, rules) = halves.sources();
        let split = parso_dsl::parser::split(&read(lexer, rules, halves.bytes, true)).unwrap();
        let spelling = split.spelling.clone();
        (Split { tokens, grammar, spelling }, split)
    }

    /// `parso_dsl::parser::split` makes of every `parser!` in the
    /// repository what the rewrite of its tokens does.
    #[test]
    fn a_parser_is_split_as_its_tokens_were_rewritten() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut seen = 0;
        for nix in [false, true] {
            for file in sources(root, nix) {
                let text = std::fs::read_to_string(&file).unwrap();
                let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
                let mut found = Vec::new();
                calls(tokens, &mut found);
                for (_, input) in found.into_iter().filter(|(name, _)| name == "parser") {
                    let (rewritten, split) = two_ways(input);
                    assert!(rewritten.tokens == split.tokens, "{}: the lexers differ\n{:#?}\n{:#?}", file.display(), rewritten.tokens, split.tokens);
                    assert!(rewritten.grammar == split.grammar, "{}: the grammars differ\n{:#?}\n{:#?}", file.display(), rewritten.grammar, split.grammar);
                    seen += 1;
                }
            }
        }
        assert!(seen >= 12, "{seen} parsers");
    }

    /// And of parsers no crate has: text in both quotes and in sugar, a
    /// `label` of a token that is text, a made name that is taken, text
    /// two tokens are declared as, modes, bytes.
    #[test]
    fn a_parser_of_each_kind_is_split_as_its_tokens_were_rewritten() {
        let parsers = [
            quote! {
                pub calc {
                    ws = [' '];
                    Num = ['0'..='9']+;
                    Minus = "-";
                    start expr;
                    label Num = "a number";
                    label Minus = "a minus";
                    label '(' = "an opening";
                    nesting 64;
                    rule expr {
                        left { expr "+" expr = "add" }
                        right pow { expr "^" expr = "pow" }
                        Minus expr = "neg",
                        "(" sep(expr, ",") ')' = "list",
                        ("true" | "false" | "->")? [ "_x" ] = "word",
                        Num = "+",
                    }
                }
            },
            quote! { g { ws = [' ']; True = ['a'..='z']+; True1 = "t"; start s; rule s { "true" True "t" "a1" = "s", } } },
            quote! {
                pub lang {
                    ws = [' '];
                    let letter = ['a'..='z'];
                    Id = letter+;
                    Quote = "\"" => push string;
                    Open = "{";
                    mode string {
                        Chars = [^'"' '{']+;
                        Brace = "{" => push main;
                        End = "\"" => pop;
                    }
                    Close = "}" => pop;
                    start e;
                    ignore Id;
                    rule e {
                        Quote part* End = "string",
                        "{" e "}" = "block",
                        "let" = "word",
                    }
                    rule part { Chars = "chars", Brace e Close = "interp" }
                }
            },
            quote! {
                pub bytes mp {
                    let nil = 0xC0;
                    Nil = 0xC0;
                    True = b"t";
                    Int = [0x00..=0x7F];
                    List = [0x90..=0x9F] items(tag & 0x0F);
                    end End;
                    start value;
                    label Nil = "nothing";
                    rule value { Nil = "nil", True = "true", Int = "int", List value* End = "list" }
                }
            },
            quote! {
                pub bytes wire {
                    Varint = [0x08 0x10] [0x00..=0x7F];
                    Len = [0x0A 0x12] bytes(u8);
                    start message;
                    choose field;
                    rule message { field* = "message" }
                    rule field { Varint = "varint", Len = "len" }
                }
            },
        ];
        for input in parsers {
            let (rewritten, split) = two_ways(input.clone());
            assert!(rewritten.tokens == split.tokens, "{input}: the lexers differ\n{:#?}\n{:#?}", rewritten.tokens, split.tokens);
            assert!(rewritten.grammar == split.grammar, "{input}: the grammars differ\n{:#?}\n{:#?}", rewritten.grammar, split.grammar);
        }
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

    /// What a macro call describes, by the macros' own readers.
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
        use parso_dsl::parser::{Parser, Tokens};
        use syn::parse::Parser as _;
        Ok(match name {
            "lexer" if bytes::is_byte_lexer(&input) => Described::Bytes(syn::parse2::<bytes::ByteSource>(input)?.model),
            "lexer" => Described::Lexer(syn::parse2::<LexerSource>(input)?.model),
            "grammar" => Described::Grammar(syn::parse2::<GrammarInput>(input)?.model),
            _ => {
                let halves = parser::halves(input)?;
                // What stands before the name is put before the module, where rustc reads it.
                if syn::parse2::<syn::Visibility>(halves.vis.clone()).is_err() {
                    return Err(syn::Error::new(Span::call_site(), "expected `name { … }` or `pub name { … }`"));
                }
                let (lexer, rules) = halves.sources();
                let tokens = match halves.bytes {
                    true => Tokens::Bytes(syn::parse2::<bytes::ByteSource>(lexer)?.model),
                    false => Tokens::Text(syn::parse2::<LexerSource>(lexer)?.model),
                };
                let grammar = (|input: ParseStream<'_>| GrammarInput::read(input, true, Spans::default())).parse2(rules)?.model;
                Described::Parser(Parser { tokens, grammar: parso_dsl::grammar::Grammar { name: halves.name.to_string(), ..grammar } })
            }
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
                    // `#[plan]` is the macro's and no part of a description:
                    // the four lexers that have it are passed by.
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
        assert_eq!(seen, 92, "the 96 expansions less the four with `#[plan]`");
    }

    /// `text` read by `parso_dsl::text`, as the macro of `name` would be given it.
    fn loaded(name: &str, text: &str) -> Result<Described, parso_dsl::Error> {
        use parso_dsl::text;
        let bytes = name == "lexer" && text.parse::<TokenStream2>().is_ok_and(|tokens| bytes::is_byte_lexer(&tokens));
        match name {
            "lexer" if bytes => text::bytes(text).map(Described::Bytes),
            "lexer" => text::lexer(text).map(Described::Lexer),
            "grammar" => text::grammar(text).map(Described::Grammar),
            _ => text::parser(text).map(Described::Parser),
        }
    }

    /// What the macros make of `text`: the description, or the message
    /// and the byte it is at, the text's end where it is at no token.
    fn by_syn(name: &str, text: &str) -> Option<Result<Described, (String, usize)>> {
        let tokens = text.parse::<TokenStream2>().ok()?;
        Some(read(name, tokens).map_err(|e| {
            let at = e.span().byte_range();
            (e.to_string(), if at.end == 0 { text.len() } else { at.start })
        }))
    }

    /// One text, read both ways: the same description, or the same
    /// refusal at the same byte; text that is no tokens is refused.
    fn agree(name: &str, text: &str, of: &dyn std::fmt::Display) -> bool {
        let ours = loaded(name, text).map_err(|e| (e.message, e.at.0 as usize));
        match by_syn(name, text) {
            None => {
                assert!(ours.is_err(), "{of}: text that is no tokens is read\n{text}");
                false
            }
            Some(theirs) => {
                assert!(ours == theirs, "{of}: a {name}! is read from text as\n{ours:?}\nand by the macro as\n{theirs:?}\n{text}");
                ours.is_ok()
            }
        }
    }

    /// Every lexer, grammar and parser in the repository, as it is
    /// written in its file, comments and all, and as it is printed.
    fn written() -> Vec<(String, String, String)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut out = Vec::new();
        for nix in [false, true] {
            for file in sources(root, nix) {
                let text = std::fs::read_to_string(&file).unwrap();
                let Ok(tokens) = text.parse::<TokenStream2>() else { continue };
                let mut found = Vec::new();
                calls(tokens, &mut found);
                for (name, input) in found {
                    let trees: Vec<TokenTree> = input.clone().into_iter().collect();
                    let (Some(first), Some(last)) = (trees.first(), trees.last()) else { continue };
                    let raw = text[first.span().byte_range().start..last.span().byte_range().end].to_string();
                    if read(&name, input).is_ok() {
                        out.push((name, raw, file.strip_prefix(root).unwrap().display().to_string()));
                    }
                }
            }
        }
        out
    }

    /// What `parso_dsl::text` reads is what the macros read: of every
    /// description in the repository as its file has it, and of what
    /// is printed of it.
    #[test]
    fn text_is_read_as_the_macros_read_it() {
        let all = written();
        assert_eq!(all.len(), 92);
        for (name, raw, file) in &all {
            assert!(agree(name, raw, file), "{file}: refused");
            let printed = printed(&loaded(name, raw).unwrap());
            assert!(agree(name, &printed, file), "{file}: refused as printed");
            assert_eq!(printed, self::printed(&loaded(name, &printed).unwrap()));
        }
    }

    /// Text with a token taken out, said twice, or another in its
    /// place is taken or refused as the macros do it, for the same
    /// thing at the same byte.
    #[test]
    fn damaged_text_is_refused_as_the_macros_refuse_it() {
        const JUNK: [&str; 24] = [
            ";", "=", "|", ",", "*", "+", "?", "-", "=>", "..", "x", "let", "mode", "end", "'a'", "\"s\"", "b'a'", "7", "300", "( )", "[ ]",
            "{ }", "(", "}",
        ];
        fn leaves(tokens: TokenStream2, out: &mut Vec<std::ops::Range<usize>>) {
            for tree in tokens {
                match tree {
                    TokenTree::Group(group) => {
                        out.push(group.span_open().byte_range());
                        leaves(group.stream(), out);
                        out.push(group.span_close().byte_range());
                    }
                    other => out.push(other.span().byte_range()),
                }
            }
        }
        let (mut seed, mut cases, mut taken) = (0x9E37_79B9_7F4A_7C15u64, 0, 0);
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        // `PARSO_DAMAGE=20`: that many times the cases.
        let times = std::env::var("PARSO_DAMAGE").ok().and_then(|times| times.parse().ok()).unwrap_or(1);
        for (name, raw, file) in &written() {
            // The text as its tokens, so that each is at its own bytes.
            let raw = raw.parse::<TokenStream2>().unwrap().to_string();
            let mut at = Vec::new();
            leaves(raw.parse().unwrap(), &mut at);
            for _ in 0..(12_000 / at.len()).clamp(40, 200) * times {
                let (here, other) = (at[random(at.len())].clone(), at[random(at.len())].clone());
                let (before, token, after) = (&raw[..here.start], &raw[here.clone()], &raw[here.end..]);
                let damaged = match random(4) {
                    0 => format!("{before}{after}"),
                    1 => format!("{before}{token} {token}{after}"),
                    2 => format!("{before}{}{after}", &raw[other]),
                    _ => format!("{before}{}{after}", JUNK[random(JUNK.len())]),
                };
                cases += 1;
                taken += usize::from(agree(name, &damaged, file));
            }
        }
        println!("{taken} taken of {cases}");
        assert!(cases > 4_000 && taken > 0 && taken * 4 < cases, "{taken} taken of {cases}");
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

    fn held(golden: &str, nix: bool) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut lines = String::new();
        for file in sources(root, nix) {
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
