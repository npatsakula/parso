//! `#[derive(ReadXml)]`: a struct or an enum read from one element.
//!
//! The generated code is direct calls on the `Typed` cursor, with no
//! visitor between. Attributes are read in `head`, while the start tag's
//! event lives; children are read in `body`, taken **by name in whatever
//! order they come**, which is how real documents write them.
//!
//! On a struct's fields:
//!
//! * `#[xml(attr)]` — an attribute. `Option<T>` is one that may be missing.
//! * `#[xml(text)]` — the element's own text, CDATA included, parsed as the
//!   field's type. At most one.
//! * `Vec<T>` — every child of that name, wherever among the others it
//!   stands, in document order.
//! * `Option<T>` — a child that may be missing.
//! * anything else — one child, required. `Box<T>` is read as `T`, which
//!   is how a type holds itself: `Option<Box<Node>>`.
//! * `#[parso(name = "...")]` (or `#[xml(name = …)]`) gives the attribute's or the element's name where
//!   the field's own isn't it.
//!
//! A child no field names is passed over, and so is an attribute none
//! does, unless the struct is `#[parso(deny_unknown)]`, as `ReadJson`'s
//! is: then either is an error that names it. `xmlns` and `xmlns:…` are
//! let be under it, being declarations and not attributes of the element.
//! A child that comes twice for a field that isn't a `Vec` is an error,
//! and so is text in a struct with no `#[xml(text)]`.
//!
//! On an enum, each variant is one element name, the variant's with its
//! first letter lowered or its `name`: `Variant(T)` reads that element
//! as `T`, and a unit variant reads it empty. A field of an enum's type
//! takes every child any variant names, so `Vec<Shape>` is a run of
//! circles and paths in the order they stand.
//!
//! What crosses from `head` to `body` is a generated type in a `const _`
//! block (serde's hygiene pattern); paths are absolute `::parso_xml::`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use parso_derive::model::{self, Fmt, OwnKey, Place, Value};
use syn::{Data, DeriveInput, Fields, Ident};

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    expand_input(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn expand_input(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let c = container(&input.attrs)?;
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => expand_struct(&input.ident, &f.named, c.deny.is_some(), &c.ns),
            _ => Err(syn::Error::new(input.ident.span(), "ReadXml derives on structs with named fields")),
        },
        Data::Enum(e) => match c.deny {
            Some(a) => Err(syn::Error::new(
                a,
                "`deny_unknown` goes on a struct; an enum already refuses an element none of its variants names",
            )),
            None => expand_enum(&input.ident, e, &c.ns),
        },
        Data::Union(_) => Err(syn::Error::new(input.ident.span(), "ReadXml derives on structs and enums")),
    }
}

/// What the attributes on a field or a variant say.
pub(crate) struct Marks {
    pub(crate) attr: bool,
    pub(crate) text: bool,
    pub(crate) tag: Option<String>,
}

/// The keys of `#[xml(...)]` that are XML's alone.
const OWN: &[OwnKey] = &[
    OwnKey { key: "attr", places: &[Place::Field], valued: false },
    OwnKey { key: "text", places: &[Place::Field], valued: false },
    OwnKey { key: "ns", places: &[Place::Container], valued: true },
];

pub(crate) fn marks(attrs: &[syn::Attribute], place: Place) -> syn::Result<Marks> {
    let mut m = Marks { attr: false, text: false, tag: None };
    for s in model::said(attrs, Fmt::Xml, place, OWN)? {
        match (s.key.as_str(), s.value) {
            ("attr", _) => m.attr = true,
            ("text", _) => m.text = true,
            ("name", Value::Str(n)) => m.tag = Some(n.value()),
            (key, _) => {
                return Err(syn::Error::new(s.span, format!("`{key}` is not read from XML: a field is named, an attribute or the text")));
            }
        }
    }
    Ok(m)
}

/// What the attributes on a struct or an enum say: `deny_unknown`, where
/// it is said, and the namespace its element is in.
pub(crate) struct Container {
    pub(crate) deny: Option<proc_macro2::Span>,
    pub(crate) ns: Option<String>,
}

pub(crate) fn container(attrs: &[syn::Attribute]) -> syn::Result<Container> {
    let mut c = Container { deny: None, ns: None };
    for s in model::said(attrs, Fmt::Xml, Place::Container, OWN)? {
        match (s.key.as_str(), s.value) {
            ("deny_unknown", _) => c.deny = Some(s.span),
            ("ns", Value::Expr(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(uri), .. }))) if !uri.value().is_empty() => {
                c.ns = Some(uri.value())
            }
            ("ns", _) => return Err(syn::Error::new(s.span, "`ns` is a namespace's URI, a string not empty")),
            (key, _) => return Err(syn::Error::new(s.span, format!("`{key}` is not read from XML; `deny_unknown` and `ns` are"))),
        }
    }
    Ok(c)
}

/// `const NS` of an impl, where a namespace is said.
pub(crate) fn ns_const(ns: &Option<String>) -> TokenStream2 {
    match ns {
        Some(uri) => quote! { const NS: ::core::option::Option<&'static str> = ::core::option::Option::Some(#uri); },
        None => quote! {},
    }
}

/// `Wrapper<Inner>` for the named wrapper, as the field's type spells it.
pub(crate) fn inside<'t>(ty: &'t syn::Type, wrapper: &str) -> Option<&'t syn::Type> {
    if let syn::Type::Path(p) = ty
        && let Some(seg) = p.path.segments.last()
        && seg.ident == wrapper
        && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
        && args.args.len() == 1
        && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
    {
        return Some(inner);
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Many {
    One,
    Maybe,
    All,
}

fn expand_struct(
    name: &Ident,
    fields: &syn::punctuated::Punctuated<syn::Field, syn::Token![,]>,
    deny: bool,
    ns: &Option<String>,
) -> syn::Result<TokenStream2> {
    struct Head {
        field: Ident,
        ty: syn::Type,
        name: String,
        optional: bool,
    }
    struct Child {
        field: Ident,
        ty: syn::Type,
        tag: String,
        many: Many,
    }
    let mut heads: Vec<Head> = Vec::new();
    let mut children: Vec<Child> = Vec::new();
    let mut text: Option<(Ident, syn::Type)> = None;

    for f in fields {
        let m = marks(&f.attrs, Place::Field)?;
        let field = f.ident.clone().expect("named fields have idents");
        let own = syn::ext::IdentExt::unraw(&field).to_string();
        if m.attr && m.text {
            return Err(syn::Error::new(field.span(), "a field is an attribute or the text, not both"));
        }
        if m.attr {
            let inner = inside(&f.ty, "Option");
            heads.push(Head {
                field,
                ty: inner.unwrap_or(&f.ty).clone(),
                name: m.tag.unwrap_or(own),
                optional: inner.is_some(),
            });
        } else if m.text {
            if text.is_some() {
                return Err(syn::Error::new(field.span(), "an element has one text, so one `#[xml(text)]` field"));
            }
            if m.tag.is_some() {
                return Err(syn::Error::new(field.span(), "`#[xml(text)]` is the element's own text and has no name"));
            }
            text = Some((field, f.ty.clone()));
        } else {
            let (ty, many) = match (inside(&f.ty, "Vec"), inside(&f.ty, "Option")) {
                (Some(t), _) => (t, Many::All),
                (_, Some(t)) => (t, Many::Maybe),
                _ => (&f.ty, Many::One),
            };
            children.push(Child { field, ty: ty.clone(), tag: m.tag.unwrap_or(own), many });
        }
    }
    for (i, c) in children.iter().enumerate() {
        if children[..i].iter().any(|d| d.tag == c.tag) {
            return Err(syn::Error::new(c.field.span(), format!("two fields read the child `{}`", c.tag)));
        }
    }

    let state_name = format_ident!("__ParsoReadXmlState_{}", name);
    let head_fields = heads.iter().map(|h| {
        let (f, ty) = (&h.field, &h.ty);
        if h.optional {
            quote! { pub #f: ::core::option::Option<#ty>, }
        } else {
            quote! { pub #f: #ty, }
        }
    });
    let head_reads = heads.iter().map(|h| {
        let (f, n) = (&h.field, &h.name);
        if h.optional {
            quote! { #f: head.optional(#n)?, }
        } else {
            quote! { #f: head.require(#n)?, }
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
            quote! { Ok(__Pending::Unknown(::std::string::String::from(head.name))) },
            quote! {
                __Pending::Unknown(name) => {
                    let _ = closed;
                    return Err(cur.error_at_child(::parso_xml::ErrorKind::Unknown {
                        what: "element",
                        name: ::std::string::ToString::to_string(&name),
                        nearest: ::core::option::Option::None,
                    }));
                }
            },
        )
    } else {
        (
            quote! { Unknown, },
            quote! { let _ = head; Ok(__Pending::Unknown) },
            quote! { __Pending::Unknown => cur.skip_child(closed)?, },
        )
    };
    let state_destructure = heads.iter().map(|h| {
        let f = &h.field;
        quote! { #f: state.#f, }
    });

    let slot: Vec<Ident> = (0..children.len()).map(|i| format_ident!("__c{}", i)).collect();
    let variant: Vec<Ident> = (0..children.len()).map(|i| format_ident!("C{}", i)).collect();
    let pending_variants = children.iter().zip(&variant).map(|(c, v)| {
        let ty = &c.ty;
        quote! { #v(<#ty as ::parso_xml::ReadXml>::State, &'static str), }
    });
    let slots = children.iter().zip(&slot).map(|(c, s)| {
        let ty = &c.ty;
        match c.many {
            Many::All => quote! { let mut #s: ::std::vec::Vec<#ty> = ::std::vec::Vec::new(); },
            _ => quote! { let mut #s: ::core::option::Option<#ty> = ::core::option::Option::None; },
        }
    });
    let routes = children.iter().zip(&variant).zip(&slot).map(|((c, v), s)| {
        let (ty, tag) = (&c.ty, &c.tag);
        // Where no namespace is said here, the name as written, as it was
        // before namespaces; the child's own type may still say one.
        let route = match ns {
            Some(_) => quote! { ::parso_xml::__private::tag_in::<#ty>(head, #tag, <#name as ::parso_xml::ReadXml>::NS) },
            None => quote! { ::parso_xml::__private::tag_in::<#ty>(head, #tag, ::core::option::Option::None) },
        };
        let index = match c.many {
            Many::All => quote! { ::core::option::Option::Some(#s.len()) },
            _ => quote! { ::core::option::Option::None },
        };
        quote! {
            if let ::core::option::Option::Some(tag) = #route.map_err(|e| (e, #tag, #index))? {
                return match <#ty as ::parso_xml::ReadXml>::head(head) {
                    Ok(st) => Ok(__Pending::#v(st, tag)),
                    Err(e) => Err((e, tag, #index)),
                };
            }
        }
    });
    let takes = children.iter().zip(&variant).zip(&slot).map(|((c, v), s)| {
        let (ty, tag) = (&c.ty, &c.tag);
        match c.many {
            Many::All => quote! {
                __Pending::#v(st, tag) => {
                    let at = #s.len();
                    #s.push(cur.child_body::<#ty>(st, closed, tag, ::core::option::Option::Some(at))?);
                }
            },
            _ => quote! {
                __Pending::#v(st, tag) => {
                    if #s.is_some() {
                        return Err(cur.error_at_child(::parso_xml::ErrorKind::Duplicate {
                            what: "element",
                            name: ::std::string::String::from(#tag),
                            first: ::core::option::Option::None,
                        }));
                    }
                    #s = ::core::option::Option::Some(
                        cur.child_body::<#ty>(st, closed, tag, ::core::option::Option::None)?,
                    );
                }
            },
        }
    });
    let gives = children.iter().zip(&slot).map(|(c, s)| {
        let (f, tag) = (&c.field, &c.tag);
        match c.many {
            Many::One => quote! {
                #f: match #s {
                    ::core::option::Option::Some(v) => v,
                    ::core::option::Option::None => {
                        return Err(cur.error_in_element(::parso_xml::ErrorKind::Missing {
                            field: ::std::borrow::Cow::Borrowed(concat!("<", #tag, ">")),
                        }));
                    }
                },
            },
            _ => quote! { #f: #s, },
        }
    });
    let (text_slot, text_arg, text_give) = match &text {
        Some((f, ty)) => (
            quote! { let mut __text = ::std::string::String::new(); },
            quote! { ::core::option::Option::Some(&mut __text) },
            quote! {
                #f: match <#ty as ::parso_xml::HeadValue>::from_text(__text) {
                    Ok(v) => v,
                    Err(e) => return Err(cur.in_element(e)),
                },
            },
        ),
        None => (quote! {}, quote! { ::core::option::Option::None }, quote! {}),
    };

    let ns_const = ns_const(ns);
    let (ns_node, namespaced) = ns_walk(ns, children.iter().map(|c| &c.ty));
    Ok(quote! {
        const _: () = {
            #ns_node
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub struct #state_name {
                #( #head_fields )*
            }

            #[allow(non_camel_case_types)]
            enum __Pending {
                #( #pending_variants )*
                #unknown_variant
            }

            impl ::parso_xml::ReadXml for #name {
                type State = #state_name;
                #ns_const
                #namespaced
                fn head(
                    head: &::parso_xml::ElementHead<'_>,
                ) -> Result<#state_name, ::parso_xml::Error> {
                    #head_check
                    Ok(#state_name { #( #head_reads )* })
                }
                fn body<S: ::parso_xml::EventSource>(
                    cur: &mut ::parso_xml::Typed<S>,
                    state: #state_name,
                    closed: bool,
                ) -> Result<#name, ::parso_xml::Error> {
                    #( #slots )*
                    #text_slot
                    if !closed {
                        while let ::core::option::Option::Some((pending, closed)) = cur.child(
                            #text_arg,
                            |head: &::parso_xml::ElementHead<'_>| {
                                #( #routes )*
                                #unknown_route
                            },
                        )? {
                            match pending {
                                #( #takes )*
                                #unknown_take
                            }
                        }
                    }
                    Ok(#name {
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
/// walks, each type once. Returns the `static` (beside the impl) and the
/// impl's two functions; nothing where the type says a namespace or holds
/// no type, the trait's defaults (`NS.is_some()`) being the answer.
fn ns_walk<'t>(ns: &Option<String>, types: impl Iterator<Item = &'t syn::Type>) -> (TokenStream2, TokenStream2) {
    let mut seen: Vec<String> = Vec::new();
    let types: Vec<&syn::Type> = types
        .filter(|t| {
            let k = quote!(#t).to_string();
            let new = !seen.contains(&k);
            seen.push(k);
            new
        })
        .collect();
    if ns.is_some() || types.is_empty() {
        return (quote! {}, quote! {});
    }
    let found = quote! { static __NS: ::parso_xml::__private::NsFound = ::parso_xml::__private::NsFound::new(); };
    let fns = quote! {
        #[inline]
        fn namespaced() -> bool {
            __NS.get(<Self as ::parso_xml::ReadXml>::__ns_walk)
        }
        fn __ns_walk(walk: &mut ::parso_xml::__private::NsWalk) -> bool {
            walk.enter(&__NS).unwrap_or_else(|| false #( || <#types as ::parso_xml::ReadXml>::__ns_walk(walk) )*)
        }
    };
    (found, fns)
}

fn expand_enum(name: &Ident, data: &syn::DataEnum, ns: &Option<String>) -> syn::Result<TokenStream2> {
    struct Variant {
        ident: Ident,
        tag: String,
        ty: Option<syn::Type>,
    }
    let mut variants: Vec<Variant> = Vec::new();
    for v in &data.variants {
        let m = marks(&v.attrs, Place::Variant)?;
        if m.attr || m.text {
            return Err(syn::Error::new(v.ident.span(), "a variant is an element; `#[xml(attr)]` and `#[xml(text)]` go on a struct's fields"));
        }
        let ty = match &v.fields {
            Fields::Unit => None,
            Fields::Unnamed(f) if f.unnamed.len() == 1 => Some(f.unnamed[0].ty.clone()),
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one",
                ))
            }
        };
        let own = syn::ext::IdentExt::unraw(&v.ident).to_string();
        let mut chars = own.chars();
        let lowered = match chars.next() {
            Some(c) => c.to_lowercase().chain(chars).collect(),
            None => own.clone(),
        };
        let tag = m.tag.unwrap_or(lowered);
        if variants.iter().any(|w| w.tag == tag) {
            return Err(syn::Error::new(v.ident.span(), format!("two variants read the element `{tag}`")));
        }
        variants.push(Variant { ident: v.ident.clone(), tag, ty });
    }
    if variants.is_empty() {
        return Err(syn::Error::new(name.span(), "an enum with no variants reads no element"));
    }

    let state_name = format_ident!("__ParsoReadXmlState_{}", name);
    let slot: Vec<Ident> = (0..variants.len()).map(|i| format_ident!("V{}", i)).collect();
    let tags: Vec<&String> = variants.iter().map(|v| &v.tag).collect();
    let state_variants = variants.iter().zip(&slot).map(|(v, s)| match &v.ty {
        Some(ty) => quote! { #s(<#ty as ::parso_xml::ReadXml>::State), },
        None => quote! { #s, },
    });
    let ns_const = ns_const(ns);
    let (ns_node, namespaced) = ns_walk(ns, variants.iter().filter_map(|v| v.ty.as_ref()));
    let heads: Vec<TokenStream2> = variants.iter().zip(&slot).map(|(v, s)| {
        let tag = &v.tag;
        match &v.ty {
            Some(ty) => quote! { #tag => Ok(#state_name::#s(<#ty as ::parso_xml::ReadXml>::head(head)?)), },
            None => quote! { #tag => Ok(#state_name::#s), },
        }
    }).collect();
    let bodies = variants.iter().zip(&slot).map(|(v, s)| {
        let (ident, tag) = (&v.ident, &v.tag);
        match &v.ty {
            Some(ty) => quote! {
                #state_name::#s(st) => Ok(#name::#ident(<#ty as ::parso_xml::ReadXml>::body(cur, st, closed)?)),
            },
            None => quote! {
                #state_name::#s => {
                    if !closed && cur.child(::core::option::Option::None, |_| Ok::<(), _>(()))?.is_some() {
                        return Err(cur.error_at_child(::parso_xml::ErrorKind::Type {
                            expected: ::std::borrow::Cow::Borrowed(concat!("an empty <", #tag, ">")),
                            found: ::std::borrow::Cow::Borrowed("one with a child"),
                        }));
                    }
                    Ok(#name::#ident)
                }
            },
        }
    });

    Ok(quote! {
        const _: () = {
            #ns_node
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub enum #state_name {
                #( #state_variants )*
            }

            impl ::parso_xml::ReadXml for #name {
                type State = #state_name;
                const TAGS: ::core::option::Option<&'static [&'static str]> =
                    ::core::option::Option::Some(&[ #( #tags ),* ]);
                #ns_const
                #namespaced
                fn head(
                    head: &::parso_xml::ElementHead<'_>,
                ) -> Result<#state_name, ::parso_xml::Error> {
                    match head.name {
                        #( #heads )*
                        // Routed here by its namespace, under a prefix.
                        _ => match head.local_name() {
                            #( #heads )*
                            _ => Err(head.error(concat!("no variant of ", stringify!(#name), " reads this element"))),
                        },
                    }
                }
                fn body<S: ::parso_xml::EventSource>(
                    cur: &mut ::parso_xml::Typed<S>,
                    state: #state_name,
                    closed: bool,
                ) -> Result<#name, ::parso_xml::Error> {
                    match state {
                        #( #bodies )*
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
        expand_input(&input).map(|t| t.to_string()).map_err(|e| e.to_string())
    }

    /// Each thing the derive won't read, by what it says.
    #[test]
    fn refusals_by_name() {
        let cases = [
            ("struct A(u8);", "ReadXml derives on structs with named fields"),
            ("struct A;", "ReadXml derives on structs with named fields"),
            ("union A { a: u8 }", "ReadXml derives on structs and enums"),
            ("struct A { #[xml(attr, text)] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[xml(text)] a: String, #[xml(text)] b: String }", "an element has one text, so one `#[xml(text)]` field"),
            ("struct A { #[xml(text)] #[parso(name = \"t\")] a: String }", "`#[xml(text)]` is the element's own text and has no name"),
            ("struct A { a: String, #[parso(name = \"a\")] b: Vec<String> }", "two fields read the child `a`"),
            ("struct A { #[parso(name(a))] a: String }", "`name` takes a string: `name = …`"),
            ("struct A { #[parso(flatten)] a: String }", "`flatten` is not read from XML: a field is named, an attribute or the text"),
            ("enum A {}", "an enum with no variants reads no element"),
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
    }
}
