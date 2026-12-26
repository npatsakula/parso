//! What a derive reads off a type before it knows the format: a field's
//! name, aliases and default, a variant's name and kind, the container's
//! attributes. Each format's derive emits from this and parses nothing.

use crate::names::{convert_case, Case};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::ext::IdentExt as _;
use syn::spanned::Spanned as _;
use syn::{Fields, Ident, Variant};

/// One field of a struct or struct variant.
pub(crate) struct Field {
    pub ident: Ident,
    /// The name it is written by and read by.
    pub name: String,
    /// Other names it is read by.
    pub aliases: Vec<String>,
    /// `#[default]` or `#[default = "Path"]`: an absent field is
    /// `Default::default()` or `Path::default()`.
    pub default: Option<syn::Path>,
    pub ty: syn::Type,
    /// Whether the type is an `Option`, and of what.
    pub optional: bool,
    pub inner_ty: Option<syn::Type>,
}

pub(crate) enum VarKind {
    Unit,
    Newtype(syn::Type),
    Tuple(Vec<syn::Type>),
    Struct(Vec<Field>),
}

pub(crate) struct Var {
    pub name: String,
    pub ident: Ident,
    pub kind: VarKind,
}

/// The string of `#[name = "…"]`, or `None` for another shape of it.
fn string_of(a: &syn::Attribute) -> Option<String> {
    match &a.meta {
        syn::Meta::NameValue(syn::MetaNameValue {
            value: syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

/// The `#[field = "…"]` rename of a field or a variant.
pub(crate) fn field_rename(attrs: &[syn::Attribute]) -> Result<Option<String>, syn::Error> {
    let mut rename = None;
    for a in attrs.iter().filter(|a| a.path().is_ident("field")) {
        rename = Some(
            string_of(a).ok_or_else(|| syn::Error::new_spanned(a, "expected #[field = \"...\"]"))?,
        );
    }
    Ok(rename)
}

/// The name of a field or variant: its `#[field]`, or the identifier
/// under the container's `#[rename_all]`, or the identifier.
fn spelled(
    ident: &Ident,
    attrs: &[syn::Attribute],
    case: Option<Case>,
    what: &str,
) -> Result<String, syn::Error> {
    let own = ident.unraw().to_string();
    let name = field_rename(attrs)?
        .or_else(|| case.and_then(|c| convert_case(&own, c)))
        .unwrap_or(own);
    if case.is_some() && name.is_empty() {
        return Err(syn::Error::new(
            ident.span(),
            format!(
                "the {what} name converts to nothing under \
                 #[rename_all] (name it explicitly with #[field])"
            ),
        ));
    }
    Ok(name)
}

/// `Option<T>` → `(true, Some(T))`; everything else `(false, None)`.
pub(crate) fn option_inner(ty: &syn::Type) -> (bool, Option<syn::Type>) {
    if let syn::Type::Path(p) = ty
        && let Some(seg) = p.path.segments.last()
        && seg.ident == "Option"
        && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
        && args.args.len() == 1
        && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
    {
        (true, Some(inner.clone()))
    } else {
        (false, None)
    }
}

pub(crate) fn parse_field(f: &syn::Field, case: Option<Case>) -> Result<Field, syn::Error> {
    let ident = f.ident.clone().expect("named fields have idents");
    let name = spelled(&ident, &f.attrs, case, "field")?;
    let mut aliases = Vec::new();
    let mut default = None;
    for a in &f.attrs {
        if a.path().is_ident("alias") {
            aliases.push(
                string_of(a)
                    .ok_or_else(|| syn::Error::new_spanned(a, "expected #[alias = \"...\"]"))?,
            );
        } else if a.path().is_ident("default") {
            default = Some(match string_of(a) {
                Some(path) => syn::parse_str::<syn::Path>(&path)?,
                None => syn::parse_str("::core::default::Default").unwrap(),
            });
        }
    }
    let (optional, inner_ty) = option_inner(&f.ty);
    Ok(Field { ident, name, aliases, default, ty: f.ty.clone(), optional, inner_ty })
}

pub(crate) fn parse_fields(
    named: &syn::FieldsNamed,
    case: Option<Case>,
) -> Result<Vec<Field>, syn::Error> {
    named.named.iter().map(|f| parse_field(f, case)).collect()
}

pub(crate) fn parse_variant(v: &Variant, case: Option<Case>) -> Result<Var, syn::Error> {
    let name = spelled(&v.ident, &v.attrs, case, "variant")?;
    let kind = match &v.fields {
        Fields::Unit => VarKind::Unit,
        Fields::Unnamed(u) => {
            let mut tys: Vec<syn::Type> = u.unnamed.iter().map(|f| f.ty.clone()).collect();
            if tys.len() == 1 { VarKind::Newtype(tys.remove(0)) } else { VarKind::Tuple(tys) }
        }
        Fields::Named(n) => VarKind::Struct(parse_fields(n, case)?),
    };
    Ok(Var { name, ident: v.ident.clone(), kind })
}

pub(crate) fn has_deny_unknown(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("deny_unknown"))
}

pub(crate) fn is_untagged(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("untagged"))
}

/// `#[tag = "key"]`, the container attribute of an internally tagged
/// enum. A malformed or empty key is an error, and so is `#[untagged]`
/// beside it.
pub(crate) fn parse_tag(attrs: &[syn::Attribute]) -> Result<Option<String>, syn::Error> {
    let mut tag = None;
    for a in attrs.iter().filter(|a| a.path().is_ident("tag")) {
        let value = string_of(a).ok_or_else(|| {
            syn::Error::new(
                a.span(),
                "expected #[tag = \"...\"] naming the key that \
                 carries the variant name",
            )
        })?;
        if value.is_empty() {
            return Err(syn::Error::new(a.span(), "the tag key cannot be empty"));
        }
        tag = Some(value);
    }
    if tag.is_some() && is_untagged(attrs) {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "an enum cannot be both #[untagged] and #[tag = \"...\"] — \
             untagged dispatches on the payload's shape, #[tag] on a \
             tag key",
        ));
    }
    Ok(tag)
}

/// The lifetime a reading trait takes, the input's: the type's own
/// when it has exactly one, so its fields may borrow, and `'i` otherwise.
pub(crate) fn trait_lifetime(generics: &syn::Generics) -> syn::Lifetime {
    match generics.lifetimes().collect::<Vec<_>>().as_slice() {
        [only] => only.lifetime.clone(),
        _ => syn::Lifetime::new("'i", proc_macro2::Span::call_site()),
    }
}

/// The type's own parameters but its lifetimes, each as an `impl`
/// header declares it.
pub(crate) fn echoed_params(generics: &syn::Generics) -> Vec<TokenStream2> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(_) => None,
            syn::GenericParam::Type(t) => {
                let (id, bounds) = (&t.ident, &t.bounds);
                Some(if bounds.is_empty() { quote! { #id } } else { quote! { #id: #bounds } })
            }
            syn::GenericParam::Const(c) => {
                let (id, ty) = (&c.ident, &c.ty);
                Some(quote! { const #id: #ty })
            }
        })
        .collect()
}

#[cfg(test)]
mod field_attr_tests {
    use super::field_rename;

    /// A `#[field]` that is no `#[field = "…"]` is refused, under the
    /// attribute. It was once taken as a rename to the empty name, and a
    /// struct with only `WriteJson` derived wrote `"":` for the field.
    #[test]
    fn a_malformed_field_attribute_is_an_error() {
        let named = |src: &str| -> syn::Field {
            let s: syn::DeriveInput = syn::parse_str(&format!("struct S {{ {src} }}")).unwrap();
            let syn::Data::Struct(s) = s.data else { unreachable!("a struct") };
            s.fields.into_iter().next().unwrap()
        };
        assert_eq!(field_rename(&named("#[field = \"n\"] x: u8").attrs).unwrap(), Some("n".to_string()));
        assert_eq!(field_rename(&named("x: u8").attrs).unwrap(), None);
        for bad in ["#[field(nonsense)] x: u8", "#[field] x: u8", "#[field = 3] x: u8"] {
            let e = field_rename(&named(bad).attrs).unwrap_err();
            assert_eq!(e.to_string(), "expected #[field = \"...\"]", "{bad}");
        }
    }
}
