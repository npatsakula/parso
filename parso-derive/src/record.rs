//! A derive for a format whose structs are maps or arrays: what
//! `#[derive(ReadMsgpack)]` and `#[derive(ReadCbor)]` are, and their
//! `Write` twins.
//!
//! A struct is written as a map from its fields' names to their values,
//! or under `#[array]` on the type as an array of the values in order;
//! it is read from either. An absent field is its `#[default]`, `None`
//! for an `Option`, and otherwise an error; a key no field has is
//! skipped, or under `#[deny_unknown]` refused.
//!
//! An enum is written as `serde` writes one: a variant of no fields as
//! its name, any other as a map of one pair, the name and what it
//! holds: the value of a newtype, an array for a tuple, and a struct
//! variant as a struct is.
//!
//! Nothing here knows a format. What is emitted calls the crate that
//! [`Format`] names, which is to have, `Marker` being its type that is
//! the format, `parso_core::format::Format` with `Reader<'i> = Reader<'i>`,
//! `Error = Error` and `WriteError = Error`, and `Read` and `Write`
//! `parso_core::format`'s re-exported:
//!
//! ```text
//! krate::{Format, Key, Read, Write, Marker, Error, Reader, Record}
//! Error::{missing, duplicate, unknown_among, mismatch, in_field}   // parso_core::error::Error
//! Record::{Map, Array}
//! Reader::pos(&self) -> usize
//! Reader::value<T: Read<'i, Marker>>(&mut self) -> Result<T, Error>
//! Reader::skip_value(&mut self) -> Result<(), Error>
//! Reader::begin_record(&mut self) -> Result<(Record, Items), Error>
//! Reader::more(&mut self, items: &mut Items) -> Result<bool, Error>
//! Reader::key(&mut self) -> Result<Key<'i>, Error>   // Key::Other taken whole
//! Reader::begin_array_of(&mut self, len: usize) -> Result<(), Error>
//! Reader::end_array_of(&mut self, len: usize) -> Result<(), Error>
//! Reader::begin_variant(&mut self) -> Result<(&'i str, bool), Error>
//! Reader::end_variant(&mut self, held: bool) -> Result<(), Error>
//! krate::grammar::put::{map, array}(out: &mut Out, len: usize) -> Result<(), Error>
//! krate::grammar::put::str(out: &mut Out, text: &str) -> Result<(), Error>
//! ```
//!
//! `Out` is the format's `Writer`, a `Vec<u8>` or a type of its own.
//!
//! `Items` is the format's own, a count or whatever else says when a
//! container is read: `more` takes one item's place and says whether
//! there was one, and goes on saying `false` once there was none.
//!
//! The two `end_` words are said after the `len` values of a tuple and
//! after what a variant holds, `held` being what `begin_variant` said.
//! A format whose containers say a count has nothing to do in them; one
//! whose containers are closed by bytes of their own takes those there.

use crate::model::{

    echoed_params, has_deny_unknown, is_untagged, parse_fields, parse_tag, parse_variant,
    trait_lifetime, Field, Var, VarKind,
};
use crate::names::parse_rename_all;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use std::collections::BTreeSet;
use syn::{Data, DeriveInput, Fields, Ident};

/// The format a derive is for.
pub struct Format {
    /// Its crate, as emitted code names it: `::parso_msgpack`.
    pub krate: TokenStream2,
    /// Its name: the type in that crate that is the format,
    /// `parso_core::format::Format`, as `Msgpack`; and the derives' after
    /// `Read` and `Write`, `ReadMsgpack` and `WriteMsgpack`.
    pub name: &'static str,
}

impl Format {
    /// The type that is the format: `::parso_msgpack::Msgpack`.
    fn marker(&self) -> TokenStream2 {
        let (krate, name) = (&self.krate, Ident::new(self.name, proc_macro2::Span::call_site()));
        quote! { #krate::#name }
    }

    /// `Read<'life, Marker>`.
    fn read(&self, life: &TokenStream2) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Read<#life, #marker> }
    }

    /// `Write<Marker>`.
    fn write(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Write<#marker> }
    }

    /// `Write::<Marker>::write`, the call of a field's writer.
    fn write_fn(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Write::<#marker>::write }
    }

    /// What a value is written into, the format's `Writer`.
    fn out(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { <#marker as #krate::Format>::Writer }
    }

    /// A derive's name, `ReadMsgpack`, for its messages.
    fn derive(&self, which: &str) -> String {
        format!("{which}{}", self.name)
    }
}

/// `#[derive(Read…)]` of `format` whole: [`expand_read`], and where it
/// refuses the type, [`read_stand_in`] beside the error.
pub fn derive_read(input: TokenStream2, format: &Format) -> TokenStream2 {
    crate::with_stand_in(input, |input| expand_read(input, format), |input| read_stand_in(input, format))
}

/// `#[derive(Write…)]` of `format` whole, as [`derive_read`].
pub fn derive_write(input: TokenStream2, format: &Format) -> TokenStream2 {
    crate::with_stand_in(input, |input| expand_write(input, format), |input| write_stand_in(input, format))
}

/// What both derives read off the type.
enum Model {
    Struct(Vec<Field>),
    Enum(Vec<Var>),
}

struct Parsed {
    input: DeriveInput,
    model: Model,
    /// `#[array]`: fields are written by position.
    array: bool,
    deny_unknown: bool,
}

fn parse(input: TokenStream2, derive: &str) -> Result<Parsed, syn::Error> {
    model(syn::parse2(input)?, derive)
}

fn model(input: DeriveInput, derive: &str) -> Result<Parsed, syn::Error> {
    let attrs = &input.attrs;
    if is_untagged(attrs) || parse_tag(attrs)?.is_some() {
        return Err(syn::Error::new(
            input.ident.span(),
            format!(
                "{derive} writes an enum one way, a variant's name and then what it holds: \
                 `#[untagged]` and `#[tag]` are the JSON derives'"
            ),
        ));
    }
    let case = parse_rename_all(attrs)?;
    let model = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(named) => {
                let fields = parse_fields(named, case)?;
                distinct("field", &input.ident, fields.iter().flat_map(read_names))?;
                Model::Struct(fields)
            }
            _ => {
                return Err(syn::Error::new(
                    input.ident.span(),
                    format!("{derive} derives on structs with named fields or enums"),
                ));
            }
        },
        Data::Enum(e) => {
            let vars: Vec<Var> =
                e.variants.iter().map(|v| parse_variant(v, case)).collect::<Result<_, _>>()?;
            distinct("variant", &input.ident, vars.iter().map(|v| (&v.ident, v.name.as_str())))?;
            for v in &vars {
                if let VarKind::Struct(fields) = &v.kind {
                    distinct("field", &v.ident, fields.iter().flat_map(read_names))?;
                }
            }
            Model::Enum(vars)
        }
        Data::Union(_) => {
            return Err(syn::Error::new(
                input.ident.span(),
                format!("{derive} derives on structs or enums"),
            ));
        }
    };
    let array = attrs.iter().any(|a| a.path().is_ident("array"));
    let deny_unknown = has_deny_unknown(attrs);
    Ok(Parsed { input, model, array, deny_unknown })
}

/// Every name a field is read by, with the field to point an error at.
fn read_names(f: &Field) -> impl Iterator<Item = (&Ident, &str)> {
    std::iter::once(f.name.as_str()).chain(f.aliases.iter().map(String::as_str)).map(|n| (&f.ident, n))
}

/// Two fields or two variants of one name could not both be read.
fn distinct<'a>(
    what: &str,
    of: &Ident,
    names: impl Iterator<Item = (&'a Ident, &'a str)>,
) -> Result<(), syn::Error> {
    let mut seen = BTreeSet::new();
    for (ident, name) in names {
        if !seen.insert(name) {
            return Err(syn::Error::new(
                ident.span(),
                format!("`{of}` has two {what}s named `{name}`"),
            ));
        }
    }
    Ok(())
}

// ---- read -------------------------------------------------------------

/// An expression that reads the fields of `path`, a struct or a struct
/// variant, from a map by name or an array by position, and is the value.
fn read_record(krate: &TokenStream2, path: TokenStream2, shown: &str, fields: &[Field], deny_unknown: bool) -> TokenStream2 {
    let slots: Vec<Ident> = (0..fields.len()).map(|i| format_ident!("__f{i}")).collect();
    let tys = fields.iter().map(|f| &f.ty);
    let by_name = fields.iter().zip(&slots).map(|(f, slot)| {
        let names = std::iter::once(&f.name)
            .chain(&f.aliases)
            .map(|name| proc_macro2::Literal::byte_string(name.as_bytes()));
        let name = &f.name;
        quote! {
            #krate::Key::Text(#(#names)|*) => {
                if #slot.is_some() {
                    return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #name));
                }
                #slot = ::core::option::Option::Some(cur.value().map_err(|e| e.in_field(#name))?);
            }
        }
    });
    let unknown = if deny_unknown {
        let names = fields.iter().map(|f| &f.name);
        quote! {
            #krate::Key::Text(__other) => return ::core::result::Result::Err(
                #krate::Error::unknown_among(
                    __key_at,
                    "field",
                    &::std::string::String::from_utf8_lossy(__other),
                    &[#(#names),*],
                ),
            ),
            #krate::Key::Other => {
                return ::core::result::Result::Err(#krate::Error::mismatch(__key_at, "a field's name", "a key that is not text"));
            }
        }
    } else {
        // A key of another kind is taken whole already, its value not.
        quote! { _ => cur.skip_value()?, }
    };
    let by_place = fields.iter().zip(&slots).map(|(f, slot)| {
        let name = &f.name;
        quote! {
            if cur.more(&mut __items)? {
                #slot = ::core::option::Option::Some(cur.value().map_err(|e| e.in_field(#name))?);
            }
        }
    });
    let longer = if deny_unknown {
        let wanted = format!("an array of {} for `{shown}`", fields.len());
        quote! {
            let __end = cur.pos();
            if cur.more(&mut __items)? {
                return ::core::result::Result::Err(#krate::Error::mismatch(__end, #wanted, "a longer one"));
            }
        }
    } else {
        quote! {
            while cur.more(&mut __items)? {
                cur.skip_value()?;
            }
        }
    };
    let built = fields.iter().zip(&slots).map(|(f, slot)| {
        let ident = &f.ident;
        let absent = match (f.optional, &f.default) {
            (true, _) => quote! { ::core::option::Option::None },
            (false, Some(path)) => quote! { #path::default() },
            (false, None) => {
                let name = &f.name;
                quote! {
                    return ::core::result::Result::Err(#krate::Error::missing(__at, #name))
                }
            }
        };
        quote! {
            #ident: match #slot {
                ::core::option::Option::Some(__v) => __v,
                ::core::option::Option::None => #absent,
            }
        }
    });
    quote! {{
        let __at = cur.pos();
        #( let mut #slots: ::core::option::Option<#tys> = ::core::option::Option::None; )*
        match cur.begin_record()? {
            (#krate::Record::Map, mut __items) => {
                while cur.more(&mut __items)? {
                    let __key_at = cur.pos();
                    match cur.key()? {
                        #(#by_name)*
                        #unknown
                    }
                }
            }
            (#krate::Record::Array, mut __items) => {
                #(#by_place)*
                #longer
            }
        }
        #path { #(#built),* }
    }}
}

fn read_enum(krate: &TokenStream2, name: &Ident, vars: &[Var], deny_unknown: bool) -> TokenStream2 {
    let arms = vars.iter().map(|v| {
        let (vident, vname) = (&v.ident, &v.name);
        let shown = format!("{name}::{vident}");
        let holds = !matches!(v.kind, VarKind::Unit);
        let (wanted, found) = if holds {
            (format!("a map of `{shown}`'s name to its value"), "its name alone")
        } else {
            (format!("`{shown}`'s name alone"), "a map of its name to a value")
        };
        let value = match &v.kind {
            VarKind::Unit => quote! { #name::#vident },
            VarKind::Newtype(_) => quote! { #name::#vident(cur.value()?) },
            VarKind::Tuple(tys) => {
                let each = tys.iter().map(|_| quote! { cur.value()? });
                let len = tys.len();
                quote! {{
                    cur.begin_array_of(#len)?;
                    let __tuple = #name::#vident(#(#each),*);
                    cur.end_array_of(#len)?;
                    __tuple
                }}
            }
            VarKind::Struct(fields) => {
                read_record(krate, quote! { #name::#vident }, &shown, fields, deny_unknown)
            }
        };
        quote! {
            #vname => {
                if __held != #holds {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, #found));
                }
                #value
            }
        }
    });
    let names = vars.iter().map(|v| &v.name);
    quote! {{
        let __at = cur.pos();
        let (__name, __held) = cur.begin_variant()?;
        let __variant = match __name {
            #(#arms)*
            __other => return ::core::result::Result::Err(
                #krate::Error::unknown_among(__at, "variant", &__other, &[#(#names),*]),
            ),
        };
        cur.end_variant(__held)?;
        __variant
    }}
}

/// The `Read` derive of `format` for `input`, or the error it is refused with.
pub fn expand_read(input: TokenStream2, format: &Format) -> TokenStream2 {
    let krate = &format.krate;
    let parsed = match parse(input, &format.derive("Read")) {
        Ok(parsed) => parsed,
        Err(e) => return e.to_compile_error(),
    };
    let name = &parsed.input.ident;
    let life = trait_lifetime(&parsed.input.generics);
    let read = format.read(&quote! { #life });
    let echoed = echoed_params(&parsed.input.generics);
    let (_, ty_generics, where_clause) = parsed.input.generics.split_for_impl();
    let body = match &parsed.model {
        Model::Struct(fields) => {
            read_record(krate, quote! { #name }, &name.to_string(), fields, parsed.deny_unknown)
        }
        Model::Enum(vars) => read_enum(krate, name, vars, parsed.deny_unknown),
    };
    quote! {
        const _: () = {
            impl<#life #(, #echoed)*> #read
            for #name #ty_generics #where_clause {
                fn read(
                    cur: &mut #krate::Reader<#life>,
                ) -> ::core::result::Result<Self, #krate::Error> {
                    ::core::result::Result::Ok(#body)
                }
            }
        };
    }
}

// ---- write ------------------------------------------------------------

/// Statements that write fields as a map, or under `array` an array.
/// `access` is how a field is reached, a reference to it.
fn write_record(format: &Format, fields: &[Field], array: bool, access: impl Fn(&Ident) -> TokenStream2) -> TokenStream2 {
    let (krate, write) = (&format.krate, format.write_fn());
    let count = fields.len();
    let each = fields.iter().map(|f| {
        let (name, value) = (&f.name, access(&f.ident));
        let key = (!array).then(|| quote! { #krate::grammar::put::str(out, #name)?; });
        quote! {
            #key
            #write(#value, out)?;
        }
    });
    let open = if array { quote! { array } } else { quote! { map } };
    quote! {
        #krate::grammar::put::#open(out, #count)?;
        #(#each)*
    }
}

fn write_enum(format: &Format, name: &Ident, vars: &[Var], array: bool) -> TokenStream2 {
    let (krate, write) = (&format.krate, format.write_fn());
    let arms = vars.iter().map(|v| {
        let (vident, vname) = (&v.ident, &v.name);
        let named = quote! {
            #krate::grammar::put::map(out, 1)?;
            #krate::grammar::put::str(out, #vname)?;
        };
        match &v.kind {
            VarKind::Unit => quote! {
                #name::#vident => #krate::grammar::put::str(out, #vname)?,
            },
            VarKind::Newtype(_) => quote! {
                #name::#vident(__0) => {
                    #named
                    #write(__0, out)?;
                }
            },
            VarKind::Tuple(tys) => {
                let binds: Vec<Ident> = (0..tys.len()).map(|i| format_ident!("__{i}")).collect();
                let count = tys.len();
                quote! {
                    #name::#vident(#(#binds),*) => {
                        #named
                        #krate::grammar::put::array(out, #count)?;
                        #( #write(#binds, out)?; )*
                    }
                }
            }
            VarKind::Struct(fields) => {
                let idents = fields.iter().map(|f| &f.ident);
                let record = write_record(format, fields, array, |ident| quote! { #ident });
                quote! {
                    #name::#vident { #(#idents),* } => {
                        #named
                        #record
                    }
                }
            }
        }
    });
    quote! {
        match self {
            #(#arms)*
        }
    }
}

/// The `Write` derive of `format` for `input`.
pub fn expand_write(input: TokenStream2, format: &Format) -> TokenStream2 {
    let (krate, write, out) = (&format.krate, format.write(), format.out());
    let parsed = match parse(input, &format.derive("Write")) {
        Ok(parsed) => parsed,
        Err(e) => return e.to_compile_error(),
    };
    let name = &parsed.input.ident;
    let (impl_generics, ty_generics, where_clause) = parsed.input.generics.split_for_impl();
    let body = match &parsed.model {
        Model::Struct(fields) => write_record(format, fields, parsed.array, |ident| quote! { &self.#ident }),
        Model::Enum(vars) => write_enum(format, name, vars, parsed.array),
    };
    quote! {
        const _: () = {
            impl #impl_generics #write for #name #ty_generics #where_clause {
                fn write(
                    &self,
                    out: &mut #out,
                ) -> ::core::result::Result<(), #krate::Error> {
                    #body
                    ::core::result::Result::Ok(())
                }
            }
        };
    }
}

/// What a refused `Read` derive still implements, by a body never
/// reached: for [`crate::with_stand_in`].
pub fn read_stand_in(input: &DeriveInput, format: &Format) -> TokenStream2 {
    let (krate, read) = (&format.krate, format.read(&quote! { '__parso_i }));
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl<'__parso_i, #params> #read for #name #ty_generics #where_clause {
            fn read(_: &mut #krate::Reader<'__parso_i>) -> ::core::result::Result<Self, #krate::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

/// [`read_stand_in`] for the `Write` derive.
pub fn write_stand_in(input: &DeriveInput, format: &Format) -> TokenStream2 {
    let (krate, write, out) = (&format.krate, format.write(), format.out());
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #write for #name #ty_generics #where_clause {
            fn write(&self, _: &mut #out) -> ::core::result::Result<(), #krate::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: TokenStream2) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_refused_derive_still_implements_its_trait() {
        let format = Format { krate: quote! { ::parso_msgpack }, name: "Msgpack" };
        let ty: DeriveInput = syn::parse2(quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } }).unwrap();
        let r = flat(read_stand_in(&ty, &format));
        assert!(
            r.contains("impl < '__parso_i , 'a , T : Clone > :: parso_msgpack :: Read < '__parso_i , :: parso_msgpack :: Msgpack > for P < 'a , T > where T : Copy"),
            "{r}"
        );
        let w = flat(write_stand_in(&ty, &format));
        assert!(w.contains("impl < 'a , T : Clone > :: parso_msgpack :: Write < :: parso_msgpack :: Msgpack > for P < 'a , T > where T : Copy"), "{w}");
        assert!(w.contains("& mut < :: parso_msgpack :: Msgpack as :: parso_msgpack :: Format > :: Writer"), "{w}");
    }


    fn refusal(src: &str) -> String {
        match model(syn::parse_str(src).unwrap(), "ReadMsgpack") {
            Ok(_) => panic!("accepted: {src}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn what_cannot_be_read_back_is_refused_by_name() {
        for (src, want) in [
            ("struct S { a: u8, #[field = \"a\"] b: u8 }", "`S` has two fields named `a`"),
            ("struct S { a: u8, #[alias = \"a\"] b: u8 }", "`S` has two fields named `a`"),
            ("enum E { A, #[field = \"A\"] B }", "`E` has two variants named `A`"),
            ("enum E { V { a: u8, #[alias = \"a\"] b: u8 } }", "`V` has two fields named `a`"),
            ("struct S(u8);", "ReadMsgpack derives on structs with named fields or enums"),
            ("union U { a: u8 }", "ReadMsgpack derives on structs or enums"),
            ("struct S { #[field] a: u8 }", "expected #[field = \"...\"]"),
            (
                "#[untagged] enum E { A(u8) }",
                "ReadMsgpack writes an enum one way, a variant's name and then what it holds: \
                 `#[untagged]` and `#[tag]` are the JSON derives'",
            ),
        ] {
            assert_eq!(refusal(src), want, "{src}");
        }
        assert!(refusal("#[tag = \"t\"] enum E { A }").contains("`#[untagged]` and `#[tag]`"));
    }

    #[test]
    fn the_container_attributes_are_read() {
        let p = model(syn::parse_str("#[array] #[deny_unknown] struct S { a: u8 }").unwrap(), "x").ok().unwrap();
        assert!(p.array && p.deny_unknown);
        let p = model(syn::parse_str("struct S { a: u8 }").unwrap(), "x").ok().unwrap();
        assert!(!p.array && !p.deny_unknown);
    }
}
