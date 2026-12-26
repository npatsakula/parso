//! `#[derive(ReadJson)]`, how it is emitted. What it reads is in
//! `docs/derive.md`. The generated walk pulls tokens from the
//! cursor one at a time, hands the cursor down
//! sequentially for nested reads, and maintains the path through the
//! source's frame hooks. The walk is derived from the field list and
//! types, and its syntax from the grammar: an object, an array and a pair
//! are read through `json_grammar::steps`, where each place inside a
//! production is a type whose one method reads what stands there, so the
//! emitted walk reads every bracket, comma and colon once and in order or
//! doesn't compile, and what a refused token should have been is the
//! grammar's own text. It pulls a token and then asks what it is, and
//! looks ahead only where another reader takes the token: an array's
//! first element. A reader of one token, a number or a string, asks
//! `choose_value` and says what its own type wanted.
//!
//! A key with an escape in it is matched by a cold match on its decoded
//! text, generated beside the arms that match the raw bytes: a pull
//! cannot go back to the start of an object.
//!
//! An externally tagged variant's object pushes a depth and path frame,
//! so a recursive newtype enum (`E::N(Box<E>)`) is held to the nesting
//! limit and an error's path names the variant (`.shape.Rect.w`).
//!
//! An internally tagged enum (`tag = "key"`) is read in two passes: a
//! checkpoint, a pass that finds the tag and skips every other value, a
//! rewind, then the variant's own object walk with the tag key in its
//! skip set, so the tag is never a field nor an unknown key.

use parso_derive::fields;
use parso_derive::emit;
use parso_derive::model::{
    self, impl_header, trait_lifetime, Body, Container, Direction, Field, Layout,
    Shape as MShape, Tagging, Var,
};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote, ToTokens as _};
use syn::{DeriveInput, Ident};

/// Key-signature arms: dispatch by (first content byte, quoted
/// length), and every arm guarded by the rest of the key's bytes, so a
/// key of a field's first byte and length that is not its name (`hots`
/// for `host`) is no field of it. Returns the `(byte, len)` match arms and
/// their decoded twins for the escaped cold path.
fn sig_arms(
    entries: Vec<(String, TokenStream2)>,
) -> (Vec<TokenStream2>, Vec<TokenStream2>) {
    let mut arms = Vec::new();
    let mut decoded = Vec::new();
    for (n, body) in entries {
        let b = n.as_bytes();
        let first = b[0];
        // u32: the signature arithmetic is over token offsets
        let len = b.len() as u32;
        let rest = syn::LitByteStr::new(&b[1..], proc_macro2::Span::call_site());
        let guard = match b.len() {
            1 => quote! {},
            // A name of a word or less: its bytes as one masked load.
            2..=8 => {
                let mut word = [0u8; 8];
                word[..b.len()].copy_from_slice(b);
                let word = u64::from_le_bytes(word);
                let mask = u64::MAX >> (64 - 8 * b.len());
                quote! { if cur.key_word_is(ks, #word, #mask, #rest) }
            }
            _ => quote! { if cur.key_rest_is(ks, #rest) },
        };
        arms.push(quote! { (#first, #len) #guard => { #body } });
        decoded.push(quote! { #n => { #body } });
    }
    (arms, decoded)
}

/// The local a field accumulates in. Generated code has call-site hygiene, so a field
/// named after one of the walk's own locals would otherwise shadow it.
fn acc_ident(field: &syn::Ident) -> syn::Ident {
    quote::format_ident!("__parso_acc_{}", field)
}

/// A field's value read where it stands, an expression of its type: by
/// its `as` adapter, or a present null as `None` for an `Option`, or
/// the type's own read.
pub(crate) fn field_read(krate: &TokenStream2, life: &syn::Lifetime, f: &Field) -> TokenStream2 {
    // The walk's reads are values, their errors returned early.
    let (marker, of_life) = (quote! { #krate::Json }, &quote! { #life });
    let custom = emit::custom_read(
        f,
        krate,
        of_life,
        &marker,
        |ty| val_expr(krate, life, ty),
        |from| val_expr(krate, life, &syn::parse_quote! { #krate::Spanned<#from> }),
        true,
    );
    if let Some(read) = custom.as_ref().filter(|_| !f.optional()) {
        return read.clone();
    }
    if f.nested() && custom.is_none() {
        // A key there is `Some`, its null the inner `None`.
        let expr = val_expr(krate, life, f.inner_ty.as_ref().expect("an Option's type"));
        return quote! { ::core::option::Option::Some(#expr) };
    }
    if f.optional() {
        // What the `Option` holds is read by its `as` adapter or as the
        // type it is `from`, where it says one.
        let expr = custom.unwrap_or_else(|| {
            val_expr(krate, life, f.inner_ty.as_ref().expect("an Option's type"))
        });
        return quote! {
            if ::core::matches!(#krate::__private::json_grammar::choose_value(cur.peek_raw().kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::null)) {
                let _ = cur.pull_raw();
                ::core::option::Option::None
            } else {
                ::core::option::Option::Some(#expr)
            }
        };
    }
    val_expr(krate, life, &f.ty)
}

/// `<ty as Fields<'i, Json>>`.
fn fields_of(krate: &TokenStream2, life: &syn::Lifetime, ty: &syn::Type) -> TokenStream2 {
    quote! { <#ty as #krate::__private::Fields<#life, #krate::Json>> }
}

/// The local a flattened field's slots are kept in.
fn flat_ident(field: &syn::Ident) -> syn::Ident {
    quote::format_ident!("__parso_flat_{}", field)
}

/// The object walk (D3): pull `{`, the key loop (signature dispatch,
/// escaped cold path, unknown-key skip, duplicate/missing checks),
/// `}`, and `Ok(#ctor)`. Shared verbatim by structs and struct
/// variants — the subtlest emitted code in the crate has one
/// spelling. `skip_keys` (empty everywhere except the internally
/// tagged enum) names keys that are neither fields nor unknown:
/// they skip even under `deny_unknown` — the tag key rides this.
///
/// A key no field's own name takes is offered, past its prefix, to each
/// `flatten` field's `Fields`, then kept by a `rest` field: the struct
/// with neither has the walk it always had.
fn object_walk(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    ctor: TokenStream2,
    all: &[Field],
    deny_unknown: bool,
    skip_keys: &[String],
    container_default: Option<&syn::Expr>,
) -> TokenStream2 {
    let fs: Vec<&Field> = all.iter().filter(|f| f.is_keyed()).collect();
    let flats: Vec<&Field> = all.iter().filter(|f| f.flatten().is_some()).collect();
    let rest = all.iter().find(|f| f.rest());
    // Every field accumulates in an `Option` of its own type, so an `Option<T>` field
    // can tell absent from a present null and still refuse a repeat of either.
    let mut acc_decls: Vec<_> = fs
        .iter()
        .map(|f| {
            let i = acc_ident(&f.ident);
            let t = &f.ty;
            quote! {
                let mut #i: ::core::option::Option<#t> =
                    ::core::option::Option::None;
            }
        })
        .collect();
    for f in &flats {
        let (i, of) = (flat_ident(&f.ident), fields_of(krate, life, &f.ty));
        acc_decls.push(quote! { let mut #i = #of::slots(); });
    }
    if rest.is_some() {
        acc_decls.push(quote! { let mut __parso_rest = #krate::__private::Rest::new(); });
    }
    let entries: Vec<_> = fs
        .iter()
        .map(|f| {
            let acc = acc_ident(&f.ident);
            let n = &f.name;
            let expr = field_read(krate, life, f);
            let body = quote! {
                if #acc.is_some() {
                    return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Duplicate {
                        what: "field",
                        name: ::std::string::String::from(#n),
                        first: ::core::option::Option::None,
                    }));
                }
                #acc = ::core::option::Option::Some(#expr);
            };
            // aliases: same body, their own spellings (read only; the
            // write keeps the one name, so what is written reads back)
            f.read_names().map(|n| (n.to_owned(), body.clone())).collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .concat();
    let field_names: Vec<&String> = fs.iter().map(|f| &f.name).collect();
    let (arms, decoded_arms) = sig_arms(entries.clone());
    let fallback = if flats.is_empty() && rest.is_none() {
        plain_fallback(krate, &decoded_arms, skip_keys, deny_unknown, &field_names)
    } else {
        rich_fallback( krate,
            life,
            &entries,
            skip_keys,
            deny_unknown,
            &field_names,
            &flats,
            rest.is_some(),
        )
    };
    // The error of a field missing, its name alone: the walk's own
    // fields are named as they are.
    let missing = |n: &str| {
        quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Missing {
                field: ::std::borrow::Cow::Borrowed(#n),
            }))
        }
    };
    let assemble = |default: bool| {
        let members = all.iter().map(|f| {
            let member = &f.member;
            if f.rest() {
                return quote! { #member: __parso_rest, };
            }
            if let Some(prefix) = f.flatten() {
                let (i, of) = (flat_ident(&f.ident), fields_of(krate, life, &f.ty));
                return quote! { #member: #of::finish(#i, cur, 0, #prefix)?, };
            }
            let absent = emit::absent(f, default, missing);
            if f.skip() {
                return quote! { #member: #absent, };
            }
            let acc = acc_ident(&f.ident);
            quote! {
                #member: match #acc {
                    ::core::option::Option::Some(__v) => __v,
                    ::core::option::Option::None => #absent,
                },
            }
        });
        quote! { #ctor { #( #members )* } }
    };
    let accs: Vec<TokenStream2> = all.iter().filter(|f| f.read_alone()).map(|f| acc_ident(&f.ident).into_token_stream()).collect();
    let assemble = emit::with_default(container_default, all, &accs, assemble);
    let assemble_ctor = quote! {{ #assemble }};
    let st = steps(krate);
    let open = accept(quote! { open }, quote! { t });
    let key = accept_key(krate, quote! { before.enter().only() }, quote! { held });
    let colon = accept(quote! { colon }, quote! { #st::pull(cur) });
    let comma = accept(quote! { comma }, quote! { s });
    // The `}` is read where it was recognised, on the token that selected
    // the empty production, so that read can't fail and costs nothing.
    let close_empty = accept(quote! { close }, quote! { t });
    let close_after = accept(quote! { close }, quote! { s });
    quote! {
        let at_value = #st::begin_value();
        let t = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_value::object(open)) = at_value.choose(t.kind()) else {
            return ::core::result::Result::Err(
                cur.type_err(t.tok(), "'{'"),
            );
        };
        let members = #open.enter();
        cur.enter()?;
        #( #acc_decls )*
        let t = #st::pull(cur);
        let done = match members.choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_members::nil(close)) => #close_empty,
            ::core::result::Result::Ok(#st::Choice_members::cons(first)) => {
                // Before a pair with the rest of the members to come: where
                // they start and where a comma leaves the walk.
                let (mut before, mut held) = (first, t);
                'fields: loop {
                    let (t, colon) = #key;
                    let ks = t.start + 1;
                    let ke = t.start + t.len - 1;
                    let value = #colon;
                    match (cur.byte_at(ks), ke - ks) {
                        #( #arms )*
                        _ => { #fallback }
                    }
                    let s = #st::pull(cur);
                    match value.delegated().enter().choose(s.kind()) {
                        ::core::result::Result::Ok(#st::Choice_members_rest::more(comma)) => {
                            before = #comma.enter().only();
                            held = #st::pull(cur);
                            continue 'fields;
                        }
                        ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) => break 'fields #close_after,
                        ::core::result::Result::Err(refused) => {
                            return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                        }
                    }
                }
            }
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held((refused, t.tok())))
            }
        };
        // What the walk returns is handed back for the `Root` that only
        // the whole object yields, so it can't stop before the `}`.
        cur.exit();
        ::core::result::Result::Ok(done.give(#assemble_ctor))
    }
}

/// A key no signature arm took, in a record of its own fields alone:
/// escaped known spellings dispatch cold (pull mode cannot restart an
/// object); anything else skips at the token level, or errors in
/// strict-schema mode.
fn plain_fallback(
    krate: &TokenStream2,
    decoded_arms: &[TokenStream2],
    skip_keys: &[String],
    deny_unknown: bool,
    field_names: &[&String],
) -> TokenStream2 {
    let skip_cond: Option<TokenStream2> = skip_keys.iter().fold(None, |cond, sk| {
        let c = quote! { cur.key_content_is(ks, ke, #sk) };
        Some(match cond {
            None => c,
            Some(prev) => quote! { #prev || #c },
        })
    });
    let skip_decoded: Vec<_> = skip_keys.iter().map(|sk| quote! { #sk => { cur.skip_value()?; } }).collect();
    let unknown = quote! {
        if #deny_unknown {
            return ::core::result::Result::Err(cur.error_at_key(t.start as usize, t.len as usize, #krate::ErrorKind::Unknown {
                what: "field",
                name: ::std::string::String::from(raw),
                nearest: #krate::__private::nearest(raw, &[#( #field_names ),*]).map(::std::borrow::Cow::Borrowed),
                of: ::core::option::Option::None,
            }));
        } else {
            cur.skip_value()?;
        }
    };
    let unknown_tail = match skip_cond {
        None => quote! { else { #unknown } },
        Some(c) => quote! { else if #c { cur.skip_value()?; } else { #unknown } },
    };
    quote! {
        let raw = cur.borrow_range(ks, ke);
        if raw.as_bytes().contains(&b'\\') {
            let key = #krate::__private::unescape(raw).map_err(|e| e.with_span((t.start + 1) as usize..(t.start + 1) as usize))?.into_owned();
            match key.as_str() {
                #( #decoded_arms )*
                #( #skip_decoded )*
                _ => {
                    if #deny_unknown {
                        return ::core::result::Result::Err(cur.error_at_key(t.start as usize, t.len as usize, #krate::ErrorKind::Unknown {
                            what: "field",
                            nearest: #krate::__private::nearest(&key, &[#( #field_names ),*]).map(::std::borrow::Cow::Borrowed),
                            name: key,
                            of: ::core::option::Option::None,
                        }));
                    }
                    cur.skip_value()?;
                }
            }
        } #unknown_tail
    }
}

/// A key no signature arm took, in a record with `flatten` or `rest`
/// fields: its escaped spelling decoded, then offered to each flattened
/// field past its prefix, then kept, refused or skipped.
#[allow(clippy::too_many_arguments)]
fn rich_fallback(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    entries: &[(String, TokenStream2)],
    skip_keys: &[String],
    deny_unknown: bool,
    field_names: &[&String],
    flats: &[&Field],
    rest: bool,
) -> TokenStream2 {
    let decoded = entries.iter().map(|(n, body)| quote! { #n => { #body break '__key; } });
    let skip_decoded = skip_keys.iter().map(|sk| quote! { #sk => { cur.skip_value()?; break '__key; } });
    let skips = skip_keys.iter().map(|sk| {
        let b = proc_macro2::Literal::byte_string(sk.as_bytes());
        quote! { if __kb == #b { cur.skip_value()?; break '__key; } }
    });
    let offers = flats.iter().map(|f| {
        let (i, of, prefix) = (flat_ident(&f.ident), fields_of(krate, life, &f.ty), f.flatten().unwrap_or_default());
        quote! {
            if let ::core::option::Option::Some(__k) = #krate::__private::Key::Text(__kb).strip(#prefix) {
                let __b = __borrowed.and_then(|__s| __s.strip_prefix(#prefix.as_bytes()));
                if #of::offer(&mut #i, __k, __b, 0, cur)? {
                    break '__key;
                }
            }
        }
    });
    let keep = rest.then(|| {
        quote! {
            cur.skip_value()?;
            __parso_rest.push(raw.as_bytes(), cur.raw_since(t.start).as_bytes());
            break '__key;
        }
    });
    let names = flats.iter().map(|f| {
        let (of, prefix) = (
            fields_of(krate, life, &f.ty),
            f.flatten().unwrap_or_default(),
        );
        quote! { #of::names(#prefix, &mut __names); }
    });
    let deny = deny_unknown.then(|| {
        quote! {
            let mut __names: ::std::vec::Vec<::std::string::String> =
                ::std::vec![#( ::std::string::String::from(#field_names) ),*];
            #( #names )*
            let __name = ::std::string::String::from_utf8_lossy(__kb).into_owned();
            let __e = #krate::Error::unknown_near(0, "field", &__name, &__names);
            return ::core::result::Result::Err(cur.error_at_key(t.start as usize, t.len as usize, __e.kind().clone()));
        }
    });
    quote! {
        '__key: {
            let raw = cur.borrow_range(ks, ke);
            let __esc: ::std::string::String;
            let (__kb, __borrowed): (&[u8], ::core::option::Option<&#life [u8]>) = if raw.as_bytes().contains(&b'\\') {
                __esc = #krate::__private::unescape(raw).map_err(|e| e.with_span((t.start + 1) as usize..(t.start + 1) as usize))?.into_owned();
                match __esc.as_str() {
                    #( #decoded )*
                    #( #skip_decoded )*
                    _ => {}
                }
                (__esc.as_bytes(), ::core::option::Option::None)
            } else {
                (raw.as_bytes(), ::core::option::Option::Some(raw.as_bytes()))
            };
            #( #skips )*
            #( #offers )*
            #keep
            #deny
            cur.skip_value()?;
        }
    }
}

/// `[a, b, …]` read positionally through the grammar's steps, each
/// element bound to its name, as an expression: `ctor` over those names,
/// handed back for the `Root` only the whole array yields. `short(k)` is
/// the message for a list that ends after `k` elements.
fn fixed_array(
    krate: &TokenStream2,
    binds: &[Ident],
    elems: &[TokenStream2],
    short: &dyn Fn(u32) -> TokenStream2,
    ctor: TokenStream2,
) -> TokenStream2 {
    let st = steps(krate);
    let short = |k: usize| {
        let kind = short(k as u32);
        quote! { return ::core::result::Result::Err(cur.error_of(#kind)) }
    };
    let mut parts = Vec::new();
    for (k, (bind, expr)) in binds.iter().zip(elems).enumerate() {
        let short = short(k);
        // Where the walk stands before an element: after the `[` for the
        // first, looked at and not pulled since another reader takes it,
        // and after a comma for the rest.
        parts.push(if k == 0 {
            quote! {
                let before = match elements.unless_empty(cur.peek_raw().kind) {
                    #st::Choice_elements::cons(before) => before,
                    #st::Choice_elements::nil(_) => { #short }
                };
            }
        } else {
            let comma = accept(quote! { comma }, quote! { s });
            quote! {
                let s = #st::pull(cur);
                let before = match rest.choose(s.kind()) {
                    ::core::result::Result::Ok(#st::Choice_elements_rest::more(comma)) => #comma.enter().only(),
                    ::core::result::Result::Ok(#st::Choice_elements_rest::nil(_)) => { #short }
                    ::core::result::Result::Err(refused) => {
                        return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                    }
                };
                // `[1,]`: what a comma promised isn't there.
            }
        });
        parts.push(quote! {
            let #bind = #expr;
            let rest = before.delegated().enter();
        });
    }
    // With no elements the `]` stands where the list would start, and
    // otherwise where it could go on.
    let (closing, at_end) = if binds.is_empty() {
        (quote! { #st::Choice_elements::nil(close) }, quote! { elements.choose(e.kind()) })
    } else {
        (quote! { #st::Choice_elements_rest::nil(close) }, quote! { rest.choose(e.kind()) })
    };
    let open = accept(quote! { open }, quote! { b });
    let closed = accept(quote! { close }, quote! { e });
    quote! {
        {
            let at_value = #st::begin_value();
            let b = #st::pull(cur);
            let ::core::result::Result::Ok(#st::Choice_value::array(open)) = at_value.choose(b.kind()) else {
                return ::core::result::Result::Err(
                    cur.type_err(b.tok(), "'['"),
                );
            };
            let elements = #open.enter();
            cur.enter()?;
            #( #parts )*
            let e = #st::pull(cur);
            let ::core::result::Result::Ok(#closing) = #at_end else {
                return ::core::result::Result::Err(
                    cur.tok_err(e.tok(), "']'"),
                );
            };
            let done = #closed;
            cur.exit();
            done.give(#ctor)
        }
    }
}

/// The grammar's steps, as the emitted code names them.
fn steps(krate: &TokenStream2) -> TokenStream2 {
    quote! { #krate::__private::json_grammar::steps }
}

/// `at.accept(held)`, or the error for the token it refused.
fn accept(at: TokenStream2, held: TokenStream2) -> TokenStream2 {
    quote! {
        match #at.accept(#held) {
            ::core::result::Result::Ok(next) => next,
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held(refused))
            }
        }
    }
}

/// A member's key read from a held token. A pair has one production, so
/// there is nothing to choose, and what a token that is no string should
/// have been is the pair's own text, not the string token's.
fn accept_key(krate: &TokenStream2, at: TokenStream2, held: TokenStream2) -> TokenStream2 {
    quote! {
        match #at.accept(#held) {
            ::core::result::Result::Ok(next) => next,
            ::core::result::Result::Err((_, found)) => {
                return ::core::result::Result::Err(
                    cur.expected_err(found, #krate::__private::json_grammar::choose_pair_expected_text()),
                )
            }
        }
    }
}

pub fn expand(input: TokenStream) -> TokenStream {
    let input: DeriveInput = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let c = match model::parse(&input, &crate::SPEC, Direction::Read) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error().into(),
    };
    // The crate the emitted code names: the type's own
    // `#[json(crate = path)]` where it says one, `parso-json` or the
    // facade's `json` otherwise (`Container::krate`, one resolver).
    let krate = c.krate("parso-json", "json");
    expand_container(&krate, &c)
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

fn expand_container(krate: &TokenStream2, c: &Container) -> syn::Result<TokenStream2> {
    let name = &c.ident;
    // The dialect the shared `Fields` emitter asks of JSON.
    let d = crate::dialect::Json { krate, c };
    // The trait lifetime: the type's own when it has exactly one, a
    // fresh 'i otherwise; the type's other parameters echo alongside.
    let life = trait_lifetime(&c.input.generics);
    let header = impl_header(c, &life);
    let (_, ty_generics, _) = c.input.generics.split_for_impl();
    let read_trait = quote! { #krate::Read<#life, #krate::Json> };
    let where_clause = emit::where_clause(c, |_| read_trait.clone());
    let mut fields_impl = quote! {};
    let kind = quote! { #krate::__private::kind };
    let kinds = emit::container_kinds(
        c,
        krate,
        &read_trait,
        // The walk's own unit: the literal.
        &quote! { #kind::NULL },
        // A variant is named by text or an object of it: no number.
        &quote! { #kind::TEXT | #kind::MAP },
        // Skipped tuple fields are excluded from the read shape.
        false,
    );
    let written = emit::container_written(
        c,
        krate,
        &read_trait,
        // The write's unit: the null literal, as the walk's is.
        &quote! { #kind::NULL },
        // Written, a variant is named by text, and what it holds is
        // the object of one pair: no number.
        &quote! { #kind::TEXT | #kind::MAP },
        // Skipped tuple fields are excluded from the written shape.
        false,
    );
    // The untagged order check's side of JSON, as the shared emitter
    // takes it from a format: this crate and its `Read`, a unit the
    // null literal read and written (`()` is read through no trait
    // here), and the format's name in the verdict consts'.
    let order = emit::Order { krate, read: read_trait.clone(), unit: quote! { #kind::NULL }, unit_written: quote! { #kind::NULL }, fmt: "JSON".into() };
    // The keys' checks of the struct variants that have a flattened
    // field, each variant's alone, and under a `tag` the tag's assert.
    let (vchecks, vheld) = match &c.body {
        Body::Enum { vars, .. } => model::variant_keys(
            c,
            vars,
            &quote! { #krate::__private },
            &quote! { #life },
            |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #krate::Json>> },
            false,
            match c.tagging() {
                Tagging::Internal(tag) => Some(tag.as_str()),
                _ => None,
            },
            model::Names::Read,
        ),
        Body::Struct { .. } => (quote! {}, quote! {}),
    };
    let via = emit::read_via(
        c,
        &read_trait,
        &quote! { #krate::Error },
        &quote! { cur.byte_pos() },
        &quote! { __at as usize..cur.byte_pos() as usize },
    );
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
                    false => field_read(krate, &life, f),
                }),
                _ => match shape {
                    // Written as an array, and read from either form, as the
                    // formats with a derive of their own read every struct.
                    MShape::Named(fields) if c.array() => {
                        let held;
                        (fields_impl, held) = fields::fields_impl(&d, fields);
                        let read =
                            tuple_read(krate, &life, quote! { Self }, fields, &format!("`{name}`"));
                        let object = object_walk( krate,
                            &life,
                            quote! { Self },
                            fields,
                            c.deny_unknown,
                            &[],
                            c.default(),
                        );
                        quote! {
                            #held
                            if ::core::matches!(#krate::__private::json_grammar::choose_value(cur.peek_raw().kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::object)) {
                                return { #object };
                            }
                            ::core::result::Result::Ok(#read)
                        }
                    }
                    MShape::Named(fields) => {
                        let held;
                        (fields_impl, held) = fields::fields_impl(&d, fields);
                        let read = object_walk( krate,
                            &life,
                            quote! { Self },
                            fields,
                            c.deny_unknown,
                            &[],
                            c.default(),
                        );
                        quote! { #held #read }
                    }
                    MShape::Tuple(fields) => {
                        let read =
                            tuple_read(krate, &life, quote! { Self }, fields, &format!("`{name}`"));
                        quote! { ::core::result::Result::Ok(#read) }
                    }
                    // As it is written: `null`.
                    MShape::Unit => quote! {
                        let v = cur.pull_raw();
                        if !::core::matches!(#krate::__private::json_grammar::choose_value(v.kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::null)) {
                            return ::core::result::Result::Err(cur.type_err(v, "null"));
                        }
                        ::core::result::Result::Ok(Self)
                    },
                },
            },
            Body::Enum { vars, .. } => match c.tagging() {
                Tagging::Untagged => untagged_body(c, krate, &life, name, vars, c.deny_unknown, &order),
                Tagging::Internal(tag) => {
                    fields_impl = fields::tagged_fields_impl(&d, vars, tag);
                    tagged_body( krate,
                        &life,
                        name,
                        vars,
                        c.deny_unknown,
                        tag,
                        c.tag_aliases(),
                    )?
                }
                Tagging::Adjacent(tag, content) => adjacent_body( krate,
                    &life,
                    name,
                    vars,
                    c.deny_unknown,
                    (tag, c.tag_aliases()),
                    (content, c.content_aliases()),
                ),
                Tagging::External => enum_body(krate, &life, name, vars, c.deny_unknown)?,
            },
        }
    };
    let body = emit::read_validated(
        c,
        body,
        &read_trait,
        &quote! { #krate::Error },
        &quote! { cur.byte_pos() },
        &quote! { __at as usize..cur.byte_pos() as usize },
    );
    // The untagged pairs' named verdict consts, beside the impl their
    // `read` names them from.
    let told = match (&c.body, c.tagging(), c.allow_undecided) {
        (Body::Enum { .. }, Tagging::Untagged, false) if !c.untagged.is_empty() => order.consts(c),
        _ => quote! {},
    };
    // A type's text as a map's key where it says `#[json(text_key)]` and
    // is one of the two shapes that spell a key (`emit::text_key`).
    let text_key = emit::text_key(c, krate);
    Ok(quote! {
        const _: () = {
            #header #read_trait for #name #ty_generics #where_clause {
                const KINDS: u16 = #kinds;
                const WRITTEN: u16 = #written;
                #[allow(unused_variables, unreachable_code, clippy::all)]
                fn read(
                    cur: &mut #krate::Reader<#life>,
                ) -> ::core::result::Result<Self, #krate::Error> {
                    #vheld
                    #body
                }
            }
            #told
            #vchecks
            #fields_impl
            #text_key
        };
    })
}

/// A tuple struct's or variant's fields by place, `[a, b, …]`: the value.
fn tuple_read(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    path: TokenStream2,
    fields: &[Field],
    what: &str,
) -> TokenStream2 {
    // A field skipped this direction alone is still a place: its
    // value read and dropped, so the places after it stay theirs.
    let read: Vec<&Field> = fields.iter().filter(|f| !f.skip() || f.placed()).collect();
    let n = read.len();
    let binds: Vec<Ident> = (0..n).map(|k| format_ident!("e{k}")).collect();
    let elems: Vec<TokenStream2> = read
        .iter()
        .map(|f| match f.placed() {
            true => quote! { cur.skip_value()? },
            false => field_read(krate, life, f),
        })
        .collect();
    let mut k = 0usize;
    let members: Vec<TokenStream2> = fields
        .iter()
        .map(|f| {
            let member = &f.member;
            if f.skip() {
                let d = f.place_default();
                if f.placed() {
                    // The value its bind holds is dropped.
                    k += 1;
                }
                quote! { #member: #d }
            } else {
                let b = &binds[k];
                k += 1;
                quote! { #member: #b }
            }
        })
        .collect();
    let what = what.to_owned();
    let short = move |k: u32| {
        quote! {
            #krate::ErrorKind::Type {
                expected: ::std::format!("an array of {} for {}", #n, #what).into(),
                found: ::std::format!("one of {}", #k).into(),
            }
        }
    };
    let read = fixed_array( krate,
        &binds,
        &elems,
        &short,
        quote! { #path { #(#members),* } },
    );
    quote! {{ #read }}
}

// ---- untagged -----------------------------------------------------------
//
// An untagged enum reads the first variant that takes the value, so a
// value written by a later variant must not be one an earlier variant
// reads: for variants j < k, nothing variant k writes is read by j.
// Which pairs there are, and where their payloads meet, the model says
// once for every by-name format (`Container::untagged`), and what the
// values at those meeting places are is what the variants' own `Read`s
// say — the kinds the later one writes there against the kinds the
// earlier one reads, and, where text is all they share, the language of
// text each reads — `emit::Order`'s named const per pair, matched on by
// the read, as every record format's is. The derive looks at no type's
// spelling: a float before an integer is shadowed because `f64` reads
// the integer kind, and a struct beside a text is told apart because
// its `Read` says a map. A payload whose `Read` says any kind — one read
// `from` or `try_from` another, written `into` one — is never told apart,
// and the pair is refused unless the enum says
// `#[parso(allow_undecided)]`; a `flatten` field's pair likewise. Two
// variants that hold the same type are refused by the shared model for
// every format.

/// An untagged enum's read: each variant whose payload may start with
/// the kind of value ahead, in declaration order, the first that reads
/// wins, and each try rewinds the cursor (position, depth, frames)
/// before the next. The write side is the payload without a tag.
///
/// Before the tries, the order the model found is held by what the
/// variants read ([`emit::Order::checks`]): for every pair, the named
/// `TOLD_APART_JSON` const of some leaf of it — matched on by inline
/// `const`s of `panic!`, `E0080` at the later variant where a leaf
/// shares a kind besides text and at each variant where text is all
/// they share and its languages do not tell them apart — unless the
/// enum says `allow_undecided`.
fn untagged_body(
    c: &Container,
    krate: &TokenStream2,
    life: &syn::Lifetime,
    name: &Ident,
    vars: &[Var],
    deny: bool,
    order: &emit::Order,
) -> TokenStream2 {
    let checks = order.checks(c);
    // The variants that may read the kind of value ahead, in order, each
    // from where the value starts; the tries a level of nesting, and
    // what they read again bounded (`Reader::retry`).
    let name_str = name.to_string();
    let read_trait = quote! { #krate::Read<#life, #krate::Json> };
    let kind = quote! { #krate::__private::kind };
    let tries = vars.iter().map(|v| {
        let vident = &v.ident;
        let path = quote! { #name::#vident };
        // Skipped tuple fields are excluded so a single active field
        // matches the value's own kind rather than `ARRAY`.
        let kinds = emit::shape_kinds(krate, c, &read_trait, &quote! { #kind::NULL }, false, &v.shape);
        let value = match &v.shape {
            MShape::Tuple(f) => {
                let active: Vec<usize> = f.iter().enumerate().filter(|(_, fl)| !fl.skip() || fl.placed()).map(|(i, _)| i).collect();
                if active.len() == 1 {
                    let keep = active[0];
                    let args: Vec<_> = f.iter().enumerate().map(|(i, fl)| {
                        if i == keep {
                            if fl.skip() && fl.placed() {
                                let d = fl.place_default();
                                quote! {{ cur.skip_value()?; #d }}
                            } else {
                                field_read(krate, life, fl)
                            }
                        } else {
                            fl.place_default()
                        }
                    }).collect();
                    quote! { (|| -> ::core::result::Result<_, #krate::Error> {
                        ::core::result::Result::Ok(#path(#(#args),*))
                    })() }
                } else {
                    let value = tuple_read(krate, life, path, f, &format!("variant `{}`", v.name));
                    quote! { (|| -> ::core::result::Result<_, #krate::Error> { ::core::result::Result::Ok(#value) })() }
                }
            }
            // Only `null` is of this kind: it is read whole by the kind.
            MShape::Unit => quote! {{
                cur.pull_raw();
                ::core::result::Result::<_, #krate::Error>::Ok(#path)
            }},
            MShape::Named(f) => {
                let walk = object_walk(krate, life, path, f, deny, &[], None);
                quote! { (|| -> ::core::result::Result<_, #krate::Error> { #walk })() }
            }
        };
        quote! {
            if #kinds & __kind != 0 {
                match #value {
                    ::core::result::Result::Ok(v) => {
                        cur.exit();
                        return ::core::result::Result::Ok(v);
                    }
                    ::core::result::Result::Err(e) => cur.retry(__mark, e)?,
                }
            }
        }
    });
    quote! {
        #checks
        cur.enter()?;
        let __kind = cur.value_kind();
        let __mark = cur.checkpoint();
        #(#tries)*
        return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Type {
            expected: ::std::format!("a value of a variant of `{}`", #name_str).into(),
            found: ::std::borrow::Cow::Borrowed("one of none"),
        }));
    }
}

/// `#[parso(deny_unknown)]` — strict-schema mode.
// ---- the enum lowering ----------------------------------------------

/// The two-shape enum read: bare string → unit variants; one-entry
/// object → per-kind payload. The tag object pushes a depth+path
/// frame (recursive `E::N(Box<E>)` would otherwise recurse
/// unguarded — a stack overflow before any limit fires).
fn enum_body(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    name: &Ident,
    vars: &[Var],
    deny_unknown: bool,
) -> Result<TokenStream2, syn::Error> {
    let variant_names: Vec<&String> = vars.iter().map(|v| &v.name).collect();

    // ---- shape 1: the bare string names a UNIT variant ----------
    let string_entries: Vec<_> = vars
        .iter()
        .filter(|v| !v.other)
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let body = match &v.shape {
                MShape::Unit => quote! {
                    ::core::result::Result::Ok(#path)
                },
                _ => quote! {
                    ::core::result::Result::Err(
                        cur.err_span(t, #krate::ErrorKind::Type {
                            expected: ::std::borrow::Cow::Borrowed("a variant that holds a value"),
                            found: ::std::borrow::Cow::Borrowed("its name alone"),
                        }),
                    )
                },
            };
            v.read_names().map(|n| (n.to_owned(), body.clone())).collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .concat();
    let (string_arms, string_decoded) = sig_arms(string_entries);
    // A name no variant has: the `other` variant, where there is one.
    // Where it holds a value, that is the name, made `From` the `String`.
    let other = vars.iter().find(|v| v.other).map(|v| {
        let id = &v.ident;
        match Container::holds_name(v) {
            true => quote! { #name::#id(::core::convert::From::from(name)) },
            false => quote! { #name::#id },
        }
    });
    let string_other = other.as_ref().map(|o| quote! { return ::core::result::Result::Ok(#o); });
    let object_unknown = other.as_ref().map(|o| quote! { if true { cur.skip_value()?; break '__variant #o; } });
    let string_dispatch = quote! {
        let ks = t.start + 1;
        let ke = t.start + t.len - 1;
        match (cur.byte_at(ks), ke - ks) {
            #( #string_arms )*
            _ => {
                let raw = cur.borrow_range(ks, ke);
                let name = if raw.as_bytes().contains(&b'\\') {
                    #krate::__private::unescape(raw).map_err(|e| e.with_span((t.start + 1) as usize..(t.start + 1) as usize))?.into_owned()
                } else {
                    raw.to_owned()
                };
                match name.as_str() {
                    #( #string_decoded )*
                    _ => {
                        #string_other
                        return ::core::result::Result::Err(
                            cur.err_span(t, #krate::ErrorKind::unknown_variant(&name, ::core::stringify!(#name), &[#( #variant_names ),*])),
                        );
                    }
                }
            }
        }
    };

    // ---- shape 2: the one-entry object --------------------------
    let object_entries: Vec<_> = vars
        .iter()
        .filter(|v| !v.other)
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let vname = &v.name;
            let body = match &v.shape {
                MShape::Unit => quote! {{
                    // object form never carries a unit variant
                    // (Stream: "expected a newtype variant")
                    return ::core::result::Result::Err(
                        cur.error_of(#krate::ErrorKind::Type {
                            expected: ::std::borrow::Cow::Borrowed("a variant's name alone"),
                            found: ::std::borrow::Cow::Borrowed("a map of it to a value"),
                        }),
                    );
                }},
                MShape::Tuple(fields) => {
                    let active: Vec<usize> = fields.iter().enumerate().filter(|(_, fl)| !fl.skip() || fl.placed()).map(|(i, _)| i).collect();
                    if active.len() == 1 {
                        let keep = active[0];
                        let args: Vec<_> = fields.iter().enumerate().map(|(i, fl)| {
                            if i == keep {
                                if fl.skip() && fl.placed() {
                                    let d = fl.place_default();
                                    quote! {{ cur.skip_value()?; #d }}
                                } else {
                                    field_read(krate, life, fl)
                                }
                            } else {
                                fl.place_default()
                            }
                        }).collect();
                        quote! { #path(#(#args),*) }
                    } else {
                        tuple_read(krate, life, path, fields, &format!("variant `{vname}`"))
                    }
                }
                MShape::Named(fields) => {
                    // object_walk ends in Ok(ctor); the variant arm
                    // yields the bare value — unwrap here.
                    let walk = object_walk(krate, life, path, fields, deny_unknown, &[], None);
                    quote! {{
                        (|| -> ::core::result::Result<_, #krate::Error> { #walk })()?
                    }}
                }
            };
            v.read_names().map(|n| (n.to_owned(), body.clone())).collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .concat();
    let (object_arms, object_decoded) = sig_arms(object_entries);
    let st = steps(krate);
    let open = accept(quote! { open }, quote! { t });
    let key = accept(quote! { first.enter().only() }, quote! { k });
    let closed = accept(quote! { close }, quote! { cl });
    let object_dispatch = quote! {
        let members = #open.enter();
        let k = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_members::cons(first)) = members.choose(k.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(k.tok(), "a variant name"),
            );
        };
        let (k, colon) = #key;
        let ks = k.start + 1;
        let ke = k.start + k.len - 1;
        let value = match colon.accept(#st::pull(cur)) {
            ::core::result::Result::Ok(value) => value,
            ::core::result::Result::Err((_, c)) => {
                return ::core::result::Result::Err(
                    cur.tok_err(c, "':' after variant name"),
                );
            }
        };
        cur.enter()?;
        let v = '__variant: { match (cur.byte_at(ks), ke - ks) {
            #( #object_arms )*
            _ => {
                let raw = cur.borrow_range(ks, ke);
                let name = if raw.as_bytes().contains(&b'\\') {
                    #krate::__private::unescape(raw).map_err(|e| e.with_span((k.start + 1) as usize..(k.start + 1) as usize))?.into_owned()
                } else {
                    raw.to_owned()
                };
                match name.as_str() {
                    #( #object_decoded )*
                    _ => {
                        #object_unknown
                        return ::core::result::Result::Err(
                            cur.err_span(k, #krate::ErrorKind::unknown_variant(&name, ::core::stringify!(#name), &[#( #variant_names ),*])),
                        );
                    }
                }
            }
        } };
        let cl = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) = value.delegated().enter().choose(cl.kind()) else {
            return ::core::result::Result::Err(
                cur.tok_err(cl.tok(), "'}'"),
            );
        };
        #closed;
        cur.exit();
        ::core::result::Result::Ok(v)
    };

    let string = accept(quote! { string }, quote! { t });
    Ok(quote! {
        let t = #st::pull(cur);
        match #st::begin_value().choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_value::string(string)) => {
                let (t, _) = #string;
                #string_dispatch
            }
            ::core::result::Result::Ok(#st::Choice_value::object(open)) => { #object_dispatch }
            _ => {
                return ::core::result::Result::Err(
                    cur.type_err(t.tok(), "an enum"),
                );
            }
        }
    })
}

/// `#[parso(tag = "key")]` — the internally tagged read. One checkpoint; a
/// scan pass finds the tag (non-tag values skipped at the token
/// level — the same lenience unknown fields get everywhere; a
/// second tag key is `duplicate field`, none is `missing field`,
/// serde's phrases; an unknown name errors at the tag value's
/// span); a rewind to the checkpoint; then the variant's
/// own `object_walk` with the tag key in the skip set: never a
/// field, never an unknown-field error. serde buffers the whole
/// object into a `Content` tree to do this; the walk scans twice
/// and allocates nothing.
/// Where the variants have an `index` (the model has made it every
/// one's), the tag's value read as an integer and made the variant's
/// name: an unknown number the `other` variant's, or an error naming
/// every variant — [`emit::index_tag`]'s, said the walk's way.
pub(crate) fn index_tag(krate: &TokenStream2, vars: &[Var]) -> Option<TokenStream2> {
    let names: Vec<&String> = vars.iter().map(|v| &v.name).collect();
    emit::index_tag(
        vars,
        &quote! { cur.value::<i64>()? },
        |v| {
            let i = proc_macro2::Literal::i64_unsuffixed(v.index.expect("each has one"));
            vec![quote! { #i }]
        },
        |n| quote! { ::std::string::String::from(#n) },
        quote! {
            __n => return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Unknown {
                what: "variant",
                nearest: ::core::option::Option::None,
                name: ::std::format!("{__n} (of {})", [#( #names ),*].join(", ")),
                of: ::core::option::Option::None,
            })),
        },
    )
}

/// `tag = "t", content = "c"`: the tag found first, anywhere in the
/// object, then the object read again from its start for the content,
/// read as the variant holds it; a unit variant has none. Any other key
/// is skipped, or under `deny_unknown` refused.
fn adjacent_body(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    name: &Ident,
    vars: &[Var],
    deny: bool,
    (tag, tag_aliases): (&str, &[String]),
    (content, content_aliases): (&str, &[String]),
) -> TokenStream2 {
    let tags: Vec<&str> = std::iter::once(tag)
        .chain(tag_aliases.iter().map(String::as_str))
        .collect();
    let contents: Vec<&str> = std::iter::once(content)
        .chain(content_aliases.iter().map(String::as_str))
        .collect();
    let variant_names: Vec<&String> = vars.iter().map(|v| &v.name).collect();
    let missing = match vars.iter().find(|v| v.default) {
        Some(v) => {
            let vname = &v.name;
            quote! { ::std::string::String::from(#vname) }
        }
        None => quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Missing { field: ::std::borrow::Cow::Borrowed(#tag) }))
        },
    };
    let held = vars
        .iter()
        .filter(|v| !matches!(v.shape, MShape::Unit) && !v.other)
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let value = match &v.shape {
                MShape::Tuple(fields) => {
                    let active: Vec<usize> = fields.iter().enumerate().filter(|(_, fl)| !fl.skip() || fl.placed()).map(|(i, _)| i).collect();
                    if active.len() == 1 {
                        let keep = active[0];
                        let args: Vec<_> = fields.iter().enumerate().map(|(i, fl)| {
                            if i == keep {
                                if fl.skip() && fl.placed() {
                                    let d = fl.place_default();
                                    quote! {{ cur.skip_value()?; #d }}
                                } else {
                                    field_read(krate, life, fl)
                                }
                            } else {
                                fl.place_default()
                            }
                        }).collect();
                        quote! { #path(#(#args),*) }
                    } else {
                        tuple_read(krate, life, path, fields, &format!("variant `{}`", v.name))
                    }
                }
                _ => {
                    let walk = object_walk(krate, life, path, v.shape.fields(), deny, &[], None);
                    quote! { (|| -> ::core::result::Result<_, #krate::Error> { #walk })()? }
                }
            };
            let names = v.read_names();
            quote! { #(#names)|* => #value, }
        });
    let units = vars
        .iter()
        .filter(|v| matches!(v.shape, MShape::Unit) && !v.other)
        .map(|v| {
            let vident = &v.ident;
            let names = v.read_names();
            quote! { (::core::option::Option::None, #(#names)|*) => #name::#vident, }
        });
    let known = vars
        .iter()
        .filter(|v| !v.other)
        .flat_map(|v| v.read_names().map(str::to_owned).collect::<Vec<_>>());
    let unknown = match vars.iter().find(|v| v.other) {
        Some(o) => {
            let id = &o.ident;
            let value = match Container::holds_name(o) {
                true => quote! { #name::#id(::core::convert::From::from(__name)) },
                false => quote! { #name::#id },
            };
            quote! { _ => { cur.rewind(__mark); cur.skip_value()?; return ::core::result::Result::Ok(#value); } }
        }
        None => quote! {
            _ => return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::unknown_variant(&__name, ::core::stringify!(#name), &[#( #variant_names ),*]))),
        },
    };
    let tag_value = match index_tag(krate, vars) {
        Some(index) => index,
        None => quote! { cur.value::<::std::string::String>()? },
    };
    let other_key = match deny {
        // The key's text is the `Cow` the reader gives, borrowed where it
        // has no escape; the error keeps its own.
        true => quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Unknown {
                what: "field",
                nearest: ::core::option::Option::None,
                name: __key.into_owned(),
                of: ::core::option::Option::None,
            }))
        },
        false => quote! { cur.skip_value()? },
    };
    quote! {
        let __mark = cur.checkpoint();
        let mut __tag: ::core::option::Option<::std::string::String> = ::core::option::Option::None;
        if cur.begin_object()? {
            while let ::core::option::Option::Some(__k) = cur.next_key()? {
                if ::core::matches!(&*cur.decode_key(__k)?, #(#tags)|*) {
                    if __tag.is_some() {
                        return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Duplicate {
                            what: "field",
                            name: ::std::string::String::from(#tag),
                            first: ::core::option::Option::None,
                        }));
                    }
                    __tag = ::core::option::Option::Some(#tag_value);
                } else {
                    cur.skip_value()?;
                }
            }
        }
        let __name = match __tag {
            ::core::option::Option::Some(__found) => __found,
            ::core::option::Option::None => { #missing }
        };
        match __name.as_str() {
            #(#known)|* => {}
            #unknown
        }
        cur.reread(__mark)?;
        let mut __held = ::core::option::Option::None;
        if cur.begin_object()? {
            while let ::core::option::Option::Some(__k) = cur.next_key()? {
                let __key = cur.decode_key(__k)?;
                if ::core::matches!(&*__key, #(#contents)|*) {
                    if __held.is_some() {
                        return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Duplicate {
                            what: "field",
                            name: ::std::string::String::from(#content),
                            first: ::core::option::Option::None,
                        }));
                    }
                    __held = ::core::option::Option::Some(match __name.as_str() {
                        #(#held)*
                        _ => {
                            cur.skip_value()?;
                            continue;
                        }
                    });
                } else if ::core::matches!(&*__key, #(#tags)|*) {
                    cur.skip_value()?;
                } else {
                    #other_key;
                }
            }
        }
        ::core::result::Result::Ok(match (__held, __name.as_str()) {
            (::core::option::Option::Some(__v), _) => __v,
            #(#units)*
            (::core::option::Option::None, _) => {
                return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Missing { field: ::std::borrow::Cow::Borrowed(#content) }));
            }
        })
    }
}

fn tagged_body(
    krate: &TokenStream2,
    life: &syn::Lifetime,
    name: &Ident,
    vars: &[Var],
    deny: bool,
    tag: &str,
    tag_aliases: &[String],
) -> Result<TokenStream2, syn::Error> {
    // The model has refused a variant of fields by place and a field
    // named as the tag.
    let variant_names: Vec<&String> = vars.iter().map(|v| &v.name).collect();
    // The tag's key, or one of its aliases: by its bytes where it has no
    // escape, as it mostly has not, else decoded.
    let tags: Vec<&str> = std::iter::once(tag).chain(tag_aliases.iter().map(String::as_str)).collect();
    let by_bytes = tags.iter().map(|t| {
        let (first, len) = (t.as_bytes()[0], t.len() as u32);
        quote! { (cur.byte_at(ks), ke - ks) == (#first, #len) && cur.key_content_is(ks, ke, #t) }
    });
    let tag_hit = quote! {
        #(#by_bytes)||* || {
            let raw = cur.borrow_range(ks, ke);
            raw.as_bytes().contains(&b'\\') && ::core::matches!(&*#krate::__private::unescape(raw).map_err(|e| e.with_span(ks as usize..ks as usize))?, #(#tags)|*)
        }
    };

    // pass 1's validation dispatch: record the matched name (the
    // sig machinery over the tag VALUE's content bounds)
    let validate_entries: Vec<_> = vars
        .iter()
        .filter(|v| !v.other)
        .flat_map(|v| {
            let vname = &v.name;
            v.read_names()
                .map(|n| {
                    (n.to_owned(), quote! {
                        __tag = ::core::option::Option::Some(::std::string::String::from(#vname));
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let unknown_tag = match vars.iter().find(|v| v.other) {
        Some(v) => {
            let vname = &v.name;
            quote! {
                __tag = ::core::option::Option::Some(::std::string::String::from(#vname));
                __other_name = ::core::option::Option::Some(::core::clone::Clone::clone(&__vname));
            }
        }
        None => quote! {
            return ::core::result::Result::Err(
                cur.err_span(v, #krate::ErrorKind::unknown_variant(&__vname, ::core::stringify!(#name), &[#( #variant_names ),*])),
            );
        },
    };
    let (validate_arms, validate_decoded) = sig_arms(validate_entries);
    // An object without the tag is the `default` variant, where one is.
    let missing = match vars.iter().find(|v| v.default) {
        Some(v) => {
            let vname = &v.name;
            quote! { ::std::string::String::from(#vname) }
        }
        None => quote! {
            cur.exit();
            return ::core::result::Result::Err(
                cur.error_of(#krate::ErrorKind::Missing { field: ::std::borrow::Cow::Borrowed(#tag) }),
            );
        },
    };

    let skip_tags: Vec<String> = ::core::iter::once(tag)
        .chain(tag_aliases.iter().map(String::as_str))
        .map(str::to_owned)
        .collect();
    // pass 2: the variant's own walk, the tag key (and aliases) skipped
    let walk_arms: Vec<_> = vars
        .iter()
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let vname = &v.name;
            if v.other {
                return if Container::holds_name(v) {
                    quote! { #vname => {
                        cur.skip_value()?;
                        ::core::result::Result::Ok(#path(::core::convert::From::from(__other_name.unwrap_or_default())))
                    } }
                } else {
                    quote! { #vname => {
                        cur.skip_value()?;
                        ::core::result::Result::Ok(#path)
                    } }
                };
            }
            let walk = object_walk(krate, life, path, v.shape.fields(), deny, &skip_tags, None);
            quote! { #vname => { #walk } }
        })
        .collect();

    let st = steps(krate);
    let open = accept(quote! { open }, quote! { t });
    let key = accept_key(krate, quote! { before.enter().only() }, quote! { held });
    let colon = accept(quote! { colon }, quote! { #st::pull(cur) });
    let comma = accept(quote! { comma }, quote! { s });
    let name = accept(quote! { name }, quote! { v });
    let close_empty = accept(quote! { close }, quote! { t });
    let close_after = accept(quote! { close }, quote! { s });
    // The tag's value: where the variants have an `index`, that number.
    let read_name = match index_tag(krate, vars) {
        Some(index) => quote! { __tag = ::core::option::Option::Some(#index); },
        None => quote! {
                    let v = #st::pull(cur);
                    let ::core::result::Result::Ok(#st::Choice_value::string(name)) = #st::begin_value().choose(v.kind()) else {
                        return ::core::result::Result::Err(
                            cur.tok_err(v.tok(), "a variant name"),
                        );
                    };
                    let (v, _) = #name;
                    let ks = v.start + 1;
                    let ke = v.start + v.len - 1;
                    let raw = cur.borrow_range(ks, ke);
                    let __vname = if raw.as_bytes().contains(&b'\\') {
                        #krate::__private::unescape(raw).map_err(|e| e.with_span((v.start + 1) as usize..(v.start + 1) as usize))?.into_owned()
                    } else {
                        raw.to_owned()
                    };
                    match (cur.byte_at(ks), ke - ks) {
                        #( #validate_arms )*
                        _ => {
                            match __vname.as_str() {
                                #( #validate_decoded )*
                                _ => { #unknown_tag }
                            }
                        }
                    }
        },
    };
    Ok(quote! {
        let __mark = cur.checkpoint();
        // ---- pass 1: find the tag (values skipped at the token
        // level; nothing is materialized) ----
        let t = #st::pull(cur);
        let ::core::result::Result::Ok(#st::Choice_value::object(open)) = #st::begin_value().choose(t.kind()) else {
            return ::core::result::Result::Err(
                cur.type_err(t.tok(), "'{'"),
            );
        };
        let members = #open.enter();
        // frame-honest like the walk (D4): the maintained path must
        // agree with the batch's reconstructed one — the object
        // pushes a frame, every key names it, by its RAW content
        // (exactly what reconstruction reads)
        cur.enter()?;
        let mut __tag: ::core::option::Option<::std::string::String> =
            ::core::option::Option::None;
        #[allow(unused_mut, unused_variables, unused_assignments)]
        let mut __other_name: ::core::option::Option<::std::string::String> = ::core::option::Option::None;
        let t = #st::pull(cur);
        let _scanned = match members.choose(t.kind()) {
            ::core::result::Result::Ok(#st::Choice_members::nil(close)) => #close_empty,
            ::core::result::Result::Err(refused) => {
                return ::core::result::Result::Err(cur.refused_held((refused, t.tok())))
            }
            ::core::result::Result::Ok(#st::Choice_members::cons(first)) => {
            let (mut before, mut held) = (first, t);
            'scan: loop {
                let (t, colon) = #key;
                let ks = t.start + 1;
                let ke = t.start + t.len - 1;
                let value = #colon;
                let __hit = #tag_hit;
                if __hit {
                    if __tag.is_some() {
                        return ::core::result::Result::Err(
                            cur.error_of(#krate::ErrorKind::Duplicate {
                                what: "field",
                                name: ::std::string::String::from(#tag),
                                first: ::core::option::Option::None,
                            }),
                        );
                    }
                    #read_name
                } else {
                    cur.skip_value()?;
                }
                let s = #st::pull(cur);
                match value.delegated().enter().choose(s.kind()) {
                    ::core::result::Result::Ok(#st::Choice_members_rest::more(comma)) => {
                        before = #comma.enter().only();
                        held = #st::pull(cur);
                        continue 'scan;
                    }
                    ::core::result::Result::Ok(#st::Choice_members_rest::nil(close)) => break 'scan #close_after,
                    ::core::result::Result::Err(refused) => {
                        return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                    }
                }
            }
            }
        };
        let __name = match __tag {
            ::core::option::Option::Some(n) => n,
            ::core::option::Option::None => { #missing }
        };
        cur.exit();
        // ---- pass 2: the variant's own walk over the same bytes ----
        cur.reread(__mark)?;
        match __name.as_str() {
            #( #walk_arms )*
            _ => {
                // pass 1 validated the name; this is unreachable —
                // total without panicking in user code
                return ::core::result::Result::Err(
                    cur.error_of(#krate::ErrorKind::Unknown {
                        what: "variant",
                        nearest: ::core::option::Option::None,
                        name: __name,
                        of: ::core::option::Option::None,
                    }),
                );
            }
        }
    })
}

// ---- the value expression: pulls a token, converts -----------

/// A type's std spelling and its one argument, where the type is the
/// standard library's own as the derive spells it: one segment
/// (`String`, `Option<u8>`), or a path under `std`/`core`/`alloc`
/// (`::std::vec::Vec<u8>`), with the arguments the inline paths know
/// — `Vec`, `Option` and `Box` one type argument, `String` and the
/// numbers none, `Cow` a lifetime and `str`. Anything else is not
/// std's: a namesake on its own path (`my::String`), or std's name
/// with other arguments (`Vec<u8, 4>`), or a `Cow` that holds
/// something but `str` — and no inline path matches it, so the type
/// goes by its own impls. A type held through a `$t:ty` arrives a
/// `Group` and is looked through, as a parenthesized one is.
pub(crate) fn std_spelling(ty: &syn::Type) -> (String, Option<&syn::Type>) {
    let mut ty = ty;
    loop {
        ty = match ty {
            syn::Type::Group(g) => &g.elem,
            syn::Type::Paren(p) => &p.elem,
            _ => break,
        };
    }
    let syn::Type::Path(p) = ty else {
        return (String::new(), None);
    };
    // One segment, or the first under `std`/`core`/`alloc`: a name on
    // any other path is a namesake's, whatever its last segment says.
    let segs = &p.path.segments;
    let theirs = segs.len() == 1
        || segs
            .first()
            .is_some_and(|s| matches!(s.ident.to_string().as_str(), "std" | "core" | "alloc"));
    if p.qself.is_some() || !theirs {
        return (String::new(), None);
    }
    let Some(seg) = segs.last() else {
        return (String::new(), None);
    };
    let name = seg.ident.to_string();
    let args = match &seg.arguments {
        // A path segment's own argument list is none: `String`, `u8`.
        syn::PathArguments::None => return (name, None),
        // A function type's parentheses are no std type's arguments.
        syn::PathArguments::Parenthesized(_) => return (String::new(), None),
        syn::PathArguments::AngleBracketed(a) => &a.args,
    };
    if name == "Cow" {
        // The `Cow` a string is read and written as holds `str`: a
        // lifetime, then it. A `Cow<'a, [u32]>` is another type by
        // the same name, and goes by its own impls.
        let held = matches!(args.last(), Some(syn::GenericArgument::Type(t))
            if matches!(t, syn::Type::Path(q) if q.qself.is_none() && q.path.is_ident("str")));
        let life = args.len() == 1
            || (args.len() == 2
                && matches!(args.first(), Some(syn::GenericArgument::Lifetime(_))));
        return if held && life { (name, None) } else { (String::new(), None) };
    }
    // One type argument and nothing else: `Vec<u8>`, `Option<T>`. A
    // second argument, or a lifetime or a constant beside, is a
    // namesake's (`Vec<u8, 4>`), and no inline path matches it.
    let mut one = None;
    let mut types = 0;
    for a in args {
        if let syn::GenericArgument::Type(t) = a {
            one = Some(t);
            types += 1;
        } else {
            return (String::new(), None);
        }
    }
    if types == 1 {
        (name, one)
    } else {
        (name, None)
    }
}

fn val_expr(krate: &TokenStream2, life: &syn::Lifetime, ty: &syn::Type) -> TokenStream2 {
    if let syn::Type::Reference(r) = ty
        && r.mutability.is_none()
        && matches!(&*r.elem, syn::Type::Path(pp) if pp.qself.is_none() && pp.path.is_ident("str"))
    {
        return quote! {{
            let v = cur.pull_raw();
            if !::core::matches!(#krate::__private::json_grammar::choose_value(v.kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::string))  {
                return ::core::result::Result::Err(
                    cur.type_err(v, "a string"),
                );
            }
            if cur.text_i(v).as_bytes().contains(&b'\\') {
                return ::core::result::Result::Err(
                    cur.err_span(v, #krate::ErrorKind::Custom {
                        message: ::std::string::String::from(
                            "a string with escapes, which a `&str` cannot borrow: read a `Cow<str>` or a `String`",
                        ),
                    }),
                );
            }
            cur.borrow_range(v.start + 1, v.start + v.len - 1)
        }};
    }
    // Tuples: `[a, b, …]` positionally, fixed arity (the same
    // peek-short/separator scaffold tuple variants use).
    if let syn::Type::Tuple(tt) = ty {
        let n = tt.elems.len();
        let binds: Vec<_> = (0..n).map(|k| format_ident!("e{k}")).collect();
        let elems: Vec<_> = tt
            .elems
            .iter()
            .map(|ty| val_expr(krate, life, ty))
            .collect();
        let short = |k: u32| {
            quote! {
                #krate::ErrorKind::Type {
                    expected: ::std::format!("an array of {}", #n).into(),
                    found: ::std::format!("one of {}", #k).into(),
                }
            }
        };
        let read = fixed_array(krate, &binds, &elems, &short, quote! { ( #( #binds, )* ) });
        return quote! {{ #read }};
    }
    // What is spelt as std's is read inline; a namesake goes by its
    // own impls (the fallback).
    let (id, arg) = std_spelling(ty);
    match (id.as_str(), arg) {
        ("u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32"
        | "i64" | "isize" | "f32" | "f64", None) => {
            // An `f64` is read by the crate's own conversion, one pass over
            // the digits where that is exact; every other number by `str`'s.
            let parsed = if id == "f64" {
                quote! { #krate::__private::parse_f64(cur.text_i(v)).ok_or(()) }
            } else if id == "f32" {
                // Past `f32::MAX` is no number an `f32` is written as.
                quote! { cur.text_i(v).parse::<f32>().ok().filter(|x| x.is_finite()).ok_or(()) }
            } else {
                quote! { cur.text_i(v).parse::<#ty>() }
            };
            let target = id.to_string();
            quote! {{
                let v = cur.pull_raw();
                if !::core::matches!(#krate::__private::json_grammar::choose_value(v.kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::number))  {
                    return ::core::result::Result::Err(
                        cur.type_err(v, "a number"),
                    );
                }
                match #parsed {
                    ::core::result::Result::Ok(x) => x,
                    ::core::result::Result::Err(_) => {
                        let value = ::std::string::String::from(cur.text_i(v));
                        return ::core::result::Result::Err(
                            cur.err_span(v, #krate::ErrorKind::Range { value, target: ::std::borrow::Cow::Borrowed(#target) }),
                        );
                    }
                }
            }}
        }
        ("bool", None) => quote! {{
            let v = cur.pull_raw();
            match #krate::__private::json_grammar::choose_value(v.kind) {
                ::core::option::Option::Some(#krate::__private::json_grammar::Prod::r#true) => true,
                ::core::option::Option::Some(#krate::__private::json_grammar::Prod::r#false) => false,
                _ => {
                    return ::core::result::Result::Err(
                        cur.type_err(v, "a boolean"),
                    )
                }
            }
        }},
        ("String", None) => quote! {{
            let v = cur.pull_raw();
            if !::core::matches!(#krate::__private::json_grammar::choose_value(v.kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::string))  {
                return ::core::result::Result::Err(
                    cur.type_err(v, "a string"),
                );
            }
            let body = cur.borrow_range(
                v.start + 1,
                v.start + v.len - 1,
            );
            match #krate::__private::unescape(body) {
                ::core::result::Result::Ok(d) => d.into_owned(),
                ::core::result::Result::Err(e) => {
                    return ::core::result::Result::Err(e.with_span((v.start + 1) as usize..(v.start + 1) as usize))
                }
            }
        }},
        ("Cow", None) => quote! {{
            let v = cur.pull_raw();
            if !::core::matches!(#krate::__private::json_grammar::choose_value(v.kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::string))  {
                return ::core::result::Result::Err(
                    cur.type_err(v, "a string"),
                );
            }
            let body = cur.borrow_range(
                v.start + 1,
                v.start + v.len - 1,
            );
            if !body.as_bytes().contains(&b'\\') {
                ::std::borrow::Cow::Borrowed(body)
            } else {
                match #krate::__private::unescape(body) {
                    ::core::result::Result::Ok(d) => d,
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(e.with_span((v.start + 1) as usize..(v.start + 1) as usize))
                    }
                }
            }
        }},
        ("Option", Some(inner)) => {
            let inner_expr = val_expr(krate, life, inner);
            quote! {{
                if ::core::matches!(#krate::__private::json_grammar::choose_value(cur.peek_raw().kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::null))  {
                    cur.consume_peeked();
                    ::core::option::Option::None
                } else {
                    ::core::option::Option::Some(#inner_expr)
                }
            }}
        }
        ("Vec", Some(inner)) => {
            let elem = val_expr(krate, life, inner);
            let st = steps(krate);
            let open = accept(quote! { open }, quote! { v });
            let comma = accept(quote! { comma }, quote! { s });
            let close_empty = accept(quote! { close }, quote! { #st::pull(cur) });
            let close_after = accept(quote! { close }, quote! { s });
            quote! {{
                let at_value = #st::begin_value();
                let v = #st::pull(cur);
                let ::core::result::Result::Ok(#st::Choice_value::array(open)) = at_value.choose(v.kind()) else {
                    return ::core::result::Result::Err(
                        cur.type_err(v.tok(), "'['"),
                    );
                };
                let elements = #open.enter();
                cur.enter()?;
                let mut out = ::std::vec::Vec::new();
                // The first element is looked at and not pulled, its own
                // reader being the one to take it, and to refuse a token no
                // value starts with: empty or not is one compare.
                let done = match elements.unless_empty(cur.peek_raw().kind) {
                    #st::Choice_elements::nil(close) => #close_empty,
                    #st::Choice_elements::cons(first) => {
                        let mut before = first;
                        loop {
                            out.push(#elem);
                            let s = #st::pull(cur);
                            match before.delegated().enter().choose(s.kind()) {
                                ::core::result::Result::Ok(#st::Choice_elements_rest::more(comma)) => {
                                    before = #comma.enter().only();
                                }
                                ::core::result::Result::Ok(#st::Choice_elements_rest::nil(close)) => break #close_after,
                                ::core::result::Result::Err(refused) => {
                                    return ::core::result::Result::Err(cur.refused_held((refused, s.tok())))
                                }
                            }
                        }
                    }
                };
                cur.exit();
                done.give(out)
            }}
        }
        _ => quote! {{
            <#ty as #krate::Read<#life, #krate::Json>>::read(cur)?
        }},
    }
}


#[cfg(test)]
mod untagged_order_tests {
    use super::expand_container;
    use parso_derive::model::{self};
    use quote::quote;

    /// The `ReadJson` expansion of a type, the container parsed and
    /// walked as the derive walks it (the proc-macro entry is
    /// bridge-locked outside an invocation — the grammar_tests
    /// pattern); what the model refuses is said as the expansion's
    /// error.
    fn expanded(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let c = match model::parse(&input, &crate::SPEC, model::Direction::Read) {
            Ok(c) => c,
            Err(e) => return format!("error: {e}"),
        };
        let krate = c.krate("parso-json", "json");
        expand_container(&krate, &c).map(|t| t.to_string()).unwrap_or_else(|err| format!("error: {}", err))
    }

    /// The expansion's words, its whitespace dropped.
    fn words(src: proc_macro2::TokenStream) -> String {
        expanded(src).split_whitespace().collect()
    }

    /// `<T as Read<'i, Json>>`, as the expansion spells it.
    macro_rules! read {
        ($($t:tt)*) => {
            concat!("<", stringify!($($t)*), "as::parso_json::Read<'i,::parso_json::Json>>")
        };
    }

    /// An untagged enum's order is held by what its variants read, as
    /// every record format's is: a named `TOLD_APART_JSON` const per
    /// pair beside the impl, `told_apart` of the pair's leaves — what
    /// the later writes at each meeting place against what the earlier
    /// reads there, and the language each reads — matched on by inline
    /// `const`s of `panic!` in the read, the kinds stage's message at
    /// the later variant and the text stage's refusal at each. The
    /// parent said its verdict at expansion from the std spellings
    /// alone, "`More` is shadowed by `Few`: both read an object of `x`";
    /// a user's type was opaque to it, and the pair undecided.
    #[test]
    fn an_untagged_enum_s_order_is_asserted_by_what_the_variants_read() {
        let src = quote! { #[parso(untagged)] enum E { Few { x: u32 }, More { x: u32, y: u32 } } };
        let out = expanded(src.clone());
        assert!(
            out.contains("untagged variant `More` of `E` is shadowed by `Few`") && out.contains("what `More` writes may read back as `Few`"),
            "the kinds stage's words, the record formats': {out}"
        );
        assert!(!out.contains("both read an object of"), "the derive's own words are gone: {out}");
        let said = words(src);
        // The verdict, a named const of the type's own impl beside the
        // trait's, of the pair's names and its one leaf: what `More`
        // writes at `x` — `u32`'s written kinds — against what `Few`
        // reads there, and the language each reads, every text.
        assert!(said.contains("impl<'i>E{#[doc(hidden)]constTOLD_APART_JSON:"), "the verdict, a named const beside the impl: {said}");
        assert!(said.contains(&format!("::parso_json::__private::lang::Told=::parso_json::__private::lang::told_apart(\"Few\",\"More\",&[(({}::WRITTEN),({}::KINDS),&{}::TEXT,&{}::TEXT)]", read!(u32), read!(u32), read!(u32), read!(u32))), "the leaves, through the types' `Read`: {said}");
        // The kinds stage's message is said at the later variant alone,
        // the text stage's refusal at each variant, the pair's verdict
        // named once beside the impl.
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "the kinds stage, once: {said}");
        assert_eq!(said.matches("Told::ByText(m)=>::core::panic!(\"{}\",m.as_str())").count(), 2, "the text stage at each variant: {said}");
        assert_eq!(said.matches("matchSelf::TOLD_APART_JSON").count(), 3, "the three checks name the one const: {said}");
    }

    /// A float before an integer is shadowed — `f64` reads any number,
    /// so what `U` writes, the integer kind, reads back as `F` — and an
    /// integer before a float is sound, the float writing no kind the
    /// integer reads: the check stands for both, and the leaves, what
    /// the later writes against what the earlier reads, are what tells
    /// them apart. The parent walked the spellings for this; the kinds
    /// are the `Read`s' own here.
    #[test]
    fn a_float_before_an_integer_is_shadowed_and_after_it_is_sound() {
        let bad = quote! { #[parso(untagged)] enum Bad { F(f64), U(u64) } };
        let said = words(bad);
        assert!(said.contains(&format!("told_apart(\"F\",\"U\",&[(({}::WRITTEN),({}::KINDS)", read!(u64), read!(f64))), "{said}");
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "{said}");
        let good = quote! { #[parso(untagged)] enum Good { U(u64), F(f64) } };
        let said = words(good);
        assert!(said.contains(&format!("told_apart(\"U\",\"F\",&[(({}::WRITTEN),({}::KINDS)", read!(f64), read!(u64))), "{said}");
        assert!(said.contains("const{"), "the check stands whether or not it fires: {said}");
        // Kinds of different families share nothing: three variants,
        // three pairs, three consts, the second and the third numbered.
        let said = words(quote! { #[parso(untagged)] enum Shape { N(f64), S(String), B(bool) } });
        assert!(said.contains("told_apart(\"N\",\"S\"") && said.contains("told_apart(\"N\",\"B\"") && said.contains("told_apart(\"S\",\"B\""), "{said}");
        assert!(said.contains("constTOLD_APART_JSON:") && said.contains("constTOLD_APART_JSON_1:") && said.contains("constTOLD_APART_JSON_2:"), "{said}");
    }

    /// What a leaf is to the check, as [`parso_derive::emit::shape_kinds`]
    /// says a shape's kinds: a unit's the null literal, JSON reading no
    /// `()` through the trait, against an `Option` that reads the null
    /// kind too — shadowed; an array's a `Vec`'s and a tuple of two's
    /// alike, the kinds stage's own pair, where the parent's walk of the
    /// spellings could not look into the tuple and said it undecided; a
    /// map's a struct variant's; `ANY` a type the derive cannot see
    /// into, `from` here, its language every text; an adapter's through
    /// `Got<A, T>`.
    #[test]
    fn a_leaf_is_what_the_variant_reads_and_writes_there() {
        let said = words(quote! { #[parso(untagged)] enum E { Maybe(Option<u8>), Nothing } });
        assert!(said.contains(&format!("told_apart(\"Maybe\",\"Nothing\",&[((::parso_json::__private::kind::NULL),({}::KINDS)", read!(Option<u8>))), "a unit's kinds are the literal's: {said}");
        let said = words(quote! { #[parso(untagged)] enum E { V(Vec<u32>), P(String, String) } });
        assert!(
            said.contains(&format!("told_apart(\"V\",\"P\",&[((::parso_json::__private::kind::ARRAY),({}::KINDS),&{}::TEXT,&::parso_json::__private::lang::Lang::ANY)]", read!(Vec<u32>), read!(Vec<u32>))),
            "a tuple of two and a `Vec`, both arrays by kind: {said}"
        );
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "the kinds stage owns the pair: {said}");
        let said = words(quote! { #[parso(untagged)] enum E { V { x: u8 }, S(String), T(u8, bool) } });
        assert!(said.contains(&format!("told_apart(\"V\",\"S\",&[(({}::WRITTEN),(::parso_json::__private::kind::MAP)", read!(String))), "a struct variant reads a map: {said}");
        assert!(said.contains("told_apart(\"V\",\"T\",&[((::parso_json::__private::kind::ARRAY),(::parso_json::__private::kind::MAP)"), "and is written one, beside a tuple's array: {said}");
        let said = words(quote! { #[parso(untagged)] enum E { A(u64), B(#[parso(from = Wide)] u32) } });
        assert!(
            said.contains(&format!("told_apart(\"A\",\"B\",&[((::parso_json::__private::kind::ANY),({}::KINDS),&{}::TEXT,&::parso_json::__private::lang::Lang::ANY)]", read!(u64), read!(u64))),
            "an unseen leaf is any kind and every text, the earlier's language its own: {said}"
        );
        let said = words(quote! { #[parso(untagged)] enum E { A(u64), B(#[parso(as = w)] u32) } });
        assert!(said.contains("told_apart(\"A\",\"B\",&[((<::parso_json::Got<w,u32>as::parso_json::Read<'i,::parso_json::Json>>::WRITTEN)"), "an adapter's through `Got`: {said}");
    }

    /// A pair the structure tells apart has no leaf and no verdict: the
    /// earlier variant requires a key the later does not write — `More`
    /// before `Few` — and, where the container refuses unknown keys, the
    /// later always writes a key the earlier does not read — `Few` before
    /// `More` under `deny_unknown`. A key the later writes under its
    /// `write_name` is spelt as written: `A` reads no key `B` writes, and
    /// the other way round pairs the objects again.
    #[test]
    fn pairs_the_structure_tells_apart_have_no_verdict() {
        for src in [
            quote! { #[parso(untagged)] enum E { More { x: u32, y: u32 }, Few { x: u32 } } },
            quote! { #[parso(untagged, deny_unknown)] enum E { Few { x: u32 }, More { x: u32, y: u32 } } },
            quote! { #[parso(untagged, rename_all_fields(read = "lowercase", write = "UPPERCASE"))] enum Split { A { x: u8 }, B { x: u8, y: u8 } } },
        ] {
            let out = expanded(src.clone());
            assert!(!out.starts_with("error"), "{out}");
            assert!(!out.contains("TOLD_APART"), "no pair, no verdict: {out}");
        }
        // A pair the structure leaves standing is the kinds' to tell
        // apart: `Few { x: u32 }` before `Other { x: String }` meet at
        // `x`, and what one writes there the other does not read.
        let said = words(quote! { #[parso(untagged)] enum E { Few { x: u32 }, Other { x: String } } });
        assert!(said.contains(&format!("told_apart(\"Few\",\"Other\",&[(({}::WRITTEN),({}::KINDS)", read!(String), read!(u32))), "{said}");
        // A written key is the `write_name`'s: the parent paired the
        // written keys by the read names (the review's ju_25).
        let said = words(quote! {
            #[parso(untagged, rename_all_fields(read = "lowercase", write = "UPPERCASE"))]
            enum ReadAs {
                A { x: u8 },
                #[parso(rename_all(read = "UPPERCASE", write = "lowercase"))]
                B { x: u8 },
            }
        });
        assert!(said.contains("told_apart(\"A\",\"B\""), "B writes the key A reads: {said}");
        // A field the later variant does not write is not one of its
        // written keys (the review's ju_24).
        let said = words(quote! { #[parso(untagged, deny_unknown)] enum Skip { A { a: u8 }, B { a: u8, #[parso(skip_write)] b: u8 } } });
        assert!(said.contains("told_apart(\"A\",\"B\""), "{said}");
    }

    /// The opt-out stands where it is said: no verdict, no check.
    #[test]
    fn the_opt_out_leaves_no_check() {
        let out = expanded(quote! {
            #[parso(untagged)]
            #[parso(allow_undecided)]
            enum Opaque { A(std::collections::BTreeMap<u8, u8>), B(SomeOpaque) }
        });
        assert!(!out.starts_with("error"), "{out}");
        assert!(!out.contains("TOLD_APART") && !out.contains("is shadowed by"), "{out}");
    }

    /// A `flatten` field's keys are not the model's to know: the pair
    /// has no leaf, and the kinds stage owns it — where the parent said
    /// it undecided, in its own words.
    #[test]
    fn a_flattened_field_s_pair_is_the_kinds_stage_s() {
        let said = words(quote! { #[parso(untagged)] enum E { A { a: u8, #[parso(flatten)] inner: Inner }, B { b: u8 } } });
        assert!(said.contains("told_apart(\"A\",\"B\",&[])"), "{said}");
        assert_eq!(said.matches("Told::ByKinds=>::core::panic!(\"{}\",").count(), 1, "{said}");
        assert!(!said.contains("cannotbetoldapart"), "the derive's own words are gone: {said}");
    }

    /// A generic enum's verdict is an associated const of an inherent
    /// impl carrying its parameters, named in the read.
    #[test]
    fn a_generic_enum_s_verdict_carries_its_parameters() {
        let said = words(quote! { #[parso(untagged)] enum G<T> { One(T), Many(Vec<T>) } });
        assert!(said.contains("impl<'i,T>G<T>whereT:") && said.contains("#[doc(hidden)]constTOLD_APART_JSON"), "{said}");
        assert!(said.contains("matchSelf::TOLD_APART_JSON"), "{said}");
    }

    /// Two variants that hold the same type are the model's to refuse.
    #[test]
    fn identical_payloads_error() {
        let out = expanded(quote! {
            #[parso(untagged)]
            enum Dup {
                A(u64),
                B(u64),
            }
        });
        assert!(out.contains("unreachable"), "got: {out}");
    }
}

#[cfg(test)]
mod tag_gate_tests {
    use super::tagged_body;
    use parso_derive::model::{self, Body, Tagging};
    use quote::quote;

    /// Runs the tagged lowering directly (the bridge-locked pattern);
    /// what the model refuses is said as the lowering's error.
    fn lower(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let c = match model::parse(&input, &crate::SPEC, model::Direction::Read) {
            Ok(c) => c,
            Err(e) => return format!("error: {e}"),
        };
        let krate = c.krate("parso-json", "json");
        let life = syn::Lifetime::new("'i", proc_macro2::Span::call_site());
        let Body::Enum { vars, repr: model::Repr::Tagged { tagging: Tagging::Internal(tag), tag_aliases, .. }, .. } = &c.body
        else {
            panic!("tagged enums")
        };
        tagged_body(
            &krate,
            &life,
            &c.ident,
            vars,
            c.deny_unknown,
            tag,
            tag_aliases,
        )
        .map(|t| t.to_string())
        .unwrap_or_else(|err| format!("error: {}", err))
    }

    #[test]
    fn unit_and_struct_variants_lower() {
        let out = lower(quote! {
            #[parso(tag = "type")]
            enum Shape {
                Point,
                Rect { w: i64, h: i64 },
            }
        });
        assert!(!out.starts_with("error:"), "got: {out}");
    }
}

/// What every fixture's `ReadJson` and `WriteJson` derive expands to,
/// as a digest each, held to a file beside this one: the pin an
/// emission is refactored under. An expansion that is meant to change
/// is blessed, `PARSO_BLESS=1`, and the file's diff says which did.
/// Run with `-- --ignored` (the proc-macro entry is bridge-locked
/// outside an invocation, so the container walk runs directly).
#[cfg(test)]
mod digest_tests {
    use super::expand_container;
    use parso_derive::model::{self};
    use quote::quote;

    /// FNV-1a, 64 bits: a digest with no dependency, as the macros'
    /// digest test has it.
    fn digest(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    }

    /// One fixture of every shape the attributes say, the smallest type
    /// that says it — the record derive's own set, `bytes` out (JSON has
    /// no byte string) and an `index` of a `tag`'s value in (bare, JSON
    /// refuses: a variant's `index` is the value of its `tag`).
    fn fixtures() -> Vec<(&'static str, proc_macro2::TokenStream)> {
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
            ("text key newtype", quote! { #[json(text_key)] struct N(u64); }),
            ("text key enum", quote! { #[json(text_key)] #[parso(rename_all = "kebab-case")] enum E { Auto, #[parso(alias = "quit")] BreakWay } }),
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
                        #[parso(rest)] rest: Rest,
                    }
                },
            ),
            ("external", quote! { enum E { A, B, N(u64), T(u8, bool), V { x: u8 } } }),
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
            ("index", quote! { #[parso(tag = "t")] enum E { #[parso(index = 1)] A, #[parso(index = 2)] N(u8) } }),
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

    /// One derive's expansion: the container parsed and walked, the
    /// crate resolved as the walk resolves it.
    fn expanded(src: proc_macro2::TokenStream, read: bool) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let dir = match read {
            true => model::Direction::Read,
            false => model::Direction::Write,
        };
        let c = model::parse(&input, &crate::SPEC, dir)
            .unwrap_or_else(|e| panic!("a fixture is refused: {e}"));
        let krate = c.krate("parso-json", "json");
        let out = match read {
            true => expand_container(&krate, &c),
            false => crate::write::expand_container(&krate, &c),
        };
        out.unwrap_or_else(|e| e.to_compile_error()).to_string()
    }


    #[test]
    #[ignore]
    fn expansion_digests() {
        use std::fmt::Write as _;
        let mut lines = String::new();
        for (name, src) in fixtures() {
            for read in [true, false] {
                let out = expanded(src.clone(), read);
                writeln!(lines, "{name} {} {} bytes {:016x}", read, out.len(), digest(&out)).unwrap();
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
}

/// The keys' checks of the struct variants that have a flattened
/// field, and the tag's assert of a variant of one value, over
/// `expand_container` (the proc-macro entry is bridge-locked outside
/// an invocation).
#[cfg(test)]
mod keys_tests {
    use super::expand_container;
    use parso_derive::emit;
    use parso_derive::model::{self};
    use quote::quote;

    fn lower(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let c = match model::parse(&input, &crate::SPEC, model::Direction::Read) {
            Ok(c) => c,
            Err(e) => return format!("error: {e}"),
        };
        let krate = c.krate("parso-json", "json");
        expand_container(&krate, &c).map(|t| t.to_string()).unwrap_or_else(|e| format!("error: {e}"))
    }

    /// A struct variant's flattened field is checked against the
    /// variant's own fields, the variant's keys alone: the parent
    /// emitted no check, so `V` read `x` twice — its own field taking
    /// the key, the flattened one never seeing it (the review's j2p).
    #[test]
    fn a_variant_s_flattened_field_is_checked_against_the_variant_s_own() {
        let out = lower(quote! { enum E { V { x: i64, #[parso(flatten)] inner: Inner } } });
        let said: String = out.split_whitespace().collect();
        assert!(said.contains("Keys::refused(&::parso_json::__private::Keys{own:&[\"x\",]"), "{out}");
        // The check of a variant with no flattened field is none.
        let plain = lower(quote! { enum E { V { x: i64 } } });
        assert!(!plain.contains("Keys :: refused"), "{plain}");
    }

    /// A variant of one value under a `tag` asserts the tag is none of
    /// that value's keys: its fields stand beside the tag, so a key of
    /// theirs that is the tag's would be read where the tag is and
    /// written twice. The parent compiled this and wrote the tag twice
    /// (the review's j3c).
    #[test]
    fn a_tagged_newtype_s_value_asserts_the_tag_is_none_of_its_keys() {
        let out = lower(quote! { #[parso(tag = "t")] enum E { N(Inner) } });
        assert!(
            out.contains("the tag key `t` is read by a flattened field of variant `N` too")
                && out.contains("the tag would be read where the field is and written twice"),
            "{out}"
        );
    }

    /// The keys an enum with a tag is read by hold the tag's aliases
    /// too, so a struct that flattens it is refused a field of one:
    /// the parent's `k` would take the key where the tag's alias
    /// stands (the review's j3y).
    #[test]
    fn a_flattened_tagged_enum_s_keys_hold_the_tag_s_aliases() {
        let src = quote! {
            #[parso(tag = "t", tag_alias = "k")]
            enum E {
                A { a: u64 },
            }
        };
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let c = model::parse(&input, &crate::SPEC, model::Direction::Read).unwrap();
        let parso_derive::model::Body::Enum { vars, .. } = &c.body else { panic!("test inputs are enums") };
        let all: Vec<parso_derive::model::Field> = vars.iter().flat_map(|v| v.shape.fields().iter().cloned()).collect();
        let (keys, _, _) = emit::keys(
            &c,
            &all,
            &quote! { ::parso_json::__private },
            &quote! { 'i },
            |ty, life| quote! { <#ty as ::parso_json::__private::Fields<#life, ::parso_json::Json>> },
            false,
            Some("t"),
            model::Names::Read,
        );
        let said: String = keys.to_string().split_whitespace().collect();
        assert!(said.contains("own:&[\"t\",\"k\",\"a\"]"), "{keys}");
    }
}


