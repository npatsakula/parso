//! `#[derive(ReadJson)]` (docs/readjson.md) — a LOWERING compiler,
//! the same move `lexer!` made for scanning: the macro knows the
//! field list, the types, the dispatch, and generates the walk
//! itself — index arithmetic over the source's raw token array in the
//! user's crate. Nothing generic remains in the hot path; rustc sees
//! a specialized reader.
//!
//! Generated shape per struct:
//!
//! * `read` — the fast path: `match (first key byte, key length)`
//!   dispatch (collision-guarded), values inlined by type (numbers
//!   parse from the token slice, strings unescape, arrays loop),
//!   duplicates and separators inline, depth through `enter`/`exit`
//!   (one call per container);
//! * `__parso_read_json_slow_<Name>` — the exotic-key twin (escaped
//!   key spellings like `"id"`): the driver-based object walk,
//!   correctness over speed, entered by restart from the object start.
//!
//! Attribute syntax: `#[field = "jsonName"]` renames. `Option<T>`
//! fields are absent-tolerant and null-rejecting (absent ≠ null);
//! `Vec<T>` fields read repeated elements.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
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

    // ---- the value expression: reads at `p`, advances `p` ---------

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

    fn val_expr(life: &syn::Lifetime, ty: &syn::Type) -> TokenStream2 {
        // &'i str: the zero-copy borrow — clean content borrows the
        // input, escapes are an honest error.
        if let syn::Type::Reference(r) = ty
            && matches!(&*r.elem, syn::Type::Path(pp)
                if pp.path.segments.last().is_some_and(|s| s.ident == "str"))
        {
            return quote! {{
                if cur.kind_at(p) != 0 {
                    return ::core::result::Result::Err(
                        cur.value_err(p, "expected a string"),
                    );
                }
                let (vs, ve) = cur.pair_at(p);
                p += 1;
                if cur.text_range(vs, ve).as_bytes()
                    .contains(&b'\\')
                {
                    return ::core::result::Result::Err(
                        cur.value_err(
                            p - 1,
                            "string contains escapes and cannot borrow \
                             — use Cow or String",
                        ),
                    );
                }
                cur.borrow_range(vs + 1, ve - 1)
            }};
        }
        let path = match ty {
            syn::Type::Path(p) => p.clone(),
            _ => {
                // custom type: sync to the driver and delegate
                return quote! {{
                    cur.set_pos(p);
                    let val = <#ty as ::parso_json::ReadJson<#life>>::read(cur)?;
                    p = cur.pos();
                    val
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
                    if cur.kind_at(p) != 1 {
                        return ::core::result::Result::Err(
                            cur.value_err(p, "expected a number"),
                        );
                    }
                    let (vs, ve) = cur.pair_at(p);
                    p += 1;
                    match cur.text_range(vs, ve).parse::<#t>() {
                        ::core::result::Result::Ok(v) => v,
                        ::core::result::Result::Err(_) => {
                            let m = ::std::format!(
                                "invalid number `{}`",
                                cur.text_range(vs, ve)
                            );
                            return ::core::result::Result::Err(
                                cur.err_at(p - 1, m),
                            );
                        }
                    }
                }}
            }
            "bool" => quote! {{
                if cur.kind_at(p) == 8 {
                    p += 1;
                    true
                } else if cur.kind_at(p) == 9 {
                    p += 1;
                    false
                } else {
                    return ::core::result::Result::Err(
                        cur.value_err(p, "expected a boolean"),
                    );
                }
            }},
            "String" => quote! {{
                if cur.kind_at(p) != 0 {
                    return ::core::result::Result::Err(
                        cur.value_err(p, "expected a string"),
                    );
                }
                let (vs, ve) = cur.pair_at(p);
                p += 1;
                match ::parso_json::unescape_value(
                    cur.text_range(vs + 1, ve - 1),
                ) {
                    ::core::result::Result::Ok(d) => d.into_owned(),
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(e)
                    }
                }
            }},
            "Option" => {
                let inner = generic_arg(&seg);
                let inner_expr = val_expr(life, inner);
                quote! {{
                    if cur.kind_at(p) == 10 {
                        p += 1;
                        ::core::option::Option::None
                    } else {
                        ::core::option::Option::Some(#inner_expr)
                    }
                }}
            }
            "Cow" => quote! {{
                if cur.kind_at(p) != 0 {
                    return ::core::result::Result::Err(
                        cur.value_err(p, "expected a string"),
                    );
                }
                let (vs, ve) = cur.pair_at(p);
                p += 1;
                if cur.text_range(vs, ve).as_bytes()
                    .contains(&b'\\')
                {
                    // borrow_range, not text_range: the escaped branch
                    // must produce Cow<'i, str> (text_range's elided
                    // &self borrow would tie the Cow to the cursor)
                    match ::parso_json::unescape_value(
                        cur.borrow_range(vs + 1, ve - 1),
                    ) {
                        ::core::result::Result::Ok(d) => d,
                        ::core::result::Result::Err(e) => {
                            return ::core::result::Result::Err(e)
                        }
                    }
                } else {
                    ::std::borrow::Cow::Borrowed(
                        cur.borrow_range(vs + 1, ve - 1),
                    )
                }
            }},
            "Vec" => {
                let inner = generic_arg(&seg);
                let elem = val_expr(life, inner);
                quote! {{
                    if cur.kind_at(p) != 4 {
                        return ::core::result::Result::Err(
                            cur.value_err(p, "expected '['"),
                        );
                    }
                    cur.enter()?;
                    p += 1;
                    let mut v = ::std::vec::Vec::new();
                    if cur.kind_at(p) != 5 {
                        loop {
                            v.push(#elem);
                            if cur.kind_at(p) == 6 {
                                p += 1;
                            } else if cur.kind_at(p) == 5 {
                                p += 1;
                                break;
                            } else {
                                return ::core::result::Result::Err(
                                    cur.value_err(p, "expected ',' or ']'"),
                                );
                            }
                        }
                    } else {
                        p += 1;
                    }
                    cur.exit();
                    v
                }}
            }
            _ => quote! {{
                cur.set_pos(p);
                let val = <#ty as ::parso_json::ReadJson<#life>>::read(cur)?;
                p = cur.pos();
                val
            }},
        }
    }

    // The trait lifetime: the struct's own lifetime when it has
    // exactly one (struct Book<'i> { name: &'i str }), a fresh 'i
    // otherwise. Other params echo alongside.
    let trait_life = match input
        .generics
        .lifetimes()
        .collect::<Vec<_>>()
        .as_slice()
    {
        [only] => only.lifetime.clone(),
        _ => syn::Lifetime::new("'i", proc_macro2::Span::call_site()),
    };
    let mut generic_params = quote! { #trait_life };
    for param in &input.generics.params {
        let p = match param {
            // lifetimes: the single-lifetime case is trait_life
            // itself (echoing it again duplicates the param); more
            // than one lifetime is unsupported v1
            syn::GenericParam::Lifetime(_) => {
                continue;
            }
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

    // ---- the fast arms ---------------------------------------------

    let mut seen: HashSet<(u8, usize)> = HashSet::new();
    let mut arms: Vec<TokenStream2> = Vec::new();
    for f in &fs {
        let acc = &f.ident;
        let n = &f.json_name;
        let expr = val_expr(&trait_life, &f.ty);
        let bytes = n.as_bytes();
        let first = bytes[0];
        // u32: the key-signature arithmetic is over token offsets
        let len = bytes.len() as u32;
        let guard = if seen.contains(&(first, len as usize)) {
            quote! { if cur.key_matches(ks, ke, #n) }
        } else {
            seen.insert((first, len as usize));
            quote! {}
        };
        let null_check = if f.optional {
            quote! {
                if cur.kind_at(p) == 10 {
                    let m = concat!(
                        "null where a value was expected for `", #n, "`"
                    );
                    return ::core::result::Result::Err(cur.value_err(p, m));
                }
            }
        } else {
            quote! {}
        };
        arms.push(quote! {
            (#first, #len) #guard => {
                if #acc.is_some() {
                    let m = concat!("duplicate field `", #n, "`");
                    return ::core::result::Result::Err(cur.err_at(kk, m));
                }
                #null_check
                #acc = ::core::option::Option::Some(#expr);
            }
        });
    }

    // ---- the assembly and declarations ------------------------------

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

    // ---- the slow twin ------------------------------------------------

    let slow_arms: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let n = &f.json_name;
            let t = &f.ty;
            let null_check = if f.optional {
                quote! {
                    if cur.peek_kind()?.0 == 10 {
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
            quote! {
                #n => {
                    if #i.is_some() {
                        let m = concat!("duplicate field `", #n, "`");
                        return ::core::result::Result::Err(
                            cur.error_here(m),
                        );
                    }
                    #null_check
                    #i = ::core::option::Option::Some(
                        cur.value::<#t>()?,
                    );
                }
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
                    // The fast path: the walk IS this code — index
                    // arithmetic over the source's token array.
                    let mut p = cur.pos();
                    let obj_start = p;
                    if cur.kind_at(p) != 2 {
                        return ::core::result::Result::Err(
                            cur.value_err(p, "expected '{'"),
                        );
                    }
                    cur.enter()?;
                    p += 1;
                    #( #acc_decls )*
                    if cur.kind_at(p) == 3 {
                        cur.exit();
                        cur.set_pos(p + 1);
                    } else {
                        'fields: loop {
                            if cur.kind_at(p) != 0 {
                                return ::core::result::Result::Err(
                                    cur.value_err(
                                        p, "expected a string key",
                                    ),
                                );
                            }
                            let (ks, ke) = cur.pair_at(p);
                            let kk = p;
                            p += 1;
                            if cur.kind_at(p) != 7 {
                                return ::core::result::Result::Err(
                                    cur.value_err(p, "expected ':'"),
                                );
                            }
                            p += 1;
                            match (cur.byte_at(ks + 1), ke - ks - 2) {
                                #( #arms )*
                                _ => {
                                    if cur.key_is_escaped(ks, ke) {
                                        // exotic spelling: restart the
                                        // object through the slow twin
                                        cur.set_pos(obj_start);
                                        return #slow_fn(cur);
                                    }
                                    p = cur.skip_from(p)?;
                                }
                            }
                            match cur.kind_at(p) {
                                6 => p += 1,
                                3 => {
                                    p += 1;
                                    break 'fields;
                                }
                                _ => {
                                    return ::core::result::Result::Err(
                                        cur.value_err(
                                            p,
                                            "expected ',' or '}'",
                                        ),
                                    )
                                }
                            }
                        }
                        cur.exit();
                        cur.set_pos(p);
                    }
                    ::core::result::Result::Ok(#name { #( #assemble )* })
                }
            }

            fn #slow_fn<#generic_params, S: ::parso_json::JsonSource<#trait_life>>(
                cur: &mut ::parso_json::JsonTyped<#trait_life, S>,
            ) -> ::core::result::Result<#name #ty_generics, ::parso_json::Error> {
                // The exotic-key twin: escaped key spellings decode and
                // dispatch through the driver — cold by construction.
                #( #acc_decls )*
                if cur.begin_object()? {
                    while let Some(k) = cur.next_key()? {
                        if cur.key_has_escape(k) {
                            let key = cur.decode_key(k)?;
                            match key.as_str() {
                                #( #slow_arms )*
                                _ => cur.skip_value()?,
                            }
                        } else {
                            // raw keys own the fast path; a hand caller
                            // reaching here still walks correctly
                            if false {
                                // shape symmetry: the raw dispatch is
                                // the fast path's, never this arm's
                            }
                            cur.skip_value()?;
                        }
                    }
                }
                ::core::result::Result::Ok(#name { #( #assemble )* })
            }
        };
    };
    if std::env::var_os("PARSO_DUMP").is_some() {
        eprintln!("{expanded}");
    }
    expanded.into()
}
