//! `#[scan(csv)]`: a struct as a CSV row, its fields the columns in the
//! order written. There is no pattern and nothing to prove: a cell is
//! ended by the delimiter or the row's end whatever is in it, so what is
//! emitted is a cell read a field, each made into its field's type by
//! `record::csv::FromCell` or the field's `with`.

use super::{bytes, field, header, print_header, said, Field, Kind};
use parso_derive::model::trait_lifetime;
use proc_macro2::TokenStream as TokenStream2;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Fields};

pub(super) struct Row {
    delimiter: u8,
    fields: Vec<Field>,
    /// The value as it is made and taken apart.
    made: TokenStream2,
    what: String,
}

/// The row a type under `#[scan(csv)]` is, or `None` for a type read
/// by a pattern.
pub(super) fn row(input: &DeriveInput) -> syn::Result<Option<Row>> {
    let on_type = said(&input.attrs)?;
    let Some(delimiter) = on_type.csv else { return Ok(None) };
    let name = &input.ident;
    if let Some(pattern) = &on_type.pattern {
        return Err(syn::Error::new(pattern.span(), "a CSV row has no pattern: its fields are its columns, in order"));
    }
    if input.generics.lifetimes().count() > 1 {
        return Err(syn::Error::new(input.generics.span(), "a record borrows from one input: one lifetime"));
    }
    let fields = match &input.data {
        Data::Struct(s) if !s.fields.is_empty() => &s.fields,
        _ => return Err(syn::Error::new(name.span(), "a CSV row is a struct of one field a column")),
    };
    let read = fields.iter().enumerate().map(|(place, f)| field(place, f, true)).collect::<syn::Result<Vec<_>>>()?;
    let binds = read.iter().map(|f| &f.bind);
    let made = match fields {
        Fields::Named(_) => quote! { #name { #(#binds),* } },
        _ => quote! { #name ( #(#binds),* ) },
    };
    let what = on_type.what.unwrap_or_else(|| format!("a row of `{name}`"));
    Ok(Some(Row { delimiter, fields: read, made, what }))
}

pub(super) fn scan_impl(input: &DeriveInput, row: &Row, rt: &TokenStream2) -> TokenStream2 {
    let (r, csv, set) = (quote! { #rt::record }, quote! { #rt::record::csv }, quote! { #rt::lex::ByteSet });
    let life = trait_lifetime(&input.generics);
    let (_, generics, ty) = header(input, &quote! { #r::Scan<#life> });
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let (name, delimiter, made, what) = (&input.ident, row.delimiter, &row.made, &row.what);
    let reads = row.fields.iter().enumerate().map(|(place, field)| {
        let (bind, name, ty) = (&field.bind, &field.name, &field.ty);
        let between = (place > 0).then(|| quote! { #csv::delimiter(input, &mut p, #delimiter, #name)?; });
        let value = match &field.kind {
            Kind::With(path) => quote_spanned! {path.span()=> #r::with(__cell.bytes, __cell.offset, #name, #path)? },
            Kind::WithBytes(path) => {
                quote_spanned! {path.span()=> #r::with_bytes(__cell.bytes, __cell.offset, #name, #path)? }
            }
            _ => quote_spanned! {field.ty.span()=> #csv::FromCell::from_cell(__cell, #name)? },
        };
        let value = match &field.none {
            Some(none) => {
                let none = bytes(none);
                quote! {
                    match __cell.is(#none) {
                        true => ::core::option::Option::None,
                        false => ::core::option::Option::Some(#value),
                    }
                }
            }
            None => value,
        };
        quote! {
            #between
            let #bind: #ty = {
                let __cell = #csv::cell(input, &mut p, #delimiter)?;
                #value
            };
        }
    });
    let columns = row.fields.iter().map(|f| f.column.as_ref().map_or_else(|| f.name.clone(), |c| c.value()));
    quote! {
        impl #generics #r::Scan<#life> for #ty #where_clause {
            // A first cell is any bytes or none, and a row goes on to its end.
            const FIRST: #set = #set::full();
            const CONTINUE: #set = #set::full();
            const WHAT: &'static str = #what;

            #[inline]
            fn scan(input: &#life [u8], at: &mut usize) -> ::core::result::Result<Self, #rt::syntax::SyntaxError> {
                let mut p = *at;
                #(#reads)*
                *at = p;
                ::core::result::Result::Ok(#made)
            }
        }

        impl #impl_generics #csv::Row for #name #ty_generics #where_clause {
            const COLUMNS: &'static [&'static str] = &[#(#columns),*];
            const DELIMITER: u8 = #delimiter;
        }
    }
}

pub(super) fn print_impl(input: &DeriveInput, row: &Row, rt: &TokenStream2) -> TokenStream2 {
    let (r, csv) = (quote! { #rt::record }, quote! { #rt::record::csv });
    let (impl_generics, ty, where_clause) = print_header(input, rt);
    let (delimiter, made) = (row.delimiter, &row.made);
    let writes = row.fields.iter().enumerate().map(|(place, field)| {
        let bind = &field.bind;
        let between = (place > 0).then(|| quote! { out.push(#delimiter); });
        let print = match &field.print {
            Some(path) => quote_spanned! {path.span()=> #path },
            None => quote! { #r::Print::print },
        };
        let cell = match &field.none {
            Some(none) => {
                let none = bytes(none);
                quote_spanned! {field.ty.span()=>
                    match #bind {
                        ::core::option::Option::Some(value) => {
                            #print(value, out);
                            #csv::close(out, __from, #delimiter, ::core::option::Option::Some(#none));
                        }
                        ::core::option::Option::None => out.extend_from_slice(#none),
                    }
                }
            }
            None => quote_spanned! {field.ty.span()=>
                #print(#bind, out);
                #csv::close(out, __from, #delimiter, ::core::option::Option::None);
            },
        };
        quote! {
            #between
            let __from = out.len();
            #cell
        }
    });
    quote! {
        impl #impl_generics #r::Print for #ty #where_clause {
            fn print(&self, out: &mut ::std::vec::Vec<u8>) {
                let #made = self;
                #(#writes)*
            }
        }
    }
}
