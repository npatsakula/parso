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
//!
//! Enums: externally tagged, the four forms byte-identical to the
//! serde `Ser` — unit `"Unit"`, newtype `{"Circle":2.5}`, tuple
//! `{"Pair":[-1,"x"]}`, struct `{"Rect":{"w":3,"h":4}}` — every
//! name through the shared escaper. The field/object emitters are
//! factored (D1): structs and struct variants share them verbatim.
//! `#[tag = "key"]` switches to the internally tagged form: the tag
//! pair first, then the fields (`{"type":"Rect","w":3,"h":4}`) —
//! the tag rides the same object body as one more leading field
//! block, so the braces and comma discipline stay in one place.

use crate::derive_read_json::parse_tag;
use crate::names::{convert_case, parse_rename_all};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Ident, Variant};

/// Lowers one field of a struct or struct variant to its COMPLETE
/// emission block (self-contained: comma, key through the shared
/// escaper, `:`, value — plain fields in place; `Option` fields only
/// under `Some`, absent for `None`, per the section law). Uses the
/// caller's `first` flag.
fn field_block(
    json_name: &str,
    val_ref: TokenStream2,
    opt_subject: TokenStream2,
    ty: &syn::Type,
    optional: bool,
    inner_ty: Option<&syn::Type>,
) -> TokenStream2 {
    let code = if optional {
        let inner = inner_ty.expect("Option has an inner type");
        write_expr(quote! { v }, inner)
    } else {
        write_expr(val_ref, ty)
    };
    let comma = quote! {
        if !first {
            ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Comma);
        }
        first = false;
        ::parso_json::__private::write_json_string(#json_name, out);
        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Colon);
    };
    if optional {
        quote! {{
            if let ::core::option::Option::Some(v) = #opt_subject {
                #comma
                #code
            }
        }}
    } else {
        quote! {{
            #comma
            #code
        }}
    }
}

/// The `{…}` body shared by structs and struct variants (D1): the
/// `{}` fast path, the `first` flag, and the self-contained field
/// blocks.
fn object_body(blocks: Vec<TokenStream2>) -> TokenStream2 {
    if blocks.is_empty() {
        return quote! { ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBrace); ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBrace); };
    }
    quote! {
        let mut first = true;
        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBrace);
        #(#blocks)*
        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBrace);
    }
}

/// The value expression: writes one value of type `ty` (a REFERENCE
/// expression — field places borrowed, or pattern bindings from
/// `match`/`&Option`/`&Vec` destructuring).
fn write_expr(val: TokenStream2, ty: &syn::Type) -> TokenStream2 {
    let path = match ty {
        syn::Type::Path(p) => p.clone(),
        _ => {
            return quote! {
                ::parso_json::WriteJson::write(&(#val), out)?;
            };
        }
    };
    // Tuples: `[a, b, …]` positionally (`val` is a reference
    // expression; each element is borrowed out of it).
    if let syn::Type::Tuple(tt) = ty {
        let mut parts: Vec<TokenStream2> = Vec::new();
        for (k, elem_ty) in tt.elems.iter().enumerate() {
            if k > 0 {
                parts.push(quote! { ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Comma); });
            }
            let ek = syn::Index::from(k);
            parts.push(write_expr(
                quote! { &((#val).#ek) },
                elem_ty,
            ));
        }
        let elems = quote! { #(#parts)* };
        return quote! {{
            ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBracket);
            #elems
            ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBracket);
        }};
    }
    let seg = path.path.segments.last().expect("non-empty path").clone();
    let id = seg.ident.to_string();
    // `val` is always a REFERENCE expression (a field place
    // borrowed, or a pattern binding from `&Option`/`&Vec`
    // iteration) — the arms deref what they need.
    match id.as_str() {
        "u8" | "u16" | "u32" | "u64" | "usize" => quote! {{
            ::parso_json::__private::write_u64(out, *#val as u64);
        }},
        "i8" | "i16" | "i32" | "i64" | "isize" => quote! {{
            ::parso_json::__private::write_i64(out, *#val as i64);
        }},
        "f32" | "f64" => quote! {{
            ::parso_json::__private::write_f64(out, *#val as f64)?;
        }},
        "bool" => quote! {{
            out.push_str(if *#val { "true" } else { "false" });
        }},
        "String" | "Cow" => quote! {{
            ::parso_json::__private::write_json_string(#val, out);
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
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Null);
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
                        .saturating_mul(::parso_json::__private::RECORD_HINT),
                );
                ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBracket);
                let mut first = true;
                for v in #val {
                    if !first {
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Comma);
                    }
                    first = false;
                    #elem
                }
                ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBracket);
            }}
        }
        _ => quote! {{
            ::parso_json::WriteJson::write(&(#val), out)?;
        }},
    }
}

/// One variant's classification (externally tagged).
enum VarKind {
    Unit,
    Newtype(syn::Type),
    Tuple(Vec<syn::Type>),
    /// (rust ident, json name, type, optional, inner type) per
    /// field.
    Struct(Vec<(Ident, String, syn::Type, bool, Option<syn::Type>)>),
}

struct Var {
    json_name: String,
    ident: Ident,
    kind: VarKind,
}

/// The `#[field = "…"]` rename (shared with ReadJson).
fn field_rename(attrs: &[syn::Attribute]) -> Result<Option<String>, syn::Error> {
    for a in attrs {
        if a.path().is_ident("field") {
            match &a.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    value:
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(s),
                            ..
                        }),
                    ..
                }) => return Ok(Some(s.value())),
                _ => return Err(syn::Error::new_spanned(a, "expected #[field = \"...\"]")),
            }
        }
    }
    Ok(None)
}

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let name = &input.ident;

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

    // `#[untagged]` is a CONTAINER attribute (serde's placement);
    // so is `#[tag = "…"]` (internally tagged), parsed by the read
    // side's one spelling of the gate.
    let untagged = input
        .attrs
        .iter()
        .any(|a| a.path().is_ident("untagged"));
    let tag = match parse_tag(&input.attrs) {
        Ok(t) => t,
        Err(e) => return e.to_compile_error().into(),
    };
    let body: TokenStream2 = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => {
                if tag.is_some() {
                    return syn::Error::new(
                        name.span(),
                        "#[tag = \"...\"] is an enum container \
                         attribute (internally tagged enums)",
                    )
                    .to_compile_error()
                    .into();
                }
                let case = match parse_rename_all(&input.attrs) {
                    Ok(c) => c,
                    Err(e) => return e.to_compile_error().into(),
                };
                let mut entries = Vec::new();
                for fld in &f.named {
                    let ident =
                        fld.ident.as_ref().expect("named fields");
                    let renamed = match field_rename(&fld.attrs) {
                        Ok(r) => r,
                        Err(e) => return e.to_compile_error().into(),
                    };
                    let json_name = renamed
                        .or_else(|| {
                            case.and_then(|c| {
                                convert_case(&syn::ext::IdentExt::unraw(ident).to_string(), c)
                            })
                        })
                        .unwrap_or_else(|| syn::ext::IdentExt::unraw(ident).to_string());
                    let ident = fld.ident.as_ref().expect("named");
                    let (optional, inner) = option_inner(&fld.ty);
                    entries.push(field_block(
                        &json_name,
                        quote! { &self.#ident },
                        quote! { &self.#ident },
                        &fld.ty,
                        optional,
                        inner.as_ref(),
                    ));
                }
                object_body(entries)
            }
            _ => {
                return syn::Error::new(
                    name.span(),
                    "WriteJson derives on structs with named fields \
                     or enums",
                )
                .to_compile_error()
                .into();
            }
        },
        Data::Enum(e) => {
            let built = if untagged {
                untagged_body(name, e)
            } else if let Some(tag) = &tag {
                tagged_write_body(name, e, &input.attrs, tag)
            } else {
                enum_body(name, e, &input.attrs)
            };
            match built {
                Ok(b) => b,
                Err(err) => return err.to_compile_error().into(),
            }
        }
        _ => {
            return syn::Error::new(
                name.span(),
                "WriteJson derives on structs or enums",
            )
            .to_compile_error()
            .into();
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
                    #body
                    ::core::result::Result::Ok(())
                }
            }
        };
    };
    expanded.into()
}

/// `Option<T>` → `(true, Some(T))`; everything else `(false, None)`.
fn option_inner(ty: &syn::Type) -> (bool, Option<syn::Type>) {
    if let syn::Type::Path(p) = ty
        && let Some(seg) = p.path.segments.last()
        && seg.ident == "Option"
        && let syn::PathArguments::AngleBracketed(args) =
            &seg.arguments
        && args.args.len() == 1
        && let Some(syn::GenericArgument::Type(inner)) =
            args.args.first()
    {
        (true, Some(inner.clone()))
    } else {
        (false, None)
    }
}

/// The untagged write: the payload alone, no tag (the read side's
/// mirror — a format property, json's self-delimiting values; binary
/// formats where tagless payloads are ambiguous do not offer this).
fn untagged_body(
    name: &Ident,
    e: &syn::DataEnum,
) -> Result<TokenStream2, syn::Error> {
    let mut arms = Vec::new();
    for v in &e.variants {
        let vident = &v.ident;
        match &v.fields {
            Fields::Unnamed(u) if u.unnamed.len() == 1 => {
                let ty = &u.unnamed[0].ty;
                let code = write_expr(quote! { f0 }, ty);
                arms.push(quote! {
                    #name::#vident(f0) => { #code }
                });
            }
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "untagged enums take NEWTYPE variants only",
                ));
            }
        }
    }
    Ok(quote! {
        match self {
            #( #arms )*
        }
    })
}

/// The internally tagged write (`#[tag = "key"]`): the tag pair
/// first, then the variant's fields — the tag is synthesized as one
/// more LEADING field block, so the braces, the `first` flag, and
/// the comma discipline all stay in `object_body` (one spelling).
/// Unit variants write exactly `{"type":"Unit"}`; empty struct
/// variants the same. Newtype/tuple variants error — the read
/// side's gate, one attribute meaning one shape on both derives.
fn tagged_write_body(
    name: &Ident,
    e: &syn::DataEnum,
    enum_attrs: &[syn::Attribute],
    tag: &str,
) -> Result<TokenStream2, syn::Error> {
    if e.variants.is_empty() {
        return Err(syn::Error::new(
            name.span(),
            "WriteJson derives on enums with at least one variant",
        ));
    }
    let case = parse_rename_all(enum_attrs)?;
    let vars: Vec<Var> = e
        .variants
        .iter()
        .map(|v| parse_variant(v, case))
        .collect::<Result<_, _>>()?;
    let mut seen = std::collections::BTreeSet::new();
    for v in &vars {
        if !seen.insert(v.json_name.clone()) {
            return Err(syn::Error::new(
                v.ident.span(),
                format!("duplicate variant name `{}`", v.json_name),
            ));
        }
    }
    for v in &vars {
        if !matches!(v.kind, VarKind::Unit | VarKind::Struct(_)) {
            return Err(syn::Error::new(
                v.ident.span(),
                "internally tagged enums (`#[tag]`) take UNIT and \
                 STRUCT variants only — a newtype/tuple payload \
                 cannot merge into the tag object",
            ));
        }
        if let VarKind::Struct(fields) = &v.kind {
            for f in fields {
                if f.1 == tag {
                    return Err(syn::Error::new(
                        f.0.span(),
                        format!(
                            "the tag key `{tag}` collides with a field \
                             of variant `{v}` — the write would emit \
                             the key twice",
                            v = v.ident,
                        ),
                    ));
                }
            }
        }
    }
    let arms = vars.iter().map(|v| {
        let vident = &v.ident;
        let path = quote! { #name::#vident };
        let vname = &v.json_name;
        // the leading tag pair — a field block's comma discipline
        // over a string "value"
        let tag_block = quote! {{
            if !first {
                ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Comma);
            }
            first = false;
            ::parso_json::__private::write_json_string(#tag, out);
            ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Colon);
            ::parso_json::__private::write_json_string(#vname, out);
        }};
        match &v.kind {
            VarKind::Unit => {
                let inner = object_body(vec![tag_block]);
                quote! { #path => { #inner } }
            }
            VarKind::Struct(fields) => {
                let pats = fields.iter().map(|f| {
                    let id = &f.0;
                    quote! { #id }
                });
                let pat = quote! { { #( #pats ),* } };
                let mut blocks = vec![tag_block];
                for f in fields {
                    let id = &f.0;
                    blocks.push(field_block(
                        &f.1,
                        quote! { #id },
                        quote! { #id },
                        &f.2,
                        f.3,
                        f.4.as_ref(),
                    ));
                }
                let inner = object_body(blocks);
                quote! { #path #pat => { #inner } }
            }
            _ => unreachable!("gated above"),
        }
    });
    Ok(quote! {
        match self {
            #( #arms )*
        }
    })
}

/// The externally tagged four-form `match` (D1: struct variants ride
/// the shared object_body).
fn enum_body(
    name: &Ident,
    e: &syn::DataEnum,
    enum_attrs: &[syn::Attribute],
) -> Result<TokenStream2, syn::Error> {
    if e.variants.is_empty() {
        return Err(syn::Error::new(
            name.span(),
            "WriteJson derives on enums with at least one variant",
        ));
    }
    let case = parse_rename_all(enum_attrs)?;
    let vars: Vec<Var> = e
        .variants
        .iter()
        .map(|v| parse_variant(v, case))
        .collect::<Result<_, _>>()?;
    let mut seen = std::collections::BTreeSet::new();
    for v in &vars {
        if !seen.insert(v.json_name.clone()) {
            return Err(syn::Error::new(
                v.ident.span(),
                format!("duplicate variant name `{}`", v.json_name),
            ));
        }
    }
    let arms = vars.iter().map(|v| {
        let vname = &v.json_name;
        let vident = &v.ident;
        let path = quote! { #name::#vident };
        // Bindings under `match self` (`self: &Self`) are
        // references — exactly what write_expr expects.
        match &v.kind {
            VarKind::Unit => quote! {
                #path => {
                    ::parso_json::__private::write_json_string(#vname, out);
                }
            },
            VarKind::Newtype(ty) => {
                let code = write_expr(quote! { f0 }, ty);
                quote! {
                    #path(f0) => {
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBrace);
                        ::parso_json::__private::write_json_string(#vname, out);
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Colon);
                        #code
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBrace);
                    }
                }
            }
            VarKind::Tuple(tys) => {
                let idents: Vec<Ident> = (0..tys.len())
                    .map(|k| format_ident!("f{k}"))
                    .collect();
                let pat = quote! { #(#idents),* };
                // `{"V":[ e0 , e1 … ]}` — commas between elements;
                // the bindings ARE the idents (references).
                let mut parts: Vec<TokenStream2> = Vec::new();
                for (k, ty) in tys.iter().enumerate() {
                    if k > 0 {
                        parts.push(quote! { ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Comma); });
                    }
                    let id = &idents[k];
                    parts.push(write_expr(quote! { #id }, ty));
                }
                let elems = quote! { #(#parts)* };
                quote! {
                    #path(#pat) => {
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBrace);
                        ::parso_json::__private::write_json_string(#vname, out);
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Colon); ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBracket);
                        #elems
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBracket); ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBrace);
                    }
                }
            }
            VarKind::Struct(fields) => {
                // The pattern binds the REAL field names (match
                // ergonomics make them references).
                let pats = fields.iter().map(|f| {
                    let id = &f.0;
                    quote! { #id }
                });
                let pat = quote! { { #( #pats ),* } };
                let entries = fields.iter().map(|f| {
                    let id = &f.0;
                    field_block(
                        &f.1,
                        quote! { #id },
                        quote! { #id },
                        &f.2,
                        f.3,
                        f.4.as_ref(),
                    )
                });
                let inner = object_body(entries.collect());
                quote! {
                    #path #pat => {
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::LBrace);
                        ::parso_json::__private::write_json_string(#vname, out);
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::Colon);
                        #inner
                        ::parso_json::spell!(out, ::parso_json::__private::json_grammar::spelling::RBrace);
                    }
                }
            }
        }
    });
    Ok(quote! {
        match self {
            #( #arms )*
        }
    })
}

fn parse_variant(
    v: &Variant,
    case: Option<crate::names::Case>,
) -> Result<Var, syn::Error> {
    let json_name = field_rename(&v.attrs)?
        .or_else(|| {
            case.and_then(|c| convert_case(&syn::ext::IdentExt::unraw(&v.ident).to_string(), c))
        })
        .unwrap_or_else(|| syn::ext::IdentExt::unraw(&v.ident).to_string());
    let kind = match &v.fields {
        Fields::Unit => VarKind::Unit,
        Fields::Unnamed(u) => {
            let mut tys = Vec::new();
            for f in &u.unnamed {
                tys.push(f.ty.clone());
            }
            if tys.len() == 1 {
                VarKind::Newtype(tys.remove(0))
            } else {
                VarKind::Tuple(tys)
            }
        }
        Fields::Named(n) => {
            let mut fields = Vec::new();
            for f in &n.named {
                let ident =
                    f.ident.as_ref().expect("named fields have idents");
                let fname = match field_rename(&f.attrs)? {
                    Some(n) => n,
                    None => case
                        .and_then(|c| {
                            convert_case(&syn::ext::IdentExt::unraw(ident).to_string(), c)
                        })
                        .unwrap_or_else(|| syn::ext::IdentExt::unraw(ident).to_string()),
                };
                let (optional, inner) = option_inner(&f.ty);
                let ident =
                    f.ident.clone().expect("named fields have idents");
                fields.push((ident, fname, f.ty.clone(), optional, inner));
            }
            VarKind::Struct(fields)
        }
    };
    Ok(Var {
        json_name,
        ident: v.ident.clone(),
        kind,
    })
}

#[cfg(test)]
mod field_attr_tests {
    use super::field_rename;

    /// A `#[field]` that is no `#[field = "…"]` is refused, under the
    /// attribute. It was once taken as a rename to the empty name, and a
    /// struct with only `WriteJson` derived wrote `"":` for the field.
    #[test]
    fn a_malformed_field_attribute_is_an_error() {
        let named = |src: &str| -> syn::Field {
            let s: syn::DeriveInput = syn::parse_str(&format!("struct S {{ {src} }}")).unwrap();
            let syn::Data::Struct(s) = s.data else { unreachable!("a struct") };
            s.fields.into_iter().next().unwrap()
        };
        assert_eq!(field_rename(&named("#[field = \"n\"] x: u8").attrs).unwrap(), Some("n".to_string()));
        assert_eq!(field_rename(&named("x: u8").attrs).unwrap(), None);
        for bad in ["#[field(nonsense)] x: u8", "#[field] x: u8", "#[field = 3] x: u8"] {
            let e = field_rename(&named(bad).attrs).unwrap_err();
            assert_eq!(e.to_string(), "expected #[field = \"...\"]", "{bad}");
        }
    }
}
