//! `#[derive(WriteJson)]`, how it is emitted: text pushed straight into
//! the output string over the shared helpers (`write_u64`, `write_f64`,
//! `write_json_string`), with no serde dispatch and no tree. What it
//! writes is in `docs/derive.md`.
//!
//! Structs and struct variants share one object body. Under
//! `tag = "key"` the tag pair is one more leading field block of that
//! body, so the braces and commas are written in one place.

use crate::KRATE;
use parso_derive::model::{self, Body, Container, Field, Fmt, Shape as MShape, Tagging, Var};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{DeriveInput, Ident};

/// A field's value written, `access` a reference to it: by its `with`
/// module, or as its type is.
fn value_of(f: &Field, access: TokenStream2, ty: &syn::Type) -> TokenStream2 {
    match custom_write(f, &quote! { __v }) {
        // What the `Option` holds is written so.
        Some(one) if f.optional() => quote! {
            match #access {
                ::core::option::Option::Some(__v) => { #one }
                ::core::option::Option::None => #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Null),
            }
        },
        Some(_) => custom_write(f, &access).expect("one"),
        None => write_expr(access, ty),
    }
}

/// `v`, a reference, written by the field's `with` module or as the type
/// it is `into`, where it says one.
fn custom_write(f: &Field, v: &TokenStream2) -> Option<TokenStream2> {
    Some(match (&f.with, &f.into) {
        (Some(with), _) => quote! { #with::write(#v, out)?; },
        (None, Some(into)) => write_expr(quote! { &::core::convert::Into::<#into>::into(::core::clone::Clone::clone(#v)) }, into),
        (None, None) => return None,
    })
}

/// One pair of an object, whole: the comma it is owed, the key after
/// `__prefix`, and the value; a `None` left out unless `keep_none`, a
/// field `skip_if` says so of left out. A flattened field writes its
/// own pairs, a `rest` field the ones it kept.
fn field_block(f: &Field, access: TokenStream2) -> TokenStream2 {
    if f.skip() {
        return quote! {};
    }
    if let Some(prefix) = f.flatten() {
        return quote! {
            #KRATE::__private::WriteFields::<#KRATE::Json>::write_fields(#access, out, &[__prefix, #prefix].concat())?;
            first = out.ends_with('{');
        };
    }
    if f.rest() {
        return quote! {
            for (_, __raw) in (#access).iter() {
                #KRATE::__private::write_raw(out, __raw);
            }
            first = out.ends_with('{');
        };
    }
    let name = &f.name;
    let pair = |value: TokenStream2| {
        quote! {
            if !first {
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma);
            }
            first = false;
            if __prefix.is_empty() {
                #KRATE::__private::write_json_string(#name, out);
            } else {
                #KRATE::__private::write_json_string(&[__prefix, #name].concat(), out);
            }
            #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Colon);
            #value
        }
    };
    let guarded = |inner: TokenStream2| match &f.skip_if {
        Some(p) => quote! { if !#p(#access) { #inner } },
        None => inner,
    };
    if f.optional() && !f.keep_none {
        let value = custom_write(f, &quote! { v }).unwrap_or_else(|| write_expr(quote! { v }, f.inner_ty.as_ref().expect("an Option's type")));
        let p = pair(value);
        return guarded(quote! {{
            if let ::core::option::Option::Some(v) = #access {
                #p
            }
        }});
    }
    let p = pair(value_of(f, access.clone(), &f.ty));
    guarded(quote! {{ #p }})
}

/// The `{…}` body shared by structs and struct variants: the
/// `{}` fast path, the `first` flag, and the self-contained field
/// blocks.
fn object_body(blocks: Vec<TokenStream2>) -> TokenStream2 {
    let blocks: Vec<TokenStream2> = blocks.into_iter().filter(|b| !b.is_empty()).collect();
    if blocks.is_empty() {
        return quote! { #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBrace); #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBrace); };
    }
    quote! {
        let mut first = true;
        let __prefix = "";
        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBrace);
        #(#blocks)*
        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBrace);
    }
}

/// Values by place, `[a, b, …]`: the fields not skipped.
fn array_body(fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let mut parts: Vec<TokenStream2> = Vec::new();
    for (k, f) in fields.iter().filter(|f| !f.skip()).enumerate() {
        if k > 0 {
            parts.push(quote! { #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma); });
        }
        parts.push(value_of(f, access(f), &f.ty));
    }
    quote! {
        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBracket);
        #(#parts)*
        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBracket);
    }
}

/// What a tuple struct or a variant holds: one value, or an array.
fn tuple_body(fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let written: Vec<&Field> = fields.iter().filter(|f| !f.skip()).collect();
    match written.as_slice() {
        [one] => value_of(one, access(one), &one.ty),
        _ => array_body(fields, access),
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
                #KRATE::Write::<#KRATE::Json>::write(&(#val), out)?;
            };
        }
    };
    let seg = path.path.segments.last().expect("non-empty path").clone();
    let id = seg.ident.to_string();
    // `val` is always a REFERENCE expression (a field place
    // borrowed, or a pattern binding from `&Option`/`&Vec`
    // iteration) — the arms deref what they need.
    match id.as_str() {
        "u8" | "u16" | "u32" | "u64" | "usize" => quote! {{
            #KRATE::__private::write_u64(out, *#val as u64);
        }},
        "i8" | "i16" | "i32" | "i64" | "isize" => quote! {{
            #KRATE::__private::write_i64(out, *#val as i64);
        }},
        "f32" => quote! {{
            #KRATE::__private::write_f32(out, *#val)?;
        }},
        "f64" => quote! {{
            #KRATE::__private::write_f64(out, *#val)?;
        }},
        "bool" => quote! {{
            out.push_str(if *#val { "true" } else { "false" });
        }},
        "String" | "Cow" => quote! {{
            #KRATE::__private::write_json_string(#val, out);
        }},
        "Option" => {
            let inner = model::inside(ty, "Option").expect("one argument");
            let some = write_expr(quote! { v }, inner);
            quote! {{
                match #val {
                    ::core::option::Option::Some(v) => { #some }
                    ::core::option::Option::None => {
                        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Null);
                    }
                }
            }}
        }
        "Vec" => {
            let inner = model::inside(ty, "Vec").expect("one argument");
            let elem = write_expr(quote! { v }, inner);
            quote! {{
                out.reserve(#KRATE::__private::room(&(#val)[..]));
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBracket);
                let mut first = true;
                for v in #val {
                    if !first {
                        #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma);
                    }
                    first = false;
                    #elem
                }
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBracket);
            }}
        }
        _ => quote! {{
            #KRATE::Write::<#KRATE::Json>::write(&(#val), out)?;
        }},
    }
}

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let c = match model::parse(&input, Fmt::Json, &[]) {
        Ok(c) => c.directed(false),
        Err(e) => return e.to_compile_error().into(),
    };
    expand_container(&c).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn expand_container(c: &Container) -> syn::Result<TokenStream2> {
    let name = &c.ident;
    let (impl_generics, ty_generics, _) = c.input.generics.split_for_impl();
    let write_trait = quote! { #KRATE::Write<#KRATE::Json> };
    let where_clause = model::where_clause(c, |_| write_trait.clone());
    let by_self = |f: &Field| {
        let m = &f.member;
        quote! { &self.#m }
    };
    let by_bind = |f: &Field| {
        let id = &f.ident;
        quote! { #id }
    };
    let mut fields_impl = quote! {};
    let body = if let Some(repr) = model::repr_write(c, &quote! { #KRATE::Write::<#KRATE::Json>::write }, &quote! { #KRATE::Error }) {
        repr
    } else if let Some(into) = &c.into {
        quote! {
            let __v: #into = ::core::convert::Into::into(::core::clone::Clone::clone(self));
            #KRATE::Write::<#KRATE::Json>::write(&__v, out)?;
        }
    } else {
        match &c.body {
            Body::Struct(shape) => {
                let one = c.newtype();
                match (one, shape) {
                    (Some(only), _) => value_of(only, by_self(only), &only.ty),
                    (None, MShape::Named(fields)) if c.array.is_some() => array_body(fields, &by_self),
                    (None, MShape::Named(fields)) => {
                        let blocks: Vec<TokenStream2> = fields.iter().map(|f| field_block(f, by_self(f))).collect();
                        let count = fields.iter().filter(|f| !f.skip()).map(|f| field_count(f, by_self(f)));
                        fields_impl = quote! {
                            impl #impl_generics #KRATE::__private::WriteFields<#KRATE::Json> for #name #ty_generics #where_clause {
                                fn count(&self) -> usize {
                                    0usize #(+ #count)*
                                }
                                #[allow(unused_variables, unused_assignments, clippy::all)]
                                fn write_fields(&self, out: &mut ::std::string::String, __prefix: &str) -> ::core::result::Result<(), #KRATE::Error> {
                                    let mut first = out.ends_with('{');
                                    #(#blocks)*
                                    ::core::result::Result::Ok(())
                                }
                            }
                        };
                        object_body(fields.iter().map(|f| field_block(f, by_self(f))).collect())
                    }
                    (None, MShape::Tuple(fields)) => array_body(fields, &by_self),
                    (None, MShape::Unit) => quote! { #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Null); },
                }
            }
            Body::Enum(vars) => {
                let skipped = c.skipped_arms(&quote! { #KRATE::Error });
                match &c.tagging {
                    Tagging::Untagged => untagged_body(name, vars, &by_bind, &skipped)?,
                    Tagging::Internal(tag) => {
                        fields_impl = tagged_write_fields(c, vars, tag, &by_bind, &skipped);
                        tagged_write_body(name, vars, tag, &by_bind, &skipped)
                    }
                    Tagging::Adjacent(tag, content) => adjacent_write_body(name, vars, tag, content, &by_bind, &skipped),
                    Tagging::External => enum_body(name, vars, &by_bind, &skipped),
                }
            }
        }
    };
    // A type that holds itself is written a level deeper, as deep as
    // the reader reads: built deeper by hand it is refused, not the
    // stack's end. Any other pays nothing.
    let body = match c.holds_itself() {
        true => quote! {
            #KRATE::__private::nest::deeper(<#KRATE::Json as #KRATE::Format>::LIMITS.depth, || {
                #body
                ::core::result::Result::Ok(())
            })?;
        },
        false => body,
    };
    Ok(quote! {
        const _: () = {
            impl #impl_generics #write_trait for #name #ty_generics #where_clause {
                #[allow(unused_variables, unused_assignments, clippy::all)]
                fn write(
                    &self,
                    out: &mut ::std::string::String,
                ) -> ::core::result::Result<(), #KRATE::Error> {
                    #body
                    ::core::result::Result::Ok(())
                }
            }
            #fields_impl
        };
    })
}

/// The pattern binding a variant's fields by reference.
fn bind(v: &Var) -> TokenStream2 {
    let binds = v.shape.fields().iter().map(|f| {
        let (member, ident) = (&f.member, &f.ident);
        match member {
            syn::Member::Named(_) => quote! { #ident },
            syn::Member::Unnamed(_) => quote! { #member: #ident },
        }
    });
    quote! { { #(#binds),* } }
}

/// The untagged write: the payload alone, no tag (the read side's
/// mirror — a format property, json's self-delimiting values).
fn untagged_body(name: &Ident, vars: &[Var], by_bind: &dyn Fn(&Field) -> TokenStream2, skipped: &TokenStream2) -> Result<TokenStream2, syn::Error> {
    let arms = vars.iter().map(|v| {
        let (vident, pat) = (&v.ident, bind(v));
        let code = match &v.shape {
            MShape::Tuple(f) if f.len() == 1 => value_of(&f[0], by_bind(&f[0]), &f[0].ty),
            MShape::Unit => quote! { #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Null); },
            MShape::Tuple(f) => tuple_body(f, by_bind),
            MShape::Named(f) => object_body(f.iter().map(|f| field_block(f, by_bind(f))).collect()),
        };
        quote! { #name::#vident #pat => { #code } }
    });
    Ok(quote! {
        match self {
            #( #arms )*
            #skipped
        }
    })
}

/// The internally tagged write (`tag = "key"`): the tag pair first,
/// then the variant's fields — the tag is one more LEADING field
/// block, so the braces, the `first` flag, and the comma discipline
/// all stay in `object_body`.
fn tagged_write_body(name: &Ident, vars: &[Var], tag: &str, by_bind: &dyn Fn(&Field) -> TokenStream2, skipped: &TokenStream2) -> TokenStream2 {
    let arms = vars.iter().map(|v| {
        let (vident, pat) = (&v.ident, bind(v));
        let (vname, pat) = match Container::holds_name(v) {
            true => (quote! { ::core::convert::AsRef::<str>::as_ref(__n) }, quote! { (__n) }),
            false => {
                let vname = &v.name;
                (quote! { #vname }, pat)
            }
        };
        let named = tag_value(v, &vname);
        let tag_block = quote! {{
            if !first {
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma);
            }
            first = false;
            #KRATE::__private::write_json_string(#tag, out);
            #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Colon);
            #named
        }};
        let mut blocks = vec![tag_block];
        if !Container::holds_name(v) {
            blocks.extend(v.shape.fields().iter().map(|f| field_block(f, by_bind(f))));
        }
        let inner = object_body(blocks);
        quote! { #name::#vident #pat => { #inner } }
    });
    quote! {
        match self {
            #( #arms )*
            #skipped
        }
    }
}

/// The externally tagged four-form `match`; struct variants use the
/// shared `object_body`.
/// How many pairs a field writes into its struct's object.
fn field_count(f: &Field, a: TokenStream2) -> TokenStream2 {
    let n = if f.flatten().is_some() {
        quote! { #KRATE::__private::WriteFields::<#KRATE::Json>::count(#a) }
    } else if f.rest() {
        quote! { (#a).len() }
    } else if f.optional() && !f.keep_none {
        quote! { usize::from(::core::option::Option::is_some(#a)) }
    } else {
        quote! { 1usize }
    };
    match &f.skip_if {
        Some(p) => quote! { if #p(#a) { 0usize } else { #n } },
        None => n,
    }
}

/// `WriteFields` for an enum with `tag`, flattened into a struct: the
/// tag pair, its key after the prefix, then the variant's fields.
fn tagged_write_fields(c: &Container, vars: &[Var], tag: &str, by_bind: &dyn Fn(&Field) -> TokenStream2, skipped: &TokenStream2) -> TokenStream2 {
    let name = &c.ident;
    let (impl_generics, ty_generics, _) = c.input.generics.split_for_impl();
    let where_clause = model::where_clause(c, |_| quote! { #KRATE::Write<#KRATE::Json> });
    let (mut counts, mut writes) = (Vec::new(), Vec::new());
    for v in vars {
        let vident = &v.ident;
        let (pat, text, fields) = match Container::holds_name(v) {
            true => (quote! { (__n) }, quote! { ::core::convert::AsRef::<str>::as_ref(__n) }, &[][..]),
            false => {
                let vname = &v.name;
                (bind(v), quote! { #vname }, v.shape.fields())
            }
        };
        let named = tag_value(v, &text);
        let count = fields.iter().filter(|f| !f.skip()).map(|f| field_count(f, by_bind(f)));
        counts.push(quote! { #name::#vident #pat => 1usize #(+ #count)*, });
        let blocks = fields.iter().map(|f| field_block(f, by_bind(f)));
        writes.push(quote! {
            #name::#vident #pat => {
                if !first {
                    #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma);
                }
                first = false;
                #KRATE::__private::write_json_string(&[__prefix, #tag].concat(), out);
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Colon);
                #named
                #(#blocks)*
            }
        });
    }
    let skipped_count = match c.skipped.is_empty() {
        true => quote! {},
        false => quote! { _ => 0usize, },
    };
    quote! {
        impl #impl_generics #KRATE::__private::WriteFields<#KRATE::Json> for #name #ty_generics #where_clause {
            #[allow(unused_variables)]
            fn count(&self) -> usize {
                match self { #(#counts)* #skipped_count }
            }
            #[allow(unused_variables, unused_assignments, clippy::all)]
            fn write_fields(&self, out: &mut ::std::string::String, __prefix: &str) -> ::core::result::Result<(), #KRATE::Error> {
                let mut first = out.ends_with('{');
                match self {
                    #(#writes)*
                    #skipped
                }
                ::core::result::Result::Ok(())
            }
        }
    }
}

/// A variant's tag: its `index` as a number where it has one, else its
/// name (`text`) as a string.
fn tag_value(v: &Var, text: &TokenStream2) -> TokenStream2 {
    match v.index {
        Some(i) => {
            let digits = i.to_string();
            quote! { out.push_str(#digits); }
        }
        None => quote! { #KRATE::__private::write_json_string(#text, out); },
    }
}

/// `tag = "t", content = "c"`: `{"t": name, "c": what it holds}`, a
/// unit variant's the tag alone.
fn adjacent_write_body(name: &Ident, vars: &[Var], tag: &str, content: &str, by_bind: &dyn Fn(&Field) -> TokenStream2, skipped: &TokenStream2) -> TokenStream2 {
    let sp = quote! { #KRATE::__private::json_grammar::spelling };
    let arms = vars.iter().map(|v| {
        let (vident, vname) = (&v.ident, &v.name);
        let (pat, named) = match Container::holds_name(v) {
            true => (quote! { (__n) }, quote! { ::core::convert::AsRef::<str>::as_ref(__n) }),
            false => (bind(v), quote! { #vname }),
        };
        let named = tag_value(v, &named);
        let held = match &v.shape {
            _ if Container::holds_name(v) => quote! {},
            MShape::Unit => quote! {},
            MShape::Tuple(fields) => {
                let inner = tuple_body(fields, by_bind);
                quote! {
                    #KRATE::spell!(out, #sp::Comma);
                    #KRATE::__private::write_json_string(#content, out);
                    #KRATE::spell!(out, #sp::Colon);
                    #inner
                }
            }
            MShape::Named(fields) => {
                let inner = object_body(fields.iter().map(|f| field_block(f, by_bind(f))).collect());
                quote! {
                    #KRATE::spell!(out, #sp::Comma);
                    #KRATE::__private::write_json_string(#content, out);
                    #KRATE::spell!(out, #sp::Colon);
                    #inner
                }
            }
        };
        quote! {
            #name::#vident #pat => {
                #KRATE::spell!(out, #sp::LBrace);
                #KRATE::__private::write_json_string(#tag, out);
                #KRATE::spell!(out, #sp::Colon);
                #named
                #held
                #KRATE::spell!(out, #sp::RBrace);
            }
        }
    });
    quote! {
        match self {
            #(#arms)*
            #skipped
        }
    }
}

fn enum_body(name: &Ident, vars: &[Var], by_bind: &dyn Fn(&Field) -> TokenStream2, skipped: &TokenStream2) -> TokenStream2 {
    let arms = vars.iter().map(|v| {
        let (vname, vident, pat) = (&v.name, &v.ident, bind(v));
        let path = quote! { #name::#vident };
        if Container::holds_name(v) {
            return quote! {
                #path(__n) => #KRATE::__private::write_json_string(::core::convert::AsRef::<str>::as_ref(__n), out),
            };
        }
        let inner = match &v.shape {
            MShape::Unit => {
                return quote! {
                    #path #pat => {
                        #KRATE::__private::write_json_string(#vname, out);
                    }
                };
            }
            MShape::Tuple(fields) => tuple_body(fields, by_bind),
            MShape::Named(fields) => object_body(fields.iter().map(|f| field_block(f, by_bind(f))).collect()),
        };
        quote! {
            #path #pat => {
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBrace);
                #KRATE::__private::write_json_string(#vname, out);
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Colon);
                #inner
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBrace);
            }
        }
    });
    quote! {
        match self {
            #(#arms)*
            #skipped
        }
    }
}
