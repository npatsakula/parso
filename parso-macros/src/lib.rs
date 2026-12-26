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

use parso_core::lex::Lexer;
use parso_core::re::Re;

mod arms;
mod ast;
mod bytes;
mod descent;
mod parser;
mod reader;
mod steps;
mod stub;
mod lr_arms;

use arms::{
    byte_set_expr, emit_group_member, structural_arm_code,
    structural_single_byte_arm, Tail,
};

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
    /// Forced speed choices, from `#[plan(...)]` before the lexer.
    overrides: parso_core::planner::PlanOverrides,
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
}

/// A `mode x { … }` block.
struct ModeInput {
    name: Ident,
    /// `None` is a raw mode: nothing is skipped, its tokens abut.
    ws: Option<Expr>,
    tokens: Vec<(Ident, Expr, Then)>,
}

/// A token's `=> push x`, `=> goto x` or `=> pop`.
#[derive(Clone)]
enum Then {
    Stay,
    Push(Ident),
    Goto(Ident),
    Pop,
}

/// The optional `=> push x` / `=> goto x` / `=> pop` after a token's expression.
fn parse_then(input: ParseStream) -> syn::Result<Then> {
    if !input.peek(Token![=>]) {
        return Ok(Then::Stay);
    }
    input.parse::<Token![=>]>()?;
    let word: Ident = input.parse()?;
    if word == "pop" {
        Ok(Then::Pop)
    } else if word == "push" {
        Ok(Then::Push(input.parse()?))
    } else if word == "goto" {
        Ok(Then::Goto(input.parse()?))
    } else {
        Err(syn::Error::new(word.span(), "expected `push <mode>`, `goto <mode>` or `pop`"))
    }
}

thread_local! {
    /// What `let name = …;` has named so far in the lexer being parsed.
    static NAMED: std::cell::RefCell<Vec<(String, Expr)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `let name = expr;`: a name for a part of a token, which a later
/// expression says in place of writing the part out. It is no token, and
/// is known from its line on, in every mode.
fn parse_let(input: ParseStream) -> syn::Result<bool> {
    if !input.peek(Token![let]) {
        return Ok(false);
    }
    input.parse::<Token![let]>()?;
    let name: Ident = input.parse()?;
    input.parse::<Token![=]>()?;
    let expr = Expr::parse_top(input)?;
    input.parse::<Token![;]>()?;
    NAMED.with(|named| {
        let mut named = named.borrow_mut();
        if named.iter().any(|(n, _)| name == n) {
            return Err(syn::Error::new(name.span(), format!("`{name}` is named twice")));
        }
        named.push((name.to_string(), expr));
        Ok(true)
    })
}

/// A `mode` block's body, with its braces already open.
fn parse_mode_body(name: Ident, body: ParseStream) -> syn::Result<ModeInput> {
    let mut ws = None;
    let mut tokens = Vec::new();
    while !body.is_empty() {
        if parse_let(body)? {
            continue;
        }
        let ident: Ident = body.parse()?;
        body.parse::<Token![=]>()?;
        let expr = Expr::parse_top(body)?;
        if ident == "ws" {
            body.parse::<Token![;]>()?;
            ws = Some(expr);
        } else {
            let then = parse_then(body)?;
            body.parse::<Token![;]>()?;
            tokens.push((ident, expr, then));
        }
    }
    Ok(ModeInput { name, ws, tokens })
}

/// `#[plan(key = shape, key(site) = shape, …)]` before a lexer: forces speed
/// choices for testing and measurement. Inside the braces any `ident = expr`
/// is a token, so options can't live there.
fn parse_plan_attr(
    input: ParseStream,
) -> syn::Result<parso_core::planner::PlanOverrides> {
    use parso_core::planner::{BodySkip, ClassTest, DfaSkip, PlanOverrides, RunWalk, SingleByteArms};
    let mut o = PlanOverrides::default();
    if !input.peek(Token![#]) {
        return Ok(o);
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
    while !items.is_empty() {
        let key: Ident = items.parse()?;
        let site = if items.peek(syn::token::Paren) {
            let at;
            syn::parenthesized!(at in items);
            Some((at.parse::<syn::LitInt>()?.base10_parse::<usize>()?, key.span()))
        } else {
            None
        };
        items.parse::<Token![=]>()?;
        let value: Ident = items.parse()?;
        let shape = value.to_string();
        let bad = |options: &str| {
            syn::Error::new(value.span(), format!("`{key}` takes one of: {options}"))
        };
        match key.to_string().as_str() {
            "staged_run" => {
                let walk = RunWalk::from_name(&shape)
                    .ok_or_else(|| bad("bytes, head4"))?;
                match site {
                    Some((at, _)) => o.staged_run_at.push((at, walk)),
                    None => o.staged_run = Some(walk),
                }
            }
            "single_byte_arms" | "body_skip" | "run_test" | "dfa_skip" if site.is_some() => {
                return Err(syn::Error::new(key.span(), format!("`{key}` has no sites")));
            }
            "single_byte_arms" => {
                o.single_byte_arms = Some(
                    SingleByteArms::from_name(&shape).ok_or_else(|| bad("split, merged"))?,
                );
            }
            "body_skip" => {
                o.body_skip = Some(
                    BodySkip::from_name(&shape)
                        .ok_or_else(|| bad("dispatch, head1, head2, head4"))?,
                );
            }
            "run_test" => {
                o.run_test =
                    Some(ClassTest::from_name(&shape).ok_or_else(|| bad("compares, table"))?);
            }
            "dfa_skip" => {
                o.dfa_skip =
                    Some(DfaSkip::from_name(&shape).ok_or_else(|| bad("walk, needles"))?);
            }
            _ => {
                return Err(syn::Error::new(
                    key.span(),
                    "`#[plan]` keys are `staged_run`, `single_byte_arms`, `body_skip`, `run_test`, `dfa_skip`",
                ));
            }
        }
        if !items.is_empty() {
            items.parse::<Token![,]>()?;
        }
    }
    Ok(o)
}

impl Parse for LexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let overrides = parse_plan_attr(input)?;
        let vis: syn::Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        if name == "ws" {
            return Err(syn::Error::new(name.span(), "`ws` is reserved"));
        }
        let content;
        syn::braced!(content in input);
        let mut ws: Option<Expr> = None;
        let mut tokens = Vec::new();
        let mut thens = Vec::new();
        let mut modes: Vec<ModeInput> = Vec::new();
        let mut keywords = false;
        NAMED.with(|named| named.borrow_mut().clear());
        while !content.is_empty() {
            if parse_let(&content)? {
                continue;
            }
            let ident: Ident = content.parse()?;
            if ident == "keywords" && content.peek(Token![;]) {
                content.parse::<Token![;]>()?;
                keywords = true;
                continue;
            }
            if ident == "mode" && content.peek(Ident) {
                let mode_name: Ident = content.parse()?;
                let body;
                syn::braced!(body in content);
                modes.push(parse_mode_body(mode_name, &body)?);
                continue;
            }
            if ident != "ws" && tokens.iter().any(|(n, _)| *n == ident) {
                return Err(syn::Error::new(ident.span(), "duplicate token name"));
            }
            content.parse::<Token![=]>()?;
            let expr = Expr::parse_top(&content)?;
            if ident == "ws" {
                content.parse::<Token![;]>()?;
                ws = Some(expr);
            } else {
                thens.push(parse_then(&content)?);
                content.parse::<Token![;]>()?;
                tokens.push((ident, expr));
            }
        }
        let Some(ws) = ws else {
            return Err(syn::Error::new(
                name.span(),
                "the lexer must define `ws = …` (whitespace)",
            ));
        };
        if tokens.is_empty() {
            return Err(syn::Error::new(name.span(), "the lexer has no tokens"));
        }
        if keywords {
            let mut exprs: Vec<&mut Expr> = tokens.iter_mut().map(|(_, e)| e).collect();
            without_keywords(&mut exprs);
            for mode in &mut modes {
                let mut exprs: Vec<&mut Expr> = mode.tokens.iter_mut().map(|(_, e, _)| e).collect();
                without_keywords(&mut exprs);
            }
        }
        Ok(LexerInput { overrides, vis, name, ws, tokens, thens, modes })
    }
}

/// `keywords;`: a token that is one piece of text is taken out of every
/// other token of its mode that matches it, `Name = ['a'..='z']+` beside
/// `Let = "let"` being `['a'..='z']+ - "let"`. The tokens are then
/// disjoint as the checks want them, and no order decides anything.
fn without_keywords(tokens: &mut [&mut Expr]) {
    let text = |e: &Expr| match &e.kind {
        ExprKind::Sym(c) => Some(c.to_string()),
        ExprKind::Str(s) => Some(s.clone()),
        _ => None,
    };
    let words: Vec<(String, Expr)> = tokens.iter().filter_map(|e| Some((text(e)?, (**e).clone()))).collect();
    for token in tokens.iter_mut().filter(|e| text(e).is_none()) {
        let re = to_re(token);
        let taken: Vec<Expr> = words.iter().filter(|(word, _)| re.matches(word.chars())).map(|(_, e)| e.clone()).collect();
        if !taken.is_empty() {
            let mut terms = vec![(**token).clone()];
            terms.extend(taken);
            **token = Expr { span: token.span, kind: ExprKind::Diff(terms) };
        }
    }
}

#[derive(Clone)]
struct Expr {
    span: Span,
    kind: ExprKind,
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
            _ => return None,
        };
        let name = format_ident!("S_{}", v);
        let doc = format!("How `{v}` is spelled: the token is this text and nothing else.");
        Some(quote! {
            #[doc = #doc]
            #[allow(dead_code, non_upper_case_globals)]
            pub const #name: &str = #text;
        })
    });
    quote! { #(#consts)* }
}

#[derive(Clone)]
enum ExprKind {
    Sym(char),
    Str(String),
    /// Character class: ranges, negated or not.
    Class(Vec<(char, char)>, bool),
    Concat(Vec<Expr>),
    Alt(Vec<Expr>),
    /// Language subtraction, left-associated: `a - b - c`.
    Diff(Vec<Expr>),
    Star(Box<Expr>),
    Plus(Box<Expr>),
    Opt(Box<Expr>),
}

impl Expr {
    /// Alternation level: `diff | diff | …`.
    fn parse_top(input: ParseStream) -> syn::Result<Expr> {
        let mut branches = vec![Self::parse_diff(input)?];
        while input.peek(Token![|]) {
            input.parse::<Token![|]>()?;
            branches.push(Self::parse_diff(input)?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().expect("one branch")
        } else {
            let span = branches.first().expect("nonempty").span;
            Expr { span, kind: ExprKind::Alt(branches) }
        })
    }

    /// Difference level: `seq - seq - …` — language subtraction, the
    /// keyword-versus-identifier pattern (`Ident = ['a'..='z']+ - "let"`).
    fn parse_diff(input: ParseStream) -> syn::Result<Expr> {
        let first = Self::parse_seq(input)?;
        if !input.peek(Token![-]) {
            return Ok(first);
        }
        let mut terms = vec![first];
        while input.peek(Token![-]) {
            input.parse::<Token![-]>()?;
            terms.push(Self::parse_seq(input)?);
        }
        let span = terms.first().expect("nonempty").span;
        Ok(Expr { span, kind: ExprKind::Diff(terms) })
    }

    /// Sequence level: juxtaposed postfix atoms.
    fn parse_seq(input: ParseStream) -> syn::Result<Expr> {
        let mut parts = Vec::new();
        while !(input.is_empty()
            || input.peek(Token![;])
            || input.peek(Token![|])
            || input.peek(Token![-])
            || input.peek(Token![=>]))
        {
            parts.push(Self::parse_postfix(input)?);
        }
        if parts.is_empty() {
            return Err(input.error("expected an expression"));
        }
        Ok(if parts.len() == 1 {
            parts.pop().expect("one part")
        } else {
            let span = parts.first().expect("nonempty").span;
            Expr { span, kind: ExprKind::Concat(parts) }
        })
    }

    fn parse_postfix(input: ParseStream) -> syn::Result<Expr> {
        let mut atom = Self::parse_atom(input)?;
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
            let span = atom.span;
            atom = Expr { span, kind: kind(Box::new(atom)) };
        }
    }

    fn parse_atom(input: ParseStream) -> syn::Result<Expr> {
        let span = input.span();
        if input.peek(syn::token::Bracket) {
            let inner;
            let group = syn::bracketed!(inner in input);
            let _ = group;
            let mut expr = Self::parse_class(&inner)?;
            expr.span = span;
            return Ok(expr);
        }
        if input.peek(syn::token::Paren) {
            let inner;
            syn::parenthesized!(inner in input);
            return Self::parse_top(&inner);
        }
        if input.peek(Ident) {
            let name: Ident = input.parse()?;
            let named = NAMED.with(|named| named.borrow().iter().find(|(n, _)| name == n).map(|(_, e)| e.clone()));
            return match named {
                Some(expr) => Ok(Expr { span: name.span(), kind: expr.kind }),
                None => Err(syn::Error::new(
                    name.span(),
                    format!("nothing is named `{name}`: say `let {name} = …;` on a line before this one"),
                )),
            };
        }
        let lit: Lit = input.parse()?;
        match lit {
            Lit::Str(s) => Ok(Expr { span: s.span(), kind: ExprKind::Str(s.value()) }),
            Lit::Char(c) => Ok(Expr { span: c.span(), kind: ExprKind::Sym(c.value()) }),
            other => Err(syn::Error::new(other.span(), "expected a literal, class or group")),
        }
    }

    fn parse_class(input: ParseStream) -> syn::Result<Expr> {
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
        Ok(Expr { span, kind: ExprKind::Class(ranges, negated) })
    }
}

// ---------------------------------------------------------------------
// Lowering: to runtime values (compile-time checking) and to code.

fn expand_ranges(ranges: &[(char, char)]) -> Vec<char> {
    let mut out = Vec::new();
    for &(lo, hi) in ranges {
        let mut c = lo as u32;
        while c <= hi as u32 {
            if let Some(ch) = char::from_u32(c) {
                out.push(ch);
            }
            c += 1;
        }
    }
    out
}

fn to_re(expr: &Expr) -> Re<char> {
    match &expr.kind {
        ExprKind::Sym(c) => Re::sym(*c),
        ExprKind::Str(s) => Re::string(s.chars()),
        ExprKind::Class(ranges, false) => Re::set(expand_ranges(ranges)),
        ExprKind::Class(ranges, true) => Re::not_set(expand_ranges(ranges)),
        ExprKind::Concat(parts) => Re::concat_all(parts.iter().map(to_re)),
        ExprKind::Alt(parts) => Re::union_all(parts.iter().map(to_re)),
        ExprKind::Diff(parts) => {
            let mut iter = parts.iter().map(to_re);
            let mut acc = iter.next().expect("nonempty");
            for sub in iter {
                acc = acc.inter(sub.complement());
            }
            acc
        }
        ExprKind::Star(inner) => to_re(inner).star(),
        ExprKind::Plus(inner) => to_re(inner).plus(),
        ExprKind::Opt(inner) => to_re(inner).opt(),
    }
}


fn to_tokens(expr: &Expr, runtime: &TokenStream2) -> TokenStream2 {
    match &expr.kind {
        ExprKind::Sym(c) => quote! { #runtime::re::Re::sym(#c) },
        ExprKind::Str(s) => quote! { #runtime::re::Re::string(#s.chars()) },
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

/// The whitespace must be a plain character set; its smallest character
/// is the separator the construction checks need.
fn ws_chars(expr: &Expr) -> syn::Result<Vec<char>> {
    fn collect(expr: &Expr, out: &mut Vec<char>) -> bool {
        match &expr.kind {
            ExprKind::Sym(c) => {
                out.push(*c);
                true
            }
            ExprKind::Class(ranges, false) => {
                out.extend(expand_ranges(ranges));
                true
            }
            ExprKind::Alt(parts) => parts.iter().all(|p| collect(p, out)),
            _ => false,
        }
    }
    let mut chars = Vec::new();
    if !collect(expr, &mut chars) || chars.is_empty() {
        return Err(syn::Error::new(
            expr.span,
            "`ws` must be a plain character set (literals, classes, `|`)",
        ));
    }
    Ok(chars)
}

// ---------------------------------------------------------------------
// The macro

/// Resolves the runtime crate's real name (the user may have renamed
/// the `parso` dependency).
///
/// Downstream users name the facade (`parso` or a rename); inside our
/// own workspace the facade is `Itself`, where `::parso` does not
/// resolve — but `parso-core` is always a dependency there, so fall
/// through to it.
fn resolve_runtime() -> Result<TokenStream2, syn::Error> {
    let parso_lookup = proc_macro_crate::crate_name("parso");
    let core_lookup = proc_macro_crate::crate_name("parso-core");
    match (&parso_lookup, &core_lookup) {
        (Ok(proc_macro_crate::FoundCrate::Name(name)), _)
        | (_, Ok(proc_macro_crate::FoundCrate::Name(name))) => {
            let ident = Ident::new(name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident })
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
// The two thin emissions over the one plan: the batch loop (`lex`,
// pushes into `out`) and the pull core (`__parso_scan_at`, returns
// one token). Same trials, same tables, same errors — the [`Tail`]
// seam is the ONLY difference.

/// The `lex` dispatch's group arms — run scans + literal comparisons +
/// the walk-back, exactly the algorithm of `shape::scan`, unrolled per
/// group. The tail picks only the completion (the SoA push + `continue
/// 'outer` vs `return`); the trials and `best`'s index type are shared
/// verbatim.
fn group_arms_code(
    plan: &parso_core::shape::Plan,
    variants: &[&Ident],
    runtime: &TokenStream2,
    tail: Tail,
    body_skip: parso_core::planner::BodySkip,
) -> Vec<TokenStream2> {
    plan.groups
        .iter()
        .enumerate()
        .map(|(g, group)| {
            let slot = (g + 1) as u8;
            let member_code: Vec<TokenStream2> = group
                .members
                .iter()
                .map(|m| emit_group_member(m, variants, runtime, tail, body_skip))
                .collect();
            match tail {
                Tail::Batch => quote! {
                    #slot => {
                        let mut best: ::core::option::Option<usize> =
                            ::core::option::Option::None;
                        let mut best_len = 0usize;
                        #(#member_code)*
                        if let Some(kind) = best {
                            out.push((start as u32, (start + best_len) as u32));
                            kinds.push(kind as u8);
                            pos = start + best_len;
                            continue 'outer;
                        }
                        // No member matched: fall through to the tables.
                    }
                },
                Tail::Pull => quote! {
                    #slot => {
                        let mut best: ::core::option::Option<usize> =
                            ::core::option::Option::None;
                        let mut best_len = 0usize;
                        #(#member_code)*
                        if let Some(kind) = best {
                            return ::core::result::Result::Ok(
                                ::core::option::Option::Some((
                                    kind as u8,
                                    best_len,
                                )),
                            );
                        }
                        // No member matched: fall through to the tables.
                    }
                },
            }
        })
        .collect()
}

/// The fallback after the groups miss: inline const tables when the
/// merged automaton fit the cap (same algorithm as
/// `MergedByteDfa::scan_at`, the run-state SWAR chunk skip included) —
/// else the runtime engine behind a OnceLock. The tail picks the
/// completion; the walk and the stuck error are shared verbatim.
pub(crate) fn fallback_code(
    merged: &Option<parso_core::lex::MergedAutomatonData>,
    tail: Tail,
    lexers_ident: &Ident,
    runtime: &TokenStream2,
    ws_out: char,
    runtime_ws: &TokenStream2,
    runtime_regexes: &[TokenStream2],
) -> TokenStream2 {
    // The OnceLock initializer — shared by both tails (the static
    // itself is emitted once at module level).
    let once_init = quote! {
        || {
            let lexer = #runtime::lex::Lexer::new(
                #ws_out,
                #runtime_ws,
                ::std::vec![#(#runtime_regexes),*],
            )
            .expect("grammar validated at compile time");
            let bytes = lexer
                .compile_bytes()
                .expect("automata compiled at compile time");
            (lexer, bytes)
        }
    };
    match merged {
        Some(m) => {
            let n_states = m.accepting.len();
            let trans = &m.transitions;
            let acc: Vec<u32> = m
                .accepting
                .iter()
                .map(|a| a.map_or(0, |k| (k + 1) as u32))
                .collect();
            // Per state: needle bytes, count, and whether bytes ≥ 0x80
            // exit — string-body runs. (Compact continuation classes
            // like digit bodies are deliberately not run states; see
            // the measured note in parso-core's bytes.rs.)
            let run_count: Vec<u8> =
                m.runs.iter().map(|r| r.map_or(0, |run| run.n)).collect();
            let run_needles: Vec<TokenStream2> = m
                .runs
                .iter()
                .map(|r| match r {
                    Some(run) => {
                        let needles = run.needles;
                        quote! { [#(#needles),*] }
                    }
                    None => quote! { [0u8; 3] },
                })
                .collect();
            let run_hi: Vec<bool> = m
                .runs
                .iter()
                .map(|r| r.map_or(false, |run| run.high_exits))
                .collect();
            let start = m.start;
            let first_run = m.first_run;
            // A state that leads to itself and is no run state, the body
            // of a name or a number: the bytes that keep it there are
            // passed in a loop of their own, each looked up in the one
            // row and none waiting on the load before it, where the walk
            // is a load a byte, each after the last. An automaton with no
            // such state, a binary format's headers, is walked as it was.
            // State 0 is the one nothing leads on from, and no state to be in.
            let loops = (1..n_states)
                .any(|st| m.runs[st].is_none() && (0..256).any(|b| trans[st * 256 + b] == st as u32));
            let self_loop = loops.then(|| {
                quote! {
                    if entry == state {
                        while i < bytes.len()
                            && __PARSO_M_T[state as usize * 256 + bytes[i] as usize] == state
                        {
                            i += 1;
                        }
                    }
                }
            });
            let run_state_code = if m.any_runs {
                quote! {
                    if state >= __PARSO_M_FIRST_RUN {
                        // Run state: open classes (string bodies) — long
                        // runs, straight to the SWAR chunks that contain
                        // no exit byte. The gate is a register compare;
                        // run states are a suffix of the state ids.
                        let cnt = __PARSO_M_RUN_COUNT[state as usize] as usize;
                        let hi = __PARSO_M_RUN_HI[state as usize];
                        let ns = __PARSO_M_RUN_NEEDLES[state as usize];
                        let mut j = i;
                        'chunks: while j + 8 <= bytes.len() {
                            let mut buf = [0u8; 8];
                            buf.copy_from_slice(&bytes[j..j + 8]);
                            let v = u64::from_le_bytes(buf);
                            let mut exit = hi
                                && (v & 0x8080_8080_8080_8080) != 0;
                            let mut k = 0;
                            while !exit && k < cnt {
                                if __PARSO_HAS_ZERO(
                                    v ^ (ns[k] as u64)
                                        * 0x0101_0101_0101_0101u64,
                                ) {
                                    exit = true;
                                }
                                k += 1;
                            }
                            if exit {
                                break 'chunks;
                            }
                            j += 8;
                        }
                        while j < bytes.len() {
                            let b = bytes[j];
                            let mut is_exit = hi && b >= 0x80;
                            let mut k = 0;
                            while !is_exit && k < cnt {
                                if b == ns[k] {
                                    is_exit = true;
                                }
                                k += 1;
                            }
                            if is_exit {
                                break;
                            }
                            j += 1;
                        }
                        let acc = __PARSO_M_ACC[state as usize];
                        if acc != 0 {
                            best = ::core::option::Option::Some((
                                (acc - 1) as usize,
                                j - start,
                            ));
                        }
                        if j >= bytes.len() {
                            break 'scan;
                        }
                        i = j;
                    }
                }
            } else {
                quote! {}
            };
            let completion = match tail {
                Tail::Batch => quote! {
                    match best {
                        ::core::option::Option::Some((kind, len)) => {
                            out.push((start as u32, (start + len) as u32));
                            kinds.push(kind as u8);
                            pos = start + len;
                            continue 'outer;
                        }
                        ::core::option::Option::None => {
                            return ::core::result::Result::Err(
                                #runtime::lex::stuck_error(
                                    &__PARSO_M_T,
                                    &__PARSO_M_ACC,
                                    __PARSO_M_START,
                                    bytes,
                                    start,
                                ),
                            );
                        }
                    }
                },
                Tail::Pull => quote! {
                    match best {
                        ::core::option::Option::Some((kind, len)) => {
                            return ::core::result::Result::Ok(
                                ::core::option::Option::Some((
                                    kind as u8,
                                    len,
                                )),
                            );
                        }
                        ::core::option::Option::None => {
                            return ::core::result::Result::Err(
                                #runtime::lex::stuck_error(
                                    &__PARSO_M_T,
                                    &__PARSO_M_ACC,
                                    __PARSO_M_START,
                                    bytes,
                                    start,
                                ),
                            );
                        }
                    }
                },
            };
            quote! {
                #[allow(non_upper_case_globals)]
                const __PARSO_M_T: [u32; #n_states * 256] = [#(#trans),*];
                #[allow(non_upper_case_globals)]
                const __PARSO_M_ACC: [u32; #n_states] = [#(#acc),*];
                #[allow(non_upper_case_globals)]
                const __PARSO_M_RUN_COUNT: [u8; #n_states] =
                    [#(#run_count),*];
                #[allow(non_upper_case_globals)]
                const __PARSO_M_RUN_NEEDLES: [[u8; 3]; #n_states] =
                    [#(#run_needles),* ];
                #[allow(non_upper_case_globals)]
                const __PARSO_M_RUN_HI: [bool; #n_states] = [#(#run_hi),*];
                #[allow(non_upper_case_globals)]
                const __PARSO_M_START: u32 = #start;
                #[allow(non_upper_case_globals)]
                const __PARSO_M_FIRST_RUN: u32 = #first_run;

                let mut state: u32 = __PARSO_M_START;
                let mut best: ::core::option::Option<(usize, usize)> =
                    ::core::option::Option::None;
                let mut i = start;
                'scan: while i < bytes.len() {
                    #run_state_code
                    let entry =
                        __PARSO_M_T[state as usize * 256 + bytes[i] as usize];
                    if entry == 0 {
                        break 'scan;
                    }
                    i += 1;
                    #self_loop
                    state = entry;
                    let acc = __PARSO_M_ACC[state as usize];
                    if acc != 0 {
                        best = ::core::option::Option::Some((
                            (acc - 1) as usize,
                            i - start,
                        ));
                    }
                }
                #completion
            }
        }
        None => match tail {
            Tail::Batch => quote! {
                let (_, engine) = #lexers_ident.get_or_init(#once_init);
                match engine.next_span(input, &mut pos) {
                    ::core::result::Result::Ok(Some(s)) => {
                        out.push((s.start as u32, (s.start + s.len) as u32));
                        kinds.push(s.kind as u8);
                    }
                    ::core::result::Result::Ok(None) => {
                        return ::core::result::Result::Ok(Structural {
                            spans: out,
                            kinds,
                        });
                    }
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(e);
                    }
                }
            },
            Tail::Pull => quote! {
                let (_, engine) = #lexers_ident.get_or_init(#once_init);
                match engine.next_span_at(bytes, start) {
                    ::core::result::Result::Ok(Some((kind, len))) => {
                        return ::core::result::Result::Ok(
                            ::core::option::Option::Some((
                                kind as u8,
                                len,
                            )),
                        );
                    }
                    ::core::result::Result::Ok(None) => {
                        return ::core::result::Result::Ok(
                            ::core::option::Option::None,
                        );
                    }
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(e);
                    }
                }
            },
        },
    }
}



#[proc_macro]
pub fn lexer(input: TokenStream) -> TokenStream {
    lexer_tokens(input.into()).into()
}

/// `lexer!` on tokens, which a test can make.
fn lexer_tokens(raw: TokenStream2) -> TokenStream2 {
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

/// Why a lexer without modes was refused, with the tokens by their names
/// and the error under the later of the two it is about.
fn ctor_error(e: &parso_core::lex::LexCtorError, parsed: &LexerInput) -> syn::Error {
    use parso_core::lex::LexCtorError as E;
    let token = |i: usize| parsed.tokens.get(i).map(|(name, _)| name);
    let (at, what) = match e {
        E::OverlappingTokens(i, j) => match (token(*i), token(*j)) {
            (Some(a), Some(b)) => (
                b.span(),
                format!(
                    "tokens `{a}` and `{b}` both match some text, and no order decides between tokens: \
                     make them disjoint (a keyword that is also a name is read as the name and told apart after)"
                ),
            ),
            _ => (parsed.name.span(), e.to_string()),
        },
        E::TokenWhitespaceOverlap(i) => match token(*i) {
            Some(a) => (a.span(), format!("token `{a}` and whitespace can each be read as the start of the other")),
            None => (parsed.name.span(), e.to_string()),
        },
        E::AdjacentTokensConflict(i, j) => match (token(*i), token(*j)) {
            (Some(a), Some(b)) => (
                b.span(),
                format!("token `{a}` with whitespace after it can be read as the start of token `{b}`"),
            ),
            _ => (parsed.name.span(), e.to_string()),
        },
        _ => (parsed.name.span(), e.to_string()),
    };
    syn::Error::new(at, format!("the lexer fails construction: {what}"))
}

/// The lexer! lowering (the `expand_grammar` shape — the proc-macro
/// entry is bridge-locked outside an invocation, so the emission is
/// unit-testable through this fn).
fn expand_lexer(parsed: LexerInput) -> TokenStream2 {
    let runtime = match resolve_runtime() {
        Ok(r) => r,
        Err(e) => return e.to_compile_error(),
    };
    if !parsed.modes.is_empty()
        || parsed.thens.iter().any(|t| !matches!(t, Then::Stay))
    {
        if !parsed.overrides.is_empty() {
            return syn::Error::new(
                parsed.name.span(),
                "`#[plan]` has nothing to force on a lexer with modes: they have no planner path",
            )
            .to_compile_error();
        }
        return expand_moded_lexer(parsed, &runtime);
    }
    // The kind ABI's cap: a kind is a byte and 255 is the none
    // sentinel (FIRST_KIND/TK_END) — the structural gate enforces
    // this for the emission; the named consts make it lexical.
    if parsed.tokens.len() > 254 {
        return syn::Error::new(
            parsed.name.span(),
            "a lexer declares at most 254 tokens — kind 255 is the \
             none sentinel (FIRST_KIND/TK_END)",
        )
        .to_compile_error();
    }

    // Compile-time checking: run the real construction checks on the
    // lowered expressions.
    let ws_re = to_re(&parsed.ws);
    let lowered: Vec<Re<char>> = parsed.tokens.iter().map(|(_, e)| to_re(e)).collect();
    let regexes = lowered.clone();
    let ws_chars = match ws_chars(&parsed.ws) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error(),
    };
    let mut sorted = ws_chars.clone();
    sorted.sort_unstable();
    let ws_out = sorted[0];
    // The checked lexer, built once: the construction checks run here,
    // and the same instance feeds the merged-automaton emission and
    // the verified planner (exact firsts from the canonical analysis).
    let checked = match Lexer::new(ws_out, ws_re, regexes) {
        Ok(l) => l,
        Err(e) => return ctor_error(&e, &parsed).to_compile_error(),
    };
    // The ONE analysis: the canonical TokenFacts from the checked
    // lexer — both plans, the merged fallback tables, and the scanner
    // statics all read this instance. The grammar compiles a single
    // time at expansion (the merged automaton for inline emission when
    // it fit the state cap — the fallback becomes const tables and the
    // runtime engine is not built at all; otherwise the runtime
    // fallback stays).
    let facts = parso_core::facts::TokenFacts::analyze(&checked);
    let merged_tables = facts
        .as_ref()
        .and_then(|f| f.merged_automaton_data());

    // -----------------------------------------------------------------
    // Planning: the middle-end's single entry, over the lowered
    // regexes — one analysis, two modes, exact firsts from facts.
    // `PARSO_DUMP=plan` prints the decisions (groups, arms, which gate
    // declined what) so a lexer's plan can be read without expanding
    // the module.
    let ws_bytes: Vec<u8> =
        ws_chars.iter().map(|c| *c as u32 as u8).collect();
    let lex_plan = facts
        .as_ref()
        .and_then(|f| {
            parso_core::planner::plan_over(
                f,
                &lowered,
                &ws_bytes,
                parso_core::planner::Mode::Lex,
            )
        })
        // Byte analysis failed (state caps) — the syntactic view.
        .or_else(|| {
            parso_core::planner::plan(
                &lowered,
                &ws_bytes,
                parso_core::planner::Mode::Lex,
            )
        })
        .expect("the lex mode always plans");
    if std::env::var_os("PARSO_DUMP").is_some() {
        eprintln!("{}", lex_plan.dump());
    }
    let parso_core::planner::Planned::Groups(plan) = lex_plan else {
        unreachable!("Mode::Lex plans groups")
    };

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
    let lexers_ident = format_ident!("__PARSO_LEXERS_{}", name);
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
    let dispatch: Vec<u8> = plan.dispatch.clone();

    // The kernel form of the ws set and the three skip emissions (the
    // batch loop, the pull wrapper, the structural pass) — see
    // [`ws_skip_code`].
    let ws_set: Vec<u8> = if ws_all_ascii {
        ws_chars.iter().map(|c| *c as u32 as u8).collect()
    } else {
        Vec::new()
    };
    let ws_set_len = ws_set.len();
    let lex_ws_skip =
        ws_skip_code(&runtime, ws_all_ascii, quote! { pos });
    let pull_ws_skip =
        ws_skip_code(&runtime, ws_all_ascii, quote! { *pos });
    let structural_ws_skip =
        ws_skip_code(&runtime, ws_all_ascii, quote! { i });

    // -----------------------------------------------------------------
    // The structural template: when the whole grammar is strictly
    // first-byte dispatchable — every token a literal, delimited,
    // staged or run shape, no first-byte collisions, ASCII shapes —
    // the module also emits the simdjson-style stage-1 scan: one
    // validating pass, one (start, end) pair per token.
    let structural_planned = facts
        .as_ref()
        .and_then(|f| {
            parso_core::planner::plan_over(
                f,
                &lowered,
                &ws_bytes,
                parso_core::planner::Mode::Structural,
            )
        })
        .or_else(|| {
            parso_core::planner::plan(
                &lowered,
                &ws_bytes,
                parso_core::planner::Mode::Structural,
            )
        });
    // Every speed choice for this lexer, made once. Tiers below render it.
    let decisions = match parso_core::planner::decide(
        &plan,
        structural_planned.as_ref(),
        &parsed.overrides,
    ) {
        Ok(d) => d,
        Err(e) => {
            return syn::Error::new(parsed.name.span(), e).to_compile_error();
        }
    };
    if std::env::var_os("PARSO_DUMP").is_some() {
        eprintln!("{}", decisions.dump());
    }
    let structural_code = {
        structural_planned
        .map(|planned| {
            if std::env::var_os("PARSO_DUMP").is_some() {
                eprintln!("{}", planned.dump());
            }
            let parso_core::planner::Planned::Structural { arms, dispatch } =
                planned
            else {
                unreachable!("Mode::Structural plans arms")
            };
                let mut arm_code: Vec<TokenStream2> = arms
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| {
                        // Kinds claimed by a family arm have no
                        // dispatch byte of their own (the family
                        // carries them); their standalone arms are
                        // unreachable and would emit an empty pattern.
                        (0..256usize).any(|b| dispatch[b] == (*k + 1) as u8)
                            && !decisions.merged_arms.contains(k)
                    })
                    .map(|(k, arm)| {
                        structural_arm_code(arm, &dispatch, k, &runtime, &decisions)
                    })
                    .collect();
                if !decisions.merged_arms.is_empty() {
                    arm_code.push(structural_single_byte_arm(
                        &decisions.merged_arms,
                        &dispatch,
                    ));
                }
                // The wildcard's expected set: every byte that starts
                // some token — the filtered start row, baked as a
                // constant.
                let starts: Vec<u8> = (0..256u32)
                    .filter(|&b| dispatch[b as usize] != 0)
                    .map(|b| b as u8)
                    .collect();
                let starts_set = byte_set_expr(&runtime, starts);
                quote! {
                    /// simdjson-style stage 1 for this grammar (the
                    /// shape gate ran at compile time), emitted as
                    /// code — constant arms, no descriptor to
                    /// interpret: one validating pass, one
                    /// `(start, end)` pair per token (eight bytes)
                    /// with the token's kind beside it — the kind the
                    /// scan itself resolved, so no second walk and no
                    /// first-byte tables exist to drift from it.
                    /// Errors carry token-start offsets, the same
                    /// convention as [`lex`].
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
                    // was 1% to 3% more instructions.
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
                        'outer: while i < bytes.len() {
                            #structural_ws_skip
                            if i >= bytes.len() {
                                break;
                            }
                            let start = i;
                            match bytes[i] {
                                #(#arm_code)*
                                _ => {
                                    const STARTS: #runtime::lex::ByteSet =
                                        #starts_set;
                                    return ::core::result::Result::Err(
                                        #runtime::lex::LexError {
                                            offset: start,
                                            expected: #runtime::lex::Expected::Bytes(STARTS),
                                            found: ::core::option::Option::Some(bytes[start]),
                                        },
                                    )
                                }
                            }
                        }
                        ::core::result::Result::Ok(())
                    }
                }
            },
        )
        // Tokens the scan has no shape for, a name with its keywords taken
        // out: the whole input by [`lex`], which falls to the automaton
        // where a first byte doesn't settle a token, so that whatever asks
        // for a lexer's tokens at once has them of any lexer.
        .unwrap_or_else(|| {
            quote! {
                /// The whole input as tokens: [`lex`], this lexer's tokens
                /// having no shape the one-pass scan takes.
                pub fn structural(
                    input: &str,
                ) -> ::core::result::Result<Structural, #runtime::lex::LexError> {
                    lex(input)
                }
            }
        })
    };

    // Group code: run scans + literal comparisons + the walk-back,
    // exactly the algorithm of `shape::scan`, unrolled per group —
    // once per tail over the same plan.
    let group_arms =
        group_arms_code(&plan, &variants, &runtime, Tail::Batch, decisions.body_skip);
    let pull_group_arms =
        group_arms_code(&plan, &variants, &runtime, Tail::Pull, decisions.body_skip);

    // Class-table consts for every run member, escape tables for every
    // delimited member, and the SWAR helper when any delimited exists.
    let mut emitted_tables: Vec<(Ident, Vec<bool>)> = Vec::new();
    let mut escape_needles: Vec<(Ident, Vec<u8>)> = Vec::new();
    let mut any_delimited = false;
    for group in &plan.groups {
        for m in &group.members {
            match m {
                parso_core::shape::Member::Run { kind, run } => {
                    let table_name =
                        format_ident!("__PARSO_CLASS_{}", variants[*kind]);
                    let table: Vec<bool> = (0..256u32)
                        .map(|b| {
                            run.high_continues && b >= 0x80
                                || b < 128
                                    && run.class.contains(
                                        &char::from_u32(b).expect("ascii"),
                                    )
                        })
                        .collect();
                    if !emitted_tables.iter().any(|(n, _)| *n == table_name) {
                        emitted_tables.push((table_name, table));
                    }
                }
                parso_core::shape::Member::Delimited { kind, d } => {
                    any_delimited = true;
                    // The escape tier's structural half: the body-exit
                    // bytes, baked for the writers (the format joins
                    // its policy bytes around them — see
                    // parso-core's escape module).
                    escape_needles.push((
                        format_ident!(
                            "ESCAPE_NEEDLES_{}",
                            variants[*kind]
                        ),
                        d.needles.clone(),
                    ));
                    if let Some((_, kinds)) = &d.escapes {
                        if let Some(follows) = kinds.iter().find_map(|k| {
                            match k {
                                parso_core::shape::Escape::Simple(f) => {
                                    Some(f.clone())
                                }
                                _ => None,
                            }
                        }) {
                            let table_name = format_ident!(
                                "__PARSO_FOLLOW_{}",
                                variants[*kind]
                            );
                            let table: Vec<bool> = (0..256u32)
                                .map(|b| {
                                    let c =
                                        char::from_u32(b).expect("ascii");
                                    follows.contains(&c)
                                })
                                .collect();
                            emitted_tables.push((table_name, table));
                        }
                        if let Some((_, digits, _)) = kinds.iter().find_map(|k| {
                            match k {
                                parso_core::shape::Escape::Hex {
                                    marker,
                                    digits,
                                    count,
                                } => Some((*marker, digits.clone(), *count)),
                                _ => None,
                            }
                        }) {
                            let table_name = format_ident!(
                                "__PARSO_HEX_{}",
                                variants[*kind]
                            );
                            let table: Vec<bool> = (0..256u32)
                                .map(|b| {
                                    let c = char::from_u32(b).expect("ascii");
                                    digits.contains(&c)
                                })
                                .collect();
                            emitted_tables.push((table_name, table));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let class_tables: Vec<TokenStream2> = emitted_tables
        .iter()
        .map(|(table_name, table)| {
            quote! {
                #[allow(non_upper_case_globals)]
                const #table_name: [bool; 256] = [#(#table),*];
            }
        })
        .collect();
    // The body-exit bytes, baked per delimited token — the escape
    // tier's STRUCTURAL half (a lower bound for DFA-shaped bodies:
    // empty here, the format extends). Writers join their policy
    // bytes around these (parso_core::escape).
    let escape_needle_decls: Vec<TokenStream2> = escape_needles
        .iter()
        .map(|(name, needles)| {
            let n = needles.len();
            quote! {
                #[doc(hidden)]
                #[allow(non_upper_case_globals)]
                pub const #name: [u8; #n] = [#(#needles),*];
            }
        })
        .collect();
    // The fallback: inline const tables when the merged automaton fit
    // the cap — same algorithm as `MergedByteDfa::scan_at`, with the
    // run-state SWAR chunk skip emitted when the automaton has run
    // states — else the runtime engine behind a OnceLock.
    let once_lock = if merged_tables.is_none() {
        quote! {
            #[allow(non_upper_case_globals)]
            static #lexers_ident: ::std::sync::OnceLock<(
                #runtime::lex::Lexer<char>,
                #runtime::lex::ByteLexer,
            )> = ::std::sync::OnceLock::new();
        }
    } else {
        quote! {}
    };

    let batch_fallback = fallback_code(
        &merged_tables,
        Tail::Batch,
        &lexers_ident,
        &runtime,
        ws_out,
        &runtime_ws,
        &runtime_regexes,
    );
    let pull_fallback = fallback_code(
        &merged_tables,
        Tail::Pull,
        &lexers_ident,
        &runtime,
        ws_out,
        &runtime_ws,
        &runtime_regexes,
    );

    let need_inline_swar = any_delimited
        || merged_tables.as_ref().is_some_and(|m| m.any_runs);
    let swar_helper = need_inline_swar.then(|| quote! {
        #[inline]
        fn __PARSO_HAS_ZERO(v: u64) -> bool {
            v.wrapping_sub(0x0101_0101_0101_0101)
                & !v
                & 0x8080_8080_8080_8080
                != 0
        }
    });

    // Per-token marker types: `grammar!` references these so an unknown
    // token name in a grammar fails to compile with "cannot find type
    // `__token_X` in module …" — proc macros cannot enumerate another
    // macro's output, but they can name its types.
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

    let expanded = quote! {
        #vis mod #module {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            #[repr(u8)]
            pub enum #name {
                #(#variants),*
            }

            #(#markers)*

            #[allow(non_upper_case_globals)]
            const WS: [bool; 256] = [#(#ws_table),*];
            /// The ws byte set — the kernel form of `WS` (the scan
            /// primitives compare vector-wide over exactly these
            /// members); empty when the ws names non-ASCII bytes.
            #[allow(non_upper_case_globals)]
            const WS_SET: [u8; #ws_set_len] = [#(#ws_set),*];
            #[allow(non_upper_case_globals)]
            const DISPATCH: [u8; 256] = [#(#dispatch),*];
            #(#class_tables)*
            #(#escape_needle_decls)*
            #(#scanner_decls)*

            #once_lock

            #swar_helper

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

            /// The runtime `Lexer<char>` from the same parsed rules
            /// the construction checks validated at expansion — one
            /// source for the DSL's rule list, never a hand mirror.
            /// Construction is DETERMINISTIC (the checks re-run the
            /// same inputs, always Ok), so the instance is built once
            /// behind a `OnceLock` and lent out.
            #[allow(dead_code)]
            pub fn lexer() -> &'static #runtime::lex::Lexer<char> {
                static LOCK: ::std::sync::OnceLock<
                    #runtime::lex::Lexer<char>,
                > = ::std::sync::OnceLock::new();
                LOCK.get_or_init(|| {
                    #runtime::lex::Lexer::new(
                        #ws_out,
                        #runtime_ws,
                        ::std::vec![#(#runtime_regexes),*],
                    )
                    .expect("the checks validated this at expansion")
                })
            }

            /// The streaming engine: the runtime byte lexer behind a
            /// `OnceLock`, built once on FIRST STREAMING USE — the
            /// windowed walk (`ByteLexer::scan_step`, whose exact
            /// expected-set errors need the per-token tables only the
            /// runtime engine carries) lives on it. The resident paths
            /// ride the baked tables above and never touch this; the
            /// handles don't carry it either — streaming consumers
            /// borrow it from here.
            #[allow(non_upper_case_globals)]
            pub fn stepper() -> &'static #runtime::lex::ByteLexer {
                static __PARSO_STEPPER: ::std::sync::OnceLock<
                    #runtime::lex::ByteLexer,
                > = ::std::sync::OnceLock::new();
                __PARSO_STEPPER.get_or_init(|| {
                    #runtime::lex::Lexer::new(
                        #ws_out,
                        #runtime_ws,
                        ::std::vec![#(#runtime_regexes),*],
                    )
                    .expect("the checks validated this at expansion")
                    .compile_bytes()
                    .expect("automata compiled at compile time")
                })
            }

            /// The grammar-data channel: the facts snapshot (exact
            /// first-kind table, per-token byte DFAs) from the same
            /// description the emission and the checks consumed —
            /// the simd bridge's substrate, and the grammar is never
            /// re-described by hand anywhere downstream.
            pub fn __parso_facts()
            -> ::core::option::Option<
                #runtime::simd_bridge::BridgeFacts,
            > {
                #runtime::simd_bridge::bridge_facts(
                    &#runtime_ws,
                    &::std::vec![#(#runtime_regexes),*],
                )
            }

            /// One token, COMPILED: the same plan [`lex`] walks —
            /// dispatch, group arms, fallback — returning the token
            /// instead of pushing it. `start` names a byte position
            /// inside `bytes` that is not whitespace (the caller owns
            /// ws and the end check). The error is [`lex`]'s exact
            /// `LexError`; `Ok(None)` only at/after end of input.
            #[doc(hidden)]
            #[inline]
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
                match DISPATCH[bytes[start] as usize] {
                    #(#pull_group_arms)*
                    _ => {}
                }
                // Fallback: maximal munch — inline const tables
                // when the merged automaton fit the cap, the
                // runtime engine otherwise.
                #pull_fallback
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

            /// The whole-document scan, in the same struct-of-arrays
            /// shape `structural` returns: `(start, end)` span pairs
            /// beside one kind byte per token (index form — map
            /// through [`kind_of`]). Struct-of-arrays is what every
            /// consumer walks: the batch token tier serves it
            /// verbatim, and an array-of-structs intermediate cost a
            /// remap pass that profiled at a tenth of the events
            /// walk.
            pub fn lex(
                input: &str,
            ) -> ::core::result::Result<
                Structural,
                #runtime::lex::LexError,
            > {
                let bytes = input.as_bytes();
                let mut out =
                    ::std::vec::Vec::with_capacity(bytes.len() / 4 + 1);
                // Same full-length reserve as `structural`: the dense
                // grammars pay a mid-scan grow otherwise, and one byte
                // per input byte never grows past the input's own
                // footprint.
                let mut kinds =
                    ::std::vec::Vec::with_capacity(bytes.len());
                let mut pos = 0usize;
                'outer: loop {
                    #lex_ws_skip
                    if pos == bytes.len() {
                        return ::core::result::Result::Ok(Structural {
                            spans: out,
                            kinds,
                        });
                    }
                    let start = pos;
                    match DISPATCH[bytes[pos] as usize] {
                        #(#group_arms)*
                        _ => {}
                    }
                    // Fallback: maximal munch — inline const tables
                    // when the merged automaton fit the cap, the
                    // runtime engine otherwise.
                    #batch_fallback
                }
            }

            #structural_code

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
    if std::env::var_os("PARSO_DUMP").is_some() {
        eprintln!("{expanded}");
    }
    expanded
}

/// The `lexer!` lowering for an input with modes: the same kind ABI as
/// the plain path (the enum, `K_*`, `KIND_COUNT`, `kind_index`,
/// `kind_of`, the `grammar!` markers), over the runtime engine. The
/// baked scan tier is off: its mask classification does not know the
/// mode.
/// The emitted scan of a moded lexer, or nothing if some mode doesn't plan. Each mode's
/// arms are the plain emission over that mode's own kinds, and they run in a function of
/// their own until a token changes the mode, so a scan's speed choices stay per mode and
/// a mode that never changes pays for one test per token. The kinds become flat on the
/// way out, and the stack changes only between those functions.
fn moded_structural_code(
    modes: &[(Option<Vec<char>>, Vec<Re<char>>)],
    leaves: &[Vec<bool>],
    transitions: &[TokenStream2],
    runtime: &TokenStream2,
) -> Option<TokenStream2> {
    let transition_count = transitions.len();
    let mut fns = Vec::new();
    let mut calls = Vec::new();
    let mut first_kind = 0u8;
    for (m, ((ws, lowered), leaves)) in modes.iter().zip(leaves).enumerate() {
        let ws_all_ascii =
            ws.as_ref().is_none_or(|w| w.iter().all(|c| (*c as u32) < 128));
        if !ws_all_ascii {
            return None;
        }
        let ws_bytes: Vec<u8> =
            ws.iter().flatten().map(|c| *c as u32 as u8).collect();
        let parso_core::planner::Planned::Groups(lex_plan) = parso_core::planner::plan(
            lowered,
            &ws_bytes,
            parso_core::planner::Mode::Lex,
        )?
        else {
            unreachable!("Mode::Lex plans groups")
        };
        let planned = parso_core::planner::plan(
            lowered,
            &ws_bytes,
            parso_core::planner::Mode::Structural,
        );
        // A token of the mode at `start`, pushed, and round the loop again.
        let token = match planned {
            Some(planned) => {
                let decisions = parso_core::planner::decide(
                    &lex_plan,
                    Some(&planned),
                    &parso_core::planner::PlanOverrides::default(),
                )
                .ok()?;
                let parso_core::planner::Planned::Structural { arms, dispatch } = planned else {
                    unreachable!("Mode::Structural plans arms")
                };
                let mut arm_code: Vec<TokenStream2> = arms
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| {
                        (0..256usize).any(|b| dispatch[b] == (*k + 1) as u8)
                            && !decisions.merged_arms.contains(k)
                    })
                    .map(|(k, arm)| structural_arm_code(arm, &dispatch, k, runtime, &decisions))
                    .collect();
                if !decisions.merged_arms.is_empty() {
                    arm_code.push(structural_single_byte_arm(&decisions.merged_arms, &dispatch));
                }
                let starts: Vec<u8> = (0..256u32)
                    .filter(|&b| dispatch[b as usize] != 0)
                    .map(|b| b as u8)
                    .collect();
                let starts_set = byte_set_expr(runtime, starts);
                quote! {
                    match bytes[i] {
                        #(#arm_code)*
                        _ => {
                            const STARTS: #runtime::lex::ByteSet = #starts_set;
                            return ::core::result::Result::Err(
                                #runtime::lex::LexError {
                                    offset: start,
                                    expected: #runtime::lex::Expected::Bytes(STARTS),
                                    found: ::core::option::Option::Some(bytes[start]),
                                },
                            )
                        }
                    }
                }
            }
            // Tokens the scan has no shape for, numbers and dates that start
            // alike: the mode's merged automaton, walked from its tables. It
            // is every mode's tokens by definition, so a mode that plans no
            // scan costs the lexer its speed there and nothing else.
            None => {
                if std::env::var_os("PARSO_DUMP").is_some() {
                    eprintln!("mode {m} doesn't plan a structural scan and is read from its automaton's tables");
                }
                let merged = parso_core::modes::mode_automaton(ws.as_deref(), lowered);
                merged.as_ref()?;
                let walk = fallback_code(
                    &merged,
                    Tail::Pull,
                    &format_ident!("__unused"),
                    runtime,
                    ' ',
                    &TokenStream2::new(),
                    &[],
                );
                quote! {
                    #[inline]
                    fn token(
                        bytes: &[u8],
                        start: usize,
                    ) -> ::core::result::Result<
                        ::core::option::Option<(u8, usize)>,
                        #runtime::lex::LexError,
                    > {
                        #walk
                    }
                    if let ::core::option::Option::Some((kind, len)) = token(bytes, start)? {
                        out.push((start as u32, (start + len) as u32));
                        kinds.push(kind);
                        i = start + len;
                    }
                }
            }
        };
        let ws_skip = ws.as_ref().map(|_| ws_skip_code(runtime, true, quote! { i }));
        let ws_table: Vec<bool> =
            (0..=255u8).map(|b| ws_bytes.contains(&b)).collect();
        let leave_table: Vec<bool> =
            (0..256usize).map(|k| leaves.get(k).copied().unwrap_or(false)).collect();
        let f = format_ident!("__mode_{}", m);
        let count = lowered.len() as u8;
        fns.push(quote! {
            #[allow(unused_labels, unused_variables)]
            fn #f(
                bytes: &[u8],
                from: usize,
                out: &mut ::std::vec::Vec<(u32, u32)>,
                kinds: &mut ::std::vec::Vec<u8>,
            ) -> ::core::result::Result<usize, #runtime::lex::LexError> {
                #[allow(non_upper_case_globals, dead_code)]
                const WS: [bool; 256] = [#(#ws_table),*];
                const LEAVES: [bool; 256] = [#(#leave_table),*];
                let mut seen = kinds.len();
                let mut i = from;
                'outer: loop {
                    // The arms push this mode's own kinds. The last one becomes flat
                    // here, once, and says whether the mode ends with it.
                    if kinds.len() > seen {
                        seen = kinds.len();
                        let k = kinds[seen - 1];
                        kinds[seen - 1] = k + #first_kind;
                        if LEAVES[k as usize] {
                            return ::core::result::Result::Ok(i);
                        }
                    }
                    if i >= bytes.len() {
                        break;
                    }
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
        first_kind += count;
    }
    Some(quote! {
        /// One scan's tokens: spans and flat kinds, side by side.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Structural {
            pub spans: ::std::vec::Vec<(u32, u32)>,
            pub kinds: ::std::vec::Vec<u8>,
        }

        #(#fns)*

        /// Scans the whole input, the tokens and verdict of [`stepper`]'s `lex_str`, as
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
    let mut names: Vec<String> = vec!["main".to_string()];
    for mode in &parsed.modes {
        let name = mode.name.to_string();
        if names.contains(&name) {
            return syn::Error::new(
                mode.name.span(),
                format!("mode `{name}` is declared twice (`main` is the top level)"),
            )
            .to_compile_error();
        }
        names.push(name);
        modes.push(Lowered {
            ws: mode.ws.as_ref(),
            tokens: mode.tokens.iter().map(|(n, e, t)| (n, e, t)).collect(),
        });
    }

    let variants: Vec<&Ident> =
        modes.iter().flat_map(|m| m.tokens.iter().map(|t| t.0)).collect();
    for (i, v) in variants.iter().enumerate() {
        if variants[..i].contains(v) {
            return syn::Error::new(
                v.span(),
                "duplicate token name: a token belongs to exactly one mode",
            )
            .to_compile_error();
        }
    }
    if variants.len() > 254 {
        return syn::Error::new(
            parsed.name.span(),
            "a lexer declares at most 254 tokens across its modes — kind \
             255 is the none sentinel (FIRST_KIND/TK_END)",
        )
        .to_compile_error();
    }

    use parso_core::modes::{Mode, ModeToken, ModedLexer, Transition};
    let mut transition_codes: Vec<TokenStream2> = Vec::new();
    let mut checked_modes = Vec::with_capacity(modes.len());
    let mut mode_code = Vec::with_capacity(modes.len());
    for mode in &modes {
        let ws = match mode.ws {
            None => None,
            Some(expr) => {
                let chars = match ws_chars(expr) {
                    Ok(c) => c,
                    Err(e) => return e.to_compile_error(),
                };
                let sep = chars.into_iter().min().expect("ws_chars is nonempty");
                Some((sep, expr))
            }
        };
        let mut tokens = Vec::with_capacity(mode.tokens.len());
        let mut token_code = Vec::with_capacity(mode.tokens.len());
        for (_, expr, then) in &mode.tokens {
            let (transition, transition_code) = match then {
                Then::Stay => (
                    Transition::Stay,
                    quote! { #runtime::modes::Transition::Stay },
                ),
                Then::Pop => (
                    Transition::Pop,
                    quote! { #runtime::modes::Transition::Pop },
                ),
                Then::Push(target) | Then::Goto(target) => {
                    let Some(index) =
                        names.iter().position(|n| target == n)
                    else {
                        return syn::Error::new(
                            target.span(),
                            format!("no mode is named `{target}`"),
                        )
                        .to_compile_error();
                    };
                    if matches!(then, Then::Goto(_)) {
                        (
                            Transition::Goto(index),
                            quote! { #runtime::modes::Transition::Goto(#index) },
                        )
                    } else {
                        (
                            Transition::Push(index),
                            quote! { #runtime::modes::Transition::Push(#index) },
                        )
                    }
                }
            };
            tokens.push(ModeToken { re: to_re(expr), then: transition });
            transition_codes.push(transition_code.clone());
            let re = to_tokens(expr, runtime);
            token_code.push(quote! {
                #runtime::modes::ModeToken { re: #re, then: #transition_code }
            });
        }
        let ws_code = match &ws {
            None => quote! { ::core::option::Option::None },
            Some((sep, expr)) => {
                let re = to_tokens(expr, runtime);
                quote! { ::core::option::Option::Some((#sep, #re)) }
            }
        };
        checked_modes.push(Mode {
            ws: ws.map(|(sep, expr)| (sep, to_re(expr))),
            tokens,
        });
        mode_code.push(quote! {
            #runtime::modes::Mode {
                ws: #ws_code,
                tokens: ::std::vec![#(#token_code),*],
            }
        });
    }
    if let Err(e) = ModedLexer::new(checked_modes) {
        return syn::Error::new(
            parsed.name.span(),
            format!(
                "the lexer fails construction: {e} (modes count from 0, the \
                 top level; tokens count across modes in declaration order)"
            ),
        )
        .to_compile_error();
    }

    // The scan tier, when every mode plans: each mode is a plain structural scan that
    // returns when one of its tokens changes the mode.
    let structural_code = {
        let mode_inputs: Vec<(Option<Vec<char>>, Vec<Re<char>>)> = modes
            .iter()
            .map(|m| {
                let ws = m.ws.map(|e| ws_chars(e).unwrap_or_default());
                (ws, m.tokens.iter().map(|t| to_re(t.1)).collect())
            })
            .collect();
        let mode_thens: Vec<Vec<bool>> = modes
            .iter()
            .map(|m| m.tokens.iter().map(|t| !matches!(t.2, Then::Stay)).collect())
            .collect();
        moded_structural_code(&mode_inputs, &mode_thens, &transition_codes, runtime)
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
    let markers = variants.iter().map(|v| {
        let marker = format_ident!("__token_{}", v);
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub struct #marker;
        }
    });
    let kind_count = variants.len();
    let expanded = quote! {
        #vis mod #module {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            #[repr(u8)]
            pub enum #name {
                #(#variants),*
            }

            #(#markers)*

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

            /// The runtime moded lexer from the rules the checks
            /// validated at expansion, built once.
            #[allow(dead_code)]
            pub fn lexer() -> &'static #runtime::modes::ModedLexer<char> {
                static LOCK: ::std::sync::OnceLock<
                    #runtime::modes::ModedLexer<char>,
                > = ::std::sync::OnceLock::new();
                LOCK.get_or_init(|| {
                    #runtime::modes::ModedLexer::new(::std::vec![#(#mode_code),*])
                        .expect("the checks validated this at expansion")
                })
            }

            // What a walk of a mode's tables looks for a run's end with.
            #[allow(dead_code)]
            #[inline]
            fn __PARSO_HAS_ZERO(v: u64) -> bool {
                v.wrapping_sub(0x0101_0101_0101_0101) & !v & 0x8080_8080_8080_8080 != 0
            }

            #structural_code

            /// The byte engine, built once on first use.
            #[allow(dead_code)]
            pub fn stepper() -> &'static #runtime::modes::ModedByteLexer {
                static LOCK: ::std::sync::OnceLock<
                    #runtime::modes::ModedByteLexer,
                > = ::std::sync::OnceLock::new();
                LOCK.get_or_init(|| {
                    lexer()
                        .compile_bytes()
                        .expect("a mode's automaton exceeded the state limit")
                })
            }
        }
    };
    if std::env::var_os("PARSO_DUMP").is_some() {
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

/// One sequence element before sugar lowering.
#[derive(Clone)]
enum SeqItem {
    Char(char),
    Ref(Ident),
    /// `[ … ]`, `x?`, `( … )?` — optional.
    Opt(Vec<SeqItem>),
    /// `( … )*` / `( … )+`, `x*` / `x+`.
    Rep { items: Vec<SeqItem>, plus: bool },
    /// `( a | b )` — wraps in a fresh nonterminal.
    Group(Vec<Vec<SeqItem>>),
    /// `sep(x, ',')` / `sep1(x, ',')` — items with a separator between
    /// them and none after the last; `plus` needs at least one item.
    Sep { item: Vec<SeqItem>, sep: Vec<SeqItem>, plus: bool },
    /// A tier of a rule that has them, by its nonterminal's name: what a
    /// production's own rule becomes at its ends, and a tier's name
    /// wherever it is said.
    Tier(String),
}

/// The label of the production that takes a tier to the next one. No
/// rule can write it.
const NEXT_TIER: &str = "$next";

/// How the operators of a tier group: `a - b - c` from the left, `a -> b
/// -> c` from the right, `a == b == c` not at all.
#[derive(Clone, Copy, PartialEq)]
enum Assoc {
    Left,
    Right,
    None,
}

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
fn parse_alts(body: ParseStream<'_>, label_spans: &mut Vec<(String, proc_macro2::Span)>) -> syn::Result<Vec<(Vec<SeqItem>, String)>> {
    let mut alts = Vec::new();
    while !body.is_empty() && peek_tier(body).is_none() {
        let items = parse_seq(body)?;
        body.parse::<Token![=]>()?;
        let prod: syn::LitStr = body.parse()?;
        if body.peek(Token![,]) {
            body.parse::<Token![,]>()?;
        }
        if !label_spans.iter().any(|(l, _)| *l == prod.value()) {
            label_spans.push((prod.value(), prod.span()));
        }
        alts.push((items, prod.value()));
    }
    Ok(alts)
}

/// Every name in `items` that is a tier's, as that tier.
fn name_tiers(items: &mut [SeqItem], named: &[(String, String)]) {
    for item in items {
        match item {
            SeqItem::Ref(id) => {
                if let Some((_, nt)) = named.iter().find(|(name, _)| id == name) {
                    *item = SeqItem::Tier(nt.clone());
                }
            }
            SeqItem::Char(_) | SeqItem::Tier(_) => {}
            SeqItem::Opt(inner) | SeqItem::Rep { items: inner, .. } => name_tiers(inner, named),
            SeqItem::Group(alts) => alts.iter_mut().for_each(|alt| name_tiers(alt, named)),
            SeqItem::Sep { item, sep, .. } => {
                name_tiers(item, named);
                name_tiers(sep, named);
            }
        }
    }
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
    /// `steps;`: the productions as positions a reader moves through.
    steps: Option<proc_macro2::Span>,
    /// `reader;`: a cursor of the grammar's own for a reader by hand.
    reader: Option<proc_macro2::Span>,
    rules: Vec<(Ident, Vec<(Vec<SeqItem>, String)>)>,
    /// The tiers of rules that have them, the first aside, which is the
    /// rule: `(nonterminal, rule, productions)`.
    tiers: Vec<(String, String, Vec<(Vec<SeqItem>, String)>)>,
}

fn parse_seq(input: ParseStream<'_>) -> syn::Result<Vec<SeqItem>> {
    let mut items = Vec::new();
    while !(input.is_empty()
        || input.peek(Token![=])
        || input.peek(Token![,])
        || input.peek(Token![|]))
    {
        if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            items.push(SeqItem::Opt(parse_seq(&content)?));
        } else if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            let mut alts: Vec<Vec<SeqItem>> = vec![Vec::new()];
            while !content.is_empty() {
                if content.peek(Token![|]) {
                    content.parse::<Token![|]>()?;
                    alts.push(Vec::new());
                    continue;
                }
                let mut inner = Vec::new();
                while !content.is_empty() && !content.peek(Token![|]) {
                    inner.extend(parse_seq(&content)?);
                }
                alts.last_mut().unwrap().extend(inner);
            }
            if input.peek(Token![*]) || input.peek(Token![+]) {
                let plus = input.peek(Token![+]);
                if plus {
                    input.parse::<Token![+]>()?;
                } else {
                    input.parse::<Token![*]>()?;
                }
                let mut all = alts;
                if all.len() > 1 {
                    return Err(syn::Error::new(
                        input.span(),
                        "repetition groups cannot contain `|`",
                    ));
                }
                items.push(SeqItem::Rep { items: all.remove(0), plus });
            } else if input.peek(Token![?]) {
                input.parse::<Token![?]>()?;
                items.push(SeqItem::Opt(if alts.len() > 1 {
                    vec![SeqItem::Group(alts)]
                } else {
                    alts.remove(0)
                }));
            } else if alts.len() > 1 {
                items.push(SeqItem::Group(alts));
            } else {
                items.extend(alts.remove(0));
            }
        } else if input.peek(syn::LitChar) {
            let c: syn::LitChar = input.parse()?;
            items.push(postfix(input, SeqItem::Char(c.value()))?);
        } else if let Some(plus) = peek_sep(input) {
            input.parse::<Ident>()?;
            let content;
            syn::parenthesized!(content in input);
            let item = parse_seq(&content)?;
            if item.is_empty() {
                return Err(content.error("a separated list needs an item before the `,`"));
            }
            if !content.peek(Token![,]) {
                return Err(content.error("expected `,` and then the separator"));
            }
            content.parse::<Token![,]>()?;
            let sep = parse_seq(&content)?;
            if sep.is_empty() {
                return Err(content.error(
                    "a separated list needs a separator; for none, write `x*` or `x+`",
                ));
            }
            if !content.is_empty() {
                return Err(content.error("expected `)` after the separator"));
            }
            items.push(SeqItem::Sep { item, sep, plus });
        } else {
            let id: Ident = input.parse()?;
            items.push(postfix(input, SeqItem::Ref(id))?);
        }
    }
    Ok(items)
}

/// `sep(` or `sep1(` next: a separated list, and whether it needs an item.
/// A rule may still be called `sep`; only the call shape is taken.
fn peek_sep(input: ParseStream<'_>) -> Option<bool> {
    let fork = input.fork();
    let id: Ident = fork.parse().ok()?;
    if !fork.peek(syn::token::Paren) {
        return None;
    }
    match id.to_string().as_str() {
        "sep" => Some(false),
        "sep1" => Some(true),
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
            steps: None,
            reader: None,
            rules: Vec::new(),
            tiers: Vec::new(),
            label_spans: Vec::new(),
        };
        // A tier that has a name, and the nonterminal it is.
        let mut named: Vec<(String, String)> = Vec::new();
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
                    let mut blocks: Vec<(Assoc, Vec<(Vec<SeqItem>, String)>)> = Vec::new();
                    let mut names: Vec<Option<Ident>> = Vec::new();
                    while let Some(assoc) = peek_tier(&body) {
                        let _: Ident = body.parse()?;
                        names.push(body.parse()?);
                        let tier;
                        let brace = syn::braced!(tier in body);
                        let alts = parse_alts(&tier, &mut out.label_spans)?;
                        if alts.is_empty() || !tier.is_empty() {
                            return Err(syn::Error::new(brace.span.join(), "a tier is productions, at least one, and no tier"));
                        }
                        blocks.push((assoc, alts));
                    }
                    let alts = parse_alts(&body, &mut out.label_spans)?;
                    if !body.is_empty() {
                        return Err(body.error("tiers stand before the productions that are in none"));
                    }
                    if alts.is_empty() {
                        let what = if blocks.is_empty() {
                            "a rule needs at least one alternative"
                        } else {
                            "after its tiers a rule needs the productions that are in none: what an operand is at its tightest"
                        };
                        return Err(syn::Error::new(rule.span(), what));
                    }
                    if blocks.is_empty() {
                        out.rules.push((rule, alts));
                        continue;
                    }
                    let tier_nt = |i: usize| if i == 0 { rule.to_string() } else { format!("{rule}$lvl{i}") };
                    let tier_item = |i: usize| if i == 0 { SeqItem::Ref(rule.clone()) } else { SeqItem::Tier(tier_nt(i)) };
                    for (i, name) in names.iter().enumerate() {
                        if let Some(name) = name {
                            if named.iter().any(|(n, _)| name == n) {
                                return Err(syn::Error::new(name.span(), "two tiers have this name"));
                            }
                            named.push((name.to_string(), tier_nt(i)));
                        }
                    }
                    let count = blocks.len();
                    for (i, (assoc, mut alts)) in blocks.into_iter().enumerate() {
                        for (items, _) in &mut alts {
                            let own = |item: &SeqItem| matches!(item, SeqItem::Ref(id) if *id == rule);
                            if items.len() == 1 && own(&items[0]) {
                                return Err(syn::Error::new(rule.span(), "a production of a tier that is the rule alone: the next tier is reached without one"));
                            }
                            let last = items.len() - 1;
                            if own(&items[0]) {
                                items[0] = tier_item(if assoc == Assoc::Left { i } else { i + 1 });
                            }
                            if last > 0 && own(&items[last]) {
                                items[last] = tier_item(if assoc == Assoc::Right { i } else { i + 1 });
                            }
                        }
                        alts.push((vec![tier_item(i + 1)], NEXT_TIER.to_string()));
                        if i == 0 {
                            out.rules.push((rule.clone(), alts));
                        } else {
                            out.tiers.push((tier_nt(i), rule.to_string(), alts));
                        }
                    }
                    out.tiers.push((tier_nt(count), rule.to_string(), alts));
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
        for (_, alts) in &mut out.rules {
            alts.iter_mut().for_each(|(items, _)| name_tiers(items, &named));
        }
        for (_, _, alts) in &mut out.tiers {
            alts.iter_mut().for_each(|(items, _)| name_tiers(items, &named));
        }
        Ok(out)
    }
}

/// A lowering row: `(node, nt, prod, symbols)` with symbols over the
/// core `Sym` vocabulary.
type Row = (
    String,
    String,
    Option<String>,
    Vec<parso_core::cfg::Sym<char, String, String>>,
);

/// Lowers one sequence, emitting fresh-nt rows into `rows`.
fn lower_seq(
    items: &[SeqItem],
    rule: &str,
    rows: &mut Vec<Row>,
    rule_names: &std::collections::BTreeSet<String>,
    token_refs: &mut Vec<String>,
    counter: &mut usize,
) -> Vec<parso_core::cfg::Sym<char, String, String>> {
    use parso_core::cfg::Sym;
    let mut syms = Vec::new();
    for item in items {
        match item {
            SeqItem::Char(c) => syms.push(Sym::Exact(*c)),
            SeqItem::Tier(nt) => syms.push(Sym::NonTerm(nt.clone())),
            SeqItem::Ref(id) => {
                let name = id.to_string();
                if rule_names.contains(&name) {
                    syms.push(Sym::NonTerm(name));
                } else {
                    token_refs.push(name.clone());
                    syms.push(Sym::Payload(name));
                }
            }
            SeqItem::Opt(inner) => {
                let nt = format!("{rule}$opt{}", fresh(counter));
                let body =
                    lower_seq(inner, rule, rows, rule_names, token_refs, counter);
                rows.push((nt.clone(), nt.clone(), Some("empty".into()), vec![]));
                rows.push((nt.clone(), nt.clone(), Some("some".into()), body));
                syms.push(Sym::NonTerm(nt));
            }
            SeqItem::Rep { items: inner, plus } => {
                let nt = format!("{rule}$rep{}", fresh(counter));
                let body =
                    lower_seq(inner, rule, rows, rule_names, token_refs, counter);
                let mut more = body.clone();
                more.push(Sym::NonTerm(nt.clone()));
                if *plus {
                    rows.push((nt.clone(), nt.clone(), Some("one".into()), body));
                } else {
                    rows.push((nt.clone(), nt.clone(), Some("empty".into()), vec![]));
                }
                rows.push((nt.clone(), nt.clone(), Some("more".into()), more));
                syms.push(Sym::NonTerm(nt));
            }
            SeqItem::Sep { item, sep, plus } => {
                // `x (s x)*` behind one nonterminal, the tail behind
                // another: after a separator an item has to follow, so
                // no trailing separator, and one token of lookahead
                // tells every production apart.
                let n = fresh(counter);
                let nt = format!("{rule}$sep{n}");
                let tail = format!("{rule}$tail{n}");
                let body = lower_seq(item, rule, rows, rule_names, token_refs, counter);
                let between = lower_seq(sep, rule, rows, rule_names, token_refs, counter);
                let mut more = between;
                more.extend(body.iter().cloned());
                more.push(Sym::NonTerm(tail.clone()));
                rows.push((tail.clone(), tail.clone(), Some("empty".into()), vec![]));
                rows.push((tail.clone(), tail.clone(), Some("more".into()), more));
                let mut some = body;
                some.push(Sym::NonTerm(tail));
                if !*plus {
                    rows.push((nt.clone(), nt.clone(), Some("empty".into()), vec![]));
                }
                rows.push((nt.clone(), nt.clone(), Some("some".into()), some));
                syms.push(Sym::NonTerm(nt));
            }
            SeqItem::Group(alts) => {
                // A group wraps in a fresh nonterminal with one
                // `alt{i}` production per alternative: the core model
                // keys productions by (node, prod), so two symbol
                // sequences cannot share the enclosing rule's prod
                // name.
                let nt = format!("{rule}$grp{}", fresh(counter));
                for (i, alt) in alts.iter().enumerate() {
                    let body =
                        lower_seq(alt, rule, rows, rule_names, token_refs, counter);
                    rows.push((
                        nt.clone(),
                        nt.clone(),
                        Some(format!("alt{i}")),
                        body,
                    ));
                }
                syms.push(Sym::NonTerm(nt));
            }
        }
    }
    syms
}

/// The first place each name in `items` is written, sugar looked into.
fn collect_ref_spans(items: &[SeqItem], out: &mut Vec<(String, proc_macro2::Span)>) {
    for item in items {
        match item {
            SeqItem::Char(_) | SeqItem::Tier(_) => {}
            SeqItem::Ref(id) => {
                if !out.iter().any(|(n, _)| id == n) {
                    out.push((id.to_string(), id.span()));
                }
            }
            SeqItem::Opt(inner) | SeqItem::Rep { items: inner, .. } => collect_ref_spans(inner, out),
            SeqItem::Group(alts) => alts.iter().for_each(|alt| collect_ref_spans(alt, out)),
            SeqItem::Sep { item, sep, .. } => {
                collect_ref_spans(item, out);
                collect_ref_spans(sep, out);
            }
        }
    }
}

/// `<prefix><name>` with the span of where a rule names `name`.
fn spanned_token(prefix: &str, name: &str, spans: &[(String, proc_macro2::Span)]) -> Ident {
    let span = spans.iter().find(|(n, _)| n == name).map_or_else(proc_macro2::Span::call_site, |(_, s)| *s);
    Ident::new(&format!("{prefix}{name}"), span)
}

fn fresh(counter: &mut usize) -> usize {
    *counter += 1;
    *counter
}

#[proc_macro]
pub fn grammar(input: TokenStream) -> TokenStream {
    grammar_tokens(input.into()).into()
}

/// `grammar!` on tokens, which a test can make.
fn grammar_tokens(raw: TokenStream2) -> TokenStream2 {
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
/// `parse(&str) -> Result<Root, SyntaxError>`.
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
#[proc_macro]
pub fn parser(input: TokenStream) -> TokenStream {
    parser_tokens(input.into()).into()
}

/// `parser!` on tokens, which a test can make.
fn parser_tokens(input: TokenStream2) -> TokenStream2 {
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
        Ok(parsed) => expand_grammar(parsed),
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
    parser::wrap(&lowered.vis, &lowered.name, lexer, grammar, !grammar_refused, lowered.reader)
}

fn expand_grammar(parsed: GrammarInput) -> TokenStream2 {
    let runtime = match resolve_runtime() {
        Ok(r) => r,
        Err(e) => return e.to_compile_error(),
    };
    let start = match &parsed.start {
        Some(s) => s,
        None => {
            return syn::Error::new(parsed.name.span(), "grammar! needs `start <rule>;`")
                .to_compile_error()
        }
    };
    let rule_names: std::collections::BTreeSet<String> =
        parsed.rules.iter().map(|(id, _)| id.to_string()).collect();
    if rule_names.len() != parsed.rules.len() {
        // Find the duplicate for a precise message.
        for (i, (id, _)) in parsed.rules.iter().enumerate() {
            if parsed.rules[i + 1..].iter().any(|(other, _)| other == id) {
                return syn::Error::new(id.span(), "duplicate rule").to_compile_error();
            }
        }
        unreachable!()
    }
    if !rule_names.contains(&start.to_string()) {
        return syn::Error::new(start.span(), "start names no rule").to_compile_error();
    }

    // ---- the scanner↔parser bridge (C1's syntactic half) --------
    // Presence-gated: zero `terminal` declarations keep today's
    // linkage (payload markers only — pure-CFG grammars and formats
    // not yet migrated ride undeclared); any declaration opts the
    // WHOLE grammar into closure discipline. The value proof
    // (bijection + spellings) runs at runtime construction
    // (parso_core::compat::Bridge); these are the checks the macro
    // can see.
    // A grammar that asks for a reader over a lexer is tied to its
    // kinds by its payloads alone where it has no exact terminal: a
    // format whose every token carries something, protobuf's.
    let strict_bridge =
        !parsed.terminals.is_empty() || (parsed.reader.is_some() && parsed.tokens_path.is_some());
    if strict_bridge && parsed.tokens_path.is_none() {
        return syn::Error::new(
            parsed.name.span(),
            "terminal declarations need a `tokens <module>;` path — \
             they name variants of a lexer!",
        )
        .to_compile_error();
    }
    {
        let mut seen_char = std::collections::BTreeSet::new();
        let mut seen_var = std::collections::BTreeSet::new();
        for (c, id) in &parsed.terminals {
            if !seen_char.insert(*c) {
                return syn::Error::new(
                    id.span(),
                    format!("terminal '{c}' is declared twice — one \
                             char, one token"),
                )
                .to_compile_error();
            }
            if !seen_var.insert(id.to_string()) {
                return syn::Error::new(
                    id.span(),
                    format!(
                        "`{id}` backs two terminals — one token, one \
                         terminal",
                    ),
                )
                .to_compile_error();
            }
            if rule_names.contains(&id.to_string()) {
                return syn::Error::new(
                    id.span(),
                    format!("`{id}` is a rule, not a lexer token"),
                )
                .to_compile_error();
            }
        }
    }

    // Lower every rule, distributing groups first.
    let mut rows: Vec<Row> = Vec::new();
    let mut token_refs: Vec<String> = Vec::new();
    let mut counter = 0usize;
    for (rule, alts) in &parsed.rules {
        let rule_name = rule.to_string();
        let mut seen_prods = std::collections::BTreeSet::new();
        for (items, prod) in alts {
            if !seen_prods.insert(prod.clone()) {
                return syn::Error::new(
                    rule.span(),
                    format!("duplicate production `{prod}` in rule `{rule_name}`"),
                )
                .to_compile_error();
            }
            let syms = lower_seq(
                items,
                &rule_name,
                &mut rows,
                &rule_names,
                &mut token_refs,
                &mut counter,
            );
            rows.push((rule_name.clone(), rule_name.clone(), Some(prod.clone()), syms));
        }
    }
    // The tiers of a rule are nonterminals of their own, and what sugar
    // lowers to in them is named after the rule.
    for (nt, rule, alts) in &parsed.tiers {
        for (items, prod) in alts {
            let syms = lower_seq(items, rule, &mut rows, &rule_names, &mut token_refs, &mut counter);
            rows.push((nt.clone(), nt.clone(), Some(prod.clone()), syms));
        }
    }

    // Unreachable rules: the start's closure over NonTerm edges.
    let mut reach = std::collections::BTreeSet::new();
    reach.insert(start.to_string());
    let mut changed = true;
    while changed {
        changed = false;
        for (_, nt, _, syms) in &rows {
            if reach.contains(nt) {
                for sym in syms {
                    if let parso_core::cfg::Sym::NonTerm(n) = sym {
                        if reach.insert(n.clone()) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    for (rule, _) in &parsed.rules {
        let name = rule.to_string();
        if !reach.contains(&name) {
            return syn::Error::new(rule.span(), "unreachable rule").to_compile_error();
        }
    }

    // The bridge's vocabulary checks (still presence-gated): every
    // exact char the rules use is declared, every declaration is
    // used, and a variant cannot be both an exact terminal and a
    // payload.
    if strict_bridge {
        let declared: std::collections::BTreeSet<char> =
            parsed.terminals.iter().map(|(c, _)| *c).collect();
        let used: std::collections::BTreeSet<char> = rows
            .iter()
            .flat_map(|(_, _, _, syms)| syms.iter())
            .filter_map(|s| match s {
                parso_core::cfg::Sym::Exact(c) => Some(*c),
                _ => None,
            })
            .collect();
        for c in &used {
            if !declared.contains(c) {
                return syn::Error::new(
                    parsed.name.span(),
                    format!(
                        "the grammar uses '{c}' but no `terminal \
                         '{c}' = …;` declares it — closure \
                         discipline is on: declare every exact \
                         terminal",
                    ),
                )
                .to_compile_error();
            }
        }
        for (c, id) in &parsed.terminals {
            if !used.contains(c) {
                return syn::Error::new(
                    id.span(),
                    format!(
                        "terminal '{c}' (`{id}`) is declared but no \
                         rule uses it — dead vocabulary",
                    ),
                )
                .to_compile_error();
            }
            if token_refs.contains(&id.to_string()) {
                return syn::Error::new(
                    id.span(),
                    format!(
                        "`{id}` cannot be both an exact terminal and \
                         a payload (it is also used bare in a rule)",
                    ),
                )
                .to_compile_error();
            }
        }
    }

    // Compile-time construction: the same engine the runtime uses.
    use parso_core::cfg::{Grammar, Sym};
    let core_rows: Vec<(
        &str,
        &str,
        Option<&str>,
        Vec<Sym<char, &str, &str>>,
    )> = rows
        .iter()
        .map(|(node, nt, prod, syms)| {
            (
                node.as_str(),
                nt.as_str(),
                prod.as_deref(),
                syms.iter().map(sym_ref).collect(),
            )
        })
        .collect();
    let grammar: Grammar<char, &str, &str, &str, &str> =
        match Grammar::from_prods(core_rows) {
            Ok(g) => g,
            Err(e) => {
                return syn::Error::new(
                    parsed.name.span(),
                    format!("the grammar fails construction: {e}"),
                )
                .to_compile_error()
            }
        };
    let start_str = start.to_string();
    if let Err(e) = grammar.validate(&start_str.as_str()) {
        return syn::Error::new(
            parsed.name.span(),
            format!("the grammar fails validation: {e}"),
        )
        .to_compile_error();
    }
    // The ambiguity stance (the original's `contextFree`: reject at
    // construction, never resolve silently). First the empty-language
    // gate — the exact productivity fixed point, because an
    // LR-promotable grammar can still derive nothing. Then: LR(1)-
    // conflict-free promotion is itself an unambiguity proof — those
    // grammars pay nothing more. Anything the promotion declines (a
    // conflict, or the state cap) must pass the noncanonical test, a
    // proof that reaches past LR(1). What no proof clears is a COMPILE
    // ERROR, with a witness when the search finds one: a clean bounded
    // search is not acceptance, or a grammar ambiguous one token past
    // the bound would slip through. The core `Grammar` + forest engine
    // remain the permissive tier for callers that want ambiguity
    // surfaced instead of rejected.
    let dump = std::env::var_os("PARSO_DUMP").is_some();
    let start_nt = start_str.as_str();
    let describe_sym = |sym: &parso_core::cfg::Sym<char, &str, &str>| match sym {
        parso_core::cfg::Sym::Exact(c) => format!("'{c}'"),
        parso_core::cfg::Sym::Payload(p) => p.to_string(),
        parso_core::cfg::Sym::NonTerm(n) => n.to_string(),
    };
    let describe_position = |pos: &parso_core::nu::Position<char, &str, &str>| {
        let mut parts: Vec<String> =
            pos.rhs.iter().map(&describe_sym).collect();
        parts.insert(pos.dot.min(parts.len()), "•".to_string());
        format!("{} → {}", pos.lhs.unwrap_or("start"), parts.join(" "))
    };
    if dump {
        // What one token decides top-down, beside the verdict below.
        // Nonterminals print in name order here: this grammar is the
        // macro's own, over strings.
        eprint!("grammar {}: {}", parsed.name, grammar.parse_plan(&start_nt).dump());
    }
    match grammar.certify(&start_nt) {
        parso_core::nu::Certificate::EmptyLanguage => {
            return syn::Error::new(
                parsed.name.span(),
                "the grammar derives no terminal string \
                 (empty language)",
            )
            .to_compile_error();
        }
        parso_core::nu::Certificate::Lr1 => {
            if dump {
                eprintln!(
                    "grammar {}: LR(1)-clean — unambiguous by construction",
                    parsed.name
                );
            }
        }
        parso_core::nu::Certificate::Noncanonical { lookahead } => {
            if dump {
                eprintln!(
                    "grammar {}: not LR(1); proven unambiguous by the \
                     noncanonical test with {lookahead} lookahead — the \
                     forest engine serves this grammar",
                    parsed.name
                );
            }
        }
        parso_core::nu::Certificate::Ambiguous(witness) => {
            let w = witness
                .iter()
                .map(|t| match t {
                    parso_core::cfg::Tok::Exact(c) => format!("'{c}'"),
                    parso_core::cfg::Tok::Payload(p) => p.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ");
            return syn::Error::new(
                parsed.name.span(),
                format!(
                    "the grammar is ambiguous: `{w}` parses to two or \
                     more trees (the DSL rejects ambiguous grammars — \
                     parso_core::cfg::Grammar with the forest engine is \
                     the permissive tier)"
                ),
            )
            .to_compile_error();
        }
        parso_core::nu::Certificate::Unproven { conflict, searched } => {
            let at = match &conflict {
                Some((x, y)) => format!(
                    "the positions `{}` and `{}` may be two trees of one \
                     sentence",
                    describe_position(x),
                    describe_position(y)
                ),
                None => "the proof ran out of budget".to_string(),
            };
            return syn::Error::new(
                parsed.name.span(),
                format!(
                    "cannot prove the grammar unambiguous: it is not \
                     LR(1), and {at}; no ambiguous string of up to \
                     {searched} tokens was found, which is not a proof \
                     (the DSL accepts only proven grammars — \
                     parso_core::cfg::Grammar with the forest engine is \
                     the permissive tier)"
                ),
            )
            .to_compile_error();
        }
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
    for (_, nt, _, _) in &rows {
        let span = parsed.rules.iter().find(|(r, _)| r == nt).map(|(r, _)| r.span());
        if let Err(e) = vocab(&mut node_vocab, nt, span) {
            return e.to_compile_error();
        }
    }
    for (_, _, prod, _) in &rows {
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
    for alts in parsed.rules.iter().map(|(_, alts)| alts).chain(parsed.tiers.iter().map(|(_, _, alts)| alts)) {
        for (items, _) in alts {
            collect_ref_spans(items, &mut ref_spans);
        }
    }
    let token_label_arms = parsed.token_labels.iter().map(|(name, text)| {
        quote! { #runtime::lr::ExpectedTerm::Payload(#name) => ::std::format!("{}", #text), }
    });
    let token_markers: Vec<_> = match parsed.tokens_path.as_ref() {
        Some(path) => token_refs
            .iter()
            .map(|t| {
                let marker = spanned_token("__token_", &t.to_string(), &ref_spans);
                quote! {
                    const _: () = {
                        use super::*;
                        let _proof: #path::#marker = #path::#marker;
                    };
                }
            })
            .collect(),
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
        let path = parsed.tokens_path.as_ref().expect("checked above");
        // payload terminals in first-use order, then the declared
        // exacts — order is not semantic (the runtime bridge is
        // kind-indexed), only determinism is
        let mut payloads: Vec<&String> = Vec::new();
        for t in &token_refs {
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
            .map(|p| {
                let k = spanned_token("K_", &p.to_string(), &ref_spans);
                quote! { #path::#k }
            })
            .chain(parsed.terminals.iter().map(|(_, id)| {
                let k = format_ident!("K_{}", id);
                quote! { #path::#k }
            }))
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
        let markers = parsed
            .terminals
            .iter()
            .map(|(_, id)| {
                let marker = format_ident!("__token_{}", id);
                quote! {
                    const _: () = {
                        use super::*;
                        let _proof: #path::#marker = #path::#marker;
                    };
                }
            })
            .collect();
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
        let path = parsed.tokens_path.as_ref().expect("checked above");
        parso_core::lr::Lr::try_compile(&grammar, &start_nt).and_then(|lr| {
            // A tier's step to the next makes nothing, so the tables do it in none.
            let lr = lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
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
                let k = spanned_token("K_", &id.to_string(), &ref_spans);
                quote! { #path::#k }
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
        let plan = grammar.parse_plan(&start_nt);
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
            let k = spanned_token("K_", &id.to_string(), &ref_spans);
            quote! { #path::#k }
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
            let plan = grammar.parse_plan(&start_nt);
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
                let path = parsed.tokens_path.as_ref().expect("the direct tier has `tokens`");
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
                    let k = spanned_token("K_", &id.to_string(), &ref_spans);
                    quote! { #path::#k }
                };
                descent_tier.extend(descent::kind_consts(&plan, &kind_of));
            }
            let tokens = parsed.tokens_path.as_ref().expect("the direct tier has `tokens`");
            let rule_spans: Vec<(String, proc_macro2::Span)> =
                parsed.rules.iter().map(|(rule, _)| (rule.to_string(), rule.span())).collect();
            let spans = ast::NameSpans { rules: &rule_spans, labels: &parsed.label_spans };
            let ignored: Vec<Ident> = parsed.ignores.iter().map(|id| Ident::new(&format!("K_{id}"), id.span())).collect();
            // A limit on nesting is counted by the fold, so the tree is
            // built from the tape where one is said.
            let one_pass = one_pass && parsed.nesting.is_none();
            match ast::ast_mod(&plan, start_ix, &runtime, one_pass, tokens, &spans, &ignored, parsed.nesting) {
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
    quote! {
        pub mod #module {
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
    let sanitized = name.replace('$', "_");
    if let Ok(id) = syn::parse_str::<proc_macro2::Ident>(&sanitized) {
        return id;
    }
    syn::parse_str::<proc_macro2::Ident>(&format!("r#{sanitized}"))
        .expect("sanitized names are ident-shaped")
}

fn sym_ref(s: &parso_core::cfg::Sym<char, String, String>) -> parso_core::cfg::Sym<char, &str, &str> {
    match s {
        parso_core::cfg::Sym::Exact(c) => parso_core::cfg::Sym::Exact(*c),
        parso_core::cfg::Sym::Payload(p) => parso_core::cfg::Sym::Payload(p),
        parso_core::cfg::Sym::NonTerm(n) => parso_core::cfg::Sym::NonTerm(n),
    }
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
        // the marker existence proof and the named kind ABI
        assert!(out.contains("__token_A"), "{out}");
        assert!(out.contains("K_A"), "{out}");
        // the parallel tables, payload-first-use then exacts
        assert!(out.contains("TERMINALS"), "{out}");
        assert!(out.contains("TERMINAL_KINDS"), "{out}");
        assert!(out.contains("Term :: Payload (\"P\")"), "{out}");
        assert!(out.contains("Term :: Exact ('a')"), "{out}");
        assert!(out.contains("K_P"), "{out}");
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
        assert!(out.contains("-> :: core :: result :: Result < (:: parso_core :: source :: Tok , At_e_e_1 < K >) , & 'static Refused >"), "{out}");
        assert!(out.contains("-> :: core :: result :: Result < At_e_list_1 < K > , & 'static Refused >"), "{out}");
        assert!(out.contains("pub fn enter (self) -> Enter_t < K >"), "{out}");
        assert!(out.contains("pub fn enter (self) -> Enter_e_sep1 < At_e_list_2 < K > >"), "{out}");
        assert!(out.contains("pub fn delegated (self) -> At_e_list_2 < K >"), "{out}");
        assert!(out.contains("words : \"a tail\""), "{out}");
        // A pulled token and the step that accepts it; a rule with one
        // production entered without a look; nothing-or-one-thing told
        // apart in one compare, only where a rule is that; the value
        // handed back for `Root`.
        assert!(out.contains("pub struct Held (:: parso_core :: source :: Tok) ;"), "{out}");
        assert!(out.contains("pub fn pull < S : :: parso_core :: source :: Toks > (cur : & mut S) -> Held"), "{out}");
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
        assert_eq!(named, written);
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

    /// A mode whose tokens the scan has no shape for, two that start with
    /// the same digits, is still scanned by emitted code, from its
    /// automaton's tables, and the lexer has `structural` as any has.
    #[test]
    fn a_mode_the_scan_cannot_shape_is_read_from_tables() {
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
        assert!(out.contains("pub fn structural_open"), "{out}");
        assert!(out.contains("__PARSO_M_T"), "{out}");
    }

    /// A string's escapes are chained: after one the arm asks the next
    /// byte itself and goes back to the body skip only for a byte that
    /// isn't the mark.
    #[test]
    fn an_escape_asks_the_next_byte_itself() {
        let out = expand(quote! {
            T { ws = [' ' '\n']; Str = '"' ([^'"' '\\'] | '\\' ['"' '\\' 'n'])* '"'; Comma = ','; Open = '['; }
        });
        assert_eq!(out.matches("if j < bytes . len () && bytes [j] == 92u8 { continue 'esc ; } continue 'scan ;").count(), 1, "{out}");
        assert_eq!(out.matches("j += 2 ; break 'one ;").count(), 1, "{out}");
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
            }
        })
    }

    #[test]
    fn the_default_keeps_byte_loops_and_two_inline_words() {
        let e = numbers(quote! {});
        assert_eq!(e.matches("range_run_end").count(), 1, "words only in the optional stage");
        assert!(e.contains("find_any_of :: < 2usize >"));
        assert!(e.contains("KINDS"), "default merges single-byte arms");
    }

    #[test]
    fn forced_shapes_reach_the_emission() {
        let e = numbers(quote! { #[plan(staged_run = head4)] });
        assert_eq!(e.matches("range_run_end :: < 4usize >").count(), 2);
        let e = numbers(quote! { #[plan(staged_run = bytes)] });
        assert!(!e.contains("range_run_end"));
        let e = numbers(quote! { #[plan(body_skip = dispatch)] });
        assert!(e.contains("find_any_of :: < 0usize >"));
        assert!(!e.contains("find_any_of :: < 2usize >"));
        let e = numbers(quote! { #[plan(single_byte_arms = split)] });
        assert!(!e.contains("KINDS"));
    }

    #[test]
    fn refusals_name_the_problem() {
        for (attr, want) in [
            (quote! { #[plan(staged_run(7) = head4)] }, "out of range"),
            (quote! { #[plan(staged_run = fast)] }, "takes one of"),
            (quote! { #[plan(body_skip(1) = head1)] }, "has no sites"),
            (quote! { #[plan(nonsense = head1)] }, "keys are"),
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

    #[test]
    fn a_moded_lexer_refuses_the_attribute() {
        let e = expand(quote! {
            #[plan(body_skip = head1)]
            pub Moded {
                ws = [' '];
                Open = "{" => push inner;
                mode inner {
                    Close = "}" => pop;
                }
            }
        });
        assert!(e.contains("no planner path"), "{e}");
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
                }
                .to_string();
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
