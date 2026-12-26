//! `#[derive(ReadDer)]` and `#[derive(WriteDer)]`, which `parso_der`
//! re-exports beside its format: depend on that crate and not on this.
//! `ReadDer` writes `Read<'_, Der>` and `At`, `WriteDer` `Write<Der>`.
//!
//! A struct is a `SEQUENCE` of its fields in the order written, named
//! or a tuple's. An enum is a `CHOICE`: each variant holds one value,
//! and the one read is the first whose value stands at the cursor.
//!
//! On a field or a variant, `#[der(explicit = 0)]` is `[0] EXPLICIT`, a tag
//! around the value, and `#[der(implicit = 0)]` is `[0] IMPLICIT`, a tag in
//! place of its own, which a choice and an `ANY` have not: an
//! `IMPLICIT` one of those is refused where the type is read
//! (`parso_der::OwnTag`). A field that is an `Option` is `OPTIONAL`, and a
//! tag on it is on the value it may hold.

use parso_derive::model::{self, echoed_params, option_inner, trait_lifetime, Fmt, OwnKey, Place, Value};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned as _;
use syn::{Data, DeriveInput, Fields};

/// The tag a field or a variant is under.
enum Tagged {
    Own,
    Explicit(u32),
    Implicit(u32),
}

/// DER's own keys: `#[der(explicit = 0)]`, `#[der(implicit = 0)]`, and
/// on a variant `#[der(oid = "1.2.840.113549.1.1.11")]`.
const OWN: &[OwnKey] = &[
    OwnKey { key: "explicit", places: &[Place::Field, Place::Variant], valued: true },
    OwnKey { key: "implicit", places: &[Place::Field, Place::Variant], valued: true },
    OwnKey { key: "oid", places: &[Place::Variant], valued: true },
];

/// What a field or a variant says beside its tag.
struct Marks {
    tagged: Tagged,
    /// `DEFAULT`: the value it has where it is absent, and is not written
    /// as (X.690 §11.5). `default` alone is `Default::default()`.
    default: Option<TokenStream2>,
    /// The object identifier a variant is chosen by, as its bytes.
    oid: Option<(Vec<u8>, String)>,
}

fn tagged(attrs: &[syn::Attribute], place: Place) -> syn::Result<Tagged> {
    marks(attrs, place).map(|m| m.tagged)
}

/// An object identifier's dotted text as its contents' bytes (X.690
/// §8.19), or why it is none.
fn oid_bytes(text: &str) -> Result<Vec<u8>, String> {
    let arcs: Vec<u64> = text
        .split('.')
        .map(|a| if a.is_empty() || (a.len() > 1 && a.starts_with('0')) { None } else { a.parse().ok() })
        .collect::<Option<_>>()
        .ok_or_else(|| format!("`{text}` is no object identifier: numbers with dots between"))?;
    let (first, second) = match arcs[..] {
        [first, second, ..] if first < 2 && second < 40 || first == 2 => (first, second),
        _ => return Err(format!("`{text}` is no object identifier: two numbers at least, the first 0, 1 or 2, and under 0 and 1 a second below 40")),
    };
    let lead = (first * 40).checked_add(second).ok_or_else(|| format!("`{text}`'s first two numbers are too large"))?;
    let mut bytes = Vec::new();
    for arc in std::iter::once(lead).chain(arcs[2..].iter().copied()) {
        let groups = (64 - arc.leading_zeros()).div_ceil(7).max(1);
        for group in (0..groups).rev() {
            let seven = (arc >> (7 * group)) as u8 & 0x7F;
            bytes.push(if group == 0 { seven } else { seven | 0x80 });
        }
    }
    Ok(bytes)
}

fn marks(attrs: &[syn::Attribute], place: Place) -> syn::Result<Marks> {
    let mut found = Tagged::Own;
    let mut default = None;
    let mut oid = None;
    for s in model::said(attrs, Fmt::Der, place, OWN)? {
        let explicit = match s.key.as_str() {
            "explicit" => true,
            "implicit" => false,
            "default" if place == Place::Field => {
                default = Some(match &s.value {
                    Value::Expr(e) => quote! { #e },
                    _ => quote! { ::core::default::Default::default() },
                });
                continue;
            }
            "oid" => {
                let text = match &s.value {
                    Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(t), .. })) => t.value(),
                    _ => return Err(syn::Error::new(s.span, "`oid` is the identifier's numbers, a string: `#[der(oid = \"1.2.840.113549.1.1.11\")]`")),
                };
                let bytes = oid_bytes(&text).map_err(|e| syn::Error::new(s.span, e))?;
                oid = Some((bytes, text));
                continue;
            }
            key => {
                return Err(syn::Error::new(s.span, format!("`{key}` is not read from DER: a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`")));
            }
        };
        if !matches!(found, Tagged::Own) {
            return Err(syn::Error::new(s.span, "one tag: `#[der(explicit = N)]` or `#[der(implicit = N)]`"));
        }
        let number = match &s.value {
            Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(n), .. })) => n.base10_parse::<u32>()?,
            Value::Expr(other) => return Err(syn::Error::new_spanned(other, "a tag's number, `#[der(explicit = 0)]`")),
            _ => return Err(syn::Error::new(s.span, "a tag's number, `#[der(explicit = 0)]`")),
        };
        found = if explicit { Tagged::Explicit(number) } else { Tagged::Implicit(number) };
    }
    Ok(Marks { tagged: found, default, oid })
}

/// The type a value of `ty` is read as, and what makes the value of it.
/// `step` is what an error read under it has put in front of its path.
fn read_of(ty: &syn::Type, tagged: &Tagged, step: TokenStream2) -> TokenStream2 {
    let (optional, inner) = option_inner(ty);
    let wrapped = |of: &syn::Type| match tagged {
        Tagged::Own => quote! { #of },
        Tagged::Explicit(n) => quote! { #KRATE::Explicit<#n, #of> },
        Tagged::Implicit(n) => quote_spanned! {of.span()=> #KRATE::Implicit<#n, #of> },
    };
    match (tagged, optional, inner) {
        (Tagged::Own, ..) => quote! { <#ty as #KRATE::Read<'_, #KRATE::Der>>::read(cur).map_err(|e| #step)? },
        (_, true, Some(inner)) => {
            let wrapped = wrapped(&inner);
            quote_spanned! {ty.span()=> <::core::option::Option<#wrapped> as #KRATE::Read<'_, #KRATE::Der>>::read(cur).map_err(|e| #step)?.map(|tagged| tagged.0) }
        }
        _ => {
            // Spanned at the type, where a tag it cannot take is said.
            let wrapped = wrapped(ty);
            quote_spanned! {ty.span()=> <#wrapped as #KRATE::Read<'_, #KRATE::Der>>::read(cur).map_err(|e| #step)?.0 }
        }
    }
}

/// Whether a value of `ty` under its tag stands at the cursor.
fn at_of(ty: &syn::Type, tagged: &Tagged) -> TokenStream2 {
    match tagged {
        Tagged::Own => quote! { <#ty as #KRATE::At>::at(cur) },
        Tagged::Explicit(n) | Tagged::Implicit(n) => quote! { cur.at(#KRATE::Tag::context(#n)) },
    }
}

/// `value`, a reference, written under its tag.
fn write_of(value: TokenStream2, ty: &syn::Type, tagged: &Tagged) -> TokenStream2 {
    let one = |value: TokenStream2| match tagged {
        Tagged::Own => quote! { #KRATE::Write::<#KRATE::Der>::write(#value, out)?; },
        Tagged::Explicit(n) => quote! {
            out.constructed(#KRATE::Tag::context(#n), |out| #KRATE::Write::<#KRATE::Der>::write(#value, out))?;
        },
        Tagged::Implicit(n) => quote! {
            out.implicit(#KRATE::Tag::context(#n));
            #KRATE::Write::<#KRATE::Der>::write(#value, out)?;
        },
    };
    match (tagged, option_inner(ty).0) {
        (Tagged::Explicit(_) | Tagged::Implicit(_), true) => {
            let held = one(quote! { held });
            quote! { if let ::core::option::Option::Some(held) = #value { #held } }
        }
        _ => one(value),
    }
}

fn expand_read(input: TokenStream2) -> TokenStream2 {
    let input: DeriveInput = match syn::parse2(input) {
        Ok(input) => input,
        Err(e) => return e.to_compile_error(),
    };
    let name = &input.ident;
    let said = name.to_string();
    let (at, body) = match &input.data {
        Data::Struct(data) => {
            let mut reads = Vec::new();
            let mut names = Vec::new();
            let mut tags: Vec<(bool, String, &syn::Type)> = Vec::new();
            for (place, field) in data.fields.iter().enumerate() {
                let Marks { tagged, default, .. } = match marks(&field.attrs, Place::Field) {
                    Ok(m) => m,
                    Err(e) => return e.to_compile_error(),
                };
                let (optional, inner) = option_inner(&field.ty);
                tags.push((optional || default.is_some(), tag_of(inner.as_ref().unwrap_or(&field.ty), &tagged), &field.ty));
                if optional && default.is_some() {
                    return syn::Error::new_spanned(
                        &field.ty,
                        "an `Option` is OPTIONAL, absent as `None`; a DEFAULT goes on a field of the value's own type",
                    )
                    .to_compile_error();
                }
                if optional
                    && matches!(tagged, Tagged::Own)
                    && place + 1 < data.fields.len()
                    && inner.as_ref().is_some_and(is_any)
                {
                    return syn::Error::new_spanned(
                        &field.ty,
                        "an optional ANY takes whatever value comes next: it is the last field, \
                         or under a tag, `#[der(explicit = N)]`",
                    )
                    .to_compile_error();
                }
                let held = format_ident!("__f{place}");
                let step = match &field.ident {
                    Some(ident) => {
                        let name = ident.to_string();
                        let name = name.strip_prefix("r#").unwrap_or(&name).to_string();
                        quote! { e.in_field(#name) }
                    }
                    None => quote! { e.in_index(#place) },
                };
                let read = read_of(&field.ty, &tagged, step.clone());
                match default {
                    None => reads.push(quote! { let #held = #read; }),
                    Some(default) => {
                        // Absent, it is the default; written, it is not it
                        // (X.690 §11.5), which DER leaves out.
                        let (ty, at) = (&field.ty, at_of(&field.ty, &tagged));
                        reads.push(quote! {
                            let #held: #ty = if #at {
                                let __at = cur.pos();
                                let __v: #ty = #read;
                                if __v == #default {
                                    let e = #KRATE::__private::written_default(__at);
                                    return ::core::result::Result::Err(#step);
                                }
                                __v
                            } else {
                                #default
                            };
                        });
                    }
                }
                names.push(match &field.ident {
                    Some(ident) => quote! { #ident: #held },
                    None => quote! { #held },
                });
            }
            // X.680: the tags of each run of OPTIONAL or DEFAULT fields
            // and of the field after it are distinct, or a value is read
            // as the wrong field's.
            for (i, (absent, tag, _)) in tags.iter().enumerate() {
                let after = tags[i + 1..].iter().position(|t| !t.0).map_or(tags.len(), |k| i + 2 + k);
                if let Some((_, _, ty)) = tags[i + 1..after].iter().find(|t| *absent && t.1 == *tag) {
                    return syn::Error::new_spanned(
                        ty,
                        format!("an OPTIONAL or DEFAULT field before this one is under the same tag, {tag}, and would read this one's value: put one of them under a tag of its own, `#[der(explicit = N)]`"),
                    )
                    .to_compile_error();
                }
            }
            let made = match &data.fields {
                Fields::Named(_) => quote! { #name { #(#names),* } },
                Fields::Unnamed(_) => quote! { #name(#(#names),*) },
                Fields::Unit => quote! { #name },
            };
            (
                quote! { cur.at(#KRATE::Tag::SEQUENCE) },
                quote! {
                    cur.begin(#KRATE::Tag::SEQUENCE)?;
                    #(#reads)*
                    cur.end()?;
                    ::core::result::Result::Ok(#made)
                },
            )
        }
        Data::Enum(data) if by_oid(data) => match oid_read(name, data) {
            Ok(read) => (quote! { cur.at(#KRATE::Tag::SEQUENCE) }, read),
            Err(e) => return e.to_compile_error(),
        },
        Data::Enum(data) => {
            let mut ats = Vec::new();
            let mut arms = Vec::new();
            let mut tags = Vec::new();
            for (place, variant) in data.variants.iter().enumerate() {
                let (ty, tagged) = match held_by(variant) {
                    Ok(held) => held,
                    Err(e) => return e.to_compile_error(),
                };
                let tag = tag_of(ty, &tagged);
                if tags.contains(&tag) {
                    return syn::Error::new_spanned(
                        ty,
                        format!("a variant before this one is under the same tag, {tag}, and would read this one's value: a CHOICE's tags are distinct, so put one under a tag of its own, `#[der(explicit = N)]`"),
                    )
                    .to_compile_error();
                }
                tags.push(tag);
                if matches!(tagged, Tagged::Own) && place + 1 < data.variants.len() && is_any(ty) {
                    return syn::Error::new_spanned(
                        ty,
                        "an ANY is whatever value stands here, and no variant after it would \
                         be read: it is the last variant, or under a tag, `#[der(explicit = N)]`",
                    )
                    .to_compile_error();
                }
                let (ident, at, read) = (&variant.ident, at_of(ty, &tagged), read_of(ty, &tagged, quote! { e }));
                arms.push(quote! {
                    if #at {
                        return ::core::result::Result::Ok(#name::#ident(#read));
                    }
                });
                ats.push(at);
            }
            (
                quote! { false #(|| #ats)* },
                quote! {
                    #(#arms)*
                    ::core::result::Result::Err(cur.refuse(::core::concat!("`", #said, "`")))
                },
            )
        }
        Data::Union(_) => return syn::Error::new_spanned(name, "a union is no value").to_compile_error(),
    };
    let life = trait_lifetime(&input.generics);
    let echoed = echoed_params(&input.generics);
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    // A struct is a SEQUENCE, under a tag an IMPLICIT one may replace, and
    // so is a choice by an identifier; a choice of values has none.
    let own_tag = match &input.data {
        Data::Struct(_) => true,
        Data::Enum(e) => by_oid(e),
        Data::Union(_) => false,
    }
        .then(|| quote! { impl #impl_generics #KRATE::OwnTag for #name #ty_generics #where_clause {} });
    quote! {
        const _: () = {
            impl<#life #(, #echoed)*> #KRATE::Read<#life, #KRATE::Der> for #name #ty_generics #where_clause {
                fn read(cur: &mut #KRATE::Reader<#life>) -> ::core::result::Result<Self, #KRATE::Error> {
                    #body
                }
            }

            impl<#life #(, #echoed)*> #KRATE::At<#life> for #name #ty_generics #where_clause {
                fn at(cur: &#KRATE::Reader<#life>) -> bool {
                    #at
                }
            }

            #own_tag
        };
    }
}

/// The tag a value of `ty` is under, as far as its spelling says: a
/// context tag's number, the universal tag of a Rust type the crate
/// reads as one, else the type's spelling, which two fields share only
/// where they are one type.
fn tag_of(ty: &syn::Type, tagged: &Tagged) -> String {
    let own = match tagged {
        Tagged::Explicit(n) | Tagged::Implicit(n) => return format!("[{n}]"),
        Tagged::Own => quote! { #ty }.to_string().replace(' ', ""),
    };
    match own.as_str() {
        "i8" | "i16" | "i32" | "i64" | "i128" | "u8" | "u16" | "u32" | "u64" | "u128" | "isize" | "usize" => "INTEGER".into(),
        "bool" => "BOOLEAN".into(),
        s if s == "String" || s.starts_with('&') && s.ends_with("str") || s.starts_with("Cow<") && s.ends_with(",str>") => "a string's".into(),
        _ => format!("`{own}`'s"),
    }
}

/// Whether `ty` is one of the crate's types of any value, `Raw` or
/// `Value`, by its name: what an `Option` of, or a choice's variant
/// before others, would read whatever comes next.
fn is_any(ty: &syn::Type) -> bool {
    matches!(ty, syn::Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Raw" || s.ident == "Value"))
}

/// The one type a variant holds, and its tag.
fn held_by(variant: &syn::Variant) -> syn::Result<(&syn::Type, Tagged)> {
    match &variant.fields {
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
            Ok((&fields.unnamed[0].ty, tagged(&variant.attrs, Place::Variant)?))
        }
        _ => Err(syn::Error::new_spanned(variant, "a choice's variant holds one value: `Name(Type)`")),
    }
}

/// Whether an enum is a choice by an object identifier: a variant of it
/// says `oid`, whatever it says there, so that an identifier that is
/// none is refused as such and not as a variant of another choice.
fn by_oid(data: &syn::DataEnum) -> bool {
    data.variants.iter().any(|v| model::said(&v.attrs, Fmt::Der, Place::Variant, OWN).is_ok_and(|said| said.iter().any(|s| s.key == "oid")))
}

/// A variant of a choice by an identifier: its identifier's bytes, or
/// none for the last, which holds the identifier and the rest; and what
/// it holds after the identifier, if anything.
struct ByOid<'a> {
    ident: &'a syn::Ident,
    oid: Option<(Vec<u8>, String)>,
    rest: Option<&'a syn::Type>,
}

/// The variants of a choice by an identifier, held to its shapes: each
/// says `oid` and holds nothing (no parameters) or one value (the
/// parameters, `Option<T>` where they may be absent); the last may say
/// none and hold the identifier and the rest, `Other(Oid<'a>, Option<Raw<'a>>)`.
fn by_oid_variants(data: &syn::DataEnum) -> syn::Result<Vec<ByOid<'_>>> {
    let n = data.variants.len();
    let mut out: Vec<ByOid<'_>> = Vec::new();
    for (place, v) in data.variants.iter().enumerate() {
        let m = marks(&v.attrs, Place::Variant)?;
        if !matches!(m.tagged, Tagged::Own) {
            return Err(syn::Error::new_spanned(v, "a choice by an object identifier is a SEQUENCE of it and what follows; its variants take no tag"));
        }
        let fields: Vec<&syn::Type> = v.fields.iter().map(|f| &f.ty).collect();
        match (&m.oid, fields.len(), matches!(v.fields, Fields::Named(_))) {
            (_, _, true) => return Err(syn::Error::new_spanned(v, "a variant holds the parameters, `Name(Type)`, or nothing")),
            (Some(_), 0 | 1, _) => {}
            (Some(_), _, _) => return Err(syn::Error::new_spanned(v, "a variant chosen by its `oid` holds the parameters, one value, or nothing")),
            (None, 2, _) if place + 1 == n => {}
            (None, ..) => {
                return Err(syn::Error::new_spanned(
                    v,
                    "in a choice by an object identifier every variant says its `oid`, but the last, which may hold any other: `Other(Oid<'a>, Option<Raw<'a>>)`",
                ))
            }
        }
        if let Some((bytes, text)) = &m.oid
            && let Some(twice) = out.iter().find(|o| o.oid.as_ref().is_some_and(|(b, _)| b == bytes))
        {
            return Err(syn::Error::new_spanned(v, format!("`{text}` chooses `{}` already", twice.ident)));
        }
        out.push(ByOid { ident: &v.ident, oid: m.oid, rest: match fields.len() { 1 => Some(fields[0]), 2 => Some(fields[1]), _ => None } });
    }
    Ok(out)
}

/// A choice by an identifier read: the SEQUENCE, the identifier, the
/// variant whose `oid` it is and what it holds, and the end.
fn oid_read(name: &syn::Ident, data: &syn::DataEnum) -> syn::Result<TokenStream2> {
    let vs = by_oid_variants(data)?;
    let mut arms = Vec::new();
    let mut other = None;
    for v in &vs {
        let ident = v.ident;
        match (&v.oid, v.rest) {
            (Some((bytes, _)), None) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                arms.push(quote! { #bytes => #name::#ident, });
            }
            (Some((bytes, text)), Some(ty)) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                arms.push(quote! {
                    #bytes => #name::#ident(<#ty as #KRATE::Read<'_, #KRATE::Der>>::read(cur).map_err(|e| e.in_field(#text))?),
                });
            }
            (None, Some(ty)) => {
                other = Some(quote! {
                    _ => #name::#ident(__oid, <#ty as #KRATE::Read<'_, #KRATE::Der>>::read(cur).map_err(|e| e.in_field("parameters"))?),
                });
            }
            (None, None) => unreachable!("held to its shapes"),
        }
    }
    let other = other.unwrap_or_else(|| quote! {
        _ => return ::core::result::Result::Err(#KRATE::__private::unknown_oid(__at, &__oid)),
    });
    Ok(quote! {
        cur.begin(#KRATE::Tag::SEQUENCE)?;
        let __at = cur.pos();
        let __oid = <#KRATE::Oid<'_> as #KRATE::Read<'_, #KRATE::Der>>::read(cur)?;
        let __v = match __oid.as_bytes() {
            #(#arms)*
            #other
        };
        cur.end()?;
        ::core::result::Result::Ok(__v)
    })
}

/// A choice by an identifier written: a SEQUENCE of the variant's
/// identifier and what it holds.
fn oid_write(name: &syn::Ident, data: &syn::DataEnum) -> syn::Result<TokenStream2> {
    let vs = by_oid_variants(data)?;
    let arms = vs.iter().map(|v| {
        let ident = v.ident;
        match (&v.oid, v.rest) {
            (Some((bytes, _)), None) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                quote! { #name::#ident => out.primitive(#KRATE::Tag::OBJECT_IDENTIFIER, #bytes), }
            }
            (Some((bytes, _)), Some(_)) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                quote! {
                    #name::#ident(held) => {
                        out.primitive(#KRATE::Tag::OBJECT_IDENTIFIER, #bytes)?;
                        #KRATE::Write::<#KRATE::Der>::write(held, out)
                    }
                }
            }
            (None, _) => quote! {
                #name::#ident(oid, held) => {
                    #KRATE::Write::<#KRATE::Der>::write(oid, out)?;
                    #KRATE::Write::<#KRATE::Der>::write(held, out)
                }
            },
        }
    });
    Ok(quote! {
        out.constructed(#KRATE::Tag::SEQUENCE, |out| match self {
            #(#arms)*
        })
    })
}

fn expand_write(input: TokenStream2) -> TokenStream2 {
    let input: DeriveInput = match syn::parse2(input) {
        Ok(input) => input,
        Err(e) => return e.to_compile_error(),
    };
    let name = &input.ident;
    let body = match &input.data {
        Data::Struct(data) => {
            let mut writes = Vec::new();
            for (place, field) in data.fields.iter().enumerate() {
                let Marks { tagged, default, .. } = match marks(&field.attrs, Place::Field) {
                    Ok(m) => m,
                    Err(e) => return e.to_compile_error(),
                };
                let value = match &field.ident {
                    Some(ident) => quote! { &self.#ident },
                    None => {
                        let index = syn::Index::from(place);
                        quote! { &self.#index }
                    }
                };
                let write = write_of(value.clone(), &field.ty, &tagged);
                writes.push(match default {
                    None => write,
                    Some(default) => {
                        let ty = &field.ty;
                        quote! {
                            if *#value != { let __d: #ty = #default; __d } {
                                #write
                            }
                        }
                    }
                });
            }
            quote! {
                out.constructed(#KRATE::Tag::SEQUENCE, |out| {
                    #(#writes)*
                    ::core::result::Result::Ok(())
                })
            }
        }
        Data::Enum(data) if by_oid(data) => match oid_write(name, data) {
            Ok(write) => write,
            Err(e) => return e.to_compile_error(),
        },
        Data::Enum(data) => {
            let mut arms = Vec::new();
            for (place, variant) in data.variants.iter().enumerate() {
                let (ty, tagged) = match held_by(variant) {
                    Ok(held) => held,
                    Err(e) => return e.to_compile_error(),
                };
                if matches!(tagged, Tagged::Own) && place + 1 < data.variants.len() && is_any(ty) {
                    return syn::Error::new_spanned(
                        ty,
                        "an ANY is whatever value stands here, and no variant after it would \
                         be read: it is the last variant, or under a tag, `#[der(explicit = N)]`",
                    )
                    .to_compile_error();
                }
                let (ident, write) = (&variant.ident, write_of(quote! { held }, ty, &tagged));
                arms.push(quote! { #name::#ident(held) => { #write } });
            }
            quote! {
                match self {
                    #(#arms)*
                }
                ::core::result::Result::Ok(())
            }
        }
        Data::Union(_) => return syn::Error::new_spanned(name, "a union is no value").to_compile_error(),
    };
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        const _: () = {
            impl #impl_generics #KRATE::Write<#KRATE::Der> for #name #ty_generics #where_clause {
                fn write(&self, out: &mut #KRATE::Writer) -> ::core::result::Result<(), #KRATE::Error> {
                    #body
                }
            }
        };
    }
}

fn read_stand_in(input: &DeriveInput) -> TokenStream2 {
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl<'__parso_i, #params> #KRATE::Read<'__parso_i, #KRATE::Der> for #name #ty_generics #where_clause {
            fn read(_: &mut #KRATE::Reader<'__parso_i>) -> ::core::result::Result<Self, #KRATE::Error> {
                ::core::unimplemented!()
            }
        }

        impl<'__parso_i, #params> #KRATE::At<'__parso_i> for #name #ty_generics #where_clause {
            fn at(_: &#KRATE::Reader<'__parso_i>) -> bool {
                ::core::unimplemented!()
            }
        }
    }
}

fn write_stand_in(input: &DeriveInput) -> TokenStream2 {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #KRATE::Write<#KRATE::Der> for #name #ty_generics #where_clause {
            fn write(&self, _: &mut #KRATE::Writer) -> ::core::result::Result<(), #KRATE::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

/// Where emitted code finds `parso_der`: by its name where the user
/// depends on it, as `parso::der` through the facade otherwise.
#[derive(Clone, Copy)]
struct Krate;

impl quote::ToTokens for Krate {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        tokens.extend(parso_derive::runtime("parso-der", "der"));
    }
}

const KRATE: Krate = Krate;


/// `#[derive(ReadDer)]`: a struct from a `SEQUENCE` of its fields in
/// order, an enum from the one of its variants that stands there.
#[proc_macro_derive(ReadDer, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_der(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_read, read_stand_in).into()
}

/// `#[derive(WriteDer)]`: a struct as a `SEQUENCE` of its fields in
/// order, an enum as the value its variant holds.
#[proc_macro_derive(WriteDer, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_der(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_write, write_stand_in).into()
}
