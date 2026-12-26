//! `#[derive(ReadDer)]` and `#[derive(WriteDer)]`, which `parso_der`
//! re-exports beside its format: depend on that crate and not on this.
//! `ReadDer` writes `Read<'_, Der>` and `At`, `WriteDer` `Write<Der>`.
//!
//! A struct is a `SEQUENCE` of its fields in the order written, named
//! or a tuple's. An enum is a `CHOICE`: each variant holds one value,
//! and the one read is the first whose value stands at the cursor.
//!
//! On a field or a variant, `#[der(explicit = 0)]` is `[0] EXPLICIT`, a tag
//! around the value, and `#[der(implicit = 0)]` is `[0] IMPLICIT`, a tag in
//! place of its own, which a choice and an `ANY` have not: an
//! `IMPLICIT` one of those is refused where the type is read
//! (`parso_der::OwnTag`). A field that is an `Option` is `OPTIONAL`, and a
//! tag on it is on the value it may hold. A field's `#[parso(as = A)]`
//! reads and writes it through the adapter `A`, a text one
//! `as = Text<P>` a `UTF8String`.

#![forbid(unsafe_code)]

use parso_derive::model::{self, inside, trait_lifetime, Body, Container, Direction, Keys, OwnKey, Place, Spec, Value};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned as _;
use syn::{Data, DeriveInput, Fields};

/// The tag a field or a variant is under.
enum Tagged {
    Own,
    Explicit(u32),
    Implicit(u32),
}

/// DER, as its derive says it: every question the model asks of the
/// format answered here, so that the model names no format by name.
/// Its fields by place, no null and no fields kept as their bytes.
const SPEC: Spec = Spec {
    ns: "der",
    shown: "DER",
    null: false,
    int_keys: false,
    int_tag: false,
    sorted_keys: false,
    keeps_rest: false,
    nests_on_thread: false,
    by_name: false,
    empty_enum: false,
    // DER's own keys: `#[der(explicit = 0)]`, `#[der(implicit = 0)]`,
    // and on a variant `#[der(oid = "1.2.840.113549.1.1.11")]`.
    own_keys: &[
        OwnKey { key: "explicit", places: &[Place::Field, Place::Variant], valued: true },
        OwnKey { key: "implicit", places: &[Place::Field, Place::Variant], valued: true },
        OwnKey { key: "oid", places: &[Place::Variant], valued: true },
    ],
    // Of the shared namespace, `default` and `as` on a field: every
    // other key, where it may stand, refused. `as = A` reads and writes
    // the field through `A`, the text adapters (`Text<P>` and what is
    // composed of them) the ones with tags of their own here — the
    // string tags `Got<Text<P>, T>` says; another shape says its own by
    // implementing `At` for its `Got`.
    refuses: &[
        (
            &[Place::Container],
            &["rename_all", "rename_all_fields", "deny_unknown", "default", "transparent", "from", "try_from", "into", "bound", "read_bound", "write_bound", "alias_all", "tag", "content", "tag_alias", "content_alias", "untagged", "array", "repr", "expecting", "allow_undecided", "validate"],
            ": a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`",
        ),
        (
            &[Place::Field],
            &["from", "try_from", "into", "name", "alias", "skip", "skip_read", "skip_write", "skip_if", "keep_none", "required", "validate", "flatten", "prefix", "key", "rest"],
            ": a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`",
        ),
        (
            &[Place::Variant],
            &["rename_all", "alias_all", "name", "alias", "skip", "default", "index", "other"],
            ": a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`",
        ),
    ],
    // `ext = N` is MessagePack's alone: passed over where
    // `#[parso(...)]` says it, refused here.
    passes: &[("ext", "MessagePack", "msgpack")],
};

/// What a field or a variant says beside its tag.
struct Marks {
    tagged: Tagged,
    /// The object identifier a variant is chosen by, as its bytes.
    oid: Option<(Vec<u8>, String)>,
}

/// An object identifier's dotted text as its contents' bytes (X.690
/// §8.19), or why it is none.
fn oid_bytes(text: &str) -> Result<Vec<u8>, String> {
    let arcs: Vec<u64> = text
        .split('.')
        .map(|a| if a.is_empty() || !a.bytes().all(|b| b.is_ascii_digit()) || (a.len() > 1 && a.starts_with('0')) { None } else { a.parse().ok() })
        .collect::<Option<_>>()
        .ok_or_else(|| format!("`{text}` is no object identifier: numbers with dots between"))?;
    let (first, second) = match arcs[..] {
        [first, second, ..] if first < 2 && second < 40 || first == 2 => (first, second),
        _ => return Err(format!("`{text}` is no object identifier: two numbers at least, the first 0, 1 or 2, and under 0 and 1 a second below 40")),
    };
    let lead = (first * 40).checked_add(second).ok_or_else(|| format!("`{text}`'s first two numbers are too large"))?;
    let mut bytes = Vec::new();
    for arc in std::iter::once(lead).chain(arcs[2..].iter().copied()) {
        let groups = (64 - arc.leading_zeros()).div_ceil(7).max(1);
        for group in (0..groups).rev() {
            let seven = (arc >> (7 * group)) as u8 & 0x7F;
            bytes.push(if group == 0 { seven } else { seven | 0x80 });
        }
    }
    Ok(bytes)
}

/// DER's own keys of a field or a variant, as the model kept them; a
/// field's `DEFAULT` (X.690 §11.5) is the model's `default`.
fn marks(said: &Keys) -> syn::Result<Marks> {
    let mut found = Tagged::Own;
    let mut oid = None;
    for s in &said.0 {
        let explicit = match s.key.as_str() {
            "explicit" => true,
            "implicit" => false,
            "oid" => {
                let text = match &s.value {
                    Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(t), .. })) => t.value(),
                    _ => return Err(syn::Error::new(s.span, "`oid` is the identifier's numbers, a string: `#[der(oid = \"1.2.840.113549.1.1.11\")]`")),
                };
                let bytes = oid_bytes(&text).map_err(|e| syn::Error::new(s.span, e))?;
                oid = Some((bytes, text));
                continue;
            }
            _ => continue,
        };
        if !matches!(found, Tagged::Own) {
            return Err(syn::Error::new(s.span, "one tag: `#[der(explicit = N)]` or `#[der(implicit = N)]`"));
        }
        let number = match &s.value {
            Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(n), .. })) => n.base10_parse::<u32>()?,
            Value::Expr(other) => return Err(syn::Error::new_spanned(other, "a tag's number, `#[der(explicit = 0)]`")),
            _ => return Err(syn::Error::new(s.span, "a tag's number, `#[der(explicit = 0)]`")),
        };
        found = if explicit { Tagged::Explicit(number) } else { Tagged::Implicit(number) };
    }
    Ok(Marks { tagged: found, oid })
}

/// The type a value of `ty` is read as, and what makes the value of it.
/// `step` is what an error read under it has put in front of its path.
/// `ty` is what the field's value is read as: its own type, or its
/// adapter's `Got<A, T>` — one `Option` the read's own wrapper keeps —
/// whose `.0` the read unwraps after the tag's own wrapper. `adapted`
/// says which.
fn read_of(
    krate: &TokenStream2,
    ty: &syn::Type,
    tagged: &Tagged,
    step: TokenStream2,
    adapted: bool,
) -> TokenStream2 {
    let wrapped = |of: &syn::Type| match tagged {
        Tagged::Own => quote! { #of },
        Tagged::Explicit(n) => quote! { #krate::Explicit<#n, #of> },
        Tagged::Implicit(n) => quote_spanned! {of.span()=> #krate::Implicit<#n, #of> },
    };
    // The adapter's `Got`, unwrapped last: one `.0` on the value, and
    // in an `Option` field's `.map`, the tag's wrapper's `.0` before it.
    let (own, unwrap) = match adapted {
        false => (quote! {}, quote! {}),
        true => (quote! { .0 }, quote! { .map(|got| got.0) }),
    };
    match (tagged, inside(ty, "Option")) {
        (Tagged::Own, option) => {
            let unwrap = match option.is_some() {
                true => unwrap,
                false => own,
            };
            quote! { <#ty as #krate::Read<'_, #krate::Der>>::read(cur).map_err(|e| #step)?#unwrap }
        }
        (_, Some(inner)) => {
            let wrapped = wrapped(inner);
            quote_spanned! {ty.span()=> <::core::option::Option<#wrapped> as #krate::Read<'_, #krate::Der>>::read(cur).map_err(|e| #step)?.map(|tagged| tagged.0#own) }
        }
        _ => {
            // Spanned at the type, where a tag it cannot take is said.
            let wrapped = wrapped(ty);
            quote_spanned! {ty.span()=> <#wrapped as #krate::Read<'_, #krate::Der>>::read(cur).map_err(|e| #step)?.0#own }
        }
    }
}

/// Whether a value of `ty` under its tag stands at the cursor.
fn at_of(krate: &TokenStream2, ty: &syn::Type, tagged: &Tagged) -> TokenStream2 {
    match tagged {
        Tagged::Own => quote! { <#ty as #krate::At>::at(cur) },
        Tagged::Explicit(n) | Tagged::Implicit(n) => quote! { cur.at(#krate::Tag::context(#n)) },
    }
}

/// `value`, a reference, written under its tag: by the field's `as`
/// adapter, `adapted` its `(A, T)` of what an `Option` field holds, its
/// text a `UTF8String`.
fn write_of(
    krate: &TokenStream2,
    value: TokenStream2,
    ty: &syn::Type,
    tagged: &Tagged,
    adapted: Option<(&syn::Type, &syn::Type)>,
) -> TokenStream2 {
    let one = |value: TokenStream2| match (tagged, adapted) {
        // The value written by its adapter, under its own tag, one
        // around it or one in place of it, as any other value is.
        (tagged, Some((a, t))) => match tagged {
            Tagged::Own => quote! { <#a as #krate::WriteAs<#krate::Der, #t>>::write_as(#value, out)?; },
            Tagged::Explicit(n) => quote! {
                out.constructed(#krate::Tag::context(#n), |out| <#a as #krate::WriteAs<#krate::Der, #t>>::write_as(#value, out))?;
            },
            Tagged::Implicit(n) => quote_spanned! {t.span()=>
                #krate::__private::assert_own_tag::<#krate::Got<#a, #t>>();
                out.implicit(#krate::Tag::context(#n));
                <#a as #krate::WriteAs<#krate::Der, #t>>::write_as(#value, out)?;
            },
        },
        _ => match tagged {
            Tagged::Own => quote! { #krate::Write::<#krate::Der>::write(#value, out)?; },
            Tagged::Explicit(n) => quote! {
                out.constructed(#krate::Tag::context(#n), |out| #krate::Write::<#krate::Der>::write(#value, out))?;
            },
            Tagged::Implicit(n) => {
                let own_ty = inside(ty, "Option").unwrap_or(ty);
                quote_spanned! {ty.span()=>
                    #krate::__private::assert_own_tag::<#own_ty>();
                    out.implicit(#krate::Tag::context(#n));
                    #krate::Write::<#krate::Der>::write(#value, out)?;
                }
            },
        },
    };
    // An `Option` field written by a tag on it, or by an adapter of
    // what it holds, is unwrapped first: a `None` writes nothing.
    match (tagged, inside(ty, "Option").is_some(), adapted.is_some()) {
        (Tagged::Explicit(_) | Tagged::Implicit(_), true, _) | (Tagged::Own, true, true) => {
            let held = one(quote! { held });
            quote! { if let ::core::option::Option::Some(held) = #value { #held } }
        }
        _ => one(value),
    }
}

/// The type read off `input` for DER, every attribute parsed, in one
/// direction.
fn parse(input: TokenStream2, dir: Direction) -> syn::Result<Container> {
    model::parse(&syn::parse2(input)?, &SPEC, dir)
}

fn expand_read(input: TokenStream2) -> TokenStream2 {
    let c = match parse(input, Direction::Read) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error(),
    };
    // The crate the emitted code names: the type's own
    // `#[der(crate = path)]` where it says one, `parso-der` or the
    // facade's `der` otherwise (`Container::krate`, one resolver).
    let krate = &c.krate("parso-der", "der");
    let input = &c.input;
    let name = &input.ident;
    let said = name.to_string();
    // The lifetime the tags are asked under: the read's, or where the
    // checks are a constant outside it, the type's own.
    let generic = input.generics.type_params().next().is_some() || input.generics.const_params().next().is_some();
    let life = trait_lifetime(&input.generics);
    let outer = match input.generics.lifetimes().next() {
        _ if generic => life.clone(),
        Some(l) => l.lifetime.clone(),
        None => syn::Lifetime::new("'static", proc_macro2::Span::call_site()),
    };
    let life = if generic { life } else { outer };
    let mut checks = TokenStream2::new();
    let (first, body) = match (&input.data, &c.body) {
        (Data::Struct(data), Body::Struct { shape, .. }) => {
            let mut reads = Vec::new();
            let mut names = Vec::new();
            let mut tags = Vec::new();
            for ((place, field), f) in data.fields.iter().enumerate().zip(shape.fields()) {
                let tagged = match marks(&f.said) {
                    Ok(m) => m.tagged,
                    Err(e) => return e.to_compile_error(),
                };
                let default = f.default.as_ref();
                let optional = f.optional();
                let absent = default.is_some() || optional && !matches!(tagged, Tagged::Own);
                // What the field's value is read as: its own type, or its
                // adapter's `Got`, an `Option` field's of what it holds,
                // the read's own wrapper keeping the `Option`
                // (`Field::adapted`).
                let adapted = f.adapted();
                let read_ty = match adapted {
                    Some((a, t)) => match optional {
                        true => syn::parse_quote_spanned! {a.span()=> ::core::option::Option<#krate::Got<#a, #t>> },
                        false => syn::parse_quote_spanned! {a.span()=> #krate::Got<#a, #t> },
                    },
                    None => field.ty.clone(),
                };
                tags.push((
                    tags_of(krate, &read_ty, &tagged, absent, &life),
                    field.ty.span(),
                ));
                if optional && default.is_some() {
                    return syn::Error::new_spanned(
                        &field.ty,
                        "an `Option` is OPTIONAL, absent as `None`; a DEFAULT goes on a field of the value's own type",
                    )
                    .to_compile_error();
                }
                let held = format_ident!("__f{place}");
                let step = match &field.ident {
                    Some(ident) => {
                        let name = ident.to_string();
                        let name = name.strip_prefix("r#").unwrap_or(&name).to_string();
                        quote! { e.in_field(#name) }
                    }
                    None => quote! { e.in_index(#place) },
                };
                let read = read_of(krate, &read_ty, &tagged, step.clone(), adapted.is_some());
                match default {
                    None => reads.push(quote! { let #held = #read; }),
                    Some(default) => {
                        // Absent, it is the default; written, it is not it
                        // (X.690 §11.5), which DER leaves out.
                        let (ty, at) = (&field.ty, at_of(krate, &read_ty, &tagged));
                        reads.push(quote! {
                            let #held: #ty = if #at {
                                let __at = cur.pos();
                                let __v: #ty = #read;
                                if __v == #default {
                                    let e = #krate::__private::written_default(__at);
                                    return ::core::result::Result::Err(#step);
                                }
                                __v
                            } else {
                                #default
                            };
                        });
                    }
                }
                names.push(match &field.ident {
                    Some(ident) => quote! { #ident: #held },
                    None => quote! { #held },
                });
            }
            checks = tag_checks(krate, &tags, true);
            let made = match &data.fields {
                Fields::Named(_) => quote! { #name { #(#names),* } },
                Fields::Unnamed(_) => quote! { #name(#(#names),*) },
                Fields::Unit => quote! { #name },
            };
            (
                quote! { #krate::Tags::of(&[#krate::Tag::SEQUENCE]) },
                quote! {
                    cur.begin(#krate::Tag::SEQUENCE)?;
                    #(#reads)*
                    cur.end()?;
                    ::core::result::Result::Ok(#made)
                },
            )
        }
        (Data::Enum(data), Body::Enum { vars, .. }) if by_oid(vars) => {
            match oid_read(krate, name, data, vars) {
                Ok(read) => (quote! { #krate::Tags::of(&[#krate::Tag::SEQUENCE]) }, read),
                Err(e) => return e.to_compile_error(),
            }
        }
        (Data::Enum(data), Body::Enum { vars, .. }) => {
            let mut arms = Vec::new();
            let mut tags = Vec::new();
            for (variant, var) in data.variants.iter().zip(vars) {
                let (ty, tagged) = match held_by(variant, var) {
                    Ok(held) => held,
                    Err(e) => return e.to_compile_error(),
                };
                tags.push((tags_of(krate, ty, &tagged, false, &life), ty.span()));
                let (ident, at, read) = (
                    &variant.ident,
                    at_of(krate, ty, &tagged),
                    read_of(krate, ty, &tagged, quote! { e }, false),
                );
                arms.push(quote! {
                    if #at {
                        return ::core::result::Result::Ok(#name::#ident(#read));
                    }
                });
            }
            checks = tag_checks(krate, &tags, false);
            let each = tags.iter().map(|(t, _)| t);
            (
                quote! { #krate::Tags::NONE #(.union(#each))* },
                quote! {
                    #(#arms)*
                    ::core::result::Result::Err(cur.refuse(::core::concat!("`", #said, "`")))
                },
            )
        }
        _ => unreachable!("the model refuses a union"),
    };
    let life = trait_lifetime(&input.generics);
    let header = model::impl_header(&c, &life);
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut read_preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    for tp in input.generics.type_params() {
        let id = &tp.ident;
        read_preds.push(quote! { #id: #krate::Read<#life, #krate::Der> + #krate::At<#life> });
    }
    let where_read = if read_preds.is_empty() { quote! {} } else { quote! { where #(#read_preds),* } };
    // The checks of the tags, a constant beside the impls, or for a type
    // of parameters, which no constant outside can name, one in `read`,
    // held where the type is built with its parameters said.
    let (outside, inside) = match (checks.is_empty(), generic) {
        (true, _) => (TokenStream2::new(), TokenStream2::new()),
        (_, true) => (TokenStream2::new(), quote! { const { #checks }; }),
        _ => {
            let statics = input.generics.lifetimes().map(|_| quote! { 'static });
            let check_life = input.generics.lifetimes().count();
            if check_life > 1 {
                let mut check_checks = checks.to_string();
                let first_life = input.generics.lifetimes().next().unwrap().lifetime.to_string();
                check_checks = check_checks.replace(&format!("At < {first_life}"), "At < 'static");
                let check_tokens: TokenStream2 = check_checks.parse().unwrap_or(checks);
                (
                    quote! {
                        const _: () = { #check_tokens };
                    },
                    TokenStream2::new(),
                )
            } else {
                (
                    quote! {
                        impl #impl_generics #name #ty_generics #where_clause {
                            #[doc(hidden)]
                            const __PARSO_DER_TAGS: () = { #checks };
                        }
                        const _: () = #name::<#(#statics),*>::__PARSO_DER_TAGS;
                    },
                    TokenStream2::new(),
                )
            }
        }
    };
    // A struct is a SEQUENCE, under a tag an IMPLICIT one may replace, and
    // so is a choice by an identifier; a choice of values has none.
    let own_tag = match &c.body {
        Body::Struct { .. } => true,
        Body::Enum { vars, .. } => by_oid(vars),
    }
    .then(|| quote! { impl #impl_generics #krate::OwnTag for #name #ty_generics #where_clause {} });
    quote! {
        const _: () = {
            #header #krate::Read<#life, #krate::Der> for #name #ty_generics #where_read {
                fn read(cur: &mut #krate::Reader<#life>) -> ::core::result::Result<Self, #krate::Error> {
                    #inside
                    #body
                }
            }

            #header #krate::At<#life> for #name #ty_generics #where_read {
                const FIRST: #krate::Tags = #first;
            }

            #own_tag
            #outside
        };
    }
}

/// The tags a value of `ty` stands under, as its type says them, the
/// tag on it if one; `absent` where it may be absent and its type does
/// not say so, under a tag or `DEFAULT`.
fn tags_of(
    krate: &TokenStream2,
    ty: &syn::Type,
    tagged: &Tagged,
    absent: bool,
    life: &syn::Lifetime,
) -> TokenStream2 {
    let tags = match tagged {
        Tagged::Own => quote_spanned! {ty.span()=> <#ty as #krate::At<#life>>::FIRST },
        Tagged::Explicit(n) | Tagged::Implicit(n) => {
            quote! { #krate::__private::Context::<#n>::TAGS }
        }
    };
    if absent { quote! { #tags.or_absent() } } else { tags }
}

/// The checks, when the program is compiled, that a value is read as
/// the field or variant it was written as (X.680): the tags of a run of
/// OPTIONAL or DEFAULT fields and of the field after it meet nowhere,
/// nor a choice's variants'; an ANY, which meets every tag, ends the
/// struct or the choice. Each is said at the later one.
fn tag_checks(
    krate: &TokenStream2,
    tags: &[(TokenStream2, proc_macro2::Span)],
    sequence: bool,
) -> TokenStream2 {
    let n = tags.len();
    let each = tags.iter().map(|(t, _)| t);
    let (any, meet) = match sequence {
        true => (
            "an optional ANY takes whatever value comes next: it is the last field, or under a tag, `#[der(explicit = N)]`",
            "an OPTIONAL or DEFAULT field before this one is under a tag of this one's, and would read its value: put one of them under a tag of its own, `#[der(explicit = N)]`",
        ),
        false => (
            "an ANY is whatever value stands here, and no variant after it would be read: it is the last variant, or under a tag, `#[der(explicit = N)]`",
            "a variant before this one is under a tag of this one's, and would read its value: a CHOICE's tags are distinct, so put one under a tag of its own, `#[der(explicit = N)]`",
        ),
    };
    let checks = tags.iter().enumerate().map(|(k, (_, span))| {
        quote_spanned! {*span=>
            if #krate::__private::any_before_end(&__tags, #k, #sequence) { ::core::panic!(#any) }
            if #krate::__private::meets_before(&__tags, #k, #sequence) { ::core::panic!(#meet) }
        }
    });
    quote! {
        let __tags: [#krate::Tags; #n] = [#(#each),*];
        #(#checks)*
    }
}

/// The one type a variant holds, and its tag.
fn held_by<'v>(variant: &'v syn::Variant, var: &model::Var) -> syn::Result<(&'v syn::Type, Tagged)> {
    match &variant.fields {
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => Ok((&fields.unnamed[0].ty, marks(&var.said)?.tagged)),
        _ => Err(syn::Error::new_spanned(variant, "a choice's variant holds one value: `Name(Type)`")),
    }
}

/// Whether an enum is a choice by an object identifier: a variant of it
/// says `oid`, whatever it says there, so that an identifier that is
/// none is refused as such and not as a variant of another choice.
fn by_oid(vars: &[model::Var]) -> bool {
    vars.iter().any(|v| v.said.has("oid"))
}

/// A variant of a choice by an identifier: its identifier's bytes, or
/// none for the last, which holds the identifier and the rest; and what
/// it holds after the identifier, if anything.
struct ByOid<'a> {
    ident: &'a syn::Ident,
    oid: Option<(Vec<u8>, String)>,
    rest: Option<&'a syn::Type>,
}

/// The variants of a choice by an identifier, held to its shapes: each
/// says `oid` and holds nothing (no parameters) or one value (the
/// parameters, `Option<T>` where they may be absent); the last may say
/// none and hold the identifier and the rest, `Other(Oid<'a>, Option<Raw<'a>>)`.
fn by_oid_variants<'a>(data: &'a syn::DataEnum, vars: &[model::Var]) -> syn::Result<Vec<ByOid<'a>>> {
    let n = data.variants.len();
    let mut out: Vec<ByOid<'_>> = Vec::new();
    for ((place, v), var) in data.variants.iter().enumerate().zip(vars) {
        let m = marks(&var.said)?;
        if !matches!(m.tagged, Tagged::Own) {
            return Err(syn::Error::new_spanned(v, "a choice by an object identifier is a SEQUENCE of it and what follows; its variants take no tag"));
        }
        let fields: Vec<&syn::Type> = v.fields.iter().map(|f| &f.ty).collect();
        match (&m.oid, fields.len(), matches!(v.fields, Fields::Named(_))) {
            (_, _, true) => return Err(syn::Error::new_spanned(v, "a variant holds the parameters, `Name(Type)`, or nothing")),
            (Some(_), 0 | 1, _) => {}
            (Some(_), _, _) => return Err(syn::Error::new_spanned(v, "a variant chosen by its `oid` holds the parameters, one value, or nothing")),
            (None, 2, _) if place + 1 == n => {}
            (None, ..) => {
                return Err(syn::Error::new_spanned(
                    v,
                    "in a choice by an object identifier every variant says its `oid`, but the last, which may hold any other: `Other(Oid<'a>, Option<Raw<'a>>)`",
                ))
            }
        }
        if let Some((bytes, text)) = &m.oid
            && let Some(twice) = out.iter().find(|o| o.oid.as_ref().is_some_and(|(b, _)| b == bytes))
        {
            return Err(syn::Error::new_spanned(v, format!("`{text}` chooses `{}` already", twice.ident)));
        }
        out.push(ByOid { ident: &v.ident, oid: m.oid, rest: match fields.len() { 1 => Some(fields[0]), 2 => Some(fields[1]), _ => None } });
    }
    Ok(out)
}

/// A choice by an identifier read: the SEQUENCE, the identifier, the
/// variant whose `oid` it is and what it holds, and the end.
fn oid_read(
    krate: &TokenStream2,
    name: &syn::Ident,
    data: &syn::DataEnum,
    vars: &[model::Var],
) -> syn::Result<TokenStream2> {
    let vs = by_oid_variants(data, vars)?;
    let mut arms = Vec::new();
    let mut other = None;
    for v in &vs {
        let ident = v.ident;
        match (&v.oid, v.rest) {
            (Some((bytes, _)), None) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                arms.push(quote! { #bytes => #name::#ident, });
            }
            (Some((bytes, text)), Some(ty)) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                arms.push(quote! {
                    #bytes => #name::#ident(<#ty as #krate::Read<'_, #krate::Der>>::read(cur).map_err(|e| e.in_field(#text))?),
                });
            }
            (None, Some(ty)) => {
                other = Some(quote! {
                    _ => #name::#ident(__oid, <#ty as #krate::Read<'_, #krate::Der>>::read(cur).map_err(|e| e.in_field("parameters"))?),
                });
            }
            (None, None) => unreachable!("held to its shapes"),
        }
    }
    let other = other.unwrap_or_else(|| {
        quote! {
            _ => return ::core::result::Result::Err(#krate::__private::unknown_oid(__at, &__oid)),
        }
    });
    Ok(quote! {
        cur.begin(#krate::Tag::SEQUENCE)?;
        let __at = cur.pos();
        let __oid = <#krate::Oid<'_> as #krate::Read<'_, #krate::Der>>::read(cur)?;
        let __v = match __oid.as_bytes() {
            #(#arms)*
            #other
        };
        cur.end()?;
        ::core::result::Result::Ok(__v)
    })
}

/// A choice by an identifier written: a SEQUENCE of the variant's
/// identifier and what it holds.
fn oid_write(
    krate: &TokenStream2,
    name: &syn::Ident,
    data: &syn::DataEnum,
    vars: &[model::Var],
) -> syn::Result<TokenStream2> {
    let vs = by_oid_variants(data, vars)?;
    let arms = vs.iter().map(|v| {
        let ident = v.ident;
        match (&v.oid, v.rest) {
            (Some((bytes, _)), None) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                quote! { #name::#ident => out.primitive(#krate::Tag::OBJECT_IDENTIFIER, #bytes), }
            }
            (Some((bytes, _)), Some(_)) => {
                let bytes = proc_macro2::Literal::byte_string(bytes);
                quote! {
                    #name::#ident(held) => {
                        out.primitive(#krate::Tag::OBJECT_IDENTIFIER, #bytes)?;
                        #krate::Write::<#krate::Der>::write(held, out)
                    }
                }
            }
            (None, _) => quote! {
                #name::#ident(oid, held) => {
                    #krate::Write::<#krate::Der>::write(oid, out)?;
                    #krate::Write::<#krate::Der>::write(held, out)
                }
            },
        }
    });
    Ok(quote! {
        out.constructed(#krate::Tag::SEQUENCE, |out| match self {
            #(#arms)*
        })
    })
}

fn expand_write(input: TokenStream2) -> TokenStream2 {
    let c = match parse(input, Direction::Write) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error(),
    };
    // As `expand_read`'s: the type's own `#[der(crate = path)]` where
    // it says one, the format's crate otherwise.
    let krate = &c.krate("parso-der", "der");
    let input = &c.input;
    let name = &input.ident;
    let body = match (&input.data, &c.body) {
        (Data::Struct(data), Body::Struct { shape, .. }) => {
            let mut writes = Vec::new();
            for ((place, field), f) in data.fields.iter().enumerate().zip(shape.fields()) {
                let tagged = match marks(&f.said) {
                    Ok(m) => m.tagged,
                    Err(e) => return e.to_compile_error(),
                };
                let default = f.default.as_ref();
                let value = match &field.ident {
                    Some(ident) => quote! { &self.#ident },
                    None => {
                        let index = syn::Index::from(place);
                        quote! { &self.#index }
                    }
                };
                let write = write_of(krate, value.clone(), &field.ty, &tagged, f.adapted());
                writes.push(match default {
                    None => write,
                    Some(default) => {
                        let ty = &field.ty;
                        quote! {
                            if *#value != { let __d: #ty = #default; __d } {
                                #write
                            }
                        }
                    }
                });
            }
            quote! {
                out.constructed(#krate::Tag::SEQUENCE, |out| {
                    #(#writes)*
                    ::core::result::Result::Ok(())
                })
            }
        }
        (Data::Enum(data), Body::Enum { vars, .. }) if by_oid(vars) => {
            match oid_write(krate, name, data, vars) {
                Ok(write) => write,
                Err(e) => return e.to_compile_error(),
            }
        }
        (Data::Enum(data), Body::Enum { vars, .. }) => {
            let mut arms = Vec::new();
            for (variant, var) in data.variants.iter().zip(vars) {
                let (ty, tagged) = match held_by(variant, var) {
                    Ok(held) => held,
                    Err(e) => return e.to_compile_error(),
                };
                let (ident, write) = (
                    &variant.ident,
                    write_of(krate, quote! { held }, ty, &tagged, None),
                );
                arms.push(quote! { #name::#ident(held) => { #write } });
            }
            quote! {
                match self {
                    #(#arms)*
                }
                ::core::result::Result::Ok(())
            }
        }
        _ => unreachable!("the model refuses a union"),
    };
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut write_preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    for tp in input.generics.type_params() {
        let id = &tp.ident;
        write_preds.push(quote! { #id: #krate::Write<#krate::Der> });
    }
    let where_write = if write_preds.is_empty() { quote! {} } else { quote! { where #(#write_preds),* } };
    quote! {
        const _: () = {
            impl #impl_generics #krate::Write<#krate::Der> for #name #ty_generics #where_write {
                fn write(&self, out: &mut #krate::Writer) -> ::core::result::Result<(), #krate::Error> {
                    #body
                }
            }
        };
    }
}

fn read_stand_in(input: &DeriveInput) -> TokenStream2 {
    let krate = krate();
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut out = parso_derive::read_stand_in(input, &krate, "Der");
    out.extend(quote! {
        impl<'__parso_i, #params> #krate::At<'__parso_i> for #name #ty_generics #where_clause {
            const FIRST: #krate::Tags = #krate::Tags::NONE;
        }
    });
    out
}

fn write_stand_in(input: &DeriveInput) -> TokenStream2 {
    let krate = krate();
    parso_derive::write_stand_in(
        input,
        &krate,
        "Der",
        quote! { #krate::Writer },
        quote! { #krate::Error },
    )
}

/// Where emitted code finds `parso_der`: by its name where the user
/// depends on it, as `parso::der` through the facade otherwise — or
/// the type's own `#[der(crate = path)]`, which `expand_read` and
/// `expand_write` thread through what they emit.
fn krate() -> TokenStream2 {
    parso_derive::runtime("parso-der", "der")
}

/// `#[derive(ReadDer)]`: a struct from a `SEQUENCE` of its fields in
/// order, an enum from the one of its variants that stands there.
#[proc_macro_derive(ReadDer, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_der(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_read, read_stand_in).into()
}

/// `#[derive(WriteDer)]`: a struct as a `SEQUENCE` of its fields in
/// order, an enum as the value its variant holds.
#[proc_macro_derive(WriteDer, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_der(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_write, write_stand_in).into()
}
