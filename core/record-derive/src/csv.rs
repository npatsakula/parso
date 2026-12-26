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
    let binds = read.iter().map(|f| {
        let bind = &f.bind;
        match &f.member {
            Some(m) => quote! { #m: #bind },
            None => quote! { #bind },
        }
    });
    let made = match fields {
        Fields::Named(_) => quote! { #name { #(#binds),* } },
        _ => quote! { #name ( #(#binds),* ) },
    };
    let what = on_type.what.unwrap_or_else(|| format!("a row of `{name}`"));
    Ok(Some(Row { delimiter, fields: read, made, what }))
}

pub(super) fn scan_impl(input: &DeriveInput, row: &Row, rt: &TokenStream2) -> TokenStream2 {
    let (r, csv, set) = (quote! { #rt }, quote! { #rt::csv }, quote! { #rt::ByteSet });
    let life = trait_lifetime(&input.generics);
    let (_, generics, ty) = header(input, &quote! { #csv::FromCell<#life> });
    let where_clause = &input.generics.where_clause;
    let (delimiter, made, what) = (row.delimiter, &row.made, &row.what);
    // What a cell becomes, as its field's type.
    let values: Vec<TokenStream2> = row
        .fields
        .iter()
        .map(|field| {
            let name = &field.name;
            let value = match &field.kind {
                Kind::With(path) => quote_spanned! {path.span()=> #csv::with(__cell, #name, #path)? },
                Kind::WithBytes(path) => {
                    quote_spanned! {path.span()=> #csv::with_bytes(__cell, #name, #path)? }
                }
                _ => quote_spanned! {field.ty.span()=> #csv::FromCell::from_cell(__cell, #name)? },
            };
            match &field.none {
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
            }
        })
        .collect();
    let reads = row.fields.iter().zip(&values).enumerate().map(|(place, (field, value))| {
        let (bind, name, ty) = (&field.bind, &field.name, &field.ty);
        let between = (place > 0).then(|| quote! { #csv::delimiter(input, &mut p, #delimiter, #name)?; });
        quote! {
            #between
            let #bind: #ty = {
                let __cell = #csv::cell(input, &mut p, #delimiter)?;
                #value
            };
        }
    });
    let columns: Vec<String> =
        row.fields.iter().map(|f| f.column.as_ref().map_or_else(|| f.name.clone(), |c| c.value())).collect();
    let optional = row.fields.iter().map(|f| f.none.is_some());
    // By the header's names: a cell is whichever field its column is, held until the row is whole.
    let (binds, tys): (Vec<_>, Vec<_>) = row.fields.iter().map(|f| (&f.bind, &f.ty)).unzip();
    let arms = values.iter().enumerate().map(|(place, value)| {
        let bind = binds[place];
        quote! { #place => #bind = ::core::option::Option::Some(#value), }
    });
    let whole = row.fields.iter().zip(&columns).map(|(field, column)| {
        let bind = &field.bind;
        match field.none.is_some() {
            true => quote! { let #bind = #bind.unwrap_or(::core::option::Option::None); },
            false => quote! {
                let ::core::option::Option::Some(#bind) = #bind else {
                    return ::core::result::Result::Err(#csv::absent(p, #column));
                };
            },
        }
    });
    quote! {
        impl #generics #r::Scan<#life> for #ty #where_clause {
            // A first cell is any bytes or none, and a row goes on to its end.
            const FIRST: #set = #set::full();
            const CONTINUE: #set = #set::full();
            const WHAT: &'static str = #what;

            #[inline]
            fn scan(input: &#life [u8], at: &mut usize) -> ::core::result::Result<Self, #rt::Error> {
                let mut p = *at;
                #(#reads)*
                *at = p;
                ::core::result::Result::Ok(#made)
            }
        }

        impl #generics #csv::Row<#life> for #ty #where_clause {
            const COLUMNS: &'static [&'static str] = &[#(#columns),*];
            const OPTIONAL: &'static [bool] = &[#(#optional),*];
            const DELIMITER: u8 = #delimiter;

            #[inline]
            fn mapped(
                input: &#life [u8],
                at: &mut usize,
                columns: &[usize],
            ) -> ::core::result::Result<Self, #rt::Error> {
                let mut p = *at;
                #( let mut #binds: ::core::option::Option<#tys> = ::core::option::Option::None; )*
                for (__place, &__column) in columns.iter().enumerate() {
                    if __place > 0 {
                        #csv::between(input, &mut p, #delimiter, Self::COLUMNS, __column)?;
                    }
                    let __cell = #csv::cell(input, &mut p, #delimiter)?;
                    match __column {
                        #(#arms)*
                        _ => {}
                    }
                }
                #(#whole)*
                *at = p;
                ::core::result::Result::Ok(#made)
            }
        }
    }
}

pub(super) fn print_impl(input: &DeriveInput, row: &Row, rt: &TokenStream2) -> TokenStream2 {
    let (r, csv) = (quote! { #rt }, quote! { #rt::csv });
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
