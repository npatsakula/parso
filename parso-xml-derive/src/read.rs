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
//! block (serde's hygiene pattern); paths are absolute, `::parso_xml::`
//! or `::parso::xml::` through the facade (`KRATE`).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use crate::KRATE;
use quote::{format_ident, quote};
use parso_derive::model::{self, inside, Body, Fmt, OwnKey, Place, Shape, Value, Var};
use syn::{DeriveInput, Ident};

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    expand_input(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn expand_input(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let c = container(input)?;
    match &c.model.body {
        Body::Struct(Shape::Named(f)) => expand_struct(&input.ident, f, c.deny.is_some(), &c.ns),
        Body::Struct(_) => Err(syn::Error::new(input.ident.span(), "ReadXml derives on structs with named fields")),
        Body::Enum(vars) => match c.deny {
            Some(a) => Err(syn::Error::new(
                a,
                "`deny_unknown` goes on a struct; an enum already refuses an element none of its variants names",
            )),
            None => expand_enum(&c, vars),
        },
    }
}

/// The keys of `#[xml(...)]` that are XML's alone.
const OWN: &[OwnKey] = &[
    OwnKey { key: "attr", places: &[Place::Field], valued: false },
    OwnKey { key: "text", places: &[Place::Field], valued: false },
    OwnKey { key: "ns", places: &[Place::Container], valued: true },
];

/// The type as the model reads it for XML, with what its container says
/// beside: `deny_unknown`, where it is said, and the namespace its
/// element is in.
pub(crate) struct Container {
    pub(crate) model: model::Container,
    pub(crate) deny: Option<proc_macro2::Span>,
    pub(crate) ns: Option<String>,
}

pub(crate) fn container(input: &DeriveInput) -> syn::Result<Container> {
    let model = model::parse(input, Fmt::Xml, OWN)?;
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

#[derive(Clone, Copy, PartialEq)]
enum Many {
    One,
    Maybe,
    All,
}

fn expand_struct(name: &Ident, fields: &[model::Field], deny: bool, ns: &Option<String>) -> syn::Result<TokenStream2> {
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
        let field = f.ident.clone();
        match role(f, text.is_some())? {
            Role::Attr => {
                let inner = inside(&f.ty, "Option");
                heads.push(Head { field, ty: inner.unwrap_or(&f.ty).clone(), name: f.name.clone(), optional: inner.is_some() });
            }
            Role::Text => text = Some((field, f.ty.clone())),
            Role::Child => {
                let (ty, many) = match (inside(&f.ty, "Vec"), inside(&f.ty, "Option")) {
                    (Some(t), _) => (t, Many::All),
                    (_, Some(t)) => (t, Many::Maybe),
                    _ => (&f.ty, Many::One),
                };
                children.push(Child { field, ty: ty.clone(), tag: f.name.clone(), many });
            }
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
                    return Err(cur.error_at_child(#KRATE::ErrorKind::Unknown {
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
        quote! { #v(<#ty as #KRATE::ReadXml>::State, &'static str), }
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
            Some(_) => quote! { #KRATE::__private::tag_in::<#ty>(head, #tag, <#name as #KRATE::ReadXml>::NS) },
            None => quote! { #KRATE::__private::tag_in::<#ty>(head, #tag, ::core::option::Option::None) },
        };
        let index = match c.many {
            Many::All => quote! { ::core::option::Option::Some(#s.len()) },
            _ => quote! { ::core::option::Option::None },
        };
        quote! {
            if let ::core::option::Option::Some(tag) = #route.map_err(|e| (e, #tag, #index))? {
                return match <#ty as #KRATE::ReadXml>::head(head) {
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
                        return Err(cur.error_at_child(#KRATE::ErrorKind::Duplicate {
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
                        return Err(cur.error_in_element(#KRATE::ErrorKind::Missing {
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
                #f: match <#ty as #KRATE::HeadValue>::from_text(__text) {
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

            impl #KRATE::ReadXml for #name {
                type State = #state_name;
                #ns_const
                #namespaced
                fn head(
                    head: &#KRATE::ElementHead<'_>,
                ) -> Result<#state_name, #KRATE::Error> {
                    #head_check
                    Ok(#state_name { #( #head_reads )* })
                }
                fn body<S: #KRATE::EventSource>(
                    cur: &mut #KRATE::Typed<S>,
                    state: #state_name,
                    closed: bool,
                ) -> Result<#name, #KRATE::Error> {
                    #( #slots )*
                    #text_slot
                    if !closed {
                        while let ::core::option::Option::Some((pending, closed)) = cur.child(
                            #text_arg,
                            |head: &#KRATE::ElementHead<'_>| {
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
    let found = quote! { static __NS: #KRATE::__private::NsFound = #KRATE::__private::NsFound::new(); };
    let walks = types.iter().map(|ty| quote! { <#ty as #KRATE::ReadXml>::__ns_walk(walk) });
    let fns = quote! {
        #[inline]
        fn namespaced() -> bool {
            __NS.get(<Self as #KRATE::ReadXml>::__ns_walk)
        }
        fn __ns_walk(walk: &mut #KRATE::__private::NsWalk) -> bool {
            walk.enter(&__NS).unwrap_or_else(|| false #( || #walks )*)
        }
    };
    (found, fns)
}

fn expand_enum(c: &Container, vars: &[Var]) -> syn::Result<TokenStream2> {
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
        Some(ty) => quote! { #s(<#ty as #KRATE::ReadXml>::State), },
        None => quote! { #s, },
    });
    let ns_const = ns_const(ns);
    let (ns_node, namespaced) = ns_walk(ns, variants.iter().filter_map(|v| v.ty.as_ref()));
    let heads: Vec<TokenStream2> = variants.iter().zip(&slot).map(|(v, s)| {
        let tag = &v.tag;
        match &v.ty {
            Some(ty) => quote! { #tag => Ok(#state_name::#s(<#ty as #KRATE::ReadXml>::head(head)?)), },
            None => quote! { #tag => Ok(#state_name::#s), },
        }
    }).collect();
    let bodies = variants.iter().zip(&slot).map(|(v, s)| {
        let (ident, tag) = (&v.ident, &v.tag);
        match &v.ty {
            Some(ty) => quote! {
                #state_name::#s(st) => Ok(#name::#ident(<#ty as #KRATE::ReadXml>::body(cur, st, closed)?)),
            },
            None => quote! {
                #state_name::#s => {
                    if !closed && cur.child(::core::option::Option::None, |_| Ok::<(), _>(()))?.is_some() {
                        return Err(cur.error_at_child(#KRATE::ErrorKind::Type {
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

            impl #KRATE::ReadXml for #name {
                type State = #state_name;
                const TAGS: ::core::option::Option<&'static [&'static str]> =
                    ::core::option::Option::Some(&[ #( #tags ),* ]);
                #ns_const
                #namespaced
                fn head(
                    head: &#KRATE::ElementHead<'_>,
                ) -> Result<#state_name, #KRATE::Error> {
                    match head.name {
                        #( #heads )*
                        // Routed here by its namespace, under a prefix.
                        _ => match head.local_name() {
                            #( #heads )*
                            _ => Err(head.error(concat!("no variant of ", stringify!(#name), " reads this element"))),
                        },
                    }
                }
                fn body<S: #KRATE::EventSource>(
                    cur: &mut #KRATE::Typed<S>,
                    state: #state_name,
                    closed: bool,
                ) -> Result<#name, #KRATE::Error> {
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
            ("union A { a: u8 }", "a union is not derived: a struct or an enum is"),
            ("struct A { #[xml(attr, text)] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[xml(text)] a: String, #[xml(text)] b: String }", "an element has one text, so one `#[xml(text)]` field"),
            ("struct A { #[xml(text)] #[parso(name = \"t\")] a: String }", "`#[xml(text)]` is the element's own text and has no name"),
            ("struct A { a: String, #[parso(name = \"a\")] b: Vec<String> }", "two fields read the child `a`"),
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
