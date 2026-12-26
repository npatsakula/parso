//! What a derive emits from a model, the pieces the record derive
//! ([`crate::record`]) and a format's own derive — JSON's, XML's, one
//! of your own — both say, said once: the half moved out of
//! [`crate::model`], which reads a type and what its attributes say
//! of it and emits nothing, and the twins the record derive and
//! JSON's each had a copy of, merged into one that emits byte for
//! byte what each did, a parameter saying where they differ — how a
//! type is read, what a unit's kinds are, the message of a field that
//! is missing — and the untagged order check, [`Order`], which the
//! record derive said and JSON's own walk of the spellings stood in
//! for until it said the same.

use crate::model::{echoed_params, trait_lifetime, Body, Container, Field, Layout, Names, Repr, Shape, Tagging, Var, Via};
use crate::untagged::{Leaf, Pair};
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use std::borrow::Cow;
use syn::spanned::Spanned as _;
use syn::Ident;

/// The body of a `Read` impl's `read` for a type read `from` or
/// `try_from` another, or `None` for one read as itself: `at` is the
/// reader's position in the format's spelling, `span` the span from
/// `__at` to where the other type's read ended.
pub fn read_via(c: &Container, read_trait: &TokenStream2, error: &TokenStream2, at: &TokenStream2, span: &TokenStream2) -> Option<TokenStream2> {
    if let Body::Enum { vars, repr: Repr::Discriminant, .. } = &c.body {
        let (name, ids) = (&c.ident, vars.iter().map(|v| &v.ident));
        return Some(quote! {
            let __at = #at;
            let __n = <i64 as #read_trait>::read(cur)?;
            #(if __n == Self::#ids as i64 { return ::core::result::Result::Ok(Self::#ids); })*
            ::core::result::Result::Err(#error::custom(::std::format!("{__n} is the discriminant of no variant of `{}`", ::core::stringify!(#name))).with_span(#span))
        });
    }
    Some(match &c.read {
        Via::From(from) => quote! { <#from as #read_trait>::read(cur).map(::core::convert::From::from) },
        Via::TryFrom(from) => quote! {
            let __at = #at;
            let __v = <#from as #read_trait>::read(cur)?;
            ::core::convert::TryFrom::try_from(__v).map_err(|e| #error::custom(e).with_span(#span))
        },
        // A type has no adapter; one written `into` another is written as itself.
        Via::Own | Via::As(_) | Via::Into(_) => return None,
    })
}

/// The body of a `Write` impl's `write` for a `repr` enum, `write` the
/// format's write of a value: its discriminant written. `None` for
/// another.
pub fn repr_write(c: &Container, write: &TokenStream2, error: &TokenStream2) -> Option<TokenStream2> {
    let Body::Enum { vars, repr: Repr::Discriminant, .. } = &c.body else { return None };
    let ids = vars.iter().map(|v| &v.ident);
    let skipped = c.skipped_arms(error);
    Some(quote! {
        match self {
            #(Self::#ids => #write(&(Self::#ids as i64), out)?,)*
            #skipped
        }
    })
}

/// The body of a `Read` impl's `read`, `body`, its error said by the
/// container's `expecting` and its value checked by its `validate`,
/// where it says them: `at` and `span` as [`read_via`]'s.
pub fn read_validated(c: &Container, body: TokenStream2, read_trait: &TokenStream2, error: &TokenStream2, at: &TokenStream2, span: &TokenStream2) -> TokenStream2 {
    // `expecting`: an error of a value of a kind the type does not read
    // says what it does.
    let body = match &c.expecting {
        None => body,
        Some(what) => quote! {
            let __other = cur.value_kind() & <Self as #read_trait>::KINDS == 0;
            (|| -> ::core::result::Result<Self, #error> { #body })().map_err(|e| if __other { e.expecting(#what) } else { e })
        },
    };
    let Some(check) = &c.validate else { return body };
    quote! {
        let __at = #at;
        let __v: Self = (|| -> ::core::result::Result<Self, #error> { #body })()?;
        #check(&__v).map_err(|e| #error::custom(e).with_span(#span))?;
        ::core::result::Result::Ok(__v)
    }
}

/// A field's value read by its `validate`, where it says one: read as
/// `Spanned` of its type, or of the type it is `from` or `try_from`,
/// converted, checked, a refusal said at its span. `read` makes the
/// read of a type, a `Result`; the expression is a `Result` of the
/// field's type, of what an `Option` holds.
pub fn validated_read(f: &Field, krate: &TokenStream2, read: impl Fn(&syn::Type) -> TokenStream2) -> Option<TokenStream2> {
    let check = f.validate.as_ref()?;
    let held = f.inner_ty.as_ref().unwrap_or(&f.ty);
    let (read_ty, make) = match &f.read {
        // The span read is of the type converted from, so a `try_from`'s
        // error and the check's are said where it stood.
        Via::From(from) => (from.clone(), quote! { ::core::convert::From::from(__s.value) }),
        Via::TryFrom(from) => (
            from.clone(),
            quote! { ::core::convert::TryFrom::try_from(__s.value).map_err(|e| #krate::Error::custom(e).with_span(__span.clone()))? },
        ),
        Via::Own => (held.clone(), quote! { __s.value }),
        // The model refuses an adapter beside `validate`; `into` is a write's.
        Via::As(_) | Via::Into(_) => unreachable!("`as` beside `validate`, or `into` of a read"),
    };
    let read = read(&syn::parse_quote! { #krate::Spanned<#read_ty> });
    Some(quote! {
        #read.and_then(|__s| {
            let __span = __s.span;
            let __v: #held = #make;
            #check(&__v).map_err(|e| #krate::Error::custom(e).with_span(__span))?;
            ::core::result::Result::Ok(__v)
        })
    })
}

/// A newtype read (`Layout::Newtype`'s field): `only` by `read`, an
/// expression of its type, the others their `place_default`.
pub fn newtype_read(c: &Container, only: &Field, read: impl Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let members = c.fields().iter().map(|f| {
        let member = &f.member;
        let value = if f.member == only.member { read(f) } else { f.place_default() };
        quote! { #member: #value }
    });
    quote! { ::core::result::Result::Ok(Self { #(#members),* }) }
}

/// The `where` clause of an impl: the type's own, and for each of its
/// type parameters `bound` of it (`T: Read<'i, Json>`), or in place of
/// those the container's `bound = "…"`.
/// Whether `id` stands in `tt`, at any depth of its groups.
fn named_in(tt: &proc_macro2::TokenTree, id: &Ident) -> bool {
    match tt {
        proc_macro2::TokenTree::Ident(i) => i == id,
        proc_macro2::TokenTree::Group(g) => g.stream().into_iter().any(|tt| named_in(&tt, id)),
        _ => false,
    }
}

pub fn where_clause(c: &Container, bound: impl Fn(&Ident) -> TokenStream2) -> TokenStream2 {
    let own = c.input.generics.where_clause.as_ref().map(|w| {
        let p = &w.predicates;
        quote! { #p }
    });
    let added: Vec<TokenStream2> = match &c.bound {
        Some(preds) => preds.iter().map(|p| quote! { #p }).collect(),
        // A parameter only skipped fields name is bound by nothing here:
        // `PhantomData<T>` skipped asks nothing of `T`.
        None => c
            .input
            .generics
            .type_params()
            .filter(|t| {
                let named = |f: &&Field| {
                    let ty = &f.ty;
                    quote! { #ty }.into_iter().any(|tt| named_in(&tt, &t.ident))
                };
                c.every_field().iter().filter(|f| !f.skip()).any(|f| named(f)) || c.every_field().is_empty()
            })
            .map(|t| {
                let id = &t.ident;
                let b = bound(id);
                quote! { #id: #b }
            })
            .collect(),
    };
    if own.is_none() && added.is_empty() {
        return quote! {};
    }
    let own = own.into_iter();
    quote! { where #(#own,)* #(#added,)* }
}

/// A struct's `Fields::KEYS` or its `WriteFields::KEYS` — `names`
/// saying which — and for each field it flattens a check at compile
/// time that the field keeps no `rest` and takes no key another field
/// before it takes (`Keys::refused`). `private` is the format crate's
/// `__private`, `of` names a type's impl over `life`; `ints` says the
/// format's keys may be integers.
///
/// The checks of a struct are constants beside its impl, and those of a
/// struct with type parameters, which no constant outside can name, a
/// statement for the struct's `read`, held where the type is built with its
/// parameters said (`cargo build`, not `cargo check`). Returned are the
/// constant `KEYS`, the checks beside the impl, and the statement.
#[allow(clippy::too_many_arguments)]
pub fn keys(
    c: &Container,
    fields: &[Field],
    private: &TokenStream2,
    life: &TokenStream2,
    of: impl Fn(&syn::Type, &TokenStream2) -> TokenStream2,
    ints: bool,
    tag: Option<&str>,
    names: Names,
) -> (TokenStream2, TokenStream2, TokenStream2) {
    // The keys the tag itself is read or written by, for an enum whose
    // impl is a variant's: the tag and its aliases read, the tag alone
    // written. The fields of a write's container are already its write
    // names, and no alias is written.
    let tag_own: Vec<String> = match (tag, names) {
        (Some(t), Names::Read) => std::iter::once(t.to_owned()).chain(c.tag_aliases().iter().cloned()).collect(),
        (Some(t), Names::Write) => vec![t.to_owned()],
        (None, _) => Vec::new(),
    };
    let read = fields.iter().filter(|f| f.is_keyed());
    let own: Vec<String> = tag_own.into_iter().chain(read
        .flat_map(|f| {
            let first = match (ints, f.key) {
                (true, Some(n)) => format!("\0{n}"),
                _ => f.name.clone(),
            };
            match names {
                Names::Read => std::iter::once(first).chain(f.aliases.iter().cloned()).collect::<Vec<_>>(),
                Names::Write => vec![first],
            }
        }))
        .collect();
    let flat: Vec<(&Field, &str)> = fields.iter().filter_map(|f| Some((f, f.flatten()?))).collect();
    let pairs = flat.iter().map(|(f, prefix)| {
        let of = of(&f.ty, life);
        quote! { (#prefix, &#of::KEYS) }
    });
    let rest = fields.iter().any(Field::rest);
    let konst = quote! {
        const KEYS: #private::Keys = #private::Keys { own: &[#(#own),*], flat: &[#(#pairs),*], rest: #rest, all: false };
    };
    if flat.is_empty() {
        return (konst, quote! {}, quote! {});
    }
    let generics = &c.input.generics;
    let written = names == Names::Write;
    let check = |outer: &TokenStream2, i: usize, f: &Field| {
        quote::quote_spanned! { f.member.span()=>
            if let ::core::option::Option::Some(__m) = #private::Keys::refused(&#outer::KEYS, #i, #written) {
                ::core::panic!("{}", __m.as_str())
            }
        }
    };
    if generics.type_params().next().is_some() || generics.const_params().next().is_some() {
        let outer = of(&syn::parse_quote! { Self }, life);
        let checks = flat.iter().enumerate().map(|(i, (f, _))| check(&outer, i, f));
        return (konst, quote! {}, quote! { const { #(#checks)* }; });
    }
    let name = &c.ident;
    let statics = generics.lifetimes().map(|_| quote! { 'static });
    let outer = of(&syn::parse_quote! { #name<#(#statics),*> }, &quote! { 'static });
    let checks = flat.iter().enumerate().map(|(i, (f, _))| {
        let check = check(&outer, i, f);
        quote::quote_spanned! { f.member.span()=> const _: () = #check; }
    });
    (konst, quote! { #(#checks)* }, quote! {})
}

/// The struct put together by `build`, given whether the container's
/// default `__d` is at hand, which is made only when a field that takes
/// from it is missing: a `skip`ped one, or one whose slot of those
/// [`Field::read_alone`] in order, `slots`, is `None`. The default runs
/// no code a document does not ask for.
pub fn with_default(
    default: Option<&syn::Expr>,
    fields: &[Field],
    slots: &[TokenStream2],
    build: impl Fn(bool) -> TokenStream2,
) -> TokenStream2 {
    let Some(e) = default else { return build(false) };
    let mut slots = slots.iter();
    let mut missing = Vec::new();
    for f in fields {
        let slot = f.read_alone().then(|| slots.next().expect("a slot of each field read alone"));
        match (f.default.is_some() || f.rest() || f.flatten().is_some(), slot) {
            (true, _) => {}
            (false, Some(s)) => missing.push(quote! { #s.is_none() }),
            (false, None) => {
                let with = build(true);
                return quote! {{ let __d: Self = #e; #with }};
            }
        }
    }
    if missing.is_empty() {
        return build(false);
    }
    let (with, without) = (build(true), build(false));
    quote! {
        if #(#missing)||* {
            let __d: Self = #e;
            #with
        } else {
            #without
        }
    }
}

// ---- the twins, one of each ------------------------------------------
//
// The record derive and JSON's each had a copy of these; the merged one
// emits what each did, a parameter saying where they differ.

/// The pattern binding a variant's fields by reference.
pub fn bind(v: &Var) -> TokenStream2 {
    let binds = v.shape.fields().iter().map(|f| {
        let (member, ident) = (&f.member, &f.ident);
        match member {
            syn::Member::Named(_) => quote! { #ident },
            syn::Member::Unnamed(_) => quote! { #member: #ident },
        }
    });
    quote! { { #(#binds),* } }
}

/// The kinds of value the field's read takes, `Read::KINDS`'s bits: a
/// field read by its adapter takes the adapter's, `Got<A, T>`'s of it
/// — the `Option` it is spelled over carrying the null its read's own
/// wrapper takes — and any value, where the field is read another way
/// — `from` or `try_from` — or skipped in this direction alone by its
/// place, its value read and dropped.
pub fn field_kinds(krate: &TokenStream2, f: &Field, read: &TokenStream2) -> TokenStream2 {
    let (kind, ty) = (quote! { #krate::__private::kind }, &f.ty);
    if f.placed() {
        return quote! { #kind::ANY };
    }
    match &f.read {
        Via::From(_) | Via::TryFrom(_) => quote! { #kind::ANY },
        Via::As(as_ty) => quote! { <#krate::Got<#as_ty, #ty> as #read>::KINDS },
        Via::Own => quote! { <#ty as #read>::KINDS },
        Via::Into(_) => unreachable!("`into` is a write's; the parse sets `write` alone"),
    }
}

/// The kinds of value the field's write makes, `Read::WRITTEN`'s bits:
/// a field written by its adapter makes the adapter's, `Got<A, T>`'s
/// of it. Any value, where the field is written another way — `from`,
/// `try_from` or `into`. A field skipped for reading alone is written
/// as any other.
pub fn field_written(krate: &TokenStream2, f: &Field, read: &TokenStream2) -> TokenStream2 {
    let (kind, ty) = (quote! { #krate::__private::kind }, &f.ty);
    if matches!(f.read, Via::From(_) | Via::TryFrom(_)) || matches!(f.write, Via::Into(_)) {
        return quote! { #kind::ANY };
    }
    match &f.write {
        Via::As(as_ty) => quote! { <#krate::Got<#as_ty, #ty> as #read>::WRITTEN },
        Via::Own => quote! { <#ty as #read>::WRITTEN },
        Via::Into(_) | Via::From(_) | Via::TryFrom(_) => unreachable!("`from` and `try_from` are a read's; the parse sets `read` alone"),
    }
}

/// The kinds of value a shape is read from, one variant of an untagged
/// enum's or a struct's own: `unit` what a unit's are — `<() as
/// #read>::KINDS` where the format reads a unit through the trait, the
/// format's `kind::NULL` where it is the literal — and `raw` whether a
/// tuple of one field is the value even where the field is `skip`ped
/// (JSON's untagged read says so of the variant it tries; the record
/// formats' kinds are the fields they read, a `skip`ped one left out).
pub fn shape_kinds(krate: &TokenStream2, c: &Container, read: &TokenStream2, unit: &TokenStream2, raw: bool, shape: &Shape) -> TokenStream2 {
    let kind = quote! { #krate::__private::kind };
    match shape {
        Shape::Unit => unit.clone(),
        Shape::Tuple(fields) => {
            // A field skipped this direction alone by its place is held:
            // its value read and dropped.
            let held: Vec<&Field> = match raw {
                true => fields.iter().collect(),
                false => fields.iter().filter(|f| !f.skip() || f.placed()).collect(),
            };
            match &held[..] {
                [one] => field_kinds(krate, one, read),
                _ => quote! { #kind::ARRAY },
            }
        }
        // A named shape is a map's, an array's only under `array`.
        Shape::Named(_) => match c.array() {
            true => quote! { #kind::MAP | #kind::ARRAY },
            false => quote! { #kind::MAP },
        },
    }
}

/// The kinds of value a shape's write makes, one variant of an
/// untagged enum's or a struct's own: `unit` what a unit's are — the
/// write's twin of what [`shape_kinds`] is told — `raw` whether a
/// tuple of one field is its value even where the field is `skip`ped,
/// and a named shape a map's, an array's only under `array`, which is
/// the only form it is written in. What the fields of a named shape
/// write is not asked: the consts stay shallow, a shape's written
/// being its own.
pub fn shape_written(krate: &TokenStream2, c: &Container, read: &TokenStream2, unit: &TokenStream2, raw: bool, shape: &Shape) -> TokenStream2 {
    let kind = quote! { #krate::__private::kind };
    match shape {
        Shape::Unit => unit.clone(),
        Shape::Tuple(fields) => {
            // The fields the write makes: not one skipped that way
            // alone, and one skipped for reading still written, by its
            // place — `raw` all of them, a tuple of one field the
            // value even where the field is skipped (JSON's untagged
            // writes it so).
            let held: Vec<&Field> = match raw {
                true => fields.iter().collect(),
                false => fields.iter().filter(|f| (!f.skip() || f.placed()) && !f.skip_write).collect(),
            };
            match &held[..] {
                [one] => field_written(krate, one, read),
                _ => quote! { #kind::ARRAY },
            }
        }
        // A named shape is written a map, an array only under `array`.
        Shape::Named(_) => match c.array() {
            true => quote! { #kind::ARRAY },
            false => quote! { #kind::MAP },
        },
    }
}

/// The kinds of value a container's read takes, its `Read::KINDS`'s
/// bits: what an untagged enum that holds it tries its variants by.
/// `unit`, `raw` and `external` as [`shape_kinds`] takes the first two
/// and the formats say of the third — an externally tagged enum whose
/// variants may be named by integers takes a number too.
pub fn container_kinds(c: &Container, krate: &TokenStream2, read: &TokenStream2, unit: &TokenStream2, external: &TokenStream2, raw: bool) -> TokenStream2 {
    let kind = quote! { #krate::__private::kind };
    if let Via::From(from) | Via::TryFrom(from) = &c.read {
        return quote! { <#from as #read>::KINDS };
    }
    if c.repr() {
        return quote! { #kind::NUMBER };
    }
    match &c.body {
        Body::Struct { shape, layout, .. } => match layout {
            Layout::Newtype(at) => field_kinds(krate, &shape.fields()[*at], read),
            _ => shape_kinds(krate, c, read, unit, false, shape),
        },
        Body::Enum { vars, .. } => match c.tagging() {
            _ if vars.iter().any(|v| v.other) => quote! { #kind::ANY },
            Tagging::Untagged => {
                let each = vars.iter().map(|v| shape_kinds(krate, c, read, unit, raw, &v.shape));
                quote! { 0 #(| #each)* }
            }
            Tagging::Internal(_) | Tagging::Adjacent(..) => quote! { #kind::MAP },
            Tagging::External => external.clone(),
        },
    }
}

/// The kinds of value a container's write makes, its `Read::WRITTEN`'s
/// bits: what an untagged enum's order check holds the later variant
/// of a pair by. A type `into` another is written as it, which is not
/// the model's to see — any value — and one read `from` or `try_from`
/// another is written as what that one writes. `unit` and `raw` as
/// [`shape_written`] takes them, `external` what an externally tagged
/// enum writes: its variants named by text, or by an integer where the
/// format's keys may be one, and what a variant holds the map of one
/// pair.
pub fn container_written(c: &Container, krate: &TokenStream2, read: &TokenStream2, unit: &TokenStream2, external: &TokenStream2, raw: bool) -> TokenStream2 {
    let kind = quote! { #krate::__private::kind };
    if let Via::Into(_) = &c.write {
        return quote! { #kind::ANY };
    }
    if let Via::From(from) | Via::TryFrom(from) = &c.read {
        return quote! { <#from as #read>::WRITTEN };
    }
    if c.repr() {
        return quote! { #kind::INT };
    }
    match &c.body {
        Body::Struct { shape, layout, .. } => match layout {
            Layout::Newtype(at) => field_written(krate, &shape.fields()[*at], read),
            _ => shape_written(krate, c, read, unit, raw, shape),
        },
        Body::Enum { vars, .. } => match c.tagging() {
            _ if vars.iter().any(|v| v.other) => quote! { #kind::ANY },
            Tagging::Untagged => {
                let each = vars.iter().map(|v| shape_written(krate, c, read, unit, raw, &v.shape));
                quote! { 0 #(| #each)* }
            }
            Tagging::Internal(_) | Tagging::Adjacent(..) => quote! { #kind::MAP },
            Tagging::External => external.clone(),
        },
    }
}

/// A field's value read through its conversion, where it says one: by
/// its `as` adapter, or as the type it is `from` or `try_from`. `read`
/// makes the read of a type as the format's derive emits it — a
/// `Result` of it, or an expression of it where the walk returns its
/// errors early (`?`), which `early` says — and `spanned` the read of
/// the `Spanned` a `try_from` conversion reads, spelled as the format
/// spells it; what the arms make of a read follows `early`: the
/// `Result` mapped, or the value taken with the error already
/// returned. A `validate` the field says is [`validated_read`]'s,
/// which wants the read as a `Result` whatever the walk does, so an
/// early one is wrapped to a `Result` and unwrapped after. The
/// adapter's read is `<A as ReadAs<'life, Marker, T>>::read_as(cur)`,
/// `Marker` the type that is the format and `life` the read's
/// lifetime, both as the derive names them. `None` where the field is
/// read as itself.
#[allow(clippy::too_many_arguments)]
pub fn custom_read(
    f: &Field,
    krate: &TokenStream2,
    life: &TokenStream2,
    marker: &TokenStream2,
    read: impl Fn(&syn::Type) -> TokenStream2,
    spanned: impl Fn(&syn::Type) -> TokenStream2,
    early: bool,
) -> Option<TokenStream2> {
    let validated = |ty: &syn::Type| match early {
        true => {
            let held = read(ty);
            quote! { (|| -> ::core::result::Result<_, #krate::Error> { ::core::result::Result::Ok(#held) })() }
        }
        false => read(ty),
    };
    if let Some(read) = validated_read(f, krate, validated) {
        return Some(match early {
            true => quote! { #read? },
            false => read,
        });
    }
    Some(match &f.read {
        Via::As(_) => {
            let (a, t) = f.adapted().expect("an `as` field's adapter is one of its containers, checked at parse");
            let call = quote! { <#a as #krate::ReadAs<#life, #marker, #t>>::read_as(cur) };
            match early {
                true => quote! { #call? },
                false => call,
            }
        }
        Via::From(from) => {
            let held = read(from);
            match early {
                true => quote! { ::core::convert::From::from(#held) },
                false => quote! { #held.map(::core::convert::From::from) },
            }
        }
        Via::TryFrom(from) => {
            let held = spanned(from);
            match early {
                true => quote! {{
                    let __s = #held;
                    ::core::convert::TryFrom::try_from(__s.value).map_err(|e| #krate::Error::custom(e).with_span(__s.span))?
                }},
                false => quote! {
                    #held.and_then(|__s| {
                        ::core::convert::TryFrom::try_from(__s.value).map_err(|e| #krate::Error::custom(e).with_span(__s.span))
                    })
                },
            }
        }
        Via::Own => return None,
        Via::Into(_) => unreachable!("`into` is a write's; the parse sets `write` alone"),
    })
}

/// The write of `v`, a reference to a field's value or to what an
/// `Option` holds, through its conversion, where it says one: by its
/// `as` adapter or as the type it is `into`: a statement. The
/// adapter's is `<A as WriteAs<Marker, T>>::write_as(v, out)?`,
/// `Marker` the type that is the format as the derive names it;
/// `as_into` writes a value of the `into` type — the format's `Write`
/// of it, or the write the format's own derive says of the type —
/// given the value made of `v` and the type it is made into. `None`
/// where the field is written as itself.
pub fn custom_write(
    f: &Field,
    krate: &TokenStream2,
    marker: &TokenStream2,
    v: &TokenStream2,
    as_into: impl Fn(&syn::Type, &TokenStream2) -> TokenStream2,
) -> Option<TokenStream2> {
    Some(match &f.write {
        Via::As(_) => {
            let (a, t) = f.adapted().expect("an `as` field's adapter is one of its containers, checked at parse");
            quote! { <#a as #krate::WriteAs<#marker, #t>>::write_as(#v, out)?; }
        }
        Via::Into(into) => {
            let held = quote! { ::core::convert::Into::<#into>::into(::core::clone::Clone::clone(#v)) };
            as_into(into, &held)
        }
        Via::Own => return None,
        Via::From(_) | Via::TryFrom(_) => unreachable!("`from` and `try_from` are a read's; the parse sets `read` alone"),
    })
}

/// What a field absent from the input is, where nothing named it:
/// [`Field::absent`]'s where the field has one, `missing`'s error —
/// which each format words — where not. `default` says whether the
/// container's default `__d` is at hand.
pub fn absent(f: &Field, default: bool, missing: impl FnOnce(&str) -> TokenStream2) -> TokenStream2 {
    if let Some(absent) = f.absent(default) {
        return absent;
    }
    missing(&f.name)
}

/// The refusal of a variant's name no variant has, where none is
/// `other`: the error, `#krate::Error::unknown_variant(at, shown, …)`
/// with every variant's name — `at` where the name stands (`__at`,
/// `__tag_at` or `__value_at`), `shown` how it is said in the error.
/// The arm around it — what the name is matched by, where the error is
/// returned — each read's site says, the six of them differing in more
/// than their words.
pub fn unknown_variant(c: &Container, krate: &TokenStream2, at: &TokenStream2, shown: &TokenStream2) -> TokenStream2 {
    let names: Vec<&str> = match &c.body {
        Body::Enum { vars, .. } => vars.iter().map(|v| v.name.as_str()).collect(),
        Body::Struct { .. } => Vec::new(),
    };
    let enum_name = c.ident.to_string();
    quote! { #krate::Error::unknown_variant(#at, #shown, #enum_name, &[#(#names),*]) }
}

/// The tag's value where a variant's `index` is the tag: read as the
/// format reads it — a key, where its keys may be integers, or a
/// number — and made the variant's name. `pat` is what a variant is
/// matched by (its `index`'s pattern, or its names), `name` how a
/// variant's name is made of the value it matched, and `unknown` the
/// arm for a value no variant has, where none is `other`. `None` where
/// no variant has an `index`.
pub fn index_tag(
    vars: &[Var],
    read: &TokenStream2,
    pat: impl Fn(&Var) -> Vec<TokenStream2>,
    name: impl Fn(&str) -> TokenStream2,
    unknown: TokenStream2,
) -> Option<TokenStream2> {
    vars.iter().find(|v| v.index.is_some())?;
    let each = vars.iter().filter(|v| !v.other).map(|v| {
        let (pats, vname) = (pat(v), v.name.as_str());
        let named = name(vname);
        quote! { #(#pats)|* => #named, }
    });
    let tail = match vars.iter().find(|v| v.other) {
        Some(o) => {
            let oname = o.name.as_str();
            let named = name(oname);
            quote! { _ => #named, }
        }
        None => unknown,
    };
    Some(quote! { match #read { #(#each)* #tail } })
}

// ---- the untagged order check, every by-name format's ------------------
//
// The record derive's and JSON's each held an untagged enum's order its
// own way — the record's by what the variants' `Read`s say, JSON's by a
// walk of the std spellings at expansion — and now both say it as the
// record's did: the kinds of what the later variant of a pair writes at
// each meeting place against the kinds the earlier one reads there, and
// the language of text each reads there, `lang::told_apart` in a named
// const the type's own impl holds and its `read` matches on.

/// The format's side of the untagged order check — [`crate::untagged`]'s
/// pairs said in what the variants read, as the format's crate says it:
/// the crate the emitted code names and its `Read<'i, Marker>`, what a
/// unit's kinds and written kinds are ([`shape_kinds`]'s and
/// [`shape_written`]'s `unit`: `<() as Read>::KINDS` where the format
/// reads a unit through the trait, the format's `kind::NULL` where the
/// unit is the literal), and the format's name in the verdict consts'
/// names, `TOLD_APART_MSGPACK`.
pub struct Order<'a> {
    pub krate: &'a TokenStream2,
    pub read: TokenStream2,
    pub unit: TokenStream2,
    pub unit_written: TokenStream2,
    pub fmt: Cow<'static, str>,
}

impl Order<'_> {
    /// The name of the `n`th pair's verdict const, said of the format
    /// too: every format's derive of the type emits its own, the consts
    /// of an impl being the type's and not the derive's —
    /// `TOLD_APART_MSGPACK` for the first pair, `TOLD_APART_MSGPACK_1`
    /// for the rest.
    fn told_name(&self, n: usize) -> Ident {
        match n {
            0 => format_ident!("TOLD_APART_{}", self.fmt),
            _ => format_ident!("TOLD_APART_{}_{}", self.fmt, n),
        }
    }

    /// The named consts the order check's stages are held by, one per
    /// pair of the enum's untagged pairs: an associated const of the
    /// type's own inherent impl — the trait impl carries none of its
    /// own, and each format's derive names its own, the consts of an
    /// impl being the type's — each `told_apart` of the pair's
    /// variants' names and leaves, the kinds of what the later writes
    /// against the kinds the earlier reads and the language of text
    /// each reads there. [`Self::checks`]'s checks name them, and a
    /// generic enum's are its parameters' own, evaluated where they
    /// are known.
    pub fn consts(&self, c: &Container) -> TokenStream2 {
        let (krate, read) = (self.krate, &self.read);
        let lang = quote! { #krate::__private::lang };
        let name = &c.ident;
        let life = trait_lifetime(&c.input.generics);
        let echoed = echoed_params(&c.input.generics);
        let (_, ty_generics, _) = c.input.generics.split_for_impl();
        let where_clause = where_clause(c, |_| read.clone());
        let consts = c.untagged.iter().enumerate().map(|(n, p): (usize, &Pair)| {
            let told = self.told_name(n);
            let (j, k) = (p.earlier.to_string(), p.later.to_string());
            let leaves = p.leaves.iter().map(|(write, read, _): &(Leaf, Leaf, String)| {
                let (wk, rk) = (self.leaf_written(c, write), self.leaf_kinds(c, read));
                let (jt, kt) = (self.leaf_text(read), self.leaf_text(write));
                quote! { ((#wk), (#rk), &#jt, &#kt) }
            });
            quote! {
                #[doc(hidden)]
                const #told: #lang::Told = #lang::told_apart(#j, #k, &[#(#leaves),*]);
            }
        });
        quote! {
            impl<#life #(, #echoed)*> #name #ty_generics #where_clause {
                #(#consts)*
            }
        }
    }

    /// The checks an untagged enum's `read` begins with, one per pair
    /// ([`Self::pair_check`]): nothing where the enum says
    /// `allow_undecided`, which takes it at its word instead.
    pub fn checks(&self, c: &Container) -> TokenStream2 {
        match c.allow_undecided {
            true => quote! {},
            false => c.untagged.iter().enumerate().map(|(n, p)| self.pair_check(c, n, p)).collect(),
        }
    }

    /// One pair of an untagged enum's variants, held by what they read:
    /// `told_apart` of the pair's leaves, the named const
    /// [`Self::consts`] holds, matched on here. Its `ByKinds` arm is the
    /// first stage — some leaf tells them apart, the kinds of what the
    /// later variant writes there, its `WRITTEN`, none the earlier reads,
    /// its `KINDS` — said at the later variant; its `ByText` arm the
    /// second stage, where the text kind is all the pair shares and the
    /// languages of what they read do not tell them apart, the refusal
    /// said at each variant. Inline `const`s of `panic!`, evaluated where
    /// the read is: `E0080` where a leaf shares a kind besides text, at
    /// the later variant; at each variant where the text kind is all
    /// they share and the languages do not tell them apart; a generic
    /// enum's leaves are its parameters', so the check is made where the
    /// parameters are known, under `cargo build` alone.
    fn pair_check(&self, c: &Container, n: usize, p: &Pair) -> TokenStream2 {
        let krate = self.krate;
        let lang = quote! { #krate::__private::lang };
        let told = self.told_name(n);
        let (name, earlier, later) = (&c.ident, &p.earlier, &p.later);
        let msg = format!(
            "untagged variant `{later}` of `{name}` is shadowed by `{earlier}`: `{earlier}` reads a kind of \
             value `{later}` writes and is tried first, so what `{later}` writes may read back as `{earlier}`; \
             put `{later}` first, make it hold another kind of value, or say `#[parso(allow_undecided)]` on the enum"
        );
        let kinds = quote::quote_spanned! { later.span()=>
            const {
                match Self::#told {
                    #lang::Told::ByKinds => ::core::panic!("{}", #msg),
                    _ => (),
                }
            }
        };
        let text = |at: proc_macro2::Span| {
            quote::quote_spanned! { at=>
                const {
                    match Self::#told {
                        #lang::Told::ByText(m) => ::core::panic!("{}", m.as_str()),
                        _ => (),
                    }
                }
            }
        };
        let (at_earlier, at_later) = (text(earlier.span()), text(later.span()));
        quote! {
            #kinds
            #at_earlier
            #at_later
        }
    }

    /// The kinds of value a leaf of an untagged pair is: a type's
    /// `Read::KINDS`, an adapter's through `Got<A, T>`, `ANY` for one
    /// the derive cannot see into, and a shape's own — a map's, an
    /// array's, a unit's — as [`shape_kinds`] says them.
    fn leaf_kinds(&self, c: &Container, leaf: &Leaf) -> TokenStream2 {
        let (krate, read) = (self.krate, &self.read);
        let kind = quote! { #krate::__private::kind };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::KINDS },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::KINDS },
            Leaf::Any => quote! { #kind::ANY },
            Leaf::Unit => self.unit.clone(),
            // A named shape is a map's, an array's only under `array`.
            Leaf::Map => match c.array() {
                true => quote! { #kind::MAP | #kind::ARRAY },
                false => quote! { #kind::MAP },
            },
            Leaf::Array => quote! { #kind::ARRAY },
        }
    }

    /// The kinds of value a leaf of an untagged pair writes: a type's
    /// `Read::WRITTEN`, an adapter's through `Got<A, T>`, `ANY` for one
    /// the derive cannot see into, and a shape's own — a map's, an
    /// array's, a unit's — as [`shape_written`] says them.
    fn leaf_written(&self, c: &Container, leaf: &Leaf) -> TokenStream2 {
        let (krate, read) = (self.krate, &self.read);
        let kind = quote! { #krate::__private::kind };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::WRITTEN },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::WRITTEN },
            Leaf::Any => quote! { #kind::ANY },
            Leaf::Unit => self.unit_written.clone(),
            // Written, a named shape is a map, an array only under
            // `array`, which is the only form it is written in.
            Leaf::Map => match c.array() {
                true => quote! { #kind::ARRAY },
                false => quote! { #kind::MAP },
            },
            Leaf::Array => quote! { #kind::ARRAY },
        }
    }

    /// The language of text a leaf of an untagged pair reads: a type's
    /// `Read::TEXT`, an adapter's through `Got<A, T>`, and every text
    /// — `Lang::ANY` — for one the derive cannot see into or a shape
    /// that is not one value's. What the second stage of the order
    /// check walks against another leaf's, where the text kind is all
    /// the pair shares.
    fn leaf_text(&self, leaf: &Leaf) -> TokenStream2 {
        let (krate, read) = (self.krate, &self.read);
        let lang = quote! { #krate::__private::lang };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::TEXT },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::TEXT },
            Leaf::Any | Leaf::Unit | Leaf::Map | Leaf::Array => quote! { #lang::Lang::ANY },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn bounds_are_added_or_said() {
        let c = crate::model::parse(&syn::parse_str("struct S<T> { a: T }").unwrap(), &crate::model::fixtures::JSON, crate::model::Direction::Read).unwrap();
        assert_eq!(where_clause(&c, |_| quote! { X }).to_string(), "where T : X ,");
        let c = crate::model::parse(&syn::parse_str("#[parso(bound = \"T: Y\")] struct S<T> where T: Z { a: T }").unwrap(), &crate::model::fixtures::JSON, crate::model::Direction::Read).unwrap();
        assert_eq!(where_clause(&c, |_| quote! { X }).to_string(), "where T : Z , T : Y ,");
    }
}
