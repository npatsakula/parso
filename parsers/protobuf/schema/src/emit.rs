//! The Rust a [`Schema`] stands for: a struct a message, an enum an
//! enum, an enum a `oneof`, each deriving `ReadProto` and `WriteProto`,
//! in modules by package and by the message they are nested in.
//!
//! A message holds what its fields say: a scalar by its Rust type, a
//! string and bytes borrowed from the input, `&'a str` and `&'a [u8]`,
//! or owned, `String` and `Vec<u8>`; a message in an `Option`, boxed
//! where it would hold itself; `repeated` a `Vec`; a `map` a
//! `BTreeMap`, which writes its entries in one order; a `oneof` an
//! `Option` of an enum in the message's module. A message that holds no
//! text and no message that does has no lifetime.

use crate::schema::{Def, Field, Kind, Label, Scalar, Schema, Syntax, Ty};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// How the Rust is made.
pub struct Options {
    /// `String` and `Vec<u8>` where a string or bytes is; `false`, the
    /// default, borrows them.
    pub owned: bool,
    /// The path of `parso_protobuf` where the Rust is used.
    pub krate: TokenStream,
    /// Whether the well-known types' files are made here, as
    /// `parso_protobuf::wkt` does; otherwise they are that module's.
    pub well_known_here: bool,
}

/// Words Rust keeps, which a name is written raw, `r#type`, to be.
const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
    "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn",
    "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
];

/// A name as a Rust identifier: raw where it is a keyword, and with a
/// `_` after where it cannot be raw.
pub fn ident(name: &str) -> Ident {
    match name {
        "self" | "super" | "crate" | "Self" => format_ident!("{name}_"),
        _ if KEYWORDS.contains(&name) => Ident::new_raw(name, Span::call_site()),
        _ => Ident::new(name, Span::call_site()),
    }
}

/// `HTTPRequest` → `http_request`, `fooBar` → `foo_bar`.
pub fn snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let after_lower = i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let before_lower = i > 0 && chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if (after_lower || before_lower) && !out.ends_with('_') {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// `phone_number` → `PhoneNumber`, `NULL_VALUE` → `NullValue`.
pub fn camel(name: &str) -> String {
    let mut out = String::new();
    for word in snake(name).split('_').filter(|w| !w.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// The variant each value of the enum `name` is: `PHONE_TYPE_MOBILE` in
/// `PhoneType` is `Mobile`, as prost has it, where every value has the
/// prefix and none is left empty.
pub fn variant_names(name: &str, values: &[(String, i32)]) -> Vec<String> {
    let prefix = format!("{}_", snake(name).to_uppercase());
    let strip = values.iter().all(|(v, _)| v.len() > prefix.len() && v.starts_with(&prefix) && !v[prefix.len()..].starts_with(|c: char| c.is_ascii_digit()));
    values.iter().map(|(v, _)| camel(if strip { &v[prefix.len()..] } else { v })).collect()
}

/// A module of the expansion: its items and the modules in it.
#[derive(Default)]
struct Module {
    items: Vec<TokenStream>,
    inner: BTreeMap<String, Module>,
}

impl Module {
    fn at(&mut self, path: &[String]) -> &mut Module {
        match path.split_first() {
            None => self,
            Some((first, rest)) => self.inner.entry(first.clone()).or_default().at(rest),
        }
    }

    fn tokens(self) -> TokenStream {
        let items = self.items;
        let inner = self.inner.into_iter().map(|(name, module)| {
            let name = ident(&name);
            let body = module.tokens();
            quote! {
                pub mod #name {
                    #body
                }
            }
        });
        quote! { #(#items)* #(#inner)* }
    }
}

struct Cx<'a> {
    schema: &'a Schema,
    options: &'a Options,
    /// Whether each def has the lifetime `'a`.
    life: Vec<bool>,
    /// `(from, to)`: a field of `from` holds `to` by value and is boxed.
    boxed: Vec<(usize, usize)>,
}

/// The expansion of `schema`: every message and enum of a file that is
/// not a well-known type's, and of those too when they are made here.
pub fn emit(schema: &Schema, options: &Options) -> TokenStream {
    let life = lifetimes(schema, options.owned);
    let boxed = boxes(schema);
    let cx = Cx { schema, options, life, boxed };
    let mut root = Module::default();
    for (index, def) in schema.defs.iter().enumerate() {
        if !cx.made_here(def.file) {
            continue;
        }
        let module = cx.module(def);
        match &def.kind {
            Kind::Message(_) => {
                let (item, oneofs) = cx.message(index);
                root.at(&module).items.push(item);
                let mut inner = module.clone();
                inner.push(snake(&def.name));
                root.at(&inner).items.extend(oneofs);
            }
            Kind::Enum(_) => root.at(&module).items.push(cx.enumeration(index)),
        }
    }
    for (index, file) in schema.files.iter().enumerate() {
        if !cx.made_here(index) {
            continue;
        }
        let package: Vec<String> = file.package.clone();
        for service in &file.services {
            root.at(&package).items.push(cx.service(&file.package, service));
        }
    }
    // Cargo builds again when a file changes.
    let includes = schema.files.iter().filter_map(|file| file.path.as_ref()).map(|path| {
        let path = path.to_string_lossy().into_owned();
        quote! { const _: &str = ::core::include_str!(#path); }
    });
    let body = root.tokens();
    quote! { #(#includes)* #body }
}

/// Which defs have a lifetime: a message with a string or bytes in it,
/// borrowed, or a message that does, at any depth.
fn lifetimes(schema: &Schema, owned: bool) -> Vec<bool> {
    let mut life = vec![false; schema.defs.len()];
    if owned {
        return life;
    }
    loop {
        let mut changed = false;
        for (i, def) in schema.defs.iter().enumerate() {
            let Kind::Message(message) = &def.kind else { continue };
            if life[i] {
                continue;
            }
            let has = |ty: &Ty| match ty {
                Ty::Scalar(s) => s.is_len(),
                Ty::Def(d) => life[*d],
                Ty::Map(key, value) => key.is_len() || matches!(&**value, Ty::Scalar(s) if s.is_len()) || matches!(&**value, Ty::Def(d) if life[*d]),
                Ty::Named(..) => false,
            };
            if message.fields.iter().chain(message.oneofs.iter().flat_map(|o| &o.fields)).any(|f| has(&f.ty)) {
                life[i] = true;
                changed = true;
            }
        }
        if !changed {
            return life;
        }
    }
}

/// The fields that hold a message by value which holds, at any depth
/// and by value, the message they are in: each is boxed, or the type
/// would be of no size.
fn boxes(schema: &Schema) -> Vec<(usize, usize)> {
    let edges: Vec<Vec<usize>> = schema
        .defs
        .iter()
        .map(|def| match &def.kind {
            Kind::Message(message) => message
                .fields
                .iter()
                .chain(message.oneofs.iter().flat_map(|o| &o.fields))
                .filter(|f| f.label != Label::Repeated)
                .filter_map(|f| match f.ty {
                    Ty::Def(d) if matches!(schema.defs[d].kind, Kind::Message(_)) => Some(d),
                    _ => None,
                })
                .collect(),
            Kind::Enum(_) => Vec::new(),
        })
        .collect();
    let reaches = |from: usize, to: usize| {
        let mut seen = vec![false; edges.len()];
        let mut stack = vec![from];
        while let Some(at) = stack.pop() {
            if at == to {
                return true;
            }
            if std::mem::replace(&mut seen[at], true) {
                continue;
            }
            stack.extend(edges[at].iter().copied());
        }
        false
    };
    let mut out = Vec::new();
    for (from, to) in edges.iter().enumerate() {
        for &to in to {
            if reaches(to, from) {
                out.push((from, to));
            }
        }
    }
    out
}

impl Cx<'_> {
    fn made_here(&self, file: usize) -> bool {
        !self.schema.files[file].well_known || self.options.well_known_here
    }

    /// The module a def is in, from the expansion's root.
    fn module(&self, def: &Def) -> Vec<String> {
        let mut path = self.schema.files[def.file].package.clone();
        path.extend(def.outer.iter().map(|outer| snake(outer)));
        path
    }

    /// The Rust name of a def.
    fn name(&self, def: &Def) -> Ident {
        ident(&def.name)
    }

    /// The path to def `to` from the module `from`.
    fn path(&self, from: &[String], to: usize) -> TokenStream {
        let def = &self.schema.defs[to];
        let segments: Vec<Ident> = self.module(def).iter().map(|s| ident(s)).collect();
        let name = self.name(def);
        let life = self.life[to].then(|| quote! { <'a> });
        if !self.made_here(def.file) {
            let krate = &self.options.krate;
            let wkt = match self.options.owned {
                true => quote! { #krate::wkt::owned },
                false => quote! { #krate::wkt },
            };
            return quote! { #wkt #(::#segments)*::#name #life };
        }
        let up = from.iter().map(|_| quote! { super:: });
        quote! { #(#up)* #(#segments::)* #name #life }
    }

    /// One value of a field's type, from module `from`.
    fn value(&self, ty: &Ty, from: &[String]) -> TokenStream {
        let krate = &self.options.krate;
        match ty {
            Ty::Scalar(scalar) => self.scalar(*scalar),
            Ty::Def(d) => self.path(from, *d),
            Ty::Map(key, value) => {
                let (key, value) = (self.scalar(*key), self.value(value, from));
                let _ = krate;
                quote! { ::std::collections::BTreeMap<#key, #value> }
            }
            Ty::Named(..) => unreachable!("every name looked up"),
        }
    }

    fn scalar(&self, scalar: Scalar) -> TokenStream {
        let krate = &self.options.krate;
        match scalar {
            Scalar::Double => quote! { f64 },
            Scalar::Float => quote! { f32 },
            Scalar::Int32 => quote! { i32 },
            Scalar::Int64 => quote! { i64 },
            Scalar::Uint32 => quote! { u32 },
            Scalar::Uint64 => quote! { u64 },
            Scalar::Sint32 => quote! { #krate::Sint<i32> },
            Scalar::Sint64 => quote! { #krate::Sint<i64> },
            Scalar::Fixed32 => quote! { #krate::Fixed<u32> },
            Scalar::Fixed64 => quote! { #krate::Fixed<u64> },
            Scalar::Sfixed32 => quote! { #krate::Fixed<i32> },
            Scalar::Sfixed64 => quote! { #krate::Fixed<i64> },
            Scalar::Bool => quote! { bool },
            Scalar::String if self.options.owned => quote! { ::std::string::String },
            Scalar::String => quote! { &'a str },
            Scalar::Bytes if self.options.owned => quote! { ::std::vec::Vec<u8> },
            Scalar::Bytes => quote! { &'a [u8] },
        }
    }

    fn is_message(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Def(d) if matches!(self.schema.defs[*d].kind, Kind::Message(_)))
    }

    /// A field's type in the message `owner`, in module `from`.
    fn field_ty(&self, owner: usize, field: &Field, from: &[String]) -> TokenStream {
        let value = self.held(owner, field, from);
        match field.label {
            Label::Repeated if matches!(field.ty, Ty::Map(..)) => value,
            Label::Repeated => quote! { ::std::vec::Vec<#value> },
            Label::Optional => quote! { ::core::option::Option<#value> },
            Label::Implicit if self.is_message(&field.ty) => quote! { ::core::option::Option<#value> },
            Label::Implicit => value,
        }
    }

    /// One value of a field, boxed where it would hold its message.
    fn held(&self, owner: usize, field: &Field, from: &[String]) -> TokenStream {
        let value = self.value(&field.ty, from);
        match field.ty {
            Ty::Def(d) if field.label != Label::Repeated && self.boxed.contains(&(owner, d)) => quote! { ::std::boxed::Box<#value> },
            _ => value,
        }
    }

    /// A message's struct, and its oneofs' enums, which go in the
    /// message's own module.
    fn message(&self, index: usize) -> (TokenStream, Vec<TokenStream>) {
        let def = &self.schema.defs[index];
        let Kind::Message(message) = &def.kind else { unreachable!() };
        let krate = &self.options.krate;
        let syntax = self.schema.files[def.file].syntax;
        let module = self.module(def);
        let name = self.name(def);
        let life = self.life[index].then(|| quote! { <'a> });
        // Fields in the order of their numbers, which is the order they
        // are written in, as protobuf's own runtimes write them; a oneof
        // at its least number.
        let fields: Vec<(u32, TokenStream)> = message.fields.iter().map(|field| {
            let number = field.number;
            let field_name = ident(&field.name);
            let ty = self.field_ty(index, field, &module);
            let numeric = matches!(field.ty, Ty::Scalar(s) if !s.is_len()) || matches!(field.ty, Ty::Def(d) if matches!(self.schema.defs[d].kind, Kind::Enum(_)));
            let packed = field.packed.unwrap_or(syntax == Syntax::Proto3);
            let unpacked = (field.label == Label::Repeated && numeric && !packed).then(|| quote! { #[proto(unpacked)] });
            (number, quote! {
                #[parso(key = #number)]
                #unpacked
                pub #field_name: #ty,
            })
        }).collect();
        // A oneof is an enum in the message's module, beside its nested types.
        let mut inner = module.clone();
        inner.push(snake(&def.name));
        let (mut oneof_fields, mut oneof_enums) = (Vec::new(), Vec::new());
        for oneof in &message.oneofs {
            let field_name = ident(&oneof.name);
            let enum_name = ident(&camel(&oneof.name));
            let segment = ident(&snake(&def.name));
            let has_life = !self.options.owned
                && oneof.fields.iter().any(|f| matches!(f.ty, Ty::Scalar(s) if s.is_len()) || matches!(f.ty, Ty::Def(d) if self.life[d]));
            let oneof_life = has_life.then(|| quote! { <'a> });
            let least = oneof.fields.iter().map(|f| f.number).min().expect("a oneof has a field");
            oneof_fields.push((least, quote! {
                #[proto(oneof)]
                pub #field_name: ::core::option::Option<#segment::#enum_name #oneof_life>,
            }));
            let variants = oneof.fields.iter().map(|field| {
                let number = field.number;
                let variant = ident(&camel(&field.name));
                let ty = self.held(index, field, &inner);
                quote! {
                    #[proto(key = #number)]
                    #variant(#ty),
                }
            });
            oneof_enums.push(quote! {
                #[derive(Clone, Debug, PartialEq, #krate::ReadProto, #krate::WriteProto)]
                pub enum #enum_name #oneof_life {
                    #(#variants)*
                }
            });
        }
        let mut members: Vec<(u32, TokenStream)> = fields.into_iter().chain(oneof_fields).collect();
        members.sort_by_key(|(number, _)| *number);
        let members = members.into_iter().map(|(_, member)| member);
        let item = quote! {
            #[derive(Clone, Debug, PartialEq, Default, #krate::ReadProto, #krate::WriteProto)]
            pub struct #name #life {
                #(#members)*
            }
        };
        (item, oneof_enums)
    }

    fn enumeration(&self, index: usize) -> TokenStream {
        let def = &self.schema.defs[index];
        let Kind::Enum(e) = &def.kind else { unreachable!() };
        let krate = &self.options.krate;
        let name = self.name(def);
        let (mut variants, mut aliases, mut taken): (Vec<TokenStream>, Vec<TokenStream>, Vec<(i32, Ident)>) = (Vec::new(), Vec::new(), Vec::new());
        for ((value, number), variant) in e.values.iter().zip(variant_names(&def.name, &e.values)) {
            let variant = ident(&variant);
            match taken.iter().find(|(n, _)| n == number) {
                Some((_, first)) => {
                    let alias = ident(value);
                    aliases.push(quote! {
                        #[allow(non_upper_case_globals)]
                        pub const #alias: Self = Self::#first;
                    });
                }
                None => {
                    variants.push(quote! { #variant = #number, });
                    taken.push((*number, variant));
                }
            }
        }
        let open = (!e.closed).then(|| {
            let names: Vec<String> = taken.iter().map(|(_, v)| v.to_string()).collect();
            let other = std::iter::successors(Some("Unrecognized".to_string()), |n| Some(n.clone() + "_")).find(|n| !names.contains(n));
            let other = ident(&other.expect("an infinite iterator"));
            quote! {
                /// A number this enum has no name for, kept as it was read.
                #other(i32),
            }
        });
        let aliases = (!aliases.is_empty()).then(|| quote! { impl #name { #(#aliases)* } });
        quote! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, #krate::ReadProto, #krate::WriteProto)]
            #[repr(i32)]
            pub enum #name {
                #(#variants)*
                #open
            }
            #aliases
        }
    }

    fn service(&self, package: &[String], service: &crate::schema::Service) -> TokenStream {
        let module = ident(&snake(&service.name));
        let full = package.iter().map(|p| format!("{p}.")).collect::<String>() + &service.name;
        let rpcs = service.rpcs.iter().map(|rpc| {
            let constant = ident(&snake(&rpc.name).to_uppercase());
            let path = format!("/{full}/{}", rpc.name);
            let doc = format!(
                "`{}`: takes {}`{}`, gives {}`{}`.",
                rpc.name,
                if rpc.client_streaming { "a stream of " } else { "" },
                self.full_of(&rpc.input),
                if rpc.server_streaming { "a stream of " } else { "" },
                self.full_of(&rpc.output),
            );
            quote! {
                #[doc = #doc]
                pub const #constant: &str = #path;
            }
        });
        let doc = format!("The paths of the calls of the service `{full}`, as gRPC names them.");
        quote! {
            #[doc = #doc]
            pub mod #module {
                #(#rpcs)*
            }
        }
    }

    fn full_of(&self, ty: &Ty) -> String {
        match ty {
            Ty::Def(d) => self.schema.defs[*d].full[1..].to_string(),
            _ => String::new(),
        }
    }
}
