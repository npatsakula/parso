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


// ---------------------------------------------------------------------
// Structural-arm emission: the shape data compiled to constant
// patterns — classes become `matches!` ranges, literals byte strings,
// every arm straight-line code with no descriptor to interpret.

fn byte_ranges(mut bs: Vec<u8>) -> Vec<(u8, u8)> {
    bs.sort_unstable();
    bs.dedup();
    let mut out = Vec::new();
    let mut k = 0;
    while k < bs.len() {
        let lo = bs[k];
        let mut hi = lo;
        while k + 1 < bs.len() && bs[k + 1] == hi + 1 {
            k += 1;
            hi = bs[k];
        }
        out.push((lo, hi));
        k += 1;
    }
    out
}

/// `matches!(#x, 48u8..=57u8 | 65u8)` from a char class.
fn class_matches(chars: &[char], x: TokenStream2) -> TokenStream2 {
    let bs: Vec<u8> =
        chars.iter().map(|c| *c as u32 as u8).collect();
    let pats: Vec<TokenStream2> = byte_ranges(bs)
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { matches!(#x, #(#pats)|*) }
}

/// `matches!(#x, …)` from raw needle bytes.
fn byte_matches(bytes: &[u8], x: TokenStream2) -> TokenStream2 {
    let pats: Vec<TokenStream2> = byte_ranges(bytes.to_vec())
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { matches!(#x, #(#pats)|*) }
}

/// A `ByteSet` const-expression from raw bytes, grouped into ranges —
/// the baked form of every expected set the structural arms report.
fn byte_set_expr(runtime: &TokenStream2, bytes: Vec<u8>) -> TokenStream2 {
    let ranges = byte_ranges(bytes);
    let mut expr = quote! { #runtime::lex::ByteSet::empty() };
    for (lo, hi) in ranges {
        expr = quote! { #expr.union(#runtime::lex::ByteSet::range(#lo, #hi)) };
    }
    expr
}

/// The bytes that continue a delimited body: every ASCII byte plus the
/// UTF-8 lead bytes (both exit bytes — close quote, escape mark —
/// transition productively too, so nothing is subtracted).
fn body_continue_expr(runtime: &TokenStream2) -> TokenStream2 {
    let mut bs: Vec<u8> = (0..=0x7f).collect();
    bs.extend(0xc2..=0xf4);
    byte_set_expr(runtime, bs)
}

/// `bytes[at..].starts_with(lit)` as an inline compare chain —
/// `starts_with` becomes a libc call, which measured 5% of the scan.
fn inline_starts(
    bytes: TokenStream2,
    at: TokenStream2,
    lit: &[char],
) -> TokenStream2 {
    let n = lit.len();
    let mut cond = quote! { #bytes.len() - #at >= #n };
    for (k, &c) in lit.iter().enumerate() {
        let b = c as u32 as u8;
        let idx = if k == 0 {
            at.clone()
        } else {
            let kk = k;
            quote! { #at + #kk }
        };
        cond = quote! { #cond && #bytes[#idx] == #b };
    }
    cond
}

fn lit_bytes(chars: &[char]) -> syn::LitByteStr {
    let v: Vec<u8> = chars.iter().map(|c| *c as u32 as u8).collect();
    syn::LitByteStr::new(&v, proc_macro2::Span::call_site())
}

/// The match-arm pattern for a token's first bytes.
fn arm_pattern(dispatch: &[u8; 256], k: usize) -> TokenStream2 {
    let bs: Vec<u8> = (0..256u32)
        .filter(|&b| dispatch[b as usize] == (k + 1) as u8)
        .map(|b| b as u8)
        .collect();
    let pats: Vec<TokenStream2> = byte_ranges(bs)
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { #(#pats)|* }
}

/// One `structural` match arm: push the extent and advance, or fail
/// with the token-start offset.

/// Bakes a delimited token's exact body automaton: const declarations
/// (byte-transition table with dead = 0, accepting flags) plus the
/// idents referencing them; the start state is a plain literal.
fn dfa_consts(
    d: &parso_core::shape::Delimited,
    tag: &str,
    runtime_lex: &TokenStream2,
) -> (TokenStream2, TokenStream2, TokenStream2, u32) {
    use parso_core::shape::BodyScan;
    let BodyScan::Dfa(dfa) = &d.body else {
        unreachable!("family branches are gated to DFA bodies")
    };
    // The DFA is char-classed; byte-safety was checked at the gate,
    // so per-byte class lookup is exact.
    let probe = char::REPLACEMENT_CHARACTER;
    let n = dfa.state_count();
    let mut table = vec![0u32; n * 256];
    for st in 0..n {
        for b in 0..256u32 {
            let ch = char::from_u32(b).unwrap_or(probe);
            table[st * 256 + b as usize] = dfa.step_sym(st as u32, &ch);
        }
    }
    let acc: Vec<bool> = (0..n).map(|st| dfa.is_accepting(st as u32)).collect();
    // Per-state expected set: bytes whose transition is live and can
    // still reach acceptance — the same productive-row computation
    // `stuck_error` performs on the merged tables, so a failed walk
    // errors identically to the lex path.
    let reaches = |from: u32| -> bool {
        if dfa.is_accepting(from) {
            return true;
        }
        let mut seen = vec![false; n];
        seen[from as usize] = true;
        let mut stack = vec![from];
        while let Some(st) = stack.pop() {
            for b in 0..256u32 {
                let ch = char::from_u32(b).unwrap_or(probe);
                let nx = dfa.step_sym(st, &ch);
                if nx != 0 && !seen[nx as usize] {
                    if dfa.is_accepting(nx) {
                        return true;
                    }
                    seen[nx as usize] = true;
                    stack.push(nx);
                }
            }
        }
        false
    };
    let expected: Vec<TokenStream2> = (0..n)
        .map(|st| {
            // Expected bytes at a scan position: high bytes count
            // only as UTF-8 leads (input is `&str`-backed; a scan
            // position always starts a char).
            let live: Vec<u8> = (0..256u32)
                .filter(|&b| {
                    if (0x80..0xc2).contains(&b) || b > 0xf4 {
                        return false;
                    }
                    let ch = char::from_u32(b).unwrap_or(probe);
                    let nx = dfa.step_sym(st as u32, &ch);
                    nx != 0 && reaches(nx)
                })
                .map(|b| b as u8)
                .collect();
            byte_set_expr(&quote! { ::parso_core }, live)
        })
        .collect();
    let tname = format_ident!("__PARSO_FAM_T_{tag}");
    let aname = format_ident!("__PARSO_FAM_A_{tag}");
    let ename = format_ident!("__PARSO_FAM_E_{tag}");
    let decls = quote! {
        #[allow(non_upper_case_globals)]
        const #tname: [u32; #n * 256] = [#(#table),*];
        #[allow(non_upper_case_globals)]
        const #aname: [bool; #n] = [#(#acc),*];
        #[allow(non_upper_case_globals)]
        const #ename: [#runtime_lex::ByteSet; #n] = [#(#expected),*];
    };
    (decls, quote! { #tname }, quote! { #aname }, dfa.start())
}

/// Emits one family arm: the flat match already consumed
/// `prefix[0]`; the body dispatches on the byte after the prefix —
/// literal completions, exact-DFA delimited walks, nested families —
/// with the prefix-alone token as the maximal-munch fallback.
fn family_arm_code(
    f: &parso_core::shape::Family,
    pat: &TokenStream2,
    runtime: &TokenStream2,
) -> TokenStream2 {
    use parso_core::shape::{BodyScan, Family, FamilyBranch};
    let plen = f.prefix.len();
    let bare: TokenStream2 = match f.bare {
        Some(kind) => {
            let end = plen;
            quote! {
                out.push((start as u32, (start + #end) as u32));
                i += #end;
                continue 'outer;
            }
        }
        None => quote! {
            return ::core::result::Result::Err(
                #runtime::lex::LexError {
                    offset: start,
                    expected: #runtime::lex::Expected::Unknown,
                    found: ::core::option::Option::Some(bytes[start + #plen - 1]),
                },
            )
        },
    };
    let mut arms: Vec<TokenStream2> = Vec::new();
    for b in &f.branches {
        let lead = Family::branch_lead(b) as u32 as u8;
        let body = match b {
            FamilyBranch::Lit { kind, lit } => {
                let lb = lit_bytes(lit);
                let len = lit.len();
                let total = plen + len;
                quote! {
                    if bytes.len() - (start + #plen) >= #len
                        && bytes[start + #plen..start + #total] == *#lb
                    {
                        out.push((start as u32, (start + #total) as u32));
                        i += #total;
                        continue 'outer;
                    }
                    #bare
                }
            }
            FamilyBranch::Delimited { kind, d } => {
                let (decls, table, acc, dstart) =
                    dfa_consts(d, &format!("{kind}"), &quote! { #runtime :: lex });
                let open_b = lit_bytes(&d.open);
                let open_len = d.open.len();
                let open_end = plen + open_len;
                quote! {
                    #decls
                    if bytes.len() - (start + #plen) >= #open_len
                        && bytes[start + #plen..start + #open_end] == *#open_b
                    {
                        // Exact body·close automaton: walk to the last
                        // accepting position — maximal munch.
                        let mut st: u32 = #dstart;
                        let mut j = start + #open_end;
                        let mut last = ::core::option::Option::None::<usize>;
                        while j < bytes.len() {
                            let ns = #table[st as usize * 256 + bytes[j] as usize];
                            if ns == 0 { break; }
                            st = ns;
                            j += 1;
                            if #acc[st as usize] {
                                last = ::core::option::Option::Some(j);
                            }
                        }
                        if let ::core::option::Option::Some(end) = last {
                            out.push((start as u32, end as u32));
                            i = end;
                            continue 'outer;
                        }
                    }
                    #bare
                }
            }
            FamilyBranch::Nested(inner) => {
                nested_dispatch(inner, runtime, &bare)
            }
        };
        arms.push(quote! { #lead => { #body } });
    }
    let guard = if f.branches.is_empty() {
        quote! { if false { match 0u8 { _ => {} } } }
    } else {
        quote! {}
    };
    let _ = guard;
    quote! {
        #pat => {
            if start + #plen < bytes.len() {
                match bytes[start + #plen] {
                    #(#arms)*
                    _ => { #bare }
                }
            } else {
                #bare
            }
        }
    }
}

/// The nested-family inner dispatch: the parent consumed its prefix;
/// this match walks the bytes from the nested prefix's end.
fn nested_dispatch(
    f: &parso_core::shape::Family,
    runtime: &TokenStream2,
    outer_bare: &TokenStream2,
) -> TokenStream2 {
    use parso_core::shape::{Family, FamilyBranch};
    let plen = f.prefix.len();
    // A nested family without its own bare token inherits the
    // ancestor's: maximal munch falls all the way back (`<!-- x` at
    // EOF degrades to `<` plus words, exactly like the tables).
    let bare: TokenStream2 = match f.bare {
        Some(_) => quote! {
            out.push((start as u32, (start + #plen) as u32));
            i += #plen;
            continue 'outer;
        },
        None => outer_bare.clone(),
    };
    let mut arms: Vec<TokenStream2> = Vec::new();
    for b in &f.branches {
        let lead = Family::branch_lead(b) as u32 as u8;
        let body = match b {
            FamilyBranch::Lit { kind, lit } => {
                let lb = lit_bytes(lit);
                let len = lit.len();
                let total = plen + len;
                quote! {
                    if bytes.len() - (start + #plen) >= #len
                        && bytes[start + #plen..start + #total] == *#lb
                    {
                        out.push((start as u32, (start + #total) as u32));
                        i += #total;
                        continue 'outer;
                    }
                    #bare
                }
            }
            FamilyBranch::Delimited { kind, d } => {
                let (decls, table, acc, dstart) =
                    dfa_consts(d, &format!("{kind}"), &quote! { #runtime :: lex });
                let open_b = lit_bytes(&d.open);
                let open_len = d.open.len();
                let open_end = plen + open_len;
                quote! {
                    #decls
                    if bytes.len() - (start + #plen) >= #open_len
                        && bytes[start + #plen..start + #open_end] == *#open_b
                    {
                        let mut st: u32 = #dstart;
                        let mut j = start + #open_end;
                        let mut last = ::core::option::Option::None::<usize>;
                        while j < bytes.len() {
                            let ns = #table[st as usize * 256 + bytes[j] as usize];
                            if ns == 0 { break; }
                            st = ns;
                            j += 1;
                            if #acc[st as usize] { last = ::core::option::Option::Some(j); }
                        }
                        if let ::core::option::Option::Some(end) = last {
                            out.push((start as u32, end as u32));
                            i = end;
                            continue 'outer;
                        }
                    }
                    #bare
                }
            }
            FamilyBranch::Nested(inner) => {
                nested_dispatch(inner, runtime, &bare)
            }
        };
        arms.push(quote! { #lead => { #body } });
    }
    quote! {
        if start + #plen < bytes.len() {
            match bytes[start + #plen] {
                #(#arms)*
                _ => { #bare }
            }
        } else {
            #bare
        }
    }
}


/// Emits `kind_at` match arms for family-dispatched first bytes: a
/// trie walk over the input bytes, kinds at every completion point.
fn family_kind_arms(
    arms: &[parso_core::shape::StructuralArm],
) -> Vec<TokenStream2> {
    use parso_core::shape::{Family, FamilyBranch, StructuralArm};
    // The walk runs the SAME trials as the scan: literals compare,
    // delimited branches walk their baked automaton, failures fall
    // back to the bare token — a degraded `<!--` position is `Lt`,
    // not `Comment`. Variants resolve through `kind_of`.
    fn walk(f: &Family, outer_bare: Option<usize>) -> TokenStream2 {
        use parso_core::shape::{Family, FamilyBranch};
        let plen = f.prefix.len();
        let bare_kind = f.bare.or(outer_bare).unwrap_or(0);
        let bare = quote! { kind_of(#bare_kind) };
        let mut arms: Vec<TokenStream2> = Vec::new();
        for br in &f.branches {
            let lead = Family::branch_lead(br) as u32 as u8;
            let body = match br {
                FamilyBranch::Lit { kind, lit } => {
                    let len = lit.len();
                    let lb = lit_bytes(lit);
                    let total = plen + len;
                    quote! {
                        if b.len() - (start + #plen) >= #len
                            && b[start + #plen..start + #total] == *#lb
                        {
                            kind_of(#kind)
                        } else {
                            #bare
                        }
                    }
                }
                FamilyBranch::Delimited { kind, d } => {
                    let (decls, table, acc, dstart) =
                        dfa_consts(d, &format!("k{kind}"), &quote! { ::parso_core :: lex });
                    let open_b = lit_bytes(&d.open);
                    let open_len = d.open.len();
                    let open_end = plen + open_len;
                    quote! {
                        #decls
                        if b.len() - (start + #plen) >= #open_len
                            && b[start + #plen..start + #open_end] == *#open_b
                        {
                            let mut st: u32 = #dstart;
                            let mut j = start + #open_end;
                            let mut last = ::core::option::Option::None::<usize>;
                            while j < b.len() {
                                let ns = #table[st as usize * 256 + b[j] as usize];
                                if ns == 0 { break; }
                                st = ns;
                                j += 1;
                                if #acc[st as usize] {
                                    last = ::core::option::Option::Some(j);
                                }
                            }
                            if last.is_some() {
                                kind_of(#kind)
                            } else {
                                #bare
                            }
                        } else {
                            #bare
                        }
                    }
                }
                FamilyBranch::Nested(inner) => {
                    walk(inner, f.bare.or(outer_bare))
                }
            };
            arms.push(quote! { #lead => { #body } });
        }
        quote! {
            if start + #plen < b.len() {
                match b[start + #plen] {
                    #(#arms)*
                    _ => { #bare }
                }
            } else {
                #bare
            }
        }
    }
    let mut out = Vec::new();
    for arm in arms {
        if let StructuralArm::Family(f) = arm {
            let first = f.prefix[0] as u32 as u8;
            let body = walk(f, None);
            out.push(quote! { #first => { #body } });
        }
    }
    out
}

fn structural_arm_code(
    arm: &parso_core::shape::StructuralArm,
    dispatch: &[u8; 256],
    k: usize,
    runtime: &TokenStream2,
) -> TokenStream2 {
    use parso_core::shape::{
        Escape, Run as RunShape, SeqPart, Stage, StructuralArm,
    };
    let pat = arm_pattern(dispatch, k);
    match arm {
        StructuralArm::Lit(lit) => {
            if lit.len() == 1 {
                quote! {
                    #pat => {
                        out.push((start as u32, start as u32 + 1));
                        i += 1;
                        continue 'outer;
                    }
                }
            } else {
                let n = lit.len();
                let cond = inline_starts(
                    quote! { bytes },
                    quote! { i },
                    lit,
                );
                // The mismatch error walks the literal again (cold) —
                // the expected set is the byte at the divergence index,
                // exactly the engine's filtered live row.
                let arr = lit_bytes(lit);
                quote! {
                    #pat => {
                        const LITS: [&[u8]; 1] = [#arr];
                        if #cond {
                            out.push((start as u32, (start + #n) as u32));
                            i += #n;
                        } else {
                            return ::core::result::Result::Err(
                                #runtime::lex::lit_mismatch_error(
                                    &LITS,
                                    bytes,
                                    start,
                                    start,
                                ),
                            );
                        }
                        continue 'outer;
                    }
                }
            }
        }
        StructuralArm::Run(RunShape { class, excluded, high_continues }) => {
            let m = class_matches(class, quote! { bytes[i] });
            let m = if *high_continues {
                quote! { (#m || bytes[i] >= 128u8) }
            } else {
                m
            };
            let mut shrink = quote! {};
            for e in excluded {
                let eb = lit_bytes(e);
                let el = e.len();
                shrink = quote! {
                    #shrink
                    if i - start == #el && bytes[start..i] == *#eb {
                        i -= 1;
                        continue 'shrink;
                    }
                };
            }
            let has_excl = !excluded.is_empty();
            let shrink_code = if has_excl {
                quote! {
                    'shrink: while i > start {
                        #shrink
                        break;
                    }
                }
            } else {
                quote! {}
            };
            quote! {
                #pat => {
                    i += 1;
                    while i < bytes.len() && #m {
                        i += 1;
                    }
                    #shrink_code
                    out.push((start as u32, i as u32));
                    continue 'outer;
                }
            }
        }
        StructuralArm::Delimited(d) => {
            use parso_core::shape::BodyScan;
            if let BodyScan::Dfa(_) = d.body {
                // Exact-body standalone (entities and other derived
                // shapes): walk the baked automaton to the last
                // accepting position; a failure errors with the
                // death state's productive row — the same set the
                // tables' stuck_error computes.
                let (decls, table, acc, dstart) =
                    dfa_consts(d, "std", &quote! { #runtime :: lex });
                let open_b = lit_bytes(&d.open);
                let open_n = d.open.len();
                return quote! {
                    #pat => {
                        #decls
                        let mut st: u32 = #dstart;
                        let mut j = start + #open_n;
                        let mut last = ::core::option::Option::None::<usize>;
                        if bytes.len() - start >= #open_n
                            && bytes[start..start + #open_n] == *#open_b
                        {
                            while j < bytes.len() {
                                let ns = #table[st as usize * 256 + bytes[j] as usize];
                                if ns == 0 { break; }
                                st = ns;
                                j += 1;
                                if #acc[st as usize] {
                                    last = ::core::option::Option::Some(j);
                                }
                            }
                            if let ::core::option::Option::Some(end) = last {
                                out.push((start as u32, end as u32));
                                i = end;
                                continue 'outer;
                            }
                        }
                        return ::core::result::Result::Err(
                            #runtime::lex::LexError {
                                offset: start,
                                expected: #runtime::lex::Expected::Bytes(
                                    __PARSO_FAM_E_std[st as usize],
                                ),
                                found: bytes.get(j).copied(),
                            },
                        );
                    }
                };
            }
            let open_n = d.open.len();
            let close_n = d.close.len();
            // Baked error data: the open/close literals for lcp walks,
            // the body-continue set, and the escape structure.
            let open_lit = lit_bytes(&d.open);
            let close_lit = lit_bytes(&d.close);
            let body_cont = body_continue_expr(runtime);
            let esc_const = match &d.escapes {
                Some((esc0, kinds)) => {
                    let e0 = *esc0 as u32 as u8;
                    let mut simple: Vec<u8> = Vec::new();
                    let mut hex = Vec::new();
                    for kind in kinds {
                        match kind {
                            Escape::Simple(f) => {
                                simple.extend(f.iter().map(|c| *c as u32 as u8));
                            }
                            Escape::Hex { marker, digits, count } => {
                                let mk = *marker as u32 as u8;
                                let set = byte_set_expr(
                                    runtime,
                                    digits.iter().map(|c| *c as u32 as u8).collect(),
                                );
                                let cnt = *count as u8;
                                hex.push(quote! { (#mk, #set, #cnt) });
                            }
                        }
                    }
                    let simple_set = byte_set_expr(runtime, simple);
                    quote! {
                        const ESC: &#runtime::lex::EscapeSpec =
                            &#runtime::lex::EscapeSpec {
                                esc0: #e0,
                                simple: #simple_set,
                                hex: &[#(#hex),*],
                            };
                    }
                }
                None => quote! {},
            };
            let needle = byte_matches(&d.needles, quote! { bytes[j] });
            let close_cond = inline_starts(
                quote! { bytes },
                quote! { j },
                &d.close,
            );
            let nd = d.needles.clone();
            // When esc0 == close0 an escape position is also a valid
            // close: record the last one so an EOF failure can
            // backtrack to the longest accepting close (`'''` lexes as
            // `''` + error, exactly like the tables).
            let esc0_is_close = matches!(&d.escapes, Some((e0, _)) if !d.close.is_empty() && *e0 == d.close[0]);
            let alt_close_decl = if esc0_is_close {
                quote! {
                    let mut alt_close: ::core::option::Option<usize> =
                        ::core::option::Option::None;
                }
            } else {
                quote! {}
            };
            let mark = if esc0_is_close {
                quote! { alt_close = ::core::option::Option::Some(j); }
            } else {
                quote! {}
            };
            let esc_block = match &d.escapes {
                Some((esc0, kinds)) => {
                    let e0 = *esc0 as u32 as u8;
                    let mut checks = Vec::new();
                    for kind in kinds {
                        match kind {
                            Escape::Simple(f) => {
                                let m =
                                    class_matches(f, quote! { bytes[j + 1] });
                                checks.push(quote! {
                                    if j + 1 < bytes.len() && #m {
                                        #mark
                                        j += 2;
                                        continue 'scan;
                                    }
                                });
                            }
                            Escape::Hex {
                                marker,
                                digits,
                                count,
                            } => {
                                let mk = *marker as u32 as u8;
                                let n = count;
                                let dm = class_matches(
                                    digits,
                                    quote! { bytes[j + 2 + k] },
                                );
                                checks.push(quote! {
                                    if j + 2 + #n <= bytes.len()
                                        && bytes[j + 1] == #mk
                                        && (0..#n).all(|k| #dm)
                                    {
                                        #mark
                                        j += 2 + #n;
                                        continue 'scan;
                                    }
                                });
                            }
                        }
                    }
                    quote! {
                        if bytes[j] == #e0 {
                            #(#checks)*
                            // A locally-failed escape is not fatal when
                            // esc₀ == close₀ (SQL `''`): the close
                            // verify decides.
                            if #close_cond {
                                j += #close_n;
                                out.push((start as u32, j as u32));
                                i = j;
                                continue 'outer;
                            }
                            return ::core::result::Result::Err(
                                #runtime::lex::escape_error(
                                    ESC,
                                    bytes,
                                    start,
                                    j,
                                ),
                            );
                        }
                    }
                }
                None => quote! {},
            };
            let open_cond = inline_starts(
                quote! { bytes },
                quote! { i },
                &d.open,
            );
            let alt_fallback = if esc0_is_close {
                let close_at_p = inline_starts(
                    quote! { bytes },
                    quote! { p },
                    &d.close,
                );
                quote! {
                    if let ::core::option::Option::Some(p) = alt_close
                        && #close_at_p
                    {
                        j = p + #close_n;
                        out.push((start as u32, j as u32));
                        i = j;
                        continue 'outer;
                    }
                }
            } else {
                quote! {}
            };
            let open_err = quote! {
                return ::core::result::Result::Err(
                    #runtime::lex::lit_mismatch_error(&[OPEN], bytes, start, start),
                )
            };
            let body_err = quote! {
                return ::core::result::Result::Err(#runtime::lex::LexError {
                    offset: start,
                    expected: #runtime::lex::Expected::Bytes(BODY_CONT),
                    found: None,
                })
            };
            let close_err = quote! {
                return ::core::result::Result::Err(
                    #runtime::lex::lit_mismatch_error(&[CLOSE], bytes, start, j),
                )
            };
            quote! {
                #pat => {
                    const OPEN: &[u8] = #open_lit;
                    const CLOSE: &[u8] = #close_lit;
                    const BODY_CONT: #runtime::lex::ByteSet = #body_cont;
                    #esc_const
                    #alt_close_decl
                    if !(#open_cond) {
                        #open_err
                    }
                    let mut j = i + #open_n;
                    'scan: loop {
                        // Body skip. Under avx2 (a consumer opting
                        // into target-cpu=native or the feature
                        // directly): a fixed-trip mask accumulation —
                        // the shape LLVM vectorizes to vpcmpeqb +
                        // vpmovmskb, 32 bytes per compare group, with
                        // trailing_zeros landing on the first needle.
                        // Otherwise the portable u64 SWAR.
                        #[cfg(target_feature = "avx2")]
                        'chunks: while j + 32 <= bytes.len() {
                            let c = &bytes[j..j + 32];
                            let mut mask = 0u32;
                            for k in 0..32 {
                                let b = c[k];
                                mask |= ((#(b == #nd)||*) as u32) << k;
                            }
                            if mask != 0 {
                                j += mask.trailing_zeros() as usize;
                                break 'chunks;
                            }
                            j += 32;
                        }
                        #[cfg(not(target_feature = "avx2"))]
                        'chunks: while j + 8 <= bytes.len() {
                            let mut buf = [0u8; 8];
                            buf.copy_from_slice(&bytes[j..j + 8]);
                            let v = u64::from_le_bytes(buf);
                            #(
                                if __PARSO_HAS_ZERO(
                                    v ^ (#nd as u64)
                                        * 0x0101_0101_0101_0101u64,
                                ) {
                                    break 'chunks;
                                }
                            )*
                            j += 8;
                        }
                        while j < bytes.len() && !(#needle) {
                            j += 1;
                        }
                        if j >= bytes.len() {
                            #alt_fallback
                            #body_err
                        }
                        #esc_block
                        if #close_cond {
                            j += #close_n;
                            out.push((start as u32, j as u32));
                            i = j;
                            continue 'outer;
                        }
                        #close_err
                    }
                }
            }
        }
        StructuralArm::Family(f) => family_arm_code(f, &pat, &runtime),
        StructuralArm::Staged(st) => {
            let mut body: Vec<TokenStream2> = Vec::new();
            for stage in &st.stages {
                match stage {
                    Stage::OptChar(cs) => {
                        let m = class_matches(cs, quote! { bytes[i] });
                        body.push(quote! {
                            if i < bytes.len() && #m {
                                i += 1;
                            }
                        });
                    }
                    Stage::Run(cs) => {
                        let m = class_matches(cs, quote! { bytes[i] });
                        let set = byte_set_expr(
                            runtime,
                            cs.iter().map(|c| *c as u32 as u8).collect(),
                        );
                        body.push(quote! {
                            if i < bytes.len() && #m {
                                i += 1;
                                while i < bytes.len() && #m {
                                    i += 1;
                                }
                            } else {
                                return ::core::result::Result::Err(
                                    #runtime::lex::LexError {
                                        offset: start,
                                        expected: #runtime::lex::Expected::Bytes(#set),
                                        found: bytes.get(i).copied(),
                                    },
                                );
                            }
                        });
                    }
                    Stage::FirstDigit { lit, head, rest } => {
                        let l = *lit as u32 as u8;
                        let hm = class_matches(head, quote! { bytes[i] });
                        let rm = class_matches(rest, quote! { bytes[i] });
                        let mut bytes_set: Vec<u8> =
                            head.iter().map(|c| *c as u32 as u8).collect();
                        bytes_set.push(l);
                        let set = byte_set_expr(runtime, bytes_set);
                        body.push(quote! {
                            if i < bytes.len() && bytes[i] == #l {
                                i += 1;
                            } else if i < bytes.len() && #hm {
                                i += 1;
                                while i < bytes.len() && #rm {
                                    i += 1;
                                }
                            } else {
                                return ::core::result::Result::Err(
                                    #runtime::lex::LexError {
                                        offset: start,
                                        expected: #runtime::lex::Expected::Bytes(#set),
                                        found: bytes.get(i).copied(),
                                    },
                                );
                            }
                        });
                    }
                    Stage::OptSeq(parts) => {
                        let mut pbody: Vec<TokenStream2> = Vec::new();
                        for part in parts {
                            match part {
                                SeqPart::Char(cs) => {
                                    let m = class_matches(
                                        cs,
                                        quote! { bytes[j] },
                                    );
                                    pbody.push(quote! {
                                        if j < bytes.len() && #m {
                                            j += 1;
                                        } else {
                                            break 'parts;
                                        }
                                    });
                                }
                                SeqPart::OptChar(cs) => {
                                    let m = class_matches(
                                        cs,
                                        quote! { bytes[j] },
                                    );
                                    pbody.push(quote! {
                                        if j < bytes.len() && #m {
                                            j += 1;
                                        }
                                    });
                                }
                                SeqPart::Run { class, min1 } => {
                                    let m = class_matches(
                                        class,
                                        quote! { bytes[j] },
                                    );
                                    if *min1 {
                                        pbody.push(quote! {
                                            if j < bytes.len() && #m {
                                                j += 1;
                                                while j < bytes.len()
                                                    && #m
                                                {
                                                    j += 1;
                                                }
                                            } else {
                                                break 'parts;
                                            }
                                        });
                                    } else {
                                        pbody.push(quote! {
                                            if j < bytes.len() && #m {
                                                j += 1;
                                                while j < bytes.len()
                                                    && #m
                                                {
                                                    j += 1;
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                        }
                        body.push(quote! {
                            'parts: {
                                let mut j = i;
                                #(#pbody)*
                                i = j;
                            }
                        });
                    }
                }
            }
            quote! {
                #pat => {
                    #(#body)*
                    out.push((start as u32, i as u32));
                    continue 'outer;
                }
            }
        }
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

#[proc_macro]
pub fn lexer(input: TokenStream) -> TokenStream {
    let parsed: LexerInput = match syn::parse(input) {
        Ok(p) => p,
        Err(e) => return e.to_compile_error().into(),
    };
    let runtime = match resolve_runtime() {
        Ok(r) => r,
        Err(e) => return e.to_compile_error().into(),
    };

    // Compile-time checking: run the real construction checks on the
    // lowered expressions.
    let ws_re = to_re(&parsed.ws);
    let lowered: Vec<Re<char>> = parsed.tokens.iter().map(|(_, e)| to_re(e)).collect();
    let regexes = lowered.clone();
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
    // The merged automaton for inline emission: when it fit the state
    // cap, the fallback becomes const tables and the runtime engine is
    // not built at all; otherwise the runtime fallback stays.
    let merged_tables = Lexer::new(ws_out, to_re(&parsed.ws), lowered.clone())
        .ok()
        .and_then(|l| l.compile_bytes())
        .and_then(|b| b.merged_automaton_data());

    // -----------------------------------------------------------------
    // Group planning: the same planner the runtime uses, over the
    // lowered regexes — one shape analysis, two consumers. Groups with
    // any Other-shaped member or a non-ASCII shape emit nothing and
    // fall back to the tables.
    let plan = parso_core::shape::plan(&lowered);

    // -----------------------------------------------------------------
    // Emission.
    let vis = &parsed.vis;
    let name = &parsed.name;
    let module = format_ident!("{}", name.to_string().to_lowercase());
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

    let ws_all_ascii = ws_chars.iter().all(|c| (*c as u32) < 128);
    let ws_table: Vec<bool> = (0..256u32)
        .map(|b| {
            ws_all_ascii
                && b < 128
                && ws_chars.contains(&char::from_u32(b).expect("ascii"))
        })
        .collect();
    let dispatch: Vec<u8> = plan.dispatch.clone();

    // -----------------------------------------------------------------
    // The structural template: when the whole grammar is strictly
    // first-byte dispatchable — every token a literal, delimited,
    // staged or run shape, no first-byte collisions, ASCII shapes —
    // the module also emits the simdjson-style stage-1 scan: one
    // validating pass, one (start, end) pair per token.
    let structural_code = {
        let ws_bytes: Vec<u8> =
            ws_chars.iter().map(|c| *c as u32 as u8).collect();
        parso_core::shape::structural_arms(&lowered, &ws_bytes).map(
            |(arms, dispatch)| {
                let kind_table: Vec<u8> = (0..256usize)
                    .map(|b| if dispatch[b] != 0 { dispatch[b] - 1 } else { 0 })
                    .collect();
                let arm_code: Vec<TokenStream2> = arms
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| {
                        // Kinds claimed by a family arm have no
                        // dispatch byte of their own (the family
                        // carries them); their standalone arms are
                        // unreachable and would emit an empty pattern.
                        (0..256usize).any(|b| dispatch[b] == (*k + 1) as u8)
                    })
                    .map(|(k, arm)| {
                        structural_arm_code(arm, &dispatch, k, &runtime)
                    })
                    .collect();
                // The wildcard's expected set: every byte that starts
                // some token — the filtered start row, baked as a
                // constant.
                let starts: Vec<u8> = (0..256u32)
                    .filter(|&b| dispatch[b as usize] != 0)
                    .map(|b| b as u8)
                    .collect();
                let starts_set = byte_set_expr(&runtime, starts);
                let family_kind_arms =
                    family_kind_arms(&arms);
                quote! {
                    /// simdjson-style stage 1 for this grammar (the
                    /// shape gate ran at compile time), emitted as
                    /// code — constant arms, no descriptor to
                    /// interpret: one validating pass, one
                    /// `(start, end)` pair per token, eight bytes
                    /// each; kinds from first bytes through
                    /// [`STRUCTURAL_KIND`]. Errors carry token-start
                    /// offsets, the same convention as [`lex`].
                    pub fn structural(
                        input: &str,
                    ) -> ::core::result::Result<
                        ::std::vec::Vec<(u32, u32)>,
                        #runtime::lex::LexError,
                    > {
                        let bytes = input.as_bytes();
                        let mut out = ::std::vec::Vec::with_capacity(
                            bytes.len() / 3 + 1,
                        );
                        let mut i = 0usize;
                        'outer: while i < bytes.len() {
                            while i < bytes.len()
                                && WS[bytes[i] as usize]
                            {
                                i += 1;
                            }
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
                        ::core::result::Result::Ok(out)
                    }

                    /// First byte → token index for singleton
                    /// bytes; a family byte carries the family's arm
                    /// index (the kind needs the trie walk below).
                    #[allow(non_upper_case_globals)]
                    pub const STRUCTURAL_KIND: [u8; 256] =
                        [#(#kind_table),*];

                    /// The kind of the token starting at `start`.
                    /// Family bytes walk the trie on the input;
                    /// everything else is one table lookup.
                    pub fn kind_at(input: &str, start: usize) -> #name {
                        let b = input.as_bytes();
                        match b[start] {
                            #(#family_kind_arms)*
                            _ => kind_of(
                                STRUCTURAL_KIND[b[start] as usize] as usize,
                            ),
                        }
                    }
                }
            },
        )
    };

    // Group code: run scans + literal comparisons + the walk-back,
    // exactly the algorithm of `shape::scan`, unrolled per group.
    let group_arms: Vec<TokenStream2> = plan
        .groups
        .iter()
        .enumerate()
        .map(|(g, group)| {
            let slot = (g + 1) as u8;
            let member_code: Vec<TokenStream2> = group
                .members
                .iter()
                .map(|m| match m {
                    parso_core::shape::Member::Run { kind, run } => {
                        let variant = &variants[*kind];
                        let table_name =
                            format_ident!("__PARSO_CLASS_{}", variants[*kind]);
                        let excluded: Vec<&Vec<char>> = run.excluded.iter().collect();
                        let exclusion_checks: Vec<TokenStream2> = run
                            .excluded
                            .iter()
                            .map(|e| {
                                let len = e.len();
                                let text: String = e.iter().collect();
                                quote! {
                                    if best_len < #len
                                        && #len <= run_len
                                        && run_len == #len
                                        && bytes[start..start + #len]
                                            == #text.as_bytes()
                                    {
                                        // excluded at this length; the
                                        // walk-back steps down
                                    }
                                }
                            })
                            .collect();
                        let _ = excluded;
                        // Walk-back as a loop over the exclusion lengths.
                        let exclusion_lens: Vec<usize> =
                            run.excluded.iter().map(|e| e.len()).collect();
                        let exclusion_strs: Vec<String> = run
                            .excluded
                            .iter()
                            .map(|e| e.iter().collect())
                            .collect();
                        let _ = exclusion_checks;
                        quote! {{
                            let mut i = start;
                            while i < bytes.len()
                                && #table_name[bytes[i] as usize]
                            {
                                i += 1;
                            }
                            let mut run_len = i - start;
                            'walk: while run_len > 0 {
                                #(
                                    if run_len == #exclusion_lens
                                        && &bytes[start..start + run_len]
                                            == #exclusion_strs.as_bytes()
                                    {
                                        run_len -= 1;
                                        continue 'walk;
                                    }
                                )*
                                break;
                            }
                            if run_len > best_len {
                                best_len = run_len;
                                best = ::core::option::Option::Some(#name::#variant);
                            }
                        }}
                    }
                    parso_core::shape::Member::Lit { kind, lit } => {
                        let variant = &variants[*kind];
                        let text: String = lit.iter().collect();
                        let len = lit.len();
                        quote! {{
                            if #len > best_len
                                && bytes.len() - start >= #len
                                && &bytes[start..start + #len]
                                    == #text.as_bytes()
                            {
                                best_len = #len;
                                best = ::core::option::Option::Some(#name::#variant);
                            }
                        }}
                    }
                    parso_core::shape::Member::Staged { kind, staged } => {
                        let variant = &variants[*kind];

                        // Collect and dedupe the stage classes as tables.
                        let mut classes: Vec<Vec<char>> = Vec::new();
                        let class_ident = |cs: &Vec<char>,
                                               classes: &mut Vec<Vec<char>>|
                         -> Ident {
                            if let Some(i) =
                                classes.iter().position(|c| c == cs)
                            {
                                return format_ident!(
                                    "__PARSO_N{}_T{}",
                                    variant,
                                    i
                                );
                            }
                            classes.push(cs.clone());
                            format_ident!(
                                "__PARSO_N{}_T{}",
                                variant,
                                classes.len() - 1
                            )
                        };
                        // Gather class idents per stage part first, so
                        // the table consts can be emitted alongside.
                        enum StageShape {
                            OptChar(Ident),
                            Run(Ident),
                            FirstDigit { lit: char, head: Ident, rest: Ident },
                            OptSeq(Vec<(SeqShape, Ident)>),
                        }
                        enum SeqShape {
                            Char,
                            OptChar,
                            Run { min1: bool },
                        }
                        let mut shapes: Vec<StageShape> = Vec::new();
                        for stage in &staged.stages {
                            match stage {
                                parso_core::shape::Stage::OptChar(cs) => {
                                    shapes.push(StageShape::OptChar(
                                        class_ident(cs, &mut classes),
                                    ));
                                }
                                parso_core::shape::Stage::Run(cs) => {
                                    shapes.push(StageShape::Run(class_ident(
                                        cs,
                                        &mut classes,
                                    )));
                                }
                                parso_core::shape::Stage::FirstDigit {
                                    lit,
                                    head,
                                    rest,
                                } => {
                                    let h = class_ident(head, &mut classes);
                                    let r = class_ident(rest, &mut classes);
                                    shapes.push(StageShape::FirstDigit {
                                        lit: *lit,
                                        head: h,
                                        rest: r,
                                    });
                                }
                                parso_core::shape::Stage::OptSeq(parts) => {
                                    let mut seq = Vec::new();
                                    for p in parts {
                                        match p {
                                            parso_core::shape::SeqPart::Char(cs) => {
                                                seq.push((
                                                    SeqShape::Char,
                                                    class_ident(cs, &mut classes),
                                                ));
                                            }
                                            parso_core::shape::SeqPart::OptChar(cs) => {
                                                seq.push((
                                                    SeqShape::OptChar,
                                                    class_ident(cs, &mut classes),
                                                ));
                                            }
                                            parso_core::shape::SeqPart::Run {
                                                class,
                                                min1,
                                            } => {
                                                seq.push((
                                                    SeqShape::Run { min1: *min1 },
                                                    class_ident(class, &mut classes),
                                                ));
                                            }
                                        }
                                    }
                                    shapes.push(StageShape::OptSeq(seq));
                                }
                            }
                        }

                        // Emit the stage code.
                        let stage_code: Vec<TokenStream2> = shapes
                            .iter()
                            .map(|shape| match shape {
                                StageShape::OptChar(t) => quote! {
                                    if i < bytes.len()
                                        && #t[bytes[i] as usize]
                                    {
                                        i += 1;
                                    }
                                },
                                StageShape::Run(t) => quote! {
                                    if i < bytes.len()
                                        && #t[bytes[i] as usize]
                                    {
                                        i += 1;
                                        while i < bytes.len()
                                            && #t[bytes[i] as usize]
                                        {
                                            i += 1;
                                        }
                                    } else {
                                        break 'scan;
                                    }
                                },
                                StageShape::FirstDigit { lit, head, rest } => {
                                    let lit_b = *lit as u32 as u8;
                                    quote! {
                                        if i < bytes.len()
                                            && bytes[i] == #lit_b
                                        {
                                            i += 1;
                                        } else if i < bytes.len()
                                            && #head[bytes[i] as usize]
                                        {
                                            i += 1;
                                            while i < bytes.len()
                                                && #rest[bytes[i] as usize]
                                            {
                                                i += 1;
                                            }
                                        } else {
                                            break 'scan;
                                        }
                                    }
                                }
                                StageShape::OptSeq(parts) => {
                                    let part_code: Vec<TokenStream2> = parts
                                        .iter()
                                        .map(|(shape, t)| match shape {
                                            SeqShape::Char => quote! {
                                                if j < bytes.len()
                                                    && #t[bytes[j] as usize]
                                                {
                                                    j += 1;
                                                } else {
                                                    break 'trial;
                                                }
                                            },
                                            SeqShape::OptChar => quote! {
                                                if j < bytes.len()
                                                    && #t[bytes[j] as usize]
                                                {
                                                    j += 1;
                                                }
                                            },
                                            SeqShape::Run { min1: true } => quote! {
                                                if j < bytes.len()
                                                    && #t[bytes[j] as usize]
                                                {
                                                    j += 1;
                                                    while j < bytes.len()
                                                        && #t[bytes[j] as usize]
                                                    {
                                                        j += 1;
                                                    }
                                                } else {
                                                    break 'trial;
                                                }
                                            },
                                            SeqShape::Run { min1: false } => quote! {
                                                while j < bytes.len()
                                                    && #t[bytes[j] as usize]
                                                {
                                                    j += 1;
                                                }
                                            },
                                        })
                                        .collect();
                                    quote! {
                                        'trial: {
                                            let mut j = i;
                                            #(#part_code)*
                                            i = j;
                                        }
                                    }
                                }
                            })
                            .collect();

                        let staged_tables: Vec<TokenStream2> = classes
                            .iter()
                            .enumerate()
                            .map(|(idx, cs)| {
                                let name = format_ident!(
                                    "__PARSO_N{}_T{}",
                                    variant,
                                    idx
                                );
                                let table: Vec<bool> = (0..256u32)
                                    .map(|b| {
                                        cs.contains(
                                            &char::from_u32(b)
                                                .expect("ascii"),
                                        )
                                    })
                                    .collect();
                                quote! {
                                    #[allow(non_upper_case_globals)]
                                    const #name: [bool; 256] =
                                        [#(#table),*];
                                }
                            })
                            .collect();

                        quote! {{
                            #(#staged_tables)*
                            let mut i = start;
                            'scan: {
                                #(#stage_code)*
                                let len = i - start;
                                if len > best_len {
                                    best_len = len;
                                    best = ::core::option::Option::Some(
                                        #name::#variant,
                                    );
                                }
                            }
                        }}
                    }
                    parso_core::shape::Member::Delimited { kind, d } => {
                        let variant = &variants[*kind];
                        let open_s: String = d.open.iter().collect();
                        let close_s: String = d.close.iter().collect();
                        let open_len = d.open.len();
                        let close_len = d.close.len();
                        let close0 = d.close[0] as u32 as u8;
                        let needles = &d.needles;

                        let escape_code = match &d.escapes {
                            None => quote! {},
                            Some((esc0, kinds)) => {
                                let esc0 = *esc0 as u32 as u8;
                                let simple = kinds.iter().find_map(|k| match k {
                                    parso_core::shape::Escape::Simple(f) => {
                                        Some(f.clone())
                                    }
                                    _ => None,
                                });
                                let hex = kinds.iter().find_map(|k| match k {
                                    parso_core::shape::Escape::Hex {
                                        marker,
                                        digits,
                                        count,
                                    } => Some((*marker, digits.clone(), *count)),
                                    _ => None,
                                });
                                let follow_table = format_ident!(
                                    "__PARSO_FOLLOW_{}",
                                    variant
                                );
                                let hex_table =
                                    format_ident!("__PARSO_HEX_{}", variant);
                                let mut checks = Vec::new();
                                if let Some(_follows) = &simple {
                                    checks.push(quote! {
                                        if i + 1 < bytes.len()
                                            && #follow_table[bytes[i + 1] as usize]
                                        {
                                            i += 2;
                                            continue 'body;
                                        }
                                    });
                                }
                                if let Some((marker, _digits, count)) = &hex {
                                    let marker = *marker as u32 as u8;
                                    let count = *count;
                                    checks.push(quote! {
                                        if i + 2 + #count <= bytes.len()
                                            && bytes[i + 1] == #marker
                                            && (0..#count).all(|k| {
                                                #hex_table
                                                    [bytes[i + 2 + k] as usize]
                                            })
                                        {
                                            i += 2 + #count;
                                            continue 'body;
                                        }
                                    });
                                }
                                quote! {
                                    if bytes[i] == #esc0 {
                                        #(#checks)*
                                        // A locally-failed escape falls
                                        // through to the close verify:
                                        // escapes are a greedy
                                        // preference, never an exclusion.
                                    }
                                }
                            }
                        };

                        quote! {{
                            // Delimited body: verify open, SWAR-skip the
                            // body, handle escapes, verify close.
                            if bytes.len() - start >= #open_len
                                && &bytes[start..start + #open_len]
                                    == #open_s.as_bytes()
                            {
                                let mut i = start + #open_len;
                                let mut done = false;
                                'body: loop {
                                    while i + 8 <= bytes.len() {
                                        let mut buf = [0u8; 8];
                                        buf.copy_from_slice(
                                            &bytes[i..i + 8],
                                        );
                                        let v =
                                            u64::from_le_bytes(buf);
                                        #(
                                            if __PARSO_HAS_ZERO(
                                                v ^ (#needles as u64)
                                                    * 0x0101_0101_0101_0101u64,
                                            ) {
                                                break;
                                            }
                                        )*
                                        i += 8;
                                    }
                                    while i < bytes.len()
                                        #( && bytes[i] != #needles )*
                                    {
                                        i += 1;
                                    }
                                    if i >= bytes.len() {
                                        break 'body;
                                    }
                                    #escape_code
                                    if bytes[i] == #close0
                                        && i + #close_len <= bytes.len()
                                        && &bytes[i..i + #close_len]
                                            == #close_s.as_bytes()
                                    {
                                        i += #close_len;
                                        done = true;
                                        break 'body;
                                    }
                                    break 'body;
                                }
                                let len = i - start;
                                if done && len > best_len {
                                    best_len = len;
                                    best = ::core::option::Option::Some(
                                        #name::#variant,
                                    );
                                }
                            }
                        }}
                    }
                })
                .collect();
            quote! {
                #slot => {
                    let mut best: ::core::option::Option<#name> =
                        ::core::option::Option::None;
                    let mut best_len = 0usize;
                    #(#member_code)*
                    if let Some(kind) = best {
                        out.push((kind, start..start + best_len));
                        pos = start + best_len;
                        continue 'outer;
                    }
                    // No member matched: fall through to the tables.
                }
            }
        })
        .collect();

    // Class-table consts for every run member, escape tables for every
    // delimited member, and the SWAR helper when any delimited exists.
    let mut emitted_tables: Vec<(Ident, Vec<bool>)> = Vec::new();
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

    let fallback_code = match &merged_tables {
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
                    state = entry;
                    i += 1;
                    let acc = __PARSO_M_ACC[state as usize];
                    if acc != 0 {
                        best = ::core::option::Option::Some((
                            (acc - 1) as usize,
                            i - start,
                        ));
                    }
                }
                match best {
                    ::core::option::Option::Some((kind, len)) => {
                        out.push((kind_of(kind), start..start + len));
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
            }
        }
        None => quote! {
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
        },
    };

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

    let expanded = quote! {
        #vis mod #module {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            pub enum #name {
                #(#variants),*
            }

            #(#markers)*

            #[allow(non_upper_case_globals)]
            const WS: [bool; 256] = [#(#ws_table),*];
            #[allow(non_upper_case_globals)]
            const DISPATCH: [u8; 256] = [#(#dispatch),*];
            #(#class_tables)*

            #once_lock

            #swar_helper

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
                let mut out =
                    ::std::vec::Vec::with_capacity(bytes.len() / 4 + 1);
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
                        #(#group_arms)*
                        _ => {}
                    }
                    // Fallback: maximal munch — inline const tables
                    // when the merged automaton fit the cap, the
                    // runtime engine otherwise.
                    #fallback_code
                }
            }

            #structural_code
        }
    };
    if std::env::var_os("PARSO_DUMP").is_some() {
        eprintln!("{expanded}");
    }
    expanded.into()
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
// nonterminal (`empty`/`some`, `one`/`more`, `alt0`/`alt1`…). Every
// alternative names its production; the node is the rule. `Grammar`
// construction, validation and LR promotion all run here in the macro:
// failures become compile errors at the offending rule.

/// One sequence element before sugar lowering.
#[derive(Clone)]
enum SeqItem {
    Char(char),
    Ref(Ident),
    /// `[ … ]` — optional.
    Opt(Vec<SeqItem>),
    /// `( … )*` / `( … )+` over the first alternative's items.
    Rep { items: Vec<SeqItem>, plus: bool },
    /// `( a | b )` — wraps in a fresh nonterminal.
    Group(Vec<Vec<SeqItem>>),
}

struct GrammarInput {
    name: Ident,
    tokens_path: Option<syn::Path>,
    start: Option<Ident>,
    labels: Vec<(char, String)>,
    token_labels: Vec<(String, String)>,
    rules: Vec<(Ident, Vec<(Vec<SeqItem>, String)>)>,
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
            } else if alts.len() > 1 {
                items.push(SeqItem::Group(alts));
            } else {
                items.extend(alts.remove(0));
            }
        } else if input.peek(syn::LitChar) {
            let c: syn::LitChar = input.parse()?;
            items.push(SeqItem::Char(c.value()));
        } else {
            items.push(SeqItem::Ref(input.parse()?));
        }
    }
    Ok(items)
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
            rules: Vec::new(),
        };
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
                    let mut alts: Vec<(Vec<SeqItem>, String)> = Vec::new();
                    while !body.is_empty() {
                        let items = parse_seq(&body)?;
                        body.parse::<Token![=]>()?;
                        let prod: syn::LitStr = body.parse()?;
                        if body.peek(Token![,]) {
                            body.parse::<Token![,]>()?;
                        }
                        alts.push((items, prod.value()));
                    }
                    if alts.is_empty() {
                        return Err(syn::Error::new(rule.span(), "a rule needs at least one alternative"));
                    }
                    out.rules.push((rule, alts));
                }
                other => {
                    return Err(syn::Error::new(
                        kw.span(),
                        format!("expected `tokens`, `start`, `label` or `rule`, got `{other}`"),
                    ));
                }
            }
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

fn fresh(counter: &mut usize) -> usize {
    *counter += 1;
    *counter
}

#[proc_macro]
pub fn grammar(input: TokenStream) -> TokenStream {
    let parsed = match syn::parse::<GrammarInput>(input.clone()) {
        Ok(p) => p,
        Err(e) => return e.to_compile_error().into(),
    };
    expand_grammar(parsed).into()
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
    // LR promotion is optional (the forest engine is always correct);
    // nothing to enforce here, but failures of the two hard checks
    // above never reach the user's build.

    // Emission.
    let module = format_ident!("{}", parsed.name.to_string().to_lowercase());
    let row_code = rows.iter().map(|(node, nt, prod, syms)| {
        let sym_code = syms.iter().map(|s| match s {
            Sym::Exact(c) => quote! { #runtime::cfg::Sym::Exact(#c) },
            Sym::Payload(p) => quote! { #runtime::cfg::Sym::Payload(#p) },
            Sym::NonTerm(n) => quote! { #runtime::cfg::Sym::NonTerm(#n) },
        });
        match prod {
            Some(p) => quote! {
                (#node, #nt, ::core::option::Option::Some(#p), ::std::vec![#(#sym_code),*]),
            },
            None => quote! {
                (#node, #nt, ::core::option::Option::None, ::std::vec![#(#sym_code),*]),
            },
        }
    });
    let label_arms = parsed.labels.iter().map(|(c, text)| {
        quote! { #runtime::lr::ExpectedTerm::Exact(#c) => ::std::format!("{}", #text), }
    });
    let token_label_arms = parsed.token_labels.iter().map(|(name, text)| {
        quote! { #runtime::lr::ExpectedTerm::Payload(#name) => ::std::format!("{}", #text), }
    });
    let token_markers: Vec<_> = match parsed.tokens_path.as_ref() {
        Some(path) => token_refs
            .iter()
            .map(|t| {
                let marker = format_ident!("__token_{}", t);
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
    quote! {
        pub mod #module {
            pub const START: &str = #start_str;

            /// The grammar — construction and validation ran at compile
            /// time; this rebuilds the same checked tables.
            pub fn grammar(
            ) -> #runtime::cfg::Grammar<char, &'static str, &'static str, &'static str, &'static str> {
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
        }
    }
}

fn sym_ref(s: &parso_core::cfg::Sym<char, String, String>) -> parso_core::cfg::Sym<char, &str, &str> {
    match s {
        parso_core::cfg::Sym::Exact(c) => parso_core::cfg::Sym::Exact(*c),
        parso_core::cfg::Sym::Payload(p) => parso_core::cfg::Sym::Payload(p),
        parso_core::cfg::Sym::NonTerm(n) => parso_core::cfg::Sym::NonTerm(n),
    }
}
