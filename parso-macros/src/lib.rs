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
//! `fn lex(&str) -> Result<Vec<(Kind, Range<usize>)>, LexError>` over
//! **byte** spans, using the byte-level UTF-8 automata. The whitespace
//! must be a plain character set; its smallest character becomes the
//! separator the checks require.
//!
//! Expression syntax, by precedence: alternation `a | b`, sequence by
//! juxtaposition, postfix `*` `+` `?`, and atoms: string literals
//! `"let"`, character literals `'x'`, classes `['a'..='z' '_']` with
//! optional negation `[^'"' '\\']`, and groups `( ... )`.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Lit, Token};

use parso_core::lex::Lexer;
use parso_core::re::Re;

// ---------------------------------------------------------------------
// The DSL's abstract syntax

struct LexerInput {
    vis: syn::Visibility,
    name: Ident,
    ws: Expr,
    /// (variant name, expression) in declaration order.
    tokens: Vec<(Ident, Expr)>,
}

impl Parse for LexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let vis: syn::Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        if name == "ws" {
            return Err(syn::Error::new(name.span(), "`ws` is reserved"));
        }
        let content;
        syn::braced!(content in input);
        let mut ws: Option<Expr> = None;
        let mut tokens = Vec::new();
        while !content.is_empty() {
            let ident: Ident = content.parse()?;
            if ident != "ws" && tokens.iter().any(|(n, _)| *n == ident) {
                return Err(syn::Error::new(ident.span(), "duplicate token name"));
            }
            content.parse::<Token![=]>()?;
            let expr = Expr::parse_top(&content)?;
            content.parse::<Token![;]>()?;
            if ident == "ws" {
                ws = Some(expr);
            } else {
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
        Ok(LexerInput { vis, name, ws, tokens })
    }
}

struct Expr {
    span: Span,
    kind: ExprKind,
}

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
            || input.peek(Token![-]))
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

fn to_tokens(expr: &Expr) -> TokenStream2 {
    match &expr.kind {
        ExprKind::Sym(c) => quote! { ::parso::re::Re::sym(#c) },
        ExprKind::Str(s) => quote! { ::parso::re::Re::string(#s.chars()) },
        ExprKind::Class(ranges, false) => {
            let chars = expand_ranges(ranges);
            quote! { ::parso::re::Re::set([#(#chars),*]) }
        }
        ExprKind::Class(ranges, true) => {
            let chars = expand_ranges(ranges);
            quote! { ::parso::re::Re::not_set([#(#chars),*]) }
        }
        ExprKind::Concat(parts) => {
            let parts = parts.iter().map(to_tokens);
            quote! { ::parso::re::Re::concat_all([#(#parts),*]) }
        }
        ExprKind::Alt(parts) => {
            let parts = parts.iter().map(to_tokens);
            quote! { ::parso::re::Re::union_all([#(#parts),*]) }
        }
        ExprKind::Diff(parts) => {
            let parts = parts.iter().map(to_tokens);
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
            let inner = to_tokens(inner);
            quote! { #inner.star() }
        }
        ExprKind::Plus(inner) => {
            let inner = to_tokens(inner);
            quote! { #inner.plus() }
        }
        ExprKind::Opt(inner) => {
            let inner = to_tokens(inner);
            quote! { #inner.opt() }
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
// Shape analysis for specialized codegen
//
// Bytes whose first-byte ownership is *unique* to one token can skip
// the table engine entirely: any match at such a byte must start with
// it, so the sole owner's longest match is the maximal munch. That
// uniqueness argument is the whole correctness proof; shared bytes
// (keyword vs identifier, `==` vs `=`) fall back to the merged tables.

/// The ASCII first-byte table of an expression. Exact for every
/// constructor except `Diff` (over-approximates to the minuend's
/// first set), which only ever shrinks the unique set — the safe
/// direction.
fn first_ascii(expr: &Expr) -> [bool; 128] {
    let mut t = [false; 128];
    fn rec(e: &Expr, t: &mut [bool; 128]) {
        match &e.kind {
            ExprKind::Sym(c) => {
                if (*c as u32) < 128 {
                    t[*c as u32 as usize] = true;
                }
            }
            ExprKind::Str(s) => {
                if let Some(c) = s.chars().next()
                    && (c as u32) < 128
                {
                    t[c as u32 as usize] = true;
                }
            }
            ExprKind::Class(ranges, false) => {
                for &(lo, hi) in ranges {
                    let mut c = lo as u32;
                    while c <= hi as u32 && c < 128 {
                        t[c as usize] = true;
                        c += 1;
                    }
                }
            }
            ExprKind::Class(ranges, true) => {
                for b in 0..128 {
                    let c = char::from_u32(b as u32).expect("ascii");
                    let member = ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi);
                    t[b] = !member;
                }
            }
            ExprKind::Concat(parts) => {
                for p in parts {
                    rec(p, t);
                    if !to_re(p).nullable() {
                        break;
                    }
                }
            }
            ExprKind::Alt(parts) => {
                for p in parts {
                    rec(p, t);
                }
            }
            ExprKind::Diff(parts) => rec(&parts[0], t),
            ExprKind::Star(inner) | ExprKind::Plus(inner) | ExprKind::Opt(inner) => rec(inner, t),
        }
    }
    rec(expr, &mut t);
    t
}

/// The single-character class of an expression, if it is one
/// (ASCII-only: non-ASCII classes do not specialize).
fn char_class(e: &Expr) -> Option<Vec<char>> {
    match &e.kind {
        ExprKind::Sym(c) if (*c as u32) < 128 => Some(vec![*c]),
        ExprKind::Class(ranges, false) => {
            let chars = expand_ranges(ranges);
            (chars.iter().all(|c| (*c as u32) < 128)).then_some(chars)
        }
        ExprKind::Alt(parts) => {
            let mut out = Vec::new();
            for p in parts {
                out.extend(char_class(p)?);
            }
            Some(out)
        }
        _ => None,
    }
}

enum Shape {
    /// A run of an ASCII class: `C+`, or `[A][B]*` with A ⊆ B.
    Run(Vec<char>),
    /// A fixed literal.
    Literal(String),
    /// Anything else: the merged-table fallback.
    Other,
}

fn shape(e: &Expr) -> Shape {
    match &e.kind {
        ExprKind::Str(s) => Shape::Literal(s.clone()),
        ExprKind::Plus(inner) => char_class(inner).map_or(Shape::Other, Shape::Run),
        ExprKind::Concat(parts) => {
            if parts.len() == 2
                && let ExprKind::Star(inner) = &parts[1].kind
                && let (Some(a), Some(b)) = (char_class(&parts[0]), char_class(inner))
                && a.iter().all(|c| b.contains(c))
            {
                Shape::Run(b)
            } else {
                Shape::Other
            }
        }
        ExprKind::Diff(parts) => shape(&parts[0]),
        _ => Shape::Other,
    }
}

/// First bytes of the string literals subtracted from an expression
/// (`a - "let"`): at those bytes the subtraction can change the match,
/// so they never specialize even when uniquely owned.
fn excluded_literal_bytes(e: &Expr) -> Vec<u8> {
    fn rec(e: &Expr, out: &mut Vec<u8>) {
        if let ExprKind::Diff(parts) = &e.kind {
            rec(&parts[0], out);
            for sub in &parts[1..] {
                if let ExprKind::Str(s) = &sub.kind
                    && let Some(c) = s.chars().next()
                    && (c as u32) < 128
                {
                    out.push(c as u32 as u8);
                }
            }
        }
    }
    let mut out = Vec::new();
    rec(e, &mut out);
    out
}

// ---------------------------------------------------------------------
// The macro

#[proc_macro]
pub fn lexer(input: TokenStream) -> TokenStream {
    let parsed: LexerInput = match syn::parse(input) {
        Ok(p) => p,
        Err(e) => return e.to_compile_error().into(),
    };

    // Resolve the runtime crate's real name (the user may have renamed
    // the `parso` dependency).
    let runtime = match proc_macro_crate::crate_name("parso") {
        Ok(proc_macro_crate::FoundCrate::Itself) => quote! { ::parso },
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, proc_macro2::Span::call_site());
            quote! { ::#ident }
        }
        Err(_) => quote! { ::parso },
    };

    // Compile-time checking: run the real construction checks on the
    // lowered expressions.
    let ws_re = to_re(&parsed.ws);
    let regexes: Vec<Re<char>> = parsed.tokens.iter().map(|(_, e)| to_re(e)).collect();
    let ws_chars = match ws_chars(&parsed.ws) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error().into(),
    };
    let mut sorted = ws_chars.clone();
    sorted.sort_unstable();
    let ws_out = sorted[0];
    if let Err(e) = Lexer::new(ws_out, ws_re, regexes) {
        return syn::Error::new(
            parsed.name.span(),
            format!("the lexer fails construction: {e}"),
        )
        .to_compile_error()
        .into();
    }

    // -----------------------------------------------------------------
    // Slot planning: which tokens specialize at which uniquely-owned
    // first bytes.
    let firsts: Vec<[bool; 128]> = parsed.tokens.iter().map(|(_, e)| first_ascii(e)).collect();
    let mut owner_count = [0u8; 128];
    for t in &firsts {
        for (b, &owned) in t.iter().enumerate() {
            if owned {
                owner_count[b] += 1;
            }
        }
    }

    struct Slot {
        variant: Ident,
        shape: Shape,
        /// The uniquely-owned ASCII bytes this slot handles (after
        /// removing excluded-literal starts).
        bytes: Vec<u8>,
    }
    let mut slots: Vec<Slot> = Vec::new();
    for (kind, (variant, expr)) in parsed.tokens.iter().enumerate() {
        let shape = shape(expr);
        let excluded = excluded_literal_bytes(expr);
        let bytes: Vec<u8> = (0..128u32)
            .filter(|&b| {
                owner_count[b as usize] == 1
                    && firsts[kind][b as usize]
                    && !excluded.contains(&(b as u8))
            })
            .map(|b| b as u8)
            .collect();
        if !bytes.is_empty()
            && !matches!(shape, Shape::Other)
        {
            slots.push(Slot { variant: variant.clone(), shape, bytes });
        }
    }
    let dispatch: Vec<u8> = (0..256u32)
        .map(|b| {
            if b < 128 {
                slots
                    .iter()
                    .position(|s| s.bytes.contains(&(b as u8)))
                    .map_or(0, |i| (i + 1) as u8)
            } else {
                0
            }
        })
        .collect();

    // -----------------------------------------------------------------
    // Emission.
    let vis = &parsed.vis;
    let name = &parsed.name;
    let module = format_ident!("{}", name.to_string().to_lowercase());
    let variants: Vec<&Ident> = parsed.tokens.iter().map(|(n, _)| n).collect();
    let runtime_regexes: Vec<TokenStream2> =
        parsed.tokens.iter().map(|(_, e)| to_tokens(e)).collect();
    let runtime_ws = to_tokens(&parsed.ws);
    let lexers_ident = format_ident!("__PARSO_LEXERS_{}", name);
    let kind_arms: Vec<TokenStream2> = variants
        .iter()
        .enumerate()
        .map(|(i, v)| quote! { #i => #name::#v, })
        .collect();

    // Whitespace fast loop: only when every ws char is ASCII.
    let ws_all_ascii = ws_chars.iter().all(|c| (*c as u32) < 128);
    let ws_table: Vec<bool> = (0..256u32)
        .map(|b| {
            ws_all_ascii
                && b < 128
                && ws_chars.contains(&char::from_u32(b).expect("ascii"))
        })
        .collect();

    // Per-slot code.
    let slot_arms: Vec<TokenStream2> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let slot_id = (i + 1) as u8;
            let variant = &slot.variant;
            match &slot.shape {
                Shape::Run(_) => {
                    // The class table const is emitted alongside; the
                    // arm just indexes it.
                    let table_name = format_ident!("__PARSO_CLASS_{}", slot.variant);
                    quote! {
                        #slot_id => {
                            let mut i = start + 1;
                            while i < bytes.len()
                                && #table_name[bytes[i] as usize]
                            {
                                i += 1;
                            }
                            out.push((#name::#variant, start..i));
                            pos = i;
                            continue 'outer;
                        }
                    }
                }
                Shape::Literal(lit) => {
                    let len = lit.len();
                    quote! {
                        #slot_id => {
                            if bytes[start..].starts_with(#lit.as_bytes()) {
                                let end = start + #len;
                                out.push((#name::#variant, start..end));
                                pos = end;
                                continue 'outer;
                            }
                            // No match: the fallback below is correct
                            // (though ownership says it cannot happen).
                        }
                    }
                }
                Shape::Other => quote! {},
            }
        })
        .collect();

    // Run-class tables as consts.
    let class_tables: Vec<TokenStream2> = slots
        .iter()
        .filter(|s| matches!(s.shape, Shape::Run(_)))
        .map(|slot| {
            let table_name = format_ident!("__PARSO_CLASS_{}", slot.variant);
            let Shape::Run(class) = &slot.shape else {
                unreachable!();
            };
            let table: Vec<bool> = (0..256u32)
                .map(|b| b < 128 && class.contains(&char::from_u32(b).expect("ascii")))
                .collect();
            quote! {
                #[allow(non_upper_case_globals)]
                const #table_name: [bool; 256] = [#(#table),*];
            }
        })
        .collect();

    let expanded = quote! {
        #vis mod #module {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            pub enum #name {
                #(#variants),*
            }

            #[allow(non_upper_case_globals)]
            const WS: [bool; 256] = [#(#ws_table),*];
            #[allow(non_upper_case_globals)]
            const DISPATCH: [u8; 256] = [#(#dispatch),*];
            #(#class_tables)*

            #[allow(non_upper_case_globals)]
            static #lexers_ident: ::std::sync::OnceLock<(
                #runtime::lex::Lexer<char>,
                #runtime::lex::ByteLexer,
            )> = ::std::sync::OnceLock::new();

            #[inline]
            fn kind_of(kind: usize) -> #name {
                match kind {
                    #(#kind_arms)*
                    _ => ::core::unreachable!("kind indices come from the macro"),
                }
            }

            pub fn lex(
                input: &str,
            ) -> ::core::result::Result<
                ::std::vec::Vec<(#name, ::core::ops::Range<usize>)>,
                #runtime::lex::LexError,
            > {
                let bytes = input.as_bytes();
                let mut out = ::std::vec::Vec::with_capacity(bytes.len() / 8 + 1);
                let mut pos = 0usize;
                'outer: loop {
                    while pos < bytes.len() && WS[bytes[pos] as usize] {
                        pos += 1;
                    }
                    if pos == bytes.len() {
                        return ::core::result::Result::Ok(out);
                    }
                    let start = pos;
                    match DISPATCH[bytes[pos] as usize] {
                        #(#slot_arms)*
                        _ => {}
                    }
                    // Fallback: maximal munch through the merged tables.
                    let (_, engine) = #lexers_ident.get_or_init(|| {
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
                    });
                    match engine.next_span(input, &mut pos) {
                        ::core::result::Result::Ok(Some(s)) => {
                            out.push((kind_of(s.kind), s.start..s.start + s.len));
                        }
                        ::core::result::Result::Ok(None) => {
                            return ::core::result::Result::Ok(out);
                        }
                        ::core::result::Result::Err(e) => {
                            return ::core::result::Result::Err(e);
                        }
                    }
                }
            }
        }
    };
    expanded.into()
}
