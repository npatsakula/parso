//! `#[derive(ReadXml)]` (docs/typed.md rung 4): the ceremony-hider.
//! The generated code *is* the optimal shape — direct monomorphized
//! calls on the `Typed` cursor, no visitor contract to route around,
//! nothing the compiler cannot specialize. Attributes in `head`
//! (borrowed, pull-free), children in `body` (declaration order,
//! tags known at compile time).
//!
//! Attribute syntax (v1):
//!
//! * `#[attr]` — a head-phase attribute read: `require::<T>("name")`.
//! * `Vec<T>` fields — repeated children: `elements::<T>("tag")`.
//! * everything else — one child element: `element::<T>("tag")`.
//! * `#[tag = "..."]` overrides the attribute name or element tag
//!   (field name is the default for both).
//!
//! The state crossing the phases is a generated struct hidden in a
//! `const _` block (serde's hygiene pattern); the paths are absolute
//! `::parso_xml::` — this derive is parso-xml's trait, unlike the
//! runtime-agnostic `lexer!`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Ident};

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let name = &input.ident;
    let fields = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => &f.named,
            _ => {
                return syn::Error::new(
                    name.span(),
                    "ReadXml derives on structs with named fields",
                )
                .to_compile_error()
                .into();
            }
        },
        _ => {
            return syn::Error::new(
                name.span(),
                "ReadXml derives on structs",
            )
            .to_compile_error()
            .into();
        }
    };

    struct Head {
        field: Ident,
        ty: syn::Type,
        name: String,
    }
    struct Child {
        field: Ident,
        ty: syn::Type,
        tag: String,
        repeated: bool,
    }
    let mut heads: Vec<Head> = Vec::new();
    let mut children: Vec<Child> = Vec::new();

    for f in fields {
        let mut is_attr = false;
        let mut rename: Option<String> = None;
        for a in &f.attrs {
            if a.path().is_ident("attr") {
                is_attr = true;
            } else if a.path().is_ident("tag") {
                // `#[tag = "..."]` is a name-value attribute.
                match &a.meta {
                    syn::Meta::NameValue(syn::MetaNameValue {
                        value:
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(s),
                                ..
                            }),
                        ..
                    }) => rename = Some(s.value()),
                    _ => {
                        return syn::Error::new(
                            proc_macro2::Span::call_site(),
                            "expected #[tag = \"...\"]",
                        )
                        .to_compile_error()
                        .into();
                    }
                }
            }
            // Every other attribute belongs to someone else.
        }
        let field = f.ident.clone().expect("named fields have idents");
        let default_name = syn::ext::IdentExt::unraw(&field).to_string();
        if is_attr {
            heads.push(Head {
                field,
                ty: f.ty.clone(),
                name: rename.unwrap_or(default_name),
            });
        } else {
            // Vec<Inner> → repeated children over Inner (elements
            // already builds the Vec).
            let mut repeated = false;
            let mut elem_ty = f.ty.clone();
            if let syn::Type::Path(p) = &f.ty
                && let Some(seg) = p.path.segments.last()
                && seg.ident == "Vec"
                && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
                && args.args.len() == 1
                && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
            {
                repeated = true;
                elem_ty = inner.clone();
            }
            children.push(Child {
                field,
                ty: elem_ty,
                tag: rename.unwrap_or(default_name),
                repeated,
            });
        }
    }

    let state_name = format_ident!("__ParsoReadXmlState_{}", name);
    let head_fields = heads.iter().map(|h| {
        let f = &h.field;
        let ty = &h.ty;
        quote! { pub #f: #ty, }
    });
    let head_reads = heads.iter().map(|h| {
        let f = &h.field;
        let n = &h.name;
        quote! { #f: head.require(#n)?, }
    });
    let state_destructure = heads.iter().map(|h| {
        let f = &h.field;
        quote! { #f: state.#f, }
    });
    let body_reads = children.iter().map(|c| {
        let f = &c.field;
        let ty = &c.ty;
        let tag = &c.tag;
        if c.repeated {
            quote! { #f: cur.elements::<#ty>(#tag)?, }
        } else {
            quote! { #f: cur.element::<#ty>(#tag)?, }
        }
    });
    let closed_guard = if children.is_empty() {
        quote! {}
    } else {
        quote! {
            if closed {
                return Err(cur.error_here(
                    concat!("expected ", stringify!(#name), "'s children"),
                ));
            }
        }
    };

    let expanded: TokenStream2 = quote! {
        const _: () = {
            #[doc(hidden)]
            pub struct #state_name {
                #( #head_fields )*
            }

            impl ::parso_xml::ReadXml for #name {
                type State = #state_name;
                fn head(
                    head: &::parso_xml::ElementHead<'_>,
                ) -> Result<#state_name, ::parso_xml::Error> {
                    Ok(#state_name { #( #head_reads )* })
                }
                fn body<S: ::parso_xml::EventSource>(
                    cur: &mut ::parso_xml::Typed<S>,
                    state: #state_name,
                    closed: bool,
                ) -> Result<#name, ::parso_xml::Error> {
                    #closed_guard
                    Ok(#name {
                        #( #state_destructure )*
                        #( #body_reads )*
                    })
                }
            }
        };
    };
    expanded.into()
}
