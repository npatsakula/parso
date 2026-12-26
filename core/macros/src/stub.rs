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

pub(crate) use parso_derive::is_only_error;

/// The visibility written before the name, the name, and the body in
/// braces: `pub Name { … }` or `name { … }`, attributes passed over.
pub(crate) fn head(input: TokenStream2) -> Option<(TokenStream2, Ident, TokenStream2)> {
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
    // `comment "…";` and `comment "…" "…";`: whether each is a line's.
    let mut comments: Vec<(Span, bool)> = Vec::new();
    while i < tokens.len() {
        match (&tokens[i], tokens.get(i + 1), tokens.get(i + 2)) {
            (TokenTree::Ident(kw), Some(TokenTree::Literal(_)), Some(after)) if at_start && kw == "comment" => {
                comments.push((kw.span(), matches!(after, TokenTree::Punct(p) if p.as_char() == ';')));
            }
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
    let made: Vec<parso_dsl::lexer::Comment> = comments
        .iter()
        .map(|(_, line)| parso_dsl::lexer::Comment { pos: parso_dsl::At { at: 0, source: 0 }, open: "#".to_string(), close: (!line).then(String::new) })
        .collect();
    for (n, (name, _)) in parso_dsl::lexer::Comment::tokens(&made).into_iter().enumerate() {
        let span = comments.get(n).or(comments.first()).map_or(Span::call_site(), |(span, _)| *span);
        if !out.iter().any(|known| *known == name) {
            out.push(Ident::new(&name, span));
        }
    }
}

/// The module of a `lexer!` that was refused: the token enum, a kind and
/// a marker a token, as the real one names them.
pub(crate) fn lexer(input: TokenStream2, runtime: Option<TokenStream2>) -> TokenStream2 {
    let Some((vis, name, body)) = head(input) else { return TokenStream2::new() };
    let mut variants = Vec::new();
    token_names(body, &mut variants);
    lexer_module(&vis, &name, &variants, runtime)
}

/// The module of a lexer named `name` with the tokens `variants`.
pub(crate) fn lexer_module(vis: &TokenStream2, name: &Ident, variants: &[Ident], runtime: Option<TokenStream2>) -> TokenStream2 {
    if variants.len() > 254 {
        return TokenStream2::new();
    }
    let module = module_of(name);
    let kinds = variants.iter().map(|v| Ident::new(&format!("K_{v}"), v.span()));
    let spellings = variants.iter().map(|v| Ident::new(&format!("S_{v}"), v.span()));
    let markers = variants.iter().map(|v| Ident::new(&format!("__token_{v}"), v.span()));
    let token_trait = super::token_trait(name, &variants.iter().collect::<Vec<_>>());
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
            #token_trait
            #(#[doc(hidden)] pub const #spellings: &str = "";)*
            pub type Text = str;
            #ahead
        }
    }
}

/// The module of a `grammar!` that was refused: `Node` with a variant a
/// rule and `Prod` with a variant a label, a label being a string after
/// `=`.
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
        let alts: Vec<TokenTree> = alts.stream().into_iter().collect();
        for w in alts.windows(2) {
            let (TokenTree::Punct(eq), TokenTree::Literal(lit)) = (&w[0], &w[1]) else { continue };
            let Ok(label) = syn::parse2::<syn::LitStr>(w[1].clone().into()) else { continue };
            let Some(v) = variant(&label.value(), lit.span()) else { continue };
            if eq.as_char() == '=' && !prods.iter().any(|p| *p == v) {
                prods.push(v);
            }
        }
    }
    grammar_module(&name, &nodes, &prods)
}

/// The rules and the labels of a grammar as it was read, as the
/// variants of its `Node` and its `Prod`.
pub(crate) fn grammar_names(grammar: &parso_dsl::grammar::Grammar) -> (Vec<Ident>, Vec<Ident>) {
    let here = Span::call_site();
    let nodes = grammar.rules.iter().filter_map(|rule| variant(&rule.name, here)).collect();
    let mut prods: Vec<Ident> = Vec::new();
    for alt in grammar.rules.iter().flat_map(|rule| rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts)) {
        if let Some(v) = variant(&alt.label, here).filter(|v| !prods.contains(v)) {
            prods.push(v);
        }
    }
    (nodes, prods)
}

/// The module `name` with `Node` and `Prod` of these variants.
pub(crate) fn grammar_module(name: &Ident, nodes: &[Ident], prods: &[Ident]) -> TokenStream2 {
    let module = module_of(name);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: TokenStream2) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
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
    }
}
