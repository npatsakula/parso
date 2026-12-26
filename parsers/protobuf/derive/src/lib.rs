//! `#[derive(ReadProto)]` and `#[derive(WriteProto)]`, which
//! `parso_protobuf` re-exports beside its traits: depend on that crate
//! and not on this.
//!
//! A struct is a message. A field's number is `#[parso(key = 3)]` on every
//! field, or on none and then its place, the first 1; what the field is
//! written as is its type's to say. A field under `#[proto(oneof)]` is an
//! `Option` of an enum whose variants are fields of the message, one
//! of which at most is there, and has no number of its own.
//!
//! An enum whose variants hold nothing is a number, each variant its
//! discriminant, the first 0, and is `Default` as the variant of 0, or
//! where none is the first, as protobuf has it. One variant may hold an
//! `i32`, `Unknown(i32)`: the enum is then open, a number no other
//! variant has read into that one and written back as it was. An enum
//! whose variants hold a value each is a `oneof`, every variant under
//! its `#[proto(key = n)]`.

#![forbid(unsafe_code)]

use parso_derive::model::{self, trait_lifetime, Body, Container, Direction, Keys, OwnKey, Place as MPlace, Spec, Value};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Fields};

/// Protobuf, as its derive says it: every question the model asks of
/// the format answered here, so that the model names no format by
/// name. Its fields by place, an enum of no variants accepted — the
/// format has an empty one — and a write that cannot fail.
const SPEC: Spec = Spec {
    ns: "proto",
    shown: "protobuf",
    null: false,
    int_keys: true,
    int_tag: false,
    sorted_keys: false,
    keeps_rest: false,
    nests_on_thread: false,
    by_name: false,
    empty_enum: true,
    // What protobuf reads in its own namespace: a field under `oneof`,
    // and a `oneof` variant's number, `key`, as a field's.
    own_keys: &[
        OwnKey { key: "oneof", places: &[MPlace::Field], valued: false },
        OwnKey { key: "unpacked", places: &[MPlace::Field], valued: false },
        OwnKey { key: "key", places: &[MPlace::Variant], valued: true },
    ],
    // Of the shared namespace, `key` on a field alone: every other
    // key, where it may stand, refused.
    refuses: &[
        (
            &[MPlace::Container],
            &["rename_all", "rename_all_fields", "deny_unknown", "default", "transparent", "from", "try_from", "into", "bound", "read_bound", "write_bound", "alias_all", "tag", "content", "tag_alias", "content_alias", "untagged", "array", "repr", "expecting", "allow_undecided", "validate"],
            ": a field is numbered, `key = n`, a `oneof`, or `unpacked`",
        ),
        (
            &[MPlace::Field],
            &["default", "from", "try_from", "into", "name", "alias", "skip", "skip_read", "skip_write", "skip_if", "keep_none", "required", "as", "validate", "flatten", "prefix", "rest"],
            ": a field is numbered, `key = n`, a `oneof`, or `unpacked`",
        ),
        (
            &[MPlace::Variant],
            &["rename_all", "alias_all", "name", "alias", "skip", "default", "index", "other"],
            ": a field is numbered, `key = n`, a `oneof`, or `unpacked`",
        ),
    ],
    // `ext = N` is MessagePack's alone: passed over where
    // `#[parso(...)]` says it, refused here.
    passes: &[("ext", "MessagePack", "msgpack")],
};

/// What a field or a variant says in protobuf's terms.
struct Said {
    /// `key = n`, a field's own or a `oneof` variant's.
    number: Option<u32>,
    /// Where `oneof` was said.
    oneof: Option<proc_macro2::Span>,
    /// A list of numbers written a field each.
    unpacked: bool,
}

/// What the model kept of `#[parso(key = n)]` and `#[proto(...)]`.
fn said(keys: &Keys) -> syn::Result<Said> {
    let mut out = Said { number: None, oneof: keys.get("oneof").map(|s| s.span), unpacked: keys.has("unpacked") };
    for s in keys.0.iter().filter(|s| s.key == "key") {
        let n = match &s.value {
            Value::Int(n, _) => *n,
            Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(n), .. })) => n.base10_parse::<i64>()?,
            _ => return Err(syn::Error::new(s.span, "a field's number, `key = 1`")),
        };
        if !(1..1 << 29).contains(&n) {
            return Err(syn::Error::new(s.span, "a field's number is from 1 to 536870911"));
        }
        if out.number.replace(n as u32).is_some() {
            return Err(syn::Error::new(s.span, "one number a field"));
        }
    }
    Ok(out)
}

/// A field of a struct: its number and whether a list of numbers in it
/// is written a field each, or that it is a `oneof`.
enum Place {
    Number { number: u32, unpacked: bool },
    Oneof,
}

fn places(fields: &Fields, model: &[model::Field]) -> syn::Result<Vec<Place>> {
    let (mut out, mut next, mut taken) = (Vec::new(), 1u32, Vec::new());
    // Numbers said on some fields and counted on others would make a
    // field's number hang on the one before it: every field or none.
    let read = model.iter().map(|f| said(&f.said)).collect::<syn::Result<Vec<_>>>()?;
    let numbered = |k: &usize| read[*k].number.is_some();
    let plain = |k: &usize| read[*k].oneof.is_none();
    if (0..read.len()).filter(plain).any(|k| numbered(&k))
        && let Some(unsaid) = (0..read.len()).filter(plain).find(|k| !numbered(k))
    {
        return Err(syn::Error::new_spanned(
            fields.iter().nth(unsaid),
            "this field has no number where another field says its own: say every field's, `key = n`, or none",
        ));
    }
    for (field, &Said { number: said, oneof, unpacked }) in fields.iter().zip(&read) {
        if let Some(oneof) = oneof {
            if said.is_some() {
                return Err(syn::Error::new(oneof, "a `oneof` has no number of its own: its variants have theirs"));
            }
            out.push(Place::Oneof);
            continue;
        }
        let number = said.unwrap_or(next);
        if taken.contains(&number) {
            return Err(syn::Error::new_spanned(field, format!("two fields under the number {number}")));
        }
        taken.push(number);
        next = number + 1;
        out.push(Place::Number { number, unpacked });
    }
    Ok(out)
}

/// What an enum is: numbers by name, with the variant that holds any
/// other number where it is open, or the fields of a `oneof`.
enum Shape<'a> {
    Numbers(Vec<(&'a syn::Ident, i32)>, Option<&'a syn::Ident>),
    Oneof(Vec<(&'a syn::Ident, &'a syn::Type, u32)>),
}

/// The variant `Name(i32)` of an open enum, if `variant` is one.
fn holds_number(variant: &syn::Variant) -> bool {
    match &variant.fields {
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
            matches!(&fields.unnamed[0].ty, syn::Type::Path(p) if p.qself.is_none() && p.path.is_ident("i32"))
        }
        _ => false,
    }
}

fn shape<'a>(data: &'a syn::DataEnum, vars: &[model::Var]) -> syn::Result<Shape<'a>> {
    let unit = |variant: &&syn::Variant| matches!(variant.fields, Fields::Unit);
    let open: Vec<_> = data.variants.iter().filter(|variant| holds_number(variant)).collect();
    let units = data.variants.iter().filter(unit).count();
    if units > 0 && units + open.len() == data.variants.len() {
        if let [_, second, ..] = open.as_slice() {
            return Err(syn::Error::new_spanned(second, "one variant holds the numbers no other variant has"));
        }
        let (mut out, mut next) = (Vec::new(), 0i32);
        for variant in data.variants.iter().filter(unit) {
            if let Some((_, said)) = &variant.discriminant {
                next = match syn::parse2::<syn::LitInt>(quote! { #said }) {
                    Ok(n) => n.base10_parse()?,
                    Err(_) => return Err(syn::Error::new_spanned(said, "a variant's number written out, `= 2`")),
                };
            }
            if out.iter().any(|(_, taken)| *taken == next) {
                return Err(syn::Error::new_spanned(variant, format!("two variants under the number {next}")));
            }
            out.push((&variant.ident, next));
            next = next.wrapping_add(1);
        }
        for (variant, var) in data.variants.iter().zip(vars).filter(|(v, _)| unit(&v)) {
            if var.said.has("key") {
                return Err(syn::Error::new_spanned(
                    variant,
                    "a number enum variant uses a Rust discriminant (`Ok = 5`), not `#[proto(key = 5)]`",
                ));
            }
        }
        return Ok(Shape::Numbers(out, open.first().map(|variant| &variant.ident)));
    }
    let mut out: Vec<(&syn::Ident, &syn::Type, u32)> = Vec::new();
    for (variant, var) in data.variants.iter().zip(vars) {
        let ty = match &variant.fields {
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => &fields.unnamed[0].ty,
            _ => {
                return Err(syn::Error::new_spanned(
                    variant,
                    "an enum is numbers, every variant a name, or a `oneof`, every variant holding one value: `Name(Type)`",
                ));
            }
        };
        let Some(number) = said(&var.said)?.number else {
            return Err(syn::Error::new_spanned(variant, "a `oneof`'s variant is a field of the message: say its number, `#[proto(key = 4)]`"));
        };
        if out.iter().any(|(_, _, taken)| *taken == number) {
            return Err(syn::Error::new_spanned(variant, format!("two variants under the number {number}")));
        }
        out.push((&variant.ident, ty, number));
    }
    Ok(Shape::Oneof(out))
}

fn tokens_mention(ts: &TokenStream2, params: &[&syn::Ident]) -> bool {
    ts.clone().into_iter().any(|tt| match tt {
        proc_macro2::TokenTree::Ident(id) => params.iter().any(|p| *p == &id),
        proc_macro2::TokenTree::Group(g) => tokens_mention(&g.stream(), params),
        _ => false,
    })
}

fn push_unique(preds: &mut Vec<TokenStream2>, seen: &mut Vec<String>, pred: TokenStream2) {
    let key = pred.to_string();
    if !seen.contains(&key) {
        seen.push(key);
        preds.push(pred);
    }
}

fn build_where(where_clause: Option<&syn::WhereClause>, extra: Vec<TokenStream2>) -> TokenStream2 {
    let mut preds: Vec<TokenStream2> = where_clause
        .map(|w| w.predicates.iter().map(|p| quote! { #p }).collect())
        .unwrap_or_default();
    preds.extend(extra);
    if preds.is_empty() {
        quote! {}
    } else {
        quote! { where #(#preds),* }
    }
}

fn expand_read(input: TokenStream2) -> TokenStream2 {
    let c = match parse(input, Direction::Read) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error(),
    };
    let input = &c.input;
    let name = &input.ident;
    let life = trait_lifetime(&input.generics);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    let header = model::impl_header(&c, &life);
    let this = quote! { #name #ty_generics };
    let impl_generics = input.generics.split_for_impl().0;
    let type_params: Vec<&syn::Ident> = input.generics.type_params().map(|t| &t.ident).collect();
    // The crate the emitted code names: the type's own
    // `#[proto(crate = path)]` where it says one, `parso-protobuf` or
    // the facade's `protobuf` otherwise (`Container::krate`, one
    // resolver).
    let krate = &c.krate("parso-protobuf", "protobuf");
    let result = quote! { ::core::result::Result };
    let impls = match (&input.data, &c.body) {
        (Data::Struct(data), Body::Struct { shape, .. }) => {
            let places = match places(&data.fields, shape.fields()) {
                Ok(places) => places,
                Err(e) => return e.to_compile_error(),
            };
            let (mut arms, mut oneofs, mut members) = (Vec::new(), Vec::new(), Vec::new());
            let (mut own, mut held) = (Vec::new(), Vec::new());
            let (mut extra_bounds, mut seen_bounds) = (Vec::new(), Vec::new());
            for (at, (field, place)) in data.fields.iter().zip(&places).enumerate() {
                let member = match &field.ident {
                    Some(ident) => syn::Member::Named(ident.clone()),
                    None => syn::Member::Unnamed(syn::Index::from(at)),
                };
                // The field's name, or its place, put in front of the path of
                // an error read under it, on the error's way out only.
                let step = match &field.ident {
                    Some(ident) => {
                        let name = ident.to_string();
                        let name = name.strip_prefix("r#").unwrap_or(&name).to_string();
                        quote! { e.in_field(#name) }
                    }
                    None => quote! { e.in_index(#at) },
                };
                let fty = &field.ty;
                let fty_ts = quote! { #fty };
                let mentions = !type_params.is_empty() && tokens_mention(&fty_ts, &type_params);
                match place {
                    Place::Number { number, .. } => {
                        arms.push(quote! { #number => #krate::ReadField::merge(&mut self.#member, cur).map_err(|e| #step)?, });
                        own.push(*number);
                        if mentions {
                            push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #fty: #krate::ReadField<#life> + ::core::default::Default });
                        }
                    }
                    Place::Oneof => {
                        oneofs.push(quote! { if #krate::__private::read_oneof(&mut self.#member, number, cur).map_err(|e| #step)? {} else });
                        let shown = match &field.ident {
                            Some(ident) => ident.to_string(),
                            None => at.to_string(),
                        };
                        held.push((field, shown));
                        if mentions {
                            let inner = model::inside(fty, "Option").unwrap_or(fty);
                            push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #fty: ::core::default::Default });
                            push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #inner: #krate::ReadOneof<#life> });
                        }
                    }
                }
                members.push(member);
            }
            let where_read = build_where(where_clause, extra_bounds);
            let (distinct, held) = oneof_numbers(krate, input, &own, &held, &life);
            quote! {
                #distinct

                #header #krate::Read<#life, #krate::Proto> for #this #where_read {
                    fn read(cur: &mut #krate::Reader<#life>) -> #result<Self, #krate::Error> {
                        let mut message = #name { #(#members: ::core::default::Default::default()),* };
                        #krate::Merge::merge(&mut message, cur)?;
                        #result::Ok(message)
                    }
                }

                #header #krate::Merge<#life> for #this #where_read {
                    fn merge(&mut self, cur: &mut #krate::Reader<#life>) -> #result<(), #krate::Error> {
                        #held
                        while let ::core::option::Option::Some(number) = cur.field() {
                            match number {
                                #(#arms)*
                                _ => #(#oneofs)* { cur.skip()? }
                            }
                        }
                        #result::Ok(())
                    }
                }

                #header #krate::ReadValue<#life> for #this #where_read {
                    #[inline]
                    fn read(cur: &mut #krate::Reader<#life>) -> #result<Self, #krate::Error> {
                        #krate::__private::read_message(cur)
                    }

                    #[inline]
                    fn merge(&mut self, cur: &mut #krate::Reader<#life>) -> #result<(), #krate::Error> {
                        #krate::__private::merge_message(self, cur)
                    }
                }
            }
        }
        (Data::Enum(data), Body::Enum { vars, .. }) => match shape(data, vars) {
            Err(e) => return e.to_compile_error(),
            Ok(Shape::Numbers(variants, open)) => {
                // The default is the variant of 0, or where none is the
                // first; an open enum without one holds 0 itself.
                let zero = variants.iter().find(|(_, number)| *number == 0);
                let default = match (zero, open) {
                    (Some((ident, _)), _) => quote! { #name::#ident },
                    (None, Some(open)) => quote! { #name::#open(0) },
                    (None, None) => {
                        let first = variants[0].0;
                        quote! { #name::#first }
                    }
                };
                let (idents, numbers): (Vec<_>, Vec<_>) = variants.into_iter().unzip();
                let (other, other_unpacked) = match open {
                    Some(open) => (quote! { _ => #result::Ok(#name::#open(said)), }, quote! { said => #result::Ok(#name::#open(said)), }),
                    None => (
                        quote! { _ => #result::Err(#krate::Error::range(at, said, ::core::concat!("`", ::core::stringify!(#name), "`"))), },
                        quote! { said => #result::Err(#krate::Error::range(0, said, ::core::concat!("`", ::core::stringify!(#name), "`"))), },
                    ),
                };
                quote! {
                    impl #impl_generics ::core::default::Default for #this #where_clause {
                        fn default() -> Self {
                            #default
                        }
                    }

                    #header #krate::ReadValue<#life> for #this #where_clause {
                        const PACKED: bool = true;

                        #[inline]
                        fn read(cur: &mut #krate::Reader<#life>) -> #result<Self, #krate::Error> {
                            let at = cur.pos();
                            let said = <i32 as #krate::ReadValue>::read(cur)?;
                            let _ = at;
                            match said {
                                #(#numbers => #result::Ok(#name::#idents),)*
                                #other
                            }
                        }

                        #[inline]
                        fn unpack(packed: &mut &#life [u8]) -> #result<Self, #krate::Error> {
                            match <i32 as #krate::ReadValue>::unpack(packed)? {
                                #(#numbers => #result::Ok(#name::#idents),)*
                                #other_unpacked
                            }
                        }
                    }

                    #header #krate::ReadField<#life> for #this #where_clause {
                        #[inline]
                        fn merge(&mut self, cur: &mut #krate::Reader<#life>) -> #result<(), #krate::Error> {
                            *self = <Self as #krate::ReadValue>::read(cur)?;
                            #result::Ok(())
                        }
                    }
                }
            }
            Ok(Shape::Oneof(variants)) => {
                let (mut extra_bounds, mut seen_bounds) = (Vec::new(), Vec::new());
                let arms = variants.iter().map(|(ident, ty, number)| {
                    if !type_params.is_empty() && tokens_mention(&quote! { #ty }, &type_params) {
                        push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #ty: #krate::ReadValue<#life> });
                    }
                    quote! { #number => #name::#ident(<#ty as #krate::ReadValue>::read(cur)?), }
                }).collect::<Vec<_>>();
                let where_read = build_where(where_clause, extra_bounds);
                let numbers = variants.iter().map(|(_, _, number)| number);
                quote! {
                    #header #krate::ReadOneof<#life> for #this #where_read {
                        const NUMBERS: &'static [u32] = &[#(#numbers),*];

                        fn read(number: u32, cur: &mut #krate::Reader<#life>) -> #result<::core::option::Option<Self>, #krate::Error> {
                            #result::Ok(::core::option::Option::Some(match number {
                                #(#arms)*
                                _ => return #result::Ok(::core::option::Option::None),
                            }))
                        }
                    }
                }
            }
        },
        _ => unreachable!("the model refuses a union"),
    };
    quote! { const _: () = { #impls }; }
}

/// A check, when the program is compiled, that no `oneof` of a struct
/// has a number of a field of it or of another `oneof` of it: the field
/// would be read where its number is the oneof's and written beside it.
/// Returned are a constant beside the impls, or for a struct of type
/// parameters, which no constant outside can name, a statement for
/// `Merge::merge` over `merged`, its lifetime, held where the type is
/// built with its parameters said (`cargo build`, not `cargo check`).
fn oneof_numbers(
    krate: &TokenStream2,
    input: &DeriveInput,
    own: &[u32],
    held: &[(&syn::Field, String)],
    merged: &syn::Lifetime,
) -> (TokenStream2, TokenStream2) {
    if held.is_empty() {
        return (TokenStream2::new(), TokenStream2::new());
    }
    let generic = input.generics.type_params().next().is_some()
        || input.generics.const_params().next().is_some();
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let life = match input.generics.lifetimes().next() {
        _ if generic => quote! { #merged },
        Some(l) => {
            let l = &l.lifetime;
            quote! { #l }
        }
        None => quote! { 'static },
    };
    let statics = input.generics.lifetimes().map(|_| quote! { 'static });
    let numbers = |field: &syn::Field| {
        let inner = match &field.ty {
            syn::Type::Path(p) if p.qself.is_none() && p.path.segments.last().is_some_and(|s| s.ident == "Option") => {
                match &p.path.segments.last().unwrap().arguments {
                    syn::PathArguments::AngleBracketed(a) => match a.args.first() {
                        Some(syn::GenericArgument::Type(t)) => t.clone(),
                        _ => field.ty.clone(),
                    },
                    _ => field.ty.clone(),
                }
            }
            ty => ty.clone(),
        };
        quote! { <#inner as #krate::ReadOneof<#life>>::NUMBERS }
    };
    let mut checks = Vec::new();
    for (k, (field, shown)) in held.iter().enumerate() {
        let of = numbers(field);
        let span = field.ident.as_ref().map_or_else(|| syn::spanned::Spanned::span(&field.ty), |i| i.span());
        for n in own {
            let said = format!("the `oneof` `{shown}` has the number {n}, which a field of the message has: each would be read as the other");
            checks.push(quote::quote_spanned! { span => if #krate::__private::has(#of, #n) { ::core::panic!(#said) } });
        }
        for (before, before_shown) in &held[..k] {
            let other = numbers(before);
            let said = format!("the `oneof`s `{before_shown}` and `{shown}` have a number in common: each would be read as the other");
            checks.push(quote::quote_spanned! { span => if #krate::__private::meet(#other, #of) { ::core::panic!(#said) } });
        }
    }
    if generic {
        return (TokenStream2::new(), quote! { const { #(#checks)* }; });
    }
    if input.generics.lifetimes().count() > 1 {
        let mut s = quote! { #(#checks)* }.to_string();
        if let Some(first_life) = input.generics.lifetimes().next() {
            let fl = first_life.lifetime.to_string();
            s = s.replace(&format!("ReadOneof < {fl}"), "ReadOneof < 'static");
        }
        let check_ts: TokenStream2 = s.parse().unwrap_or_else(|_| quote! { #(#checks)* });
        return (quote! { const _: () = { #check_ts }; }, TokenStream2::new());
    }
    let outside = quote! {
        impl #impl_generics #name #ty_generics #where_clause {
            #[doc(hidden)]
            const __PARSO_ONEOF_NUMBERS: () = { #(#checks)* };
        }
        const _: () = #name::<#(#statics),*>::__PARSO_ONEOF_NUMBERS;
    };
    (outside, TokenStream2::new())
}

fn expand_write(input: TokenStream2) -> TokenStream2 {
    let c = match parse(input, Direction::Write) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error(),
    };
    let input = &c.input;
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let this = quote! { #name #ty_generics };
    let type_params: Vec<&syn::Ident> = input.generics.type_params().map(|t| &t.ident).collect();
    // As `expand_read`'s: the type's own `#[proto(crate = path)]`
    // where it says one, the format's crate otherwise.
    let krate = &c.krate("parso-protobuf", "protobuf");
    let out = quote! { out: &mut ::std::vec::Vec<u8> };
    let impls = match (&input.data, &c.body) {
        (Data::Struct(data), Body::Struct { shape, .. }) => {
            let places = match places(&data.fields, shape.fields()) {
                Ok(places) => places,
                Err(e) => return e.to_compile_error(),
            };
            let (mut extra_bounds, mut seen_bounds) = (Vec::new(), Vec::new());
            let writes: Vec<_> = data.fields.iter().zip(&places).enumerate().map(|(at, (field, place))| {
                let value = match &field.ident {
                    Some(ident) => quote! { &self.#ident },
                    None => {
                        let index = syn::Index::from(at);
                        quote! { &self.#index }
                    }
                };
                let fty = &field.ty;
                let mentions = !type_params.is_empty() && tokens_mention(&quote! { #fty }, &type_params);
                match place {
                    Place::Number { number, unpacked: false } => {
                        if mentions {
                            push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #fty: #krate::WriteField });
                        }
                        quote! { #krate::WriteField::write(#value, #number, out); }
                    }
                    Place::Number { number, unpacked: true } => {
                        if mentions {
                            if let Some(elem) = model::inside(fty, "Vec") {
                                push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #elem: #krate::WriteValue });
                            } else if let syn::Type::Slice(s) = fty {
                                let elem = &s.elem;
                                push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #elem: #krate::WriteValue });
                            } else {
                                push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #fty: #krate::WriteField });
                            }
                        }
                        quote! { #krate::__private::unpacked(#value, #number, out); }
                    }
                    Place::Oneof => {
                        if mentions {
                            let inner = model::inside(fty, "Option").unwrap_or(fty);
                            push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #inner: #krate::WriteOneof });
                        }
                        quote! { #krate::__private::write_oneof(#value, out); }
                    }
                }
            }).collect();
            let where_write = build_where(where_clause, extra_bounds);
            quote! {
                impl #impl_generics #krate::Write<#krate::Proto> for #this #where_write {
                    fn write(&self, #out) -> ::core::result::Result<(), ::core::convert::Infallible> {
                        #(#writes)*
                        ::core::result::Result::Ok(())
                    }
                }

                impl #impl_generics #krate::WriteValue for #this #where_write {
                    const KIND: u8 = #krate::grammar::wire::LEN;

                    #[inline]
                    fn is_default(&self) -> bool {
                        false
                    }

                    #[inline]
                    fn write(&self, #out) {
                        #krate::__private::write_message(self, out)
                    }
                }
            }
        }
        (Data::Enum(data), Body::Enum { vars, .. }) => match shape(data, vars) {
            Err(e) => return e.to_compile_error(),
            Ok(Shape::Numbers(variants, open)) => {
                let (idents, numbers): (Vec<_>, Vec<_>) = variants.into_iter().unzip();
                let other = open.map(|open| quote! { #name::#open(said) => *said, });
                quote! {
                    impl #impl_generics #krate::WriteValue for #this #where_clause {
                        const KIND: u8 = #krate::grammar::wire::VARINT;

                        #[inline]
                        fn is_default(&self) -> bool {
                            let said: i32 = match self {
                                #(#name::#idents => #numbers,)*
                                #other
                            };
                            said == 0
                        }

                        #[inline]
                        fn write(&self, #out) {
                            let said: i32 = match self {
                                #(#name::#idents => #numbers,)*
                                #other
                            };
                            #krate::WriteValue::write(&said, out)
                        }
                    }

                    impl #impl_generics #krate::WriteField for #this #where_clause {
                        #[inline]
                        fn write(&self, number: u32, #out) {
                            if !#krate::WriteValue::is_default(self) {
                                #krate::__private::always(self, number, out);
                            }
                        }
                    }
                }
            }
            Ok(Shape::Oneof(variants)) => {
                let (mut extra_bounds, mut seen_bounds) = (Vec::new(), Vec::new());
                let arms: Vec<_> = variants.iter().map(|(ident, ty, number)| {
                    if !type_params.is_empty() && tokens_mention(&quote! { #ty }, &type_params) {
                        push_unique(&mut extra_bounds, &mut seen_bounds, quote! { #ty: #krate::WriteValue });
                    }
                    quote! { #name::#ident(held) => #krate::__private::always(held, #number, out), }
                }).collect();
                let where_write = build_where(where_clause, extra_bounds);
                quote! {
                    impl #impl_generics #krate::WriteOneof for #this #where_write {
                        fn write(&self, #out) {
                            match self {
                                #(#arms)*
                            }
                        }
                    }
                }
            }
        },
        _ => unreachable!("the model refuses a union"),
    };
    quote! { const _: () = { #impls }; }
}

/// The type read off `input` for protobuf, every attribute parsed, in
/// one direction.
fn parse(input: TokenStream2, dir: Direction) -> syn::Result<Container> {
    model::parse(&syn::parse2(input)?, &SPEC, dir)
}

fn read_stand_in(input: &DeriveInput) -> TokenStream2 {
    let krate = krate();
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut out = parso_derive::read_stand_in(input, &krate, "Proto");
    out.extend(quote! { impl<'__parso_i, #params> #krate::Merge<'__parso_i> for #name #ty_generics #where_clause {} });
    out
}

fn write_stand_in(input: &DeriveInput) -> TokenStream2 {
    let krate = krate();
    parso_derive::write_stand_in(
        input,
        &krate,
        "Proto",
        quote! { ::std::vec::Vec<u8> },
        quote! { ::core::convert::Infallible },
    )
}

/// Where emitted code finds `parso_protobuf`: by its name where the user
/// depends on it, as `parso::protobuf` through the facade otherwise.
fn krate() -> TokenStream2 {
    parso_derive::runtime("parso-protobuf", "protobuf")
}

/// `#[derive(ReadProto)]`: a struct from a message's fields by their
/// numbers, an enum from a number or as the fields of a `oneof`.
#[proc_macro_derive(ReadProto, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_proto(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_read, read_stand_in).into()
}

/// `#[derive(WriteProto)]`: a struct as a message's fields under their
/// numbers, an enum as a number or as the one field of a `oneof` it is.
#[proc_macro_derive(WriteProto, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_proto(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), expand_write, write_stand_in).into()
}

/// `include_proto!("api.proto")`: the messages, enums and oneofs of a
/// `.proto` file and of what it imports, as types that derive
/// `ReadProto` and `WriteProto`, in a module a package. The path is the
/// crate's, from `CARGO_MANIFEST_DIR`; an import is looked for beside
/// the file that says it, beside the first, then in each `include =
/// "dir"`; `owned` makes a string a `String` and bytes a `Vec<u8>`,
/// where they borrow the input otherwise. A well-known type,
/// `google/protobuf/timestamp.proto` and the rest, is
/// `parso_protobuf::wkt`'s. Read by parso: no `protoc`, no build script.
#[proc_macro]
pub fn include_proto(input: TokenStream) -> TokenStream {
    parso_protobuf_schema::include_proto(input.into(), krate()).into()
}

/// The well-known types' Rust, as `parso_protobuf::wkt` has it; with
/// `owned`, its module `owned`.
#[doc(hidden)]
#[proc_macro]
pub fn __well_known(input: TokenStream) -> TokenStream {
    parso_protobuf_schema::well_known(input.into(), krate()).into()
}

#[cfg(test)]
mod tests {
    use super::{expand_read, expand_write};
    use quote::quote;

    /// What a derive is not for is said at the field or the variant,
    /// and alike by both derives.
    #[test]
    fn what_is_no_message_is_refused_by_name() {
        let refused = |input: proc_macro2::TokenStream, said: &str| {
            for out in [expand_read(input.clone()).to_string(), expand_write(input.clone()).to_string()] {
                assert!(out.contains("compile_error") && out.contains(said), "{said}: {out}");
            }
        };
        refused(quote! { struct M { #[parso(key = 1)] a: u32, #[parso(key = 1)] b: u32 } }, "two fields under the number 1");
        refused(quote! { struct M { a: u32, #[parso(key = 5)] b: u32 } }, "this field has no number where another field says its own");
        refused(quote! { struct M { #[parso(key = 5)] a: u32, b: u32 } }, "this field has no number where another field says its own");
        refused(quote! { enum E { A, B(i32), C(i32) } }, "one variant holds the numbers no other variant has");
        refused(quote! { struct M { #[parso(key = 0)] a: u32 } }, "a field's number is from 1 to 536870911");
        refused(quote! { struct M { #[parso(key = 536870912)] a: u32 } }, "a field's number is from 1 to 536870911");
        refused(quote! { struct M { #[parso(key = "1")] a: u32 } }, "`key` takes an integer");
        refused(quote! { struct M { #[parso(key)] a: u32 } }, "`key` takes an integer");
        refused(quote! { struct M { #[parso(flatten)] a: u32 } }, "`flatten` is not read from protobuf");
        refused(quote! { struct M { #[parso(key = 1)] #[parso(key = 2)] a: u32 } }, "one number a field");
        refused(quote! { struct M { #[proto(oneof)] #[parso(key = 2)] a: Option<E> } }, "a `oneof` has no number of its own");
        refused(quote! { enum E { A, B(u32) } }, "an enum is numbers, every variant a name, or a `oneof`");
        refused(quote! { enum E { A { x: u32 } } }, "an enum is numbers, every variant a name, or a `oneof`");
        refused(quote! { enum E { A(u32), #[proto(key = 2)] B(u32) } }, "say its number, `#[proto(key = 4)]`");
        refused(quote! { enum E { #[proto(key = 2)] A(u32), #[proto(key = 2)] B(u32) } }, "two variants under the number 2");
        refused(quote! { enum E { A = 1 + 1 } }, "a variant's number written out");
        refused(quote! { union U { a: u32, b: f32 } }, "a union is not derived");
    }

    /// Fields are numbered in order from 1, or each by its `key`, and
    /// a `oneof` takes no number; an enum's variants from 0, from a
    /// discriminant on.
    #[test]
    fn numbers_are_the_order_or_the_tag() {
        let out = expand_read(quote! {
            struct M { a: u32, #[proto(oneof)] c: Option<E>, b: u32, d: u32 }
        })
        .to_string();
        for arm in ["1u32 =>", "2u32 =>", "3u32 =>"] {
            assert!(out.contains(arm), "{arm}: {out}");
        }
        assert!(!out.contains("4u32 =>") && out.contains("read_oneof (& mut self . c"), "{out}");
        let out = expand_read(quote! {
            struct M { #[parso(key = 4)] a: u32, #[proto(oneof)] c: Option<E>, #[parso(key = 9)] d: u32 }
        })
        .to_string();
        for arm in ["4u32 =>", "9u32 =>"] {
            assert!(out.contains(arm), "{arm}: {out}");
        }
        // A field's number said in protobuf's own namespace is the shared `key`.
        let out = expand_read(quote! { struct M { #[proto(key = 4)] a: u32, #[parso(key = 9)] d: u32 } }).to_string();
        for arm in ["4u32 =>", "9u32 =>"] {
            assert!(out.contains(arm), "{arm}: {out}");
        }
        let out = expand_write(quote! { enum E { A, B = 5, C, D = -2, E } }).to_string();
        for arm in ["E :: A => 0i32", "E :: B => 5i32", "E :: C => 6i32", "E :: D => - 2i32", "E :: E => - 1i32"] {
            assert!(out.contains(arm), "{arm}: {out}");
        }
    }
}
