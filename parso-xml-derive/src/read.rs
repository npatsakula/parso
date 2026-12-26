//! `#[derive(ReadXml)]`: a struct or an enum read from one element.
//!
//! The generated code is direct calls on the `Typed` cursor, with no
//! visitor between. Attributes are read in `head`, while the start tag's
//! event lives; children are read in `body`, taken **by name in whatever
//! order they come**, which is how real documents write them.
//!
//! On a struct's fields:
//!
//! * `#[attr]` — an attribute. `Option<T>` is one that may be missing.
//! * `#[text]` — the element's own text, CDATA included, parsed as the
//!   field's type. At most one.
//! * `Vec<T>` — every child of that name, wherever among the others it
//!   stands, in document order.
//! * `Option<T>` — a child that may be missing.
//! * anything else — one child, required. `Box<T>` is read as `T`, which
//!   is how a type holds itself: `Option<Box<Node>>`.
//! * `#[tag = "..."]` gives the attribute's or the element's name where
//!   the field's own isn't it.
//!
//! A child no field names is passed over, and so is an attribute none
//! does, unless the struct is `#[deny_unknown]`, spelled as `ReadJson`'s
//! is: then either is an error that names it. `xmlns` and `xmlns:…` are
//! let be under it, being declarations and not attributes of the element.
//! A child that comes twice for a field that isn't a `Vec` is an error,
//! and so is text in a struct with no `#[text]`.
//!
//! On an enum, each variant is one element name, the variant's with its
//! first letter lowered or its `#[tag]`: `Variant(T)` reads that element
//! as `T`, and a unit variant reads it empty. A field of an enum's type
//! takes every child any variant names, so `Vec<Shape>` is a run of
//! circles and paths in the order they stand.
//!
//! What crosses from `head` to `body` is a generated type in a `const _`
//! block (serde's hygiene pattern); paths are absolute `::parso_xml::`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Ident};

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    expand_input(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn expand_input(input: &DeriveInput) -> syn::Result<TokenStream2> {
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(f) => expand_struct(&input.ident, &f.named, deny_unknown(&input.attrs).is_some()),
            _ => Err(syn::Error::new(input.ident.span(), "ReadXml derives on structs with named fields")),
        },
        Data::Enum(e) => match deny_unknown(&input.attrs) {
            Some(a) => Err(syn::Error::new_spanned(
                a,
                "`#[deny_unknown]` goes on a struct; an enum already refuses an element none of its variants names",
            )),
            None => expand_enum(&input.ident, e),
        },
        Data::Union(_) => Err(syn::Error::new(input.ident.span(), "ReadXml derives on structs and enums")),
    }
}

/// What the attributes on a field or a variant say.
struct Marks {
    attr: bool,
    text: bool,
    tag: Option<String>,
}

fn marks(attrs: &[syn::Attribute]) -> syn::Result<Marks> {
    let mut m = Marks { attr: false, text: false, tag: None };
    for a in attrs {
        if a.path().is_ident("attr") {
            m.attr = true;
        } else if a.path().is_ident("text") {
            m.text = true;
        } else if a.path().is_ident("tag") {
            match &a.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    value: syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }),
                    ..
                }) => m.tag = Some(s.value()),
                _ => return Err(syn::Error::new_spanned(a, "expected #[tag = \"...\"]")),
            }
        }
        // Every other attribute belongs to someone else.
    }
    Ok(m)
}

/// `#[deny_unknown]` on the container, where it stands.
fn deny_unknown(attrs: &[syn::Attribute]) -> Option<&syn::Attribute> {
    attrs.iter().find(|a| a.path().is_ident("deny_unknown"))
}

/// `Wrapper<Inner>` for the named wrapper, as the field's type spells it.
fn inside<'t>(ty: &'t syn::Type, wrapper: &str) -> Option<&'t syn::Type> {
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
        let m = marks(&f.attrs)?;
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
                return Err(syn::Error::new(field.span(), "an element has one text, so one `#[text]` field"));
            }
            if m.tag.is_some() {
                return Err(syn::Error::new(field.span(), "`#[text]` is the element's own text and has no tag"));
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
        let index = match c.many {
            Many::All => quote! { ::core::option::Option::Some(#s.len()) },
            _ => quote! { ::core::option::Option::None },
        };
        quote! {
            if let ::core::option::Option::Some(tag) = ::parso_xml::__private::tag_of::<#ty>(head.name, #tag) {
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

    Ok(quote! {
        const _: () = {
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

fn expand_enum(name: &Ident, data: &syn::DataEnum) -> syn::Result<TokenStream2> {
    struct Variant {
        ident: Ident,
        tag: String,
        ty: Option<syn::Type>,
    }
    let mut variants: Vec<Variant> = Vec::new();
    for v in &data.variants {
        let m = marks(&v.attrs)?;
        if m.attr || m.text {
            return Err(syn::Error::new(v.ident.span(), "a variant is an element; `#[attr]` and `#[text]` go on a struct's fields"));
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
    let heads = variants.iter().zip(&slot).map(|(v, s)| {
        let tag = &v.tag;
        match &v.ty {
            Some(ty) => quote! { #tag => Ok(#state_name::#s(<#ty as ::parso_xml::ReadXml>::head(head)?)), },
            None => quote! { #tag => Ok(#state_name::#s), },
        }
    });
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
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub enum #state_name {
                #( #state_variants )*
            }

            impl ::parso_xml::ReadXml for #name {
                type State = #state_name;
                const TAGS: ::core::option::Option<&'static [&'static str]> =
                    ::core::option::Option::Some(&[ #( #tags ),* ]);
                fn head(
                    head: &::parso_xml::ElementHead<'_>,
                ) -> Result<#state_name, ::parso_xml::Error> {
                    match head.name {
                        #( #heads )*
                        _ => Err(head.error(concat!("no variant of ", stringify!(#name), " reads this element"))),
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
            ("struct A { #[attr] #[text] a: String }", "a field is an attribute or the text, not both"),
            ("struct A { #[text] a: String, #[text] b: String }", "an element has one text, so one `#[text]` field"),
            ("struct A { #[text] #[tag = \"t\"] a: String }", "`#[text]` is the element's own text and has no tag"),
            ("struct A { a: String, #[tag = \"a\"] b: Vec<String> }", "two fields read the child `a`"),
            ("struct A { #[tag(a)] a: String }", "expected #[tag = \"...\"]"),
            ("enum A {}", "an enum with no variants reads no element"),
            ("enum A { B { c: u8 } }", "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one"),
            ("enum A { B(u8, u8) }", "a variant reads one element: `Variant(T)` as `T`, or a unit variant as an empty one"),
            ("enum A { #[attr] B(u8) }", "a variant is an element; `#[attr]` and `#[text]` go on a struct's fields"),
            ("enum A { Bc(u8), #[tag = \"bc\"] D }", "two variants read the element `bc`"),
            (
                "#[deny_unknown] enum A { B }",
                "`#[deny_unknown]` goes on a struct; an enum already refuses an element none of its variants names",
            ),
        ];
        for (src, why) in cases {
            assert_eq!(expand(src).expect_err(src), why, "{src}");
        }
    }

    /// What is emitted: an attribute and a child that may be missing are read as such,
    /// a child is routed by `tag_of` under the field's tag, and an enum names its tags.
    #[test]
    fn emitted_shapes() {
        let s = expand("struct A { #[attr] a: Option<u8>, #[attr] b: u8, #[tag = \"x:c\"] c: Option<B>, d: Vec<B>, #[text] t: String }").unwrap();
        for part in [
            "a : head . optional (\"a\") ?",
            "b : head . require (\"b\") ?",
            ":: parso_xml :: __private :: tag_of :: < B > (head . name , \"x:c\")",
            ":: parso_xml :: __private :: tag_of :: < B > (head . name , \"d\")",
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
        let d = expand("#[deny_unknown] struct A { #[attr] a: Option<u8>, #[attr] #[tag = \"x:b\"] b: u8, c: B }").unwrap();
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
        let e = expand("enum E { LinearGradient(B), #[tag = \"true\"] True, Dict(B) }").unwrap();
        assert!(e.contains("Some (& [\"linearGradient\" , \"true\" , \"dict\"])"), "{e}");
    }
}
