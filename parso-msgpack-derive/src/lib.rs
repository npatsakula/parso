//! `#[derive(ReadMsgpack)]` and `#[derive(WriteMsgpack)]`, which
//! `parso_msgpack` re-exports beside its format: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is MessagePack's name, and
//! `ext = N` on a newtype of bytes, an extension of type `N` whose data
//! they are.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;

fn format() -> Format {
    Format { krate: parso_derive::runtime("parso-msgpack", "msgpack"), name: "Msgpack", fmt: parso_derive::model::Fmt::Msgpack }
}

/// `#[derive(ReadMsgpack)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `rmp-serde` writes one
/// (attribute syntax in `parso_derive::record`); a newtype of bytes under
/// `#[msgpack(ext = N)]` from an extension of type `N`.
#[proc_macro_derive(ReadMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_msgpack(input: TokenStream) -> TokenStream {
    match ext(input.clone().into()) {
        Ok(Some((kind, input))) => ext_read(&input, kind).into(),
        Ok(None) => record::derive_read(input.into(), &format()).into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[derive(WriteMsgpack)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them; a newtype of bytes under
/// `#[msgpack(ext = N)]` as an extension of type `N`.
#[proc_macro_derive(WriteMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_msgpack(input: TokenStream) -> TokenStream {
    match ext(input.clone().into()) {
        Ok(Some((kind, input))) => ext_write(&input, kind).into(),
        Ok(None) => record::derive_write(input.into(), &format()).into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// The type of `ext = N` in `#[parso(…)]` or `#[msgpack(…)]`, where it
/// is said: alone there, on a struct of one unnamed field.
fn ext(input: TokenStream2) -> syn::Result<Option<(i8, syn::DeriveInput)>> {
    let input: syn::DeriveInput = syn::parse2(input)?;
    let mut kind = None;
    for a in &input.attrs {
        if !(a.path().is_ident("parso") || a.path().is_ident("msgpack")) {
            continue;
        }
        let syn::Meta::List(list) = &a.meta else { continue };
        let mut found = None;
        let mut others = false;
        let mut bad = None;
        let _ = list.parse_nested_meta(|m| {
            if m.path.is_ident("ext") {
                // An error here is the derive's; one of another key is the
                // record derive's to say, so the walk is not stopped by it.
                let e: syn::Expr = match m.value().and_then(|v| v.parse()) {
                    Ok(e) => e,
                    Err(e) => {
                        bad = Some(e);
                        return Ok(());
                    }
                };
                let (neg, lit) = match &e {
                    syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(l), .. }) => (false, l.clone()),
                    syn::Expr::Unary(syn::ExprUnary { op: syn::UnOp::Neg(_), expr, .. }) => match &**expr {
                        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(l), .. }) => (true, l.clone()),
                        _ => {
                            bad = Some(syn::Error::new(e.span(), "`ext` is a number, -128 to 127"));
                            return Ok(());
                        }
                    },
                    _ => {
                        bad = Some(syn::Error::new(e.span(), "`ext` is a number, -128 to 127"));
                        return Ok(());
                    }
                };
                found = Some((neg, lit));
            } else {
                others = true;
                if m.input.peek(syn::Token![=]) {
                    let _: syn::Expr = m.value()?.parse()?;
                } else if m.input.peek(syn::token::Paren) {
                    let _content;
                    syn::parenthesized!(_content in m.input);
                }
            }
            Ok(())
        });
        if let Some(e) = bad {
            return Err(e);
        }
        if let Some((neg, lit)) = found {
            if others {
                return Err(syn::Error::new(lit.span(), "`ext = N` is said alone: the type is an extension's data and nothing else"));
            }
            let n: i16 = lit.base10_parse().map_err(|_| syn::Error::new(lit.span(), "`ext` is a number, -128 to 127"))?;
            let n = i8::try_from(if neg { -n } else { n }).map_err(|_| syn::Error::new(lit.span(), "`ext` is a number, -128 to 127"))?;
            kind = Some(n);
        }
    }
    let Some(kind) = kind else { return Ok(None) };
    match &input.data {
        syn::Data::Struct(s) if matches!(&s.fields, syn::Fields::Unnamed(f) if f.unnamed.len() == 1) => Ok(Some((kind, input))),
        _ => Err(syn::Error::new(input.ident.span(), "`ext = N` is said of a struct of one unnamed field, its bytes: `struct Point(Vec<u8>)`")),
    }
}

fn field_type(input: &syn::DeriveInput) -> &syn::Type {
    match &input.data {
        syn::Data::Struct(s) => &s.fields.iter().next().expect("one field").ty,
        _ => unreachable!("checked"),
    }
}

fn ext_read(input: &syn::DeriveInput, kind: i8) -> TokenStream2 {
    let krate = format().krate;
    let name = &input.ident;
    let ty = field_type(input);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    // The type's own lifetime is the input's, where it has one.
    let lifetimes: Vec<_> = input.generics.lifetimes().collect();
    let (life, extra) = match lifetimes.as_slice() {
        [one] => (one.lifetime.clone(), None),
        _ => {
            let l = syn::Lifetime::new("'__i", proc_macro2::Span::call_site());
            (l.clone(), Some(l))
        }
    };
    let params = input.generics.params.iter();
    let extra = extra.into_iter();
    let mut preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    preds.push(quote! { #ty: #krate::__private::FromBytes<#life> });
    quote! {
        impl<#(#extra,)* #(#params),*> #krate::Read<#life, #krate::Msgpack> for #name #ty_generics where #(#preds),* {
            fn read(cur: &mut #krate::Reader<#life>) -> ::core::result::Result<Self, #krate::Error> {
                #krate::__private::read_ext::<#ty>(cur, #kind).map(#name)
            }
        }
    }
}

fn ext_write(input: &syn::DeriveInput, kind: i8) -> TokenStream2 {
    let krate = format().krate;
    let name = &input.ident;
    let ty = field_type(input);
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    preds.push(quote! { #ty: #krate::__private::ToBytes });
    quote! {
        impl #impl_generics #krate::Write<#krate::Msgpack> for #name #ty_generics where #(#preds),* {
            fn write(&self, out: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), #krate::Error> {
                #krate::__private::write_ext(out, #kind, #krate::__private::ToBytes::to_bytes(&self.0))
            }
        }
    }
}
