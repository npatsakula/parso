//! `#[derive(WriteJson)]` (docs/writejson.md) — the write twin of
//! the `ReadJson` lowering: the generated code emits text directly
//! into the output string (no serde dispatch, no AST), over the
//! shared helpers (`write_u64`, `write_f64`, `write_json_string` —
//! the same single sources the serde path rides). Everything is
//! derived from the field list and types; the grammar never appears
//! here.
//!
//! Attribute syntax: `#[field = "jsonName"]` renames, shared with
//! `ReadJson` (a type deriving both reads one rename in both
//! directions).
//!
//! **The section law's one forced decision**: read's `Option` fields
//! are absent-tolerant and null-rejecting, so `None` fields write
//! **absent** (emitting `null` would make `read(write(v))` error);
//! `Option<T>` at value positions writes `null` (the impl in
//! parso-json mirrors read).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use std::collections::HashSet;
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
                    "WriteJson derives on structs with named fields",
                )
                .to_compile_error()
                .into();
            }
        },
        _ => {
            return syn::Error::new(name.span(), "WriteJson derives on structs")
                .to_compile_error()
                .into();
        }
    };

    struct Field {
        ident: Ident,
        json_name: String,
        ty: syn::Type,
        optional: bool,
        inner_ty: Option<syn::Type>,
    }
    let mut fs: Vec<Field> = Vec::new();
    for f in fields {
        let mut rename: Option<String> = None;
        for a in &f.attrs {
            if a.path().is_ident("field") {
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
                            "expected #[field = \"...\"]",
                        )
                        .to_compile_error()
                        .into();
                    }
                }
            }
        }
        let ident = f.ident.clone().expect("named fields have idents");
        let json_name =
            rename.unwrap_or_else(|| ident.to_string());
        let mut optional = false;
        let mut inner_ty = None;
        if let syn::Type::Path(p) = &f.ty
            && let Some(seg) = p.path.segments.last()
            && seg.ident == "Option"
            && let syn::PathArguments::AngleBracketed(args) =
                &seg.arguments
            && args.args.len() == 1
            && let Some(syn::GenericArgument::Type(inner)) =
                args.args.first()
        {
            optional = true;
            inner_ty = Some(inner.clone());
        }
        fs.push(Field {
            ident,
            json_name,
            ty: f.ty.clone(),
            optional,
            inner_ty,
        });
    }

    // Generics echo (no trait lifetime — nothing is borrowed).
    let mut generic_params = quote! {};
    for param in &input.generics.params {
        let p = match param {
            syn::GenericParam::Lifetime(_) => continue,
            syn::GenericParam::Type(t) => {
                let id = &t.ident;
                let bounds = &t.bounds;
                if bounds.is_empty() {
                    quote! { #id }
                } else {
                    quote! { #id: #bounds }
                }
            }
            syn::GenericParam::Const(c) => {
                let id = &c.ident;
                let ty = &c.ty;
                quote! { const #id: #ty }
            }
        };
        generic_params.extend(quote! { , #p });
    }
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();

    // ---- the value expression: writes one field's value ------------

    fn write_expr(val: TokenStream2, ty: &syn::Type) -> TokenStream2 {
        let path = match ty {
            syn::Type::Path(p) => p.clone(),
            _ => {
                return quote! {
                    ::parso_json::WriteJson::write(&(#val), out)?;
                };
            }
        };
        let seg =
            path.path.segments.last().expect("non-empty path").clone();
        let id = seg.ident.to_string();
        // `val` is always a REFERENCE expression (a field place
        // borrowed, or a pattern binding from `&Option`/`&Vec`
        // iteration) — the arms deref what they need.
        match id.as_str() {
            "u8" | "u16" | "u32" | "u64" | "usize" => quote! {{
                ::parso_json::write_u64(out, *#val as u64);
            }},
            "i8" | "i16" | "i32" | "i64" | "isize" => quote! {{
                ::parso_json::write_i64(out, *#val as i64);
            }},
            "f32" | "f64" => quote! {{
                ::parso_json::write_f64(out, *#val as f64)?;
            }},
            "bool" => quote! {{
                out.push_str(if *#val { "true" } else { "false" });
            }},
            "String" | "Cow" => quote! {{
                ::parso_json::write_json_string(#val, out);
            }},
            "Option" => {
                let inner = match &seg.arguments {
                    syn::PathArguments::AngleBracketed(args)
                        if args.args.len() == 1 =>
                    {
                        match args.args.first() {
                            Some(syn::GenericArgument::Type(t)) => t,
                            _ => unreachable!("Option's argument"),
                        }
                    }
                    _ => unreachable!("Option with one argument"),
                };
                let some = write_expr(quote! { v }, inner);
                quote! {{
                    match #val {
                        ::core::option::Option::Some(v) => { #some }
                        ::core::option::Option::None => {
                            out.push_str("null");
                        }
                    }
                }}
            }
            "Vec" => {
                let inner = match &seg.arguments {
                    syn::PathArguments::AngleBracketed(args)
                        if args.args.len() == 1 =>
                    {
                        match args.args.first() {
                            Some(syn::GenericArgument::Type(t)) => t,
                            _ => unreachable!("Vec's argument"),
                        }
                    }
                    _ => unreachable!("Vec with one argument"),
                };
                let elem = write_expr(quote! { v }, inner);
                quote! {{
                    out.reserve(
                        (#val).len()
                            .saturating_mul(::parso_json::RECORD_HINT),
                    );
                    out.push('[');
                    let mut first = true;
                    for v in #val {
                        if !first {
                            out.push(',');
                        }
                        first = false;
                        #elem
                    }
                    out.push(']');
                }}
            }
            _ => quote! {{
                ::parso_json::WriteJson::write(&(#val), out)?;
            }},
        }
    }

    // ---- the field emitters -----------------------------------------

    let mut seen: HashSet<String> = HashSet::new();
    let mut field_code: Vec<TokenStream2> = Vec::new();
    for f in &fs {
        if !seen.insert(f.json_name.clone()) {
            return syn::Error::new(
                f.ident.span(),
                format!("duplicate field name `{}`", f.json_name),
            )
            .to_compile_error()
            .into();
        }
        let n = &f.json_name;
        let acc = &f.ident;
        let first = quote! { first };
        if f.optional {
            let inner = f.inner_ty.as_ref().expect("Option has inner");
            let val = quote! { self.#acc };
            let body = write_expr(quote! { v }, inner);
            field_code.push(quote! {
                if let ::core::option::Option::Some(v) = &#val {
                    if !#first {
                        out.push(',');
                    }
                    #first = false;
                    ::parso_json::write_json_string(#n, out);
                    out.push(':');
                    #body
                }
                // None writes ABSENT (the section law: read's Option
                // fields are null-rejecting).
            });
        } else {
            let val = quote! { &self.#acc };
            let body = write_expr(val.clone(), &f.ty);
            field_code.push(quote! {
                if !#first {
                    out.push(',');
                }
                #first = false;
                ::parso_json::write_json_string(#n, out);
                out.push(':');
                #body
            });
        }
    }

    let body = if fs.is_empty() {
        quote! { out.push_str("{}"); }
    } else {
        quote! {
            out.push('{');
            #( #field_code )*
            out.push('}');
        }
    };

    let expanded = quote! {
        const _: () = {
            impl<#generic_params> ::parso_json::WriteJson
            for #name #ty_generics #where_clause {
                fn write(
                    &self,
                    out: &mut ::std::string::String,
                ) -> ::core::result::Result<
                    (),
                    ::parso_json::Error,
                > {
                    let mut first = true;
                    #body
                    ::core::result::Result::Ok(())
                }
            }
        };
    };
    expanded.into()
}
