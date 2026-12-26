//! `#[derive(WriteJson)]` (docs/writejson.md) — the write twin of
//! the `ReadJson` lowering: the generated code emits text directly
//! into the output string (no serde dispatch, no AST), over the
//! shared helpers (`write_u64`, `write_f64`, `write_json_string` —
//! the same single sources the serde path rides). Everything is
//! derived from the field list and types; the grammar never appears
//! here.
//!
//! Attributes are `parso_derive::model`'s, shared with `ReadJson`: a
//! type deriving both reads one rename in both directions.
//!
//! **`None`**: a `None` field is written **absent**, which read takes
//! as `None` as it takes `null`, unless it is `keep_none`; `Option<T>` at value positions, in an
//! array or a map, writes `null` (the impl in parso-json), there being
//! no absence there.
//!
//! Enums: externally tagged, the four forms byte-identical to the
//! serde `Ser` — unit `"Unit"`, newtype `{"Circle":2.5}`, tuple
//! `{"Pair":[-1,"x"]}`, struct `{"Rect":{"w":3,"h":4}}` — every
//! name through the shared escaper. The field/object emitters are
//! factored (D1): structs and struct variants share them verbatim.
//! `#[parso(tag = "key")]` switches to the internally tagged form: the tag
//! pair first, then the fields (`{"type":"Rect","w":3,"h":4}`) —
//! the tag rides the same object body as one more leading field
//! block, so the braces and comma discipline stay in one place.

use crate::KRATE;
use parso_derive::model::{self, Body, Container, Field, Fmt, Shape as MShape, Tagging, Var};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{DeriveInput, Ident};

/// A field's value written, `access` a reference to it: by its `with`
/// module, or as its type is.
fn value_of(f: &Field, access: TokenStream2, ty: &syn::Type) -> TokenStream2 {
    match &f.with {
        Some(with) => quote! { #with::write(#access, out)?; },
        None => write_expr(access, ty),
    }
}

/// One pair of an object, whole: the comma it is owed, the key after
/// `__prefix`, and the value; a `None` left out unless `keep_none`, a
/// field `skip_if` says so of left out. A flattened field writes its
/// own pairs, a `rest` field the ones it kept.
fn field_block(f: &Field, access: TokenStream2) -> TokenStream2 {
    if f.skip {
        return quote! {};
    }
    if f.flatten {
        let prefix = &f.prefix;
        return quote! {
            #KRATE::__private::WriteFields::<#KRATE::Json>::write_fields(#access, out, &[__prefix, #prefix].concat())?;
            first = out.ends_with('{');
        };
    }
    if f.rest {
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
    if f.optional && !f.keep_none {
        let value = match &f.with {
            Some(_) => value_of(f, access.clone(), &f.ty),
            None => write_expr(quote! { v }, f.inner_ty.as_ref().expect("an Option's type")),
        };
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

/// The `{…}` body shared by structs and struct variants (D1): the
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
    for (k, f) in fields.iter().filter(|f| !f.skip).enumerate() {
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
    let written: Vec<&Field> = fields.iter().filter(|f| !f.skip).collect();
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
    // Tuples: `[a, b, …]` positionally (`val` is a reference
    // expression; each element is borrowed out of it).
    if let syn::Type::Tuple(tt) = ty {
        let mut parts: Vec<TokenStream2> = Vec::new();
        for (k, elem_ty) in tt.elems.iter().enumerate() {
            if k > 0 {
                parts.push(quote! { #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma); });
            }
            let ek = syn::Index::from(k);
            parts.push(write_expr(
                quote! { &((#val).#ek) },
                elem_ty,
            ));
        }
        let elems = quote! { #(#parts)* };
        return quote! {{
            #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::LBracket);
            #elems
            #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::RBracket);
        }};
    }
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
        "f32" | "f64" => quote! {{
            #KRATE::__private::write_f64(out, *#val as f64)?;
        }},
        "bool" => quote! {{
            out.push_str(if *#val { "true" } else { "false" });
        }},
        "String" | "Cow" => quote! {{
            #KRATE::__private::write_json_string(#val, out);
        }},
        "Option" => {
            let inner = match &seg.arguments {
                syn::PathArguments::AngleBracketed(args)
                    if args.args.len() == 1 =>
                {
                    match args.args.first() {
                        Some(syn::GenericArgument::Type(t)) => t,
                        _ => unreachable!("Option's argument"),
                    }
                }
                _ => unreachable!("Option with one argument"),
            };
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
            let inner = match &seg.arguments {
                syn::PathArguments::AngleBracketed(args)
                    if args.args.len() == 1 =>
                {
                    match args.args.first() {
                        Some(syn::GenericArgument::Type(t)) => t,
                        _ => unreachable!("Vec's argument"),
                    }
                }
                _ => unreachable!("Vec with one argument"),
            };
            let elem = write_expr(quote! { v }, inner);
            quote! {{
                out.reserve(
                    (#val).len()
                        .saturating_mul(#KRATE::__private::RECORD_HINT),
                );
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
        Ok(c) => c,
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
    let body = if let Some(into) = &c.into {
        quote! {
            let __v: #into = ::core::convert::Into::into(::core::clone::Clone::clone(self));
            #KRATE::Write::<#KRATE::Json>::write(&__v, out)?;
        }
    } else {
        match &c.body {
            Body::Struct(shape) => {
                let one = (c.transparent || matches!(shape, MShape::Tuple(f) if f.iter().filter(|f| !f.skip).count() == 1))
                    .then(|| c.only_field())
                    .flatten();
                match (one, shape) {
                    (Some(only), _) => value_of(only, by_self(only), &only.ty),
                    (None, MShape::Named(fields)) if c.array => array_body(fields, &by_self),
                    (None, MShape::Named(fields)) => {
                        let blocks: Vec<TokenStream2> = fields.iter().map(|f| field_block(f, by_self(f))).collect();
                        let count = fields.iter().filter(|f| !f.skip).map(|f| {
                            let a = by_self(f);
                            let n = if f.flatten {
                                quote! { #KRATE::__private::WriteFields::<#KRATE::Json>::count(#a) }
                            } else if f.rest {
                                quote! { (#a).len() }
                            } else if f.optional && !f.keep_none {
                                quote! { usize::from(::core::option::Option::is_some(#a)) }
                            } else {
                                quote! { 1usize }
                            };
                            match &f.skip_if {
                                Some(p) => quote! { if #p(#a) { 0usize } else { #n } },
                                None => n,
                            }
                        });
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
            Body::Enum(vars) => match &c.tagging {
                Tagging::Untagged => untagged_body(name, vars, &by_bind)?,
                Tagging::Internal(tag) => tagged_write_body(name, vars, tag, &by_bind),
                Tagging::External => enum_body(name, vars, &by_bind),
            },
        }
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
fn untagged_body(name: &Ident, vars: &[Var], by_bind: &dyn Fn(&Field) -> TokenStream2) -> Result<TokenStream2, syn::Error> {
    let mut arms = Vec::new();
    for v in vars {
        match &v.shape {
            MShape::Tuple(f) if f.len() == 1 => {
                let (vident, pat) = (&v.ident, bind(v));
                let code = value_of(&f[0], by_bind(&f[0]), &f[0].ty);
                arms.push(quote! { #name::#vident #pat => { #code } });
            }
            _ => {
                return Err(syn::Error::new(
                    v.ident.span(),
                    "an untagged enum's variants each hold one value, `V(T)`: the value is all that is written",
                ));
            }
        }
    }
    Ok(quote! {
        match self {
            #( #arms )*
        }
    })
}

/// The internally tagged write (`tag = "key"`): the tag pair first,
/// then the variant's fields — the tag is one more LEADING field
/// block, so the braces, the `first` flag, and the comma discipline
/// all stay in `object_body`.
fn tagged_write_body(name: &Ident, vars: &[Var], tag: &str, by_bind: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let arms = vars.iter().map(|v| {
        let (vident, vname, pat) = (&v.ident, &v.name, bind(v));
        let tag_block = quote! {{
            if !first {
                #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Comma);
            }
            first = false;
            #KRATE::__private::write_json_string(#tag, out);
            #KRATE::spell!(out, #KRATE::__private::json_grammar::spelling::Colon);
            #KRATE::__private::write_json_string(#vname, out);
        }};
        let mut blocks = vec![tag_block];
        blocks.extend(v.shape.fields().iter().map(|f| field_block(f, by_bind(f))));
        let inner = object_body(blocks);
        quote! { #name::#vident #pat => { #inner } }
    });
    quote! {
        match self {
            #( #arms )*
        }
    }
}

/// The externally tagged four-form `match` (D1: struct variants ride
/// the shared object_body).
fn enum_body(name: &Ident, vars: &[Var], by_bind: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let arms = vars.iter().map(|v| {
        let (vname, vident, pat) = (&v.name, &v.ident, bind(v));
        let path = quote! { #name::#vident };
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
        }
    }
}
