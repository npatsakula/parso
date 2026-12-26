//! `#[derive(WriteXml)]`: the twin of `#[derive(ReadXml)]`, reading the
//! same attributes, so that what it writes the read derive reads back.
//!
//! A struct is an element of its place's name: `#[xml(attr)]` fields its
//! attributes in their order (an `Option` one left out where `None`), its
//! `#[xml(text)]` field its text, every other field a child element of the
//! field's name or its `name`, written by `WriteXml` (a `Vec` a child
//! each, an `Option` none where `None`). An enum is the element of its
//! variant's name, `Variant(T)` written as `T` and a unit variant empty.

use crate::read::{container, marks};
use parso_derive::model::Place;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Fields};

pub fn expand(input: TokenStream2) -> TokenStream2 {
    match syn::parse2::<DeriveInput>(input) {
        Ok(input) => expand_input(&input).unwrap_or_else(|e| e.to_compile_error()),
        Err(e) => e.to_compile_error(),
    }
}

pub(crate) fn expand_input(input: &DeriveInput) -> syn::Result<TokenStream2> {
    // `deny_unknown` is the read derive's; nothing to the writer, but read
    // all the same.
    let c = container(&input.attrs)?;
    let name = &input.ident;
    // The element in its namespace: the start tag says it, `xmlns`, where
    // the element it is in has another default.
    let ns = match &c.ns {
        Some(uri) => quote! { out.next_in(#uri); },
        None => quote! {},
    };

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let body = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => write_struct(&f.named, &ns)?,
            _ => return Err(syn::Error::new(name.span(), "WriteXml derives on structs with named fields")),
        },
        Data::Enum(e) => write_enum(name, e, &ns)?,
        Data::Union(_) => return Err(syn::Error::new(name.span(), "WriteXml derives on structs and enums")),
    };
    Ok(quote! {
        impl #impl_generics ::parso_xml::WriteXml for #name #ty_generics #where_clause {
            fn write(&self, tag: &str, out: &mut ::parso_xml::Writer) -> ::core::result::Result<(), ::parso_xml::Error> {
                #body
            }
        }
    })
}

fn write_struct(fields: &syn::punctuated::Punctuated<syn::Field, syn::Token![,]>, ns: &TokenStream2) -> syn::Result<TokenStream2> {
    let mut attrs = Vec::new();
    let mut children = Vec::new();
    let mut text = None;
    for f in fields {
        let m = marks(&f.attrs, Place::Field)?;
        let field = f.ident.clone().expect("named fields have idents");
        let own = syn::ext::IdentExt::unraw(&field).to_string();
        if m.attr && m.text {
            return Err(syn::Error::new(field.span(), "a field is an attribute or the text, not both"));
        }
        if m.attr {
            let n = m.tag.unwrap_or(own);
            attrs.push(match crate::read::inside(&f.ty, "Option") {
                Some(_) => quote! {
                    if let ::core::option::Option::Some(v) = &self.#field {
                        out.attr(#n, &::parso_xml::WriteValue::value_text(v))?;
                    }
                },
                None => quote! { out.attr(#n, &::parso_xml::WriteValue::value_text(&self.#field))?; },
            });
        } else if m.text {
            if text.is_some() {
                return Err(syn::Error::new(field.span(), "an element has one text, so one `#[xml(text)]` field"));
            }
            if m.tag.is_some() {
                return Err(syn::Error::new(field.span(), "`#[xml(text)]` is the element's own text and has no name"));
            }
            text = Some(quote! { out.text(&::parso_xml::WriteValue::value_text(&self.#field))?; });
        } else {
            let n = m.tag.unwrap_or(own);
            children.push(quote! { ::parso_xml::WriteXml::write(&self.#field, #n, out)?; });
        }
    }
    Ok(quote! {
        #ns
        out.start(tag)?;
        #( #attrs )*
        #text
        #( #children )*
        out.end(tag)
    })
}

fn write_enum(name: &syn::Ident, data: &syn::DataEnum, ns: &TokenStream2) -> syn::Result<TokenStream2> {
    let mut arms = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for v in &data.variants {
        let m = marks(&v.attrs, Place::Variant)?;
        if m.attr || m.text {
            return Err(syn::Error::new(v.ident.span(), "a variant is an element; `#[xml(attr)]` and `#[xml(text)]` go on a struct's fields"));
        }
        let own = syn::ext::IdentExt::unraw(&v.ident).to_string();
        let mut chars = own.chars();
        let lowered: String = match chars.next() {
            Some(c) => c.to_lowercase().chain(chars).collect(),
            None => own.clone(),
        };
        let tag = m.tag.unwrap_or(lowered);
        if tags.contains(&tag) {
            return Err(syn::Error::new(v.ident.span(), format!("two variants read the element `{tag}`")));
        }
        tags.push(tag.clone());
        let ident = &v.ident;
        arms.push(match &v.fields {
            Fields::Unit => quote! {
                #name::#ident => {
                    #ns
                    out.start(#tag)?;
                    out.end(#tag)
                }
            },
            Fields::Unnamed(f) if f.unnamed.len() == 1 => quote! {
                #name::#ident(v) => {
                    #ns
                    ::parso_xml::WriteXml::write(v, #tag, out)
                }
            },
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one",
                ));
            }
        });
    }
    if arms.is_empty() {
        return Err(syn::Error::new(name.span(), "an enum with no variants reads no element"));
    }
    Ok(quote! {
        let _ = tag;
        match self {
            #( #arms )*
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(src: &str) -> Result<String, String> {
        let input: DeriveInput = syn::parse_str(src).expect("the test's own source parses");
        expand_input(&input).map(|t| t.to_string()).map_err(|e| e.to_string())
    }

    /// What the write derive won't write, said as the read derive says it.
    #[test]
    fn refusals_by_name() {
        for (src, why) in [
            ("struct A(u8);", "WriteXml derives on structs with named fields"),
            ("union A { a: u8 }", "WriteXml derives on structs and enums"),
            ("struct A { #[xml(attr, text)] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[xml(text)] a: String, #[xml(text)] b: String }", "an element has one text, so one `#[xml(text)]` field"),
            ("struct A { #[parso(flatten)] a: String }", "`flatten` is not read from XML: a field is named, an attribute or the text"),
            ("enum A {}", "an enum with no variants reads no element"),
            ("enum A { Bc(u8), #[parso(name = \"bc\")] D }", "two variants read the element `bc`"),
        ] {
            assert_eq!(expand(src).expect_err(src), why, "{src}");
        }
    }

    /// An attribute that may be missing is left out, a child is written
    /// under its name, and a struct with lifetimes keeps them.
    #[test]
    fn emitted_shapes() {
        let s = expand("struct A<'a> { #[xml(attr)] a: Option<u8>, #[xml(attr)] #[parso(name = \"x:b\")] b: &'a str, c: Vec<B> }").unwrap();
        for part in [
            "impl < 'a > :: parso_xml :: WriteXml for A < 'a >",
            "if let :: core :: option :: Option :: Some (v) = & self . a",
            "out . attr (\"x:b\" ,",
            ":: parso_xml :: WriteXml :: write (& self . c , \"c\" , out) ?",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
        }
    }
}
