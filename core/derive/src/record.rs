//! A derive for a format whose structs are maps or arrays: what
//! `#[derive(ReadMsgpack)]`, `ReadCbor`, `ReadBson` and `ReadToml` are,
//! and their `Write` twins. The attributes are [`crate::model`]'s.
//!
//! A struct of named fields is written as a map from its fields' names
//! (or integer `key`s) to their values, or under `array` as an array of
//! the values in order; it is read from either. A `None` is left out of
//! a map unless the field is `keep_none`, and so is a field whose
//! `skip_if` says so; the map's count is the fields written, counted
//! before they are; in CBOR the pairs are in the order of their keys'
//! encodings' bytes, sorted at expansion (RFC 8949 §4.2.1), elsewhere in
//! the fields' order. An absent field is its `default`, `None` for an
//! `Option`, and otherwise an error; a key no field has is skipped,
//! kept by a `rest` field, or under `deny_unknown` refused.
//!
//! A `flatten` field's fields are the map's own, each name after the
//! field's `prefix`: every struct derived here also has the hidden
//! `parso_format::Fields` and `WriteFields`, by which
//! the key loop of a struct it is flattened into offers it each key its
//! own fields do not take, one at a time, the value read where it
//! stands. Nothing is buffered.
//!
//! A tuple struct of one field is that field's value, of more an array
//! of them, a unit struct the format's null; `transparent` makes a
//! struct of one field its value, and `from`, `try_from` and `into` a
//! type read and written as another.
//!
//! An enum is written as `serde` writes one: a variant of no fields as
//! its name (or its `index` where the format's keys may be integers),
//! any other as a map of one pair, the name and what it holds. With
//! `tag = "type"` a variant is a map of its fields and the tag, read by
//! finding the tag first and then reading the map again from its start;
//! `untagged`, the first variant whose payload reads, of those whose
//! `Read::KINDS` take the kind of value ahead, the tries a level of
//! nesting and what they read again bounded, their order held by
//! `Read::WRITTEN` against `Read::KINDS` — and, where the text kind is
//! all a pair shares, by `Read::TEXT` against `Read::TEXT`, the
//! languages of what they read. A name no variant has is
//! the `other` variant where one is. An enum of unit variants alone says
//! its `Read::TEXT`: the trie of its names and `alias`es, `exact`, so
//! beside a text adapter's language it is told apart by name.
//!
//! What is emitted calls the crate that [`Format`] names, which is to
//! have, `Marker` being its type that is the format,
//! `parso_format::Format` with `Reader<'i> = Reader<'i>`,
//! `Error = Error` and `WriteError = Error`:
//!
//! ```text
//! krate::{Format, Key, Read, ReadAs, Write, WriteAs, Marker, Error, Reader, Record}, Key and Record parso-core's
//! krate::Got, krate::__private::{kind, lang, Fields, WriteFields, Rest, FromBytes, ToBytes, write_raw}
//! Reader: Clone
//! Reader::{pos, value, skip_value, begin_record, more, key, raw_since,
//!          begin_array_of, end_array_of, begin_variant -> (Key, bool), end_variant,
//!          value_kind -> u16, enter_untagged, exit_untagged, retry(&mark, error)}
//! krate::grammar::put::{map, array}(out, len), krate::grammar::put::str(out, text)
//! ```

use crate::emit;
use crate::model::{self, trait_lifetime, Body, Container, Direction, Field, Layout, Repr, Shape, Spec, Tagging, Var};
use crate::untagged::{Leaf, Pair};
use parso_core::re::Re;
use parso_core::LangTables;
use proc_macro2::{Literal, TokenStream as TokenStream2};
use quote::{format_ident, quote, ToTokens as _};
use syn::{DeriveInput, Ident};

/// The format a derive is for.
pub struct Format {
    /// Its name in Cargo, `parso-msgpack`.
    pub package: &'static str,
    /// Its module in the facade, `msgpack`.
    pub module: &'static str,
    /// Its crate, as emitted code names it: `::parso_msgpack`, or the
    /// type's own `crate = path` where it says one (see
    /// [`Container::krate`], which a container-holding caller resolves).
    pub krate: TokenStream2,
    /// Its name: the type in that crate that is the format,
    /// `parso_format::Format`, as `Msgpack`; and the derives' after
    /// `Read` and `Write`, `ReadMsgpack` and `WriteMsgpack`.
    pub name: &'static str,
    /// The format, as the crate that derives it says it: what the model
    /// and this emission ask of the format, its attributes among them.
    pub spec: &'static Spec,
}

impl Format {
    /// The type that is the format: `::parso_msgpack::Msgpack`.
    fn marker(&self) -> TokenStream2 {
        let (krate, name) = (&self.krate, Ident::new(self.name, proc_macro2::Span::call_site()));
        quote! { #krate::#name }
    }

    fn read(&self, life: &TokenStream2) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Read<#life, #marker> }
    }

    fn write(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Write<#marker> }
    }

    fn write_fn(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { #krate::Write::<#marker>::write }
    }

    fn out(&self) -> TokenStream2 {
        let (krate, marker) = (&self.krate, self.marker());
        quote! { <#marker as #krate::Format>::Writer }
    }
}

/// `#[derive(Read…)]` of `format` whole, the error beside a stand-in
/// where it refuses the type.
pub fn derive_read(input: TokenStream2, format: &Format) -> TokenStream2 {
    crate::with_stand_in(input, |input| expand_read(input, format), |input| read_stand_in(input, format))
}

/// `#[derive(Write…)]` of `format` whole, as [`derive_read`].
pub fn derive_write(input: TokenStream2, format: &Format) -> TokenStream2 {
    crate::with_stand_in(input, |input| expand_write(input, format), |input| write_stand_in(input, format))
}

fn parse(input: TokenStream2, format: &Format, dir: Direction) -> syn::Result<Container> {
    let input: DeriveInput = syn::parse2(input)?;
    model::parse(&input, format.spec, dir)
}

/// What the emission of one derive works with.
struct Gen<'a> {
    f: &'a Format,
    c: &'a Container,
    life: syn::Lifetime,
}

/// The local a field's slot is bound to.
fn slot(i: usize) -> Ident {
    format_ident!("__f{}", i)
}

/// The language of text a container reads, its `Read::TEXT` where the
/// type says no less than the trait's every text: an enum of unit
/// variants alone, read by their names, says its names and `alias`es —
/// [`names_tables`], a trie of them — and every other type says
/// nothing, `None`, every text being a superset of what it reads. What
/// the second stage of an untagged enum's order check walks a leaf of
/// the type against the other's, so a keyword beside a text adapter is
/// told apart by name.
fn names_text(c: &Container, krate: &TokenStream2) -> Option<TokenStream2> {
    let tables = names_tables(c)?;
    let (classes, trans, accept) = (&tables.classes[..], &tables.trans[..], &tables.accept[..]);
    let (n_trans, n_accept, width) = (trans.len(), accept.len(), tables.width);
    let lang = quote! { #krate::__private::lang };
    // The rows are consts in the const's own block: a `Lang` is read in
    // const evaluation — a leaf told apart by what it reads is checked
    // there — and a constant cannot refer to a static.
    Some(quote! {
        const TEXT: #lang::Lang = {
            const __PARSO_NAMES_CLASSES: [u8; 256] = [#(#classes),*];
            const __PARSO_NAMES_TRANS: [u16; #n_trans] = [#(#trans),*];
            const __PARSO_NAMES_ACCEPT: [bool; #n_accept] = [#(#accept),*];
            #lang::Lang { classes: &__PARSO_NAMES_CLASSES, trans: &__PARSO_NAMES_TRANS, width: #width, accept: &__PARSO_NAMES_ACCEPT, exact: true }
        };
    })
}

/// The trie of an enum of unit variants alone, read by their names: its
/// names and `alias`es as the tables a `Lang` holds, exactly the texts
/// it reads — built as `lang;` builds a parser's. `None` for any other
/// type: an `other` variant reads any name; a type read `from` or
/// `try_from` another reads what that one reads, its own to say; and a
/// trie past what the tables address — more states and classes together
/// than a `u16` transition names — is left unsaid too.
fn names_tables(c: &Container) -> Option<LangTables> {
    let Body::Enum { vars, repr: Repr::Tagged { tagging: Tagging::External, .. }, .. } = &c.body else { return None };
    if c.from.is_some() || c.try_from.is_some() || vars.is_empty() || !vars.iter().all(|v| matches!(v.shape, Shape::Unit) && !v.other) {
        return None;
    }
    let names = vars.iter().flat_map(|v| v.read_names()).map(|n| Re::string(n.chars()));
    LangTables::of(&Re::union_all(names))
}

impl Gen<'_> {
    fn krate(&self) -> &TokenStream2 {
        &self.f.krate
    }

    /// `<ty as Fields<'i, Marker>>`.
    fn fields_of(&self, ty: &syn::Type) -> TokenStream2 {
        let (krate, marker, life) = (self.krate(), self.f.marker(), &self.life);
        quote! { <#ty as #krate::__private::Fields<#life, #marker>> }
    }

    /// An expression, a `Result`, reading the field's value at the cursor.
    fn read_value(&self, f: &Field) -> TokenStream2 {
        let (krate, ty, marker) = (self.krate(), &f.ty, self.f.marker());
        let life = &self.life;
        let life = &quote! { #life };
        // The read of a type as this format emits it: a `Result` of it.
        let read = |ty: &syn::Type| quote! { cur.value::<#ty>() };
        if let Some(read) = emit::custom_read(
            f,
            krate,
            life,
            &marker,
            read,
            |from| quote! { cur.value::<#krate::Spanned<#from>>() },
            false,
        ) {
            match (f.optional(), self.f.spec.null) {
                // What the `Option` holds is read so; a null is `None`.
                (true, true) => quote! {
                    if cur.value_kind() == #krate::__private::kind::NULL {
                        cur.value::<()>().map(|()| ::core::option::Option::None)
                    } else {
                        #read.map(::core::option::Option::Some)
                    }
                },
                (true, false) => quote! { #read.map(::core::option::Option::Some) },
                (false, _) => read,
            }
        } else if let Some(inner) = f.inner_ty.as_ref().filter(|_| f.nested()) {
            // A key there is `Some`, its null the inner `None`.
            quote! { cur.value::<#inner>().map(::core::option::Option::Some) }
        } else {
            quote! { cur.value::<#ty>() }
        }
    }

    /// The field's value read, an error said in it.
    fn read_in_field(&self, f: &Field) -> TokenStream2 {
        let (read, name) = (self.read_value(f), &f.name);
        quote! { #read.map_err(|e| e.in_field(#name))? }
    }

    /// The kinds of value a `()` is read as, `<() as Read>::KINDS`:
    /// what [`emit::shape_kinds`] is told a unit's are.
    fn unit_kinds(&self) -> TokenStream2 {
        let read = self.read_trait();
        quote! { <() as #read>::KINDS }
    }

    /// The kinds of value a `()` writes, `<() as Read>::WRITTEN`: what
    /// [`emit::shape_written`] is told a unit's are.
    fn unit_written(&self) -> TokenStream2 {
        let read = self.read_trait();
        quote! { <() as #read>::WRITTEN }
    }

    /// `<#ty as Read<'i, Marker>>`, the trait the kinds helpers take.
    fn read_trait(&self) -> TokenStream2 {
        let life = &self.life;
        self.f.read(&quote! { #life })
    }

    /// A statement writing the value `access`, a reference, is.
    fn write_value(&self, f: &Field, access: &TokenStream2) -> TokenStream2 {
        let (krate, write, marker) = (self.krate(), self.f.write_fn(), self.f.marker());
        // The write of a value of the type a field is `into`: this
        // format's `Write` of it.
        let custom = |v: &TokenStream2| emit::custom_write(f, krate, &marker, v, |_, held| quote! { #write(&#held, out)?; });
        if let Some(one) = custom(&quote! { __v }) {
            match (f.optional(), self.f.spec.null) {
                (true, true) => quote! {
                    match #access {
                        ::core::option::Option::Some(__v) => { #one }
                        ::core::option::Option::None => #write(&(), out)?,
                    }
                },
                (true, false) => quote! {
                    if let ::core::option::Option::Some(__v) = #access {
                        #one
                    }
                },
                (false, _) => custom(access).expect("one"),
            }
        } else {
            quote! { #write(#access, out)?; }
        }
    }

    /// The field's key written, after the `__prefix` in scope.
    fn write_key(&self, f: &Field) -> TokenStream2 {
        let krate = self.krate();
        let write = self.f.write_fn();
        match f.key {
            Some(n) => {
                let n = Literal::i64_suffixed(n);
                quote! { #write(&#n, out)?; }
            }
            None => {
                let name = &f.name;
                quote! {
                    if __prefix.is_empty() {
                        #krate::grammar::put::str(out, #name)?;
                    } else {
                        #krate::grammar::put::str(out, &[__prefix, #name].concat())?;
                    }
                }
            }
        }
    }

    /// What a field absent from the input is, where nothing named it:
    /// this format's error, `missing_after` at `__at`, under `__prefix`.
    fn absent(&self, f: &Field, default: bool) -> TokenStream2 {
        let krate = self.krate();
        emit::absent(f, default, |name| {
            quote! {
                return ::core::result::Result::Err(#krate::Error::missing_after(__at, __prefix, #name))
            }
        })
    }

    // ---- read: the key loop's pieces --------------------------------

    /// The type of each slot: an `Option` of a keyed field's type, a
    /// flattened field's own slots; skipped and kept fields have none.
    fn slot_tys(&self, fields: &[Field]) -> Vec<TokenStream2> {
        fields
            .iter()
            .filter(|f| f.slotted())
            .map(|f| {
                let ty = &f.ty;
                if f.flatten().is_some() {
                    let of = self.fields_of(ty);
                    quote! { #of::Slots }
                } else {
                    quote! { ::core::option::Option<#ty> }
                }
            })
            .collect()
    }

    fn slot_inits(&self, fields: &[Field]) -> Vec<TokenStream2> {
        fields
            .iter()
            .filter(|f| f.slotted())
            .map(|f| {
                if f.flatten().is_some() {
                    let of = self.fields_of(&f.ty);
                    quote! { #of::slots() }
                } else {
                    quote! { ::core::option::Option::None }
                }
            })
            .collect()
    }

    /// The slots' locals, in order.
    fn slot_names(fields: &[Field]) -> Vec<Ident> {
        (0..fields.iter().filter(|f| f.slotted()).count()).map(slot).collect()
    }

    /// A block that takes `__key` into its field's slot, each slot a
    /// `&mut` local, and is whether it did: the field's own name first,
    /// then each flattened field offered what its prefix begins.
    fn offer_block(&self, fields: &[Field]) -> TokenStream2 {
        let krate = self.krate();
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
                let of = self.fields_of(&f.ty);
                flat.push(quote! {
                    if let ::core::option::Option::Some(__k) = __key.strip(#prefix)
                        && #of::offer(#s, __k, __key_at, cur)?
                    {
                        break '__offer true;
                    }
                });
                continue;
            }
            let pats: Vec<TokenStream2> = match f.key {
                Some(n) => {
                    let n = Literal::i64_unsuffixed(n);
                    std::iter::once(quote! { #krate::Key::Int(#n) })
                        .chain(f.aliases.iter().map(|a| {
                            let a = Literal::byte_string(a.as_bytes());
                            quote! { #krate::Key::Text(#a) }
                        }))
                        .collect()
                }
                None => f
                    .read_names()
                    .map(|n| {
                        let n = Literal::byte_string(n.as_bytes());
                        quote! { #krate::Key::Text(#n) }
                    })
                    .collect(),
            };
            let (name, read) = (&f.name, self.read_in_field(f));
            arms.push(quote! {
                #(#pats)|* => {
                    if #s.is_some() {
                        return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #name));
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

    /// The value built from the slots, each a local by value: `path {
    /// member: value, … }`. `__at` and `__prefix` are in scope.
    fn build(&self, path: TokenStream2, fields: &[Field]) -> TokenStream2 {
        let krate = self.krate();
        let members = |default: bool| {
            let mut k = 0usize;
            let members = fields.iter().map(|f| {
                let member = &f.member;
                if f.rest() {
                    return quote! { #member: #krate::__private::Rest::new() };
                }
                if f.skip() {
                    let absent = self.absent(f, default);
                    return quote! { #member: #absent };
                }
                let s = slot(k);
                k += 1;
                if let Some(prefix) = f.flatten() {
                    let of = self.fields_of(&f.ty);
                    return quote! { #member: #of::finish(#s, cur, __at, &[__prefix, #prefix].concat())? };
                }
                let absent = self.absent(f, default);
                quote! {
                    #member: match #s {
                        ::core::option::Option::Some(__v) => __v,
                        ::core::option::Option::None => #absent,
                    }
                }
            });
            quote! { #path { #(#members),* } }
        };
        let default = self.c.default();
        let slots: Vec<TokenStream2> =
            fields.iter().filter(|f| f.slotted()).enumerate().filter(|(_, f)| f.read_alone()).map(|(k, _)| slot(k).into_token_stream()).collect();
        let built = emit::with_default(default, fields, &slots, members);
        quote! {{ #built }}
    }

    /// What is done with a key no field took: kept, refused or skipped.
    /// `names` pushes every name the record is read by, for a refusal.
    fn unknown(&self, rest: Option<&Field>, names: TokenStream2, skip_keys: &[String]) -> TokenStream2 {
        let krate = self.krate();
        let skips = skip_keys.iter().map(|k| {
            let k = Literal::byte_string(k.as_bytes());
            quote! { if let #krate::Key::Text(#k) = __key { cur.skip_value()?; continue; } }
        });
        let tail = if rest.is_some() {
            quote! {
                cur.skip_value()?;
                let __name: &[u8] = match __key {
                    #krate::Key::Text(__t) => __t,
                    _ => b"",
                };
                __rest.push(__name, cur.raw_since(__key_at));
            }
        } else if self.c.deny_unknown {
            quote! {
                if let #krate::Key::Other = __key {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__key_at, "a field's name", "a key that is not text"));
                }
                let __span = cur.key_span(__key_at, &__key);
                if let #krate::Key::Int(_) = __key {
                    return ::core::result::Result::Err(#krate::Error::unknown(__key_at, "field", __key.shown()).with_span(__span));
                }
                let mut __names: ::std::vec::Vec<::std::string::String> = ::std::vec::Vec::new();
                #names
                return ::core::result::Result::Err(#krate::Error::unknown_near(__key_at, "field", &__key.shown(), &__names).with_span(__span));
            }
        } else {
            quote! {
                cur.skip_value()?;
            }
        };
        quote! { #(#skips)* #tail }
    }

    /// Statements pushing the names of `fields` onto `__names`, each after `__prefix`.
    fn names(&self, fields: &[Field]) -> TokenStream2 {
        let each = fields.iter().filter(|f| f.slotted()).map(|f| {
            if let Some(prefix) = f.flatten() {
                let of = self.fields_of(&f.ty);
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

    /// Reading by place into the slots, each a `&mut` local.
    fn by_place(&self, fields: &[Field], shown: &str) -> TokenStream2 {
        let krate = self.krate();
        if fields.iter().any(|f| f.flatten().is_some()) {
            return quote! {
                return ::core::result::Result::Err(#krate::Error::mismatch(__at, "a map, which a struct with flattened fields is read from", "an array"));
            };
        }
        let mut k = 0usize;
        let mut places = 0usize;
        let mut each = Vec::new();
        for f in fields {
            if f.placed() {
                // A field skipped this direction alone, read by its
                // place: the value consumed and dropped, so the places
                // after it stay theirs.
                places += 1;
                each.push(quote! {
                    if cur.more(&mut __items)? {
                        cur.skip_value()?;
                    }
                });
                continue;
            }
            if !f.slotted() {
                continue;
            }
            places += 1;
            let s = slot(k);
            k += 1;
            let read = self.read_in_field(f);
            each.push(quote! {
                if cur.more(&mut __items)? {
                    *#s = ::core::option::Option::Some(#read);
                }
            });
        }
        // The count is exact where the fields are read by place under
        // `array` — or by `deny_unknown`, which always held it exact —
        // and a tuple's fields beside a tag keep the loop their
        // emission always had, an array there being refused ahead.
        let longer = if self.c.deny_unknown || self.c.array() {
            let wanted = format!("an array of {places} for `{shown}`");
            quote! {
                let __end = cur.pos();
                if cur.more(&mut __items)? {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__end, #wanted, "a longer one"));
                }
            }
        } else {
            quote! { while cur.more(&mut __items)? { cur.skip_value()?; } }
        };
        quote! { #(#each)* #longer }
    }

    /// The `Record::Array` arm of a record's read, `bind` taking the
    /// slots its fields are read into: by place under `array` or where
    /// they are a tuple's, and any other struct an array is not — a
    /// map is, the container's `expecting` saying what it is where the
    /// type says one.
    fn array_arm(&self, fields: &[Field], shown: &str, bind: TokenStream2, tuple: bool) -> TokenStream2 {
        let krate = self.krate();
        if self.c.array() || tuple {
            let by_place = self.by_place(fields, shown);
            quote! {{ #bind #by_place }}
        } else {
            let wanted = self.c.expecting.as_deref().unwrap_or("a map");
            quote! {{ return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, "an array")); }}
        }
    }

    /// A record read inline, a struct variant's: the expression that is it.
    /// `tuple` says the fields are a tuple's, which an array holds by
    /// place as it always did.
    fn record_inline(&self, path: TokenStream2, fields: &[Field], shown: &str, skip_keys: &[String], tuple: bool) -> TokenStream2 {
        let krate = self.krate();
        let tys = self.slot_tys(fields);
        let inits = self.slot_inits(fields);
        let names = Self::slot_names(fields);
        let offer = self.offer_block(fields);
        let all = self.names(fields);
        let unknown = self.unknown(None, all, skip_keys);
        let array = self.array_arm(fields, shown, quote! { let ( #(#names,)* ) = &mut __s; }, tuple);
        let build = self.build(path, fields);
        quote! {{
            let __at = cur.pos();
            let __prefix = "";
            let mut __s: ( #(#tys,)* ) = ( #(#inits,)* );
            match cur.begin_record()? {
                (#krate::Record::Map, mut __items) => {
                    while cur.more(&mut __items)? {
                        let __key_at = cur.pos();
                        let __key = cur.key()?;
                        let __taken = {
                            let ( #(#names,)* ) = &mut __s;
                            #offer
                        };
                        if !__taken {
                            #unknown
                        }
                    }
                }
                (#krate::Record::Array, mut __items) => #array
            }
            let ( #(#names,)* ) = __s;
            #build
        }}
    }

    /// What a variant or a tuple struct holds, read: `path` and its fields.
    fn read_shape(&self, path: TokenStream2, shape: &Shape, shown: &str, skip_keys: &[String]) -> TokenStream2 {
        match shape {
            Shape::Unit => {
                let read = self.read_trait();
                quote! {{
                <() as #read>::read(cur)?;
                #path {}
            }}
            }
            Shape::Tuple(fields) => {
                // A field skipped this direction alone is still a place:
                // its value read and dropped, so the places after it stay
                // theirs.
                let read: Vec<&Field> = fields.iter().filter(|f| !f.skip() || f.placed()).collect();
                let members = fields.iter().map(|f| {
                    let member = &f.member;
                    if f.skip() {
                        let d = f.place_default();
                        match f.placed() {
                            true => quote! { #member: { cur.skip_value()?; #d } },
                            false => quote! { #member: #d },
                        }
                    } else {
                        let r = self.read_value(f);
                        quote! { #member: #r? }
                    }
                });
                if read.len() == 1 {
                    quote! { #path { #(#members),* } }
                } else {
                    let n = read.len();
                    quote! {{
                        cur.begin_array_of(#n)?;
                        let __tuple = #path { #(#members),* };
                        cur.end_array_of(#n)?;
                        __tuple
                    }}
                }
            }
            Shape::Named(fields) => self.record_inline(path, fields, shown, skip_keys, false),
        }
    }

    // ---- read: the whole impls --------------------------------------

    fn read_impl(&self) -> TokenStream2 {
        let c = self.c;
        let (krate, life) = (self.krate(), &self.life);
        let name = &c.ident;
        let read_trait = self.read_trait();
        let echoed = model::echoed_params(&c.input.generics);
        let (_, ty_generics, _) = c.input.generics.split_for_impl();
        let where_clause = emit::where_clause(c, |_| quote! { #read_trait });
        let header = quote! { impl<#life #(, #echoed)*> };
        let mut fields_impl = quote! {};
        let (mut vchecks, mut vheld) = (quote! {}, quote! {});
        let (ints, marker) = (self.f.spec.int_keys, self.f.marker());
        let kind = quote! { #krate::__private::kind };
        let kinds = emit::container_kinds(
            c,
            krate,
            &read_trait,
            &self.unit_kinds(),
            // A variant of no fields may be named by an integer, where
            // the format's keys may be one: a number names it too.
            &quote! { #kind::TEXT | #kind::NUMBER | #kind::MAP },
            false,
        );
        let written = emit::container_written(
            c,
            krate,
            &read_trait,
            &self.unit_written(),
            // Written, a variant is named by text, or by an integer
            // where the format's keys may be one, and what it holds is
            // the map of one pair.
            &quote! { #kind::TEXT | #kind::INT | #kind::MAP },
            false,
        );
        let via = emit::read_via(c, &read_trait, &quote! { #krate::Error }, &quote! { cur.pos() }, &quote! { __at..cur.pos() });
        // The language of text the type reads, where the type says no
        // less than the trait's every text.
        let text = names_text(c, krate);
        let body = if let Some(via) = via {
            via
        } else {
            match &c.body {
                Body::Struct { shape, layout, .. } => match layout {
                    Layout::Newtype(at) => emit::newtype_read(c, &shape.fields()[*at], |f| match f.placed() {
                        // Its value read and dropped, the field its default.
                        true => {
                            let d = f.place_default();
                            quote! { { cur.skip_value()?; #d } }
                        }
                        false => {
                            let r = self.read_value(f);
                            quote! { #r? }
                        }
                    }),
                    _ => match shape {
                        Shape::Named(fields) => {
                            let held;
                            (fields_impl, held) = self.fields_impl(fields, &header, &ty_generics, &where_clause);
                            let read = self.struct_read(fields);
                            quote! { #held #read }
                        }
                        shape => {
                            let v = self.read_shape(quote! { Self }, shape, &name.to_string(), &[]);
                            quote! { ::core::result::Result::Ok(#v) }
                        }
                    },
                },
                Body::Enum { vars, .. } => {
                    // The keys' checks of the struct variants that have
                    // a flattened field, each variant's alone, and under
                    // a `tag` the tag's assert against what they read.
                    (vchecks, vheld) = model::variant_keys(
                        c,
                        vars,
                        &quote! { #krate::__private },
                        &quote! { #life },
                        |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #marker>> },
                        ints,
                        match c.tagging() {
                            Tagging::Internal(tag) => Some(tag.as_str()),
                            _ => None,
                        },
                        model::Names::Read,
                    );
                    if let Tagging::Internal(tag) = c.tagging() {
                        fields_impl = self.tagged_fields_impl(vars, tag, &header, &ty_generics, &where_clause);
                    }
                    let v = match c.tagging() {
                        Tagging::External => self.read_external(vars),
                        Tagging::Internal(tag) => self.read_internal(vars, tag),
                        Tagging::Adjacent(tag, content) => self.read_adjacent(vars, tag, content),
                        Tagging::Untagged => self.read_untagged(vars),
                    };
                    quote! { ::core::result::Result::Ok(#v) }
                }
            }
        };
        let body = emit::read_validated(c, body, &read_trait, &quote! { #krate::Error }, &quote! { cur.pos() }, &quote! { __at..cur.pos() });
        // The untagged pairs' named verdict consts, beside the impl
        // their `read` names them from.
        let told = match (&c.body, c.tagging(), c.allow_undecided) {
            (Body::Enum { .. }, Tagging::Untagged, false) if !c.untagged.is_empty() => self.told_consts(),
            _ => quote! {},
        };
        quote! {
            #header #read_trait for #name #ty_generics #where_clause {
                const KINDS: u16 = #kinds;
                const WRITTEN: u16 = #written;
                #text
                #[allow(unused_variables, unused_mut, unreachable_code, unused_labels, clippy::all)]
                fn read(cur: &mut #krate::Reader<#life>) -> ::core::result::Result<Self, #krate::Error> {
                    #vheld
                    #body
                }
            }
            #told
            #vchecks
            #fields_impl
        }
    }

    /// `Fields` for a struct of named fields, and a statement its read
    /// begins with (`emit::keys`).
    fn fields_impl(&self, fields: &[Field], header: &TokenStream2, ty_generics: &syn::TypeGenerics, where_clause: &TokenStream2) -> (TokenStream2, TokenStream2) {
        let (krate, life, marker) = (self.krate(), &self.life, self.f.marker());
        let name = &self.c.ident;
        let tys = self.slot_tys(fields);
        let inits = self.slot_inits(fields);
        let names = Self::slot_names(fields);
        let offer = self.offer_block(fields);
        let build = self.build(quote! { Self }, fields);
        let all = self.names(fields);
        let ints = self.f.spec.int_keys;
        let (keys, checks, held) = emit::keys(self.c, fields, &quote! { #krate::__private }, &quote! { #life }, |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #marker>> }, ints, None, model::Names::Read);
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
                    __key: #krate::Key<'_>,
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

    /// A struct of named fields read, through its `Fields`.
    fn struct_read(&self, fields: &[Field]) -> TokenStream2 {
        let (krate, life, marker) = (self.krate(), &self.life, self.f.marker());
        let of = quote! { <Self as #krate::__private::Fields<#life, #marker>> };
        let rest = fields.iter().find(|f| f.rest());
        let names = Self::slot_names(fields);
        let unknown = self.unknown(rest, quote! { #of::names("", &mut __names); }, &[]);
        let (rest_decl, rest_set) = match rest {
            Some(f) => {
                let member = &f.member;
                (quote! { let mut __rest = #krate::__private::Rest::new(); }, quote! { __v.#member = __rest; })
            }
            None => (quote! {}, quote! {}),
        };
        // The slots are locals of their own and the offer is written in
        // the loop, so each slot stays a register's where it can.
        let own: Vec<Ident> = names.iter().map(|n| format_ident!("{}_own", n)).collect();
        let (tys, inits) = (self.slot_tys(fields), self.slot_inits(fields));
        let offer = self.offer_block(fields);
        let array = self.array_arm(fields, &self.c.ident.to_string(), quote! { let ( #(#names,)* ) = ( #(&mut #own,)* ); }, false);
        quote! {
            let __at = cur.pos();
            #( let mut #own: #tys = #inits; )*
            #rest_decl
            match cur.begin_record()? {
                (#krate::Record::Map, mut __items) => {
                    while cur.more(&mut __items)? {
                        let __key_at = cur.pos();
                        let __key = cur.key()?;
                        let __taken = {
                            let ( #(#names,)* ) = ( #(&mut #own,)* );
                            #offer
                        };
                        if !__taken {
                            #unknown
                        }
                    }
                }
                (#krate::Record::Array, mut __items) => #array
            }
            let mut __v = #of::finish(( #(#own,)* ), cur, __at, "")?;
            #rest_set
            ::core::result::Result::Ok(__v)
        }
    }

    /// The patterns a variant's name is read by.
    fn var_pats(&self, v: &Var) -> Vec<TokenStream2> {
        let krate = self.krate();
        let mut pats: Vec<TokenStream2> = v
            .read_names()
            .map(|n| {
                let n = Literal::byte_string(n.as_bytes());
                quote! { #krate::Key::Text(#n) }
            })
            .collect();
        if let Some(i) = v.index
            && self.f.spec.int_keys
        {
            let i = Literal::i64_unsuffixed(i);
            pats.push(quote! { #krate::Key::Int(#i) });
        }
        pats
    }

    /// The patterns of the text key `key` and of its `aliases`.
    fn text_keys(&self, key: &str, aliases: &[String]) -> TokenStream2 {
        let krate = self.krate();
        let each = std::iter::once(key).chain(aliases.iter().map(String::as_str)).map(|k| {
            let k = Literal::byte_string(k.as_bytes());
            quote! { #krate::Key::Text(#k) }
        });
        quote! { #(#each)|* }
    }

    /// The arm for a name no variant has: the `other` variant, or
    /// [`emit::unknown_variant`]'s refusal.
    fn unknown_variant(&self, vars: &[Var], held: bool) -> TokenStream2 {
        let krate = self.krate();
        let name = &self.c.ident;
        if let Some(o) = vars.iter().find(|v| v.other) {
            let id = &o.ident;
            let skip = held.then(|| quote! { if __held { cur.skip_value()?; } });
            let value = match Container::holds_name(o) {
                true => quote! { #name::#id(::core::convert::From::from(__other.shown())) },
                false => quote! { #name::#id },
            };
            return quote! { __other => { #skip #value } };
        }
        let error = emit::unknown_variant(self.c, krate, &quote! { __at }, &quote! { &__other.shown() });
        quote! {
            __other => return ::core::result::Result::Err(
                #error,
            ),
        }
    }

    /// `tag = "t", content = "c"`: the tag found first, anywhere in the
    /// map, then the map read again from its start for the content, read
    /// as the variant holds it; a unit variant has none.
    fn read_adjacent(&self, vars: &[Var], tag: &str, content: &str) -> TokenStream2 {
        let wanted = format!("a map with the tag `{tag}`");
        let (krate, life) = (self.krate(), &self.life);
        let name = &self.c.ident;
        let (tag_pat, content_pat) = (self.text_keys(tag, self.c.tag_aliases()), self.text_keys(content, self.c.content_aliases()));
        // A key that is neither the tag nor the content is an unknown
        // field, refused where `deny_unknown` is said: the two names a
        // key may be, for the error to say.
        let key_names = quote! {
            __names.push(::std::string::String::from(#tag));
            __names.push(::std::string::String::from(#content));
        };
        let unknown_key = self.unknown(None, key_names, &[]);
        let missing = match vars.iter().find(|v| v.default) {
            Some(v) => {
                let vname = &v.name;
                quote! { (::std::borrow::Cow::Borrowed(#vname), __at) }
            }
            None => quote! { return ::core::result::Result::Err(#krate::Error::missing(__at, #tag)) },
        };
        let held = vars.iter().filter(|v| !matches!(v.shape, Shape::Unit) && !v.other).map(|v| {
            let vident = &v.ident;
            let value = self.read_shape(quote! { #name::#vident }, &v.shape, &format!("{name}::{vident}"), &[]);
            let pats = v.read_names().map(|n| Literal::byte_string(n.as_bytes()));
            quote! { #(#pats)|* => #value, }
        });
        let units = vars.iter().filter(|v| matches!(v.shape, Shape::Unit) && !v.other).map(|v| {
            let vident = &v.ident;
            let pats = v.read_names().map(|n| Literal::byte_string(n.as_bytes()));
            quote! { (::core::option::Option::None, #(#pats)|*) => #name::#vident, }
        });
        let known = vars.iter().filter(|v| !v.other).flat_map(|v| v.read_names().map(|n| Literal::byte_string(n.as_bytes())).collect::<Vec<_>>());
        let tag_value = self.tag_name(vars);
        let unknown = match vars.iter().find(|v| v.other) {
            Some(o) => {
                let id = &o.ident;
                let value = match Container::holds_name(o) {
                    true => quote! { #name::#id(::core::convert::From::from(::std::string::String::from_utf8_lossy(__other).into_owned())) },
                    false => quote! { #name::#id },
                };
                quote! { __other => { *cur = __mark; cur.skip_value()?; return ::core::result::Result::Ok(#value); } }
            }
            None => {
                let error = emit::unknown_variant(
                    self.c,
                    krate,
                    &quote! { __tag_at },
                    &quote! { &::std::string::String::from_utf8_lossy(__other) },
                );
                quote! {
                    __other => return ::core::result::Result::Err(
                        #error,
                    ),
                }
            }
        };
        quote! {{
            let __mark = ::core::clone::Clone::clone(&*cur);
            let __at = cur.pos();
            let mut __tag: ::core::option::Option<(::std::borrow::Cow<#life, str>, usize)> = ::core::option::Option::None;
            match cur.begin_record()? {
                (#krate::Record::Map, mut __items) => {
                    while cur.more(&mut __items)? {
                        let __key_at = cur.pos();
                        match cur.key()? {
                            #tag_pat => {
                                if __tag.is_some() {
                                    return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #tag));
                                }
                                let __value_at = cur.pos();
                                __tag = ::core::option::Option::Some((#tag_value, __value_at));
                            }
                            #content_pat => cur.skip_value()?,
                            __key => { #unknown_key }
                        }
                    }
                }
                (#krate::Record::Array, _) => {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, "an array"));
                }
            }
            let (__name, __tag_at) = match __tag {
                ::core::option::Option::Some(__found) => __found,
                ::core::option::Option::None => #missing,
            };
            match __name.as_bytes() {
                #(#known)|* => {}
                #unknown
            }
            *cur = __mark;
            let mut __held = ::core::option::Option::None;
            if let (#krate::Record::Map, mut __items) = cur.begin_record()? {
                while cur.more(&mut __items)? {
                    let __key_at = cur.pos();
                    match cur.key()? {
                        #content_pat => {
                            if __held.is_some() {
                                return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #content));
                            }
                            __held = ::core::option::Option::Some(match __name.as_bytes() {
                                #(#held)*
                                _ => {
                                    cur.skip_value()?;
                                    continue;
                                }
                            });
                        }
                        #tag_pat => cur.skip_value()?,
                        __key => { #unknown_key }
                    }
                }
            }
            match (__held, __name.as_bytes()) {
                (::core::option::Option::Some(__v), _) => __v,
                #(#units)*
                (::core::option::Option::None, _) => return ::core::result::Result::Err(#krate::Error::missing(__at, #content)),
            }
        }}
    }

    /// The tag's value, the variant's name: text, or, where a variant has
    /// an `index`, a key, an integer or text, made the name either way
    /// ([`emit::index_tag`]); `__value_at` where it stands.
    fn tag_name(&self, vars: &[Var]) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        match self.f.spec.int_keys && vars.iter().any(|v| v.index.is_some()) {
            false => quote! { cur.value::<::std::borrow::Cow<#life, str>>()? },
            true => emit::index_tag(
                vars,
                &quote! { cur.key()? },
                |v| self.var_pats(v),
                |n| quote! { ::std::borrow::Cow::Borrowed(#n) },
                {
                    let error = emit::unknown_variant(self.c, krate, &quote! { __value_at }, &quote! { &__other.shown() });
                    quote! {
                        __other => return ::core::result::Result::Err(
                            #error,
                        ),
                    }
                },
            )
            .expect("`int_keys` with a variant's `index`: some variant is indexed"),
        }
    }

    /// `Fields` for an enum with `tag`, flattened into a struct: the tag
    /// taken where it stands, and each key a variant reads noted with the
    /// cursor at its value and skipped; at the end of the map the
    /// variant the tag names reads the noted values, from where they
    /// stood, as a struct's `Fields` reads them.
    fn tagged_fields_impl(&self, vars: &[Var], tag: &str, header: &TokenStream2, ty_generics: &syn::TypeGenerics, where_clause: &TokenStream2) -> TokenStream2 {
        let (krate, life, marker) = (self.krate(), &self.life, self.f.marker());
        let name = &self.c.ident;
        let tag_pat = self.text_keys(tag, self.c.tag_aliases());
        let tag_name = self.tag_name(vars);
        let all: Vec<Field> = vars.iter().flat_map(|v| v.shape.fields().iter().cloned()).collect();
        let ints = self.f.spec.int_keys;
        let of = |ty: &syn::Type, life: &TokenStream2| quote! { <#ty as #krate::__private::Fields<#life, #marker>> };
        // Two variants may read one key: only one is read, so the keys'
        // checks are each variant's, made where it is read.
        let (keys, _, _) = emit::keys(self.c, &all, &quote! { #krate::__private }, &quote! { #life }, of, ints, Some(tag), model::Names::Read);
        let missing = match vars.iter().find(|v| v.default) {
            Some(v) => {
                let vname = &v.name;
                quote! { ::std::string::String::from(#vname) }
            }
            None => quote! { return ::core::result::Result::Err(#krate::Error::missing(__at, #tag)) },
        };
        let arms = vars.iter().filter(|v| !v.other).map(|v| {
            let vident = &v.ident;
            let fields = v.shape.fields();
            let names = Self::slot_names(fields);
            let own: Vec<Ident> = names.iter().map(|n| format_ident!("{}_own", n)).collect();
            let (tys, inits) = (self.slot_tys(fields), self.slot_inits(fields));
            let offer = self.offer_block(fields);
            let build = self.build(quote! { #name::#vident }, fields);
            let pats = v.read_names().map(|n| Literal::byte_string(n.as_bytes()));
            quote! {
                #(#pats)|* => {
                    #( let mut #own: #tys = #inits; )*
                    for (__k, __key_at, mut __c) in __pending {
                        let cur = &mut __c;
                        let __key = match &__k {
                            ::core::result::Result::Ok(__t) => #krate::Key::Text(__t),
                            ::core::result::Result::Err(__n) => #krate::Key::Int(*__n),
                        };
                        let ( #(#names,)* ) = ( #(&mut #own,)* );
                        let _ = #offer;
                    }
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
                let error = emit::unknown_variant(self.c, krate, &quote! { __at }, &quote! { &__name });
                quote! { _ => return ::core::result::Result::Err(#error), }
            }
        };
        quote! {
            #header #krate::__private::Fields<#life, #marker> for #name #ty_generics #where_clause {
                #keys
                type Slots = (
                    ::core::option::Option<::std::string::String>,
                    ::std::vec::Vec<(::core::result::Result<::std::vec::Vec<u8>, i64>, usize, #krate::Reader<#life>)>,
                );
                fn slots() -> Self::Slots {
                    (::core::option::Option::None, ::std::vec::Vec::new())
                }
                #[allow(unused_variables, unreachable_code, clippy::all)]
                fn offer(
                    __slots: &mut Self::Slots,
                    __key: #krate::Key<'_>,
                    __key_at: usize,
                    cur: &mut #krate::Reader<#life>,
                ) -> ::core::result::Result<bool, #krate::Error> {
                    if ::core::matches!(__key, #tag_pat) {
                        if __slots.0.is_some() {
                            return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #tag));
                        }
                        let __value_at = cur.pos();
                        __slots.0 = ::core::option::Option::Some(::std::string::String::from(#tag_name));
                        return ::core::result::Result::Ok(true);
                    }
                    let __k = match __key {
                        _ if !<Self as #krate::__private::Fields<#life, #marker>>::KEYS.has(__key) => return ::core::result::Result::Ok(false),
                        #krate::Key::Text(__t) => ::core::result::Result::Ok(__t.to_vec()),
                        #krate::Key::Int(__n) => ::core::result::Result::Err(__n),
                        _ => return ::core::result::Result::Ok(false),
                    };
                    __slots.1.push((__k, __key_at, ::core::clone::Clone::clone(&*cur)));
                    cur.skip_value()?;
                    ::core::result::Result::Ok(true)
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

    fn read_external(&self, vars: &[Var]) -> TokenStream2 {
        let krate = self.krate();
        let name = &self.c.ident;
        let arms = vars.iter().map(|v| {
            let vident = &v.ident;
            let shown = format!("{name}::{vident}");
            let holds = !matches!(v.shape, Shape::Unit);
            let (wanted, found) = if holds {
                (format!("a map of `{shown}`'s name to its value"), "its name alone")
            } else {
                (format!("`{shown}`'s name alone"), "a map of its name to a value")
            };
            let value = match &v.shape {
                Shape::Unit => quote! { #name::#vident },
                shape => self.read_shape(quote! { #name::#vident }, shape, &shown, &[]),
            };
            let pats = self.var_pats(v);
            quote! {
                #(#pats)|* => {
                    if __held != #holds {
                        return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, #found));
                    }
                    #value
                }
            }
        });
        let unknown = self.unknown_variant(vars, true);
        quote! {{
            let __at = cur.pos();
            let (__name, __held) = cur.begin_variant()?;
            let __variant = match __name {
                #(#arms)*
                #unknown
            };
            cur.end_variant(__held)?;
            __variant
        }}
    }

    fn read_internal(&self, vars: &[Var], tag: &str) -> TokenStream2 {
        let wanted = format!("a map with the tag `{tag}`");
        let (krate, life) = (self.krate(), &self.life);
        let name = &self.c.ident;
        let tag_pat = self.text_keys(tag, self.c.tag_aliases());
        // A map without the tag is the `default` variant, where one is.
        let missing = match vars.iter().find(|v| v.default) {
            Some(v) => {
                let vname = &v.name;
                quote! { (::std::borrow::Cow::Borrowed(#vname), __at) }
            }
            None => quote! { return ::core::result::Result::Err(#krate::Error::missing(__at, #tag)) },
        };
        let arms = vars.iter().map(|v| {
            let vident = &v.ident;
            let shown = format!("{name}::{vident}");
            let value = self.record_inline(quote! { #name::#vident }, v.shape.fields(), &shown, &[tag.to_owned()], matches!(v.shape, Shape::Tuple(_)));
            let pats = v.read_names().map(|n| Literal::byte_string(n.as_bytes()));
            quote! { #(#pats)|* => #value, }
        });
        let unknown = match vars.iter().find(|v| v.other) {
            Some(o) => {
                let id = &o.ident;
                let value = match Container::holds_name(o) {
                    true => quote! { #name::#id(::core::convert::From::from(::std::string::String::from_utf8_lossy(__other).into_owned())) },
                    false => quote! { #name::#id },
                };
                quote! { __other => { cur.skip_value()?; #value } }
            }
            None => {
                let error = emit::unknown_variant(
                    self.c,
                    krate,
                    &quote! { __tag_at },
                    &quote! { &::std::string::String::from_utf8_lossy(__other) },
                );
                quote! {
                    __other => return ::core::result::Result::Err(
                        #error,
                    ),
                }
            }
        };
        if self.f.spec.int_keys && vars.iter().any(|v| v.index.is_some()) {
            return self.read_internal_by_index(vars, tag);
        }
        quote! {{
            let __mark = ::core::clone::Clone::clone(&*cur);
            let __at = cur.pos();
            // A `Cow`: text in chunks, as CBOR may write a tag, is read too.
            let mut __tag: ::core::option::Option<(::std::borrow::Cow<#life, str>, usize)> = ::core::option::Option::None;
            match cur.begin_record()? {
                (#krate::Record::Map, mut __items) => {
                    while cur.more(&mut __items)? {
                        let __key_at = cur.pos();
                        match cur.key()? {
                            #tag_pat => {
                                if __tag.is_some() {
                                    return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #tag));
                                }
                                let __value_at = cur.pos();
                                __tag = ::core::option::Option::Some((cur.value::<::std::borrow::Cow<#life, str>>()?, __value_at));
                            }
                            _ => cur.skip_value()?,
                        }
                    }
                }
                (#krate::Record::Array, _) => {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, "an array"));
                }
            }
            let (__name, __tag_at) = match __tag {
                ::core::option::Option::Some(__found) => __found,
                ::core::option::Option::None => #missing,
            };
            *cur = __mark;
            match __name.as_bytes() {
                #(#arms)*
                #unknown
            }
        }}
    }

    /// [`Self::read_internal`] where a variant's tag may be its `index`:
    /// the tag's value read as a key is, text or an integer, and the
    /// variant chosen as it is read.
    fn read_internal_by_index(&self, vars: &[Var], tag: &str) -> TokenStream2 {
        let wanted = format!("a map with the tag `{tag}`");
        let krate = self.krate();
        let missing = match vars.iter().position(|v| v.default) {
            Some(k) => quote! { #k },
            None => quote! { return ::core::result::Result::Err(#krate::Error::missing(__at, #tag)) },
        };
        let name = &self.c.ident;
        let tag_pat = self.text_keys(tag, self.c.tag_aliases());
        let which = vars.iter().enumerate().filter(|(_, v)| !v.other).map(|(k, v)| {
            let pats = self.var_pats(v);
            quote! { #(#pats)|* => #k, }
        });
        let unknown = match vars.iter().position(|v| v.other) {
            Some(k) => quote! { _ => #k, },
            None => {
                let error = emit::unknown_variant(self.c, krate, &quote! { __value_at }, &quote! { &__other.shown() });
                quote! {
                    __other => return ::core::result::Result::Err(
                        #error,
                    ),
                }
            }
        };
        let arms = vars.iter().enumerate().map(|(k, v)| {
            let vident = &v.ident;
            let value = match v.other {
                true => quote! {{ cur.skip_value()?; #name::#vident }},
                false => self.record_inline(quote! { #name::#vident }, v.shape.fields(), &format!("{name}::{vident}"), &[tag.to_owned()], matches!(v.shape, Shape::Tuple(_))),
            };
            quote! { #k => #value, }
        });
        quote! {{
            let __mark = ::core::clone::Clone::clone(&*cur);
            let __at = cur.pos();
            let mut __which: ::core::option::Option<usize> = ::core::option::Option::None;
            match cur.begin_record()? {
                (#krate::Record::Map, mut __items) => {
                    while cur.more(&mut __items)? {
                        let __key_at = cur.pos();
                        match cur.key()? {
                            #tag_pat => {
                                if __which.is_some() {
                                    return ::core::result::Result::Err(#krate::Error::duplicate(__key_at, "field", #tag));
                                }
                                let __value_at = cur.pos();
                                __which = ::core::option::Option::Some(match cur.key()? {
                                    #(#which)*
                                    #unknown
                                });
                            }
                            _ => cur.skip_value()?,
                        }
                    }
                }
                (#krate::Record::Array, _) => {
                    return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, "an array"));
                }
            }
            let __which = match __which {
                ::core::option::Option::Some(__found) => __found,
                ::core::option::Option::None => #missing,
            };
            *cur = __mark;
            match __which {
                #(#arms)*
                _ => ::core::unreachable!("a variant was chosen"),
            }
        }}
    }

    /// The first variant whose payload reads, of those that may read a
    /// value of the kind ahead, each tried from where the value starts.
    /// The tries are one level of nesting, and what they read again is
    /// bounded (`Reader::retry`): a variant that ran out of input, or
    /// came to a limit, ends the read with its error.
    ///
    /// Before them, the order the model found is held by what the
    /// variants read: for every pair of variants, the named
    /// `TOLD_APART` const ([`Self::told_consts`]) of some leaf of it
    /// — the kinds of what the later writes there, its `Read::WRITTEN`,
    /// against the kinds the earlier reads, its `Read::KINDS`, and,
    /// where the text kind is all they share, the language of text
    /// each reads, its `Read::TEXT` — matched on by inline `const`s
    /// of `panic!`, evaluated where the read is: `E0080` at the later
    /// variant where a leaf shares a kind besides text, at each
    /// variant where the text kind is all they share and the languages
    /// do not tell them apart; a generic enum's leaves are its
    /// parameters', so the check is made where the parameters are
    /// known, under `cargo build` alone. `allow_undecided` takes the
    /// enum at its word instead.
    fn read_untagged(&self, vars: &[Var]) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        let name = &self.c.ident;
        let checks = match self.c.allow_undecided {
            true => quote! {},
            false => self.c.untagged.iter().enumerate().map(|(n, p)| self.pair_check(n, p)).collect::<TokenStream2>(),
        };
        let tries = vars.iter().map(|v| {
            let vident = &v.ident;
            let value = self.read_shape(quote! { #name::#vident }, &v.shape, &format!("{name}::{vident}"), &[]);
            let kinds = emit::shape_kinds(self.krate(), self.c, &self.read_trait(), &self.unit_kinds(), false, &v.shape);
            quote! {
                if (#kinds) & __kind != 0 {
                    match (|cur: &mut #krate::Reader<#life>| -> ::core::result::Result<Self, #krate::Error> {
                        ::core::result::Result::Ok(#value)
                    })(cur) {
                        ::core::result::Result::Ok(__v) => {
                            cur.exit_untagged();
                            return ::core::result::Result::Ok(__v);
                        }
                        ::core::result::Result::Err(__e) => cur.retry(&__mark, __e)?,
                    }
                }
            }
        });
        let wanted = format!("a value of one of `{name}`'s variants");
        quote! {{
            #checks
            let __at = cur.pos();
            cur.enter_untagged()?;
            let __kind = cur.value_kind();
            let __mark = ::core::clone::Clone::clone(&*cur);
            #(#tries)*
            return ::core::result::Result::Err(#krate::Error::mismatch(__at, #wanted, "one that none of them reads"));
        }}
    }

    /// The name of the `n`th pair's verdict const, said of the format
    /// too: every format's derive of the type emits its own, the consts
    /// of an impl being the type's and not the derive's —
    /// `TOLD_APART_MSGPACK` for the first pair, `TOLD_APART_MSGPACK_1`
    /// for the rest.
    fn told_name(&self, n: usize) -> Ident {
        let fmt = self.f.name.to_uppercase();
        match n {
            0 => format_ident!("TOLD_APART_{}", fmt),
            _ => format_ident!("TOLD_APART_{}_{}", fmt, n),
        }
    }

    /// One pair of an untagged enum's variants, held by what they read:
    /// `told_apart` of the pair's leaves, the named const
    /// [`Self::told_consts`] holds, matched on here. Its `ByKinds` arm
    /// is the first stage, A2's assert — some leaf tells them apart,
    /// the kinds of what the later variant writes there, its
    /// `WRITTEN`, none the earlier reads, its `KINDS` — said at the
    /// later variant; its `ByText` arm the second stage, where the
    /// text kind is all the pair shares and the languages of what they
    /// read do not tell them apart, the refusal said at each variant.
    fn pair_check(&self, n: usize, p: &Pair) -> TokenStream2 {
        let krate = self.krate();
        let lang = quote! { #krate::__private::lang };
        let told = self.told_name(n);
        let (name, earlier, later) = (&self.c.ident, &p.earlier, &p.later);
        let msg = format!(
            "untagged variant `{later}` of `{name}` is shadowed by `{earlier}`: `{earlier}` reads a kind of \
             value `{later}` writes and is tried first, so what `{later}` writes may read back as `{earlier}`; \
             put `{later}` first, make it hold another kind of value, or say `#[parso(allow_undecided)]` on the enum"
        );
        let kinds = quote::quote_spanned! { later.span()=>
            const {
                match Self::#told {
                    #lang::Told::ByKinds => ::core::panic!("{}", #msg),
                    _ => (),
                }
            }
        };
        let text = |at: proc_macro2::Span| {
            quote::quote_spanned! { at=>
                const {
                    match Self::#told {
                        #lang::Told::ByText(m) => ::core::panic!("{}", m.as_str()),
                        _ => (),
                    }
                }
            }
        };
        let (at_earlier, at_later) = (text(earlier.span()), text(later.span()));
        quote! {
            #kinds
            #at_earlier
            #at_later
        }
    }

    /// The named consts the order check's stages are held by, one per
    /// pair of the enum's untagged pairs: an associated const of the
    /// type's own inherent impl — the trait impl carries none of its
    /// own, and each format's derive names its own, the consts of an
    /// impl being the type's — each `told_apart` of the pair's
    /// variants' names and leaves, the kinds of what the later writes
    /// against the kinds the earlier reads and the language of text
    /// each reads there. [`Self::pair_check`]'s checks name them, and
    /// a generic enum's are its parameters' own, evaluated where they
    /// are known.
    fn told_consts(&self) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        let lang = quote! { #krate::__private::lang };
        let name = &self.c.ident;
        let echoed = model::echoed_params(&self.c.input.generics);
        let (_, ty_generics, _) = self.c.input.generics.split_for_impl();
        let read_trait = self.read_trait();
        let where_clause = emit::where_clause(self.c, |_| quote! { #read_trait });
        let consts = self.c.untagged.iter().enumerate().map(|(n, p)| {
            let told = self.told_name(n);
            let (j, k) = (p.earlier.to_string(), p.later.to_string());
            let leaves = p.leaves.iter().map(|(write, read, _)| {
                let (wk, rk) = (self.leaf_written(write), self.leaf_kinds(read));
                let (jt, kt) = (self.leaf_text(read), self.leaf_text(write));
                quote! { ((#wk), (#rk), &#jt, &#kt) }
            });
            quote! {
                #[doc(hidden)]
                const #told: #lang::Told = #lang::told_apart(#j, #k, &[#(#leaves),*]);
            }
        });
        quote! {
            impl<#life #(, #echoed)*> #name #ty_generics #where_clause {
                #(#consts)*
            }
        }
    }

    /// The kinds of value a leaf of an untagged pair is: a type's
    /// `Read::KINDS`, an adapter's through `Got<A, T>`, `ANY` for one
    /// the derive cannot see into, and a shape's own — a map's, an
    /// array's, a unit's — as [`emit::shape_kinds`] says them.
    fn leaf_kinds(&self, leaf: &Leaf) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        let read = self.f.read(&quote! { #life });
        let kind = quote! { #krate::__private::kind };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::KINDS },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::KINDS },
            Leaf::Any => quote! { #kind::ANY },
            Leaf::Unit => quote! { <() as #read>::KINDS },
            // A named shape is a map's, an array's only under `array`.
            Leaf::Map => match self.c.array() {
                true => quote! { #kind::MAP | #kind::ARRAY },
                false => quote! { #kind::MAP },
            },
            Leaf::Array => quote! { #kind::ARRAY },
        }
    }

    /// The kinds of value a leaf of an untagged pair writes: a type's
    /// `Read::WRITTEN`, an adapter's through `Got<A, T>`, `ANY` for one
    /// the derive cannot see into, and
    /// a shape's own — a map's, an array's, a unit's — as
    /// [`emit::shape_written`] says them.
    fn leaf_written(&self, leaf: &Leaf) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        let read = self.f.read(&quote! { #life });
        let kind = quote! { #krate::__private::kind };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::WRITTEN },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::WRITTEN },
            Leaf::Any => quote! { #kind::ANY },
            Leaf::Unit => quote! { <() as #read>::WRITTEN },
            // Written, a named shape is a map, an array only under
            // `array`, which is the only form it is written in.
            Leaf::Map => match self.c.array() {
                true => quote! { #kind::ARRAY },
                false => quote! { #kind::MAP },
            },
            Leaf::Array => quote! { #kind::ARRAY },
        }
    }

    /// The language of text a leaf of an untagged pair reads: a type's
    /// `Read::TEXT`, an adapter's through `Got<A, T>`, and every text
    /// — `Lang::ANY` — for one the derive cannot see into or a shape
    /// that is not one value's. What the second stage of the order
    /// check walks against another leaf's, where the text kind is all
    /// the pair shares.
    fn leaf_text(&self, leaf: &Leaf) -> TokenStream2 {
        let (krate, life) = (self.krate(), &self.life);
        let read = self.f.read(&quote! { #life });
        let lang = quote! { #krate::__private::lang };
        match leaf {
            Leaf::Ty(ty) => quote! { <#ty as #read>::TEXT },
            Leaf::Adapted(a, t) => quote! { <#krate::Got<#a, #t> as #read>::TEXT },
            Leaf::Any | Leaf::Unit | Leaf::Map | Leaf::Array => quote! { #lang::Lang::ANY },
        }
    }

    fn write_map(&self, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2, tag: Option<(&str, &TokenStream2)>) -> (TokenStream2, TokenStream2) {
        let krate = self.krate();
        let marker = self.f.marker();
        let mut count = vec![quote! { 0usize }];
        // Each pair's statements, by its key's bytes where known.
        let mut stmts: Vec<(Option<Vec<u8>>, TokenStream2)> = Vec::new();
        if let Some((tag, named)) = tag {
            count.push(quote! { 1usize });
            stmts.push((
                Some(text_key(tag)),
                quote! {
                    if __prefix.is_empty() {
                        #krate::grammar::put::str(out, #tag)?;
                    } else {
                        #krate::grammar::put::str(out, &[__prefix, #tag].concat())?;
                    }
                    #named
                },
            ));
        }
        for f in fields {
            if f.skip() {
                continue;
            }
            let a = access(f);
            if let Some(prefix) = f.flatten() {
                count.push(quote! { #krate::__private::WriteFields::<#marker>::count(#a) });
                stmts.push((None, quote! {
                    #krate::__private::WriteFields::<#marker>::write_fields(#a, out, &[__prefix, #prefix].concat())?;
                }));
                continue;
            }
            if f.rest() {
                count.push(quote! { (#a).len() });
                stmts.push((None, quote! {
                    for (_, __raw) in (#a).iter() {
                        #krate::__private::write_raw(out, __raw)?;
                    }
                }));
                continue;
            }
            let mut cond = Vec::new();
            if f.optional() && !f.keep_none {
                cond.push(quote! { ::core::option::Option::is_some(#a) });
            }
            if let Some(p) = &f.skip_if {
                cond.push(quote! { !#p(#a) });
            }
            let (key, value) = (self.write_key(f), self.write_value(f, &a));
            // Under a prefix every key of the struct has it, which keeps
            // their order: an encoding is its length, then its bytes.
            let bytes = match f.key {
                Some(n) => int_key(n),
                None => text_key(&f.name),
            };
            if cond.is_empty() {
                count.push(quote! { 1usize });
                stmts.push((Some(bytes), quote! { #key #value }));
            } else {
                count.push(quote! { usize::from(#(#cond)&&*) });
                stmts.push((Some(bytes), quote! { if #(#cond)&&* { #key #value } }));
            }
        }
        if self.f.spec.sorted_keys {
            // Stable: the unknown keys after the known, in their places.
            stmts.sort_by(|a, b| match (&a.0, &b.0) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
        }
        let stmts = stmts.into_iter().map(|(_, s)| s);
        (quote! { #(#count)+* }, quote! { #(#stmts)* })
    }

    /// Fields written by place: every one not skipped, a `None` as null.
    fn write_array(&self, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
        let krate = self.krate();
        let written: Vec<&Field> = fields.iter().filter(|f| !f.skip()).collect();
        let n = written.len();
        let each = written.iter().map(|f| self.write_value(f, &access(f)));
        quote! {
            #krate::grammar::put::array(out, #n)?;
            #(#each)*
        }
    }

    /// A record written whole: as a map, or under `array` an array.
    fn write_record(&self, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2, tag: Option<(&str, &TokenStream2)>) -> TokenStream2 {
        let krate = self.krate();
        if self.c.array() && tag.is_none() {
            return self.write_array(fields, access);
        }
        let (count, stmts) = self.write_map(fields, access, tag);
        quote! {
            let __prefix = "";
            #krate::grammar::put::map(out, #count)?;
            #stmts
        }
    }

    /// What a variant or a tuple struct holds, written, its fields bound
    /// by `access`.
    fn write_shape(&self, shape: &Shape, access: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
        let (krate, write) = (self.krate(), self.f.write_fn());
        match shape {
            Shape::Unit => quote! { #write(&(), out)?; },
            Shape::Tuple(fields) => {
                let written: Vec<&Field> = fields.iter().filter(|f| !f.skip()).collect();
                if written.len() == 1 {
                    self.write_value(written[0], &access(written[0]))
                } else {
                    let n = written.len();
                    let each = written.iter().map(|f| self.write_value(f, &access(f)));
                    quote! {
                        #krate::grammar::put::array(out, #n)?;
                        #(#each)*
                    }
                }
            }
            Shape::Named(fields) => self.write_record(fields, access, None),
        }
    }

    fn write_impl(&self) -> TokenStream2 {
        let c = self.c;
        let (krate, write_trait, out) = (self.krate(), self.f.write(), self.f.out());
        let write = self.f.write_fn();
        let marker = self.f.marker();
        let name = &c.ident;
        let (impl_generics, ty_generics, _) = c.input.generics.split_for_impl();
        let where_clause = emit::where_clause(c, |_| quote! { #write_trait });
        let by_self = |f: &Field| {
            let m = &f.member;
            quote! { &self.#m }
        };
        let by_bind = |f: &Field| {
            let id = &f.ident;
            quote! { #id }
        };
        let mut fields_impl = quote! {};
        // A write names no lifetime: the lifetime argument of the keys'
        // helpers, which the write's `of` ignores, is `'static`.
        let ints = self.f.spec.int_keys;
        let (mut vchecks, mut vheld) = (quote! {}, quote! {});
        let body = if let Some(repr) = emit::repr_write(c, &write, &quote! { #krate::Error }) {
            repr
        } else if let Some(into) = &c.into {
            quote! {
                let __v: #into = ::core::convert::Into::into(::core::clone::Clone::clone(self));
                #write(&__v, out)?;
            }
        } else {
            match &c.body {
                Body::Struct { shape, layout, .. } => match layout {
                    Layout::Newtype(at) => {
                        let only = &shape.fields()[*at];
                        self.write_value(only, &by_self(only))
                    }
                    _ => match shape {
                        Shape::Named(fields) => {
                            let (count, stmts) = self.write_map(fields, &by_self, None);
                            // The keys it writes, and each flattened
                            // field's check that no field before it
                            // writes one of its too: what a write
                            // refuses before writing a key twice.
                            let (keys, checks, held) = emit::keys(
                                c,
                                fields,
                                &quote! { #krate::__private },
                                &quote! { 'static },
                                |ty, _life| quote! { <#ty as #krate::__private::WriteFields<#marker>> },
                                ints,
                                None,
                                model::Names::Write,
                            );
                            vheld = held;
                            fields_impl = quote! {
                                #checks
                                impl #impl_generics #krate::__private::WriteFields<#marker> for #name #ty_generics #where_clause {
                                    #keys
                                    #[inline]
                                    fn count(&self) -> usize {
                                        #count
                                    }
                                    #[inline(always)]
                                    #[allow(unused_variables, clippy::all)]
                                    fn write_fields(&self, out: &mut #out, __prefix: &str) -> ::core::result::Result<(), #krate::Error> {
                                        #stmts
                                        ::core::result::Result::Ok(())
                                    }
                                }
                            };
                            if c.array() {
                                self.write_array(fields, &by_self)
                            } else {
                                quote! {
                                    #krate::grammar::put::map(out, #krate::__private::WriteFields::<#marker>::count(self))?;
                                    #krate::__private::WriteFields::<#marker>::write_fields(self, out, "")?;
                                }
                            }
                        }
                        shape => self.write_shape(shape, &by_self),
                    },
                },
                Body::Enum { vars, .. } => {
                    // The keys' checks of the struct variants that have
                    // a flattened field, each variant's alone, and under
                    // a `tag` the tag's assert against what they write.
                    let (checks, held) = model::variant_keys(
                        c,
                        vars,
                        &quote! { #krate::__private },
                        &quote! { 'static },
                        |ty, _life| quote! { <#ty as #krate::__private::WriteFields<#marker>> },
                        ints,
                        match c.tagging() {
                            Tagging::Internal(tag) => Some(tag.as_str()),
                            _ => None,
                        },
                        model::Names::Write,
                    );
                    vchecks = checks;
                    vheld = held;
                    if let Tagging::Internal(tag) = c.tagging() {
                        let (count, stmts) = self.tagged_write_fields(vars, tag, &by_bind);
                        // The keys every variant writes beside the tag —
                        // the union, as the read's `Fields` holds it:
                        // only one variant is written, so no field of
                        // another's is a key this writes twice.
                        let all: Vec<Field> = vars.iter().flat_map(|v| v.shape.fields().iter().cloned()).collect();
                        let (keys, _, _) = emit::keys(
                            c,
                            &all,
                            &quote! { #krate::__private },
                            &quote! { 'static },
                            |ty, _life| quote! { <#ty as #krate::__private::WriteFields<#marker>> },
                            ints,
                            Some(tag),
                            model::Names::Write,
                        );
                        fields_impl = quote! {
                            impl #impl_generics #krate::__private::WriteFields<#marker> for #name #ty_generics #where_clause {
                                #keys
                                #[allow(unused_variables)]
                                fn count(&self) -> usize {
                                    #count
                                }
                                #[allow(unused_variables, clippy::all)]
                                fn write_fields(&self, out: &mut #out, __prefix: &str) -> ::core::result::Result<(), #krate::Error> {
                                    #stmts
                                    ::core::result::Result::Ok(())
                                }
                            }
                        };
                    }
                    self.write_enum(vars, &by_bind)
                }
            }
        };
        // A type that holds itself is written a level deeper, as deep as
        // the reader reads: built deeper by hand it is refused, not the
        // stack's end. Any other pays nothing.
        let body = match self.f.spec.nests_on_thread && c.holds_itself() {
            true => quote! {
                #krate::__private::nest::deeper(<#marker as #krate::Format>::LIMITS.depth, || {
                    #body
                    ::core::result::Result::Ok(())
                })?;
            },
            false => body,
        };
        quote! {
            impl #impl_generics #write_trait for #name #ty_generics #where_clause {
                #[allow(unused_variables, clippy::all)]
                fn write(&self, out: &mut #out) -> ::core::result::Result<(), #krate::Error> {
                    #vheld
                    #body
                    ::core::result::Result::Ok(())
                }
            }
            #vchecks
            #fields_impl
        }
    }

    /// A tagged enum's pairs among a struct's, flattened: the count of
    /// each variant's and their statements, the tag after the prefix.
    fn tagged_write_fields(&self, vars: &[Var], tag: &str, by_bind: &dyn Fn(&Field) -> TokenStream2) -> (TokenStream2, TokenStream2) {
        let (krate, write) = (self.krate(), self.f.write_fn());
        let name = &self.c.ident;
        let (mut counts, mut writes) = (Vec::new(), Vec::new());
        for v in vars {
            let (vident, vname) = (&v.ident, &v.name);
            let (guard, pat, named, fields) = match Container::holds_name(v) {
                // The name it holds is the tag's, written in its place:
                // refused where a variant is read by it.
                true => (
                    self.c.other_guard(&quote! { #krate::Error }),
                    quote! { (__n) },
                    quote! { #krate::grammar::put::str(out, ::core::convert::AsRef::<str>::as_ref(__n))?; },
                    &[][..],
                ),
                false => {
                    let named = match v.index {
                        Some(i) if self.f.spec.int_keys => {
                            let i = Literal::i64_suffixed(i);
                            quote! { #write(&#i, out)?; }
                        }
                        _ => quote! { #krate::grammar::put::str(out, #vname)?; },
                    };
                    (quote! {}, emit::bind(v), named, v.shape.fields())
                }
            };
            let (count, stmts) = self.write_map(fields, by_bind, Some((tag, &named)));
            counts.push(quote! { #name::#vident #pat => #count, });
            writes.push(quote! { #name::#vident #pat => { #guard #stmts } });
        }
        let skipped = self.c.skipped_arms(&quote! { #krate::Error });
        let skipped_count = match self.c.skipped().is_empty() {
            true => quote! {},
            false => quote! { _ => 0usize, },
        };
        (quote! { match self { #(#counts)* #skipped_count } }, quote! { match self { #(#writes)* #skipped } })
    }

    fn write_enum(&self, vars: &[Var], by_bind: &dyn Fn(&Field) -> TokenStream2) -> TokenStream2 {
        let (krate, write) = (self.krate(), self.f.write_fn());
        let name = &self.c.ident;
        let arms = vars.iter().map(|v| {
            let (vident, vname) = (&v.ident, &v.name);
            if Container::holds_name(v) {
                // The name it holds, where a variant's name is written:
                // refused where a variant is read by it.
                let guard = self.c.other_guard(&quote! { #krate::Error });
                let named = quote! { #krate::grammar::put::str(out, ::core::convert::AsRef::<str>::as_ref(__n))?; };
                let body = match self.c.tagging() {
                    Tagging::Internal(tag) | Tagging::Adjacent(tag, _) => self.write_record(&[], by_bind, Some((tag, &named))),
                    _ => named,
                };
                return quote! { #name::#vident(__n) => { #guard #body } };
            }
            let pat = emit::bind(v);
            let named = match v.index {
                Some(i) if self.f.spec.int_keys => {
                    let i = Literal::i64_suffixed(i);
                    quote! { #write(&#i, out)?; }
                }
                _ => quote! { #krate::grammar::put::str(out, #vname)?; },
            };
            let body = match self.c.tagging() {
                Tagging::External => match &v.shape {
                    Shape::Unit => named,
                    shape => {
                        let inner = self.write_shape(shape, by_bind);
                        quote! {
                            #krate::grammar::put::map(out, 1)?;
                            #named
                            #inner
                        }
                    }
                },
                Tagging::Internal(tag) => self.write_record(v.shape.fields(), by_bind, Some((tag, &named))),
                Tagging::Adjacent(tag, content) => {
                    let pair = |key: &str, value: &TokenStream2| quote! { #krate::grammar::put::str(out, #key)?; #value };
                    match &v.shape {
                        Shape::Unit => {
                            let tag = pair(tag, &named);
                            quote! { #krate::grammar::put::map(out, 1)?; #tag }
                        }
                        shape => {
                            // CBOR's keys in the order of their encodings: by length, then bytes.
                            let content_first = self.f.spec.sorted_keys && (content.len(), content.as_str()) < (tag.len(), tag.as_str());
                            let (named, held) = (pair(tag, &named), pair(content, &self.write_shape(shape, by_bind)));
                            let (a, b) = if content_first { (held, named) } else { (named, held) };
                            quote! { #krate::grammar::put::map(out, 2)?; #a #b }
                        }
                    }
                }
                Tagging::Untagged => self.write_shape(&v.shape, by_bind),
            };
            quote! { #name::#vident #pat => { #body } }
        });
        let skipped = self.c.skipped_arms(&quote! { #krate::Error });
        quote! {
            match self {
                #(#arms)*
                #skipped
            }
        }
    }
}

/// A text key as CBOR encodes it, for the order of a struct's keys:
/// its length's header, then its bytes (RFC 8949 §3.1).
fn text_key(name: &str) -> Vec<u8> {
    let mut out = head(0x60, name.len() as u64);
    out.extend_from_slice(name.as_bytes());
    out
}

/// An integer key as CBOR encodes it.
fn int_key(n: i64) -> Vec<u8> {
    match n {
        0.. => head(0x00, n as u64),
        _ => head(0x20, !n as u64),
    }
}

/// A major type's header for the argument `n`, in its fewest bytes.
fn head(major: u8, n: u64) -> Vec<u8> {
    let mut out = match n {
        0..=0x17 => return vec![major | n as u8],
        0x18..=0xFF => vec![major | 0x18],
        0x100..=0xFFFF => vec![major | 0x19],
        0x1_0000..=0xFFFF_FFFF => vec![major | 0x1A],
        _ => vec![major | 0x1B],
    };
    let wide = n.to_be_bytes();
    out.extend_from_slice(&wide[8 - (1usize << (out[0] & 0x1F) - 0x18)..]);
    out
}

/// The `Read` derive of `format` for `input`, or the error it is refused with.
pub fn expand_read(input: TokenStream2, format: &Format) -> TokenStream2 {
    parse(input, format, Direction::Read).map_or_else(|e| e.to_compile_error(), |c| read_of(&c, format))
}

/// The `Write` derive of `format` for `input`.
pub fn expand_write(input: TokenStream2, format: &Format) -> TokenStream2 {
    parse(input, format, Direction::Write).map_or_else(|e| e.to_compile_error(), |c| write_of(&c, format))
}

/// The `Read` derive of a container already read off its type, for a
/// derive that looks at it first, as MessagePack's for `ext`.
pub fn read_of(c: &Container, format: &Format) -> TokenStream2 {
    // The type's own `crate = path` where it says one, the format's
    // crate otherwise: `Container::krate`, the one resolver.
    let own = Format {
        krate: c.krate(format.package, format.module),
        package: format.package,
        module: format.module,
        name: format.name,
        spec: format.spec,
    };
    let format = &own;
    let out = Gen { f: format, life: trait_lifetime(&c.input.generics), c }.read_impl();
    quote! { const _: () = { #out }; }
}

/// [`read_of`] for the `Write` derive.
pub fn write_of(c: &Container, format: &Format) -> TokenStream2 {
    // As `read_of`'s: the type's own crate where it says one.
    let own = Format {
        krate: c.krate(format.package, format.module),
        package: format.package,
        module: format.module,
        name: format.name,
        spec: format.spec,
    };
    let format = &own;
    let out = Gen { f: format, life: trait_lifetime(&c.input.generics), c }.write_impl();
    quote! { const _: () = { #out }; }
}

/// What a refused `Read` derive still implements, by a body never
/// reached: for [`crate::with_stand_in`].
pub fn read_stand_in(input: &DeriveInput, format: &Format) -> TokenStream2 {
    crate::read_stand_in(input, &format.krate, format.name)
}

/// [`read_stand_in`] for the `Write` derive.
pub fn write_stand_in(input: &DeriveInput, format: &Format) -> TokenStream2 {
    let krate = &format.krate;
    crate::write_stand_in(input, krate, format.name, format.out(), quote! { #krate::Error })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgpack() -> Format {
        Format { package: "parso-msgpack", module: "msgpack", krate: quote! { ::parso_msgpack }, name: "Msgpack", spec: &model::fixtures::MSGPACK }
    }

    /// FNV-1a, 64 bits: a digest with no dependency, as the macros'
    /// digest test has it.
    fn digest(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    }

    /// The formats this derive is, as their crates say them: one line of
    /// the digest per derive of each.
    fn formats() -> Vec<Format> {
        [
            ("parso-msgpack", "msgpack", "Msgpack", &model::fixtures::MSGPACK),
            ("parso-cbor", "cbor", "Cbor", &model::fixtures::CBOR),
            ("parso-bson", "bson", "Bson", &model::fixtures::BSON),
            ("parso-toml", "toml", "Toml", &model::fixtures::TOML),
        ]
        .into_iter()
        .map(|(package, module, name, spec)| Format {
            package,
            module,
            // Unused by `expand_read`/`expand_write`: the container's
            // own `crate = path` where it says one, the runtime's
            // resolver otherwise (`read_of`/`write_of`).
            krate: {
                let id = proc_macro2::Ident::new(&package.replace('-', "_"), proc_macro2::Span::call_site());
                quote! { ::#id }
            },
            name,
            spec,
        })
        .collect()
    }

    /// One fixture of every shape the attributes say, the smallest type
    /// that says it. Where a format refuses one — `rest` and `index`
    /// are not every format's, and TOML has no null — that refusal is
    /// what the format's lines of the digest hold.
    fn fixtures() -> Vec<(&'static str, TokenStream2)> {
        vec![
            (
                "struct",
                quote! {
                    #[parso(rename_all = "camelCase", deny_unknown)]
                    struct S {
                        #[parso(default = 8080)] a: u16,
                        #[parso(name = "bee", alias = "b")] b: u16,
                        c: Option<String>,
                        #[parso(skip_if = is_zero)] e: u32,
                        #[parso(skip)] f: bool,
                        g: u64,
                    }
                },
            ),
            ("newtype", quote! { struct N(u64); }),
            ("unit", quote! { struct U; }),
            ("tuple", quote! { struct T(u8, bool, #[parso(skip)] u16); }),
            ("array", quote! { #[parso(array)] struct A { a: u8, b: u16 } }),
            ("default", quote! { #[parso(default)] struct D { a: u8, b: u16 } }),
            (
                "flatten",
                quote! {
                    struct S {
                        a: u8,
                        #[parso(flatten)] inner: Inner,
                        #[parso(flatten, prefix = "p_")] more: Inner,
                    }
                },
            ),
            (
                "rest",
                quote! {
                    struct S {
                        a: u8,
                        #[parso(keep_none)] c: Option<String>,
                        #[parso(required)] d: Option<u8>,
                        b: Vec<u8>,
                        #[parso(rest)] rest: Rest,
                    }
                },
            ),
            ("external", quote! { enum E { A, B, N(u64), T(u8, bool), V { x: u8 } } }),
            ("names", quote! { #[parso(rename_all = "kebab-case")] enum E { Auto, #[parso(alias = "quit")] BreakWay, Nothing } }),
            (
                "tag",
                quote! {
                    #[parso(tag = "type", tag_alias = "kind")]
                    enum E {
                        A { a: u8 },
                        N(u64),
                        #[parso(default)] D,
                        V { x: u16, #[parso(flatten)] inner: Inner },
                    }
                },
            ),
            (
                "adjacent",
                quote! { #[parso(tag = "t", content = "c", content_alias = "cc")] enum E { A, N(u64), V { x: u8 } } },
            ),
            (
                "adjacent index",
                quote! { #[parso(tag = "t", content = "c")] enum E { #[parso(index = 1)] A, #[parso(index = 2)] N(u8) } },
            ),
            (
                "untagged",
                quote! { #[parso(untagged)] enum E { N(u64), S(String), Nothing, V { x: u8, y: u16 } } },
            ),
            ("other", quote! { enum E { A, B, #[parso(other)] Other(String) } }),
            ("index", quote! { enum E { #[parso(index = 3)] A, #[parso(index = 7)] B, N(u8) } }),
            ("tagged index", quote! { #[parso(tag = "t")] enum E { #[parso(index = 1)] A, #[parso(index = 2)] N(u8) } }),
            ("repr", quote! { #[parso(repr)] enum E { A, B, C } }),
            ("from", quote! { #[parso(from = Under, into = Wide)] struct S(Under); }),
            (
                "conversions",
                quote! {
                    struct C {
                        #[parso(as = w)] a: u32,
                        #[parso(from = u8)] b: u16,
                        #[parso(try_from = i64)] c: i8,
                        #[parso(into = Wide)] d: u32,
                    }
                },
            ),
            (
                "validate",
                quote! { #[parso(validate = check, expecting = "a thing")] struct V { #[parso(validate = field_check)] a: u8 } },
            ),
            (
                "generic",
                quote! { #[parso(bound = "T: Clone")] struct G<T> where T: Copy { a: T, b: Vec<T>, c: Option<T> } },
            ),
        ]
    }

    /// What every fixture's `Read` and `Write` derive expands to, for
    /// each of the four formats, as a digest each, held to a file
    /// beside this one: the pin an emission is refactored under. An
    /// expansion that is meant to change is blessed, `PARSO_BLESS=1`,
    /// and the file's diff says which did. Run with `-- --ignored`.
    #[test]
    #[ignore]
    fn expansion_digests() {
        use std::fmt::Write as _;
        let mut lines = String::new();
        for (name, src) in fixtures() {
            for f in &formats() {
                for read in [true, false] {
                    let out = match read {
                        true => expand_read(src.clone(), f),
                        false => expand_write(src.clone(), f),
                    }
                    .to_string();
                    writeln!(lines, "{name} {} {} {} bytes {:016x}", f.module, read, out.len(), digest(&out)).unwrap();
                }
            }
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("expansion_digests.txt");
        if std::env::var_os("PARSO_BLESS").is_some() {
            std::fs::write(&path, &lines).unwrap();
        }
        let kept = std::fs::read_to_string(&path).unwrap_or_default();
        let differ: Vec<&str> = lines.lines().filter(|l| !kept.lines().any(|k| k == *l)).collect();
        assert!(
            differ.is_empty() && lines.lines().count() == kept.lines().count(),
            "{} of {} expansions are not what expansion_digests.txt has; the first:\n{}",
            differ.len(),
            lines.lines().count(),
            differ.iter().take(4).copied().collect::<Vec<_>>().join("\n"),
        );
    }

    /// A field's adapter, `as = A`: the read and the write go through
    /// `ReadAs` and `WriteAs` of the field's type, the format's marker
    /// and the read's lifetime named through the crate the walk
    /// resolves. One `Option` is stripped from both, the null the
    /// read's own wrapper takes.
    #[test]
    fn a_field_s_adapter_is_read_and_written_through_the_traits() {
        let src = quote! { struct S { #[parso(as = W)] a: u32, #[parso(as = Option<W>)] b: Option<u32> } };
        let out = expand_read(src.clone(), &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(
            said.contains("<Was::parso_msgpack::ReadAs<'i,::parso_msgpack::Msgpack,u32>>::read_as(cur)"),
            "{out}"
        );
        assert!(
            said.contains("::read_as(cur).map(::core::option::Option::Some)"),
            "an `Option` field's adapter, one `Option` stripped: {out}"
        );
        let out = expand_write(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(
            said.contains("<Was::parso_msgpack::WriteAs<::parso_msgpack::Msgpack,u32>>::write_as"),
            "{out}"
        );
    }

    #[test]
    fn errors_are_the_model_s() {
        let out = expand_read(quote! { struct S { #[parso(nonsense)] a: u8 } }, &msgpack()).to_string();
        assert!(out.contains("compile_error") && out.contains("`nonsense` is no attribute of a field"), "{out}");
    }

    /// An untagged enum's order is held by what its variants read: a
    /// named `TOLD_APART` const per pair, `told_apart` of the pair's
    /// leaves, matched on by inline `const`s of `panic!` in the read —
    /// the kinds stage's message at the later variant, the text
    /// stage's refusal at each. The parent compiled the first enum and
    /// what `B` wrote read back as `A` — `B { b: Some(1) }` as
    /// `A { a: None }`.
    #[test]
    fn an_untagged_enum_s_order_is_asserted_by_kind_at_read() {
        let out = expand_read(
            quote! { #[parso(untagged)] enum E { A { a: Option<u8> }, B { b: Option<u8> } } },
            &msgpack(),
        )
        .to_string();
        assert!(
            out.contains("untagged variant `B` of `E` is shadowed by `A`") && out.contains("what `B` writes may read back as `A`"),
            "{out}"
        );
        // The kinds stage's message is said at the later variant alone,
        // the pair's verdict named once beside the impl.
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("constTOLD_APART"), "the verdict, a named const beside the impl: {out}");
        assert!(said.contains("lang::Told=::parso_msgpack::__private::lang::told_apart(\"A\",\"B\""), "the verdict of the pair's names and leaves: {out}");
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "the kinds stage, once: {out}");
        // A pair the kinds tell apart is checked the same way, and the
        // check holds: nothing of `S`'s kinds reads as `N`'s. The
        // write's kinds stand beside the read's.
        let out = expand_read(quote! { #[parso(untagged)] enum E { N(u64), S(String) } }, &msgpack()).to_string();
        assert!(out.contains("const {"), "the check stands whether or not it fires: {out}");
        assert!(out.contains("WRITTEN"), "the write's kinds beside the read's: {out}");
        // The opt-out stands where it is said.
        let out = expand_read(
            quote! { #[parso(untagged, allow_undecided)] enum E { A { a: Option<u8> }, B { b: Option<u8> } } },
            &msgpack(),
        )
        .to_string();
        assert!(!out.contains("is shadowed by"), "{out}");
        assert!(!out.contains("TOLD_APART"), "no pair, no verdict: {out}");
    }

    /// The second stage of the untagged order check: where the text
    /// kind is all a pair shares, the languages of what the variants
    /// read tell it apart, each leaf's `Read::TEXT` — an adapter's
    /// through `Got<A, T>` — walked against the other's. The refusal
    /// is said at each variant, the pair's two `Told::ByText` matches
    /// in the read; a field read by its adapter has the adapter's
    /// kinds and language, no longer any kind's `ANY`.
    #[test]
    fn an_untagged_pair_of_text_adapters_is_told_apart_by_its_languages() {
        let src = quote! {
            #[parso(untagged)]
            enum E {
                At(#[parso(as = Text<A>)] Stamp),
                Loose(#[parso(as = Text<B>)] Date),
            }
        };
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        // The pair's verdict, one named const beside the impl, of the
        // variants' names and the leaves: what the later writes, what
        // the earlier reads, and the language each reads there.
        assert!(
            said.contains("told_apart(\"At\",\"Loose\",&[((<::parso_msgpack::Got<Text<B>,Date>as::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::WRITTEN),(<::parso_msgpack::Got<Text<A>,Stamp>as::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::KINDS),&<::parso_msgpack::Got<Text<A>,Stamp>as::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::TEXT,&<::parso_msgpack::Got<Text<B>,Date>as::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::TEXT)]"),
            "the leaves, the adapter's kinds, written and language through `Got`: {out}"
        );
        // The refusal is said at each variant, the two `ByText` matches
        // spanned there, and the kinds stage at the later one alone.
        assert_eq!(said.matches("Told::ByText(m)=>::core::panic!(\"{}\",m.as_str())").count(), 2, "the refusal at both variants: {out}");
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "the kinds stage once: {out}");
        // A `String` beside an adapter: the adapter's kinds are the
        // text kind, the `String`'s too, so the languages are the
        // pair's — the `String`'s `TEXT`, every text by the trait's
        // default, beside the adapter's own.
        let src = quote! {
            #[parso(untagged)]
            enum E {
                At(#[parso(as = Text<A>)] Stamp),
                Any(String),
            }
        };
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("&<Stringas::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::TEXT)"), "a type's own `TEXT` where it says no less: {out}");
        // A leaf the derive cannot see into — `from` — is any kind and
        // any language: the kinds stage owns the pair.
        let src = quote! {
            #[parso(untagged)]
            enum E {
                At(#[parso(from = Stamp)] Date),
                Loose(#[parso(as = Text<B>)] Date2),
            }
        };
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("((<::parso_msgpack::Got<Text<B>,Date2>as::parso_msgpack::Read<'i,::parso_msgpack::Msgpack>>::WRITTEN),(::parso_msgpack::__private::kind::ANY),&::parso_msgpack::__private::lang::Lang::ANY,"), "an unseen leaf's kinds and language are `ANY`: {out}");
        // A generic enum's verdict is an associated const of an inherent
        // impl carrying its parameters, named in the read.
        let src = quote! {
            #[parso(untagged)]
            enum G<T> {
                One(T),
                Many(Vec<T>),
            }
        };
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("impl<'i,T>G<T>where") && said.contains("#[doc(hidden)]constTOLD_APART"), "the inherent impl carries the parameters: {out}");
        assert!(said.contains("matchSelf::TOLD_APART"), "named in the read: {out}");
    }

    /// Whether the tables of a `Lang` hold `text`, walked as `Lang::has`
    /// walks one: from the start, a byte at a time.
    fn holds(t: &LangTables, text: &str) -> bool {
        let mut state = 1;
        for byte in text.bytes() {
            state = t.trans[state * t.width + t.classes[byte as usize] as usize] as usize;
        }
        t.accept[state]
    }

    /// A unit-variant enum's text is its names: its `Read` impl says
    /// `const TEXT`, the trie of its names and `alias`es as the tables a
    /// `Lang` holds, `exact` — the names as `rename_all` spells them —
    /// and every other type says nothing, the trait's every text. The
    /// parent said nothing of any enum's names, so an untagged pair of
    /// one beside a text adapter was refused, `may both read`.
    #[test]
    fn a_unit_variant_enum_s_text_is_the_trie_of_its_names() {
        let src = quote! { #[parso(rename_all = "kebab-case")] enum E { Auto, #[parso(alias = "quit")] BreakWay, Nothing } };
        let c = parse(src.clone(), &msgpack(), Direction::Read).unwrap();
        let trie = names_tables(&c).expect("the trie of the names");
        for name in ["auto", "break-way", "quit", "nothing"] {
            assert!(holds(&trie, name), "{name}");
        }
        for text in ["", "aut", "auto2", "Auto", "break_way", "breakway", "qui"] {
            assert!(!holds(&trie, text), "{text}");
        }
        // The const in the impl, its rows beside it in the const's own block.
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("constWRITTEN:u16=") && said.contains("constTEXT:::parso_msgpack::__private::lang::Lang={const__PARSO_NAMES_CLASSES:[u8;256]="), "the const beside the kinds: {out}");
        assert!(said.contains("exact:true}"), "exact: {out}");
        // Nothing of the names for any other shape: a variant that holds
        // a value is a map, an `other` reads any name, `repr` and a tag
        // read no name at all, a struct has none, and a type read
        // `from` another reads what that one reads.
        for src in [
            quote! { enum E { A, N(u64) } },
            quote! { enum E { A, #[parso(other)] Other } },
            quote! { #[parso(repr)] enum E { A, B } },
            quote! { #[parso(untagged)] enum E { A, B } },
            quote! { #[parso(tag = "t")] enum E { A, B } },
            quote! { #[parso(from = Under)] enum E { A, B } },
            quote! { struct S { a: u8 } },
        ] {
            let out = expand_read(src, &msgpack()).to_string();
            assert!(!out.contains("const TEXT"), "no names to say: {out}");
        }
    }

    /// A write's keys are checked as a read's: `WriteFields::KEYS`,
    /// said from the write names — the `skip_read` field's among them,
    /// which the read's keys would not hold — and each flattened
    /// field's check that no field before it writes one of its too.
    /// The parent compiled this and wrote the key three times over
    /// (the review's j2h).
    #[test]
    fn a_write_s_keys_are_checked_as_a_read_s() {
        let src = quote! {
            struct S {
                #[parso(skip_read)] x: u8,
                #[parso(flatten)] a: Inner,
                #[parso(flatten)] b: Inner,
            }
        };
        let out = expand_write(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("Keys::refused(&<S<>as::parso_msgpack::__private::WriteFields<::parso_msgpack::Msgpack>>::KEYS,0usize,true)"), "{out}");
        assert!(said.contains("constKEYS:::parso_msgpack::__private::Keys=::parso_msgpack::__private::Keys{own:&[\"x\"]"), "{out}");
    }

    /// A struct variant's flattened field is checked against the
    /// variant's own fields, the variant's keys alone and not the
    /// union of every variant's: two variants may take one key. The
    /// parent emitted no check at all, so `V` read `x` twice — its own
    /// field taking the key, the flattened one never seeing it (the
    /// review's j2p).
    #[test]
    fn a_variant_s_flattened_field_is_checked_against_the_variant_s_own() {
        let src = quote! { enum E { V { x: u8, #[parso(flatten)] inner: Inner } } };
        let out = expand_read(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("Keys::refused(&::parso_msgpack::__private::Keys{own:&[\"x\",]"), "{out}");
    }

    /// A variant of one value under a `tag` asserts the tag is none of
    /// that value's keys — its fields stand beside the tag, so a key of
    /// theirs that is the tag's would be read where the tag is and
    /// written twice. The read asserts it and the write against what
    /// the value writes (the review's j3c).
    #[test]
    fn a_tagged_newtype_s_value_asserts_the_tag_is_none_of_its_keys() {
        let src = quote! { #[parso(tag = "t")] enum E { N(Inner) } };
        let out = expand_read(src.clone(), &msgpack()).to_string();
        assert!(
            out.contains("the tag key `t` is read by a flattened field of variant `N` too")
                && out.contains("the tag would be read where the field is and written twice"),
            "{out}"
        );
        let out = expand_write(src, &msgpack()).to_string();
        assert!(
            out.contains("the tag key `t` is written by a flattened field of variant `N` too")
                && out.contains("the tag would be written twice"),
            "{out}"
        );
    }

    /// A write names no aliases and the tag's alone: `WriteFields::KEYS`
    /// of a tagged enum holds the tag and the write names, and the
    /// read's holds the tag's aliases beside.
    #[test]
    fn the_tag_s_keys_are_its_aliases_read_and_itself_alone_written() {
        let src = quote! { #[parso(tag = "t", tag_alias = "k")] enum E { A { a: u8 }, N(Inner) } };
        let out = expand_read(src.clone(), &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("own:&[\"t\",\"k\",\"a\"]"), "the read's own: {out}");
        let out = expand_write(src, &msgpack()).to_string();
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("own:&[\"t\",\"a\"]"), "the write's own: {out}");
    }

    /// An `other` that holds the name, where a variant's `index` is the
    /// tag: both derives refuse it — before, only the read's emission
    /// did, so a `WriteMsgpack` of it compiled.
    #[test]
    fn an_other_that_holds_the_name_is_refused_where_an_index_is_the_tag() {
        let src = quote! { #[parso(tag = "t")] enum E { #[parso(index = 1)] A, #[parso(other)] Other(String) } };
        for out in [expand_read(src.clone(), &msgpack()), expand_write(src, &msgpack())] {
            let out = out.to_string();
            assert!(out.contains("an `other` that holds the name is read where the tag is text, not an `index`"), "{out}");
        }
    }
}

