//! `#[derive(Scan)]` and `#[derive(Print)]`: a record from its pattern.
//!
//! ```ignore
//! #[derive(Scan, Print)]
//! #[scan("{ip} - {user} [{time}] {status} {bytes}")]
//! struct Access<'a> {
//!     ip: Ipv4Addr,
//!     user: &'a str,
//!     time: &'a str,
//!     status: u16,
//!     #[scan(none = "-")]
//!     bytes: Option<u64>,
//! }
//! ```
//!
//! The pattern is literals, spaces and `{field}`s; `{{` and `}}` are the
//! braces themselves. A space is one or more spaces or tabs. A field is
//! read by what its type is:
//!
//! - `&str`, `&[u8]` and `String` are ended by what follows them in the
//!   pattern: a space, the next literal, or the end of the record;
//! - under `#[scan(with = path)]` a field of any type is ended the same
//!   way, and `path` makes it of its text: `str::parse`, another
//!   format's `read`;
//! - any other type ends itself, and is a `Scan`;
//! - `Option<T>` under `#[scan(none = "-")]` is `None` where that
//!   literal stands.
//!
//! What is emitted is calls to `parso_core::record` and, for every
//! field that ends itself, an assertion checked where the type is
//! compiled that what follows it is no more of it. Nothing here decides
//! what a type's bytes are: `FIRST` and `CONTINUE` are asked of the type.

use crate::derive_model::trait_lifetime;
use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Fields, Ident, LitByteStr, LitStr, Type};

/// A piece of a pattern.
#[derive(Debug, PartialEq)]
enum Seg {
    Lit(Vec<u8>),
    Space,
    Field(String),
}

/// A pattern as its pieces: runs of spaces and tabs are one `Space`,
/// `{name}` a field, and the rest literals.
fn segments(pattern: &str) -> Result<Vec<Seg>, String> {
    let mut segs = Vec::new();
    let mut chars = pattern.chars().peekable();
    let lit = |segs: &mut Vec<Seg>, c: char| {
        let mut utf8 = [0; 4];
        let bytes = c.encode_utf8(&mut utf8).as_bytes();
        match segs.last_mut() {
            Some(Seg::Lit(l)) => l.extend_from_slice(bytes),
            _ => segs.push(Seg::Lit(bytes.to_vec())),
        }
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if segs.last() != Some(&Seg::Space) {
                    segs.push(Seg::Space);
                }
            }
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                lit(&mut segs, '{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                lit(&mut segs, '}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) if c.is_alphanumeric() || c == '_' => name.push(c),
                        Some(c) => return Err(format!("`{c}` in the name of a field: a field is `{{name}}`, and a brace itself is `{{{{`")),
                        None => return Err(format!("`{{{name}` is not closed: a field is `{{name}}`, and a brace itself is `{{{{`")),
                    }
                }
                if name.is_empty() {
                    return Err("`{}` names no field: a field is `{name}`, and a brace itself is `{{`".to_string());
                }
                segs.push(Seg::Field(name));
            }
            '}' => return Err("`}` closes no field: a brace itself is `}}`".to_string()),
            '\n' | '\r' => return Err("a record is one line: a pattern has no line break in it".to_string()),
            c => lit(&mut segs, c),
        }
    }
    if segs.is_empty() {
        return Err("a pattern of nothing reads nothing".to_string());
    }
    Ok(segs)
}

/// What a field's bytes become.
enum Kind {
    /// `&str`.
    Str,
    /// `&[u8]`.
    Bytes,
    /// `String`.
    Owned,
    /// `#[scan(with = path)]`.
    With(syn::Expr),
    /// A type that ends itself.
    Scan,
}

impl Kind {
    /// Whether what follows the field ends it.
    fn ended(&self) -> bool {
        !matches!(self, Kind::Scan)
    }
}

struct Field {
    ident: Ident,
    name: String,
    /// The field's type as written.
    ty: Type,
    /// What is read: `ty`, or under `none` what its `Option` holds.
    value: Type,
    kind: Kind,
    /// `#[scan(none = "…")]`.
    none: Option<Vec<u8>>,
}

fn option_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else { return None };
    match (last.ident == "Option", args.args.first()) {
        (true, Some(syn::GenericArgument::Type(inner))) if args.args.len() == 1 => Some(inner),
        _ => None,
    }
}

fn kind_of(ty: &Type) -> Kind {
    match ty {
        Type::Reference(r) => match &*r.elem {
            Type::Path(p) if p.path.is_ident("str") => Kind::Str,
            Type::Slice(s) if matches!(&*s.elem, Type::Path(p) if p.path.is_ident("u8")) => Kind::Bytes,
            _ => Kind::Scan,
        },
        Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "String" && s.arguments.is_none()) => Kind::Owned,
        _ => Kind::Scan,
    }
}

fn field(f: &syn::Field) -> syn::Result<Field> {
    let ident = f.ident.clone().expect("a named field");
    let (mut none, mut with) = (None, None);
    for attr in f.attrs.iter().filter(|a| a.path().is_ident("scan")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("none") {
                let lit: LitStr = meta.value()?.parse()?;
                none = Some((lit.value().into_bytes(), lit.span()));
                Ok(())
            } else if meta.path.is_ident("with") {
                with = Some(meta.value()?.parse::<syn::Expr>()?);
                Ok(())
            } else {
                Err(meta.error("a field's `#[scan(…)]` is `none = \"…\"` or `with = path`"))
            }
        })?;
    }
    let value = match (&none, option_inner(&f.ty)) {
        (Some(_), Some(inner)) => inner.clone(),
        (Some(_), None) => {
            return Err(syn::Error::new(f.ty.span(), format!("`none` is for an `Option`: `{ident}` is always there")));
        }
        (None, Some(_)) if with.is_none() => {
            return Err(syn::Error::new(
                f.ty.span(),
                format!("what stands where `{ident}` is `None`? Say it: `#[scan(none = \"-\")]`"),
            ));
        }
        (None, _) => f.ty.clone(),
    };
    let kind = match with {
        Some(path) => Kind::With(path),
        None => kind_of(&value),
    };
    // Text of no bytes is a thing to find; a value that ends itself is never of none.
    let none = match none {
        Some((none, at)) if none.is_empty() && !kind.ended() => {
            return Err(syn::Error::new(at, format!("a `none` of no bytes: nothing would stand where `{ident}` is `None`")));
        }
        none => none.map(|(none, _)| none),
    };
    Ok(Field { name: ident.to_string().trim_start_matches("r#").to_string(), ident, ty: f.ty.clone(), value, kind, none })
}

/// A record read off a type: its pattern's pieces, and the fields they name.
struct Record {
    segs: Vec<Seg>,
    fields: Vec<Field>,
    what: String,
}

impl Record {
    fn field(&self, name: &str) -> &Field {
        self.fields.iter().find(|f| f.name == name).expect("a pattern's field is the type's")
    }
}

fn record(input: &DeriveInput) -> syn::Result<Record> {
    let fields = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(named) => named.named.iter().map(field).collect::<syn::Result<Vec<_>>>()?,
            Fields::Unit => Vec::new(),
            Fields::Unnamed(_) => {
                return Err(syn::Error::new(s.fields.span(), "a record's fields are named, as its pattern names them"));
            }
        },
        Data::Enum(_) => return Err(syn::Error::new(input.ident.span(), "an enum is not derived yet: a record is a struct")),
        Data::Union(_) => return Err(syn::Error::new(input.ident.span(), "a record is a struct")),
    };
    if let Some(param) = input.generics.type_params().next() {
        return Err(syn::Error::new(param.span(), "a record of a type parameter is not derived yet"));
    }
    if input.generics.lifetimes().count() > 1 {
        return Err(syn::Error::new(input.generics.span(), "a record borrows from one input: one lifetime"));
    }
    let Some(attr) = input.attrs.iter().find(|a| a.path().is_ident("scan")) else {
        return Err(syn::Error::new(
            input.ident.span(),
            "a record needs its pattern: `#[scan(\"{field} literal {field}\")]` on the type",
        ));
    };
    let (pattern, what) = attr.parse_args_with(|input: syn::parse::ParseStream<'_>| {
        let pattern: LitStr = input.parse()?;
        let mut what = None;
        while input.parse::<Option<syn::Token![,]>>()?.is_some() && !input.is_empty() {
            let key: Ident = input.parse()?;
            if key != "what" {
                return Err(syn::Error::new(key.span(), "after the pattern: `what = \"an access record\"`"));
            }
            input.parse::<syn::Token![=]>()?;
            what = Some(input.parse::<LitStr>()?.value());
        }
        Ok((pattern, what))
    })?;
    let at = pattern.span();
    let segs = segments(&pattern.value()).map_err(|e| syn::Error::new(at, e))?;
    for (i, seg) in segs.iter().enumerate() {
        let Seg::Field(name) = seg else { continue };
        let Some(field) = fields.iter().find(|f| f.name == *name) else {
            return Err(syn::Error::new(at, format!("`{{{name}}}` is no field of `{}`", input.ident)));
        };
        if segs[..i].contains(seg) {
            return Err(syn::Error::new(at, format!("`{{{name}}}` is in the pattern twice")));
        }
        if let (true, Some(Seg::Field(next))) = (field.kind.ended(), segs.get(i + 1)) {
            return Err(syn::Error::new(
                field.ty.span(),
                format!(
                    "nothing says where `{name}` ends: `{{{next}}}` follows it with nothing between. \
                     Put a literal or a space between them, or give `{name}` a type that ends itself"
                ),
            ));
        }
    }
    if let Some(left) = fields.iter().find(|f| !segs.contains(&Seg::Field(f.name.clone()))) {
        return Err(syn::Error::new(left.ident.span(), format!("`{}` is not in the pattern: `{{{0}}}`", left.name)));
    }
    Ok(Record { segs, fields, what: what.unwrap_or_else(|| format!("`{}`", input.ident)) })
}

/// A type with every lifetime in it `'static`, for an assertion outside
/// the `impl`, where the type's own lifetime has no name.
fn anywhere(ty: &Type) -> TokenStream2 {
    fn walk(tokens: TokenStream2) -> TokenStream2 {
        let mut out = Vec::new();
        let mut tick = false;
        for token in tokens {
            match token {
                TokenTree::Punct(p) if p.as_char() == '\'' => {
                    tick = true;
                    out.push(TokenTree::Punct(p));
                }
                TokenTree::Ident(i) if tick => {
                    tick = false;
                    out.push(TokenTree::Ident(Ident::new("static", i.span())));
                }
                TokenTree::Group(g) => {
                    let mut group = proc_macro2::Group::new(g.delimiter(), walk(g.stream()));
                    group.set_span(g.span());
                    out.push(TokenTree::Group(group));
                }
                other => out.push(other),
            }
        }
        out.into_iter().collect()
    }
    walk(quote! { #ty })
}

fn bytes(lit: &[u8]) -> LitByteStr {
    LitByteStr::new(lit, Span::call_site())
}

fn shown(lit: &[u8]) -> String {
    format!("`{}`", String::from_utf8_lossy(lit).escape_debug())
}

/// The set a piece begins with, and what an assertion calls the piece.
/// `inside` is whether this is said in the `impl`, where the type's
/// lifetime has its name.
fn begins(record: &Record, seg: &Seg, rt: &TokenStream2, inside: bool) -> (TokenStream2, String) {
    let r = quote! { #rt::record };
    match seg {
        Seg::Space => (quote! { #r::SPACE }, "a space".to_string()),
        Seg::Lit(lit) => {
            let lit_bytes = bytes(lit);
            (quote! { #r::first_of(#lit_bytes) }, shown(lit))
        }
        Seg::Field(name) => {
            let field = record.field(name);
            let said = format!("`{name}`");
            if field.kind.ended() {
                return (quote! { #rt::lex::ByteSet::full() }, said);
            }
            let ty = if inside { let v = &field.value; quote! { #v } } else { anywhere(&field.value) };
            let first = quote! { <#ty as #r::Scan>::FIRST };
            match &field.none {
                Some(none) => {
                    let none = bytes(none);
                    (quote! { #first.union(#r::first_of(#none)) }, said)
                }
                None => (first, said),
            }
        }
    }
}

/// The assertions: each field that ends itself against what follows
/// it, a space against a field that could begin with one, and a `none`
/// against the value it stands in for.
fn assertions(record: &Record, rt: &TokenStream2) -> TokenStream2 {
    let r = quote! { #rt::record };
    let mut out = TokenStream2::new();
    for (i, seg) in record.segs.iter().enumerate() {
        let next = record.segs.get(i + 1);
        match seg {
            Seg::Field(name) => {
                let field = record.field(name);
                if field.kind.ended() {
                    continue;
                }
                let ty = anywhere(&field.value);
                let span = field.ty.span();
                if let Some(none) = &field.none {
                    let message = format!(
                        "`{name}` can't be told from its `none`: a value of it can begin as {} does",
                        shown(none)
                    );
                    let none = bytes(none);
                    out.extend(quote_spanned! {span=>
                        const _: () = ::core::assert!(#r::apart(<#ty as #r::Scan>::FIRST, #r::first_of(#none)), #message);
                    });
                }
                if let Some(next) = next {
                    let (first, said) = begins(record, next, rt, false);
                    let message = format!(
                        "`{name}` can run into what follows it, {said}: put between them a literal no `{name}` goes on with"
                    );
                    out.extend(quote_spanned! {span=>
                        const _: () = ::core::assert!(#r::apart(<#ty as #r::Scan>::CONTINUE, #first), #message);
                    });
                }
            }
            Seg::Space => {
                let Some(Seg::Field(name)) = next else { continue };
                let field = record.field(name);
                if field.kind.ended() {
                    continue;
                }
                let ty = anywhere(&field.value);
                let message = format!("`{name}` can begin with a space, and the space before it takes every one");
                out.extend(quote_spanned! {field.ty.span()=>
                    const _: () = ::core::assert!(#r::apart(#r::SPACE, <#ty as #r::Scan>::FIRST), #message);
                });
            }
            Seg::Lit(_) => {}
        }
    }
    out
}

/// The body of `scan`: the pieces in order, each a call.
fn reads(record: &Record, rt: &TokenStream2) -> TokenStream2 {
    let r = quote! { #rt::record };
    let mut out = TokenStream2::new();
    // The literal after a field it ended is taken with the field.
    let mut taken = false;
    for (i, seg) in record.segs.iter().enumerate() {
        match seg {
            Seg::Space => out.extend(quote! { #r::space(input, &mut p)?; }),
            Seg::Lit(_) if std::mem::take(&mut taken) => {}
            Seg::Lit(lit) => {
                let lit = bytes(lit);
                out.extend(quote! { #r::literal(input, &mut p, #lit)?; });
            }
            Seg::Field(name) => {
                let field = record.field(name);
                let (ident, ty, value) = (&field.ident, &field.ty, &field.value);
                if !field.kind.ended() {
                    out.extend(match &field.none {
                        Some(none) => {
                            let none = bytes(none);
                            quote! { let #ident: #ty = #r::or_none::<#value>(input, &mut p, #none, #name)?; }
                        }
                        None => quote! { let #ident: #ty = #r::field::<#value>(input, &mut p, #name)?; },
                    });
                    continue;
                }
                let found = match record.segs.get(i + 1) {
                    Some(Seg::Space) => quote! { #r::word(input, &mut p, #name)? },
                    Some(Seg::Lit(stop)) => {
                        taken = true;
                        let stop = bytes(stop);
                        quote! { #r::until(input, &mut p, #stop)? }
                    }
                    None => quote! { #r::rest(input, &mut p) },
                    Some(Seg::Field(_)) => unreachable!("refused where the record is read off the type"),
                };
                let made = match &field.kind {
                    Kind::Bytes => quote! { __bytes },
                    Kind::Str => quote! { #r::text(__bytes, __from, #name)? },
                    Kind::Owned => quote! { ::std::string::String::from(#r::text(__bytes, __from, #name)?) },
                    Kind::With(path) => quote_spanned! {path.span()=> #r::with(__bytes, __from, #name, #path)? },
                    Kind::Scan => unreachable!("a field that ends itself"),
                };
                let made = match &field.none {
                    Some(none) => {
                        let none = bytes(none);
                        quote! {
                            if __bytes == #none { ::core::option::Option::None } else { ::core::option::Option::Some(#made) }
                        }
                    }
                    None => made,
                };
                out.extend(quote! {
                    let #ident: #ty = {
                        let __from = p;
                        let __bytes: &[u8] = #found;
                        #made
                    };
                });
            }
        }
    }
    out
}

/// The `impl` header's parts: the trait's lifetime, the generics that
/// declare it, and the type as it is named.
fn header(input: &DeriveInput) -> (syn::Lifetime, TokenStream2, TokenStream2) {
    let life = trait_lifetime(&input.generics);
    let (name, (_, ty_generics, _)) = (&input.ident, input.generics.split_for_impl());
    (life.clone(), quote! { <#life> }, quote! { #name #ty_generics })
}

fn scan_impl(input: &DeriveInput, rt: &TokenStream2) -> syn::Result<TokenStream2> {
    let record = record(input)?;
    let r = quote! { #rt::record };
    let (life, generics, ty) = header(input);
    let (first, _) = begins(&record, &record.segs[0], rt, true);
    let last = match record.segs.last().expect("a pattern has a piece") {
        Seg::Lit(_) => quote! { #rt::lex::ByteSet::empty() },
        Seg::Space => quote! { #r::SPACE },
        Seg::Field(name) => {
            let field = record.field(name);
            let value = &field.value;
            match field.kind.ended() {
                true => quote! { #rt::lex::ByteSet::full() },
                false => quote! { <#value as #r::Scan>::CONTINUE },
            }
        }
    };
    let (asserts, reads, what) = (assertions(&record, rt), reads(&record, rt), &record.what);
    let name = &input.ident;
    let made = match &input.data {
        Data::Struct(s) if matches!(s.fields, Fields::Unit) => quote! { #name },
        _ => {
            let idents = record.fields.iter().map(|f| &f.ident);
            quote! { #name { #(#idents),* } }
        }
    };
    Ok(quote! {
        #asserts

        impl #generics #r::Scan<#life> for #ty {
            const FIRST: #rt::lex::ByteSet = #first;
            const CONTINUE: #rt::lex::ByteSet = #last;
            const WHAT: &'static str = #what;

            #[inline]
            fn scan(input: &#life [u8], at: &mut usize) -> ::core::result::Result<Self, #rt::syntax::SyntaxError> {
                let mut p = *at;
                #reads
                *at = p;
                ::core::result::Result::Ok(#made)
            }
        }
    })
}

fn print_impl(input: &DeriveInput, rt: &TokenStream2) -> syn::Result<TokenStream2> {
    let record = record(input)?;
    let r = quote! { #rt::record };
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let name = &input.ident;
    let writes = record.segs.iter().map(|seg| match seg {
        Seg::Space => quote! { out.push(b' '); },
        Seg::Lit(lit) => {
            let lit = bytes(lit);
            quote! { out.extend_from_slice(#lit); }
        }
        Seg::Field(field) => {
            let field = record.field(field);
            let ident = &field.ident;
            match &field.none {
                Some(none) => {
                    let none = bytes(none);
                    quote_spanned! {field.ty.span()=>
                        match &self.#ident {
                            ::core::option::Option::Some(value) => #r::Print::print(value, out),
                            ::core::option::Option::None => out.extend_from_slice(#none),
                        }
                    }
                }
                None => quote_spanned! {field.ty.span()=> #r::Print::print(&self.#ident, out); },
            }
        }
    });
    Ok(quote! {
        impl #impl_generics #r::Print for #name #ty_generics #where_clause {
            fn print(&self, out: &mut ::std::vec::Vec<u8>) {
                #(#writes)*
            }
        }
    })
}

/// `#[derive(Scan)]`. A refusal leaves the trait implemented by a body
/// never reached, so the one mistake is the one error.
pub(crate) fn expand_scan(input: TokenStream2) -> TokenStream2 {
    let (input, rt) = match (syn::parse2::<DeriveInput>(input), crate::resolve_runtime()) {
        (Ok(input), Ok(rt)) => (input, rt),
        (Err(e), _) | (_, Err(e)) => return e.to_compile_error(),
    };
    scan_impl(&input, &rt).unwrap_or_else(|e| {
        let (error, r) = (e.to_compile_error(), quote! { #rt::record });
        let (life, generics, ty) = header(&input);
        quote! {
            #error

            impl #generics #r::Scan<#life> for #ty {
                const FIRST: #rt::lex::ByteSet = #rt::lex::ByteSet::empty();
                const CONTINUE: #rt::lex::ByteSet = #rt::lex::ByteSet::empty();
                const WHAT: &'static str = "";

                fn scan(_: &#life [u8], _: &mut usize) -> ::core::result::Result<Self, #rt::syntax::SyntaxError> {
                    ::core::unimplemented!()
                }
            }
        }
    })
}

/// `#[derive(Print)]`, with the same stand-in where it is refused.
pub(crate) fn expand_print(input: TokenStream2) -> TokenStream2 {
    let (input, rt) = match (syn::parse2::<DeriveInput>(input), crate::resolve_runtime()) {
        (Ok(input), Ok(rt)) => (input, rt),
        (Err(e), _) | (_, Err(e)) => return e.to_compile_error(),
    };
    print_impl(&input, &rt).unwrap_or_else(|e| {
        let (error, r) = (e.to_compile_error(), quote! { #rt::record });
        let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
        let name = &input.ident;
        quote! {
            #error

            impl #impl_generics #r::Print for #name #ty_generics #where_clause {
                fn print(&self, _: &mut ::std::vec::Vec<u8>) {
                    ::core::unimplemented!()
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_is_literals_spaces_and_fields() {
        let lit = |s: &str| Seg::Lit(s.as_bytes().to_vec());
        let field = |s: &str| Seg::Field(s.to_string());
        assert_eq!(
            segments("{ip} - {user}  [{time}] {{{n}}}").unwrap(),
            vec![
                field("ip"),
                Seg::Space,
                lit("-"),
                Seg::Space,
                field("user"),
                Seg::Space,
                lit("["),
                field("time"),
                lit("]"),
                Seg::Space,
                lit("{"),
                field("n"),
                lit("}"),
            ]
        );
        assert_eq!(segments("{pid}]: é").unwrap(), vec![field("pid"), lit("]:"), Seg::Space, lit("é")]);
        for (bad, says) in [
            ("", "a pattern of nothing"),
            ("{a", "is not closed"),
            ("{}", "names no field"),
            ("a}", "closes no field"),
            ("{a b}", "in the name of a field"),
            ("a\nb", "one line"),
        ] {
            let error = segments(bad).unwrap_err();
            assert!(error.contains(says), "{bad:?}: {error}");
        }
    }

    #[test]
    fn a_lifetime_outside_the_impl_is_static() {
        let ty: Type = syn::parse_quote! { Outer<'a, Inner<'b>, [&'c u8; 2]> };
        assert_eq!(anywhere(&ty).to_string(), quote! { Outer<'static, Inner<'static>, [&'static u8; 2]> }.to_string());
    }
}
