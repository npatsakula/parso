//! JSON, as the shared `Fields` and `WriteFields` emitter asks of a format
//! (`parso_derive::fields::Dialect`): a field read by the walk's own
//! expressions, its errors said through the cursor — where it stands, not
//! where the key did — a flattened enum's noted keys kept as checkpoints
//! and rewound to one by one, and a pair written as text, a comma before it
//! but the first, never counted. What is here is the difference; the
//! emission is `parso_derive::fields`'s, once for this derive and the
//! record derive's.

use crate::{read, write};
use parso_derive::fields::{Dialect, Pending};
use parso_derive::model::{Body, Container, Field, Spec, Var};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::Ident;

/// JSON, for one container: the crate its emitted code names, and the type.
pub(crate) struct Json<'a> {
    pub krate: &'a TokenStream2,
    pub c: &'a Container,
}

impl Dialect for Json<'_> {
    fn container(&self) -> &Container {
        self.c
    }

    fn krate(&self) -> &TokenStream2 {
        self.krate
    }

    fn marker(&self) -> TokenStream2 {
        let krate = self.krate;
        quote! { #krate::Json }
    }

    fn key(&self) -> TokenStream2 {
        let krate = self.krate;
        quote! { #krate::__private::Key }
    }

    fn spec(&self) -> &'static Spec {
        &crate::SPEC
    }

    fn read_in_field(&self, f: &Field) -> TokenStream2 {
        let life = self.life();
        read::field_read(self.krate, &life, f)
    }

    fn duplicate(&self, name: &str) -> TokenStream2 {
        let krate = self.krate;
        quote! {
            cur.error_of(#krate::ErrorKind::Duplicate {
                what: "field",
                name: ::std::string::String::from(#name),
                first: ::core::option::Option::None,
            })
        }
    }

    fn missing(&self, name: &str, prefixed: bool) -> TokenStream2 {
        let krate = self.krate;
        match prefixed {
            // The error of a field missing, its name under `__prefix`:
            // the `Fields` read names it so, where the field is read
            // through a flatten.
            true => quote! {
                cur.error_of(#krate::ErrorKind::Missing {
                    field: if __prefix.is_empty() {
                        ::std::borrow::Cow::Borrowed(#name)
                    } else {
                        ::std::borrow::Cow::Owned(::std::format!("{}{}", __prefix, #name))
                    },
                })
            },
            false => quote! {
                cur.error_of(#krate::ErrorKind::Missing { field: ::std::borrow::Cow::Borrowed(#name) })
            },
        }
    }

    fn unknown_variant(&self, shown: &TokenStream2) -> TokenStream2 {
        let names: Vec<&String> = match &self.c.body {
            Body::Enum { vars, .. } => vars.iter().map(|v| &v.name).collect(),
            Body::Struct { .. } => Vec::new(),
        };
        let (krate, name) = (self.krate, &self.c.ident);
        quote! { cur.error_of(#krate::ErrorKind::unknown_variant(#shown, ::core::stringify!(#name), &[#( #names ),*])) }
    }

    fn tag_taken(&self, vars: &[Var]) -> TokenStream2 {
        let tag_name = read::index_tag(self.krate, vars).unwrap_or_else(|| quote! { cur.value::<::std::string::String>()? });
        quote! { __slots.0 = ::core::option::Option::Some(#tag_name); }
    }

    fn pending(&self) -> Pending {
        let krate = self.krate;
        let of = self.fields_of(&syn::parse_quote! { Self });
        let life = self.life();
        Pending {
            slots: quote! { ::std::vec::Vec<(::std::borrow::Cow<#life, [u8]>, (usize, u32))> },
            offer: quote! {
                match __key {
                    #krate::__private::Key::Text(__t) if #of::KEYS.has(__key) => {
                        let __saved = match __borrowed {
                            ::core::option::Option::Some(__b) => ::std::borrow::Cow::Borrowed(__b),
                            ::core::option::Option::None => ::std::borrow::Cow::Owned(__t.to_vec()),
                        };
                        __slots.1.push((__saved, cur.checkpoint()));
                        cur.skip_value()?;
                        ::core::result::Result::Ok(true)
                    }
                    _ => ::core::result::Result::Ok(false),
                }
            },
            finish: quote! { let __end = cur.checkpoint(); },
        }
    }

    fn replay(&self, names: &[Ident], own: &[Ident], offer: &TokenStream2) -> TokenStream2 {
        let krate = self.krate;
        quote! {
            for (__k, __mark) in &__pending {
                cur.reread(*__mark)?;
                let (__key, __borrowed) = match __k {
                    ::std::borrow::Cow::Borrowed(__b) => (#krate::__private::Key::Text(*__b), ::core::option::Option::Some(*__b)),
                    ::std::borrow::Cow::Owned(__t) => (#krate::__private::Key::Text(__t), ::core::option::Option::None),
                };
                let __key_at = 0usize;
                let ( #(#names,)* ) = ( #(&mut #own,)* );
                if !(#offer) && __deny_unknown_replay {
                    let __name = ::std::string::String::from_utf8_lossy(__k).into_owned();
                    return ::core::result::Result::Err(cur.error_of(#krate::ErrorKind::Unknown {
                        what: "field",
                        name: __name,
                        nearest: ::core::option::Option::None,
                        of: ::core::option::Option::None,
                    }));
                }
            }
            cur.rewind(__end);
        }
    }

    fn out(&self) -> TokenStream2 {
        quote! { ::std::string::String }
    }

    fn written(&self, fields: &[Field], access: &dyn Fn(&Field) -> TokenStream2, tag: Option<(&str, &TokenStream2)>) -> (Option<TokenStream2>, TokenStream2) {
        let krate = self.krate;
        let sp = quote! { #krate::__private::json_grammar::spelling };
        // The tag is one more leading pair of the object, its key after
        // the prefix, the comma discipline `field_block`'s.
        let tag = tag.map(|(tag, named)| {
            quote! {
                if !first {
                    #krate::spell!(out, #sp::Comma);
                }
                first = false;
                #krate::__private::write_json_string(&[__prefix, #tag].concat(), out);
                #krate::spell!(out, #sp::Colon);
                #named
            }
        });
        let blocks = fields.iter().map(|f| write::field_block(krate, f, access(f)));
        (None, quote! { #tag #(#blocks)* })
    }

    fn write_begin(&self) -> TokenStream2 {
        quote! { let mut first = out.ends_with('{'); }
    }

    fn write_allow(&self) -> TokenStream2 {
        quote! { unused_variables, unused_assignments, clippy::all }
    }

    fn tag_written(&self, v: &Var, text: &TokenStream2) -> TokenStream2 {
        write::tag_value(self.krate, v, text)
    }
}
