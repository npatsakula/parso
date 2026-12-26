//! `Fields` and `WriteFields` for a derived struct, and for an enum with a
//! `tag`: what a struct that has it `#[parso(flatten)]`ed offers each key its
//! own fields do not take, one at a time and read where it stands, and the
//! pairs it writes beside its own. The record derive (`parso-keyed-derive`'s)
//! and JSON's each had a copy of the emission, twins merged here into one that
//! emits what each did, a [`Dialect`] saying where the two differ: how a field
//! is read, what its errors say, how a flattened enum with a `tag` keeps the
//! keys its variant reads to read them again at the end, and how a pair is
//! written — and whether it is counted, a map's writer asking first and
//! JSON's text not.
//!
//! - [`fields_impl`]: the `Fields` of a struct of named fields, and the
//!   statement its read begins with ([`crate::emit::keys`]).
//! - [`tagged_fields_impl`]: the `Fields` of an enum with a `tag`, flattened.
//! - [`write_fields_impl`]: the `WriteFields` of a struct — and a
//!   `CountFields` of it beside, in an impl of its own, where the format
//!   counts a map's pairs first — and the statement its write begins with.
//! - [`tagged_write_fields`]: the `WriteFields` of an enum with a `tag`,
//!   and its `CountFields` where the format counts.
//! - the slots' pieces, [`slot_tys`] to [`names_of`], which the record
//!   derive's own key loop reads its struct through too.

use crate::emit;
use crate::model::{self, Container, Field, Names, Spec, Var};
use proc_macro2::{Literal, TokenStream as TokenStream2};
use quote::{format_ident, quote, ToTokens as _};
use syn::Ident;

/// Where the record derive's emission and JSON's differ, the one emitter
/// asking the format.
pub trait Dialect {
    /// The type the impls are of.
    fn container(&self) -> &Container;
    /// The crate the emitted code names, as the type says it or the
    /// resolver found it: `::parso_msgpack`, `::parso_json`.
    fn krate(&self) -> &TokenStream2;
    /// The type that is the format: `Msgpack`, `Json`.
    fn marker(&self) -> TokenStream2;
    /// `Key`, where the crate has it: at its root, or under `__private`.
    fn key(&self) -> TokenStream2;
    /// The format, as the model asks of it: whether its keys may be integers.
    fn spec(&self) -> &'static Spec;

    // ---- the read ----

    /// A field's value read where it stands, an expression of its type,
    /// its error said in the field; `cur` in scope.
    fn read_in_field(&self, f: &Field) -> TokenStream2;
    /// The error of the key `name` read twice; `__key_at` and `cur` in
    /// scope.
    fn duplicate(&self, name: &str) -> TokenStream2;
    /// The error of the field `name` missing; `__at`, `__prefix` and `cur`
    /// in scope. `prefixed` says the name stands after `__prefix`, as a
    /// flattened struct's field does, and not alone, as a tag does.
    fn missing(&self, name: &str, prefixed: bool) -> TokenStream2;
    /// The error of a variant's name no variant has, `shown` saying it;
    /// `__at` and `cur` in scope.
    fn unknown_variant(&self, shown: &TokenStream2) -> TokenStream2;
    /// The tag's value — the variant's name — taken into `__slots.0` where
    /// the tag stands: statements, `cur` in scope.
    fn tag_taken(&self, vars: &[Var]) -> TokenStream2;
    /// How a key a variant reads is kept to be read again at the end.
    fn pending(&self) -> Pending;
    /// In `finish`, each noted key offered to the variant's slots: the loop
    /// over `__pending` — `names` the slots, `own` their locals, `offer` the
    /// block taking `__key` into them with `cur` the reader the value stands
    /// in — and what follows it before the variant is built.
    fn replay(&self, names: &[Ident], own: &[Ident], offer: &TokenStream2) -> TokenStream2;

    // ---- the write ----

    /// What a `WriteFields` writes into.
    fn out(&self) -> TokenStream2;
    /// The statements writing `fields`' pairs after `__prefix`, `access` a
    /// reference to each field — the tag's pair among them where `tag`
    /// names it and `named` writes its value — and how many pairs they
    /// are, where the format counts a map's before writing them; `None`
    /// where it writes text and does not.
    fn written(&self, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2, tag: Option<(&str, &TokenStream2)>) -> (Option<TokenStream2>, TokenStream2);
    /// What a `write_fields` begins with, before its pairs.
    fn write_begin(&self) -> TokenStream2;
    /// What a `write_fields` is allowed, beside `unused_variables` and
    /// `clippy::all`: JSON's `first` flag is assigned once more where no
    /// pair follows it, the record's statements leave nothing unassigned.
    fn write_allow(&self) -> TokenStream2;
    /// The value of the tag `v` writes: its `index` where it has one and
    /// the format's tag is a number, else its name `text`.
    fn tag_written(&self, v: &Var, text: &TokenStream2) -> TokenStream2;

    /// `<ty as Fields<'i, Marker>>`.
    fn fields_of(&self, ty: &syn::Type) -> TokenStream2 {
        let (krate, marker, life) = (self.krate(), self.marker(), self.life());
        quote! { <#ty as #krate::__private::Fields<#life, #marker>> }
    }

    /// The lifetime a read takes: the type's own when it has exactly one,
    /// `'i` otherwise.
    fn life(&self) -> syn::Lifetime {
        model::trait_lifetime(&self.container().input.generics)
    }

    /// The `impl<…>` of a `Fields` impl: the read's lifetime beside the
    /// type's own parameters.
    fn header(&self) -> TokenStream2 {
        model::impl_header(self.container(), &self.life())
    }
}

/// How a flattened enum with a `tag` keeps each key its variant reads, to
/// read it again at the end of the map ([`Dialect::pending`]).
pub struct Pending {
    /// The second of `Slots`: what each noted key is kept with.
    pub slots: TokenStream2,
    /// The tail of `offer` once the tag is not the key: whether a variant
    /// reads it — noted, its value skipped, `true` — or `false`.
    pub offer: TokenStream2,
    /// The first of `finish`, once the tag's name is had: before the arms.
    pub finish: TokenStream2,
}

/// The local a field's slot is bound to.
pub fn slot(i: usize) -> Ident {
    format_ident!("__f{}", i)
}

/// The type of each slot: an `Option` of a keyed field's type, a
/// flattened field's own slots; skipped and kept fields have none.
pub fn slot_tys(d: &dyn Dialect, fields: &[Field]) -> Vec<TokenStream2> {
    fields
        .iter()
        .filter(|f| f.slotted())
        .map(|f| {
            let ty = &f.ty;
            if f.flatten().is_some() {
                let of = d.fields_of(ty);
                quote! { #of::Slots }
            } else {
                quote! { ::core::option::Option<#ty> }
            }
        })
        .collect()
}

/// What each slot starts as: a flattened field's `slots()`, a keyed
/// field's `None`.
pub fn slot_inits(d: &dyn Dialect, fields: &[Field]) -> Vec<TokenStream2> {
    fields
        .iter()
        .filter(|f| f.slotted())
        .map(|f| {
            if f.flatten().is_some() {
                let of = d.fields_of(&f.ty);
                quote! { #of::slots() }
            } else {
                quote! { ::core::option::Option::None }
            }
        })
        .collect()
}

/// The slots' locals, in order.
pub fn slot_names(fields: &[Field]) -> Vec<Ident> {
    (0..fields.iter().filter(|f| f.slotted()).count()).map(slot).collect()
}

/// The patterns of the text key `key` and of its `aliases`.
pub fn text_keys(d: &dyn Dialect, key: &str, aliases: &[String]) -> TokenStream2 {
    let path = d.key();
    let each = std::iter::once(key).chain(aliases.iter().map(String::as_str)).map(|k| {
        let k = Literal::byte_string(k.as_bytes());
        quote! { #path::Text(#k) }
    });
    quote! { #(#each)|* }
}

/// A block that takes `__key` into its field's slot, each slot a `&mut`
/// local, and is whether it did: the field's own name first, then each
/// flattened field offered what its prefix begins.
pub fn offer_block(d: &dyn Dialect, fields: &[Field]) -> TokenStream2 {
    let key = d.key();
    let mut arms = Vec::new();
    let mut flat = Vec::new();
    let mut k = 0usize;
    for f in fields {
        if !f.slotted() {
            continue;
        }
        let s = slot(k);
        k += 1;
        if let Some(prefix) = f.flatten() {
            let of = d.fields_of(&f.ty);
            flat.push(quote! {
                if let ::core::option::Option::Some(__k) = __key.strip(#prefix) {
                    let __b = __borrowed.and_then(|__s| __s.strip_prefix(#prefix.as_bytes()));
                    if #of::offer(#s, __k, __b, __key_at, cur)? {
                        break '__offer true;
                    }
                }
            });
            continue;
        }
        let pats: Vec<TokenStream2> = match f.key {
            Some(n) => {
                let n = Literal::i64_unsuffixed(n);
                std::iter::once(quote! { #key::Int(#n) })
                    .chain(f.aliases.iter().map(|a| {
                        let a = Literal::byte_string(a.as_bytes());
                        quote! { #key::Text(#a) }
                    }))
                    .collect()
            }
            None => f
                .read_names()
                .map(|n| {
                    let n = Literal::byte_string(n.as_bytes());
                    quote! { #key::Text(#n) }
                })
                .collect(),
        };
        let duplicate = d.duplicate(&f.name);
        let read = d.read_in_field(f);
        arms.push(quote! {
            #(#pats)|* => {
                if #s.is_some() {
                    return ::core::result::Result::Err(#duplicate);
                }
                *#s = ::core::option::Option::Some(#read);
                break '__offer true;
            }
        });
    }
    quote! {
        '__offer: {
            match __key {
                #(#arms)*
                _ => {}
            }
            #(#flat)*
            false
        }
    }
}

/// What a field absent from the input is, where nothing named it: the
/// dialect's error, under `__prefix`.
fn absent(d: &dyn Dialect, f: &Field, default: bool) -> TokenStream2 {
    let missing = d.missing(&f.name, true);
    emit::absent(f, default, |_| {
        quote! {
            return ::core::result::Result::Err(#missing)
        }
    })
}

/// The value built from the slots, each a local by value: `path {
/// member: value, … }`. `__at` and `__prefix` are in scope.
pub fn build(d: &dyn Dialect, path: TokenStream2, fields: &[Field]) -> TokenStream2 {
    let krate = d.krate();
    let members = |default: bool| {
        let mut k = 0usize;
        let members = fields.iter().map(|f| {
            let member = &f.member;
            if f.rest() {
                return quote! { #member: #krate::__private::Rest::new() };
            }
            if f.skip() {
                let absent = absent(d, f, default);
                return quote! { #member: #absent };
            }
            let s = slot(k);
            k += 1;
            if let Some(prefix) = f.flatten() {
                let of = d.fields_of(&f.ty);
                return quote! { #member: #of::finish(#s, cur, __at, &[__prefix, #prefix].concat())? };
            }
            let absent = absent(d, f, default);
            quote! {
                #member: match #s {
                    ::core::option::Option::Some(__v) => __v,
                    ::core::option::Option::None => #absent,
                }
            }
        });
        quote! { #path { #(#members),* } }
    };
    let default = d.container().default();
    let slots: Vec<TokenStream2> = fields.iter().filter(|f| f.slotted()).enumerate().filter(|(_, f)| f.read_alone()).map(|(k, _)| slot(k).into_token_stream()).collect();
    let built = emit::with_default(default, fields, &slots, members);
    quote!{{ #built }}
}

/// Statements pushing the names of `fields` onto `__names`, each after
/// `__prefix`.
pub fn names_of(d: &dyn Dialect, fields: &[Field]) -> TokenStream2 {
    let each = fields.iter().filter(|f| f.slotted()).map(|f| {
        if let Some(prefix) = f.flatten() {
            let of = d.fields_of(&f.ty);
            quote! { #of::names(&[__prefix, #prefix].concat(), &mut __names); }
        } else {
            let name = match f.key {
                Some(n) => n.to_string(),
                None => f.name.clone(),
            };
            quote! { __names.push(::std::format!("{}{}", __prefix, #name)); }
        }
    });
    quote! { #(#each)* }
}

/// `Fields` for a struct of named fields, and a statement its read begins
/// with ([`emit::keys`]).
pub fn fields_impl(d: &dyn Dialect, fields: &[Field]) -> (TokenStream2, TokenStream2) {
    let c = d.container();
    let (krate, marker, key) = (d.krate(), d.marker(), d.key());
    let life = d.life();
    let name = &c.ident;
    let tys = slot_tys(d, fields);
    let inits = slot_inits(d, fields);
    let names = slot_names(fields);
    let offer = offer_block(d, fields);
    let build = build(d, quote! { Self }, fields);
    let all = names_of(d, fields);
    let ints = d.spec().int_keys;
    let (_, ty_generics, _) = c.input.generics.split_for_impl();
    let read_trait = quote! { #krate::Read<#life, #marker> };
    let where_clause = emit::where_clause(c, |_| read_trait.clone());
    let (keys, checks, held) = emit::keys(
        c,
        fields,
        &quote! { #krate::__private },
        &quote! { #life },
        |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #marker>> },
        ints,
        None,
        Names::Read,
    );
    let header = d.header();
    let fields_impl = quote! {
        #checks
        #header #krate::__private::Fields<#life, #marker> for #name #ty_generics #where_clause {
            #keys
            type Slots = ( #(#tys,)* );
            #[inline(always)]
            fn slots() -> Self::Slots {
                ( #(#inits,)* )
            }
            #[inline(always)]
            #[allow(unused_variables, unused_mut, unreachable_code, unused_labels, clippy::all)]
            fn offer(
                __slots: &mut Self::Slots,
                __key: #key<'_>,
                __borrowed: ::core::option::Option<&#life [u8]>,
                __key_at: usize,
                cur: &mut #krate::Reader<#life>,
            ) -> ::core::result::Result<bool, #krate::Error> {
                let ( #(#names,)* ) = __slots;
                ::core::result::Result::Ok(#offer)
            }
            #[inline(always)]
            #[allow(unused_variables, unused_mut, unreachable_code, clippy::all)]
            fn finish(
                __slots: Self::Slots,
                cur: &mut #krate::Reader<#life>,
                __at: usize,
                __prefix: &str,
            ) -> ::core::result::Result<Self, #krate::Error> {
                let ( #(#names,)* ) = __slots;
                ::core::result::Result::Ok(#build)
            }
            #[cold]
            fn names(__prefix: &str, __out: &mut ::std::vec::Vec<::std::string::String>) {
                let mut __names = ::core::mem::take(__out);
                #all
                *__out = __names;
            }
        }
    };
    (fields_impl, held)
}

/// `Fields` for an enum with `tag`, flattened into a struct: the tag taken
/// where it stands, and each key a variant reads noted with the cursor at
/// its value and skipped; at the end of the map the variant the tag names
/// reads the noted values, from where they stood, as a struct's `Fields`
/// reads them.
pub fn tagged_fields_impl(d: &dyn Dialect, vars: &[Var], tag: &str) -> TokenStream2 {
    let c = d.container();
    let (krate, marker, key) = (d.krate(), d.marker(), d.key());
    let life = d.life();
    let name = &c.ident;
    let tag_pat = text_keys(d, tag, c.tag_aliases());
    let all: Vec<Field> = vars.iter().flat_map(|v| v.shape.fields().iter().cloned()).collect();
    let ints = d.spec().int_keys;
    let (_, ty_generics, _) = c.input.generics.split_for_impl();
    let read_trait = quote! { #krate::Read<#life, #marker> };
    let where_clause = emit::where_clause(c, |_| read_trait.clone());
    // Two variants may read one key: only one is read, so the keys'
    // checks are each variant's, made where it is read.
    let (keys, _, _) = emit::keys(
        c,
        &all,
        &quote! { #krate::__private },
        &quote! { #life },
        |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #marker>> },
        ints,
        Some(tag),
        Names::Read,
    );
    let missing = match vars.iter().find(|v| v.default) {
        Some(v) => {
            let vname = &v.name;
            quote! { ::std::string::String::from(#vname) }
        }
        None => {
            let missing = d.missing(tag, false);
            quote! { return ::core::result::Result::Err(#missing) }
        }
    };
    let arms = vars.iter().filter(|v| !v.other).map(|v| {
        let vident = &v.ident;
        let fields = v.shape.fields();
        let names = slot_names(fields);
        let own: Vec<Ident> = names.iter().map(|n| format_ident!("{}_own", n)).collect();
        let (tys, inits) = (slot_tys(d, fields), slot_inits(d, fields));
        let offer = offer_block(d, fields);
        let replay = d.replay(&names, &own, &offer);
        let replay = if c.deny_unknown {
            quote! {
                let __deny_unknown_replay = true;
                #replay
            }
        } else {
            quote! {
                let __deny_unknown_replay = false;
                #replay
            }
        };
        let build = build(d, quote! { #name::#vident }, fields);
        let pats = v.read_names().map(|n| Literal::byte_string(n.as_bytes()));
        quote! {
            #(#pats)|* => {
                #( let mut #own: #tys = #inits; )*
                #replay
                let ( #(#names,)* ) = ( #(#own,)* );
                #build
            }
        }
    });
    let unknown = match vars.iter().find(|v| v.other) {
        Some(o) => {
            let id = &o.ident;
            match Container::holds_name(o) {
                true => quote! { _ => #name::#id(::core::convert::From::from(__name)), },
                false => quote! { _ => #name::#id, },
            }
        }
        None => {
            let unknown = d.unknown_variant(&quote! { &__name });
            quote! { _ => return ::core::result::Result::Err(#unknown), }
        }
    };
    let duplicate = d.duplicate(tag);
    let tag_taken = d.tag_taken(vars);
    let Pending { slots, offer, finish } = d.pending();
    let (pending_slots, pending_offer, pending_finish) = (&slots, &offer, &finish);
    let header = d.header();
    quote! {
        #header #krate::__private::Fields<#life, #marker> for #name #ty_generics #where_clause {
            #keys
            type Slots = (
                ::core::option::Option<::std::string::String>,
                #pending_slots,
            );
            fn slots() -> Self::Slots {
                (::core::option::Option::None, ::core::default::Default::default())
            }
            #[allow(unused_variables, unreachable_code, clippy::all)]
            fn offer(
                __slots: &mut Self::Slots,
                __key: #key<'_>,
                __borrowed: ::core::option::Option<&#life [u8]>,
                __key_at: usize,
                cur: &mut #krate::Reader<#life>,
            ) -> ::core::result::Result<bool, #krate::Error> {
                if ::core::matches!(__key, #tag_pat) {
                    if __slots.0.is_some() {
                        return ::core::result::Result::Err(#duplicate);
                    }
                    #tag_taken
                    return ::core::result::Result::Ok(true);
                }
                #pending_offer
            }
            #[allow(unused_variables, unused_mut, unreachable_code, unused_labels, clippy::all)]
            fn finish(
                __slots: Self::Slots,
                cur: &mut #krate::Reader<#life>,
                __at: usize,
                __prefix: &str,
            ) -> ::core::result::Result<Self, #krate::Error> {
                let (__tag, __pending) = __slots;
                let __name = match __tag {
                    ::core::option::Option::Some(__n) => __n,
                    ::core::option::Option::None => #missing,
                };
                #pending_finish
                ::core::result::Result::Ok(match __name.as_bytes() {
                    #(#arms)*
                    #unknown
                })
            }
            #[cold]
            fn names(__prefix: &str, __out: &mut ::std::vec::Vec<::std::string::String>) {}
        }
    }
}

/// The `where` clause of a `WriteFields` impl, the type's own and the
/// write's bound of each of its parameters.
fn write_where(d: &dyn Dialect) -> TokenStream2 {
    let c = d.container();
    let (krate, marker) = (d.krate(), d.marker());
    emit::where_clause(c, |_| quote! { #krate::Write<#marker> })
}

/// The keys it writes, and each flattened field's check that no field
/// before it writes one of its too: what a write refuses before writing a
/// key twice ([`emit::keys`], the write's names, the tag's alone where
/// `tag` names one).
fn written_keys(d: &dyn Dialect, fields: &[Field], tag: Option<&str>) -> (TokenStream2, TokenStream2, TokenStream2) {
    let c = d.container();
    let (krate, marker) = (d.krate(), d.marker());
    emit::keys(
        c,
        fields,
        &quote! { #krate::__private },
        &quote! { 'static },
        |ty, _life| quote! { <#ty as #krate::__private::WriteFields<#marker>> },
        d.spec().int_keys,
        tag,
        Names::Write,
    )
}

/// `WriteFields` for a struct of named fields — and, where the format
/// counts a map's pairs before writing them, a `CountFields` of it beside,
/// in an impl of its own as a supertrait's members are — and a statement
/// its write begins with ([`emit::keys`]). `access` says how a field is
/// reached, `self`'s or a pattern binding's.
pub fn write_fields_impl(d: &dyn Dialect, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2) -> (TokenStream2, TokenStream2) {
    let c = d.container();
    let (krate, marker, out) = (d.krate(), d.marker(), d.out());
    let name = &c.ident;
    let (impl_generics, ty_generics, _) = c.input.generics.split_for_impl();
    let where_clause = write_where(d);
    let (keys, checks, held) = written_keys(d, fields, None);
    let (count, stmts) = d.written(fields, access, None);
    let counted = count.map(|count| {
        quote! {
            impl #impl_generics #krate::__private::CountFields<#marker> for #name #ty_generics #where_clause {
                #[inline]
                fn count(&self) -> usize {
                    #count
                }
            }
        }
    });
    let begin = d.write_begin();
    let allow = d.write_allow();
    let fields_impl = quote! {
        #checks
        impl #impl_generics #krate::__private::WriteFields<#marker> for #name #ty_generics #where_clause {
            #keys
            #[inline(always)]
            #[allow(#allow)]
            fn write_fields(&self, out: &mut #out, __prefix: &str) -> ::core::result::Result<(), #krate::Error> {
                #begin
                #stmts
                ::core::result::Result::Ok(())
            }
        }
        #counted
    };
    (fields_impl, held)
}

/// `WriteFields` for an enum with `tag`, flattened into a struct: the tag
/// pair, its key after the prefix, then the variant's — and, where the
/// format counts, a `CountFields` beside. `access` says how a variant's
/// field is reached, a pattern binding's.
pub fn tagged_write_fields(d: &dyn Dialect, vars: &[Var], tag: &str, access: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let c = d.container();
    let (krate, marker, out) = (d.krate(), d.marker(), d.out());
    let name = &c.ident;
    let (impl_generics, ty_generics, _) = c.input.generics.split_for_impl();
    let where_clause = write_where(d);
    // The keys every variant writes beside the tag — the union, as the
    // read's `Fields` holds it: only one variant is written, so no field
    // of another's is a key this writes twice. The checks are each
    // variant's, in `variant_keys`.
    let all: Vec<Field> = vars.iter().flat_map(|v| v.shape.fields().iter().cloned()).collect();
    let (keys, _, _) = written_keys(d, &all, Some(tag));
    let error = quote! { #krate::Error };
    let (mut counts, mut writes) = (Vec::new(), Vec::new());
    let mut counted = false;
    for v in vars {
        let (vident, vname) = (&v.ident, &v.name);
        let (guard, pat, text, fields) = match Container::holds_name(v) {
            // The name it holds is the tag's, written in its place:
            // refused where a variant is read by it.
            true => (c.other_guard(&error), quote! { (__n) }, quote! { ::core::convert::AsRef::<str>::as_ref(__n) }, &[][..]),
            false => (quote! {}, emit::bind(v), quote! { #vname }, v.shape.fields()),
        };
        let named = d.tag_written(v, &text);
        let (count, stmts) = d.written(fields, access, Some((tag, &named)));
        if let Some(count) = count {
            counted = true;
            counts.push(quote! { #name::#vident #pat => #count, });
        }
        writes.push(quote! { #name::#vident #pat => { #guard #stmts } });
    }
    let skipped = c.skipped_arms(&error);
    let skipped_count = match c.skipped().is_empty() {
        true => quote! {},
        false => quote! { _ => 0usize, },
    };
    let counted = counted.then(|| {
        quote! {
            impl #impl_generics #krate::__private::CountFields<#marker> for #name #ty_generics #where_clause {
                #[allow(unused_variables)]
                fn count(&self) -> usize {
                    match self { #(#counts)* #skipped_count }
                }
            }
        }
    });
    let begin = d.write_begin();
    let allow = d.write_allow();
    quote! {
        impl #impl_generics #krate::__private::WriteFields<#marker> for #name #ty_generics #where_clause {
            #keys
            #[allow(#allow)]
            fn write_fields(&self, out: &mut #out, __prefix: &str) -> ::core::result::Result<(), #krate::Error> {
                #begin
                match self {
                    #(#writes)*
                    #skipped
                }
                ::core::result::Result::Ok(())
            }
        }
        #counted
    }
}
