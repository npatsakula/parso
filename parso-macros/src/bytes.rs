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
//! tokens after it and then the `end` token, `extent(n)` tokens for that
//! many bytes and then the `end` token. `n` is the header's first byte
//! under a mask, `tag & m`, or a field that the header then ends with,
//! big-endian `u8`, `u16`, `u24`, `u32` … `u64`, little-endian `u16le` …
//! `u64le`, or `varint`, times a constant and plus or minus one; or a
//! constant alone, `items(1)` for a tag and the one value it is of.
//!
//! `let name = [^0x00]* 0x00;` names a part of a token, which a later
//! line says by the name; it is no token.
//!
//! `top Doc = extent(u32le - 4);` is the token that stands outside
//! every container, where the others stand inside one: a document that
//! is a length under no tag, and then its elements.
//!
//! A container that says no count is `items(..)`, and is closed by the
//! end token's own bytes, `end End = 0xFF;`: the end token is then those
//! bytes there and no bytes where a count ran out.
//!
//! The checks are the counted lexer's and run here, so a lexer that is
//! not a prefix code doesn't compile. Where a first byte settles each
//! header the scanner is one table by that byte; otherwise it is the
//! headers' automaton, its tables written out. Nothing is built at run time.

use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Lit, LitInt, Token};

use parso_core::counted::{Count, CountFrom, CountedCtorError, CountedLexer, Form, Then, Written};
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

thread_local! {
    /// `let name = …;`: the parts named so far in the lexer being parsed.
    static NAMED: std::cell::RefCell<Vec<(String, Bytes)>> = const { std::cell::RefCell::new(Vec::new()) };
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
    /// From none to that many.
    Upto(Box<Bytes>, usize),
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
            Bytes::Upto(inner, n) => inner.re().repeat(0, *n),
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
            Bytes::Upto(inner, n) => {
                let inner = inner.tokens(re);
                quote! { #inner.repeat(0, #n) }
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
    /// `top Doc = …;`: the token that stands outside every container,
    /// by its place among `tokens`, where it has no forms.
    pub(crate) top: Option<(usize, FormInput)>,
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
        let named = NAMED.with(|named| named.borrow().iter().find(|(name, _)| word == name).map(|(_, part)| part.clone()));
        return named.ok_or_else(|| {
            syn::Error::new(
                word.span(),
                format!(
                    "expected bytes, found `{word}`: a byte lexer's tokens are `0xC0`, `b\"text\"`, `[0x00..=0x7F]`, `any` \
                     and a part named on a line before this one, `let {word} = …;`"
                ),
            )
        });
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
            // `{n}` is that many, `{..n}` any number up to it.
            let upto = inner.parse::<Option<Token![..]>>()?.is_some();
            let n: LitInt = inner.parse()?;
            expr = match upto {
                true => Bytes::Upto(Box::new(expr), n.base10_parse()?),
                false => Bytes::Times(Box::new(expr), n.base10_parse()?),
            };
        } else {
            return Ok(expr);
        }
    }
}

fn is_action(input: ParseStream) -> bool {
    let fork = input.fork();
    matches!(fork.parse::<Ident>(), Ok(word) if word == "bytes" || word == "items" || word == "extent")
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

/// `[k *] source [+ k]` or `[k *] source - k`, the source being
/// `tag & mask`, a field or `varint`, in parentheses or not; or a
/// constant alone. `last` before a field, or alone for one byte, is
/// that field in the bytes the header was written with, where a field
/// by itself is bytes more: the second of the pair is whether the
/// field is still to be added to the header.
fn count(input: ParseStream) -> syn::Result<(Count, bool)> {
    let small = |n: LitInt| {
        n.base10_parse::<u8>().map_err(|_| syn::Error::new(n.span(), "a constant in a count is 0 to 255"))
    };
    // What is added or taken off is a byte with its sign.
    let signed = |n: LitInt| {
        n.base10_parse::<i8>().map_err(|_| syn::Error::new(n.span(), "a count has 0 to 127 added to it or taken off it"))
    };
    let times = if input.peek(LitInt) {
        let n = small(input.parse()?)?;
        if input.is_empty() {
            // The same count whatever the header: nothing of it is read.
            let plus = i8::try_from(n).map_err(|_| syn::Error::new(input.span(), "a count that is a constant is 0 to 127"))?;
            return Ok((Count { from: CountFrom::Tag(0), times: 1, plus }, false));
        }
        let star = input.parse::<Token![*]>()?;
        if n == 0 {
            return Err(syn::Error::new(star.span, "a count is multiplied by zero"));
        }
        Some(n)
    } else {
        None
    };
    let source = |input: ParseStream| -> syn::Result<(CountFrom, bool)> {
        let mut word: Ident = input.parse()?;
        // `last`: the field is bytes the header has, said with their classes.
        let last = word == "last";
        if last {
            if !input.peek(Ident) {
                return Ok((CountFrom::Field(1), false));
            }
            word = input.parse()?;
            if word == "tag" || word == "varint" {
                return Err(syn::Error::new(word.span(), "`last` is before a field, `last u16`, or alone for the header's last byte"));
            }
        }
        let from = match word.to_string().as_str() {
            "tag" => {
                input.parse::<Token![&]>()?;
                CountFrom::Tag(small(input.parse()?)?)
            }
            "u8" => CountFrom::Field(1),
            "varint" => CountFrom::VARINT,
            // `u16`, `u24` … `u64` big-endian, `u16le` … `u64le` little.
            field => {
                let (bits, little) = match field.strip_suffix("le") {
                    Some(bits) => (bits, true),
                    None => (field, false),
                };
                let width = bits.strip_prefix('u').and_then(|bits| bits.parse::<u8>().ok());
                match width {
                    Some(bits) if bits % 8 == 0 && (16..=64).contains(&bits) => match little {
                        true => CountFrom::little(bits / 8),
                        false => CountFrom::Field(bits / 8),
                    },
                    _ => {
                        return Err(syn::Error::new(
                            word.span(),
                            "a count is read from `tag & mask`, the header's first byte, from a field the header ends with, \
                             `u8`, `u16`, `u24`, `u32` … `u64` big-endian or `u16le` … `u64le` little, from the `varint` it ends with, \
                             or after `last` from such a field in the bytes the header already has",
                        ));
                    }
                }
            }
        };
        Ok((from, !last))
    };
    let (from, add) = if input.peek(syn::token::Paren) {
        let inner;
        syn::parenthesized!(inner in input);
        source(&inner)?
    } else {
        source(input)?
    };
    let plus = if input.parse::<Option<Token![+]>>()?.is_some() {
        signed(input.parse()?)?
    } else if input.parse::<Option<Token![-]>>()?.is_some() {
        -signed(input.parse()?)?
    } else {
        0
    };
    Ok((Count { from, times: times.unwrap_or(1), plus }, add))
}

fn form(input: ParseStream) -> syn::Result<FormInput> {
    let span = input.span();
    // A header may be its count's field and nothing before it.
    let mut header = if is_action(input) { Bytes::Concat(Vec::new()) } else { sequence(input)? };
    let mut then = Then::Plain;
    if is_action(input) {
        let word: Ident = input.parse()?;
        let inner;
        syn::parenthesized!(inner in input);
        if inner.peek(Token![..]) {
            let dots = inner.parse::<Token![..]>()?;
            if word != "items" || !inner.is_empty() {
                return Err(syn::Error::new(dots.spans[0], "`items(..)` is items up to the end token's own bytes; nothing else is uncounted"));
            }
            return Ok(FormInput { span, header, then: Then::OPEN });
        }
        let (count, add) = count(&inner)?;
        if !inner.is_empty() {
            return Err(inner.error("unexpected input after the count"));
        }
        // A field is the bytes the header ends with, and so is a varint.
        let field = match count.from.written() {
            _ if !add => None,
            Written::Tag(_) => None,
            Written::Big(width) | Written::Little(width) => {
                Some(Bytes::Times(Box::new(Bytes::Any), usize::from(width)))
            }
            // At most ten bytes, the last with no high bit.
            Written::Varint => Some(Bytes::Concat(vec![
                Bytes::Upto(Box::new(Bytes::Class(vec![(0x80, 0xFF)], false)), 9),
                Bytes::Class(vec![(0x00, 0x7F)], false),
            ])),
        };
        if let Some(field) = field {
            header = match header {
                Bytes::Concat(mut parts) => {
                    parts.push(field);
                    Bytes::Concat(parts)
                }
                one => Bytes::Concat(vec![one, field]),
            };
        }
        then = match word.to_string().as_str() {
            "bytes" => Then::Bytes(count),
            "items" => Then::Items(count),
            _ if count.times != 1 => {
                return Err(syn::Error::new(word.span(), "a length in bytes is not multiplied"));
            }
            _ if count == (Count { from: CountFrom::Tag(0), times: 1, plus: 0 }) => {
                return Err(syn::Error::new(word.span(), "a container of no bytes holds nothing"));
            }
            _ => Then::extent(count),
        };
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
        let mut top: Option<(usize, FormInput)> = None;
        NAMED.with(|named| named.borrow_mut().clear());
        while !content.is_empty() {
            // `let name = …;`: a part of a token and no token.
            if content.parse::<Option<Token![let]>>()?.is_some() {
                let named: Ident = content.parse()?;
                content.parse::<Token![=]>()?;
                let part = alternatives(&content)?;
                content.parse::<Token![;]>()?;
                let twice = NAMED.with(|parts| {
                    let mut parts = parts.borrow_mut();
                    let twice = parts.iter().any(|(name, _)| named == name);
                    parts.push((named.to_string(), part));
                    twice
                });
                if twice || named == "any" {
                    return Err(syn::Error::new(named.span(), format!("`{named}` is named twice")));
                }
                continue;
            }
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
            if ident == "top" && content.peek(Ident) {
                let named: Ident = content.parse()?;
                content.parse::<Token![=]>()?;
                let form = form(&content)?;
                content.parse::<Token![;]>()?;
                if top.is_some() {
                    return Err(syn::Error::new(ident.span(), "the top token is declared twice"));
                }
                if taken(&named) {
                    return Err(syn::Error::new(named.span(), "duplicate token name"));
                }
                if form.then.as_extent().is_none() {
                    return Err(syn::Error::new(
                        form.span,
                        "the top token is a container that says its length in bytes: `top Doc = extent(u32le - 4);`",
                    ));
                }
                top = Some((tokens.len(), form));
                tokens.push((named, Vec::new()));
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
        if tokens.iter().all(|(_, forms)| forms.is_empty()) {
            return Err(syn::Error::new(name.span(), "the lexer has no tokens"));
        }
        let has = |then: fn(&Then) -> bool| {
            tokens.iter().flat_map(|(_, forms)| forms).chain(top.iter().map(|(_, form)| form)).find(|f| then(&f.then))
        };
        let uncounted = has(|then| *then == Then::OPEN);
        match (has(|then| matches!(then, Then::Items(_))), &end) {
            (Some(form), None) => {
                return Err(syn::Error::new(
                    form.span,
                    "a container closes with an end token: name it with `end End;`",
                ));
            }
            (None, Some(end)) => {
                return Err(syn::Error::new(end.span(), "no token has `items(…)` or `extent(…)`, so nothing ends"));
            }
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
            _ => Ok(ByteLexerInput { vis, name, tokens, end, close, top }),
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
    // The top form is said as the form one past the last.
    let mut forms = forms(parsed);
    forms.extend(parsed.top.iter().map(|(kind, form)| (*kind, form)));
    let name = |form: usize| match parsed.tokens.get(forms[form].0) {
        Some((name, _)) => name,
        None => parsed.end.as_ref().expect("a form past the tokens is the end's"),
    };
    if *e == E::TopIsNoContainer {
        let (_, form) = parsed.top.as_ref().expect("an error of the top form");
        return syn::Error::new(form.span, format!("the lexer fails construction: {e}"));
    }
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
        E::TopIsNoContainer => unreachable!("said above"),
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
    let ByteLexerInput { vis, name, tokens, end, top, .. } = &parsed;
    if tokens.len() > 253 {
        return syn::Error::new(name.span(), "a byte lexer declares at most 253 tokens: a kind is a byte, and 255 is none")
            .to_compile_error();
    }
    let listed = forms(&parsed);
    let checked = CountedLexer::new(
        tokens.len(),
        listed.iter().map(|&(kind, form)| Form { kind, header: form.header.re(), then: form.then }).collect(),
    );
    let checked = checked.and_then(|lexer| match top {
        Some((kind, form)) => lexer.with_top(Form { kind: *kind, header: form.header.re(), then: form.then }),
        None => Ok(lexer),
    });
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
    // What `Headers::RICH` is of this lexer.
    let rich = top.is_some() || listed.iter().any(|(_, form)| match form.then {
        then if then.as_extent().is_some() => true,
        Then::Bytes(count) | Then::Items(count) => matches!(count.from.written(), Written::Little(_) | Written::Varint),
        Then::Plain => false,
    });
    let with_top = top.as_ref().map(|(kind, form)| {
        let (header, then) = (form.header.tokens(&re), then_tokens(form.then, &counted));
        quote! { .and_then(|lexer| lexer.with_top(#counted::Form { kind: #kind, header: #header, then: #then })) }
    });

    // The scanner. Where a first byte settles each header, a table by
    // that byte; where it doesn't, the headers' automaton, its tables
    // written out here and walked a byte at a time; and past the state
    // limit only, the engine, built on first use.
    let walk = |automaton: parso_core::lex::MergedAutomatonData| {
        crate::fallback_code(
            &Some(automaton),
            crate::arms::Tail::Pull,
            &format_ident!("__unused"),
            runtime,
            ' ',
            &TokenStream2::new(),
            &[],
        )
    };
    // The same walk for an automaton with no run in it, which is what
    // headers are but for a name up to its closing byte: the headers
    // being a prefix code, a state that accepts goes nowhere, so the
    // walk stops at the first one, such a state is no row of the table
    // but an entry of it that says the form, and an entry is a byte.
    // `None` for an automaton that is not so; `slow` is what gives the
    // error where no header is.
    let brisk = |automaton: &parso_core::lex::MergedAutomatonData, slow: &Ident| -> Option<TokenStream2> {
        let states = automaton.accepting.len();
        let row = |state: usize| &automaton.transitions[state * 256..(state + 1) * 256];
        let live: Vec<usize> = (1..states).filter(|&state| automaton.accepting[state].is_none()).collect();
        let forms = automaton.accepting.iter().flatten().max().map_or(0, |most| most + 1);
        let ends_there = (1..states).all(|state| automaton.accepting[state].is_none() || row(state).iter().all(|&to| to == 0));
        if automaton.any_runs || !ends_there || live.len() + forms >= 256 || automaton.accepting[automaton.start as usize].is_some() {
            return None;
        }
        // A live state is its row's place, a form the number past the
        // rows, and no state at all the last byte there is.
        let (accept, dead) = (live.len() as u8, u8::MAX);
        let renamed = |to: u32| match (to, automaton.accepting[to as usize]) {
            (0, _) => dead,
            (_, Some(form)) => accept + form as u8,
            (to, None) => live.iter().position(|&state| state == to as usize).expect("a live state") as u8,
        };
        let entries: Vec<u8> = live.iter().flat_map(|&state| row(state).iter().map(|&to| renamed(to))).collect();
        let (size, start) = (entries.len(), usize::from(renamed(automaton.start)));
        Some(quote! {
            static __PARSO_H: [u8; #size] = [#(#entries),*];
            let mut state = #start;
            let mut i = start;
            while let ::core::option::Option::Some(&byte) = bytes.get(i) {
                let entry = __PARSO_H[state * 256 + byte as usize];
                i += 1;
                if entry >= #accept {
                    if entry == #dead {
                        break;
                    }
                    return ::core::result::Result::Ok(::core::option::Option::Some((entry - #accept, i - start)));
                }
                state = usize::from(entry);
            }
            #slow(bytes, start)
        })
    };
    let found = quote! {
        ::core::result::Result<::core::option::Option<(u8, usize)>, #runtime::lex::LexError>
    };
    let header = quote! {
        ::core::result::Result<(usize, #counted::Then, usize), #runtime::lex::LexError>
    };
    let first = lexer.first_bytes().map(|first| {
        let rows = first.iter().map(|row| {
            let (kind, header, then) = (row.kind, row.header, then_tokens(row.then, &counted));
            quote! { #counted::FirstByte { kind: #kind, header: #header, then: #then } }
        });
        quote! {
            static FIRST: #counted::FirstBytes = [#(#rows),*];
            static TABLE: #counted::Tabled<#rich> = #counted::Tabled { first: &FIRST, end: #end_kind };
        }
    });
    let automaton = match first {
        Some(_) => None,
        None => lexer.automaton().filter(|_| listed.len() <= 255),
    };
    let top_automaton = lexer.top_automaton();
    let swar = [&automaton, &top_automaton].iter().any(|a| a.as_ref().is_some_and(|a| a.any_runs)).then(|| {
        quote! {
            #[inline]
            fn __PARSO_HAS_ZERO(v: u64) -> bool {
                v.wrapping_sub(0x0101_0101_0101_0101) & !v & 0x8080_8080_8080_8080 != 0
            }
        }
    });
    // The top form's header, if there is one: `None` where its automaton
    // is past the limit.
    let top_code = match (top, top_automaton) {
        (None, _) => Some(quote! {}),
        (Some(_), None) => None,
        (Some((kind, form)), Some(automaton)) => {
            let (walk, then) = (walk(automaton), then_tokens(form.then, &counted));
            Some(quote! {
                #[inline]
                fn top(&self, input: &[u8], at: usize) -> ::core::option::Option<#header> {
                    fn top_at(bytes: &[u8], start: usize) -> #found {
                        #walk
                    }
                    ::core::option::Option::Some(top_at(input, at).map(|found| {
                        let (_, len) = found.expect("a header or an error");
                        (#kind, #then, len)
                    }))
                }
            })
        }
    };
    let scanner = match (first, automaton, top_code) {
        (Some(first), _, Some(top_code)) if top.is_none() => {
            let _ = top_code;
            quote! {
                #first

                /// What finds a token's header: a table by first byte.
                pub type Scanner = #counted::Tabled<#rich>;

                /// The scanner, one table.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &TABLE
                }
            }
        }
        (first, automaton, Some(top_code)) if first.is_some() || automaton.is_some() => {
            let (tables, by) = match (first, automaton) {
                (Some(first), _) => (first, quote! { #counted::Headers::header(&TABLE, input, at) }),
                (None, Some(automaton)) => {
                    let slow = format_ident!("header_at_stuck");
                    let brisk = brisk(&automaton, &slow);
                    let walk = walk(automaton);
                    let walk = match brisk {
                        Some(brisk) => quote! {
                            #[cold]
                            #[inline(never)]
                            fn #slow(bytes: &[u8], start: usize) -> #found {
                                #walk
                            }
                            #brisk
                        },
                        None => walk,
                    };
                    let form_count = listed.len();
                    let rows = listed.iter().map(|(kind, form)| {
                        let (kind, then) = (*kind as u8, then_tokens(form.then, &counted));
                        quote! { (#kind, #then) }
                    });
                    let tables = quote! {
                        /// Kind and what follows, by form.
                        static FORMS: [(u8, #counted::Then); #form_count] = [#(#rows),*];

                        /// The form whose header starts `bytes[start..]` and the
                        /// header's length, by the headers' automaton.
                        #[inline]
                        fn header_at(bytes: &[u8], start: usize) -> #found {
                            #walk
                        }
                    };
                    let by = quote! {
                        let (form, len) = header_at(input, at)?.expect("a header or an error");
                        let (kind, then) = FORMS[usize::from(form)];
                        ::core::result::Result::Ok((usize::from(kind), then, len))
                    };
                    (tables, by)
                }
                (None, None) => unreachable!("one of the two, by the guard"),
            };
            quote! {
                #tables
                #swar

                static SCANNER: Scanner = Scanner(());

                /// What finds a token's header: tables written out when
                /// the macro expanded, nothing built at run time.
                pub struct Scanner(());

                impl #counted::Headers for Scanner {
                    const RICH: bool = #rich;

                    fn end(&self) -> usize {
                        #end_kind
                    }

                    #[inline]
                    fn header(&self, input: &[u8], at: usize) -> #header {
                        #by
                    }

                    #top_code
                }

                /// The scanner, tables and nothing built.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &SCANNER
                }
            }
        }
        // An automaton past the state limit: the engine, built on first use.
        _ => quote! {
            /// What finds a token's header: the engine, the headers'
            /// automaton being too large to write out.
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
                    #with_top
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
                // Pulled as a reader pulls: most tokens in line, the rest by a call.
                for token in cursor(input) {
                    let token = token?;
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
        assert!(out.contains("static FORMS") && out.contains("pub struct Scanner"), "{out}");
        assert!(!out.contains("LazyLock < Scanner >"), "{out}");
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
    fn a_container_of_bytes_and_the_counts_it_is_said_by() {
        let parsed = parse(
            "bytes T { top D = extent(u32le - 4); A = 0x30 extent(u8) | 0x31 extent(u24); B = 0x02 bytes(varint + 1); S = 0; end E; }",
        )
        .unwrap();
        let (kind, top) = parsed.top.as_ref().unwrap();
        assert_eq!((*kind, top.then), (0, Then::extent(Count::little(4).plus(-4))));
        // A top token's header is its field and nothing before it.
        assert_eq!(top.header, Bytes::Concat(vec![Bytes::Times(Box::new(Bytes::Any), 4)]));
        assert!(parsed.tokens[0].1.is_empty());
        assert_eq!(parsed.tokens[1].1[0].then.as_extent(), Some(Count::field(1)));
        assert_eq!(parsed.tokens[1].1[1].then.as_extent(), Some(Count::field(3)));
        assert_eq!(parsed.tokens[2].1[0].then, Then::Bytes(Count::varint().plus(1)));
        // A varint is no fixed number of bytes: tables of the automaton, and a
        // scanner that says it has what a plain one has not.
        let out = expanded("bytes T { A = 0x30 extent(u8); B = 0x02 bytes(varint); end E; }");
        assert!(out.contains("static FORMS") && out.contains("const RICH : bool = true"), "{out}");
        assert!(!out.contains("LazyLock < Scanner >"), "{out}");
        // Headers with no run in them are walked to the first state that
        // accepts, by a table of bytes; the walk with the error in it is beside.
        assert!(out.contains("static __PARSO_H : [u8 ;") && out.contains("fn header_at_stuck"), "{out}");
        // A name up to its closing byte is a run, and walked as it was.
        let out = expanded("bytes T { A = 0x01 [^0x00]* 0x00 bytes(4); B = 0x02 [^0x00]* 0x00; }");
        assert!(out.contains("static FORMS") && !out.contains("__PARSO_H :") && !out.contains("header_at_stuck"), "{out}");
        // A first byte settles these, and the table says the same.
        let out = expanded("bytes T { A = 0x30 extent(u8); B = 0x02 bytes(u16le); end E; }");
        assert!(out.contains("Tabled < true >"), "{out}");
        let out = expanded("bytes T { A = 0x30 items(u8); B = 0x02 bytes(u16); end E; }");
        assert!(out.contains("Tabled < false >"), "{out}");
        // Under a top token the scanner reads it too.
        let out = expanded("bytes T { top D = extent(u32le - 4); A = 0x30; end E; }");
        assert!(out.contains("fn top_at") && out.contains("with_top"), "{out}");

        assert!(refused("bytes T { A = 0x30 extent(2 * u8); end E; }").contains("a length in bytes is not multiplied"));
        assert!(refused("bytes T { A = 0x30 extent(0); end E; }").contains("a container of no bytes holds nothing"));
        assert!(refused("bytes T { A = 0x30 extent(u8); }").contains("name it with `end End;`"));
        assert!(refused("bytes T { top D = bytes(u8); A = 0; }").contains("the top token is a container"));
        assert!(refused("bytes T { top D = extent(u8); top F = extent(u8); A = 0; end E; }").contains("declared twice"));
        assert!(refused("bytes T { top D = extent(u8); end E; }").contains("the lexer has no tokens"));
        assert!(refused("bytes T { A = 0x30 bytes(u8 - 200); }").contains("0 to 127"));
        assert!(refused("bytes T { A = 0x30 bytes(u12); }").contains("a count is read from"));
        assert!(refused("bytes T { A = extent(tag & 0x0F); end E; }").contains("can be no bytes at all"));

        // A part with a name is what it names.
        let named = parse("bytes T { let name = [^0x00]* 0x00; A = 0x01 name any; B = 0x02 name; }").unwrap();
        let plain = parse("bytes T { A = 0x01 [^0x00]* 0x00 any; B = 0x02 [^0x00]* 0x00; }").unwrap();
        assert_eq!(named.tokens[0].1[0].header.re(), plain.tokens[0].1[0].header.re());
        assert_eq!(named.tokens.len(), 2);
        assert!(refused("bytes T { A = 0x01 name; let name = 0x00; }").contains("`let name = …;`"));
        assert!(refused("bytes T { let n = 0x00; let n = 0x01; A = n; }").contains("`n` is named twice"));

        // `{..n}` is up to that many.
        let upto = parse("bytes T { A = 0x01 [0x80..=0xFF]{..2} 0x00; }").unwrap();
        let spelled = parse("bytes T { A = 0x01 ([0x80..=0xFF] [0x80..=0xFF]?)? 0x00; }").unwrap();
        assert!(upto.tokens[0].1[0].header.re().equivalent_over(&spelled.tokens[0].1[0].header.re(), Some(&0x02)));

        // `last`: the count's field is bytes the header was written
        // with, and the header is no longer for it.
        let last = parse("bytes T { A = 0x30 [0x00..=0x7F] extent(last) | 0x30 0x82 [0x01..=0xFF] any extent(last u16); B = 0x02 bytes(u8); end E; }").unwrap();
        let forms = &last.tokens[0].1;
        assert_eq!(forms[0].then.as_extent(), Some(Count::field(1)));
        assert_eq!(forms[1].then.as_extent(), Some(Count::field(2)));
        let written = parse("bytes T { A = 0x30 [0x00..=0x7F] | 0x30 0x82 [0x01..=0xFF] any; }").unwrap();
        assert_eq!(forms[0].header.re(), written.tokens[0].1[0].header.re());
        assert_eq!(forms[1].header.re(), written.tokens[0].1[1].header.re());
        assert!(refused("bytes T { A = 0x30 any bytes(last varint); }").contains("`last` is before a field"));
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
