//! What `lexer!` and `grammar!` still emit when the DSL is wrong.
//!
//! An error alone would take the module with it, and then every use of
//! `tokens::K_Name` or `grammar::Prod::array` in the file is an error of
//! its own and an editor has nothing to complete from, at the moment the
//! DSL is being typed. So beside the error the names that can be read off
//! the tokens are emitted: the module, the token enum with its kinds and
//! markers, the `Node` and `Prod` enums. They are read from the raw tokens
//! and not from a parse, since a parse is what may have failed.

use proc_macro2::{Delimiter, Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;

/// Whether `out` is nothing but a `compile_error!`, as every refusal of
/// the two macros is.
pub(crate) fn is_only_error(out: &TokenStream2) -> bool {
    let mut names = out.clone().into_iter().filter_map(|t| match t {
        TokenTree::Ident(i) => Some(i.to_string()),
        _ => None,
    });
    matches!((names.next().as_deref(), names.next().as_deref()), (Some("core"), Some("compile_error")) | (Some("compile_error"), _))
}

/// The visibility written before the name, the name, and the body in
/// braces: `pub Name { … }` or `name { … }`, attributes passed over.
fn head(input: TokenStream2) -> Option<(TokenStream2, Ident, TokenStream2)> {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let at = tokens.windows(2).position(|w| {
        matches!(&w[0], TokenTree::Ident(i) if i != "pub")
            && matches!(&w[1], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
    })?;
    let vis_from = tokens[..at].iter().position(|t| matches!(t, TokenTree::Ident(i) if i == "pub")).unwrap_or(at);
    // `bytes` before the name marks a byte lexer and is no part of the visibility.
    let marked = at > 0 && matches!(&tokens[at - 1], TokenTree::Ident(i) if i == "bytes");
    let vis_from = vis_from.min(at - usize::from(marked));
    let vis = tokens[vis_from..at - usize::from(marked)].iter().cloned().collect();
    let (TokenTree::Ident(name), TokenTree::Group(body)) = (&tokens[at], &tokens[at + 1]) else { return None };
    Some((vis, name.clone(), body.stream()))
}

fn module_of(name: &Ident) -> Ident {
    Ident::new(&name.to_string().to_lowercase(), name.span())
}

/// The names at the start of `Name = …;` statements, modes looked into.
fn token_names(body: TokenStream2, out: &mut Vec<Ident>) {
    let tokens: Vec<TokenTree> = body.into_iter().collect();
    let (mut i, mut at_start) = (0, true);
    while i < tokens.len() {
        match (&tokens[i], tokens.get(i + 1), tokens.get(i + 2)) {
            (TokenTree::Ident(kw), Some(TokenTree::Ident(_)), Some(TokenTree::Group(g))) if at_start && kw == "mode" => {
                token_names(g.stream(), out);
                i += 3;
                continue;
            }
            // A byte lexer's `end Name;`.
            (TokenTree::Ident(kw), Some(TokenTree::Ident(name)), Some(TokenTree::Punct(semi)))
                if at_start && kw == "end" && semi.as_char() == ';' =>
            {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            (TokenTree::Ident(name), Some(TokenTree::Punct(eq)), _) if at_start && eq.as_char() == '=' => {
                if name != "ws" && !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            _ => {}
        }
        at_start = matches!(&tokens[i], TokenTree::Punct(p) if p.as_char() == ';');
        i += 1;
    }
}

/// The module of a `lexer!` that was refused: the token enum, a kind and
/// a marker a token, as the real one names them.
pub(crate) fn lexer(input: TokenStream2, runtime: Option<TokenStream2>) -> TokenStream2 {
    let Some((vis, name, body)) = head(input) else { return TokenStream2::new() };
    let mut variants = Vec::new();
    token_names(body, &mut variants);
    if variants.len() > 254 {
        return TokenStream2::new();
    }
    let module = module_of(&name);
    let kinds = variants.iter().map(|v| Ident::new(&format!("K_{v}"), v.span()));
    let spellings = variants.iter().map(|v| Ident::new(&format!("S_{v}"), v.span()));
    let markers = variants.iter().map(|v| Ident::new(&format!("__token_{v}"), v.span()));
    // What a grammar's `reader` stands on, so that it has no error of
    // its own to add to the lexer's.
    let ahead = runtime.map(|runtime| {
        quote! {
            pub type Ahead<'i> = #runtime::read::Refused<'i, Text>;
            pub fn ahead(input: &Text) -> Ahead<'_> {
                #runtime::read::Refused::new(input)
            }
        }
    });
    quote! {
        #[allow(non_camel_case_types, non_upper_case_globals, non_snake_case, dead_code, missing_docs)]
        #vis mod #module {
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub enum #name { #(#variants),* }
            #(pub const #kinds: u8 = #name::#variants as u8;)*
            #(#[doc(hidden)] pub struct #markers;)*
            #(#[doc(hidden)] pub const #spellings: &str = "";)*
            pub type Text = str;
            #ahead
        }
    }
}

/// The module of a `grammar!` that was refused: `Node` with a variant a
/// rule and `Prod` with a variant a label.
pub(crate) fn grammar(input: TokenStream2) -> TokenStream2 {
    let Some((_, name, body)) = head(input) else { return TokenStream2::new() };
    let tokens: Vec<TokenTree> = body.into_iter().collect();
    let (mut nodes, mut prods): (Vec<Ident>, Vec<Ident>) = (Vec::new(), Vec::new());
    for w in tokens.windows(3) {
        let (TokenTree::Ident(kw), TokenTree::Ident(rule), TokenTree::Group(alts)) = (&w[0], &w[1], &w[2]) else { continue };
        if kw != "rule" || nodes.iter().any(|n| n == rule) {
            continue;
        }
        nodes.push(rule.clone());
        for t in alts.stream() {
            let TokenTree::Literal(lit) = &t else { continue };
            let Ok(label) = syn::parse2::<syn::LitStr>(t.clone().into()) else { continue };
            let Some(v) = variant(&label.value(), lit.span()) else { continue };
            if !prods.iter().any(|p| *p == v) {
                prods.push(v);
            }
        }
    }
    let module = module_of(&name);
    quote! {
        #[allow(non_camel_case_types, non_snake_case, dead_code, missing_docs)]
        pub mod #module {
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub enum Node { #(#nodes),* }
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub enum Prod { #(#prods),* }
        }
    }
}

/// A label as the variant the real emission gives it, or `None` for one
/// that is no identifier.
fn variant(label: &str, span: Span) -> Option<Ident> {
    let mut id = syn::parse_str::<Ident>(label).or_else(|_| syn::parse_str::<Ident>(&format!("r#{label}"))).ok()?;
    id.set_span(span);
    Some(id)
}

/// Which trait a refused derive still implements, with a body that is
/// never reached: the error stands, and the uses of the type as a
/// `ReadJson` or a `WriteJson` elsewhere are not errors of their own.
pub(crate) enum Derive {
    ReadJson,
    WriteJson,
    ReadXml,
    ReadMsgpack,
    WriteMsgpack,
}

pub(crate) fn derive(which: Derive, input: TokenStream2) -> TokenStream2 {
    let Ok(input) = syn::parse2::<syn::DeriveInput>(input) else { return TokenStream2::new() };
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    match which {
        Derive::ReadJson => {
            let params = &input.generics.params;
            quote! {
                impl<'__parso_i, #params> ::parso_json::ReadJson<'__parso_i> for #name #ty_generics #where_clause {
                    fn read(_: &mut ::parso_json::Reader<'__parso_i>) -> ::core::result::Result<Self, ::parso_json::Error> {
                        ::core::unimplemented!()
                    }
                }
            }
        }
        Derive::WriteJson => quote! {
            impl #impl_generics ::parso_json::WriteJson for #name #ty_generics #where_clause {
                fn write(&self, _: &mut ::std::string::String) -> ::core::result::Result<(), ::parso_json::Error> {
                    ::core::unimplemented!()
                }
            }
        },
        Derive::ReadMsgpack => {
            let params = &input.generics.params;
            quote! {
                impl<'__parso_i, #params> ::parso_msgpack::ReadMsgpack<'__parso_i> for #name #ty_generics #where_clause {
                    fn read(_: &mut ::parso_msgpack::Reader<'__parso_i>) -> ::core::result::Result<Self, ::parso_msgpack::Error> {
                        ::core::unimplemented!()
                    }
                }
            }
        }
        Derive::WriteMsgpack => quote! {
            impl #impl_generics ::parso_msgpack::WriteMsgpack for #name #ty_generics #where_clause {
                fn write(&self, _: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), ::parso_msgpack::Error> {
                    ::core::unimplemented!()
                }
            }
        },
        Derive::ReadXml => quote! {
            impl #impl_generics ::parso_xml::ReadXml for #name #ty_generics #where_clause {
                type State = ();
                fn head(_: &::parso_xml::ElementHead<'_>) -> ::core::result::Result<(), ::parso_xml::Error> {
                    ::core::unimplemented!()
                }
                fn body<S: ::parso_xml::EventSource>(
                    _: &mut ::parso_xml::Typed<S>,
                    _: (),
                    _: bool,
                ) -> ::core::result::Result<Self, ::parso_xml::Error> {
                    ::core::unimplemented!()
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: TokenStream2) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_refusal_is_told_from_an_emission() {
        let refusal = syn::Error::new(Span::call_site(), "no").to_compile_error();
        assert!(is_only_error(&refusal));
        assert!(is_only_error(&quote! { compile_error!("no"); }));
        assert!(!is_only_error(&quote! { pub mod m { ::core::compile_error!("inside"); } }));
        assert!(!is_only_error(&TokenStream2::new()));
    }

    /// The names survive what the parse refuses: here an alternative with
    /// nothing after its bar, in a lexer with modes.
    #[test]
    fn a_broken_lexer_keeps_its_tokens() {
        let s = flat(lexer_of(quote! {
            #[plan(scan = "table")]
            pub(crate) Words {
                ws = [' '];
                Id = ['a'..='z']+ | ;
                Open = "(" => push inner;
                mode inner {
                    ws = [' '];
                    Num = ['0'..='9']+;
                    Close = ")" => pop;
                }
            }
        }));
        assert!(s.contains("pub (crate) mod words {"), "{s}");
        assert!(s.contains("pub enum Words { Id , Open , Num , Close }"), "{s}");
        for (k, v) in [("K_Id", "Id"), ("K_Close", "Close")] {
            assert!(s.contains(&format!("pub const {k} : u8 = Words :: {v} as u8 ;")), "{s}");
        }
        assert!(s.contains("pub struct __token_Num ;") && s.contains("pub const S_Open : & str"), "{s}");
        assert!(!s.contains("ws ,") && !s.contains("K_ws") && !s.contains("inner ,"), "{s}");
        // And what a grammar's `reader` stands on, with no tokens in it.
        assert!(s.contains("pub type Ahead < 'i > = :: parso :: read :: Refused < 'i , Text > ;"), "{s}");
        assert!(s.contains("pub fn ahead (input : & Text) -> Ahead < '_ >"), "{s}");
    }

    fn lexer_of(input: TokenStream2) -> TokenStream2 {
        lexer(input, Some(quote! { ::parso }))
    }

    /// A byte lexer's names, its end token among them, and not `bytes`.
    #[test]
    fn a_broken_byte_lexer_keeps_its_tokens_and_its_end() {
        let s = flat(lexer_of(quote! {
            pub bytes Frames {
                Nil = 0xC0;
                List = [0x90..=0x9F] items(tag & ) | ;
                end End;
            }
        }));
        assert!(s.contains("pub mod frames"), "{s}");
        assert!(s.contains("pub enum Frames { Nil , List , End }"), "{s}");
        assert!(s.contains("K_End") && s.contains("__token_List"), "{s}");
        assert!(!s.contains("K_bytes") && !s.contains("K_end"), "{s}");
    }

    #[test]
    fn a_broken_grammar_keeps_its_rules_and_labels() {
        let s = flat(grammar(quote! {
            json {
                tokens jsontoken;
                start nowhere;
                rule value {
                    '[' sep(value, ',') ']' = "array",
                    Num = "number",
                    't' = "true",
                }
                rule pair { Str ':' value = "pair", Str = "number", }
            }
        }));
        assert!(s.contains("pub mod json {"), "{s}");
        assert!(s.contains("pub enum Node { value , pair }"), "{s}");
        assert!(s.contains("pub enum Prod { array , number , r#true , pair }"), "{s}");
    }

    /// Nothing to name a module by is nothing emitted, and no panic.
    #[test]
    fn tokens_with_no_head_give_no_stub() {
        for ts in [quote! {}, quote! { pub }, quote! { 1 + 2 }, quote! { Name }] {
            assert!(lexer(ts.clone(), None).is_empty() && grammar(ts).is_empty());
        }
        assert!(derive(Derive::ReadJson, quote! { not a type }).is_empty());
    }

    #[test]
    fn a_refused_derive_still_implements_its_trait() {
        let ty = quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } };
        let r = flat(derive(Derive::ReadJson, ty.clone()));
        assert!(r.contains("impl < '__parso_i , 'a , T : Clone > :: parso_json :: ReadJson < '__parso_i > for P < 'a , T > where T : Copy"), "{r}");
        let w = flat(derive(Derive::WriteJson, ty.clone()));
        assert!(w.contains("impl < 'a , T : Clone > :: parso_json :: WriteJson for P < 'a , T > where T : Copy"), "{w}");
        let m = flat(derive(Derive::ReadMsgpack, ty.clone()));
        assert!(m.contains("impl < '__parso_i , 'a , T : Clone > :: parso_msgpack :: ReadMsgpack < '__parso_i > for P < 'a , T > where T : Copy"), "{m}");
        let m = flat(derive(Derive::WriteMsgpack, ty.clone()));
        assert!(m.contains("impl < 'a , T : Clone > :: parso_msgpack :: WriteMsgpack for P < 'a , T > where T : Copy"), "{m}");
        let x = flat(derive(Derive::ReadXml, ty));
        assert!(x.contains(":: parso_xml :: ReadXml for P < 'a , T > where T : Copy { type State = () ;"), "{x}");
    }
}
