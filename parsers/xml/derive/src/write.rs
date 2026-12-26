//! `#[derive(WriteXml)]`: the twin of `#[derive(ReadXml)]`, reading the
//! same attributes, so that what it writes the read derive reads back.
//!
//! A struct is an element of its place's name: `#[xml(attr)]` fields its
//! attributes in their order (an `Option` one left out where `None`), its
//! `#[xml(text)]` field its text, every other field a child element of the
//! field's name or its `name`, written by `WriteXml` (a `Vec` a child
//! each, an `Option` none where `None`). An enum is the element of its
//! variant's name, `Variant(T)` written as `T` and a unit variant empty.

use crate::read::{Container, Role, container, role, variant_tag};
use parso_derive::model::{self, Body, Direction, Shape, inside};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::DeriveInput;

pub fn expand(input: TokenStream2) -> TokenStream2 {
    match syn::parse2::<DeriveInput>(input) {
        Ok(input) => match container(&input, Direction::Write) {
            // The crate the emitted code names: the type's own
            // `#[xml(crate = path)]` where it says one, `parso-xml` or
            // the facade's `xml` otherwise (`Container::krate`, one
            // resolver).
            Ok(c) => {
                let krate = c.model.krate("parso-xml", "xml");
                expand_input(&krate, &input).unwrap_or_else(|e| e.to_compile_error())
            }
            Err(e) => e.to_compile_error(),
        },
        Err(e) => e.to_compile_error(),
    }
}

pub(crate) fn expand_input(krate: &TokenStream2, input: &DeriveInput) -> syn::Result<TokenStream2> {
    // `deny_unknown` is the read derive's; nothing to the writer, but read
    // all the same.
    let c = container(input, Direction::Write)?;
    let name = &input.ident;
    // The element in its namespace: the start tag says it, `xmlns`, where
    // the element it is in has another default.
    let ns = match &c.ns {
        Some(uri) => quote! { out.next_in(#uri); },
        None => quote! {},
    };

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let body = match &c.model.body {
        Body::Struct { shape: Shape::Named(f), .. } => write_struct(krate, f, &ns)?,
        Body::Struct { .. } => {
            return Err(syn::Error::new(
                name.span(),
                "WriteXml derives on structs with named fields",
            ));
        }
        Body::Enum { vars, .. } => write_enum(krate, &c, vars, &ns)?,
    };
    Ok(quote! {
        impl #impl_generics #krate::WriteXml for #name #ty_generics #where_clause {
            fn write(&self, tag: &str, out: &mut #krate::Writer) -> ::core::result::Result<(), #krate::Error> {
                #body
            }
        }
    })
}

fn write_struct(
    krate: &TokenStream2,
    fields: &[model::Field],
    ns: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let mut attrs = Vec::new();
    let mut children = Vec::new();
    let mut text = None;
    let mut names: Vec<&str> = Vec::new();
    for f in fields {
        let (field, n) = (&f.ident, &f.name);
        match role(f, text.is_some())? {
            // Written twice, an attribute is no XML.
            Role::Attr if names.contains(&n.as_str()) => {
                return Err(syn::Error::new(field.span(), format!("two fields read the attribute `{n}`")));
            }
            Role::Attr => {
                names.push(n);
                attrs.push(match inside(&f.ty, "Option") {
                    Some(_) => quote! {
                        if let ::core::option::Option::Some(v) = &self.#field {
                            out.attr(#n, &#krate::WriteValue::value_text(v))?;
                        }
                    },
                    None => {
                        quote! { out.attr(#n, &#krate::WriteValue::value_text(&self.#field))?; }
                    }
                })
            }
            Role::Text => {
                text = Some(quote! { out.text(&#krate::WriteValue::value_text(&self.#field))?; })
            }
            Role::Child => {
                children.push(quote! { #krate::WriteXml::write(&self.#field, #n, out)?; })
            }
        }
    }
    Ok(quote! {
        #ns
        out.start(tag)?;
        #( #attrs )*
        #text
        #( #children )*
        out.end()
    })
}

fn write_enum(
    krate: &TokenStream2,
    c: &Container,
    vars: &[model::Var],
    ns: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let name = &c.model.ident;
    let mut arms = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for v in vars {
        let tag = variant_tag(c, v)?;
        if tags.contains(&tag) {
            return Err(syn::Error::new(v.ident.span(), format!("two variants read the element `{tag}`")));
        }
        tags.push(tag.clone());
        let ident = &v.ident;
        arms.push(match &v.shape {
            Shape::Unit => quote! {
                #name::#ident => {
                    #ns
                    out.start(#tag)?;
                    out.end()
                }
            },
            Shape::Tuple(f) if f.len() == 1 => quote! {
                #name::#ident(v) => {
                    #ns
                    #krate::WriteXml::write(v, #tag, out)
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
        let krate = container(&input, Direction::Write).map_err(|e| e.to_string())?.model.krate("parso-xml", "xml");
        expand_input(&krate, &input)
            .map(|t| t.to_string())
            .map_err(|e| e.to_string())
    }

    /// What the write derive won't write, said as the read derive says it.
    #[test]
    fn refusals_by_name() {
        for (src, why) in [
            ("struct A(u8);", "WriteXml derives on structs with named fields"),
            ("union A { a: u8 }", "a union is not derived: a struct or an enum is"),
            ("struct A { #[xml(attr, text)] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[xml(text)] a: String, #[xml(text)] b: String }", "an element has one text, so one `#[xml(text)]` field"),
            ("struct A { #[parso(flatten)] a: String }", "`flatten` is not read from XML: a field is named, an attribute or the text"),
            ("enum A {}", "an enum of no variants has no value to read or write"),
            ("enum A { Bc(u8), #[parso(name = \"bc\")] D }", "two variants read the element `bc`"),
            ("struct A { #[xml(attr)] #[parso(name = \"b\")] a: u8, #[xml(attr)] b: Option<u8> }", "two fields read the attribute `b`"),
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
            "out . end ()",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
        }
    }
}
