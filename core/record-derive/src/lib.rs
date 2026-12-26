//! `#[derive(Scan)]` and `#[derive(Print)]`: a record from its pattern.
//! What a user writes, with runnable examples, is the facade's
//! `parso::record` page (`src/record.rs`).
//!
//! Why records are not a grammar: a log line can't be lexed into tokens
//! first, since `12` is a number, part of a time or part of an address
//! by where it stands, and "to the end of the line" is no token. A line
//! has instead a fixed order of fields, so a type is a rule, a struct a
//! sequence and an enum a choice, with no recursion, and what a type has
//! to say of itself is two byte sets, `Scan::FIRST` (what it can begin
//! with) and `Scan::CONTINUE` (what could make a complete one longer).
//!
//! The one rule: a record reads one way if what follows a field that
//! ends itself begins with no byte the field could go on with. The derive
//! emits it as an assertion a field, `apart(<T as Scan>::CONTINUE, …)`,
//! a constant outside the `impl` spanned at the field's type, so it holds
//! for a type the derive never sees inside of and for a record inside a
//! record (whose `FIRST` and `CONTINUE` are its first and last pieces').
//! A space against a field that could begin with one, and a `none`
//! literal against the value it stands for, are the same rule. A record
//! with a type parameter has its assertions as `const { … }` blocks
//! inside `scan`, checked for each type it is made with.
//!
//! An enum's variants must not read the same line, and `told_apart`
//! shows it from the patterns (below). Each variant is read by the
//! readers' twins that build no error (`try_literal`, `try_word`, …);
//! where none reads, a cold function reads each again for its error and
//! returns the one that read furthest.

#![forbid(unsafe_code)]

mod csv;

use parso_derive::model::trait_lifetime;

/// Where the record tier's `__private` is for emitted code: the facade's
/// `parso-record` through `parso`, or `parso-record` itself where the
/// crate depends on that alone (`parso_derive::runtime`, the one
/// resolver); a crate with neither is refused in words.
fn resolve_record() -> Result<TokenStream2, syn::Error> {
    let krate = parso_derive::runtime("parso-record", "record");
    // How each search said no, for the words of a refusal — the record
    // of them `parso-macros`'s `paths::neither` keeps for its own.
    let neither = {
        use proc_macro_crate::{FoundCrate, crate_name};
        let (of_package, of_facade) = (crate_name("parso-record"), crate_name("parso"));
        let found = |found: &Result<FoundCrate, proc_macro_crate::Error>| {
            matches!(found, Ok(FoundCrate::Name(_) | FoundCrate::Itself))
        };
        (!found(&of_package) && !found(&of_facade))
            .then(|| format!("(parso: {of_facade:?}, parso-record: {of_package:?})"))
    };
    match neither {
        Some(neither) => Err(syn::Error::new(
            Span::call_site(),
            format!("parso: cannot resolve the record tier's crate, `parso` or `parso-record` {neither}"),
        )),
        None => Ok(quote! { #krate::__private }),
    }
}

/// `#[derive(Scan)]`: a record, a line of fields, read by the pattern
/// in `#[scan("{ip} - {user} [{time}] {status}")]` on the type. A field
/// that is text is ended by what follows it; any other type ends itself
/// and is a `Scan`; what would let a record be read two ways is refused
/// where the type is compiled.
#[proc_macro_derive(Scan, attributes(scan))]
pub fn derive_scan(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    expand_scan(input.into()).into()
}

/// `#[derive(Print)]`: a record written by the pattern `#[derive(Scan)]`
/// reads it by, a space of the pattern as one space.
#[proc_macro_derive(Print, attributes(scan))]
pub fn derive_print(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    expand_print(input.into()).into()
}
use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote, quote_spanned};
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
    /// `#[scan(with_bytes = path)]`.
    WithBytes(syn::Expr),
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
    /// What it is bound to where it is read and written: a hygienic local.
    bind: Ident,
    /// The struct member ident, where named.
    member: Option<Ident>,
    /// What the pattern and an error call it.
    name: String,
    /// The field's type as written.
    ty: Type,
    /// What is read: `ty`, or under `none` what its `Option` holds.
    value: Type,
    kind: Kind,
    /// `#[scan(none = "…")]`.
    none: Option<Vec<u8>>,
    /// `#[scan(print = path)]`: what writes it, where `Print` doesn't.
    print: Option<syn::Expr>,
    /// `#[scan(column = "…")]`: a CSV column's name where it is not the
    /// field's.
    column: Option<LitStr>,
}

fn is_std_path(path: &syn::Path, name: &str) -> bool {
    let segs: Vec<_> = path.segments.iter().collect();
    match segs.as_slice() {
        [only] => only.ident == name,
        [a, b, c] if (a.ident == "core" || a.ident == "std") && (b.ident == "option" && name == "Option") => c.ident == name,
        [a, b, c] if (a.ident == "alloc" || a.ident == "std") && (b.ident == "string" && name == "String") => c.ident == name,
        _ => false,
    }
}

fn option_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() || !is_std_path(&path.path, "Option") {
        return None;
    }
    let last = path.path.segments.last()?;
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else { return None };
    match args.args.first() {
        Some(syn::GenericArgument::Type(inner)) if args.args.len() == 1 => Some(inner),
        _ => None,
    }
}

fn kind_of(ty: &Type) -> Kind {
    match ty {
        Type::Reference(r) if r.mutability.is_none() => match &*r.elem {
            Type::Path(p) if p.qself.is_none() && p.path.is_ident("str") => Kind::Str,
            Type::Slice(s) if matches!(&*s.elem, Type::Path(p) if p.qself.is_none() && p.path.is_ident("u8")) => Kind::Bytes,
            _ => Kind::Scan,
        },
        Type::Path(p) if p.qself.is_none() && is_std_path(&p.path, "String") && p.path.segments.last().is_some_and(|s| s.arguments.is_none()) => Kind::Owned,
        _ => Kind::Scan,
    }
}

/// A field and what its `#[scan(…)]` says. In a CSV row, `csv`, a cell
/// of no bytes is what stands for `None` where nothing else is said.
fn field(place: usize, f: &syn::Field, csv: bool) -> syn::Result<Field> {
    let (bind, member, name) = match &f.ident {
        Some(ident) => (format_ident!("__parso_f_{place}"), Some(ident.clone()), ident.to_string().trim_start_matches("r#").to_string()),
        None => (format_ident!("__parso_f_{place}"), None, place.to_string()),
    };
    let (mut none, mut with, mut with_bytes, mut print, mut column) = (None, None, None, None, None);
    for attr in f.attrs.iter().filter(|a| a.path().is_ident("scan")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("none") {
                let lit: LitStr = meta.value()?.parse()?;
                none = Some((lit.value().into_bytes(), lit.span()));
                Ok(())
            } else if meta.path.is_ident("with") {
                with = Some(meta.value()?.parse::<syn::Expr>()?);
                Ok(())
            } else if meta.path.is_ident("with_bytes") {
                with_bytes = Some(meta.value()?.parse::<syn::Expr>()?);
                Ok(())
            } else if meta.path.is_ident("print") {
                print = Some(meta.value()?.parse::<syn::Expr>()?);
                Ok(())
            } else if meta.path.is_ident("column") {
                if !csv {
                    return Err(meta.error("`column` names a CSV row's column: this record is read by a pattern"));
                }
                column = Some(meta.value()?.parse::<LitStr>()?);
                Ok(())
            } else {
                Err(meta.error(
                    "a field's `#[scan(…)]` is `none = \"…\"`, `with = path`, `with_bytes = path`, `print = path` or in a CSV row `column = \"…\"`",
                ))
            }
        })?;
    }
    if csv && none.is_none() && option_inner(&f.ty).is_some() {
        none = Some((Vec::new(), f.ty.span()));
    }
    let value = match (&none, option_inner(&f.ty)) {
        (Some(_), Some(inner)) => inner.clone(),
        (Some(_), None) => {
            return Err(syn::Error::new(f.ty.span(), format!("`none` is for an `Option`: `{name}` is always there")));
        }
        (None, Some(_)) if with.is_none() && with_bytes.is_none() => {
            return Err(syn::Error::new(
                f.ty.span(),
                format!("what stands where `{name}` is `None`? Say it: `#[scan(none = \"-\")]`"),
            ));
        }
        (None, _) => f.ty.clone(),
    };
    let kind = match (with, with_bytes) {
        (Some(_), Some(second)) => {
            return Err(syn::Error::new(second.span(), format!("`{name}` is made by one function: `with` of its text or `with_bytes`")));
        }
        (Some(path), None) => Kind::With(path),
        (None, Some(path)) => Kind::WithBytes(path),
        (None, None) => kind_of(&value),
    };
    // Text of no bytes is a thing to find; a value that ends itself is never of none.
    let none = match none {
        Some((none, at)) if none.is_empty() && !kind.ended() && !csv => {
            return Err(syn::Error::new(at, format!("a `none` of no bytes: nothing would stand where `{name}` is `None`")));
        }
        none => none.map(|(none, _)| none),
    };
    Ok(Field { bind, member, name, ty: f.ty.clone(), value, kind, none, print, column })
}

/// What `#[scan(…)]` says on a type or a variant.
#[derive(Default)]
struct Said {
    pattern: Option<LitStr>,
    what: Option<String>,
    ordered: bool,
    other: bool,
    /// `csv`, or `csv = ";"`: a CSV row, and what stands between cells.
    csv: Option<u8>,
}

fn said(attrs: &[syn::Attribute]) -> syn::Result<Said> {
    let mut said = Said::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("scan")) {
        attr.parse_args_with(|input: syn::parse::ParseStream<'_>| {
            while !input.is_empty() {
                if input.peek(LitStr) {
                    said.pattern = Some(input.parse()?);
                } else {
                    let key: Ident = input.parse()?;
                    if key == "what" {
                        input.parse::<syn::Token![=]>()?;
                        said.what = Some(input.parse::<LitStr>()?.value());
                    } else if key == "ordered" {
                        said.ordered = true;
                    } else if key == "other" {
                        said.other = true;
                    } else if key == "csv" {
                        said.csv = Some(b',');
                        if input.parse::<Option<syn::Token![=]>>()?.is_some() {
                            let lit: LitStr = input.parse()?;
                            match lit.value().as_bytes() {
                                [b] if !matches!(b, b'"' | b'\n' | b'\r') => said.csv = Some(*b),
                                _ => return Err(syn::Error::new(lit.span(), "what stands between cells is one byte: `csv = \";\"`, `csv = \"\\t\"`")),
                            }
                        }
                    } else {
                        return Err(syn::Error::new(
                            key.span(),
                            "`#[scan(…)]` here is a pattern, `csv`, `what = \"…\"`, `ordered` on an enum or `other` on a variant",
                        ));
                    }
                }
                if input.parse::<Option<syn::Token![,]>>()?.is_none() {
                    break;
                }
            }
            Ok(())
        })?;
    }
    Ok(said)
}

/// A record read off a struct or a variant: its pattern's pieces, and
/// the fields they name.
struct Record {
    segs: Vec<Seg>,
    fields: Vec<Field>,
    /// The value as it is made and as it is taken apart: `Name { a, b }`,
    /// `Name::Variant(__0)`.
    made: TokenStream2,
}

impl Record {
    fn field(&self, name: &str) -> &Field {
        self.fields.iter().find(|f| f.name == name).expect("a pattern's field is the type's")
    }
}

/// The record of `path`, a struct or a variant, with `fields` and the
/// pattern `pattern`; `owner` is what an error calls it.
fn record(path: TokenStream2, owner: &Ident, fields: &Fields, pattern: &LitStr) -> syn::Result<Record> {
    let read = fields.iter().enumerate().map(|(place, f)| field(place, f, false)).collect::<syn::Result<Vec<_>>>()?;
    let binds = read.iter().map(|f| {
        let bind = &f.bind;
        match &f.member {
            Some(m) => quote! { #m: #bind },
            None => quote! { #bind },
        }
    });
    let made = match fields {
        Fields::Named(_) => quote! { #path { #(#binds),* } },
        Fields::Unnamed(_) => quote! { #path ( #(#binds),* ) },
        Fields::Unit => path,
    };
    let at = pattern.span();
    let segs = segments(&pattern.value()).map_err(|e| syn::Error::new(at, e))?;
    for (i, seg) in segs.iter().enumerate() {
        let Seg::Field(name) = seg else { continue };
        let Some(field) = read.iter().find(|f| f.name == *name) else {
            return Err(syn::Error::new(at, format!("`{{{name}}}` is no field of `{owner}`")));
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
    if let Some(left) = read.iter().find(|f| !segs.contains(&Seg::Field(f.name.clone()))) {
        return Err(syn::Error::new(left.ty.span(), format!("`{}` is not in the pattern: `{{{0}}}`", left.name)));
    }
    Ok(Record { segs, fields: read, made })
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

/// The set a piece begins with, from `from` bytes into it if it is a
/// literal, and what an assertion calls the piece. `inside` is whether
/// this is said in the `impl`, where the type's lifetime has its name.
fn begins(record: &Record, seg: &Seg, from: usize, rt: &TokenStream2, inside: bool) -> (TokenStream2, String) {
    let r = quote! { #rt };
    match seg {
        Seg::Space => (quote! { #r::SPACE }, "a space".to_string()),
        Seg::Lit(lit) => {
            let first = lit[from];
            (quote! { #rt::ByteSet::single(#first) }, shown(lit))
        }
        Seg::Field(name) => {
            let field = record.field(name);
            let said = format!("`{name}`");
            if field.kind.ended() {
                return (quote! { #rt::ByteSet::full() }, said);
            }
            let ty = if inside {
                let value = &field.value;
                quote! { #value }
            } else {
                anywhere(&field.value)
            };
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

/// The bytes that could make a complete record longer: its last piece's.
fn continues(record: &Record, rt: &TokenStream2) -> TokenStream2 {
    let r = quote! { #rt };
    match record.segs.last().expect("a pattern has a piece") {
        Seg::Lit(_) => quote! { #rt::ByteSet::empty() },
        Seg::Space => quote! { #r::SPACE },
        Seg::Field(name) => {
            let field = record.field(name);
            let value = &field.value;
            match field.kind.ended() {
                true => quote! { #rt::ByteSet::full() },
                false => quote! { <#value as #r::Scan>::CONTINUE },
            }
        }
    }
}

/// One assertion, checked where the type is compiled: an item of its
/// own beside the `impl`, or, `inside`, for a type with a parameter,
/// which nothing outside can name, a `const` block in `scan`, checked
/// for each type the parameter is.
fn check(span: Span, holds: TokenStream2, message: &str, inside: bool) -> TokenStream2 {
    match inside {
        false => quote_spanned! {span=> const _: () = ::core::assert!(#holds, #message); },
        true => quote_spanned! {span=> const { ::core::assert!(#holds, #message) }; },
    }
}

/// The assertions of one record: each field that ends itself against
/// what follows it, a space against a field that could begin with one,
/// and a `none` against the value it stands in for.
fn assertions(record: &Record, rt: &TokenStream2, inside: bool) -> TokenStream2 {
    let r = quote! { #rt };
    let of = |ty: &Type| if inside { quote! { #ty } } else { anywhere(ty) };
    let mut out = TokenStream2::new();
    for (i, seg) in record.segs.iter().enumerate() {
        let next = record.segs.get(i + 1);
        match seg {
            Seg::Field(name) => {
                let field = record.field(name);
                if field.kind.ended() {
                    continue;
                }
                let ty = of(&field.value);
                let span = field.ty.span();
                if let Some(none) = &field.none {
                    let message = format!(
                        "`{name}` can't be told from its `none`: a value of it can begin as {} does",
                        shown(none)
                    );
                    let none = bytes(none);
                    out.extend(check(span, quote! { #r::apart(<#ty as #r::Scan>::FIRST, #r::first_of(#none)) }, &message, inside));
                }
                if let Some(next) = next {
                    let (first, said) = begins(record, next, 0, rt, inside);
                    let message = format!(
                        "`{name}` can run into what follows it, {said}: put between them a literal no `{name}` goes on with"
                    );
                    out.extend(check(span, quote! { #r::apart(<#ty as #r::Scan>::CONTINUE, #first) }, &message, inside));
                }
            }
            Seg::Space => {
                let Some(Seg::Field(name)) = next else { continue };
                let field = record.field(name);
                if field.kind.ended() {
                    continue;
                }
                let ty = of(&field.value);
                let message = format!("`{name}` can begin with a space, and the space before it takes every one");
                out.extend(check(field.ty.span(), quote! { #r::apart(#r::SPACE, <#ty as #r::Scan>::FIRST) }, &message, inside));
            }
            Seg::Lit(_) => {}
        }
    }
    out
}

/// How a record is read: with an error for what is wrong, or as a
/// variant being tried, where what is wrong is only that it is another.
#[derive(Clone, Copy, PartialEq)]
enum Reading {
    Saying,
    Trying,
}

/// The pieces in order, each a call, the fields left bound. Under
/// `Saying` a piece that isn't there returns its error by `?`; under
/// `Trying` it is `None` by `?`.
fn reads(record: &Record, rt: &TokenStream2, reading: Reading) -> TokenStream2 {
    let r = quote! { #rt };
    let saying = reading == Reading::Saying;
    let mut out = TokenStream2::new();
    // The literal after a field it ended is taken with the field.
    let mut taken = false;
    for (i, seg) in record.segs.iter().enumerate() {
        match seg {
            Seg::Space if saying => out.extend(quote! { #r::space(input, &mut p)?; }),
            Seg::Space => out.extend(quote! { #r::try_space(input, &mut p)?; }),
            Seg::Lit(_) if std::mem::take(&mut taken) => {}
            Seg::Lit(lit) => {
                let lit = bytes(lit);
                out.extend(match saying {
                    true => quote! { #r::literal(input, &mut p, #lit)?; },
                    false => quote! { #r::try_literal(input, &mut p, #lit)?; },
                });
            }
            Seg::Field(name) => {
                let field = record.field(name);
                let (bind, ty, value) = (&field.bind, &field.ty, &field.value);
                if !field.kind.ended() {
                    let none = field.none.as_deref().map(bytes);
                    out.extend(match (none, saying) {
                        (Some(none), true) => quote! { let #bind: #ty = #r::or_none::<#value>(input, &mut p, #none, #name)?; },
                        (Some(none), false) => quote! { let #bind: #ty = #r::try_or_none::<#value>(input, &mut p, #none)?; },
                        (None, true) => quote! { let #bind: #ty = #r::field::<#value>(input, &mut p, #name)?; },
                        (None, false) => quote! { let #bind: #ty = #r::try_field::<#value>(input, &mut p)?; },
                    });
                    continue;
                }
                let found = match (record.segs.get(i + 1), saying) {
                    (Some(Seg::Space), true) => quote! { #r::word(input, &mut p, #name)? },
                    (Some(Seg::Space), false) => quote! { #r::try_word(input, &mut p)? },
                    (Some(Seg::Lit(stop)), _) => {
                        taken = true;
                        let stop = bytes(stop);
                        match saying {
                            true => quote! { #r::until(input, &mut p, #stop)? },
                            false => quote! { #r::try_until(input, &mut p, #stop)? },
                        }
                    }
                    (None, _) => quote! { #r::rest(input, &mut p) },
                    (Some(Seg::Field(_)), _) => unreachable!("refused where the record is read off the type"),
                };
                let text = match saying {
                    true => quote! { #r::text(__bytes, __from, #name)? },
                    false => quote! { ::core::str::from_utf8(__bytes).ok()? },
                };
                let made = match &field.kind {
                    Kind::Bytes => quote! { __bytes },
                    Kind::Str => text,
                    Kind::Owned => quote! { ::std::string::String::from(#text) },
                    Kind::With(path) if saying => quote_spanned! {path.span()=> #r::with(__bytes, __from, #name, #path)? },
                    Kind::With(path) => quote_spanned! {path.span()=> #r::try_with(__bytes, #path)? },
                    Kind::WithBytes(path) if saying => {
                        quote_spanned! {path.span()=> #r::with_bytes(__bytes, __from, #name, #path)? }
                    }
                    Kind::WithBytes(path) => quote_spanned! {path.span()=> #r::try_with_bytes(__bytes, #path)? },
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
                    let #bind: #ty = {
                        #[allow(unused_variables)]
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

/// A record written: its pieces in order, the fields bound by reference.
fn writes(record: &Record, rt: &TokenStream2) -> TokenStream2 {
    let r = quote! { #rt };
    record
        .segs
        .iter()
        .map(|seg| match seg {
            Seg::Space => quote! { out.push(b' '); },
            Seg::Lit(lit) => {
                let lit = bytes(lit);
                quote! { out.extend_from_slice(#lit); }
            }
            Seg::Field(field) => {
                let field = record.field(field);
                let bind = &field.bind;
                let print = match &field.print {
                    Some(path) => quote_spanned! {path.span()=> #path },
                    None => quote! { #r::Print::print },
                };
                match &field.none {
                    Some(none) => {
                        let none = bytes(none);
                        quote_spanned! {field.ty.span()=>
                            match #bind {
                                ::core::option::Option::Some(value) => #print(value, out),
                                ::core::option::Option::None => out.extend_from_slice(#none),
                            }
                        }
                    }
                    None => quote_spanned! {field.ty.span()=> #print(#bind, out); },
                }
            }
        })
        .collect()
}

/// How two variants stand to each other, by their patterns.
enum Told {
    /// No line is both.
    Apart,
    /// No line is both if the two sets share no byte: what the types
    /// say, asserted where they are known.
    ApartIf(TokenStream2, TokenStream2, String),
    /// All of one is the beginning of the other, which goes on with
    /// the set: the longer is tried first, and the shorter could be
    /// made longer by those bytes. `true` if the first given is the
    /// shorter.
    Prefix(bool, TokenStream2),
    /// The same pattern.
    Same,
    /// Not shown apart: why.
    Unknown(String),
}

/// Whether a line can be both `a` and `b`, walking the two patterns
/// from their starts for as long as they must read the same bytes:
///
/// - two literals that differ are apart, and so are a literal and a space;
/// - a type that ends itself, in the same place in both, reads the same
///   bytes in both; so does text ended by the same thing, and a word of
///   text where the other has a literal then a space is that literal.
///   The walk goes on;
/// - two things only their types can speak for become an assertion that
///   their `FIRST` sets share no byte;
/// - all of one pattern the beginning of the other is no ambiguity: the
///   longer is tried first, and the bytes it goes on with are added to
///   the enum's `CONTINUE`, so the one rule covers `INFO` beside `INFORM`;
/// - text against anything else is not shown apart, and the enum is
///   refused with both variants named.
///
/// It is conservative: it stops at two different types that end
/// themselves (`u32` against `u64`), at text ended by a literal, and at
/// a record inside a variant, which is its `FIRST` alone. Each asks for
/// `#[scan(ordered)]`, which tries the variants in the order written.
fn told_apart(a: &Record, b: &Record, rt: &TokenStream2, inside: bool) -> Told {
    // Where each is: a piece, and how far into it if it is a literal.
    let (mut i, mut j, mut ai, mut bj) = (0, 0, 0, 0);
    loop {
        match (a.segs.get(i), b.segs.get(j)) {
            (None, None) => return Told::Same,
            (None, Some(more)) => return Told::Prefix(true, begins(b, more, bj, rt, true).0),
            (Some(more), None) => return Told::Prefix(false, begins(a, more, ai, rt, true).0),
            (Some(Seg::Lit(x)), Some(Seg::Lit(y))) => {
                let n = (x.len() - ai).min(y.len() - bj);
                if x[ai..ai + n] != y[bj..bj + n] {
                    return Told::Apart;
                }
                (ai, bj) = (ai + n, bj + n);
                if ai == x.len() {
                    (i, ai) = (i + 1, 0);
                }
                if bj == y.len() {
                    (j, bj) = (j + 1, 0);
                }
            }
            (Some(Seg::Space), Some(Seg::Space)) => (i, j) = (i + 1, j + 1),
            // A literal has no space in it.
            (Some(Seg::Space), Some(Seg::Lit(_))) | (Some(Seg::Lit(_)), Some(Seg::Space)) => return Told::Apart,
            (Some(x), Some(y)) => {
                let field_of = |record: &Record, seg: &Seg| match seg {
                    Seg::Field(name) => record.fields.iter().position(|f| f.name == *name),
                    _ => None,
                };
                let (fa, fb) = (field_of(a, x).map(|f| &a.fields[f]), field_of(b, y).map(|f| &b.fields[f]));
                if let (Some(fa), Some(fb)) = (fa, fb) {
                    let same_type = {
                        let (ta, tb) = (&fa.value, &fb.value);
                        quote!(#ta).to_string() == quote!(#tb).to_string()
                    };
                    // Two fields that must read the same bytes: one type that ends itself,
                    // or text ended by the same thing.
                    let alike = fa.none == fb.none
                        && match (fa.kind.ended(), fb.kind.ended()) {
                            (false, false) => same_type,
                            (true, true) => a.segs.get(i + 1) == b.segs.get(j + 1),
                            _ => false,
                        };
                    if alike {
                        (i, j) = (i + 1, j + 1);
                        continue;
                    }
                }
                // A word of text where the other has a literal and then a space
                // too: where both read, the word is the literal.
                let word = |f: Option<&Field>, after: Option<&Seg>| f.is_some_and(|f| f.kind.ended()) && after == Some(&Seg::Space);
                if word(fa, a.segs.get(i + 1)) && matches!(y, Seg::Lit(_)) && b.segs.get(j + 1) == Some(&Seg::Space) {
                    (i, j, bj) = (i + 1, j + 1, 0);
                    continue;
                }
                if word(fb, b.segs.get(j + 1)) && matches!(x, Seg::Lit(_)) && a.segs.get(i + 1) == Some(&Seg::Space) {
                    (i, j, ai) = (i + 1, j + 1, 0);
                    continue;
                }
                if let Some(text) = [fa, fb].into_iter().flatten().find(|f| f.kind.ended()) {
                    return Told::Unknown(format!("`{}` is text, and text can be anything", text.name));
                }
                let ((first_a, said_a), (first_b, said_b)) = (begins(a, x, ai, rt, inside), begins(b, y, bj, rt, inside));
                return Told::ApartIf(first_a, first_b, format!("{said_a} of the one can begin as {said_b} of the other does"));
            }
        }
    }
}

/// The `impl` header's parts: the trait's lifetime, the generics that
/// declare it with the type's own parameters, each type among them
/// bound by `bound`, and the type as it is named.
fn header(input: &DeriveInput, bound: &TokenStream2) -> (syn::Lifetime, TokenStream2, TokenStream2) {
    let life = trait_lifetime(&input.generics);
    let mut head_bounds: Vec<TokenStream2> = Vec::new();
    if let Some(existing) = input.generics.lifetimes().find(|l| l.lifetime == life) {
        for b in &existing.bounds {
            head_bounds.push(quote! { #b });
        }
    }
    let head = if head_bounds.is_empty() {
        quote! { #life }
    } else {
        quote! { #life: #(#head_bounds)+* }
    };
    let params = input.generics.params.iter().filter_map(|param| match param {
        syn::GenericParam::Lifetime(l) if l.lifetime == life => None,
        syn::GenericParam::Lifetime(l) => {
            let (id, bounds) = (&l.lifetime, &mut l.bounds.clone());
            bounds.push(life.clone());
            Some(quote! { #id: #bounds })
        }
        syn::GenericParam::Type(t) => {
            let (id, bounds) = (&t.ident, t.bounds.iter());
            Some(quote! { #id: #(#bounds +)* #bound })
        }
        syn::GenericParam::Const(c) => {
            let (id, ty) = (&c.ident, &c.ty);
            Some(quote! { const #id: #ty })
        }
    });
    let (name, (_, ty_generics, _)) = (&input.ident, input.generics.split_for_impl());
    (life.clone(), quote! { <#head #(, #params)*> }, quote! { #name #ty_generics })
}

/// Whether the type has a parameter that is a type or const: its assertions
/// are then inside `scan`.
fn of_a_type(input: &DeriveInput) -> bool {
    input.generics.type_params().next().is_some() || input.generics.const_params().next().is_some()
}

/// A struct's one record, or an enum's, a variant each, in the order
/// written, with what was said on the type.
struct Model {
    records: Vec<Record>,
    /// The variants' names, for an enum.
    variants: Option<Vec<Ident>>,
    /// Which record is `#[scan(other)]`.
    other: Option<usize>,
    ordered: bool,
    what: Option<String>,
}

fn model(input: &DeriveInput) -> syn::Result<Model> {
    if input.generics.lifetimes().count() > 1 {
        return Err(syn::Error::new(input.generics.span(), "a record borrows from one input: one lifetime"));
    }
    let name = &input.ident;
    let on_type = said(&input.attrs)?;
    if on_type.other {
        return Err(syn::Error::new(name.span(), "`other` is a variant's: the one for a line that is none of the rest"));
    }
    match &input.data {
        Data::Struct(s) => {
            let Some(pattern) = &on_type.pattern else {
                return Err(syn::Error::new(
                    name.span(),
                    "a record needs its pattern: `#[scan(\"{field} literal {field}\")]` on the type",
                ));
            };
            if on_type.ordered {
                return Err(syn::Error::new(name.span(), "`ordered` is an enum's: a struct is one pattern"));
            }
            let record = record(quote! { #name }, name, &s.fields, pattern)?;
            Ok(Model { records: vec![record], variants: None, other: None, ordered: false, what: on_type.what })
        }
        Data::Enum(e) => {
            if let Some(pattern) = &on_type.pattern {
                return Err(syn::Error::new(pattern.span(), "an enum's patterns are its variants': `#[scan(\"…\")]` on each"));
            }
            if e.variants.is_empty() {
                return Err(syn::Error::new(name.span(), "an enum of no variants reads nothing"));
            }
            let (mut records, mut other) = (Vec::new(), None);
            for (place, variant) in e.variants.iter().enumerate() {
                let on = said(&variant.attrs)?;
                let v = &variant.ident;
                let pattern = match (on.other, on.pattern) {
                    (true, None) if variant.fields.len() == 1 && matches!(variant.fields, Fields::Unnamed(_)) => {
                        if other.replace(place).is_some() {
                            return Err(syn::Error::new(v.span(), "one variant is `other`: a line is none of the rest once"));
                        }
                        LitStr::new("{0}", v.span())
                    }
                    (true, _) => {
                        return Err(syn::Error::new(
                            v.span(),
                            format!("`other` is the whole line, in a variant of one field and no pattern: `{v}(&str)`"),
                        ));
                    }
                    (false, Some(pattern)) => pattern,
                    (false, None) => {
                        return Err(syn::Error::new(
                            v.span(),
                            format!("`{v}` needs its pattern, `#[scan(\"…\")]`, or to be `#[scan(other)]`"),
                        ));
                    }
                };
                let record = record(quote! { #name::#v }, v, &variant.fields, &pattern)?;
                if on.other && !record.fields[0].kind.ended() {
                    return Err(syn::Error::new(
                        record.fields[0].ty.span(),
                        format!("`{v}` holds the line as text: a `&str`, or what `#[scan(with = path)]` makes of it"),
                    ));
                }
                records.push(record);
            }
            let variants = Some(e.variants.iter().map(|v| v.ident.clone()).collect());
            Ok(Model { records, variants, other, ordered: on_type.ordered, what: on_type.what })
        }
        Data::Union(_) => Err(syn::Error::new(name.span(), "a record is a struct, or an enum of them")),
    }
}

/// What the variants' patterns say of each other: the assertions the
/// proof rests on, the order to try them in, and the bytes a shorter
/// one could be made a longer one by.
struct Choice {
    asserts: TokenStream2,
    order: Vec<usize>,
    goes_on: Vec<TokenStream2>,
}

fn choice(model: &Model, variants: &[Ident], rt: &TokenStream2, inside: bool) -> syn::Result<Choice> {
    let r = quote! { #rt };
    let tried: Vec<usize> = (0..model.records.len()).filter(|&v| model.other != Some(v)).collect();
    let mut choice = Choice { asserts: TokenStream2::new(), order: tried.clone(), goes_on: Vec::new() };
    if model.ordered {
        return Ok(choice);
    }
    let hint = "put the one to try first first and say `#[scan(ordered)]` on the enum";
    for (n, &a) in tried.iter().enumerate() {
        for &b in &tried[n + 1..] {
            let (va, vb) = (&variants[a], &variants[b]);
            match told_apart(&model.records[a], &model.records[b], rt, inside) {
                Told::Apart => {}
                Told::ApartIf(first_a, first_b, why) => {
                    let message = format!("a line can be both `{va}` and `{vb}`: {why}. If that is meant, {hint}");
                    choice.asserts.extend(check(vb.span(), quote! { #r::apart(#first_a, #first_b) }, &message, inside));
                }
                Told::Prefix(a_is_shorter, set) => {
                    // The longer before the shorter, wherever they were written.
                    let (short, long) = if a_is_shorter { (a, b) } else { (b, a) };
                    let place = |order: &[usize], v: usize| order.iter().position(|&o| o == v).expect("a tried variant");
                    let (at_short, at_long) = (place(&choice.order, short), place(&choice.order, long));
                    if at_long > at_short {
                        choice.order.remove(at_long);
                        choice.order.insert(at_short, long);
                    }
                    choice.goes_on.push(set);
                }
                Told::Same => {
                    return Err(syn::Error::new(vb.span(), format!("`{va}` and `{vb}` have one pattern: a line is both")));
                }
                Told::Unknown(why) => {
                    return Err(syn::Error::new(
                        vb.span(),
                        format!("a line can be both `{va}` and `{vb}`: {why}. If that is meant, {hint}"),
                    ));
                }
            }
        }
    }
    Ok(choice)
}

fn scan_impl(input: &DeriveInput, rt: &TokenStream2) -> syn::Result<TokenStream2> {
    if let Some(row) = csv::row(input)? {
        return Ok(csv::scan_impl(input, &row, rt));
    }
    let model = model(input)?;
    let (r, set) = (quote! { #rt }, quote! { #rt::ByteSet });
    let life = trait_lifetime(&input.generics);
    let (_, generics, ty) = header(input, &quote! { #r::Scan<#life> });
    let where_clause = &input.generics.where_clause;
    let name = &input.ident;
    let error = quote! { #rt::Error };
    let inside = of_a_type(input);
    let asserts: TokenStream2 = model.records.iter().map(|record| assertions(record, rt, inside)).collect();
    // Beside the `impl`, or in `scan`.
    let (beside, within) = if inside { (None, Some(&asserts)) } else { (Some(&asserts), None) };
    let Some(variants) = &model.variants else {
        let record = &model.records[0];
        let (first, _) = begins(record, &record.segs[0], 0, rt, true);
        let (last, reads, made) = (continues(record, rt), reads(record, rt, Reading::Saying), &record.made);
        let what = model.what.clone().unwrap_or_else(|| format!("`{name}`"));
        return Ok(quote! {
            #beside

            impl #generics #r::Scan<#life> for #ty #where_clause {
                const FIRST: #set = #first;
                const CONTINUE: #set = #last;
                const WHAT: &'static str = #what;

                #[inline]
                fn scan(input: &#life [u8], at: &mut usize) -> ::core::result::Result<Self, #error> {
                    #within
                    let mut p = *at;
                    #reads
                    *at = p;
                    ::core::result::Result::Ok(#made)
                }
            }
        });
    };
    let choice = choice(&model, variants, rt, inside)?;
    let (told_beside, told_within) = if inside { (None, Some(&choice.asserts)) } else { (Some(&choice.asserts), None) };
    let firsts = model.records.iter().map(|record| begins(record, &record.segs[0], 0, rt, true).0);
    let lasts = model.records.iter().map(|record| continues(record, rt)).chain(choice.goes_on.iter().cloned());
    // A variant that is its literal alone is what an error can list.
    let keywords: Option<Vec<String>> = model
        .records
        .iter()
        .map(|record| match record.segs.as_slice() {
            [Seg::Lit(lit)] => Some(String::from_utf8_lossy(lit).into_owned()),
            _ => None,
        })
        .collect();
    let what = model.what.clone().unwrap_or_else(|| match keywords.as_deref() {
        Some([one]) => one.clone(),
        Some([most @ .., last]) => format!("{} or {last}", most.join(", ")),
        _ => format!("`{name}`"),
    });
    // With an `other`, a variant is the line's only if it is all of it.
    let whole = model.other.map(|_| quote! { if !#r::at_end(input, p) { return ::core::option::Option::None; } });
    let tries = choice.order.iter().map(|&v| {
        let record = &model.records[v];
        let (reads, made) = (reads(record, rt, Reading::Trying), &record.made);
        quote! {
            #[allow(unused_mut)]
            let mut p = from;
            if let ::core::option::Option::Some(read) = (|| -> ::core::option::Option<Self> {
                #reads
                #whole
                ::core::option::Option::Some(#made)
            })() {
                *at = p;
                return ::core::result::Result::Ok(read);
            }
        }
    });
    // What is none of them: the `other`, or the error of the variant
    // that read furthest, and where none read anything, of the enum.
    let (last, refusal) = match model.other {
        Some(other) => {
            let record = &model.records[other];
            let (reads, made) = (reads(record, rt, Reading::Saying), &record.made);
            (quote! { let mut p = from; #reads *at = p; ::core::result::Result::Ok(#made) }, None)
        }
        None => {
            let says = choice.order.iter().map(|&v| {
                let reads = reads(&model.records[v], rt, Reading::Saying);
                quote! {
                    #[allow(unused_variables, unused_mut)]
                    let said = {
                        let mut p = from;
                        (|| -> ::core::result::Result<(), #error> {
                            #reads
                            ::core::result::Result::Ok(())
                        })()
                    };
                    if let ::core::result::Result::Err(e) = said {
                        if e.offset().unwrap_or(from) > furthest.as_ref().map_or(from, |f: &#error| f.offset().unwrap_or(from)) {
                            furthest = ::core::option::Option::Some(e);
                        }
                    }
                }
            });
            // A function inside `scan`, so that the type has no method of it:
            // it names the input's lifetime as the `impl` does, for the fields'
            // types, and nothing else of the `impl` is in its reach.
            let refusal = quote! {
                #[cold]
                #[inline(never)]
                fn refused #generics (input: &#life [u8], from: usize) -> #error #where_clause {
                    let mut furthest = ::core::option::Option::None;
                    #(#says)*
                    furthest.unwrap_or_else(|| #r::refused(input, from, #what))
                }
            };
            // Named to it, a type the variants don't all hold being one
            // nothing in the call says.
            let named = input.generics.params.iter().filter_map(|param| match param {
                syn::GenericParam::Lifetime(_) => None,
                syn::GenericParam::Type(t) => Some(&t.ident),
                syn::GenericParam::Const(c) => Some(&c.ident),
            });
            (quote! { ::core::result::Result::Err(refused::<#(#named),*>(input, from)) }, Some(refusal))
        }
    };
    Ok(quote! {
        #beside
        #told_beside

        impl #generics #r::Scan<#life> for #ty #where_clause {
            const FIRST: #set = #set::empty() #(.union(#firsts))*;
            const CONTINUE: #set = #set::empty() #(.union(#lasts))*;
            const WHAT: &'static str = #what;

            #[inline]
            fn scan(input: &#life [u8], at: &mut usize) -> ::core::result::Result<Self, #error> {
                #refusal
                #within
                #told_within
                let from = *at;
                #(#tries)*
                #last
            }
        }
    })
}

/// `Print`'s `impl` header: the type's own parameters, a type among
/// them being a `Print`.
fn print_header<'a>(input: &'a DeriveInput, rt: &TokenStream2) -> (TokenStream2, TokenStream2, &'a Option<syn::WhereClause>) {
    let params = input.generics.params.iter().map(|param| match param {
        syn::GenericParam::Lifetime(l) => quote! { #l },
        syn::GenericParam::Type(t) => {
            let (id, bounds) = (&t.ident, t.bounds.iter());
            quote! { #id: #(#bounds +)* #rt::Print }
        }
        syn::GenericParam::Const(c) => {
            let (id, ty) = (&c.ident, &c.ty);
            quote! { const #id: #ty }
        }
    });
    let (name, (_, ty_generics, _)) = (&input.ident, input.generics.split_for_impl());
    (quote! { <#(#params),*> }, quote! { #name #ty_generics }, &input.generics.where_clause)
}

fn print_impl(input: &DeriveInput, rt: &TokenStream2) -> syn::Result<TokenStream2> {
    if let Some(row) = csv::row(input)? {
        return Ok(csv::print_impl(input, &row, rt));
    }
    let model = model(input)?;
    let r = quote! { #rt };
    let (impl_generics, ty, where_clause) = print_header(input, rt);
    let arms = model.records.iter().map(|record| {
        let (made, writes) = (&record.made, writes(record, rt));
        quote! { #made => { #writes } }
    });
    Ok(quote! {
        impl #impl_generics #r::Print for #ty #where_clause {
            fn print(&self, out: &mut ::std::vec::Vec<u8>) {
                match self {
                    #(#arms)*
                }
            }
        }
    })
}

/// `#[derive(Scan)]`. A refusal leaves the trait implemented by a body
/// never reached, so the one mistake is the one error.
pub(crate) fn expand_scan(input: TokenStream2) -> TokenStream2 {
    let (input, rt) = match (syn::parse2::<DeriveInput>(input), resolve_record()) {
        (Ok(input), Ok(rt)) => (input, rt),
        (Err(e), _) | (_, Err(e)) => return e.to_compile_error(),
    };
    scan_impl(&input, &rt).unwrap_or_else(|e| {
        let (error, r) = (e.to_compile_error(), quote! { #rt });
        let life = trait_lifetime(&input.generics);
        let (_, generics, ty) = header(&input, &quote! { #r::Scan<#life> });
        let where_clause = &input.generics.where_clause;
        quote! {
            #error

            impl #generics #r::Scan<#life> for #ty #where_clause {
                const FIRST: #rt::ByteSet = #rt::ByteSet::empty();
                const CONTINUE: #rt::ByteSet = #rt::ByteSet::empty();
                const WHAT: &'static str = "";

                fn scan(_: &#life [u8], _: &mut usize) -> ::core::result::Result<Self, #rt::Error> {
                    ::core::unimplemented!()
                }
            }
        }
    })
}

/// `#[derive(Print)]`, with the same stand-in where it is refused.
pub(crate) fn expand_print(input: TokenStream2) -> TokenStream2 {
    let (input, rt) = match (syn::parse2::<DeriveInput>(input), resolve_record()) {
        (Ok(input), Ok(rt)) => (input, rt),
        (Err(e), _) | (_, Err(e)) => return e.to_compile_error(),
    };
    print_impl(&input, &rt).unwrap_or_else(|e| {
        let (error, r) = (e.to_compile_error(), quote! { #rt });
        let (impl_generics, ty, where_clause) = print_header(&input, &rt);
        quote! {
            #error

            impl #impl_generics #r::Print for #ty #where_clause {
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

    /// Two variants with these patterns and fields, and how they are
    /// told apart, in a word.
    fn told(a: (&str, TokenStream2), b: (&str, TokenStream2)) -> String {
        let rt = quote! { ::parso::record };
        let of = |(pattern, fields): (&str, TokenStream2)| {
            let fields: syn::FieldsNamed = syn::parse2(quote! { { #fields } }).unwrap();
            let owner = Ident::new("V", Span::call_site());
            let pattern = LitStr::new(pattern, Span::call_site());
            record(quote! { E::V }, &owner, &Fields::Named(fields), &pattern).unwrap()
        };
        match told_apart(&of(a), &of(b), &rt, false) {
            Told::Apart => "apart".to_string(),
            Told::ApartIf(x, y, _) => format!("apart if {x} | {y}").replace(' ', ""),
            Told::Prefix(first_is_shorter, set) => format!("prefix {first_is_shorter} {set}").replace(' ', ""),
            Told::Same => "same".to_string(),
            Told::Unknown(why) => format!("unknown: {why}"),
        }
    }

    #[test]
    fn variants_are_told_apart_by_their_patterns() {
        let none = TokenStream2::new;
        // Literals that differ, at once or after what is the same.
        assert_eq!(told(("GET", none()), ("POST", none())), "apart");
        assert_eq!(told(("--- restart {n} ---", quote!(n: u32)), ("--- stop ---", none())), "apart");
        assert_eq!(told(("IN {x}", quote!(x: u8)), ("INFO {x}", quote!(x: u8))), "apart");
        // All of one the beginning of the other.
        assert_eq!(told(("INFO", none()), ("INFORM", none())), "prefixtrue::parso::record::ByteSet::single(82u8)");
        assert_eq!(told(("up {n}", quote!(n: u32)), ("up", none())), "prefixfalse::parso::record::SPACE");
        assert_eq!(told(("a b", none()), ("a b", none())), "same");
        // One type read in the same place, or text ended alike, reads the same bytes: on to what follows.
        assert_eq!(told(("{n} items", quote!(n: u32)), ("{n} bytes", quote!(n: u32))), "apart");
        assert_eq!(told(("{k} = {n}", quote!(k: &'a str, n: u32)), ("{k} : {n}", quote!(k: &'a str, n: u32))), "apart");
        assert_eq!(
            told(("{k}={n}", quote!(k: &'a str, n: u32)), ("{k}:{n}", quote!(k: &'a str, n: u32))),
            "unknown: `k` is text, and text can be anything"
        );
        // What only the types can say is asked of them.
        assert_eq!(
            told(("{n} x", quote!(n: u32)), ("{l} x", quote!(l: Level))),
            "apartif<u32as::parso::record::Scan>::FIRST|<Levelas::parso::record::Scan>::FIRST"
        );
        assert_eq!(
            told(("#{n}", quote!(n: u32)), ("#x{l}", quote!(l: Level))),
            "apartif<u32as::parso::record::Scan>::FIRST|::parso::record::ByteSet::single(120u8)"
        );
        // A word of text is the literal the other has there, and what follows decides.
        assert_eq!(told(("{t} x", quote!(t: &'a str)), ("- x", none())), "same");
        assert_eq!(told(("{t} x", quote!(t: &'a str)), ("- y", none())), "apart");
        assert_eq!(
            told(("{d} {t} {l} [", quote!(d: &'a str, t: &'a str, l: Level)), ("--- restart {n} ---", quote!(n: u32))),
            "apartif<Levelas::parso::record::Scan>::FIRST|<u32as::parso::record::Scan>::FIRST"
        );
        assert_eq!(told(("{t}: x", quote!(t: &'a str)), ("-: x", none())), "unknown: `t` is text, and text can be anything");
    }
}
