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

/// DER's own keys: `#[der(explicit = 0)]` and `#[der(implicit = 0)]`.
const OWN: &[OwnKey] = &[
    OwnKey { key: "explicit", places: &[Place::Field, Place::Variant], valued: true },
    OwnKey { key: "implicit", places: &[Place::Field, Place::Variant], valued: true },
];

fn tagged(attrs: &[syn::Attribute], place: Place) -> syn::Result<Tagged> {
    let mut found = Tagged::Own;
    for s in model::said(attrs, Fmt::Der, place, OWN)? {
        let explicit = match s.key.as_str() {
            "explicit" => true,
            "implicit" => false,
            key => {
                return Err(syn::Error::new(s.span, format!("`{key}` is not read from DER: a field is under its own tag, `explicit = n` or `implicit = n`")));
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
    Ok(found)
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
            for (place, field) in data.fields.iter().enumerate() {
                let tagged = match tagged(&field.attrs, Place::Field) {
                    Ok(tagged) => tagged,
                    Err(e) => return e.to_compile_error(),
                };
                let (optional, inner) = option_inner(&field.ty);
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
                let read = read_of(&field.ty, &tagged, step);
                reads.push(quote! { let #held = #read; });
                names.push(match &field.ident {
                    Some(ident) => quote! { #ident: #held },
                    None => quote! { #held },
                });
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
        Data::Enum(data) => {
            let mut ats = Vec::new();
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
    // A struct is a SEQUENCE, under a tag an IMPLICIT one may replace; a
    // choice has none.
    let own_tag = matches!(input.data, Data::Struct(_))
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
                let tagged = match tagged(&field.attrs, Place::Field) {
                    Ok(tagged) => tagged,
                    Err(e) => return e.to_compile_error(),
                };
                let value = match &field.ident {
                    Some(ident) => quote! { &self.#ident },
                    None => {
                        let index = syn::Index::from(place);
                        quote! { &self.#index }
                    }
                };
                writes.push(write_of(value, &field.ty, &tagged));
            }
            quote! {
                out.constructed(#KRATE::Tag::SEQUENCE, |out| {
                    #(#writes)*
                    ::core::result::Result::Ok(())
                })
            }
        }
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
