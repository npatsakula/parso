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

use parso_derive::emit;
use parso_derive::model::{
    self, echoed_params, trait_lifetime, Body, Container, Direction, Field, Layout,
    Shape as MShape, Tagging, Var,
};
use parso_derive::untagged::{Leaf, Pair};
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
fn field_read(krate: &TokenStream2, life: &syn::Lifetime, f: &Field) -> TokenStream2 {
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
                of: None,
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
            let key = #krate::__private::unescape(raw)?.into_owned();
            match key.as_str() {
                #( #decoded_arms )*
                #( #skip_decoded )*
                _ => {
                    if #deny_unknown {
                        return ::core::result::Result::Err(cur.error_at_key(t.start as usize, t.len as usize, #krate::ErrorKind::Unknown {
                            what: "field",
                            nearest: #krate::__private::nearest(&key, &[#( #field_names ),*]).map(::std::borrow::Cow::Borrowed),
                            name: key,
                            of: None,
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
            if let ::core::option::Option::Some(__k) = #krate::__private::Key::Text(__kb).strip(#prefix)
                && #of::offer(&mut #i, __k, 0, cur)?
            {
                break '__key;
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
            let __kb: &[u8] = if raw.as_bytes().contains(&b'\\') {
                __esc = #krate::__private::unescape(raw)?.into_owned();
                match __esc.as_str() {
                    #( #decoded )*
                    #( #skip_decoded )*
                    _ => {}
                }
                __esc.as_bytes()
            } else {
                raw.as_bytes()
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
                if ::core::matches!(#krate::__private::json_grammar::choose_elements(cur.peek_raw().kind), ::core::option::Option::Some(#krate::__private::json_grammar::Prod::nil)) {
                    #short
                }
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
    // The trait lifetime: the type's own when it has exactly one, a
    // fresh 'i otherwise; other params echo alongside.
    let life = trait_lifetime(&c.input.generics);
    let echoed = echoed_params(&c.input.generics);
    let header = quote! { impl<#life #(, #echoed)*> };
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
        // An untagged variant's tuple of one field is its value even
        // where the field is skipped: the walk reads it so.
        true,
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
        // An untagged variant's tuple of one field is its value even
        // where the field is skipped: the write writes it so.
        true,
    );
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
                        (fields_impl, held) = fields_impl_of( krate,
                            c,
                            &life,
                            fields,
                            &header,
                            &ty_generics,
                            &where_clause,
                        );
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
                        (fields_impl, held) = fields_impl_of( krate,
                            c,
                            &life,
                            fields,
                            &header,
                            &ty_generics,
                            &where_clause,
                        );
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
                Tagging::Untagged => {
                    untagged_body(c, krate, &life, name, vars, &c.untagged, c.allow_undecided, c.deny_unknown)?
                }
                Tagging::Internal(tag) => {
                    fields_impl = tagged_fields_impl( krate,
                        c,
                        &life,
                        vars,
                        tag,
                        &header,
                        &ty_generics,
                        &where_clause,
                    );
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
            #vchecks
            #fields_impl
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

/// `Fields` for a struct of named fields: what a struct that has it
/// `flatten`ed offers each key its own fields do not take; and a
/// statement the struct's read begins with (`model::keys`).
/// A struct's or a variant's fields read one key at a time: each slot's
/// type, start and local, the arms that read a key into its slot (each
/// slot a `&mut` local), the offers to flattened fields, the names for
/// "did you mean", and the value built at the end, `path { … }`.
struct Slots {
    tys: Vec<TokenStream2>,
    inits: Vec<TokenStream2>,
    slots: Vec<Ident>,
    arms: Vec<TokenStream2>,
    offers: Vec<TokenStream2>,
    names: Vec<TokenStream2>,
    built: TokenStream2,
}

fn slots_of(
    krate: &TokenStream2,
    default: Option<&syn::Expr>,
    life: &syn::Lifetime,
    fields: &[Field],
    path: TokenStream2,
) -> Slots {
    let slotted: Vec<&Field> = fields.iter().filter(|f| f.slotted()).collect();
    let slots: Vec<Ident> = (0..slotted.len()).map(|k| format_ident!("__f{k}")).collect();
    let tys = slotted
        .iter()
        .map(|f| {
            let ty = &f.ty;
            if f.flatten().is_some() {
                let of = fields_of(krate, life, ty);
                quote! { #of::Slots }
            } else {
                quote! { ::core::option::Option<#ty> }
            }
        })
        .collect();
    let inits = slotted
        .iter()
        .map(|f| {
            if f.flatten().is_some() {
                let of = fields_of(krate, life, &f.ty);
                quote! { #of::slots() }
            } else {
                quote! { ::core::option::Option::None }
            }
        })
        .collect();
    // The error of a field missing, its name under `__prefix`: the
    // `Fields` read names it so, where the field is read through a
    // flatten.
    let missing = |n: &str| {
        quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Missing {
                field: if __prefix.is_empty() {
                    ::std::borrow::Cow::Borrowed(#n)
                } else {
                    ::std::borrow::Cow::Owned(::std::format!("{}{}", __prefix, #n))
                },
            }))
        }
    };
    let mut arms = Vec::new();
    let mut offers = Vec::new();
    let mut names = Vec::new();
    for (f, s) in slotted.iter().zip(&slots) {
        if let Some(prefix) = f.flatten() {
            let of = fields_of(krate, life, &f.ty);
            offers.push(quote! {
                if let ::core::option::Option::Some(__k) = __key.strip(#prefix)
                    && #of::offer(#s, __k, __key_at, cur)?
                {
                    break '__offer true;
                }
            });
            names.push(quote! { #of::names(&[__prefix, #prefix].concat(), &mut __names); });
            continue;
        }
        let pats = f.read_names().map(|n| {
            let n = proc_macro2::Literal::byte_string(n.as_bytes());
            quote! { #krate::__private::Key::Text(#n) }
        });
        let (n, read) = (&f.name, field_read(krate, life, f));
        arms.push(quote! {
            #(#pats)|* => {
                if #s.is_some() {
                    return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Duplicate {
                        what: "field",
                        name: ::std::string::String::from(#n),
                        first: ::core::option::Option::None,
                    }));
                }
                *#s = ::core::option::Option::Some(#read);
                break '__offer true;
            }
        });
        names.push(quote! { __names.push(::std::format!("{}{}", __prefix, #n)); });
    }
    let members = |default: bool| {
        let mut k = 0usize;
        let members = fields.iter().map(|f| {
            let member = &f.member;
            if f.rest() {
                return quote! { #member: #krate::__private::Rest::new() };
            }
            if f.skip() {
                let a = emit::absent(f, default, missing);
                return quote! { #member: #a };
            }
            let s = &slots[k];
            k += 1;
            if let Some(prefix) = f.flatten() {
                let of = fields_of(krate, life, &f.ty);
                return quote! { #member: #of::finish(#s, cur, __at, &[__prefix, #prefix].concat())? };
            }
            let a = emit::absent(f, default, missing);
            quote! {
                #member: match #s {
                    ::core::option::Option::Some(__v) => __v,
                    ::core::option::Option::None => #a,
                }
            }
        });
        quote! { #path { #(#members),* } }
    };
    let alone: Vec<TokenStream2> =
        fields.iter().filter(|f| f.slotted()).zip(&slots).filter(|(f, _)| f.read_alone()).map(|(_, s)| s.into_token_stream()).collect();
    let built = emit::with_default(default, fields, &alone, members);
    Slots { tys, inits, slots, arms, offers, names, built }
}

/// `Fields` for an enum with `tag`, flattened into a struct: the tag
/// taken where it stands, and each key a variant reads noted with the
/// cursor's mark at its value and skipped; at the end of the object the
/// variant the tag names reads the noted values, rewound to each, as a
/// struct's `Fields` reads them, and the cursor is put back.
#[allow(clippy::too_many_arguments)]
fn tagged_fields_impl(
    krate: &TokenStream2,
    c: &Container,
    life: &syn::Lifetime,
    vars: &[Var],
    tag: &str,
    header: &TokenStream2,
    ty_generics: &syn::TypeGenerics,
    where_clause: &TokenStream2,
) -> TokenStream2 {
    let name = &c.ident;
    let tag_keys = std::iter::once(tag)
        .chain(c.tag_aliases().iter().map(String::as_str))
        .map(|k| {
            let k = proc_macro2::Literal::byte_string(k.as_bytes());
            quote! { #krate::__private::Key::Text(#k) }
        });
    let all: Vec<Field> = vars
        .iter()
        .flat_map(|v| v.shape.fields().iter().cloned())
        .collect();
    // Two variants may read one key: only one is read, so the keys'
    // checks are each variant's, made where it is read.
    let (keys, _, _) = emit::keys(
        c,
        &all,
        &quote! { #krate::__private },
        &quote! { #life },
        |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #krate::Json>> },
        false,
        Some(tag),
        model::Names::Read,
    );
    let tag_name =
        index_tag(krate, vars).unwrap_or_else(|| quote! { cur.value::<::std::string::String>()? });
    let missing = match vars.iter().find(|v| v.default) {
        Some(v) => {
            let vname = &v.name;
            quote! { ::std::string::String::from(#vname) }
        }
        None => quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Missing { field: ::std::borrow::Cow::Borrowed(#tag) }))
        },
    };
    let variant_names: Vec<&String> = vars.iter().map(|v| &v.name).collect();
    let arms = vars.iter().filter(|v| !v.other).map(|v| {
        let vident = &v.ident;
        let Slots {
            tys,
            inits,
            slots,
            arms,
            offers,
            built,
            ..
        } = slots_of( krate,
            None,
            life,
            v.shape.fields(),
            quote! { #name::#vident },
        );
        let names = v.read_names();
        quote! {
            #(#names)|* => {
                let ( #(mut #slots,)* ): ( #(#tys,)* ) = ( #(#inits,)* );
                for (__k, __mark) in &__pending {
                    cur.rewind(*__mark);
                    let __key = #krate::__private::Key::Text(__k);
                    let __key_at = 0usize;
                    let ( #(#slots,)* ) = ( #(&mut #slots,)* );
                    let _ = '__offer: {
                        match __key {
                            #(#arms)*
                            _ => {}
                        }
                        #(#offers)*
                        false
                    };
                }
                cur.rewind(__end);
                #built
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
        None => quote! {
            _ => return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::unknown_variant(&__name, ::core::stringify!(#name), &[#( #variant_names ),*]))),
        },
    };
    quote! {
        #header #krate::__private::Fields<#life, #krate::Json> for #name #ty_generics #where_clause {
            #keys
            type Slots = (::core::option::Option<::std::string::String>, ::std::vec::Vec<(::std::vec::Vec<u8>, (usize, u32))>);
            fn slots() -> Self::Slots {
                (::core::option::Option::None, ::std::vec::Vec::new())
            }
            #[allow(unused_variables, unreachable_code, clippy::all)]
            fn offer(
                __slots: &mut Self::Slots,
                __key: #krate::__private::Key<'_>,
                __key_at: usize,
                cur: &mut #krate::Reader<#life>,
            ) -> ::core::result::Result<bool, #krate::Error> {
                if ::core::matches!(__key, #(#tag_keys)|*) {
                    if __slots.0.is_some() {
                        return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Duplicate {
                            what: "field",
                            name: ::std::string::String::from(#tag),
                            first: ::core::option::Option::None,
                        }));
                    }
                    __slots.0 = ::core::option::Option::Some(#tag_name);
                    return ::core::result::Result::Ok(true);
                }
                match __key {
                    #krate::__private::Key::Text(__t) if <Self as #krate::__private::Fields<#life, #krate::Json>>::KEYS.has(__key) => {
                        __slots.1.push((__t.to_vec(), cur.checkpoint()));
                        cur.skip_value()?;
                        ::core::result::Result::Ok(true)
                    }
                    _ => ::core::result::Result::Ok(false),
                }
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
                let __end = cur.checkpoint();
                ::core::result::Result::Ok(match __name.as_str() {
                    #(#arms)*
                    #unknown
                })
            }
            #[cold]
            fn names(__prefix: &str, __out: &mut ::std::vec::Vec<::std::string::String>) {}
        }
    }
}

fn fields_impl_of(
    krate: &TokenStream2,
    c: &Container,
    life: &syn::Lifetime,
    fields: &[Field],
    header: &TokenStream2,
    ty_generics: &syn::TypeGenerics,
    where_clause: &TokenStream2,
) -> (TokenStream2, TokenStream2) {
    let name = &c.ident;
    let Slots {
        tys,
        inits,
        slots,
        arms,
        offers,
        names,
        built,
    } = slots_of(krate, c.default(), life, fields, quote! { Self });
    let (keys, checks, held) = emit::keys(
        c,
        fields,
        &quote! { #krate::__private },
        &quote! { #life },
        |ty, life| quote! { <#ty as #krate::__private::Fields<#life, #krate::Json>> },
        false,
        None,
        model::Names::Read,
    );
    let fields_impl = quote! {
        #checks
        #header #krate::__private::Fields<#life, #krate::Json> for #name #ty_generics #where_clause {
            #keys
            type Slots = ( #(#tys,)* );
            #[inline]
            fn slots() -> Self::Slots {
                ( #(#inits,)* )
            }
            #[allow(unused_variables, unreachable_code, unused_labels, clippy::all)]
            fn offer(
                __slots: &mut Self::Slots,
                __key: #krate::__private::Key<'_>,
                __key_at: usize,
                cur: &mut #krate::Reader<#life>,
            ) -> ::core::result::Result<bool, #krate::Error> {
                let ( #(#slots,)* ) = __slots;
                ::core::result::Result::Ok('__offer: {
                    match __key {
                        #(#arms)*
                        _ => {}
                    }
                    #(#offers)*
                    false
                })
            }
            #[inline(always)]
            #[allow(unused_variables, unreachable_code, clippy::all)]
            fn finish(
                __slots: Self::Slots,
                cur: &mut #krate::Reader<#life>,
                __at: usize,
                __prefix: &str,
            ) -> ::core::result::Result<Self, #krate::Error> {
                let ( #(#slots,)* ) = __slots;
                ::core::result::Result::Ok(#built)
            }
            #[cold]
            fn names(__prefix: &str, __out: &mut ::std::vec::Vec<::std::string::String>) {
                let mut __names = ::core::mem::take(__out);
                #(#names)*
                *__out = __names;
            }
        }
    };
    (fields_impl, held)
}

// ---- untagged ambiguity analysis -----------------------------------
//
// An untagged enum reads the first variant that takes the value, so a
// value written by a later variant must not be one an earlier variant
// reads: for variants j < k, nothing variant k writes is read by j.
// Which pairs there are, and where their payloads meet, the model has
// already said (`Container::untagged`); what the values at those
// meeting places are is this derive's, over the types it can see into
// (a float is always written with '.' or 'e', so an integer and a
// float written never look alike: u64 before f64 is sound, f64 before
// u64 is not). A payload of any other type is undecided, and the pair
// is refused unless the enum says `#[parso(allow_undecided)]`. Two
// variants that hold the same type are refused by the shared model
// for every format.

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Null,
    Bool,
    Str,
    /// Number texts: `int` = integer spellings, `float` =
    /// float-carrying spellings ('.'/'e'). Disjoint classes — a
    /// float READ accepts both, a float WRITE emits only floats.
    Num { int: bool, float: bool },
    /// `[elem; min..=max]` (Vec: 0..∞).
    Arr { elem: Box<Shape>, min: u32, max: u32 },
    /// `null` ∪ the inner shape (Option).
    Opt(Box<Shape>),
    /// An opaque payload riding the trait fallback — undecided.
    Unknown,
}

const SHAPE_INF: u32 = u32::MAX;

impl Shape {
    fn walk(ty: &syn::Type, writing: bool) -> Shape {
        let ty = match ty {
            syn::Type::Reference(r) => &r.elem,
            t => t,
        };
        // A shape only of what is spelt as std's: a namesake is an
        // opaque payload (`Unknown`), whatever its last segment says.
        let (id, arg) = std_spelling(ty);
        match (id.as_str(), arg) {
            ("u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16"
            | "i32" | "i64" | "isize", None) => Shape::Num {
                int: true,
                float: false,
            },
            // reads accept any number text; writes emit floats only
            // (the `.0` rule guarantees the carry)
            ("f32" | "f64", None) => Shape::Num {
                int: !writing,
                float: true,
            },
            ("bool", None) => Shape::Bool,
            ("String" | "Cow", None) => Shape::Str,
            ("Box", Some(inner)) => Self::walk(inner, writing),
            ("Option", Some(inner)) => Shape::Opt(Box::new(Self::walk(
                inner,
                writing,
            ))),
            ("Vec", Some(inner)) => Shape::Arr {
                elem: Box::new(Self::walk(inner, writing)),
                min: 0,
                max: SHAPE_INF,
            },
            _ => Shape::Unknown,
        }
    }
}

/// Non-empty intersection with a human witness, or `None` (empty or
/// undecided — only a proven witness errors).
fn shape_overlap(a: &Shape, b: &Shape) -> Option<String> {
    match (a, b) {
        (Shape::Unknown, _) | (_, Shape::Unknown) => None,
        (Shape::Null, Shape::Null) => Some("null".into()),
        (Shape::Opt(inner), other) => {
            shape_overlap(&Shape::Null.clone(), other).or_else(|| {
                shape_overlap(inner, other)
            })
        }
        (other, Shape::Opt(inner)) => {
            shape_overlap(other, &Shape::Null.clone()).or_else(|| {
                shape_overlap(other, inner)
            })
        }
        (Shape::Bool, Shape::Bool) => Some("true".into()),
        (Shape::Str, Shape::Str) => Some("a string".into()),
        (
            Shape::Num { int: i1, float: f1 },
            Shape::Num { int: i2, float: f2 },
        ) => {
            if *i1 && *i2 {
                Some("an integer".into())
            } else if *f1 && *f2 {
                Some("a float".into())
            } else {
                None
            }
        }
        (
            Shape::Arr { elem: e1, min: m1, max: x1 },
            Shape::Arr { elem: e2, min: m2, max: x2 },
        ) => {
            let lo = (*m1).max(*m2);
            let hi = (*x1).min(*x2);
            if lo > hi {
                return None;
            }
            if lo == 0 {
                // the empty array witnesses every pair of array
                // shapes with min 0
                return Some("`[]`".into());
            }
            let w = shape_overlap(e1, e2)?;
            Some(format!("an array of {w}"))
        }
        _ => None,
    }
}

impl Shape {
    /// Whether it holds a type the derive cannot see into.
    fn unknown(&self) -> bool {
        match self {
            Shape::Unknown => true,
            Shape::Opt(s) => s.unknown(),
            Shape::Arr { elem, .. } => elem.unknown(),
            _ => false,
        }
    }
}

/// What the gate makes of a pair: what one variant writes is read by
/// the other (with a value both take), is not, or cannot be told.
enum Gate {
    Overlap(String),
    Disjoint,
    Undecided,
}

/// What a leaf of an untagged pair makes of it: what the later variant
/// writes there (`write`) is read by the earlier one there (`read`),
/// is not, or cannot be told.
///
/// Every leaf but a map's and an array's is a value one type is read
/// from — its shape [`Shape::walk`]'s, the write side's walked as a
/// write (a float is always written with '.' or 'e') — and two of
/// those are compared by [`shape_overlap`]. A map or an array is the
/// payload's shape outright, so it meets the other leaf only as the
/// shape it is: the same shape, never the other one of those two, and
/// a value only where the type walked is one the derive cannot see
/// into, or — against an array — is one itself, what it holds beyond
/// the leaf.
fn leaf_gate(write: &Leaf, read: &Leaf) -> Gate {
    let values = |a: &Shape, b: &Shape| match shape_overlap(a, b) {
        Some(w) => Gate::Overlap(w),
        None if a.unknown() || b.unknown() => Gate::Undecided,
        None => Gate::Disjoint,
    };
    let walk = |l: &Leaf, writing: bool| match l {
        Leaf::Ty(ty) => Shape::walk(ty, writing),
        // A field's adapter reads a text no shape of the gate's sees:
        // its language is a const of the adapter's, beyond this
        // derive-time gate, so the pair is undecided here.
        Leaf::Adapted(..) | Leaf::Any => Shape::Unknown,
        Leaf::Unit => Shape::Null,
        // The shape arms below meet a map or an array as the shape.
        Leaf::Map | Leaf::Array => Shape::Unknown,
    };
    match (write, read) {
        // The model's leaf for two objects whose keys are all they
        // share: they may be the empty one.
        (Leaf::Map, Leaf::Map) => Gate::Overlap("`{}`".into()),
        // An object and an array are never one another.
        (Leaf::Map, Leaf::Array) | (Leaf::Array, Leaf::Map) => Gate::Disjoint,
        // A value against a map: only a type the derive cannot see
        // into may be one.
        (Leaf::Map, other) => match walk(other, false).unknown() {
            true => Gate::Undecided,
            false => Gate::Disjoint,
        },
        (other, Leaf::Map) => match walk(other, true).unknown() {
            true => Gate::Undecided,
            false => Gate::Disjoint,
        },
        // A value against an array: one the derive cannot see into may
        // be one, and one it can that is an array may be — what such a
        // value holds is beyond the leaf; any other is not an array.
        (Leaf::Array, other) => array_gate(&walk(other, false)),
        (other, Leaf::Array) => array_gate(&walk(other, true)),
        // Two values: their shapes, one written and one read.
        _ => values(&walk(write, true), &walk(read, false)),
    }
}

/// Whether a shape is, or holds, an array.
fn holds_an_array(s: &Shape) -> bool {
    match s {
        Shape::Arr { .. } => true,
        Shape::Opt(inner) => holds_an_array(inner),
        _ => false,
    }
}

/// A value against an array leaf, its shape `s`: [`leaf_gate`]'s
/// array arms.
fn array_gate(s: &Shape) -> Gate {
    match s.unknown() || holds_an_array(s) {
        true => Gate::Undecided,
        false => Gate::Disjoint,
    }
}

/// An untagged enum's read: each variant whose payload may start with
/// the kind of value ahead, in declaration order, the first that reads
/// wins, and each try rewinds the cursor (position, depth, frames)
/// before the next. The write side is the payload without a tag.
fn untagged_body(
    c: &Container,
    krate: &TokenStream2,
    life: &syn::Lifetime,
    name: &Ident,
    vars: &[Var],
    pairs: &[Pair],
    allow_undecided: bool,
    deny: bool,
) -> Result<TokenStream2, syn::Error> {
    // The gate: for j < k, nothing variant k writes is read by j, over
    // the pairs the model found. A proven overlap is refused with a
    // value both take; an undecided pair is refused unless the enum
    // says `allow_undecided`.
    for Pair { earlier, later, leaves } in pairs {
        let (mut told, mut undecided, mut keys, mut values) = (false, false, Vec::new(), Vec::new());
        for (write, read, key) in leaves {
            match leaf_gate(write, read) {
                Gate::Disjoint => {
                    told = true;
                    break;
                }
                Gate::Undecided => undecided = true,
                Gate::Overlap(witness) => {
                    if key.is_empty() {
                        values.push(witness);
                    } else {
                        keys.push(format!("`{key}`"));
                    }
                }
            }
        }
        // No leaf at all — a `flatten` field — is undecided too.
        let undecided = undecided || leaves.is_empty();
        if told || undecided && allow_undecided {
            continue;
        }
        let (j, k) = (earlier, later);
        if undecided {
            return Err(syn::Error::new(
                k.span(),
                format!(
                    "untagged variants `{j}` and `{k}` cannot be told apart: one holds a type the derive \
                     cannot see into, so it cannot tell whether what `{k}` writes reads back as `{j}`; if \
                     it never does, say `#[parso(allow_undecided)]` on the enum"
                ),
            ));
        }
        let witness = match (keys.is_empty(), values.len()) {
            (false, _) => format!("an object of {}", keys.join(", ")),
            (true, 1) => values.into_iter().next().unwrap(),
            (true, _) => format!("[{}]", values.join(", ")),
        };
        return Err(syn::Error::new(
            k.span(),
            format!(
                "untagged variant `{k}` is shadowed by `{j}`: both read {witness}, so what `{k}` writes \
                 reads back as `{j}`; put `{k}` first or make the two hold different types"
            ),
        ));
    }
    // The variants that may read the kind of value ahead, in order, each
    // from where the value starts; the tries a level of nesting, and
    // what they read again bounded (`Reader::retry`).
    let name_str = name.to_string();
    let read_trait = quote! { #krate::Read<#life, #krate::Json> };
    let kind = quote! { #krate::__private::kind };
    let tries = vars.iter().map(|v| {
        let vident = &v.ident;
        let path = quote! { #name::#vident };
        // The walk's unit is the literal, and a variant's tuple of one
        // field is its value even where the field is skipped: the walk
        // reads it so.
        let kinds = emit::shape_kinds(krate, c, &read_trait, &quote! { #kind::NULL }, true, &v.shape);
        let value = match &v.shape {
            MShape::Tuple(f) if f.len() == 1 => {
                let ty = &f[0].ty;
                quote! { <#ty as #read_trait>::read(cur).map(#path) }
            }
            // Only `null` is of this kind: it is read whole by the kind.
            MShape::Unit => quote! {{
                cur.pull_raw();
                ::core::result::Result::<_, #krate::Error>::Ok(#path)
            }},
            MShape::Tuple(f) => {
                let value = tuple_read(krate, life, path, f, &format!("variant `{}`", v.name));
                quote! { (|| -> ::core::result::Result<_, #krate::Error> { ::core::result::Result::Ok(#value) })() }
            }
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
    let out = quote! {
        cur.enter()?;
        let __kind = cur.value_kind();
        let __mark = cur.checkpoint();
        #(#tries)*
        return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Type {
            expected: ::std::format!("a value of a variant of `{}`", #name_str).into(),
            found: ::std::borrow::Cow::Borrowed("one of none"),
        }));
    };
    Ok(quote! { #out })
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
                    #krate::__private::unescape(raw)?.into_owned()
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
                MShape::Tuple(fields) if fields.len() == 1 => {
                    let expr = field_read(krate, life, &fields[0]);
                    quote! {{
                        #path(#expr)
                    }}
                }
                MShape::Tuple(fields) => {
                    tuple_read(krate, life, path, fields, &format!("variant `{vname}`"))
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
                    #krate::__private::unescape(raw)?.into_owned()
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
fn index_tag(krate: &TokenStream2, vars: &[Var]) -> Option<TokenStream2> {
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
                of: None,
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
                MShape::Tuple(fields) if fields.len() == 1 => {
                    let expr = field_read(krate, life, &fields[0]);
                    quote! { #path(#expr) }
                }
                MShape::Tuple(fields) => {
                    tuple_read(krate, life, path, fields, &format!("variant `{}`", v.name))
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
        true => quote! {
            return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Unknown {
                what: "field",
                nearest: ::core::option::Option::None,
                name: __key,
                of: None,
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
            raw.as_bytes().contains(&b'\\') && ::core::matches!(&*#krate::__private::unescape(raw)?, #(#tags)|*)
        }
    };

    // pass 1's validation dispatch: record the matched name (the
    // sig machinery over the tag VALUE's content bounds)
    let validate_entries: Vec<_> = vars
        .iter()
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

    // pass 2: the variant's own walk, the tag key skipped
    let walk_arms: Vec<_> = vars
        .iter()
        .map(|v| {
            let vident = &v.ident;
            let path = quote! { #name::#vident };
            let vname = &v.name;
            if Container::holds_name(v) {
                // The name it holds is the one read; the rest is skipped.
                return quote! { #vname => {
                    cur.skip_value()?;
                    ::core::result::Result::Ok(#path(::core::convert::From::from(__other_name.unwrap_or_default())))
                } };
            }
            let walk = object_walk(krate, life, path, v.shape.fields(), deny, &[tag.to_owned()], None);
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
                        #krate::__private::unescape(raw)?.into_owned()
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
                        of: None,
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
        && matches!(&*r.elem, syn::Type::Path(pp)
            if pp.path.segments.last().is_some_and(|s| s.ident == "str"))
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
                    return ::core::result::Result::Err(e)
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
                        return ::core::result::Result::Err(e)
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
mod untagged_gate_tests {
    use super::untagged_body;
    use parso_derive::model::{self, Body};
    use quote::quote;

    /// Runs the lowering directly (the proc-macro entry is
    /// bridge-locked outside an invocation — the grammar_tests
    /// pattern).
    fn lower(src: proc_macro2::TokenStream) -> String {
        let input: syn::DeriveInput = syn::parse2(src).unwrap();
        let c = match model::parse(&input, &crate::SPEC, model::Direction::Read) {
            Ok(c) => c,
            Err(e) => return format!("error: {e}"),
        };
        let krate = c.krate("parso-json", "json");
        let life = syn::Lifetime::new("'i", proc_macro2::Span::call_site());
        let Body::Enum { vars, .. } = &c.body else {
            panic!("test inputs are enums")
        };
        untagged_body(
            &c,
            &krate,
            &life,
            &c.ident,
            vars,
            &c.untagged,
            c.allow_undecided,
            c.deny_unknown,
        )
        .map(|t| t.to_string())
        .unwrap_or_else(|err| format!("error: {}", err))
    }

    /// Variant sets whose writes read back as an earlier variant are
    /// refused at expansion, with a value both take.
    /// A struct variant is shadowed by an earlier one that reads every
    /// key it writes (unknown keys skipped); the one with more required
    /// keys first is told apart, as are a unit (`null`) and a tuple.
    #[test]
    fn objects_are_told_apart_by_their_keys() {
        let shadowed = lower(quote! {
            #[parso(untagged)]
            enum E { Few { x: u32 }, More { x: u32, y: u32 } }
        });
        assert!(shadowed.contains("`More` is shadowed by `Few`: both read an object of `x`"), "got: {shadowed}");
        let told = lower(quote! {
            #[parso(untagged)]
            enum E { More { x: u32, y: u32 }, Few { x: u32 }, Other { x: String }, Pair(u8, bool), Single(u8), Nothing }
        });
        assert!(!told.starts_with("error"), "got: {told}");
        let strict = lower(quote! {
            #[parso(untagged, deny_unknown)]
            enum E { Few { x: u32 }, More { x: u32, y: u32 } }
        });
        assert!(!strict.starts_with("error"), "got: {strict}");
        let null = lower(quote! {
            #[parso(untagged)]
            enum E { Maybe(Option<u8>), Nothing }
        });
        assert!(null.contains("`Nothing` is shadowed by `Maybe`: both read null"), "got: {null}");
    }

    #[test]
    fn identical_payloads_error() {
        let out = lower(quote! {
            #[parso(untagged)]
            enum Dup {
                A(u64),
                B(u64),
            }
        });
        assert!(out.contains("unreachable"), "got: {out}");
    }

    #[test]
    fn float_before_int_errors() {
        // f64 writes of whole numbers carry ".0"… but f64 READS
        // accept integers, so the u64 variant's writes ("5") re-read
        // as the f64 variant — shadowed.
        let out = lower(quote! {
            #[parso(untagged)]
            enum Bad {
                F(f64),
                U(u64),
            }
        });
        assert!(
            out.contains("shadowed") && out.contains("an integer"),
            "got: {out}"
        );
    }

    #[test]
    fn int_before_float_is_sound() {
        // the .0 rule: float writes never look like integers
        let out = lower(quote! {
            #[parso(untagged)]
            enum Good {
                U(u64),
                F(f64),
            }
        });
        assert!(
            !out.starts_with("error:"),
            "u64-then-f64 is sound: {out}"
        );
    }

    #[test]
    fn disjoint_kinds_pass() {
        let out = lower(quote! {
            #[parso(untagged)]
            enum Shape {
                N(f64),
                S(String),
                B(bool),
            }
        });
        assert!(!out.starts_with("error:"), "got: {out}");
    }

    #[test]
    fn vec_overlap_errors_through_the_empty_array() {
        let out = lower(quote! {
            #[parso(untagged)]
            enum Vs {
                A(Vec<u64>),
                B(Vec<String>),
            }
        });
        assert!(
            out.contains("shadowed") && out.contains("`[]`"),
            "the empty array witnesses both: {out}"
        );
    }

    #[test]
    fn option_shadows_plain() {
        let out = lower(quote! {
            #[parso(untagged)]
            enum Opt {
                A(Option<u64>),
                B(u64),
            }
        });
        assert!(
            out.contains("shadowed"),
            "Option accepts everything the plain does: {out}"
        );
    }

    #[test]
    fn opaque_pairs_need_the_opt_out() {
        let err = lower(quote! {
            #[parso(untagged)]
            enum Opaque {
                A(std::collections::BTreeMap<u8, u8>),
                B(SomeOpaque),
            }
        });
        assert!(
            err.contains("cannot be told apart")
                && err.contains("allow_undecided"),
            "got: {err}"
        );
    }

    #[test]
    fn the_opt_out_silences_only_undecided() {
        let ok = lower(quote! {
            #[parso(untagged)]
            #[parso(allow_undecided)]
            enum Opaque {
                A(std::collections::BTreeMap<u8, u8>),
                B(SomeOpaque),
            }
        });
        assert!(!ok.starts_with("error:"), "got: {ok}");
        // …but a PROVEN overlap still errors with the opt-out
        let still = lower(quote! {
            #[parso(untagged)]
            #[parso(allow_undecided)]
            enum Dup {
                A(u64),
                B(u64),
            }
        });
        assert!(still.contains("unreachable"), "got: {still}");
    }

    /// A field the later variant does not write is not one of its
    /// written keys: under `deny_unknown` the parent counted a
    /// `skip_write` field as written, so a pair nothing told apart
    /// passed as told — and at runtime what `B` wrote read back as
    /// `A` (the review's ju_24).
    #[test]
    fn a_field_the_later_variant_does_not_write_is_not_written() {
        let out = lower(quote! {
            #[parso(untagged, deny_unknown)]
            enum Skip {
                A { a: u8 },
                B { a: u8, #[parso(skip_write)] b: u8 },
            }
        });
        assert!(
            out.contains("`B` is shadowed by `A`") && out.contains("an object of `a`"),
            "got: {out}"
        );
    }

    /// A key the later variant writes under its `write_name`, spelt as
    /// written: the parent paired the written keys by the read names,
    /// refusing a pair whose objects never meet (the review's ju_25).
    #[test]
    fn a_written_key_is_the_write_name_s() {
        let told = lower(quote! {
            #[parso(untagged, rename_all_fields(read = "lowercase", write = "UPPERCASE"))]
            enum Split {
                A { x: u8 },
                B { x: u8, y: u8 },
            }
        });
        assert!(!told.starts_with("error"), "A reads no key B writes: {told}");
        let shadowed = lower(quote! {
            #[parso(untagged, rename_all_fields(read = "lowercase", write = "UPPERCASE"))]
            enum ReadAs {
                A { x: u8 },
                #[parso(rename_all(read = "UPPERCASE", write = "lowercase"))]
                B { x: u8 },
            }
        });
        assert!(
            shadowed.contains("`B` is shadowed by `A`"),
            "B writes the key A reads: {shadowed}"
        );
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
