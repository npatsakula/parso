//! `#[derive(ReadJson)]` (docs/readjson.md, docs/fused-walk.md rung
//! 2) — the lowering compiler, PULL MODE: the generated walk pulls
//! tokens into registers from the cursor (no index arithmetic over a
//! materialized batch — the fused tier), hands the cursor down
//! sequentially for nested reads, and maintains the path through the
//! source's frame hooks. The walk is derived from the field list and
//! types, and its syntax from the grammar: an object, an array and a pair
//! are read through `json_grammar::steps`, where each place inside a
//! production is a type whose one method reads what stands there, so the
//! emitted walk reads every bracket, comma and colon once and in order or
//! doesn't compile, and what a refused token should have been is the
//! grammar's own text. It pulls a token and then asks what it is, and
//! looks ahead only where another reader takes the token: an array's
//! first element. A reader of one token, a number or a string, asks
//! `choose_value` and says what its own type wanted.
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
//!
//! Enums (`#[tag = "key"]`, internally tagged): the object carries
//! the variant name AT a key. One checkpoint, a scan pass that
//! finds the tag (values skipped at the token level, duplicate and
//! missing tags rejected with serde's phrases), a rewind, then the
//! variant's own object walk with the tag key in the skip set —
//! the walk has ONE spelling; the tag is never a field and never
//! an unknown-field error. Unit and struct variants only: a
//! newtype/tuple payload cannot merge into the tag object (the
//! cross-derive opacity the untagged gate records), so those are
//! derive-time errors, never silent.

use crate::names::{convert_case, parse_rename_all};
use syn::spanned::Spanned as _;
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

/// The local a field accumulates in. Generated code has call-site hygiene, so a field
/// named after one of the walk's own locals would otherwise shadow it.
fn acc_ident(field: &syn::Ident) -> syn::Ident {
    quote::format_ident!("__parso_acc_{}", field)
}

/// The object walk (D3): pull `{`, the key loop (signature dispatch,
/// escaped cold path, unknown-key skip, duplicate/missing checks),
/// `}`, and `Ok(#ctor)`. Shared verbatim by structs and struct
/// variants — the subtlest emitted code in the crate has one
/// spelling. `skip_keys` (empty everywhere except the internally
/// tagged enum) names keys that are neither fields nor unknown:
/// they skip even under `#[deny_unknown]` — the tag key rides this.
fn object_walk(
    life: &syn::Lifetime,
    ctor: TokenStream2,
    fs: &[Field],
    deny_unknown: bool,
    skip_keys: &[String],
) -> TokenStream2 {
    // Every field accumulates in an `Option` of its own type, so an `Option<T>` field
    // can tell absent from a present null and still refuse a repeat of either.
    let acc_decls: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = acc_ident(&f.ident);
            let t = &f.ty;
            quote! {
                let mut #i: ::core::option::Option<#t> =
                    ::core::option::Option::None;
            }
        })
        .collect();
    let entries: Vec<_> = fs
        .iter()
        .map(|f| {
            let acc = acc_ident(&f.ident);
            let n = &f.json_name;
            let expr = val_expr(
                life,
                f.inner_ty.as_ref().unwrap_or(&f.ty),
            );
            // A present null reads as `None`. The outer `Some` still records that the
            // field was seen, so a repeat stays a duplicate.
            let store = if f.optional {
                quote! {
                    #acc = ::core::option::Option::Some(
                        if ::core::matches!(::parso_json::json_grammar::choose_value(cur.peek_raw().kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::null)) {
                            let _ = cur.pull_raw();
                            ::core::option::Option::None
                        } else {
                            ::core::option::Option::Some(#expr)
                        }
                    );
                }
            } else {
                quote! { #acc = ::core::option::Option::Some(#expr); }
            };
            let body = quote! {
                if #acc.is_some() {
                    let m = concat!("duplicate field `", #n, "`");
                    return ::core::result::Result::Err(
                        cur.error_here(m),
                    );
                }
                cur.f_key(#n);
                #store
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
    // skip-keys: fast-path condition over the raw content bounds and
    // cold-path arms over the decoded spellings. Empty everywhere
    // except tagged enums — structs splice nothing (their emission
    // is unchanged).
    let skip_cond: Option<TokenStream2> = {
        let mut cond = None;
        for sk in skip_keys {
            let c = quote! { cur.key_content_is(ks, ke, #sk) };
            cond = Some(match cond {
                None => c,
                Some(prev) => quote! { #prev || #c },
            });
        }
        cond
    };
    let skip_decoded: Vec<_> = skip_keys
        .iter()
        .map(|sk| quote! { #sk => { cur.skip_value()?; } })
        .collect();
    // the plain-key tail: skip-keys first (even in strict mode),
    // then deny-or-skip — one chain built whole so the struct case
    // (no skip keys) splices nothing
    let unknown_tail = match skip_cond {
        None => quote! {
            else if #deny_unknown {
                return ::core::result::Result::Err(
                    cur.error_here(::std::format!(
                        "unknown field `{}`",
                        raw,
                    )),
                );
            } else {
                cur.skip_value()?;
            }
        },
        Some(c) => quote! {
            else if #c {
                cur.skip_value()?;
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
        },
    };
    let assemble: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = &f.ident;
            let acc = acc_ident(i);
            let n = &f.json_name;
            if f.optional {
                quote! { #i: #acc.flatten(), }
            } else if let Some(p) = &f.default {
                quote! { #i: #acc.unwrap_or_else(|| #p::default()), }
            } else {
                quote! { #i: #acc.ok_or_else(|| cur.error_here(
                    concat!("missing field `", #n, "`"),
                ))?, }
            }
        })
        .collect();
    let assemble_ctor = quote! { #ctor { #( #assemble )* } };
    let st = steps();
    let open = accept(quote! { open }, quote! { t });
    let key = accept_key(quote! { before.enter().only() }, quote! { held });
    let colon = accept(quote! { colon }, quote! { #st::pull(cur) });
    let comma = accept(quote! { comma }, quote! { s });
    // The `}` is read where it was recognised, on the token that selected
    // the empty production, so that read can't fail and costs nothing.
    let close_empty = accept(quote! { close }, quote! { t });
    let close_after = accept(quote! { close }, quote! { s });
    quote! {
        let at_value = #st::begin_value();
        let t = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_value::object(open)) = at_value.choose(t.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(t.tok(), "expected '{'"),
            );
        };
        let members = #open.enter();
        cur.f_enter("")?;
        #( #acc_decls )*
        let t = #st::pull(cur);
        let done = match members.choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_members::nil(close)) => #close_empty,
            ::core::result::Result::Ok(#st::Choice_members::cons(first)) => {
                // Before a pair with the rest of the members to come: where
                // they start and where a comma leaves the walk.
                let (mut before, mut held) = (first, t);
                'fields: loop {
                    let (t, colon) = #key;
                    let ks = t.start + 1;
                    let ke = t.start + t.len - 1;
                    let value = #colon;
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
                                    #( #skip_decoded )*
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
                            } #unknown_tail
                        }
                    }
                    let s = #st::pull(cur);
                    match value.delegated().enter().choose(s.kind()) {
                        ::core::result::Result::Ok(#st::Choice_members_rest::more(comma)) => {
                            before = #comma.enter().only();
                            held = #st::pull(cur);
                            continue 'fields;
                        }
                        ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) => break 'fields #close_after,
                        ::core::result::Result::Err(refused) => {
                            return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                        }
                    }
                }
            }
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held((refused, t.tok())))
            }
        };
        // What the walk returns is handed back for the `Root` that only
        // the whole object yields, so it can't stop before the `}`.
        cur.f_exit();
        ::core::result::Result::Ok(done.give(#assemble_ctor))
    }
}

/// `[a, b, …]` read positionally through the grammar's steps, each
/// element bound to its name, as an expression: `ctor` over those names,
/// handed back for the `Root` only the whole array yields. `short(k)` is
/// the message for a list that ends after `k` elements.
fn fixed_array(
    binds: &[Ident],
    elems: &[TokenStream2],
    short: &dyn Fn(u32) -> TokenStream2,
    ctor: TokenStream2,
) -> TokenStream2 {
    let st = steps();
    let short = |k: usize| {
        let message = short(k as u32);
        quote! { return ::core::result::Result::Err(cur.error_here(#message)) }
    };
    let mut parts = Vec::new();
    for (k, (bind, expr)) in binds.iter().zip(elems).enumerate() {
        let short = short(k);
        // Where the walk stands before an element: after the `[` for the
        // first, looked at and not pulled since another reader takes it,
        // and after a comma for the rest.
        parts.push(if k == 0 {
            quote! {
                let before = match elements.unless_empty(cur.peek_raw().kind) {
                    #st::Choice_elements::cons(before) => before,
                    #st::Choice_elements::nil(_) => { #short }
                };
            }
        } else {
            let comma = accept(quote! { comma }, quote! { s });
            quote! {
                let s = #st::pull(cur);
                let before = match rest.choose(s.kind()) {
                    ::core::result::Result::Ok(#st::Choice_elements_rest::more(comma)) => #comma.enter().only(),
                    ::core::result::Result::Ok(#st::Choice_elements_rest::nil(_)) => { #short }
                    ::core::result::Result::Err(refused) => {
                        return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                    }
                };
                // `[1,]`: what a comma promised isn't there.
                if ::core::matches!(::parso_json::json_grammar::choose_elements(cur.peek_raw().kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::nil)) {
                    #short
                }
            }
        });
        parts.push(quote! {
            cur.f_bump();
            let #bind = #expr;
            let rest = before.delegated().enter();
        });
    }
    // With no elements the `]` stands where the list would start, and
    // otherwise where it could go on.
    let (closing, at_end) = if binds.is_empty() {
        (quote! { #st::Choice_elements::nil(close) }, quote! { elements.choose(e.kind()) })
    } else {
        (quote! { #st::Choice_elements_rest::nil(close) }, quote! { rest.choose(e.kind()) })
    };
    let open = accept(quote! { open }, quote! { b });
    let closed = accept(quote! { close }, quote! { e });
    quote! {
        {
            let at_value = #st::begin_value();
            let b = #st::pull(cur);
            let ::core::result::Result::Ok(#st::Choice_value::array(open)) = at_value.choose(b.kind()) else {
                return ::core::result::Result::Err(
                    cur.tok_err(b.tok(), "expected '['"),
                );
            };
            let elements = #open.enter();
            cur.f_enter("")?;
            #( #parts )*
            let e = #st::pull(cur);
            let ::core::result::Result::Ok(#closing) = #at_end else {
                return ::core::result::Result::Err(
                    cur.tok_err(e.tok(), "expected ']'"),
                );
            };
            let done = #closed;
            cur.f_exit();
            done.give(#ctor)
        }
    }
}

/// The grammar's steps, as the emitted code names them.
fn steps() -> TokenStream2 {
    quote! { ::parso_json::json_grammar::steps }
}

/// `at.accept(held)`, or the error for the token it refused.
fn accept(at: TokenStream2, held: TokenStream2) -> TokenStream2 {
    quote! {
        match #at.accept(#held) {
            ::core::result::Result::Ok(next) => next,
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held(refused))
            }
        }
    }
}

/// A member's key read from a held token. A pair has one production, so
/// there is nothing to choose, and what a token that is no string should
/// have been is the pair's own text, not the string token's.
fn accept_key(at: TokenStream2, held: TokenStream2) -> TokenStream2 {
    quote! {
        match #at.accept(#held) {
            ::core::result::Result::Ok(next) => next,
            ::core::result::Result::Err((_, found)) => {
                return ::core::result::Result::Err(
                    cur.expected_err(found, ::parso_json::json_grammar::choose_pair_expected_text()),
                )
            }
        }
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

    // `#[untagged]` is a CONTAINER attribute (serde's placement);
    // so is `#[tag = "…"]` (internally tagged) — the two are mutual
    // exclusions, checked where they parse.
    let untagged = input
        .attrs
        .iter()
        .any(|a| a.path().is_ident("untagged"));
    let tag = match parse_tag(&input.attrs) {
        Ok(t) => t,
        Err(e) => return e.to_compile_error().into(),
    };
    let (read_body, slow_body) = match &input.data {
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
            } else if let Some(tag) = &tag {
                tagged_body(&trait_life, name, e, &input.attrs, tag)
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
    object_walk(life, quote! { #name }, fs, deny_unknown, &[])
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
                convert_case(&syn::ext::IdentExt::unraw(&ident).to_string(), c).or_else(|| {
                    let _ = ident;
                    None
                })
            })
        })
        .unwrap_or_else(|| syn::ext::IdentExt::unraw(&ident).to_string());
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

/// `#[tag = "key"]` — the internally tagged mode's CONTAINER
/// attribute (serde's placement). Malformed and empty keys error;
/// `#[untagged]` alongside is a contradiction. Shared by both
/// derives (one spelling of the gate).
pub(crate) fn parse_tag(
    attrs: &[syn::Attribute],
) -> Result<Option<String>, syn::Error> {
    let mut tag = None;
    for a in attrs {
        if !a.path().is_ident("tag") {
            continue;
        }
        let value = match &a.meta {
            syn::Meta::NameValue(syn::MetaNameValue {
                value:
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }),
                ..
            }) => s.value(),
            _ => {
                return Err(syn::Error::new(
                    a.span(),
                    "expected #[tag = \"...\"] naming the key that \
                     carries the variant name",
                ));
            }
        };
        if value.is_empty() {
            return Err(syn::Error::new(
                a.span(),
                "the tag key cannot be empty",
            ));
        }
        tag = Some(value);
    }
    if tag.is_some() && attrs.iter().any(|a| a.path().is_ident("untagged"))
    {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "an enum cannot be both #[untagged] and #[tag = \"...\"] — \
             untagged dispatches on the payload's shape, #[tag] on a \
             tag key",
        ));
    }
    Ok(tag)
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
            case.and_then(|c| convert_case(&syn::ext::IdentExt::unraw(&v.ident).to_string(), c))
        })
        .unwrap_or_else(|| syn::ext::IdentExt::unraw(&v.ident).to_string());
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
                    let binds: Vec<_> = (0..n).map(|k| format_ident!("e{k}")).collect();
                    let elems: Vec<_> = tys.iter().map(|ty| val_expr(life, ty)).collect();
                    let short = |k: u32| {
                        quote! {
                            ::std::format!(
                                "invalid length {}, expected {} elements for variant `{}`",
                                #k, #n, #vname,
                            )
                        }
                    };
                    let read = fixed_array(&binds, &elems, &short, quote! { #path(#( #binds ),*) });
                    quote! {{
                        cur.f_key(#vname);
                        #read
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
                        &[],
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
    let st = steps();
    let open = accept(quote! { open }, quote! { t });
    let key = accept(quote! { first.enter().only() }, quote! { k });
    let closed = accept(quote! { close }, quote! { cl });
    let object_dispatch = quote! {
        let members = #open.enter();
        let k = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_members::cons(first)) = members.choose(k.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(k.tok(), "expected a variant name"),
            );
        };
        let (k, colon) = #key;
        let ks = k.start + 1;
        let ke = k.start + k.len - 1;
        let value = match colon.accept(#st::pull(cur)) {
            ::core::result::Result::Ok(value) => value,
            ::core::result::Result::Err((_, c)) => {
                return ::core::result::Result::Err(
                    cur.tok_err(c, "expected ':' after variant name"),
                );
            }
        };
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
        let cl = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) = value.delegated().enter().choose(cl.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(cl.tok(), "expected '}'"),
            );
        };
        #closed;
        cur.f_exit();
        ::core::result::Result::Ok(v)
    };

    let string = accept(quote! { string }, quote! { t });
    Ok(quote! {
        let t = #st::pull(cur);
        match #st::begin_value().choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_value::string(string)) => {
                let (t, _) = #string;
                #string_dispatch
            }
            ::core::result::Result::Ok(#st::Choice_value::object(open)) => { #object_dispatch }
            _ => {
                return ::core::result::Result::Err(
                    cur.tok_err(t.tok(), "expected an enum"),
                );
            }
        }
    })
}

/// `#[tag = "key"]` — the internally tagged read. One checkpoint; a
/// scan pass finds the tag (non-tag values skipped at the token
/// level — the same lenience unknown fields get everywhere; a
/// second tag key is `duplicate field`, none is `missing field`,
/// serde's phrases; an unknown name errors at the tag value's
/// span); a rewind (exact by the streaming contract's own
/// invariant — the untagged rung's recording); then the variant's
/// own `object_walk` with the tag key in the skip set: never a
/// field, never an unknown-field error. serde buffers the whole
/// object into a `Content` tree to do this; the walk scans twice
/// and allocates nothing.
fn tagged_body(
    life: &syn::Lifetime,
    name: &Ident,
    e: &syn::DataEnum,
    enum_attrs: &[syn::Attribute],
    tag: &str,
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
    // a newtype/tuple payload cannot merge into the tag object (the
    // cross-derive opacity the untagged gate records) — rejected,
    // never silently reshaped
    for v in &vars {
        if !matches!(v.kind, VarKind::Unit | VarKind::Struct(_)) {
            return Err(syn::Error::new(
                v.ident.span(),
                "internally tagged enums (`#[tag]`) take UNIT and \
                 STRUCT variants only — a newtype/tuple payload \
                 cannot merge into the tag object (its type is \
                 opaque here; wrap its fields in a struct variant)",
            ));
        }
    }
    // the tag key is not a field: a collision would skip the
    // field's value on read and emit the key twice on write
    for v in &vars {
        if let VarKind::Struct(fields) = &v.kind {
            for f in fields {
                let collides = f.json_name == tag
                    || f.aliases.iter().any(|a| a == tag);
                if collides {
                    return Err(syn::Error::new(
                        f.ident.span(),
                        format!(
                            "the tag key `{tag}` collides with a field \
                             of variant `{v}` — the tag would be \
                             skipped where the field expects its \
                             value, and the write would emit the key \
                             twice; rename the field or the tag",
                            v = v.ident,
                        ),
                    ));
                }
            }
        }
    }
    let expected: String = vars
        .iter()
        .map(|v| format!("`{}`", v.json_name))
        .collect::<Vec<_>>()
        .join(", ");
    let deny = has_deny_unknown(enum_attrs);
    let tag_first = tag.as_bytes()[0];
    let tag_len = tag.len() as u32;

    // pass 1's validation dispatch: record the matched name (the
    // sig machinery over the tag VALUE's content bounds)
    let validate_entries: Vec<_> = vars
        .iter()
        .map(|v| {
            (
                v.json_name.clone(),
                quote! {
                    __tag = ::core::option::Option::Some(__vname);
                },
            )
        })
        .collect();
    let (validate_arms, validate_decoded) = sig_arms(validate_entries);

    // pass 2: the variant's own walk, the tag key skipped
    let walk_arms: Vec<_> = vars
        .iter()
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let vname = &v.json_name;
            let fields: &[Field] = match &v.kind {
                VarKind::Unit => &[],
                VarKind::Struct(fs) => fs.as_slice(),
                _ => unreachable!("gated above"),
            };
            let walk =
                object_walk(life, path, fields, deny, &[tag.to_owned()]);
            quote! { #vname => { #walk } }
        })
        .collect();

    let st = steps();
    let open = accept(quote! { open }, quote! { t });
    let key = accept_key(quote! { before.enter().only() }, quote! { held });
    let colon = accept(quote! { colon }, quote! { #st::pull(cur) });
    let comma = accept(quote! { comma }, quote! { s });
    let name = accept(quote! { name }, quote! { v });
    let close_empty = accept(quote! { close }, quote! { t });
    let close_after = accept(quote! { close }, quote! { s });
    Ok(quote! {
        let __mark = cur.checkpoint();
        // ---- pass 1: find the tag (values skipped at the token
        // level; nothing is materialized) ----
        let t = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_value::object(open)) = #st::begin_value().choose(t.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(t.tok(), "expected '{'"),
            );
        };
        let members = #open.enter();
        // frame-honest like the walk (D4): the maintained path must
        // agree with the batch's reconstructed one — the object
        // pushes a frame, every key names it, by its RAW content
        // (exactly what reconstruction reads)
        cur.f_enter("")?;
        let mut __tag: ::core::option::Option<::std::string::String> =
            ::core::option::Option::None;
        let t = #st::pull(cur);
        let _scanned = match members.choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_members::nil(close)) => #close_empty,
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held((refused, t.tok())))
            }
            ::core::result::Result::Ok(#st::Choice_members::cons(first)) => {
            let (mut before, mut held) = (first, t);
            'scan: loop {
                let (t, colon) = #key;
                let ks = t.start + 1;
                let ke = t.start + t.len - 1;
                {
                    let __rk = cur.borrow_range(ks, ke);
                    cur.f_key_dyn(__rk);
                }
                let value = #colon;
                let __hit = (cur.byte_at(ks), ke - ks)
                    == (#tag_first, #tag_len)
                    && cur.key_content_is(ks, ke, #tag)
                    || {
                        let raw = cur.borrow_range(ks, ke);
                        raw.as_bytes().contains(&b'\\')
                            && &*::parso_json::unescape_value(raw)?
                                == #tag
                    };
                if __hit {
                    if __tag.is_some() {
                        return ::core::result::Result::Err(
                            cur.error_here(concat!(
                                "duplicate field `", #tag, "`",
                            )),
                        );
                    }
                    let v = #st::pull(cur);
                    let ::core::result::Result::Ok(#st::Choice_value::string(name)) = #st::begin_value().choose(v.kind()) else {
                        return ::core::result::Result::Err(
                            cur.tok_err(v.tok(), "expected a variant name"),
                        );
                    };
                    let (v, _) = #name;
                    let ks = v.start + 1;
                    let ke = v.start + v.len - 1;
                    let raw = cur.borrow_range(ks, ke);
                    let __vname = if raw.as_bytes().contains(&b'\\') {
                        ::parso_json::unescape_value(raw)?.into_owned()
                    } else {
                        raw.to_owned()
                    };
                    match (cur.byte_at(ks), ke - ks) {
                        #( #validate_arms )*
                        _ => {
                            match __vname.as_str() {
                                #( #validate_decoded )*
                                _ => {
                                    return ::core::result::Result::Err(
                                        cur.err_span(
                                            v,
                                            ::std::format!(
                                                "unknown variant `{}`, \
                                                 expected one of {}",
                                                __vname, #expected,
                                            ),
                                        ),
                                    );
                                }
                            }
                        }
                    }
                } else {
                    cur.skip_value()?;
                }
                let s = #st::pull(cur);
                match value.delegated().enter().choose(s.kind()) {
                    ::core::result::Result::Ok(#st::Choice_members_rest::more(comma)) => {
                        before = #comma.enter().only();
                        held = #st::pull(cur);
                        continue 'scan;
                    }
                    ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) => break 'scan #close_after,
                    ::core::result::Result::Err(refused) => {
                        return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                    }
                }
            }
            }
        };
        let __name = match __tag {
            ::core::option::Option::Some(n) => n,
            ::core::option::Option::None => {
                cur.f_exit();
                return ::core::result::Result::Err(
                    cur.error_here(concat!(
                        "missing field `", #tag, "`",
                    )),
                );
            }
        };
        cur.f_exit();
        // ---- pass 2: the variant's own walk over the same bytes ----
        cur.rewind(__mark);
        match __name.as_str() {
            #( #walk_arms )*
            _ => {
                // pass 1 validated the name; this is unreachable —
                // total without panicking in user code
                return ::core::result::Result::Err(
                    cur.error_here(::std::format!(
                        "unknown variant `{}`, expected one of {}",
                        __name, #expected,
                    )),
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
            if !::core::matches!(::parso_json::json_grammar::choose_value(v.kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::string))  {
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
        let binds: Vec<_> = (0..n).map(|k| format_ident!("e{k}")).collect();
        let elems: Vec<_> = tt.elems.iter().map(|ty| val_expr(life, ty)).collect();
        let short = |k: u32| {
            quote! {
                ::std::format!("invalid length {}, expected {} elements for a tuple", #k, #n)
            }
        };
        let read = fixed_array(&binds, &elems, &short, quote! { ( #( #binds, )* ) });
        return quote! {{ #read }};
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
            // An `f64` is read by the crate's own conversion, one pass over
            // the digits where that is exact; every other number by `str`'s.
            let parsed = if id == "f64" {
                quote! { ::parso_json::parse_f64(cur.text_i(v)).ok_or(()) }
            } else {
                quote! { cur.text_i(v).parse::<#t>() }
            };
            quote! {{
                let v = cur.pull_raw();
                if !::core::matches!(::parso_json::json_grammar::choose_value(v.kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::number))  {
                    return ::core::result::Result::Err(
                        cur.tok_err(v, "expected a number"),
                    );
                }
                match #parsed {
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
            match ::parso_json::json_grammar::choose_value(v.kind) {
                ::core::option::Option::Some(::parso_json::json_grammar::Prod::r#true) => true,
                ::core::option::Option::Some(::parso_json::json_grammar::Prod::r#false) => false,
                _ => {
                    return ::core::result::Result::Err(
                        cur.tok_err(v, "expected a boolean"),
                    )
                }
            }
        }},
        "String" => quote! {{
            let v = cur.pull_raw();
            if !::core::matches!(::parso_json::json_grammar::choose_value(v.kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::string))  {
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
            if !::core::matches!(::parso_json::json_grammar::choose_value(v.kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::string))  {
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
                if ::core::matches!(::parso_json::json_grammar::choose_value(cur.peek_raw().kind), ::core::option::Option::Some(::parso_json::json_grammar::Prod::null))  {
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
            let st = steps();
            let open = accept(quote! { open }, quote! { v });
            let comma = accept(quote! { comma }, quote! { s });
            let close_empty = accept(quote! { close }, quote! { #st::pull(cur) });
            let close_after = accept(quote! { close }, quote! { s });
            quote! {{
                let at_value = #st::begin_value();
                let v = #st::pull(cur);
                let ::core::result::Result::Ok(#st::Choice_value::array(open)) = at_value.choose(v.kind()) else {
                    return ::core::result::Result::Err(
                        cur.tok_err(v.tok(), "expected '['"),
                    );
                };
                let elements = #open.enter();
                cur.f_enter("")?;
                let mut out = ::std::vec::Vec::new();
                // The first element is looked at and not pulled, its own
                // reader being the one to take it, and to refuse a token no
                // value starts with: empty or not is one compare.
                let done = match elements.unless_empty(cur.peek_raw().kind) {
                    #st::Choice_elements::nil(close) => #close_empty,
                    #st::Choice_elements::cons(first) => {
                        let mut before = first;
                        loop {
                            cur.f_bump();
                            out.push(#elem);
                            let s = #st::pull(cur);
                            match before.delegated().enter().choose(s.kind()) {
                                ::core::result::Result::Ok(#st::Choice_elements_rest::more(comma)) => {
                                    before = #comma.enter().only();
                                }
                                ::core::result::Result::Ok(#st::Choice_elements_rest::nil(close)) => break #close_after,
                                ::core::result::Result::Err(refused) => {
                                    return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                                }
                            }
                        }
                    }
                };
                cur.f_exit();
                done.give(out)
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

#[cfg(test)]
mod tag_gate_tests {
    use super::{parse_tag, tagged_body};
    use quote::quote;
    use syn::parse_quote;

    /// Runs the tagged lowering directly (the bridge-locked pattern;
    /// `#[tag]` rides on the attrs, so it reaches the body).
    fn lower(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let name = input.ident.clone();
        let life = syn::Lifetime::new(
            "'i",
            proc_macro2::Span::call_site(),
        );
        let tag = parse_tag(&input.attrs)
            .unwrap()
            .expect("tests carry a tag");
        let syn::Data::Enum(e) = &input.data else {
            panic!("test inputs are enums");
        };
        tagged_body(&life, &name, e, &input.attrs, &tag)
            .map(|t| t.to_string())
            .unwrap_or_else(|err| format!("error: {}", err))
    }

    #[test]
    fn unit_and_struct_variants_lower() {
        let out = lower(quote! {
            #[tag = "type"]
            enum Shape {
                Point,
                Rect { w: i64, h: i64 },
            }
        });
        assert!(!out.starts_with("error:"), "got: {out}");
    }

    #[test]
    fn newtype_variants_error() {
        // a newtype payload cannot merge into the tag object — the
        // cross-derive opacity; rejected, never silently reshaped
        let out = lower(quote! {
            #[tag = "type"]
            enum E {
                N(u64),
            }
        });
        assert!(
            out.contains("UNIT and STRUCT variants only")
                && out.contains("opaque here"),
            "got: {out}"
        );
    }

    #[test]
    fn tuple_variants_error() {
        let out = lower(quote! {
            #[tag = "type"]
            enum E {
                T(u64, u64),
            }
        });
        assert!(
            out.contains("UNIT and STRUCT variants only"),
            "got: {out}"
        );
    }

    #[test]
    fn field_colliding_with_the_tag_errors() {
        // the tag would be skipped where the field expects its
        // value, and the write would emit the key twice
        let out = lower(quote! {
            #[tag = "kind"]
            enum E {
                V { kind: u64 },
            }
        });
        assert!(
            out.contains("collides") && out.contains("`kind`"),
            "got: {out}"
        );
    }

    #[test]
    fn alias_colliding_with_the_tag_errors() {
        let out = lower(quote! {
            #[tag = "type"]
            enum E {
                V {
                    #[alias = "type"]
                    kind: u64,
                },
            }
        });
        assert!(out.contains("collides"), "got: {out}");
    }

    #[test]
    fn duplicate_tag_spellings_error() {
        let out = lower(quote! {
            #[tag = "type"]
            enum E {
                #[field = "same"]
                A,
                #[field = "same"]
                B,
            }
        });
        assert!(out.contains("duplicate variant name"), "got: {out}");
    }

    #[test]
    fn the_tag_attribute_itself_gates() {
        // untagged + tag is a contradiction
        let input: syn::DeriveInput = syn::parse2(quote! {
            #[untagged]
            #[tag = "type"]
            enum E {
                A(u64),
            }
        })
        .unwrap();
        let err = parse_tag(&input.attrs).unwrap_err().to_string();
        assert!(
            err.contains("cannot be both"),
            "got: {err}"
        );
        // empty keys cannot match anything
        let input: syn::DeriveInput = syn::parse2(quote! {
            #[tag = ""]
            enum E {
                A,
            }
        })
        .unwrap();
        let err = parse_tag(&input.attrs).unwrap_err().to_string();
        assert!(err.contains("cannot be empty"), "got: {err}");
        // bare #[tag] is a malformed name-value
        let input: syn::DeriveInput = syn::parse2(quote! {
            #[tag]
            enum E {
                A,
            }
        })
        .unwrap();
        assert!(parse_tag(&input.attrs).is_err());
        // and no tag parses to None
        let input: syn::DeriveInput = parse_quote! {
            enum E {
                A,
            }
        };
        assert!(parse_tag(&input.attrs).unwrap().is_none());
    }
}
