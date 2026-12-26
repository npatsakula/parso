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
//!
//! Enums (externally tagged): a bare string names a UNIT variant; a
//! one-entry object `{"Tag": …}` names the others with the payload
//! by kind (newtype value, tuple positional array, struct-variant
//! body through the shared object walk). The tag object pushes a
//! depth+path frame — recursive newtype enums (`E::N(Box<E>)`)
//! would otherwise recurse with no depth increment (a stack overflow
//! before any guard), and the frame keeps the maintained path
//! agreeing with the batch's reconstructed one (`.shape.Rect.w`).

use crate::names::{convert_case, parse_rename_all};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Ident, Variant};

/// One field of a struct or struct variant.
struct Field {
    ident: Ident,
    json_name: String,
    /// Read-accepted alternative spellings (write stays canonical).
    aliases: Vec<String>,
    /// `#[default]` / `#[default = "path"]` — absent fields route
    /// here instead of erroring.
    default: Option<syn::Path>,
    ty: syn::Type,
    optional: bool,
    inner_ty: Option<syn::Type>,
}

/// Key-signature arms (D2): dispatch by (first content byte, quoted
/// length), every member of a shared-signature group guarded by an
/// exact content check (the unguarded-first-arm bug the section law
/// caught). Returns the `(byte, len)` match arms and their decoded
/// twins for the escaped cold path.
fn sig_arms(
    entries: Vec<(String, TokenStream2)>,
) -> (Vec<TokenStream2>, Vec<TokenStream2>) {
    let mut sig_counts: std::collections::BTreeMap<(u8, u32), usize> =
        std::collections::BTreeMap::new();
    for (n, _) in &entries {
        let b = n.as_bytes();
        *sig_counts.entry((b[0], b.len() as u32)).or_insert(0) += 1;
    }
    let mut arms = Vec::new();
    let mut decoded = Vec::new();
    for (n, body) in entries {
        let b = n.as_bytes();
        let first = b[0];
        // u32: the signature arithmetic is over token offsets
        let len = b.len() as u32;
        let guard = if sig_counts[&(first, len)] > 1 {
            quote! { if cur.key_content_is(ks, ke, #n) }
        } else {
            quote! {}
        };
        arms.push(quote! { (#first, #len) #guard => { #body } });
        decoded.push(quote! { #n => { #body } });
    }
    (arms, decoded)
}

/// The object walk (D3): pull `{`, the key loop (signature dispatch,
/// escaped cold path, unknown-key skip, duplicate/missing checks),
/// `}`, and `Ok(#ctor)`. Shared verbatim by structs and struct
/// variants — the subtlest emitted code in the crate has one
/// spelling.
fn object_walk(
    life: &syn::Lifetime,
    ctor: TokenStream2,
    fs: &[Field],
    deny_unknown: bool,
) -> TokenStream2 {
    // Optional fields accumulate their INNER type (the Option the
    // user wrote is the accumulator's own — `Option<T>` fields read
    // `T` under the null check).
    let acc_decls: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let t = f.inner_ty.as_ref().unwrap_or(&f.ty);
            quote! {
                let mut #i: ::core::option::Option<#t> =
                    ::core::option::Option::None;
            }
        })
        .collect();
    let entries: Vec<_> = fs
        .iter()
        .map(|f| {
            let acc = &f.ident;
            let n = &f.json_name;
            let expr = val_expr(
                life,
                f.inner_ty.as_ref().unwrap_or(&f.ty),
            );
            let null_check = if f.optional {
                quote! {
                    if cur.peek_raw().kind == 10 {
                        let m = concat!(
                            "null where a value was expected for `",
                            #n, "`"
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
                    return ::core::result::Result::Err(
                        cur.error_here(m),
                    );
                }
                cur.f_key(#n);
                #null_check
                #acc = ::core::option::Option::Some(#expr);
            };
            let mut es = vec![(n.clone(), body.clone())];
            // aliases: same body, their own spellings (read-only —
            // write stays canonical, so the section law holds)
            for a in &f.aliases {
                es.push((a.clone(), body.clone()));
            }
            es
        })
        .collect::<Vec<_>>()
        .concat();
    let (arms, decoded_arms) = sig_arms(entries);
    let assemble: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let n = &f.json_name;
            if f.optional {
                quote! { #i: #i, }
            } else if let Some(p) = &f.default {
                quote! { #i: #i.unwrap_or_else(|| #p::default()), }
            } else {
                quote! { #i: #i.ok_or_else(|| cur.error_here(
                    concat!("missing field `", #n, "`"),
                ))?, }
            }
        })
        .collect();
    let assemble_ctor = quote! { #ctor { #( #assemble )* } };
    quote! {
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
                        cur.tok_err(t, "expected a string key"),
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
                        // escaped known spellings dispatch cold
                        // (pull mode cannot restart an object);
                        // anything else skips at the token level —
                        // or errors, in strict-schema mode
                        let raw = cur.borrow_range(ks, ke);
                        if raw.as_bytes().contains(&b'\\') {
                            let key =
                                ::parso_json::unescape_value(raw)?
                                    .into_owned();
                            match key.as_str() {
                                #( #decoded_arms )*
                                _ => {
                                    if #deny_unknown {
                                        return ::core::result::Result::Err(
                                            cur.error_here(
                                                ::std::format!(
                                                    "unknown field `{}`",
                                                    key,
                                                ),
                                            ),
                                        );
                                    }
                                    cur.skip_value()?
                                }
                            }
                        } else if #deny_unknown {
                            return ::core::result::Result::Err(
                                cur.error_here(::std::format!(
                                    "unknown field `{}`",
                                    raw,
                                )),
                            );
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
                                    t, "expected a string key",
                                ),
                            );
                        }
                        continue 'fields;
                    }
                    3 => break 'fields,
                    _ => {
                        return ::core::result::Result::Err(
                            cur.tok_err(s, "expected ',' or '}'"),
                        )
                    }
                }
            }
        }
        cur.f_exit();
        ::core::result::Result::Ok(#assemble_ctor)
    }
}

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let name = &input.ident;

    // The trait lifetime: the type's own when it has exactly one, a
    // fresh 'i otherwise; other params echo alongside.
    let trait_life = match input.generics.lifetimes().collect::<Vec<_>>()
        .as_slice()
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

    // `#[untagged]` is a CONTAINER attribute (serde's placement).
    let untagged = input
        .attrs
        .iter()
        .any(|a| a.path().is_ident("untagged"));
    let (read_body, slow_body) = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => {
                let case = match parse_rename_all(&input.attrs) {
                    Ok(c) => c,
                    Err(e) => return e.to_compile_error().into(),
                };
                let fs: Vec<Field> = f
                    .named
                    .iter()
                    .map(|fld| parse_field(fld, case))
                    .collect::<Result<_, _>>()
                    .unwrap_or_else(|e| {
                        panic!("field parse: {e}")
                    });
                (
                    struct_bodies(
                        &trait_life,
                        name,
                        &fs,
                        has_deny_unknown(&input.attrs),
                    ),
                    Option::<TokenStream2>::None,
                )
            }
            _ => {
                return syn::Error::new(
                    name.span(),
                    "ReadJson derives on structs with named fields \
                     or enums",
                )
                .to_compile_error()
                .into();
            }
        },
        Data::Enum(e) => {
            let built = if untagged {
                untagged_body(&trait_life, name, e, &input.attrs)
            } else {
                enum_body(&trait_life, name, e, &input.attrs)
            };
            match built {
                Ok(b) => (b, None),
                Err(err) => return err.to_compile_error().into(),
            }
        }
        _ => {
            return syn::Error::new(
                name.span(),
                "ReadJson derives on structs or enums",
            )
            .to_compile_error()
            .into();
        }
    };

    // The driver-tier twin over any source — the escaped-key cold
    // path's shape and a differential target (structs only; enum
    // decoded arms are inline at both dispatch sites).
    let slow_fn = format_ident!(
        "__parso_read_json_slow_{}",
        name.to_string().to_lowercase(),
    );
    let slow = match slow_body {
        Some(b) => quote! {
            #[allow(dead_code)]
            fn #slow_fn<#generic_params, S: ::parso_json::JsonSource<#trait_life>>(
                cur: &mut ::parso_json::JsonTyped<#trait_life, S>,
            ) -> ::core::result::Result<#name #ty_generics, ::parso_json::Error> {
                #b
            }
        },
        None => quote! {},
    };

    let expanded = quote! {
        const _: () = {
            impl<#generic_params> ::parso_json::ReadJson<#trait_life>
            for #name #ty_generics #where_clause {
                fn read<S: ::parso_json::JsonSource<#trait_life>>(
                    cur: &mut ::parso_json::JsonTyped<#trait_life, S>,
                ) -> ::core::result::Result<#name #ty_generics, ::parso_json::Error> {
                    #read_body
                }
            }

            #slow
        };
    };
    expanded.into()
}

/// The struct read + its driver-tier twin body.
fn struct_bodies(
    life: &syn::Lifetime,
    name: &Ident,
    fs: &[Field],
    deny_unknown: bool,
) -> TokenStream2 {
    object_walk(life, quote! { #name }, fs, deny_unknown)
}

fn parse_field(
    f: &syn::Field,
    case: Option<crate::names::Case>,
) -> Result<Field, syn::Error> {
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
                    return Err(syn::Error::new(
                        proc_macro2::Span::call_site(),
                        "expected #[field = \"...\"]",
                    ));
                }
            }
        }
    }
    let ident = f.ident.clone().expect("named fields have idents");
    let json_name = rename
        .or_else(|| {
            case.and_then(|c| {
                convert_case(&ident.to_string(), c).or_else(|| {
                    let _ = ident;
                    None
                })
            })
        })
        .unwrap_or_else(|| ident.to_string());
    if let Some(c) = case
        && json_name.is_empty()
    {
        return Err(syn::Error::new(
            ident.span(),
            "the field name converts to nothing under \
             #[rename_all] (name it explicitly with #[field])",
        ));
    }
    let mut aliases = Vec::new();
    let mut default = None;
    for a in &f.attrs {
        if a.path().is_ident("alias") {
            match &a.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    value:
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(s),
                            ..
                        }),
                    ..
                }) => aliases.push(s.value()),
                _ => {
                    return Err(syn::Error::new(
                        proc_macro2::Span::call_site(),
                        "expected #[alias = \"...\"]",
                    ))
                }
            }
        } else if a.path().is_ident("default") {
            default = Some(match &a.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    value:
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(s),
                            ..
                        }),
                    ..
                }) => syn::parse_str::<syn::Path>(&s.value())?,
                _ => {
                    let mut p: syn::Path =
                        syn::parse_str("Default").unwrap();
                    let seg = p.segments.last_mut().unwrap();
                    let _ = seg;
                    syn::parse_str("::core::default::Default")
                        .unwrap()
                }
            });
        }
    }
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
    Ok(Field {
        ident,
        json_name,
        aliases,
        default,
        ty: f.ty.clone(),
        optional,
        inner_ty,
    })
}

// ---- untagged ambiguity analysis -----------------------------------
//
// The section law is a CONSTRUCTION guarantee, not a corpus: an
// untagged enum whose variant set breaks `read(write(v)) == v` is
// rejected at derive time, exactly as `grammar!` rejects ambiguous
// CFGs. The soundness condition for first-match-wins: for variants
// j < k,
//     write-language(W_k) ∩ read-language(R_j) = ∅
// — otherwise a write of variant k re-reads as variant j. Decidable
// over the closed inventory the derive lowers (float WRITES always
// carry '.'/'e' — the `.0` rule — so int and float write-texts never
// overlap, which is why u64-before-f64 is sound and f64-before-u64
// is not). Opaque payloads (the trait fallback) are Unknown — the
// pair is then rejected unless the spellings differ AND the enum
// carries `#[allow_undecided]`; identical spellings always error.

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Null,
    Bool,
    Str,
    /// Number texts: `int` = integer spellings, `float` =
    /// float-carrying spellings ('.'/'e'). Disjoint classes — a
    /// float READ accepts both, a float WRITE emits only floats.
    Num { int: bool, float: bool },
    /// `[elem; min..=max]` (Vec: 0..∞; tuple: exact).
    Arr { elem: Box<Shape>, min: u32, max: u32 },
    /// `{key: shape}` — reads accept superfluous keys; writes emit
    /// these (Option fields when `Some`).
    Obj(Vec<(String, Shape)>),
    /// `null` ∪ the inner shape (Option).
    Opt(Box<Shape>),
    /// An opaque payload riding the trait fallback — undecided.
    Unknown,
}

const SHAPE_INF: u32 = u32::MAX;

fn shape_arg(seg: &syn::PathSegment) -> Option<&syn::Type> {
    match &seg.arguments {
        syn::PathArguments::AngleBracketed(a) if a.args.len() == 1 => {
            match a.args.first() {
                Some(syn::GenericArgument::Type(t)) => Some(t),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Shape {
    fn read(ty: &syn::Type) -> Shape {
        Self::walk(ty, false)
    }
    fn write(ty: &syn::Type) -> Shape {
        Self::walk(ty, true)
    }

    fn walk(ty: &syn::Type, writing: bool) -> Shape {
        let ty = match ty {
            syn::Type::Reference(r) => &r.elem,
            t => t,
        };
        let path = match ty {
            syn::Type::Path(p) => p,
            _ => return Shape::Unknown,
        };
        let seg = match path.path.segments.last() {
            Some(s) => s,
            None => return Shape::Unknown,
        };
        match seg.ident.to_string().as_str() {
            "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16"
            | "i32" | "i64" | "isize" => Shape::Num {
                int: true,
                float: false,
            },
            // reads accept any number text; writes emit floats only
            // (the `.0` rule guarantees the carry)
            "f32" | "f64" => Shape::Num {
                int: !writing,
                float: true,
            },
            "bool" => Shape::Bool,
            "String" | "Cow" => Shape::Str,
            "Box" => match shape_arg(seg) {
                Some(inner) => Self::walk(inner, writing),
                None => Shape::Unknown,
            },
            "Option" => match shape_arg(seg) {
                Some(inner) => Shape::Opt(Box::new(Self::walk(
                    inner,
                    writing,
                ))),
                None => Shape::Unknown,
            },
            "Vec" => match shape_arg(seg) {
                Some(inner) => Shape::Arr {
                    elem: Box::new(Self::walk(inner, writing)),
                    min: 0,
                    max: SHAPE_INF,
                },
                None => Shape::Unknown,
            },
            _ => Shape::Unknown,
        }
    }
}

/// Non-empty intersection with a human witness, or `None` (empty or
/// undecided — only a proven witness errors).
fn shape_overlap(a: &Shape, b: &Shape) -> Option<String> {
    match (a, b) {
        (Shape::Unknown, _) | (_, Shape::Unknown) => None,
        (Shape::Null, Shape::Null) => Some("null".into()),
        (Shape::Opt(inner), other) => {
            shape_overlap(&Shape::Null.clone(), other).or_else(|| {
                shape_overlap(inner, other)
            })
        }
        (other, Shape::Opt(inner)) => {
            shape_overlap(other, &Shape::Null.clone()).or_else(|| {
                shape_overlap(other, inner)
            })
        }
        (Shape::Bool, Shape::Bool) => Some("true".into()),
        (Shape::Str, Shape::Str) => Some("a string".into()),
        (
            Shape::Num { int: i1, float: f1 },
            Shape::Num { int: i2, float: f2 },
        ) => {
            if *i1 && *i2 {
                Some("an integer".into())
            } else if *f1 && *f2 {
                Some("a float".into())
            } else {
                None
            }
        }
        (
            Shape::Arr { elem: e1, min: m1, max: x1 },
            Shape::Arr { elem: e2, min: m2, max: x2 },
        ) => {
            let lo = (*m1).max(*m2);
            let hi = (*x1).min(*x2);
            if lo > hi {
                return None;
            }
            if lo == 0 {
                // the empty array witnesses every pair of array
                // shapes with min 0
                return Some("`[]`".into());
            }
            let w = shape_overlap(e1, e2)?;
            Some(format!("an array of {w}"))
        }
        (Shape::Obj(k1), Shape::Obj(k2)) => {
            // a write of k1 emits its keys; a read of k2 requires
            // k2's — nonempty iff every k2 key is emittable with an
            // overlapping value
            let mut witness = Vec::new();
            for (key, rj) in k2 {
                let wk = k1
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, s)| s)?;
                let w = shape_overlap(wk, rj)?;
                witness.push(format!("{key}: {w}"));
            }
            if witness.is_empty() && !k2.is_empty() {
                return None;
            }
            Some(format!("an object with {}", witness.join(", ")))
        }
        _ => None,
    }
}

#[cfg(test)]
impl Shape {
    /// The element kind of an Arr (test introspection).
    fn elem_kind(&self) -> Option<Shape> {
        match self {
            Shape::Arr { elem, .. } => Some((**elem).clone()),
            _ => None,
        }
    }
}

/// The payload's token spelling (the identity catch — works for
/// opaque types the shapes cannot see).
fn type_spelling(ty: &syn::Type) -> String {
    quote::ToTokens::to_token_stream(ty).to_string()
}

/// only, declaration order, first match wins — each try rewinds the
/// cursor (position, depth, frames, sticky) before the next. The
/// write side is the payload without a tag.
fn untagged_body(
    life: &syn::Lifetime,
    name: &Ident,
    e: &syn::DataEnum,
    enum_attrs: &[syn::Attribute],
) -> Result<TokenStream2, syn::Error> {
    let case = parse_rename_all(enum_attrs)?;
    let variants: Vec<&Variant> = e.variants.iter().collect();
    if variants.is_empty() {
        return Err(syn::Error::new(
            name.span(),
            "ReadJson derives on enums with at least one variant",
        ));
    }
    let mut arms: Vec<(Ident, syn::Type, Ident)> = Vec::new();
    for v in &variants {
        let vident = v.ident.clone();
        match &v.fields {
            Fields::Unnamed(u) if u.unnamed.len() == 1 => {
                let ty = &u.unnamed[0].ty;
                arms.push((vident.clone(), ty.clone(), vident));
            }
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "untagged enums take NEWTYPE variants only \
                     (one payload type per variant to try)",
                ));
            }
        }
    }
    // ---- the construction gate -----------------------------------
    // Soundness for first-match-wins: for j < k,
    // W(variant_k) ∩ R(variant_j) = ∅. A proven overlap is a
    // compile error with the witness; an undecided pair (opaque
    // payloads) is rejected unless the enum carries
    // `#[allow_undecided]`; identical spellings always error.
    // enum-level container attribute
    let allow_undecided = enum_attrs
        .iter()
        .any(|a| a.path().is_ident("allow_undecided"));
    for (k, (_, ty_k, vident_k)) in arms.iter().enumerate() {
        let w_k = Shape::write(ty_k);
        for (j, (_, ty_j, vident_j)) in arms.iter().enumerate() {
            if j >= k {
                continue;
            }
            if type_spelling(ty_k) == type_spelling(ty_j) {
                return Err(syn::Error::new(
                    vident_k.span(),
                    format!(
                        "untagged variant `{k}` is unreachable: its \
                         payload is identical to `{j}`'s — every \
                         write of `{k}` re-reads as `{j}`, breaking \
                         the section law `read(write(v)) == v` \
                         (differentiate the payloads)",
                        k = vident_k,
                        j = vident_j,
                    ),
                ));
            }
            let undecided = matches!(
                (w_k.clone(), Shape::read(ty_j)),
                (Shape::Unknown, _) | (_, Shape::Unknown)
            );
            if undecided {
                if !allow_undecided {
                    return Err(syn::Error::new(
                        vident_k.span(),
                        format!(
                            "untagged variants `{j}` and `{k}` cannot \
                             be proven disjoint (opaque payloads) — if \
                             you know their reads never overlap, add \
                             `#[allow_undecided]` to the enum; \
                             otherwise the section law is not \
                             guaranteed",
                            j = vident_j,
                            k = vident_k,
                        ),
                    ));
                }
                continue;
            }
            if let Some(witness) =
                shape_overlap(&w_k, &Shape::read(ty_j))
            {
                return Err(syn::Error::new(
                    vident_k.span(),
                    format!(
                        "untagged variant `{k}` is shadowed by `{j}`: \
                         its writes re-read as `{j}` (both accept \
                         {witness}), breaking the section law \
                         `read(write(v)) == v` — reorder or \
                         differentiate",
                        k = vident_k,
                        j = vident_j,
                    ),
                ));
            }
        }
    }
    let n = arms.len();
    let name_str = name.to_string();
    // nested tries: each rewinds before the next; the last reports
    let mut out = quote! {};
    for (k, (vident, ty, _)) in arms.iter().enumerate() {
        let is_last = k + 1 == n;
        let read_one = quote! {
            <#ty as ::parso_json::ReadJson<#life>>::read(cur)
        };
        if is_last {
            out = quote! {
                #out
                match #read_one {
                    ::core::result::Result::Ok(v) => {
                        ::core::result::Result::Ok(#name::#vident(v))
                    }
                    ::core::result::Result::Err(last) => {
                        let _ = last;
                        return ::core::result::Result::Err(
                            cur.error_here(
                                ::std::format!(
                                    "no variant of untagged enum \
                                     `{}` matched (tried {})",
                                    #name_str, #n,
                                ),
                            ),
                        );
                    }
                }
            };
        } else {
            out = quote! {
                #out
                {
                    let __mark = cur.checkpoint();
                    match #read_one {
                        ::core::result::Result::Ok(v) => {
                            return ::core::result::Result::Ok(
                                #name::#vident(v),
                            );
                        }
                        ::core::result::Result::Err(first) => {
                            let _ = first;
                            cur.rewind(__mark);
                        }
                    }
                }
            };
        }
    }
    Ok(quote! { #out })
}

/// `#[deny_unknown]` — strict-schema mode.
fn has_deny_unknown(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("deny_unknown"))
}

// ---- the enum lowering ----------------------------------------------

enum VarKind {
    Unit,
    Newtype(syn::Type),
    Tuple(Vec<syn::Type>),
    Struct(Vec<Field>),
}

struct Var {
    json_name: String,
    ident: Ident,
    kind: VarKind,
}

fn parse_variant(
    v: &Variant,
    case: Option<crate::names::Case>,
) -> Result<Var, syn::Error> {
    let mut rename: Option<String> = None;
    for a in &v.attrs {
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
                    return Err(syn::Error::new(
                        proc_macro2::Span::call_site(),
                        "expected #[field = \"...\"]",
                    ));
                }
            }
        }
    }
    let json_name = rename
        .or_else(|| {
            case.and_then(|c| convert_case(&v.ident.to_string(), c))
        })
        .unwrap_or_else(|| v.ident.to_string());
    if let Some(c) = case
        && json_name.is_empty()
    {
        let _ = c;
        return Err(syn::Error::new(
            v.ident.span(),
            "the variant name converts to nothing under \
             #[rename_all] (name it explicitly with #[field])",
        ));
    }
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
                fields.push(parse_field(f, case)?);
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

/// The two-shape enum read: bare string → unit variants; one-entry
/// object → per-kind payload. The tag object pushes a depth+path
/// frame (recursive `E::N(Box<E>)` would otherwise recurse
/// unguarded — a stack overflow before any limit fires).
fn enum_body(
    life: &syn::Lifetime,
    name: &Ident,
    e: &syn::DataEnum,
    enum_attrs: &[syn::Attribute],
) -> Result<TokenStream2, syn::Error> {
    if e.variants.is_empty() {
        return Err(syn::Error::new(
            name.span(),
            "ReadJson derives on enums with at least one variant",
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
    let expected: String = vars
        .iter()
        .map(|v| format!("`{}`", v.json_name))
        .collect::<Vec<_>>()
        .join(", ");

    // ---- shape 1: the bare string names a UNIT variant ----------
    let string_entries: Vec<_> = vars
        .iter()
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let body = match &v.kind {
                VarKind::Unit => quote! {
                    ::core::result::Result::Ok(#path)
                },
                _ => quote! {
                    ::core::result::Result::Err(
                        cur.err_span(t, "expected a unit variant"),
                    )
                },
            };
            (v.json_name.clone(), body)
        })
        .collect();
    let (string_arms, string_decoded) = sig_arms(string_entries);
    let string_dispatch = quote! {
        let ks = t.start + 1;
        let ke = t.start + t.len - 1;
        match (cur.byte_at(ks), ke - ks) {
            #( #string_arms )*
            _ => {
                let raw = cur.borrow_range(ks, ke);
                let name = if raw.as_bytes().contains(&b'\\') {
                    ::parso_json::unescape_value(raw)?.into_owned()
                } else {
                    raw.to_owned()
                };
                match name.as_str() {
                    #( #string_decoded )*
                    _ => {
                        return ::core::result::Result::Err(
                            cur.err_span(
                                t,
                                ::std::format!(
                                    "unknown variant `{}`, \
                                     expected one of {}",
                                    name, #expected,
                                ),
                            ),
                        );
                    }
                }
            }
        }
    };

    // ---- shape 2: the one-entry object --------------------------
    let object_entries: Vec<_> = vars
        .iter()
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let vname = &v.json_name;
            let body = match &v.kind {
                VarKind::Unit => quote! {{
                    // object form never carries a unit variant
                    // (Stream: "expected a newtype variant")
                    return ::core::result::Result::Err(
                        cur.error_here("expected a newtype variant"),
                    );
                }},
                VarKind::Newtype(ty) => {
                    let expr = val_expr(life, ty);
                    quote! {{
                        cur.f_key(#vname);
                        #path(#expr)
                    }}
                }
                VarKind::Tuple(tys) => {
                    let n = tys.len();
                    let mut parts = Vec::new();
                    let mut binds = Vec::new();
                    for (k, ty) in tys.iter().enumerate() {
                        let ku = k as u32;
                        let bind = format_ident!("e{k}");
                        let expr = val_expr(life, ty);
                        if k > 0 {
                            parts.push(quote! {
                                let s = cur.pull_raw();
                                match s.kind {
                                    6 => {}
                                    5 => {
                                        return ::core::result::Result::Err(
                                            cur.error_here(
                                                ::std::format!(
                                                    "invalid length {}, \
                                                     expected {} elements \
                                                     for variant `{}`",
                                                    #ku, #n, #vname,
                                                ),
                                            ),
                                        );
                                    }
                                    _ => {
                                        return ::core::result::Result::Err(
                                            cur.tok_err(
                                                s,
                                                "expected ',' or ']'",
                                            ),
                                        );
                                    }
                                }
                            });
                        }
                        parts.push(quote! {
                            if cur.peek_raw().kind == 5 {
                                return ::core::result::Result::Err(
                                    cur.error_here(
                                        ::std::format!(
                                            "invalid length {}, \
                                             expected {} elements \
                                             for variant `{}`",
                                            #ku, #n, #vname,
                                        ),
                                    ),
                                );
                            }
                            cur.f_bump();
                            let #bind = #expr;
                        });
                        binds.push(quote! { #bind });
                    }
                    let elems = quote! { #(#parts)* };
                    let ctor = if binds.is_empty() {
                        quote! { #path() }
                    } else {
                        quote! { #path(#( #binds ),*) }
                    };
                    quote! {{
                        cur.f_key(#vname);
                        let b = cur.pull_raw();
                        if b.kind != 4 {
                            return ::core::result::Result::Err(
                                cur.tok_err(b, "expected '['"),
                            );
                        }
                        cur.f_enter("")?;
                        #elems
                        let e = cur.pull_raw();
                        if e.kind != 5 {
                            return ::core::result::Result::Err(
                                cur.tok_err(e, "expected ']'"),
                            );
                        }
                        cur.f_exit();
                        #ctor
                    }}
                }
                VarKind::Struct(fields) => {
                    // object_walk ends in Ok(ctor); the variant arm
                    // yields the bare value — unwrap here.
                    let walk = object_walk(
                        life,
                        path,
                        fields,
                        has_deny_unknown(enum_attrs),
                    );
                    quote! {{
                        cur.f_key(#vname);
                        #walk?
                    }}
                }
            };
            (v.json_name.clone(), body)
        })
        .collect();
    let (object_arms, object_decoded) = sig_arms(object_entries);
    let object_dispatch = quote! {
        let k = cur.pull_raw();
        if k.kind != 0 {
            return ::core::result::Result::Err(
                cur.tok_err(k, "expected a variant name"),
            );
        }
        let ks = k.start + 1;
        let ke = k.start + k.len - 1;
        let c = cur.pull_raw();
        if c.kind != 7 {
            return ::core::result::Result::Err(
                cur.tok_err(c, "expected ':' after variant name"),
            );
        }
        cur.f_enter("")?;
        let v = match (cur.byte_at(ks), ke - ks) {
            #( #object_arms )*
            _ => {
                let raw = cur.borrow_range(ks, ke);
                let name = if raw.as_bytes().contains(&b'\\') {
                    ::parso_json::unescape_value(raw)?.into_owned()
                } else {
                    raw.to_owned()
                };
                match name.as_str() {
                    #( #object_decoded )*
                    _ => {
                        return ::core::result::Result::Err(
                            cur.err_span(
                                k,
                                ::std::format!(
                                    "unknown variant `{}`, \
                                     expected one of {}",
                                    name, #expected,
                                ),
                            ),
                        );
                    }
                }
            }
        };
        let cl = cur.pull_raw();
        if cl.kind != 3 {
            return ::core::result::Result::Err(
                cur.tok_err(cl, "expected '}'"),
            );
        }
        cur.f_exit();
        ::core::result::Result::Ok(v)
    };

    Ok(quote! {
        let t = cur.pull_raw();
        match t.kind {
            0 => { #string_dispatch },
            2 => { #object_dispatch },
            _ => {
                return ::core::result::Result::Err(
                    cur.tok_err(t, "expected an enum"),
                );
            }
        }
    })
}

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

fn val_expr(life: &syn::Lifetime, ty: &syn::Type) -> TokenStream2 {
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
                    cur.err_span(
                        v,
                        "string contains escapes and cannot borrow \
                         — use Cow or String",
                    ),
                );
            }
            cur.borrow_range(v.start + 1, v.start + v.len - 1)
        }};
    }
    // Tuples: `[a, b, …]` positionally, fixed arity (the same
    // peek-short/separator scaffold tuple variants use).
    if let syn::Type::Tuple(tt) = ty {
        let n = tt.elems.len();
        let mut parts = Vec::new();
        let mut binds = Vec::new();
        for (k, elem_ty) in tt.elems.iter().enumerate() {
            let ku = k as u32;
            let bind = format_ident!("e{k}");
            let expr = val_expr(life, elem_ty);
            if k > 0 {
                parts.push(quote! {
                    let s = cur.pull_raw();
                    match s.kind {
                        6 => {}
                        5 => {
                            return ::core::result::Result::Err(
                                cur.error_here(
                                    ::std::format!(
                                        "invalid length {}, \
                                         expected {} elements for \
                                         a tuple",
                                        #ku, #n,
                                    ),
                                ),
                            );
                        }
                        _ => {
                            return ::core::result::Result::Err(
                                cur.tok_err(s, "expected ',' or ']'"),
                            );
                        }
                    }
                });
            }
            parts.push(quote! {
                if cur.peek_raw().kind == 5 {
                    return ::core::result::Result::Err(
                        cur.error_here(
                            ::std::format!(
                                "invalid length {}, expected {} \
                                 elements for a tuple",
                                #ku, #n,
                            ),
                        ),
                    );
                }
                cur.f_bump();
                let #bind = #expr;
            });
            binds.push(quote! { #bind });
        }
        let elems = quote! { #(#parts)* };
        let ctor = if binds.is_empty() {
            quote! { () }
        } else {
            quote! { ( #( #binds, )* ) }
        };
        return quote! {{
            let v = cur.pull_raw();
            if v.kind != 4 {
                return ::core::result::Result::Err(
                    cur.tok_err(v, "expected '['"),
                );
            }
            cur.f_enter("")?;
            #elems
            let e = cur.pull_raw();
            if e.kind != 5 {
                return ::core::result::Result::Err(
                    cur.tok_err(e, "expected ']'"),
                );
            }
            cur.f_exit();
            #ctor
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


#[cfg(test)]
mod untagged_gate_tests {
    use super::{untagged_body, Shape};
    use quote::quote;
    use syn::parse_quote;

    /// Runs the lowering directly (the proc-macro entry is
    /// bridge-locked outside an invocation — the grammar_tests
    /// pattern).
    fn lower(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let name = input.ident.clone();
        let life = syn::Lifetime::new(
            "'i",
            proc_macro2::Span::call_site(),
        );
        let syn::Data::Enum(e) = &input.data else {
            panic!("test inputs are enums");
        };
        untagged_body(&life, &name, e, &input.attrs)
            .map(|t| t.to_string())
            .unwrap_or_else(|err| format!("error: {}", err))
    }

    /// The section law is a construction guarantee: variant sets
    /// whose writes re-read as an earlier variant are rejected at
    /// derive time, with the witness.
    #[test]
    fn identical_payloads_error() {
        let out = lower(quote! {
            #[untagged]
            enum Dup {
                A(u64),
                B(u64),
            }
        });
        assert!(
            out.contains("unreachable")
                && out.contains("section law"),
            "got: {out}"
        );
    }

    #[test]
    fn float_before_int_errors() {
        // f64 writes of whole numbers carry ".0"… but f64 READS
        // accept integers, so the u64 variant's writes ("5") re-read
        // as the f64 variant — shadowed.
        let out = lower(quote! {
            #[untagged]
            enum Bad {
                F(f64),
                U(u64),
            }
        });
        assert!(
            out.contains("shadowed") && out.contains("an integer"),
            "got: {out}"
        );
    }

    #[test]
    fn int_before_float_is_sound() {
        // the .0 rule: float writes never look like integers
        let out = lower(quote! {
            #[untagged]
            enum Good {
                U(u64),
                F(f64),
            }
        });
        assert!(
            !out.starts_with("error:"),
            "u64-then-f64 is sound: {out}"
        );
    }

    #[test]
    fn disjoint_kinds_pass() {
        let out = lower(quote! {
            #[untagged]
            enum Shape {
                N(f64),
                S(String),
                B(bool),
            }
        });
        assert!(!out.starts_with("error:"), "got: {out}");
    }

    #[test]
    fn vec_overlap_errors_through_the_empty_array() {
        let out = lower(quote! {
            #[untagged]
            enum Vs {
                A(Vec<u64>),
                B(Vec<String>),
            }
        });
        assert!(
            out.contains("shadowed") && out.contains("`[]`"),
            "the empty array witnesses both: {out}"
        );
    }

    #[test]
    fn option_shadows_plain() {
        let out = lower(quote! {
            #[untagged]
            enum Opt {
                A(Option<u64>),
                B(u64),
            }
        });
        assert!(
            out.contains("shadowed"),
            "Option accepts everything the plain does: {out}"
        );
    }

    #[test]
    fn opaque_pairs_need_the_opt_out() {
        let err = lower(quote! {
            #[untagged]
            enum Opaque {
                A(std::collections::BTreeMap<u8, u8>),
                B(SomeOpaque),
            }
        });
        assert!(
            err.contains("cannot be proven disjoint")
                && err.contains("allow_undecided"),
            "got: {err}"
        );
    }

    #[test]
    fn the_opt_out_silences_only_undecided() {
        let ok = lower(quote! {
            #[untagged]
            #[allow_undecided]
            enum Opaque {
                A(std::collections::BTreeMap<u8, u8>),
                B(SomeOpaque),
            }
        });
        assert!(!ok.starts_with("error:"), "got: {ok}");
        // …but a PROVEN overlap still errors with the opt-out
        let still = lower(quote! {
            #[untagged]
            #[allow_undecided]
            enum Dup {
                A(u64),
                B(u64),
            }
        });
        assert!(still.contains("unreachable"), "got: {still}");
    }

    #[test]
    fn analysis_shapes_are_exactly_the_inventory() {
        // a compile-sanity twin for the Shape walk: every primitive
        // maps, Option/Vec/Box recurse, unknown paths go opaque.
        let t: syn::Type = parse_quote!(u64);
        assert_eq!(
            Shape::read(&t),
            Shape::Num { int: true, float: false }
        );
        let t: syn::Type = parse_quote!(f64);
        assert_eq!(
            Shape::write(&t),
            Shape::Num { int: false, float: true }
        );
        assert_eq!(
            Shape::read(&t),
            Shape::Num { int: true, float: true }
        );
        let t: syn::Type = parse_quote!(Option<u64>);
        assert_eq!(
            Shape::read(&t),
            Shape::Opt(Box::new(Shape::Num {
                int: true,
                float: false
            }))
        );
        let t: syn::Type = parse_quote!(Vec<bool>);
        assert_eq!(Shape::read(&t).elem_kind(), Some(Shape::Bool));
        let t: syn::Type = parse_quote!(Weird);
        assert_eq!(Shape::read(&t), Shape::Unknown);
    }
}


#[cfg(test)]
mod rename_gate_tests {
    use crate::names::{convert_case, parse_rename_all, Case};
    use quote::quote;

    /// The conventions are deterministic segment arithmetic; the
    /// duplicate-name gates run on computed names, so collisions are
    /// caught downstream — these pins hold the arithmetic itself.
    #[test]
    fn conventions_are_segment_arithmetic() {
        let c = |s: &str, case| convert_case(s, case).unwrap();
        assert_eq!(
            c("image_url", Case::Camel),
            "imageUrl"
        );
        assert_eq!(
            c("image_url", Case::Pascal),
            "ImageUrl"
        );
        assert_eq!(
            c("http_response", Case::ScreamingSnake),
            "HTTP_RESPONSE"
        );
        assert_eq!(
            c("content_type", Case::Kebab),
            "content-type"
        );
        assert_eq!(c("content_type", Case::Lower), "content_type");
        // empty segments skip; underscore-only (no acronym magic) —
        // serde's documented rule, deterministic by design
        assert_eq!(c("a__b", Case::Camel), "aB");
        assert_eq!(c("XMLResponse", Case::Camel), "xmlresponse");
        // converts to nothing → None (a derive-time error upstream)
        assert_eq!(convert_case("_", Case::Camel), None);
    }

    #[test]
    fn unknown_conventions_error_with_the_list() {
        let attr: syn::DeriveInput = syn::parse2(quote! {
            #[rename_all = "Title_Case"]
            struct S;
        })
        .unwrap();
        let err = parse_rename_all(&attr.attrs)
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown rename_all"), "{err}");
        assert!(err.contains("camelCase"), "{err}");
    }
}
