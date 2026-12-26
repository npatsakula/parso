//! `#[derive(ReadJson)]` (docs/readjson.md, docs/fused-walk.md rung
//! 2) — the lowering compiler, PULL MODE: the generated walk pulls
//! tokens into registers from the cursor (no index arithmetic over a
//! materialized batch — the fused tier), hands the cursor down
//! sequentially for nested reads, and maintains the path through the
//! source's frame hooks. Everything is still derived from the field
//! list and types; the grammar never appears here.
//!
//! Attribute syntax: `#[field = "jsonName"]` renames. `Option<T>`
//! fields are absent-tolerant and null-rejecting; `Vec<T>` fields
//! read repeated elements. Escaped key spellings dispatch through a
//! cold decoded match (pull mode cannot restart an object — the
//! decoded arms are generated alongside the signature arms).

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
                    "ReadJson derives on structs with named fields",
                )
                .to_compile_error()
                .into();
            }
        },
        _ => {
            return syn::Error::new(name.span(), "ReadJson derives on structs")
                .to_compile_error()
                .into();
        }
    };

    struct Field {
        ident: Ident,
        json_name: String,
        ty: syn::Type,
        optional: bool,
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
        let default_name = ident.to_string();
        let mut optional = false;
        let mut inner_ty = f.ty.clone();
        if let syn::Type::Path(p) = &f.ty
            && let Some(seg) = p.path.segments.last()
            && seg.ident == "Option"
            && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
            && args.args.len() == 1
            && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
        {
            optional = true;
            inner_ty = inner.clone();
        }
        fs.push(Field {
            ident,
            json_name: rename.unwrap_or(default_name),
            ty: inner_ty,
            optional,
        });
    }

    // The trait lifetime: the struct's own when it has exactly one,
    // a fresh 'i otherwise; other params echo alongside.
    let trait_life = match input.generics.lifetimes().collect::<Vec<_>>().as_slice()
    {
        [only] => only.lifetime.clone(),
        _ => syn::Lifetime::new("'i", proc_macro2::Span::call_site()),
    };
    let mut generic_params = quote! { #trait_life };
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

    // ---- the value expression: pulls a token, converts -----------

    fn generic_arg(seg: &syn::PathSegment) -> &syn::Type {
        match &seg.arguments {
            syn::PathArguments::AngleBracketed(args) if args.args.len() == 1 => {
                match args.args.first() {
                    Some(syn::GenericArgument::Type(t)) => t,
                    _ => unreachable!("one generic argument"),
                }
            }
            _ => unreachable!("Option/Vec with one argument"),
        }
    }

    fn val_expr(
        life: &syn::Lifetime,
        ty: &syn::Type,
    ) -> TokenStream2 {
        if let syn::Type::Reference(r) = ty
            && matches!(&*r.elem, syn::Type::Path(pp)
                if pp.path.segments.last().is_some_and(|s| s.ident == "str"))
        {
            return quote! {{
                let v = cur.pull_raw();
                if v.kind != 0 {
                    return ::core::result::Result::Err(
                        cur.tok_err(v, "expected a string"),
                    );
                }
                if cur.text_i(v).as_bytes().contains(&b'\\') {
                    return ::core::result::Result::Err(
                        cur.tok_err(
                            v,
                            "string contains escapes and cannot borrow \\
                             — use Cow or String",
                        ),
                    );
                }
                cur.borrow_range(
                    v.start + 1,
                    v.start + v.len - 1,
                )
            }};
        }
        let path = match ty {
            syn::Type::Path(p) => p.clone(),
            _ => {
                return quote! {{
                    <#ty as ::parso_json::ReadJson<#life>>::read(cur)?
                }};
            }
        };
        let seg = path.path.segments.last().expect("non-empty path").clone();
        let id = seg.ident.to_string();
        match id.as_str() {
            "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32"
            | "i64" | "isize" | "f32" | "f64" => {
                let t = &seg.ident;
                quote! {{
                    let v = cur.pull_raw();
                    if v.kind != 1 {
                        return ::core::result::Result::Err(
                            cur.tok_err(v, "expected a number"),
                        );
                    }
                    match cur.text_i(v).parse::<#t>() {
                        ::core::result::Result::Ok(x) => x,
                        ::core::result::Result::Err(_) => {
                            let m = ::std::format!(
                                "invalid number `{}`",
                                cur.text_i(v)
                            );
                            return ::core::result::Result::Err(
                                cur.err_span(v, m),
                            );
                        }
                    }
                }}
            }
            "bool" => quote! {{
                let v = cur.pull_raw();
                match v.kind {
                    8 => true,
                    9 => false,
                    _ => {
                        return ::core::result::Result::Err(
                            cur.tok_err(v, "expected a boolean"),
                        )
                    }
                }
            }},
            "String" => quote! {{
                let v = cur.pull_raw();
                if v.kind != 0 {
                    return ::core::result::Result::Err(
                        cur.tok_err(v, "expected a string"),
                    );
                }
                let body = cur.borrow_range(
                    v.start + 1,
                    v.start + v.len - 1,
                );
                match ::parso_json::unescape_value(body) {
                    ::core::result::Result::Ok(d) => d.into_owned(),
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(e)
                    }
                }
            }},
            "Cow" => quote! {{
                let v = cur.pull_raw();
                if v.kind != 0 {
                    return ::core::result::Result::Err(
                        cur.tok_err(v, "expected a string"),
                    );
                }
                let body = cur.borrow_range(
                    v.start + 1,
                    v.start + v.len - 1,
                );
                if !body.as_bytes().contains(&b'\\') {
                    ::std::borrow::Cow::Borrowed(body)
                } else {
                    match ::parso_json::unescape_value(body) {
                        ::core::result::Result::Ok(d) => d,
                        ::core::result::Result::Err(e) => {
                            return ::core::result::Result::Err(e)
                        }
                    }
                }
            }},
            "Option" => {
                let inner = generic_arg(&seg);
                let inner_expr = val_expr(life, inner);
                quote! {{
                    if cur.peek_raw().kind == 10 {
                        cur.consume_peeked();
                        ::core::option::Option::None
                    } else {
                        ::core::option::Option::Some(#inner_expr)
                    }
                }}
            }
            "Vec" => {
                let inner = generic_arg(&seg);
                let elem = val_expr(life, inner);
                quote! {{
                    let v = cur.pull_raw();
                    if v.kind != 4 {
                        return ::core::result::Result::Err(
                            cur.tok_err(v, "expected '['"),
                        );
                    }
                    cur.f_enter("")?;
                    let mut out = ::std::vec::Vec::new();
                    if cur.peek_raw().kind != 5 {
                        loop {
                            cur.f_bump();
                            out.push(#elem);
                            let s = cur.pull_raw();
                            match s.kind {
                                6 => continue,
                                5 => break,
                                _ => {
                                    return ::core::result::Result::Err(
                                        cur.tok_err(
                                            s,
                                            "expected ',' or ']'",
                                        ),
                                    )
                                }
                            }
                        }
                    } else {
                        cur.consume_peeked();
                    }
                    cur.f_exit();
                    out
                }}
            }
            _ => quote! {{
                <#ty as ::parso_json::ReadJson<#life>>::read(cur)?
            }},
        }
    }

    // ---- the signature arms and the decoded twins ------------------

    // Key signatures: (first content byte, quoted length). Fields
    // SHARING a signature (name/note: both ('n', 4)) dispatch by
    // content — and the guard must go on EVERY member of the group,
    // not just the later ones: an unguarded first arm swallows the
    // others' keys (the section law's round-trip caught exactly
    // that). Unique signatures take the unguarded fast path.
    let mut sig_counts: std::collections::BTreeMap<(u8, u32), usize> =
        std::collections::BTreeMap::new();
    for f in &fs {
        let b = f.json_name.as_bytes();
        *sig_counts
            .entry((b[0], b.len() as u32))
            .or_insert(0) += 1;
    }
    let mut arms: Vec<TokenStream2> = Vec::new();
    let mut decoded_arms: Vec<TokenStream2> = Vec::new();
    for f in &fs {
        let acc = &f.ident;
        let n = &f.json_name;
        let expr = val_expr(&trait_life, &f.ty);
        let bytes = n.as_bytes();
        let first = bytes[0];
        // u32: the signature arithmetic is over token offsets
        let len = bytes.len() as u32;
        let guard =
            if sig_counts[&(first, len)] > 1 {
                quote! { if cur.key_content_is(ks, ke, #n) }
            } else {
                quote! {}
            };
        let null_check = if f.optional {
            quote! {
                if cur.peek_raw().kind == 10 {
                    let m = concat!(
                        "null where a value was expected for `", #n, "`"
                    );
                    return ::core::result::Result::Err(
                        cur.error_here(m),
                    );
                }
            }
        } else {
            quote! {}
        };
        let body = quote! {
            if #acc.is_some() {
                let m = concat!("duplicate field `", #n, "`");
                return ::core::result::Result::Err(cur.error_here(m));
            }
            cur.f_key(#n);
            #null_check
            #acc = ::core::option::Option::Some(#expr);
        };
        arms.push(quote! { (#first, #len) #guard => { #body } });
        decoded_arms.push(quote! { #n => { #body } });
    }

    // ---- declarations and assembly -----------------------------------

    let acc_decls: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let t = &f.ty;
            quote! {
                let mut #i: ::core::option::Option<#t> =
                    ::core::option::Option::None;
            }
        })
        .collect();

    let assemble: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let n = &f.json_name;
            if f.optional {
                quote! { #i: #i, }
            } else {
                quote! { #i: #i.ok_or_else(|| cur.error_here(
                    concat!("missing field `", #n, "`"),
                ))?, }
            }
        })
        .collect();

    let slow_fn = format_ident!(
        "__parso_read_json_slow_{}",
        name.to_string().to_lowercase(),
    );

    let expanded = quote! {
        const _: () = {
            impl<#generic_params> ::parso_json::ReadJson<#trait_life>
            for #name #ty_generics #where_clause {
                fn read<S: ::parso_json::JsonSource<#trait_life>>(
                    cur: &mut ::parso_json::JsonTyped<#trait_life, S>,
                ) -> ::core::result::Result<#name #ty_generics, ::parso_json::Error> {
                    // The pull-mode walk: tokens in registers, the
                    // cursor handed down, the path maintained through
                    // frame hooks.
                    let t = cur.pull_raw();
                    if t.kind != 2 {
                        return ::core::result::Result::Err(
                            cur.tok_err(t, "expected '{'"),
                        );
                    }
                    cur.f_enter("")?;
                    #( #acc_decls )*
                    let mut t = cur.pull_raw();
                    if t.kind != 3 {
                        'fields: loop {
                            if t.kind != 0 {
                                return ::core::result::Result::Err(
                                    cur.tok_err(
                                        t, "expected a string key",
                                    ),
                                );
                            }
                            let ks = t.start + 1;
                            let ke = t.start + t.len - 1;
                            let c = cur.pull_raw();
                            if c.kind != 7 {
                                return ::core::result::Result::Err(
                                    cur.tok_err(c, "expected ':'"),
                                );
                            }
                            match (cur.byte_at(ks), ke - ks) {
                                #( #arms )*
                                _ => {
                                    // escaped known spellings dispatch
                                    // cold (pull mode cannot restart an
                                    // object); anything else skips at
                                    // the token level
                                    let raw = cur.borrow_range(ks, ke);
                                    if raw.as_bytes().contains(&b'\\') {
                                        let key =
                                            ::parso_json::unescape_value(raw)?
                                                .into_owned();
                                        match key.as_str() {
                                            #( #decoded_arms )*
                                            _ => cur.skip_value()?,
                                        }
                                    } else {
                                        cur.skip_value()?;
                                    }
                                }
                            }
                            let s = cur.pull_raw();
                            match s.kind {
                                6 => {
                                    t = cur.pull_raw();
                                    if t.kind == 3 {
                                        return ::core::result::Result::Err(
                                            cur.tok_err(
                                                t,
                                                "expected a string key",
                                            ),
                                        );
                                    }
                                    continue 'fields;
                                }
                                3 => break 'fields,
                                _ => {
                                    return ::core::result::Result::Err(
                                        cur.tok_err(
                                            s,
                                            "expected ',' or '}'",
                                        ),
                                    )
                                }
                            }
                        }
                    }
                    cur.f_exit();
                    ::core::result::Result::Ok(#name { #( #assemble )* })
                }
            }

            // The driver-tier twin over any source — the escaped-key
            // cold path's shape and a differential target. Unreferenced
            // in the fast path (pull mode dispatches decoded arms
            // inline); kept for hand callers and tests.
            #[allow(dead_code)]
            fn #slow_fn<#generic_params, S: ::parso_json::JsonSource<#trait_life>>(
                cur: &mut ::parso_json::JsonTyped<#trait_life, S>,
            ) -> ::core::result::Result<#name #ty_generics, ::parso_json::Error> {
                #( #acc_decls )*
                if cur.begin_object()? {
                    while let Some(k) = cur.next_key()? {
                        if cur.key_has_escape(k) {
                            let key = cur.decode_key(k)?;
                            match key.as_str() {
                                #( #decoded_arms )*
                                _ => cur.skip_value()?,
                            }
                        } else {
                            cur.skip_value()?;
                        }
                    }
                }
                ::core::result::Result::Ok(#name { #( #assemble )* })
            }
        };
    };
    expanded.into()
}
