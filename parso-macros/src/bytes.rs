//! `lexer!` over bytes: `pub bytes Name { … }`.
//!
//! A byte lexer has no whitespace and its tokens abut, so it is a
//! [`parso_core::counted::CountedLexer`]: a token is one or more forms,
//! `|` between them, each a header and optionally what follows it,
//!
//! ```text
//! Nil   = 0xC0;
//! Int   = [0x00..=0x7F] | 0xCC any | 0xCD any{2};
//! Str   = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16);
//! Array = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16);
//! Map   = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16);
//! Ext   = 0xC7 bytes(u8 + 1);
//! end End;
//! ```
//!
//! `bytes(n)` is that many bytes more in the token, `items(n)` that many
//! tokens after it and then the `end` token. `n` is the header's first
//! byte under a mask, `tag & m`, or a big-endian field `u8`, `u16` or
//! `u32` or `u64` that the header then ends with, times and plus a
//! constant; or a constant alone, `items(1)` for a tag and the one value
//! it is of.
//!
//! A container that says no count is `items(..)`, and is closed by the
//! end token's own bytes, `end End = 0xFF;`: the end token is then those
//! bytes there and no bytes where a count ran out.
//!
//! The checks are the counted lexer's and run here, so a lexer that is
//! not a prefix code doesn't compile. Where a first byte settles each
//! header the scanner is two tables; otherwise it is built on first use.

use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Lit, LitInt, Token};

use parso_core::counted::{Count, CountFrom, CountedCtorError, CountedLexer, Form, Then};
use parso_core::re::Re;

/// Whether the macro's input is `[pub] bytes Name { … }`.
pub(crate) fn is_byte_lexer(input: &TokenStream2) -> bool {
    let tokens: Vec<TokenTree> = input.clone().into_iter().collect();
    tokens.windows(3).any(|w| {
        matches!(&w[0], TokenTree::Ident(i) if i == "bytes")
            && matches!(&w[1], TokenTree::Ident(_))
            && matches!(&w[2], TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Brace)
    })
}

/// A regular expression over bytes, as written.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bytes {
    /// One of these ranges, or with `true` none of them.
    Class(Vec<(u8, u8)>, bool),
    Text(Vec<u8>),
    Any,
    Concat(Vec<Bytes>),
    Alt(Vec<Bytes>),
    Star(Box<Bytes>),
    Plus(Box<Bytes>),
    Opt(Box<Bytes>),
    Times(Box<Bytes>, usize),
}

impl Bytes {
    fn re(&self) -> Re<u8> {
        match self {
            Bytes::Class(ranges, negated) => {
                let members = ranges.iter().flat_map(|&(lo, hi)| lo..=hi);
                if *negated { Re::not_set(members) } else { Re::set(members) }
            }
            Bytes::Text(text) => Re::string(text.iter().copied()),
            Bytes::Any => Re::any(),
            Bytes::Concat(parts) => Re::concat_all(parts.iter().map(Bytes::re)),
            Bytes::Alt(parts) => Re::union_all(parts.iter().map(Bytes::re)),
            Bytes::Star(inner) => inner.re().star(),
            Bytes::Plus(inner) => inner.re().plus(),
            Bytes::Opt(inner) => inner.re().opt(),
            Bytes::Times(inner, n) => inner.re().repeat(*n, *n),
        }
    }

    /// The same expression built at run time.
    fn tokens(&self, re: &TokenStream2) -> TokenStream2 {
        let all = |parts: &[Bytes]| parts.iter().map(|p| p.tokens(re)).collect::<Vec<_>>();
        match self {
            Bytes::Class(ranges, negated) => {
                let (lo, hi): (Vec<u8>, Vec<u8>) = ranges.iter().copied().unzip();
                let members = quote! { [#((#lo, #hi)),*].into_iter().flat_map(|(lo, hi): (u8, u8)| lo..=hi) };
                if *negated { quote! { #re::not_set(#members) } } else { quote! { #re::set(#members) } }
            }
            Bytes::Text(text) => quote! { #re::string([#(#text),*]) },
            Bytes::Any => quote! { #re::any() },
            Bytes::Concat(parts) => {
                let parts = all(parts);
                quote! { #re::concat_all([#(#parts),*]) }
            }
            Bytes::Alt(parts) => {
                let parts = all(parts);
                quote! { #re::union_all([#(#parts),*]) }
            }
            Bytes::Star(inner) => {
                let inner = inner.tokens(re);
                quote! { #inner.star() }
            }
            Bytes::Plus(inner) => {
                let inner = inner.tokens(re);
                quote! { #inner.plus() }
            }
            Bytes::Opt(inner) => {
                let inner = inner.tokens(re);
                quote! { #inner.opt() }
            }
            Bytes::Times(inner, n) => {
                let inner = inner.tokens(re);
                quote! { #inner.repeat(#n, #n) }
            }
        }
    }

    /// The bytes, if the expression is one string of them.
    fn literal(&self) -> Option<Vec<u8>> {
        match self {
            Bytes::Text(text) => Some(text.clone()),
            Bytes::Class(ranges, false) => match ranges[..] {
                [(lo, hi)] if lo == hi => Some(vec![lo]),
                _ => None,
            },
            Bytes::Concat(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    out.extend(part.literal()?);
                }
                Some(out)
            }
            _ => None,
        }
    }
}

/// One form of a token: `header [bytes(…) | items(…)]`.
pub(crate) struct FormInput {
    pub(crate) span: Span,
    pub(crate) header: Bytes,
    pub(crate) then: Then,
}

pub(crate) struct ByteLexerInput {
    pub(crate) vis: syn::Visibility,
    pub(crate) name: Ident,
    pub(crate) tokens: Vec<(Ident, Vec<FormInput>)>,
    pub(crate) end: Option<Ident>,
    /// The end token's own bytes, `end End = 0xFF;`: what closes a
    /// container of `items(..)`.
    pub(crate) close: Option<FormInput>,
}

fn byte(input: ParseStream) -> syn::Result<u8> {
    match input.parse::<Lit>()? {
        Lit::Byte(b) => Ok(b.value()),
        Lit::Int(n) => n.base10_parse::<u8>().map_err(|_| syn::Error::new(n.span(), "a byte is 0 to 255")),
        other => Err(syn::Error::new(other.span(), "expected a byte: `0xC0` or `b'a'`")),
    }
}

fn atom(input: ParseStream) -> syn::Result<Bytes> {
    if input.peek(syn::token::Paren) {
        let inner;
        syn::parenthesized!(inner in input);
        let expr = alternatives(&inner)?;
        if !inner.is_empty() {
            return Err(inner.error("unexpected input in the group"));
        }
        return Ok(expr);
    }
    if input.peek(syn::token::Bracket) {
        let inner;
        syn::bracketed!(inner in input);
        let negated = inner.parse::<Option<Token![^]>>()?.is_some();
        let mut ranges = Vec::new();
        while !inner.is_empty() {
            let lo = byte(&inner)?;
            let hi = if inner.peek(Token![..=]) {
                let dots = inner.parse::<Token![..=]>()?;
                let hi = byte(&inner)?;
                if hi < lo {
                    return Err(syn::Error::new(dots.spans[0], "the range is empty"));
                }
                hi
            } else {
                lo
            };
            ranges.push((lo, hi));
        }
        if ranges.is_empty() {
            return Err(syn::Error::new(inner.span(), "the class is empty"));
        }
        return Ok(Bytes::Class(ranges, negated));
    }
    if input.peek(Ident) {
        let word: Ident = input.parse()?;
        if word == "any" {
            return Ok(Bytes::Any);
        }
        return Err(syn::Error::new(
            word.span(),
            format!("expected bytes, found `{word}`: a byte lexer's tokens are `0xC0`, `b\"text\"`, `[0x00..=0x7F]` and `any`"),
        ));
    }
    match input.parse::<Lit>()? {
        Lit::Byte(b) => Ok(Bytes::Text(vec![b.value()])),
        Lit::ByteStr(s) if !s.value().is_empty() => Ok(Bytes::Text(s.value())),
        Lit::Int(n) => {
            let b = n.base10_parse::<u8>().map_err(|_| syn::Error::new(n.span(), "a byte is 0 to 255"))?;
            Ok(Bytes::Text(vec![b]))
        }
        other => Err(syn::Error::new(
            other.span(),
            "expected bytes: `0xC0`, `b'a'`, `b\"text\"`, a class in `[…]` or `any`; text in quotes is a char lexer's",
        )),
    }
}

fn postfixed(input: ParseStream) -> syn::Result<Bytes> {
    let mut expr = atom(input)?;
    loop {
        if input.parse::<Option<Token![*]>>()?.is_some() {
            expr = Bytes::Star(Box::new(expr));
        } else if input.parse::<Option<Token![+]>>()?.is_some() {
            expr = Bytes::Plus(Box::new(expr));
        } else if input.parse::<Option<Token![?]>>()?.is_some() {
            expr = Bytes::Opt(Box::new(expr));
        } else if input.peek(syn::token::Brace) {
            let inner;
            syn::braced!(inner in input);
            let n: LitInt = inner.parse()?;
            expr = Bytes::Times(Box::new(expr), n.base10_parse()?);
        } else {
            return Ok(expr);
        }
    }
}

fn is_action(input: ParseStream) -> bool {
    let fork = input.fork();
    matches!(fork.parse::<Ident>(), Ok(word) if word == "bytes" || word == "items")
        && fork.peek(syn::token::Paren)
}

fn sequence(input: ParseStream) -> syn::Result<Bytes> {
    let mut parts = Vec::new();
    while !input.is_empty() && !input.peek(Token![|]) && !input.peek(Token![;]) && !is_action(input) {
        parts.push(postfixed(input)?);
    }
    match parts.len() {
        0 => Err(input.error("expected bytes")),
        1 => Ok(parts.remove(0)),
        _ => Ok(Bytes::Concat(parts)),
    }
}

fn alternatives(input: ParseStream) -> syn::Result<Bytes> {
    let mut parts = vec![sequence(input)?];
    while input.parse::<Option<Token![|]>>()?.is_some() {
        parts.push(sequence(input)?);
    }
    Ok(if parts.len() == 1 { parts.remove(0) } else { Bytes::Alt(parts) })
}

/// `[k *] source [+ k]`, the source being `tag & mask`, `u8`, `u16`,
/// `u32` or `u64`, in parentheses or not; or a constant alone.
fn count(input: ParseStream) -> syn::Result<Count> {
    let small = |n: LitInt| {
        n.base10_parse::<u8>().map_err(|_| syn::Error::new(n.span(), "a constant in a count is 0 to 255"))
    };
    let times = if input.peek(LitInt) {
        let n = small(input.parse()?)?;
        if input.is_empty() {
            // The same count whatever the header: nothing of it is read.
            return Ok(Count { from: CountFrom::Tag(0), times: 1, plus: n });
        }
        let star = input.parse::<Token![*]>()?;
        if n == 0 {
            return Err(syn::Error::new(star.span, "a count is multiplied by zero"));
        }
        Some(n)
    } else {
        None
    };
    let source = |input: ParseStream| -> syn::Result<CountFrom> {
        let word: Ident = input.parse()?;
        Ok(match word.to_string().as_str() {
            "tag" => {
                input.parse::<Token![&]>()?;
                CountFrom::Tag(small(input.parse()?)?)
            }
            "u8" => CountFrom::Field(1),
            "u16" => CountFrom::Field(2),
            "u32" => CountFrom::Field(4),
            "u64" => CountFrom::Field(8),
            _ => {
                return Err(syn::Error::new(
                    word.span(),
                    "a count is read from `tag & mask`, the header's first byte, or a field `u8`, `u16`, `u32` or `u64` after it",
                ));
            }
        })
    };
    let from = if input.peek(syn::token::Paren) {
        let inner;
        syn::parenthesized!(inner in input);
        source(&inner)?
    } else {
        source(input)?
    };
    let plus = match input.parse::<Option<Token![+]>>()? {
        Some(_) => small(input.parse()?)?,
        None => 0,
    };
    Ok(Count { from, times: times.unwrap_or(1), plus })
}

fn form(input: ParseStream) -> syn::Result<FormInput> {
    let span = input.span();
    let mut header = sequence(input)?;
    let mut then = Then::Plain;
    if is_action(input) {
        let word: Ident = input.parse()?;
        let inner;
        syn::parenthesized!(inner in input);
        if inner.peek(Token![..]) {
            let dots = inner.parse::<Token![..]>()?;
            if word == "bytes" || !inner.is_empty() {
                return Err(syn::Error::new(dots.spans[0], "`items(..)` is items up to the end token's own bytes; nothing else is uncounted"));
            }
            return Ok(FormInput { span, header, then: Then::OPEN });
        }
        let count = count(&inner)?;
        if !inner.is_empty() {
            return Err(inner.error("unexpected input after the count"));
        }
        // A field is the bytes the header ends with.
        if let CountFrom::Field(width) = count.from {
            let field = Bytes::Times(Box::new(Bytes::Any), usize::from(width));
            header = match header {
                Bytes::Concat(mut parts) => {
                    parts.push(field);
                    Bytes::Concat(parts)
                }
                one => Bytes::Concat(vec![one, field]),
            };
        }
        then = if word == "bytes" { Then::Bytes(count) } else { Then::Items(count) };
    }
    Ok(FormInput { span, header, then })
}

impl Parse for ByteLexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let vis: syn::Visibility = input.parse()?;
        let marker: Ident = input.parse()?;
        debug_assert_eq!(marker, "bytes");
        let name: Ident = input.parse()?;
        let content;
        syn::braced!(content in input);
        let mut tokens: Vec<(Ident, Vec<FormInput>)> = Vec::new();
        let mut end: Option<Ident> = None;
        let mut close: Option<FormInput> = None;
        while !content.is_empty() {
            let ident: Ident = content.parse()?;
            let taken = |name: &Ident| tokens.iter().any(|(n, _)| n == name) || end.as_ref() == Some(name);
            if ident == "end" && content.peek(Ident) {
                let named: Ident = content.parse()?;
                if content.parse::<Option<Token![=]>>()?.is_some() {
                    let span = content.span();
                    close = Some(FormInput { span, header: sequence(&content)?, then: Then::CLOSE });
                }
                content.parse::<Token![;]>()?;
                if end.is_some() {
                    return Err(syn::Error::new(ident.span(), "the end token is declared twice"));
                }
                if taken(&named) {
                    return Err(syn::Error::new(named.span(), "duplicate token name"));
                }
                end = Some(named);
                continue;
            }
            if ident == "ws" || ident == "mode" {
                return Err(syn::Error::new(
                    ident.span(),
                    format!("a byte lexer has no `{ident}`: its tokens abut and nothing is skipped between them"),
                ));
            }
            if taken(&ident) {
                return Err(syn::Error::new(ident.span(), "duplicate token name"));
            }
            content.parse::<Token![=]>()?;
            let mut forms = vec![form(&content)?];
            while content.parse::<Option<Token![|]>>()?.is_some() {
                forms.push(form(&content)?);
            }
            content.parse::<Token![;]>()?;
            tokens.push((ident, forms));
        }
        if tokens.is_empty() {
            return Err(syn::Error::new(name.span(), "the lexer has no tokens"));
        }
        let has = |then: fn(&Then) -> bool| tokens.iter().flat_map(|(_, forms)| forms).find(|f| then(&f.then));
        let uncounted = has(|then| *then == Then::OPEN);
        match (has(|then| matches!(then, Then::Items(_))), &end) {
            (Some(form), None) => {
                return Err(syn::Error::new(
                    form.span,
                    "`items(…)` closes with an end token: name it with `end End;`",
                ));
            }
            (None, Some(end)) => return Err(syn::Error::new(end.span(), "no token has `items(…)`, so nothing ends")),
            _ => {}
        }
        match (uncounted, &close) {
            (Some(form), None) => Err(syn::Error::new(
                form.span,
                "`items(..)` runs to the end token's own bytes: say them, `end End = 0xFF;`",
            )),
            (None, Some(close)) => {
                Err(syn::Error::new(close.span, "no token has `items(..)`, so the end token is no bytes"))
            }
            _ => Ok(ByteLexerInput { vis, name, tokens, end, close }),
        }
    }
}

/// The forms in declaration order, with the token each is of.
fn forms(parsed: &ByteLexerInput) -> Vec<(usize, &FormInput)> {
    parsed
        .tokens
        .iter()
        .enumerate()
        .flat_map(|(kind, (_, forms))| forms.iter().map(move |form| (kind, form)))
        .chain(parsed.close.iter().map(|form| (parsed.tokens.len(), form)))
        .collect()
}

/// A refusal of the counted lexer's checks, by the tokens' names and
/// under the later form of the two.
fn ctor_error(e: &CountedCtorError, parsed: &ByteLexerInput) -> syn::Error {
    use CountedCtorError as E;
    let forms = forms(parsed);
    let name = |form: usize| match parsed.tokens.get(forms[form].0) {
        Some((name, _)) => name,
        None => parsed.end.as_ref().expect("a form past the tokens is the end's"),
    };
    let (at, what) = match *e {
        E::Nullable(i) => (i, format!("token `{}` can be no bytes at all", name(i))),
        E::Overlapping(i, j) if forms[i].0 == forms[j].0 => {
            (j, format!("two forms of `{}` match the same bytes", name(i)))
        }
        E::Overlapping(i, j) => (j, format!("tokens `{}` and `{}` both match some bytes", name(i), name(j))),
        E::NotPrefixFree(i, j) => (
            i.max(j),
            format!(
                "a `{}` can be the start of a `{}`, and nothing stands between a byte lexer's tokens, \
                 so where the first ends would depend on what follows it",
                name(i),
                name(j)
            ),
        ),
        E::FieldOutsideHeader(i) | E::UnknownKind(i) | E::NothingCloses(i) => (i, e.to_string()),
        E::ZeroTimes(i) => (i, format!("a count of `{}` is multiplied by zero", name(i))),
    };
    syn::Error::new(forms[at].1.span, format!("the lexer fails construction: {what}"))
}

fn then_tokens(then: Then, counted: &TokenStream2) -> TokenStream2 {
    let count = |c: Count| {
        let (times, plus) = (c.times, c.plus);
        let from = match c.from {
            CountFrom::Tag(mask) => quote! { #counted::CountFrom::Tag(#mask) },
            CountFrom::Field(width) => quote! { #counted::CountFrom::Field(#width) },
        };
        quote! { #counted::Count { from: #from, times: #times, plus: #plus } }
    };
    match then {
        Then::OPEN => quote! { #counted::Then::OPEN },
        Then::CLOSE => quote! { #counted::Then::CLOSE },
        Then::Plain => quote! { #counted::Then::Plain },
        Then::Bytes(c) => {
            let c = count(c);
            quote! { #counted::Then::Bytes(#c) }
        }
        Then::Items(c) => {
            let c = count(c);
            quote! { #counted::Then::Items(#c) }
        }
    }
}

pub(crate) fn expand(parsed: ByteLexerInput, runtime: &TokenStream2) -> TokenStream2 {
    let ByteLexerInput { vis, name, tokens, end, .. } = &parsed;
    if tokens.len() > 253 {
        return syn::Error::new(name.span(), "a byte lexer declares at most 253 tokens: a kind is a byte, and 255 is none")
            .to_compile_error();
    }
    let listed = forms(&parsed);
    let checked = CountedLexer::new(
        tokens.len(),
        listed.iter().map(|&(kind, form)| Form { kind, header: form.header.re(), then: form.then }).collect(),
    );
    let lexer = match checked {
        Ok(lexer) => lexer,
        Err(e) => return ctor_error(&e, &parsed).to_compile_error(),
    };

    let module = Ident::new(&name.to_string().to_lowercase(), name.span());
    let counted = quote! { #runtime::counted };
    let re = quote! { #runtime::re::Re::<u8> };
    let variants: Vec<&Ident> = tokens.iter().map(|(v, _)| v).chain(end.iter()).collect();
    let indices: Vec<usize> = (0..variants.len()).collect();
    let kinds: Vec<Ident> = variants.iter().map(|v| format_ident!("K_{}", v)).collect();
    let markers: Vec<Ident> = variants.iter().map(|v| format_ident!("__token_{}", v)).collect();
    let kind_count = variants.len();
    let end_kind = tokens.len();

    let spellings = tokens.iter().filter_map(|(v, forms)| {
        let [FormInput { header, then: Then::Plain, .. }] = &forms[..] else { return None };
        let text = header.literal()?;
        let spelled = format_ident!("S_{}", v);
        let doc = format!("How `{v}` is spelled: the token is these bytes and nothing else.");
        Some(quote! {
            #[doc = #doc]
            #[allow(dead_code, non_upper_case_globals)]
            pub const #spelled: &[u8] = &[#(#text),*];
        })
    });

    // An end token is no bytes, and a grammar may name it as an exact terminal.
    let end_spelling = end.iter().map(|v| {
        let spelled = format_ident!("S_{}", v);
        quote! {
            /// The end token is spelled with nothing: it is where a
            /// container's last item stops. A container of no count is
            /// closed by the end token's own bytes, which are not this.
            #[allow(dead_code, non_upper_case_globals)]
            pub const #spelled: &[u8] = &[];
        }
    });
    let end_spelling = quote! { #(#end_spelling)* };

    let form_kinds: Vec<usize> = listed.iter().map(|(kind, _)| *kind).collect();
    let form_headers: Vec<TokenStream2> = listed.iter().map(|(_, form)| form.header.tokens(&re)).collect();
    let form_thens: Vec<TokenStream2> = listed.iter().map(|(_, form)| then_tokens(form.then, &counted)).collect();

    // The scanner: a table where a first byte settles a header, the
    // run-time engine where it doesn't.
    let scanner = match lexer.first_bytes() {
        Some(first) => {
            let rows = first.iter().map(|row| {
                let (kind, header, then) = (row.kind, row.header, then_tokens(row.then, &counted));
                quote! { #counted::FirstByte { kind: #kind, header: #header, then: #then } }
            });
            quote! {
                static FIRST: #counted::FirstBytes = [#(#rows),*];
                static SCANNER: Scanner = #counted::Tabled { first: &FIRST, end: #end_kind };

                /// What finds a token's header: a table by first byte.
                pub type Scanner = #counted::Tabled;

                /// The scanner, one table.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &SCANNER
                }
            }
        }
        None => quote! {
            /// What finds a token's header: the automaton, a first byte
            /// not settling every one.
            pub type Scanner = #counted::CountedEngine;

            /// The scanner, built on first use.
            pub fn scanner() -> &'static Scanner {
                static ENGINE: ::std::sync::LazyLock<Scanner> = ::std::sync::LazyLock::new(|| {
                    lexer().compile().expect("the headers' automaton fits its tables")
                });
                &ENGINE
            }
        },
    };

    quote! {
        #[allow(non_camel_case_types, non_upper_case_globals)]
        #vis mod #module {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            #[repr(u8)]
            pub enum #name {
                #(#variants),*
            }

            #(
                #[doc(hidden)]
                pub struct #markers;
            )*

            #(
                #[doc(hidden)]
                #[allow(dead_code)]
                pub const #kinds: u8 = #name::#variants as u8;
            )*

            #(#spellings)*

            /// What this lexer reads.
            #[allow(dead_code)]
            pub type Text = [u8];

            #end_spelling

            /// The kind count: `K_*` spans `0 .. KIND_COUNT`.
            #[doc(hidden)]
            #[allow(dead_code)]
            pub const KIND_COUNT: usize = #kind_count;

            /// Token index → variant.
            #[inline]
            pub fn kind_of(kind: usize) -> #name {
                match kind {
                    #(#indices => #name::#variants,)*
                    _ => ::core::unreachable!("kind indices come from the macro"),
                }
            }

            impl #name {
                /// The variant's kind index, declaration order.
                #[allow(dead_code)]
                pub const fn kind_index(self) -> u8 {
                    self as u8
                }
            }

            /// A whole input's tokens: byte spans with each token's
            /// kind beside it. An end token is an empty span where its
            /// container's last item stops.
            #[derive(Clone, Debug, Default)]
            pub struct Structural {
                /// `(start, end)` byte pairs.
                pub spans: ::std::vec::Vec<(u32, u32)>,
                /// The kind of every span, index form.
                pub kinds: ::std::vec::Vec<u8>,
            }

            /// The reference lexer from the same rules the checks
            /// passed at expansion, built once: what the scanner is
            /// held to.
            #[allow(dead_code)]
            pub fn lexer() -> &'static #counted::CountedLexer {
                static LEXER: ::std::sync::LazyLock<#counted::CountedLexer> = ::std::sync::LazyLock::new(|| {
                    #counted::CountedLexer::new(
                        #end_kind,
                        ::std::vec![#(#counted::Form { kind: #form_kinds, header: #form_headers, then: #form_thens }),*],
                    )
                    .expect("the checks passed when the macro expanded")
                });
                &LEXER
            }

            #scanner

            /// The tokens of `input` one at a time, nothing kept but
            /// the open containers.
            #[allow(dead_code)]
            #[inline]
            pub fn cursor(input: &[u8]) -> #counted::Cursor<'_, Scanner> {
                #counted::Cursor::new(scanner(), input, #counted::CountedLexer::DEFAULT_MAX_DEPTH)
            }

            /// This lexer with one token lexed ahead: what a reader
            /// stands on.
            #[allow(dead_code)]
            pub type Ahead<'i> = #counted::Ahead<'i, Scanner>;

            /// [`Ahead`] at the start of `input`.
            #[allow(dead_code)]
            #[inline]
            pub fn ahead(input: &[u8]) -> Ahead<'_> {
                #counted::Ahead::new(scanner(), input)
            }

            /// Lexes the whole input.
            #[allow(dead_code)]
            pub fn lex(input: &[u8]) -> ::core::result::Result<Structural, #counted::CountedError> {
                if input.len() > u32::MAX as usize {
                    return ::core::result::Result::Err(#counted::CountedError::TooLong);
                }
                let mut out = Structural::default();
                let mut cursor = cursor(input);
                while let ::core::option::Option::Some(token) = cursor.next_token()? {
                    out.spans.push((token.start as u32, (token.start + token.len) as u32));
                    out.kinds.push(token.kind as u8);
                }
                ::core::result::Result::Ok(out)
            }

            /// [`lex`], under the name a grammar asks a lexer by.
            #[allow(dead_code)]
            #[inline]
            pub fn structural(input: &[u8]) -> ::core::result::Result<Structural, #counted::CountedError> {
                lex(input)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> syn::Result<ByteLexerInput> {
        syn::parse_str::<ByteLexerInput>(text)
    }

    fn expanded(text: &str) -> String {
        expand(parse(text).expect("parses"), &quote! { ::parso }).to_string()
    }

    fn refused(text: &str) -> String {
        match parse(text) {
            Err(e) => e.to_string(),
            Ok(parsed) => {
                let out = expand(parsed, &quote! { ::parso }).to_string();
                assert!(out.contains("compile_error"), "{out}");
                out
            }
        }
    }

    #[test]
    fn a_field_is_the_bytes_its_header_ends_with() {
        let parsed = parse("bytes T { S = 0xD9 bytes(u8) | 0xDA bytes(u16 + 1) | [0xA0..=0xBF] bytes(tag & 0x1F); }").unwrap();
        let forms = &parsed.tokens[0].1;
        let any = |n| Bytes::Times(Box::new(Bytes::Any), n);
        assert_eq!(forms[0].header, Bytes::Concat(vec![Bytes::Text(vec![0xD9]), any(1)]));
        assert_eq!(forms[0].then, Then::Bytes(Count::field(1)));
        assert_eq!(forms[1].header, Bytes::Concat(vec![Bytes::Text(vec![0xDA]), any(2)]));
        assert_eq!(forms[1].then, Then::Bytes(Count::field(2).plus(1)));
        assert_eq!(forms[2].header, Bytes::Class(vec![(0xA0, 0xBF)], false));
        assert_eq!(forms[2].then, Then::Bytes(Count::tag(0x1F)));
    }

    #[test]
    fn a_count_is_times_and_plus_a_constant() {
        let parsed = parse("bytes T { M = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16); N = 0xC0; end E; }").unwrap();
        let forms = &parsed.tokens[0].1;
        assert_eq!(forms[0].then, Then::Items(Count::tag(0x0F).times(2)));
        assert_eq!(forms[1].then, Then::Items(Count::field(2).times(2)));
        let parsed = parse("bytes T { A = 0x9F items(..) | 0x9B items(u64); G = 0xC0 items(1); N = 0; end E = 0xFF; }").unwrap();
        assert_eq!(parsed.tokens[0].1[0].then, Then::OPEN);
        assert_eq!(parsed.tokens[0].1[1].then, Then::Items(Count::field(8)));
        assert_eq!(parsed.tokens[1].1[0].then, Then::Items(Count::tag(0).plus(1)));
        assert_eq!(parsed.close.as_ref().unwrap().then, Then::CLOSE);
        assert_eq!(parsed.end.as_ref().unwrap(), "E");
    }

    #[test]
    fn a_first_byte_that_settles_headers_is_a_table() {
        let out = expanded("pub bytes T { A = 0x01 any{2}; B = [0x02 0x03] bytes(tag & 0x03); }");
        assert!(out.contains("static FIRST"), "{out}");
        assert!(!out.contains("LazyLock < Scanner >"), "{out}");
        assert!(out.contains("pub mod t"), "{out}");
        assert!(out.contains("K_A") && out.contains("__token_B"), "{out}");
        // Two bytes then two: the second byte tells, so the automaton.
        let out = expanded("bytes T { A = 0x01 0x02; B = 0x01 0x03; }");
        assert!(!out.contains("static FIRST"), "{out}");
        assert!(out.contains("LazyLock < Scanner >"), "{out}");
    }

    #[test]
    fn a_literal_token_has_its_spelling() {
        let out = expanded("bytes T { Nil = 0xC0; Magic = b\"PK\" 0x03; Int = [0x00..=0x0F]; Two = 0x80 | 0x81; }");
        assert!(out.contains("pub const S_Nil : & [u8] = & [192u8]"), "{out}");
        assert!(out.contains("pub const S_Magic : & [u8] = & [80u8 , 75u8 , 3u8]"), "{out}");
        assert!(!out.contains("S_Int") && !out.contains("S_Two"), "{out}");
    }

    #[test]
    fn what_is_refused_is_said_by_the_tokens_names() {
        let e = refused("bytes T { A = 0x01; B = 0x01 0x02; }");
        assert!(e.contains("a `A` can be the start of a `B`"), "{e}");
        let e = refused("bytes T { A = [0x01..=0x05]; B = [0x05..=0x09]; }");
        assert!(e.contains("tokens `A` and `B` both match some bytes"), "{e}");
        let e = refused("bytes T { A = 0x01 | 0x01; }");
        assert!(e.contains("two forms of `A` match the same bytes"), "{e}");
        let e = refused("bytes T { A = 0x01+; }");
        assert!(e.contains("a `A` can be the start of a `A`"), "{e}");
        let e = refused("bytes T { A = 0x01?; }");
        assert!(e.contains("token `A` can be no bytes at all"), "{e}");
        let e = refused("bytes T { A = 0x01 bytes(0 * u8); }");
        assert!(e.contains("multiplied by zero"), "{e}");
    }

    #[test]
    fn what_a_byte_lexer_does_not_have_is_said() {
        assert!(refused("bytes T { ws = 0x20; A = 0x01; }").contains("a byte lexer has no `ws`"));
        assert!(refused("bytes T { A = \"text\"; }").contains("text in quotes is a char lexer's"));
        assert!(refused("bytes T { A = 300; }").contains("a byte is 0 to 255"));
        assert!(refused("bytes T { A = 0x90 items(tag & 0x0F); }").contains("name it with `end End;`"));
        assert!(refused("bytes T { A = 0x9F items(..); N = 0; end E; }").contains("say them, `end End = 0xFF;`"));
        assert!(refused("bytes T { A = 0x90 items(u8); end E = 0xFF; }").contains("so the end token is no bytes"));
        assert!(refused("bytes T { A = 0x5F bytes(..); }").contains("nothing else is uncounted"));
        assert!(refused("bytes T { A = 0x90; end E; }").contains("nothing ends"));
        assert!(refused("bytes T { A = 0x90 bytes(u128); }").contains("a count is read from"));
        assert!(refused("bytes T { A = 0x90; A = 0x91; }").contains("duplicate token name"));
        assert!(refused("bytes T { A = [0x05..=0x01]; }").contains("the range is empty"));
        assert!(refused("bytes T { }").contains("the lexer has no tokens"));
    }
}
