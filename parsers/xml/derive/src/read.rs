//! `#[derive(ReadXml)]`, how it is emitted. What it reads is in
//! `docs/derive.md`, "XML".
//!
//! The generated code is direct calls on the `Typed` cursor, with no
//! visitor between. Attributes are read in `head`, while the start tag's
//! event lives; children are read in `body`, by name in whatever order
//! they come. What crosses from `head` to `body` is a generated type in a
//! `const _` block (serde's hygiene pattern); paths are absolute,
//! `::parso_xml::` or `::parso::xml::` through the facade, or the type's own `#[xml(crate = path)]`.

use parso_derive::model::{self, Body, Direction, Shape, Value, Var, inside};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{DeriveInput, Ident};

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    // The crate the emitted code names: the type's own
    // `#[xml(crate = path)]` where it says one, `parso-xml` or the
    // facade's `xml` otherwise (`Container::krate`, one resolver).
    match container(&input, Direction::Read) {
        Ok(c) => {
            let krate = c.model.krate("parso-xml", "xml");
            expand_input(&krate, &input)
                .unwrap_or_else(|e| e.to_compile_error())
                .into()
        }
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_input(krate: &TokenStream2, input: &DeriveInput) -> syn::Result<TokenStream2> {
    let c = container(input, Direction::Read)?;
    match &c.model.body {
        Body::Struct { shape: Shape::Named(f), .. } => {
            expand_struct(krate, &input.ident, &input.generics, f, c.deny.is_some(), &c.ns)
        }
        Body::Struct { .. } => Err(syn::Error::new(
            input.ident.span(),
            "ReadXml derives on structs with named fields",
        )),
        Body::Enum { vars, .. } => match c.deny {
            Some(a) => Err(syn::Error::new(
                a,
                "`deny_unknown` goes on a struct; an enum already refuses an element none of its variants names",
            )),
            None => expand_enum(krate, &c, &input.generics, vars),
        },
    }
}

/// The type as the model reads it for XML, with what its container says
/// beside: `deny_unknown`, where it is said, and the namespace its
/// element is in.
pub(crate) struct Container {
    pub(crate) model: model::Container,
    pub(crate) deny: Option<proc_macro2::Span>,
    pub(crate) ns: Option<String>,
}

pub(crate) fn container(input: &DeriveInput, dir: Direction) -> syn::Result<Container> {
    let model = model::parse(input, &crate::SPEC, dir)?;
    let deny = model.said.get("deny_unknown").map(|s| s.span);
    let ns = match model.said.get("ns") {
        None => None,
        Some(model::Said { value: Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(uri), .. })), .. }) if !uri.value().is_empty() => {
            Some(uri.value())
        }
        Some(s) => return Err(syn::Error::new(s.span, "`ns` is a namespace's URI, a string not empty")),
    };
    Ok(Container { model, deny, ns })
}

/// The element a variant is: its name where one is said, by `name` or
/// `rename_all`, and otherwise its own with the first letter lowered.
pub(crate) fn variant_tag(c: &Container, v: &Var) -> syn::Result<String> {
    if v.said.has("attr") || v.said.has("text") {
        return Err(syn::Error::new(v.ident.span(), "a variant is an element; `#[xml(attr)]` and `#[xml(text)]` go on a struct's fields"));
    }
    if v.said.has("name") || c.model.rename_all.is_some() {
        return Ok(v.name.clone());
    }
    let mut chars = v.name.chars();
    Ok(match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => v.name.clone(),
    })
}

/// `const NS` of an impl, where a namespace is said.
pub(crate) fn ns_const(ns: &Option<String>) -> TokenStream2 {
    match ns {
        Some(uri) => quote! { const NS: ::core::option::Option<&'static str> = ::core::option::Option::Some(#uri); },
        None => quote! {},
    }
}


/// What a field of a struct is of its element.
pub(crate) enum Role {
    Attr,
    Text,
    Child,
}

/// What `f` is, `text` saying whether a field before it is the text.
pub(crate) fn role(f: &model::Field, text: bool) -> syn::Result<Role> {
    let at = f.ident.span();
    match (f.said.has("attr"), f.said.has("text")) {
        (true, true) => Err(syn::Error::new(at, "a field is an attribute or the text, not both")),
        (true, false) => Ok(Role::Attr),
        (false, true) if text => Err(syn::Error::new(at, "an element has one text, so one `#[xml(text)]` field")),
        (false, true) if f.said.has("name") => Err(syn::Error::new(at, "`#[xml(text)]` is the element's own text and has no name")),
        (false, true) => Ok(Role::Text),
        (false, false) => Ok(Role::Child),
    }
}

pub(crate) fn tokens_mention(ts: &TokenStream2, params: &[&Ident]) -> bool {
    ts.clone().into_iter().any(|tt| match tt {
        proc_macro2::TokenTree::Ident(id) => params.iter().any(|p| *p == &id),
        proc_macro2::TokenTree::Group(g) => tokens_mention(&g.stream(), params),
        _ => false,
    })
}

pub(crate) fn push_unique(preds: &mut Vec<TokenStream2>, seen: &mut Vec<String>, pred: TokenStream2) {
    let key = pred.to_string();
    if !seen.contains(&key) {
        seen.push(key);
        preds.push(pred);
    }
}

pub(crate) fn build_where(where_clause: Option<&syn::WhereClause>, extra: Vec<TokenStream2>) -> TokenStream2 {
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

#[derive(Clone, Copy, PartialEq)]
enum Many {
    One,
    Maybe,
    All,
}

fn expand_struct(
    krate: &TokenStream2,
    name: &Ident,
    generics: &syn::Generics,
    fields: &[model::Field],
    deny: bool,
    ns: &Option<String>,
) -> syn::Result<TokenStream2> {
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let has_generics = !generics.params.is_empty();
    let is_generic = generics.type_params().next().is_some()
        || generics.const_params().next().is_some();
    /// A field's `as = A`, the adapter the field is read through: the
    /// pair the emission reads, `A` of the field's own type with the
    /// `Option` and `Vec` of the field stripped from both — an `Option`
    /// field's adapter is one of an `Option`, a `Vec` one's of a `Vec`
    /// (the model's checks) — so what is left is one value `A` reads.
    fn adapted(f: &model::Field, ty: &syn::Type) -> Option<(syn::Type, syn::Type)> {
        f.adapted().map(|(a, _)| {
            let a = match inside(&f.ty, "Vec").is_some() && inside(a, "Vec").is_some() {
                true => inside(a, "Vec").expect("checked"),
                false => a,
            };
            (a.clone(), ty.clone())
        })
    }
    struct Head {
        field: Ident,
        ty: syn::Type,
        name: String,
        optional: bool,
        /// `as = A`: the adapter of the value this attribute holds.
        as_pair: Option<(syn::Type, syn::Type)>,
    }
    struct Child {
        field: Ident,
        ty: syn::Type,
        tag: String,
        many: Many,
        /// `as = A`: the adapter the child's text is read through, as
        /// [`Got`](parso_xml::Got).
        as_pair: Option<(syn::Type, syn::Type)>,
    }
    let mut heads: Vec<Head> = Vec::new();
    let mut children: Vec<Child> = Vec::new();
    let mut text: Option<(Ident, syn::Type, Option<(syn::Type, syn::Type)>)> = None;

    for f in fields {
        let field = f.ident.clone();
        match role(f, text.is_some())? {
            Role::Attr => {
                let inner = inside(&f.ty, "Option");
                let ty = inner.unwrap_or(&f.ty).clone();
                heads.push(Head {
                    field,
                    as_pair: f.adapted().map(|(a, t)| (a.clone(), t.clone())),
                    ty,
                    name: f.name.clone(),
                    optional: inner.is_some(),
                });
            }
            Role::Text => {
                text = Some((field, f.ty.clone(), f.adapted().map(|(a, t)| (a.clone(), t.clone()))));
            }
            Role::Child => {
                let (ty, many) = match (inside(&f.ty, "Vec"), inside(&f.ty, "Option")) {
                    (Some(t), _) => (t, Many::All),
                    (_, Some(t)) => (t, Many::Maybe),
                    _ => (&f.ty, Many::One),
                };
                children.push(Child { field, ty: ty.clone(), tag: f.name.clone(), many, as_pair: adapted(f, ty) });
            }
        }
    }
    for (i, h) in heads.iter().enumerate() {
        if heads[..i].iter().any(|g| g.name == h.name) {
            return Err(syn::Error::new(h.field.span(), format!("two fields read the attribute `{}`", h.name)));
        }
    }
    for (i, c) in children.iter().enumerate() {
        if children[..i].iter().any(|d| d.tag == c.tag) {
            return Err(syn::Error::new(c.field.span(), format!("two fields read the child `{}`", c.tag)));
        }
    }
    // What the names cannot say: a variant's tag that another field reads,
    // checked once the types are known, at the later field — the refusal
    // `children_meet` builds, naming the two fields and the element.
    let sets = children.iter().map(|c| {
        let (ty, tag) = (&c.ty, &c.tag);
        let read = match &c.as_pair {
            Some((a, t)) => quote! { #krate::Got<#a, #t> },
            None => quote! { #ty },
        };
        quote! { (#tag, <#read as #krate::ReadXml>::TAGS) }
    });
    let meets = children.iter().enumerate().skip(1).map(|(i, c)| {
        quote::quote_spanned! { c.field.span()=>
            if let ::core::option::Option::Some((#i, __m)) = #krate::__private::children_meet(__SETS.split_at(#i + 1).0) {
                ::core::panic!("{}", __m.as_str())
            }
        }
    });
    let (meet_outer, meet_inner) = match children.len() {
        0 | 1 => (quote! {}, quote! {}),
        _ if is_generic => {
            let meets_generic = children.iter().enumerate().skip(1).map(|(i, c)| {
                quote::quote_spanned! { c.field.span()=>
                    if let ::core::option::Option::Some((#i, __m)) = #krate::__private::children_meet(__sets.split_at(#i + 1).0) {
                        ::core::panic!("{}", __m.as_str())
                    }
                }
            });
            (
                quote! {},
                quote! {
                    const {
                        let __sets: &[(&str, ::core::option::Option<&[&str]>)] = &[ #( #sets ),* ];
                        #( #meets_generic )*
                    };
                },
            )
        }
        _ => (
            quote! {
                const _: () = {
                    const __SETS: &[(&str, ::core::option::Option<&[&str]>)] = &[ #( #sets ),* ];
                    #( #meets )*
                };
            },
            quote! {},
        ),
    };

    let state_name = format_ident!("__ParsoReadXmlState_{}", name);
    let head_fields = heads.iter().map(|h| {
        let (f, ty) = (&h.field, &h.ty);
        match (h.optional, &h.as_pair) {
            // An `as` field's parse is refused in the head with the
            // text and the attribute's name, for the body to place.
            (false, None) => quote! { pub #f: #ty, },
            (true, None) => quote! { pub #f: ::core::option::Option<#ty>, },
            (false, Some(_)) => quote! { pub #f: ::core::result::Result<#ty, #krate::InAttr>, },
            (true, Some(_)) => {
                quote! { pub #f: ::core::result::Result<::core::option::Option<#ty>, #krate::InAttr>, }
            }
        }
    });
    let head_reads = heads.iter().map(|h| {
        let (f, n) = (&h.field, &h.name);
        match (&h.as_pair, h.optional) {
            (None, false) => quote! { #f: head.require(#n)?, },
            (None, true) => quote! { #f: head.optional(#n)?, },
            (Some((a, t)), false) => quote! { #f: head.attr_as::<#a, #t>(#n), },
            (Some((a, t)), true) => quote! { #f: head.attr_opt::<#a, #t>(#n), },
        }
    });
    // Strict: every attribute the tag has is one a field reads.
    let head_names = heads.iter().map(|h| &h.name);
    let head_check = if deny {
        quote! { head.only(&[ #( #head_names ),* ])?; }
    } else {
        quote! {}
    };
    // An unasked child is passed over, or, strict, named in an error; its
    // name is the event's, so it is copied to outlive it, on that path only.
    let (unknown_variant, unknown_route, unknown_take) = if deny {
        (
            quote! { Unknown(::std::string::String), },
            quote! { ::core::result::Result::Ok(__Pending::Unknown(::std::string::String::from(head.name))) },
            quote! {
                __Pending::Unknown(name) => {
                    let _ = closed;
                    return ::core::result::Result::Err(cur.error_at_child(#krate::ErrorKind::Unknown {
                        what: "element",
                        name: ::std::string::ToString::to_string(&name),
                        nearest: ::core::option::Option::None,
                        of: ::core::option::Option::None,
                    }));
                }
            },
        )
    } else {
        (
            quote! { Unknown, },
            quote! { let _ = head; ::core::result::Result::Ok(__Pending::Unknown) },
            quote! { __Pending::Unknown => cur.skip_child(closed)?, },
        )
    };
    let state_destructure = heads.iter().map(|h| {
        let f = &h.field;
        match h.as_pair {
            // An attribute read through an adapter: its parse, refused
            // in the head, placed now that the source is at hand.
            Some(_) => quote! { #f: cur.attr_as(state.#f)?, },
            None => quote! { #f: state.#f, },
        }
    });

    let slot: Vec<Ident> = (0..children.len()).map(|i| format_ident!("__c{}", i)).collect();
    let variant: Vec<Ident> = (0..children.len()).map(|i| format_ident!("C{}", i)).collect();
    // What a child is read as: its type, or — an `as = A` field — `Got`
    // of the adapter and the type it reads, the element's text through
    // `A`.
    let read_ty = |c: &Child| match &c.as_pair {
        Some((a, t)) => quote! { #krate::Got<#a, #t> },
        None => {
            let ty = &c.ty;
            quote! { #ty }
        }
    };
    let pending_variants = children.iter().zip(&variant).map(|(c, v)| {
        let read = read_ty(c);
        quote! { #v(<#read as #krate::ReadXml>::State, &'static str), }
    });
    let slots = children.iter().zip(&slot).map(|(c, s)| {
        let read = read_ty(c);
        match c.many {
            Many::All => quote! { let mut #s: ::std::vec::Vec<#read> = ::std::vec::Vec::new(); },
            _ => quote! { let mut #s: ::core::option::Option<#read> = ::core::option::Option::None; },
        }
    });
    let routes = children.iter().zip(&variant).zip(&slot).map(|((c, v), s)| {
        let (read, tag) = (read_ty(c), &c.tag);
        // Where no namespace is said here, the name as written, as it was
        // before namespaces; the child's own type may still say one.
        let route = match ns {
            Some(_) => quote! { #krate::__private::tag_in::<#read>(head, #tag, <#name #ty_generics as #krate::ReadXml>::NS) },
            None => quote! { #krate::__private::tag_in::<#read>(head, #tag, ::core::option::Option::None) },
        };
        let index = match c.many {
            Many::All => quote! { ::core::option::Option::Some(#s.len()) },
            _ => quote! { ::core::option::Option::None },
        };
        quote! {
            if let ::core::option::Option::Some(tag) = #route.map_err(|e| (e, #tag, #index))? {
                return match <#read as #krate::ReadXml>::head(head) {
                    ::core::result::Result::Ok(st) => ::core::result::Result::Ok(__Pending::#v(st, tag)),
                    ::core::result::Result::Err(e) => ::core::result::Result::Err((e, tag, #index)),
                };
            }
        }
    });
    let takes = children.iter().zip(&variant).zip(&slot).map(|((c, v), s)| {
        let (read, tag) = (read_ty(c), &c.tag);
        match c.many {
            Many::All => quote! {
                __Pending::#v(st, tag) => {
                    let at = #s.len();
                    #s.push(cur.child_body::<#read>(st, closed, tag, ::core::option::Option::Some(at))?);
                }
            },
            _ => quote! {
                __Pending::#v(st, tag) => {
                    if #s.is_some() {
                        return ::core::result::Result::Err(cur.error_at_child(#krate::ErrorKind::Duplicate {
                            what: "element",
                            name: ::std::string::String::from(#tag),
                            first: ::core::option::Option::None,
                        }));
                    }
                    #s = ::core::option::Option::Some(
                        cur.child_body::<#read>(st, closed, tag, ::core::option::Option::None)?,
                    );
                }
            },
        }
    });
    let gives = children.iter().zip(&slot).map(|(c, s)| {
        let (f, tag) = (&c.field, &c.tag);
        match (c.many, &c.as_pair) {
            // An `as` child holds a `Got`: what it read is its `0`.
            (Many::One, None) => quote! {
                #f: match #s {
                    ::core::option::Option::Some(v) => v,
                    ::core::option::Option::None => {
                        return ::core::result::Result::Err(cur.error_in_element(#krate::ErrorKind::Missing {
                            field: ::std::borrow::Cow::Borrowed(::core::concat!("<", #tag, ">")),
                        }));
                    }
                },
            },
            (Many::One, Some(_)) => quote! {
                #f: match #s {
                    ::core::option::Option::Some(v) => v.0,
                    ::core::option::Option::None => {
                        return ::core::result::Result::Err(cur.error_in_element(#krate::ErrorKind::Missing {
                            field: ::std::borrow::Cow::Borrowed(::core::concat!("<", #tag, ">")),
                        }));
                    }
                },
            },
            (Many::All, Some(_)) => quote! {
                #f: #s.into_iter().map(|g| g.0).collect(),
            },
            (_, Some(_)) => quote! { #f: #s.map(|g| g.0), },
            (_, None) => quote! { #f: #s, },
        }
    });
    let (text_slot, text_arg, text_give) = match &text {
        Some((f, _ty, Some((a, t)))) => (
            // Gathered with where each piece of the text stood, for the
            // give to place the parse's error at the byte of the
            // document it is about.
            quote! {
                let mut __text = ::std::string::String::new();
                let mut __places = ::std::vec::Vec::new();
            },
            quote! { ::core::option::Option::Some(&mut __text) },
            quote! {
                #f: match <#a as #krate::TextAdapter<#t>>::parse(&__text) {
                    ::core::result::Result::Ok(v) => v,
                    ::core::result::Result::Err(e) => return ::core::result::Result::Err(cur.text_as(e, &__text, &__places)),
                },
            },
        ),
        Some((f, ty, None)) => (
            quote! { let mut __text = ::std::string::String::new(); },
            quote! { ::core::option::Option::Some(&mut __text) },
            quote! {
                #f: match <#ty as #krate::HeadValue>::from_text(__text) {
                    ::core::result::Result::Ok(v) => v,
                    ::core::result::Result::Err(e) => return ::core::result::Result::Err(cur.in_element(e)),
                },
            },
        ),
        None => (quote! {}, quote! { ::core::option::Option::None }, quote! {}),
    };
    // The gather the body's text is collected through: `child_at`,
    // which keeps where each piece of the text stood for the give to
    // place the parse's error by, where the text field is read through
    // an adapter; the plain `child`, verbatim, where it is not or there
    // is no text field.
    let (child_fn, places_arg) = match text.as_ref().map(|t| t.2.is_some()) {
        Some(true) => (quote! { child_at }, quote! { &mut __places, }),
        _ => (quote! { child }, quote! {}),
    };

    let ns_const = ns_const(ns);
    let (ns_node, namespaced) = ns_walk(krate, ns, is_generic, children.iter().map(read_ty));
    let (marker_field, marker_init, pending_marker_variant, pending_marker_arm) = if has_generics {
        (
            quote! { pub __parso_marker: ::core::marker::PhantomData<fn() -> #name #ty_generics>, },
            quote! { __parso_marker: ::core::marker::PhantomData, },
            quote! {
                #[doc(hidden)]
                __ParsoMarker(::core::convert::Infallible, ::core::marker::PhantomData<fn() -> #name #ty_generics>),
            },
            quote! { __Pending::__ParsoMarker(never, _) => match never {}, },
        )
    } else {
        (quote! {}, quote! {}, quote! {}, quote! {})
    };
    let type_params: Vec<&Ident> = generics.type_params().map(|t| &t.ident).collect();
    let where_read = if type_params.is_empty() {
        quote! { #where_clause }
    } else {
        let (mut extra, mut seen) = (Vec::new(), Vec::new());
        for h in &heads {
            let ty = &h.ty;
            if h.as_pair.is_none() && tokens_mention(&quote! { #ty }, &type_params) {
                push_unique(&mut extra, &mut seen, quote! { #ty: #krate::HeadValue });
            }
        }
        if let Some((_, ty, None)) = &text
            && tokens_mention(&quote! { #ty }, &type_params)
        {
            push_unique(&mut extra, &mut seen, quote! { #ty: #krate::HeadValue });
        }
        for c in &children {
            let read = read_ty(c);
            if tokens_mention(&read, &type_params) {
                push_unique(&mut extra, &mut seen, quote! { #read: #krate::ReadXml });
            }
        }
        build_where(where_clause, extra)
    };
    Ok(quote! {
        const _: () = {
            #meet_outer
            #ns_node
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub struct #state_name #impl_generics #where_read {
                #( #head_fields )*
                #marker_field
            }

            #[allow(non_camel_case_types)]
            enum __Pending #impl_generics #where_read {
                #( #pending_variants )*
                #unknown_variant
                #pending_marker_variant
            }

            impl #impl_generics #krate::ReadXml for #name #ty_generics #where_read {
                type State = #state_name #ty_generics;
                #ns_const
                #namespaced
                fn head(
                    head: &#krate::ElementHead<'_>,
                ) -> ::core::result::Result<#state_name #ty_generics, #krate::Error> {
                    #head_check
                    ::core::result::Result::Ok(#state_name { #( #head_reads )* #marker_init })
                }
                fn body<__S: #krate::EventSource>(
                    cur: &mut #krate::Typed<__S>,
                    state: #state_name #ty_generics,
                    closed: bool,
                ) -> ::core::result::Result<#name #ty_generics, #krate::Error> {
                    #meet_inner
                    #( #slots )*
                    #text_slot
                    if !closed {
                        while let ::core::option::Option::Some((pending, closed)) = cur.#child_fn(
                            #text_arg,
                            #places_arg
                            |head: &#krate::ElementHead<'_>| -> ::core::result::Result<__Pending #ty_generics, _> {
                                #( #routes )*
                                #unknown_route
                            },
                        )? {
                            match pending {
                                #( #takes )*
                                #unknown_take
                                #pending_marker_arm
                            }
                        }
                    }
                    ::core::result::Result::Ok(#name {
                        #( #state_destructure )*
                        #( #gives )*
                        #text_give
                    })
                }
            }
        };
    })
}

/// `namespaced` and the walk it is found by (`ReadXml::namespaced`): a
/// `static` keeping the answer, which is also the type's identity in the
/// walk, and `__ns_walk`, the type's own namespace or its fields' types'
/// walks, each type once. `types` are what the fields are read as —
/// their types, or `Got` of an `as` field's adapter. Returns the
/// `static` (beside the impl) and the impl's two functions; nothing
/// where the type says a namespace or holds no type, the trait's
/// defaults (`NS.is_some()`) being the answer.
fn ns_walk(
    krate: &TokenStream2,
    ns: &Option<String>,
    is_generic: bool,
    types: impl Iterator<Item = TokenStream2>,
) -> (TokenStream2, TokenStream2) {
    let mut seen: Vec<String> = Vec::new();
    let types: Vec<TokenStream2> = types
        .filter(|t| {
            let k = t.to_string();
            let new = !seen.contains(&k);
            seen.push(k);
            new
        })
        .collect();
    if ns.is_some() || types.is_empty() {
        return (quote! {}, quote! {});
    }
    let walks = types
        .iter()
        .map(|ty| quote! { <#ty as #krate::ReadXml>::__ns_walk(walk) });
    if is_generic {
        let fns = quote! {
            #[inline]
            fn namespaced() -> bool {
                let mut walk = #krate::__private::NsWalk::new();
                <Self as #krate::ReadXml>::__ns_walk(&mut walk)
            }
            fn __ns_walk(walk: &mut #krate::__private::NsWalk) -> bool {
                if walk.enter_generic(<Self as #krate::ReadXml>::__ns_walk as fn(&mut #krate::__private::NsWalk) -> bool) {
                    return false;
                }
                false #( || #walks )*
            }
        };
        return (quote! {}, fns);
    }
    let found =
        quote! { static __NS: #krate::__private::NsFound = #krate::__private::NsFound::new(); };
    let fns = quote! {
        #[inline]
        fn namespaced() -> bool {
            __NS.get(<Self as #krate::ReadXml>::__ns_walk)
        }
        fn __ns_walk(walk: &mut #krate::__private::NsWalk) -> bool {
            walk.enter(&__NS).unwrap_or_else(|| false #( || #walks )*)
        }
    };
    (found, fns)
}

fn expand_enum(
    krate: &TokenStream2,
    c: &Container,
    generics: &syn::Generics,
    vars: &[Var],
) -> syn::Result<TokenStream2> {
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let has_generics = !generics.params.is_empty();
    let is_generic = generics.type_params().next().is_some()
        || generics.const_params().next().is_some();
    struct Variant {
        ident: Ident,
        tag: String,
        ty: Option<syn::Type>,
    }
    let (name, ns) = (&c.model.ident, &c.ns);
    let mut variants: Vec<Variant> = Vec::new();
    for v in vars {
        let tag = variant_tag(c, v)?;
        let ty = match &v.shape {
            Shape::Unit => None,
            Shape::Tuple(f) if f.len() == 1 => Some(f[0].ty.clone()),
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one",
                ))
            }
        };
        if variants.iter().any(|w| w.tag == tag) {
            return Err(syn::Error::new(v.ident.span(), format!("two variants read the element `{tag}`")));
        }
        variants.push(Variant { ident: v.ident.clone(), tag, ty });
    }

    let state_name = format_ident!("__ParsoReadXmlState_{}", name);
    let slot: Vec<Ident> = (0..variants.len()).map(|i| format_ident!("V{}", i)).collect();
    let tags: Vec<&String> = variants.iter().map(|v| &v.tag).collect();
    let state_variants = variants.iter().zip(&slot).map(|(v, s)| match &v.ty {
        Some(ty) => quote! { #s(<#ty as #krate::ReadXml>::State), },
        None => quote! { #s, },
    });
    let ns_const = ns_const(ns);
    let (ns_node, namespaced) = ns_walk(krate, ns, is_generic, variants.iter().filter_map(|v| v.ty.as_ref().map(|ty| quote! { #ty })));
    let heads: Vec<TokenStream2> = variants
        .iter()
        .zip(&slot)
        .map(|(v, s)| {
            let tag = &v.tag;
            match &v.ty {
                Some(ty) => {
                    quote! { #tag => ::core::result::Result::Ok(#state_name::#s(<#ty as #krate::ReadXml>::head(head)?)), }
                }
                None => quote! { #tag => ::core::result::Result::Ok(#state_name::#s), },
            }
        })
        .collect();
    let bodies = variants.iter().zip(&slot).map(|(v, s)| {
        let (ident, tag) = (&v.ident, &v.tag);
        match &v.ty {
            Some(ty) => quote! {
                #state_name::#s(st) => ::core::result::Result::Ok(#name::#ident(<#ty as #krate::ReadXml>::body(cur, st, closed)?)),
            },
            None => quote! {
                #state_name::#s => {
                    if !closed && cur.child(::core::option::Option::None, |_| ::core::result::Result::Ok::<(), _>(()))?.is_some() {
                        return ::core::result::Result::Err(cur.error_at_child(#krate::ErrorKind::Type {
                            expected: ::std::borrow::Cow::Borrowed(::core::concat!("an empty <", #tag, ">")),
                            found: ::std::borrow::Cow::Borrowed("one with a child"),
                        }));
                    }
                    ::core::result::Result::Ok(#name::#ident)
                }
            },
        }
    });
    let (marker_variant, marker_arm) = if has_generics {
        (
            quote! {
                #[doc(hidden)]
                __ParsoMarker(::core::convert::Infallible, ::core::marker::PhantomData<fn() -> #name #ty_generics>),
            },
            quote! { #state_name::__ParsoMarker(never, _) => match never {}, },
        )
    } else {
        (quote! {}, quote! {})
    };

    let type_params: Vec<&Ident> = generics.type_params().map(|t| &t.ident).collect();
    let where_read = if type_params.is_empty() {
        quote! { #where_clause }
    } else {
        let (mut extra, mut seen) = (Vec::new(), Vec::new());
        for v in &variants {
            if let Some(ty) = &v.ty
                && tokens_mention(&quote! { #ty }, &type_params)
            {
                push_unique(&mut extra, &mut seen, quote! { #ty: #krate::ReadXml });
            }
        }
        build_where(where_clause, extra)
    };

    Ok(quote! {
        const _: () = {
            #ns_node
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub enum #state_name #impl_generics #where_read {
                #( #state_variants )*
                #marker_variant
            }

            impl #impl_generics #krate::ReadXml for #name #ty_generics #where_read {
                type State = #state_name #ty_generics;
                const TAGS: ::core::option::Option<&'static [&'static str]> =
                    ::core::option::Option::Some(&[ #( #tags ),* ]);
                #ns_const
                #namespaced
                fn head(
                    head: &#krate::ElementHead<'_>,
                ) -> ::core::result::Result<#state_name #ty_generics, #krate::Error> {
                    match head.name {
                        #( #heads )*
                        // Routed here by its namespace, under a prefix.
                        _ => match head.local_name() {
                            #( #heads )*
                            _ => ::core::result::Result::Err(head.error(::core::concat!("no variant of ", ::core::stringify!(#name), " reads this element"))),
                        },
                    }
                }
                fn body<__S: #krate::EventSource>(
                    cur: &mut #krate::Typed<__S>,
                    state: #state_name #ty_generics,
                    closed: bool,
                ) -> ::core::result::Result<#name #ty_generics, #krate::Error> {
                    match state {
                        #( #bodies )*
                        #marker_arm
                    }
                }
            }
        };
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(src: &str) -> Result<String, String> {
        let input: DeriveInput = syn::parse_str(src).expect("the test's own source parses");
        let krate = container(&input, Direction::Read).map_err(|e| e.to_string())?.model.krate("parso-xml", "xml");
        expand_input(&krate, &input)
            .map(|t| t.to_string())
            .map_err(|e| e.to_string())
    }

    /// Each thing the derive won't read, by what it says.
    #[test]
    fn refusals_by_name() {
        let cases = [
            ("struct A(u8);", "ReadXml derives on structs with named fields"),
            ("struct A;", "ReadXml derives on structs with named fields"),
            ("union A { a: u8 }", "a union is not derived: a struct or an enum is"),
            ("struct A { #[xml(attr, text)] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[xml(text)] a: String, #[xml(text)] b: String }", "an element has one text, so one `#[xml(text)]` field"),
            ("struct A { #[xml(text)] #[parso(name = \"t\")] a: String }", "`#[xml(text)]` is the element's own text and has no name"),
            ("struct A { a: String, #[parso(name = \"a\")] b: Vec<String> }", "two fields read the child `a`"),
            ("struct A { #[xml(attr)] #[parso(name = \"b\")] a: u8, #[xml(attr)] b: Option<u8> }", "two fields read the attribute `b`"),
            ("struct A { #[parso(name(a))] a: String }", "`name` takes a string: `name = …`"),
            ("struct A { #[parso(flatten)] a: String }", "`flatten` is not read from XML: a field is named, an attribute or the text"),
            ("enum A {}", "an enum of no variants has no value to read or write"),
            ("enum A { B { c: u8 } }", "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one"),
            ("enum A { B(u8, u8) }", "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one"),
            ("enum A { #[xml(text)] B(u8) }", "`text` goes on a field, not on a variant"),
            ("enum A { Bc(u8), #[parso(name = \"bc\")] D }", "two variants read the element `bc`"),
            (
                "#[parso(deny_unknown)] enum A { B }",
                "`deny_unknown` goes on a struct; an enum already refuses an element none of its variants names",
            ),
            ("#[xml(ns = \"\")] struct A { a: u8 }", "`ns` is a namespace's URI, a string not empty"),
            ("#[xml(ns = 3)] struct A { a: u8 }", "`ns` is a namespace's URI, a string not empty"),
            ("#[xml(ns)] struct A { a: u8 }", "`ns` takes a value: `ns = …`"),
            ("struct A { #[xml(ns = \"u\")] a: u8 }", "`ns` goes on a struct or an enum, not on a field"),
        ];
        for (src, why) in cases {
            assert_eq!(expand(src).expect_err(src), why, "{src}");
        }
    }

    /// What is emitted: an attribute and a child that may be missing are read as such,
    /// a child is routed by `tag_in` under the field's tag, and an enum names its tags.
    #[test]
    fn a_namespace_said() {
        let s = expand("#[xml(ns = \"urn:a\")] struct A { b: B }").unwrap();
        for part in [
            "const NS : :: core :: option :: Option < & 'static str > = :: core :: option :: Option :: Some (\"urn:a\") ;",
            ":: parso_xml :: __private :: tag_in :: < B > (head , \"b\" , < A as :: parso_xml :: ReadXml > :: NS) . map_err",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
        }
        // A type in a namespace is namespaced by the trait's default; one in
        // none walks its fields' types, each once.
        assert!(!s.contains("__ns_walk"), "{s}");
        let s = expand("struct A { b: B, c: Vec<B>, d: Option<C> }").unwrap();
        let part = "walk . enter (& __NS) . unwrap_or_else (|| false || < B as :: parso_xml :: ReadXml > :: __ns_walk (walk) \
                    || < C as :: parso_xml :: ReadXml > :: __ns_walk (walk))";
        assert!(s.contains(part), "{part}\n{s}");
        let s = expand("#[xml(ns = \"urn:a\")] enum E { B(u8) }").unwrap();
        assert!(s.contains("match head . local_name ()"), "{s}");
    }

    /// An `as` field on each of the three places a field can be: the
    /// attribute parsed in the head with its error kept — the text and
    /// the attribute's name — for the body to place now that the source
    /// is at hand; the text parsed where it is gathered, its error
    /// placed at the byte of the document its byte stood at; the child
    /// read as `Got` of the adapter and unwrapped.
    #[test]
    fn an_as_field_on_each_place() {
        let s = expand(
            "struct S { #[xml(attr)] #[parso(as = P)] a: u8, #[xml(attr)] #[parso(as = Option<P>)] o: Option<u8>, \
             #[xml(text)] #[parso(as = P)] t: u8, #[parso(as = P)] c: u8, #[parso(as = Vec<P>)] m: Vec<u8> }",
        )
        .unwrap();
        for part in [
            "pub a : :: core :: result :: Result < u8 , :: parso_xml :: InAttr > ,",
            "a : head . attr_as :: < P , u8 > (\"a\") ,",
            "pub o : :: core :: result :: Result < :: core :: option :: Option < u8 > , :: parso_xml :: InAttr > ,",
            "o : head . attr_opt :: < P , u8 > (\"o\") ,",
            "a : cur . attr_as (state . a) ? ,",
            "< P as :: parso_xml :: TextAdapter < u8 >> :: parse (& __text)",
            "cur . child_at (:: core :: option :: Option :: Some (& mut __text) , & mut __places , | head",
            "cur . text_as (e , & __text , & __places)",
            "__private :: tag_in :: < :: parso_xml :: Got < P , u8 > > (head , \"c\" ,",
            "c : match __c0 { :: core :: option :: Option :: Some (v) => v . 0 ,",
            "m : __c1 . into_iter () . map (| g | g . 0) . collect () ,",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
        }
    }

    #[test]
    fn emitted_shapes() {
        let s = expand("struct A { #[xml(attr)] a: Option<u8>, #[xml(attr)] b: u8, #[parso(name = \"x:c\")] c: Option<B>, d: Vec<B>, #[xml(text)] t: String }").unwrap();
        for part in [
            "a : head . optional (\"a\") ?",
            "b : head . require (\"b\") ?",
            ":: parso_xml :: __private :: tag_in :: < B > (head , \"x:c\" , :: core :: option :: Option :: None)",
            ":: parso_xml :: __private :: tag_in :: < B > (head , \"d\" , :: core :: option :: Option :: None)",
            "from_text (__text)",
            "__Pending :: Unknown => cur . skip_child (closed) ?",
        ] {
            assert!(s.contains(part), "{part}\n{s}");
        }
        // Only a child that must be there can be missing.
        assert_eq!(s.matches("error_in_element (:: parso_xml :: ErrorKind :: Missing").count(), 0, "{s}");
        let s = expand("struct A { c: B }").unwrap();
        assert_eq!(s.matches("error_in_element (:: parso_xml :: ErrorKind :: Missing").count(), 1, "{s}");
        // Strict: the tag's attributes are held to the fields', an unasked child is
        // an error with its name, and nothing is passed over; not strict, neither.
        let d = expand("#[parso(deny_unknown)] struct A { #[xml(attr)] a: Option<u8>, #[xml(attr)] #[parso(name = \"x:b\")] b: u8, c: B }").unwrap();
        for part in [
            "head . only (& [\"a\" , \"x:b\"]) ?",
            "Unknown (:: std :: string :: String)",
            "__Pending :: Unknown (:: std :: string :: String :: from (head . name))",
            ":: parso_xml :: ErrorKind :: Unknown {",
        ] {
            assert!(d.contains(part), "{part}\n{d}");
        }
        assert!(!d.contains("skip_child"), "{d}");
        assert!(!s.contains("head . only") && !s.contains("ErrorKind :: Unknown"), "{s}");
        let e = expand("enum E { LinearGradient(B), #[parso(name = \"true\")] True, Dict(B) }").unwrap();
        assert!(e.contains("Some (& [\"linearGradient\" , \"true\" , \"dict\"])"), "{e}");
        // `rename_all` names a struct's fields and an enum's variants, as it does in the other formats.
        let r = expand("#[parso(rename_all = \"UPPERCASE\")] enum E { LinearGradient(B), #[parso(name = \"T\")] True }").unwrap();
        assert!(r.contains("Some (& [\"LINEARGRADIENT\" , \"T\"])"), "{r}");
        let r = expand("#[parso(rename_all = \"camelCase\")] struct A { #[xml(attr)] the_id: u8, the_child: B }").unwrap();
        assert!(r.contains("head . require (\"theId\")") && r.contains("(head , \"theChild\" ,"), "{r}");
    }
}
