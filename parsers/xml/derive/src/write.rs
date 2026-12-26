//! `#[derive(WriteXml)]`: the twin of `#[derive(ReadXml)]`, reading the
//! same attributes, so that what it writes the read derive reads back.
//!
//! A struct is an element of its place's name: `#[xml(attr)]` fields its
//! attributes in their order (an `Option` one left out where `None`), its
//! `#[xml(text)]` field its text, every other field a child element of the
//! field's name or its `name`, written by `WriteXml` (a `Vec` a child
//! each, an `Option` none where `None`). An enum is the element of its
//! variant's name, `Variant(T)` written as `T` and a unit variant empty.

use crate::read::{build_where, container, push_unique, role, tokens_mention, variant_tag, Container, Role};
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
    let type_params: Vec<&syn::Ident> = input.generics.type_params().map(|t| &t.ident).collect();
    let (mut extra_bounds, mut seen_bounds) = (Vec::new(), Vec::new());
    let body = match &c.model.body {
        Body::Struct { shape: Shape::Named(f), .. } => write_struct(krate, f, &ns, &type_params, &mut extra_bounds, &mut seen_bounds)?,
        Body::Struct { .. } => {
            return Err(syn::Error::new(
                name.span(),
                "WriteXml derives on structs with named fields",
            ));
        }
        Body::Enum { vars, .. } => write_enum(krate, &c, vars, &ns, &type_params, &mut extra_bounds, &mut seen_bounds)?,
    };
    let where_write = build_where(where_clause, extra_bounds);
    Ok(quote! {
        impl #impl_generics #krate::WriteXml for #name #ty_generics #where_write {
            fn write(&self, tag: &str, out: &mut #krate::Writer) -> ::core::result::Result<(), #krate::Error> {
                #body
            }
        }
    })
}

/// A field's `as = A`, the adapter the field is written through: the
/// pair the emission shows a value with, `A` of the field's own type
/// with the `Option` and `Vec` of the field stripped from both — an
/// `Option` field's adapter is one of an `Option`, a `Vec` one's of a
/// `Vec` (the model's checks) — so what is left is one value `A` shows.
fn adapted(f: &model::Field) -> Option<(syn::Type, syn::Type)> {
    let (a, t) = f.adapted()?;
    if inside(&f.ty, "Vec").is_some() {
        return Some((inside(a, "Vec")?.clone(), inside(t, "Vec")?.clone()));
    }
    Some((a.clone(), t.clone()))
}

fn write_struct(
    krate: &TokenStream2,
    fields: &[model::Field],
    ns: &TokenStream2,
    type_params: &[&syn::Ident],
    extra_bounds: &mut Vec<TokenStream2>,
    seen_bounds: &mut Vec<String>,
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
                let inner = inside(&f.ty, "Option");
                let ad = adapted(f);
                if ad.is_none() && !type_params.is_empty() {
                    let attr_ty = inner.unwrap_or(&f.ty);
                    if tokens_mention(&quote! { #attr_ty }, type_params) {
                        push_unique(extra_bounds, seen_bounds, quote! { #attr_ty: #krate::WriteValue });
                    }
                }
                attrs.push(match (inner, ad) {
                    (Some(_), Some((a, t))) => quote! {
                        if let ::core::option::Option::Some(v) = &self.#field {
                            out.attr(#n, &#krate::__private::shown::<#a, #t>(v))?;
                        }
                    },
                    (Some(_), None) => quote! {
                        if let ::core::option::Option::Some(v) = &self.#field {
                            out.attr(#n, &#krate::WriteValue::value_text(v))?;
                        }
                    },
                    (None, Some((a, t))) => {
                        quote! { out.attr(#n, &#krate::__private::shown::<#a, #t>(&self.#field))?; }
                    }
                    (None, None) => {
                        quote! { out.attr(#n, &#krate::WriteValue::value_text(&self.#field))?; }
                    }
                })
            }
            Role::Text => {
                let ad = f.adapted();
                if ad.is_none() && !type_params.is_empty() {
                    let ty = &f.ty;
                    if tokens_mention(&quote! { #ty }, type_params) {
                        push_unique(extra_bounds, seen_bounds, quote! { #ty: #krate::WriteValue });
                    }
                }
                text = Some(match ad {
                    Some((a, t)) => {
                        quote! { out.text(&#krate::__private::shown::<#a, #t>(&self.#field))?; }
                    }
                    None => quote! { out.text(&#krate::WriteValue::value_text(&self.#field))?; },
                })
            }
            Role::Child => {
                let ad = adapted(f);
                if ad.is_none() && !type_params.is_empty() {
                    let ty = &f.ty;
                    if tokens_mention(&quote! { #ty }, type_params) {
                        push_unique(extra_bounds, seen_bounds, quote! { #ty: #krate::WriteXml });
                    }
                }
                children.push(match (ad, inside(&f.ty, "Vec"), inside(&f.ty, "Option")) {
                    (None, _, _) => quote! { #krate::WriteXml::write(&self.#field, #n, out)?; },
                    (Some((a, t)), Some(_), _) => quote! {
                        for v in &self.#field {
                            out.text_element(#n, &#krate::__private::shown::<#a, #t>(v))?;
                        }
                    },
                    (Some((a, t)), _, Some(_)) => quote! {
                        if let ::core::option::Option::Some(v) = &self.#field {
                            out.text_element(#n, &#krate::__private::shown::<#a, #t>(v))?;
                        }
                    },
                    (Some((a, t)), _, _) => {
                        quote! { out.text_element(#n, &#krate::__private::shown::<#a, #t>(&self.#field))?; }
                    }
                })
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
    type_params: &[&syn::Ident],
    extra_bounds: &mut Vec<TokenStream2>,
    seen_bounds: &mut Vec<String>,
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
            Shape::Tuple(f) if f.len() == 1 => {
                let ty = &f[0].ty;
                if !type_params.is_empty() && tokens_mention(&quote! { #ty }, type_params) {
                    push_unique(extra_bounds, seen_bounds, quote! { #ty: #krate::WriteXml });
                }
                quote! {
                    #name::#ident(v) => {
                        #ns
                        let __res = #krate::WriteXml::write(v, #tag, out);
                        out.clear_next_in();
                        __res
                    }
                }
            }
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

    /// An `as` field on each of the three places a field can be: the
    /// adapter's text of the value written as the attribute, as the
    /// text and as the child — the optional one only where it is there,
    /// the `Vec` one a child each.
    #[test]
    fn an_as_field_on_each_place() {
        let s = expand(
            "struct S { #[xml(attr)] #[parso(as = P)] a: u8, #[xml(attr)] #[parso(as = Option<P>)] o: Option<u8>, \
             #[xml(text)] #[parso(as = P)] t: u8, #[parso(as = P)] c: u8, #[parso(as = Vec<P>)] m: Vec<u8> }",
        )
        .unwrap();
        for part in [
            "out . attr (\"a\" , & :: parso_xml :: __private :: shown :: < P , u8 > (& self . a)) ?",
            "if let :: core :: option :: Option :: Some (v) = & self . o",
            "out . attr (\"o\" , & :: parso_xml :: __private :: shown :: < P , u8 > (v)) ?",
            "out . text (& :: parso_xml :: __private :: shown :: < P , u8 > (& self . t)) ?",
            "out . text_element (\"c\" , & :: parso_xml :: __private :: shown :: < P , u8 > (& self . c)) ?",
            "for v in & self . m",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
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
