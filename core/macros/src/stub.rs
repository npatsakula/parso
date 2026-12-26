//! What `lexer!` and `grammar!` still emit when the DSL is wrong.
//!
//! An error alone would take the module with it, and then every use of
//! `tokens::K_Name` or `grammar::Prod::array` in the file is an error of
//! its own and an editor has nothing to complete from, at the moment the
//! DSL is being typed. So beside the error the names that can be read off
//! the tokens are emitted: the module, the token enum with its kinds and
//! markers, the `Node` and `Prod` enums. They are read from the raw tokens
//! and not from a parse, since a parse is what may have failed.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;

use crate::abi::kind_abi;
use crate::head::head;


fn module_of(name: &Ident) -> Option<Ident> {
    crate::head::module_ident(name, true).ok()
}

/// The names at the start of `Name = …;` statements, modes looked into.
pub(crate) fn token_names(body: TokenStream2, out: &mut Vec<Ident>) {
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
            (TokenTree::Ident(kw), Some(TokenTree::Ident(name)), Some(after))
                if at_start && (kw == "ignore" || kw == "top") =>
            {
                let is_tok = match after {
                    TokenTree::Punct(p) => p.as_char() == '=',
                    TokenTree::Literal(_) => matches!(tokens.get(i + 3), Some(TokenTree::Punct(p)) if p.as_char() == '='),
                    _ => false,
                };
                if is_tok && name != "ws" && !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            (TokenTree::Ident(name), Some(TokenTree::Literal(_)), Some(TokenTree::Punct(eq)))
                if at_start && eq.as_char() == '=' =>
            {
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
    let Some(module) = module_of(name) else {
        return TokenStream2::new();
    };
    // The kind ABI, its names alone: the count and `kind_index` are
    // what holds code to the kinds, and a refused lexer holds nothing
    // to them — the constants stay, for what asks a token's kind of
    // the module (see `bridge`).
    let abi = kind_abi(name, &variants.iter().collect::<Vec<_>>(), true, false);
    let (consts, text) = (&abi.consts, &abi.text);
    let spellings = variants
        .iter()
        .map(|v| Ident::new(&format!("S_{}", crate::head::strip_raw(v)), v.span()));
    let markers = variants
        .iter()
        .map(|v| Ident::new(&format!("__token_{}", crate::head::strip_raw(v)), v.span()));
    let token_trait = crate::bridge::token_trait(name, &variants.iter().collect::<Vec<_>>());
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
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
            pub enum #name { #(#variants),* }
            #consts
            #(#[doc(hidden)] pub struct #markers;)*
            #token_trait
            #(#[doc(hidden)] pub const #spellings: &str = "";)*
            #text
            #ahead
        }
    }
}

/// Output of [`grammar_stub`]: the stub module plus which root re-exports
/// a `parser!` wrapper should keep alive.
pub(crate) struct GrammarStub {
    pub(crate) module: TokenStream2,
    pub(crate) has_ast: bool,
    pub(crate) has_semantics: bool,
    pub(crate) has_reader: bool,
}

fn raw_grammar_names(body: TokenStream2) -> (Vec<Ident>, Vec<Ident>) {
    let tokens: Vec<TokenTree> = body.into_iter().collect();
    let (mut nodes, mut prods): (Vec<Ident>, Vec<Ident>) = (Vec::new(), Vec::new());
    let mut idx = 0;
    while idx < tokens.len() {
        let TokenTree::Ident(kw) = &tokens[idx] else {
            idx += 1;
            continue;
        };
        if kw != "rule" {
            idx += 1;
            continue;
        }
        let Some(TokenTree::Ident(rule)) = tokens.get(idx + 1) else {
            idx += 1;
            continue;
        };
        let group_idx = match tokens.get(idx + 2) {
            Some(TokenTree::Literal(_)) => idx + 3,
            _ => idx + 2,
        };
        let Some(TokenTree::Group(alts)) = tokens.get(group_idx) else {
            idx += 1;
            continue;
        };
        if !nodes.iter().any(|n| n == rule) {
            nodes.push(rule.clone());
        }
        let alts: Vec<TokenTree> = alts.stream().into_iter().collect();
        for w in alts.windows(2) {
            let (TokenTree::Punct(eq), TokenTree::Literal(lit)) = (&w[0], &w[1]) else { continue };
            let Ok(label) = syn::parse2::<syn::LitStr>(w[1].clone().into()) else { continue };
            let Some(v) = variant(&label.value(), lit.span()) else { continue };
            if eq.as_char() == '=' && !prods.iter().any(|p| *p == v) {
                prods.push(v);
            }
        }
        idx = group_idx + 1;
    }
    (nodes, prods)
}

fn raw_has_directive(body: &TokenStream2, word: &str) -> bool {
    let tokens: Vec<TokenTree> = body.clone().into_iter().collect();
    let mut at_start = true;
    for t in &tokens {
        if at_start && matches!(t, TokenTree::Ident(id) if id == word) {
            return true;
        }
        at_start = matches!(t, TokenTree::Punct(p) if p.as_char() == ';');
    }
    false
}

fn raw_ast_spans(body: &TokenStream2) -> bool {
    let tokens: Vec<TokenTree> = body.clone().into_iter().collect();
    let mut at_start = true;
    for (i, t) in tokens.iter().enumerate() {
        if at_start
            && matches!(t, TokenTree::Ident(id) if id == "ast")
            && matches!(tokens.get(i + 1), Some(TokenTree::Ident(w)) if w == "spans")
        {
            return true;
        }
        at_start = matches!(t, TokenTree::Punct(p) if p.as_char() == ';');
    }
    false
}

fn raw_start(body: &TokenStream2) -> Option<String> {
    let tokens: Vec<TokenTree> = body.clone().into_iter().collect();
    let mut at_start = true;
    for (i, t) in tokens.iter().enumerate() {
        if at_start
            && matches!(t, TokenTree::Ident(id) if id == "start")
            && let Some(TokenTree::Ident(r)) = tokens.get(i + 1)
        {
            return Some(crate::head::strip_raw(r));
        }
        at_start = matches!(t, TokenTree::Punct(p) if p.as_char() == ';');
    }
    None
}

fn camel_stub(name: &str) -> Option<Ident> {
    let name = name.strip_prefix("r#").unwrap_or(name);
    let mut out = String::new();
    for part in name.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        let first = cs.next()?;
        out.extend(first.to_uppercase());
        out.push_str(cs.as_str());
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'N');
    }
    if matches!(out.as_str(), "Self" | "self" | "super" | "crate" | "_") {
        return None;
    }
    Some(crate::head::raw_safe_ident(&out, Span::call_site()))
}

/// The module of a `grammar!` that was refused: `Node` with a variant a
/// rule and `Prod` with a variant a label, a label being a string after
/// `=`.
#[cfg(test)]
pub(crate) fn grammar(input: TokenStream2) -> TokenStream2 {
    let Some((_, name, body)) = head(input) else { return TokenStream2::new() };
    let (nodes, prods) = raw_grammar_names(body);
    grammar_module(&name, &nodes, &prods)
}

/// Rich stub for a refused `grammar!` or `parser!` grammar half: preserves
/// `Node`, `Prod`, `ast::*`/`parse`/`parse_tokens`, `semantics::Semantics`,
/// and `Reader` so downstream Rust code retains completions while editing.
pub(crate) fn grammar_stub(
    name: &Ident,
    model: Option<&parso_dsl::grammar::Grammar>,
    raw_body: &TokenStream2,
    is_parser: bool,
    is_bytes: bool,
    runtime: Option<&TokenStream2>,
) -> GrammarStub {
    let Some(module) = module_of(name) else {
        return GrammarStub { module: TokenStream2::new(), has_ast: false, has_semantics: false, has_reader: false };
    };
    let (nodes, prods) = match model {
        Some(g) => grammar_names(g),
        None => raw_grammar_names(raw_body.clone()),
    };
    let has_ast = match (is_parser, model) {
        (true, Some(g)) => g.no_ast.is_none(),
        (true, None) => !raw_has_directive(raw_body, "no_ast"),
        (false, Some(g)) => g.ast.is_some(),
        (false, None) => raw_has_directive(raw_body, "ast"),
    };
    let ast_spans = model.map_or_else(|| raw_ast_spans(raw_body), |g| g.ast_spans);
    let has_semantics = model.map_or_else(|| raw_has_directive(raw_body, "semantics"), |g| g.semantics.is_some());
    let has_reader = model.map_or_else(|| raw_has_directive(raw_body, "reader"), |g| g.reader.is_some());
    let start_name = model
        .and_then(|g| g.start.as_ref().map(|s| s.name.clone()))
        .or_else(|| raw_start(raw_body));
    let silents: std::collections::BTreeSet<String> = model
        .map(|g| g.silents.iter().map(|s| s.name.clone()).collect())
        .unwrap_or_default();

    let ast_mod = if has_ast && let Some(rt) = runtime {
        let mut seen = std::collections::BTreeSet::new();
        let mut items = Vec::new();
        let mut start_ty: Option<Ident> = None;
        for node in &nodes {
            let raw_name = crate::head::strip_raw(node);
            let Some(ty) = camel_stub(&raw_name) else { continue };
            let ty_str = crate::head::strip_raw(&ty);
            if !seen.insert(ty_str.clone()) {
                continue;
            }
            if start_name.as_deref() == Some(raw_name.as_str()) {
                start_ty = Some(ty.clone());
            }
            if ast_spans {
                items.push(quote! {
                    #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::core::cmp::Eq)]
                    pub struct #ty { pub span: #rt::span::Span }
                    impl #ty {
                        pub fn span(&self) -> #rt::span::Span { self.span }
                    }
                });
                let kind_ty = format!("{ty_str}Kind");
                if seen.insert(kind_ty.clone()) {
                    let kid = crate::head::raw_safe_ident(&kind_ty, Span::call_site());
                    items.push(quote! {
                        #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::core::cmp::Eq)]
                        pub enum #kid {}
                    });
                }
            } else {
                items.push(quote! {
                    #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq, ::core::cmp::Eq)]
                    pub struct #ty;
                });
            }
        }
        let ret = match start_ty {
            Some(ty) => quote! { #ty },
            None => quote! { () },
        };
        let input_ty = if is_bytes { quote! { &'i [u8] } } else { quote! { &'i str } };
        let parse_tokens = (!is_bytes).then(|| {
            quote! {
                pub fn parse_tokens<'i>(_input: &'i str, _spans: &[(u32, u32)], _kinds: &[u8]) -> ::core::result::Result<#ret, #rt::error::Error> {
                    ::core::unimplemented!("grammar refused")
                }
            }
        });
        quote! {
            #[allow(dead_code, unused_variables, non_camel_case_types, non_snake_case, missing_docs)]
            pub mod ast {
                #(#items)*
                pub fn parse<'i>(_input: #input_ty) -> ::core::result::Result<#ret, #rt::error::Error> {
                    ::core::unimplemented!("grammar refused")
                }
                #parse_tokens
            }
        }
    } else {
        TokenStream2::new()
    };

    let semantics_mod = if has_semantics && let Some(rt) = runtime {
        let mut seen = std::collections::BTreeSet::new();
        seen.insert("Error".to_string());
        let mut assoc_types = Vec::new();
        let mut start_assoc: Option<Ident> = None;
        for node in &nodes {
            let raw_name = crate::head::strip_raw(node);
            if silents.contains(&raw_name) {
                continue;
            }
            let Some(ty) = camel_stub(&raw_name) else { continue };
            let ty_str = crate::head::strip_raw(&ty);
            if !seen.insert(ty_str) {
                continue;
            }
            if start_name.as_deref() == Some(raw_name.as_str()) {
                start_assoc = Some(ty.clone());
            }
            assoc_types.push(quote! { type #ty; });
        }
        let ret = match start_assoc {
            Some(ty) => quote! { S::#ty },
            None => quote! { () },
        };
        let input_ty = if is_bytes { quote! { &'i [u8] } } else { quote! { &'i str } };
        quote! {
            #[allow(dead_code, unused_variables, non_camel_case_types, non_snake_case, missing_docs)]
            pub mod semantics {
                pub trait Semantics<'i> {
                    type Error;
                    #(#assoc_types)*
                }
                pub fn parse<'i, S: Semantics<'i>>(_input: #input_ty, _s: &mut S) -> ::core::result::Result<#ret, #rt::error::Error> {
                    ::core::unimplemented!("grammar refused")
                }
            }
        }
    } else {
        TokenStream2::new()
    };

    let reader_item = has_reader.then(|| {
        quote! {
            #[allow(dead_code, missing_docs)]
            pub struct Reader<'i>(::core::marker::PhantomData<&'i ()>);
        }
    });

    let module_ts = quote! {
        #[allow(non_camel_case_types, non_snake_case, dead_code, missing_docs)]
        pub mod #module {
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
            pub enum Node { #(#nodes),* }
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
            pub enum Prod { #(#prods),* }
            #ast_mod
            #semantics_mod
            #reader_item
        }
    };
    GrammarStub {
        module: module_ts,
        has_ast: has_ast && runtime.is_some(),
        has_semantics: has_semantics && runtime.is_some(),
        has_reader,
    }
}

/// The rules and the labels of a grammar as it was read, as the
/// variants of its `Node` and its `Prod`.
pub(crate) fn grammar_names(grammar: &parso_dsl::grammar::Grammar) -> (Vec<Ident>, Vec<Ident>) {
    let here = Span::call_site();
    let mut nodes: Vec<Ident> = Vec::new();
    for rule in &grammar.rules {
        if let Some(v) = variant(&rule.name, here).filter(|v| !nodes.contains(v)) {
            nodes.push(v);
        }
    }
    let mut prods: Vec<Ident> = Vec::new();
    for alt in grammar.rules.iter().flat_map(|rule| rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts)) {
        if let Some(v) = variant(&alt.label, here).filter(|v| !prods.contains(v)) {
            prods.push(v);
        }
    }
    (nodes, prods)
}

/// The module `name` with `Node` and `Prod` of these variants.
#[cfg(test)]
pub(crate) fn grammar_module(name: &Ident, nodes: &[Ident], prods: &[Ident]) -> TokenStream2 {
    let Some(module) = module_of(name) else {
        return TokenStream2::new();
    };
    quote! {
        #[allow(non_camel_case_types, non_snake_case, dead_code, missing_docs)]
        pub mod #module {
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
            pub enum Node { #(#nodes),* }
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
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

    #[test]
    fn richer_grammar_stub_keeps_ast_semantics_and_reader() {
        let raw = quote! {
            ws = [' '];
            Num = ['0'..='9']+;
            ast spans;
            semantics;
            reader;
            start expr_node;
            rule expr_node { Num = "num", }
            silent rule helper { Num = "h", }
        };
        let rt = quote! { ::parso::__private };
        let gs = grammar_stub(&Ident::new("grammar", Span::call_site()), None, &raw, true, false, Some(&rt));
        assert!(gs.has_ast && gs.has_semantics && gs.has_reader);
        let s = flat(gs.module);
        assert!(s.contains("pub mod ast {"), "{s}");
        assert!(s.contains("pub struct ExprNode { pub span : :: parso :: __private :: span :: Span }"), "{s}");
        assert!(s.contains("pub enum ExprNodeKind { }"), "{s}");
        assert!(s.contains("pub fn parse < 'i > (_input : & 'i str) -> :: core :: result :: Result < ExprNode ,"), "{s}");
        assert!(s.contains("pub fn parse_tokens < 'i >"), "{s}");
        assert!(s.contains("pub mod semantics {"), "{s}");
        assert!(s.contains("pub trait Semantics < 'i > { type Error ; type ExprNode ; type Helper ; }"), "{s}");
        assert!(s.contains("pub struct Reader < 'i >"), "{s}");
    }

    #[test]
    fn refused_parser_emits_rich_stub_and_hover_anchors() {
        let Err(refused) = crate::parser::parser_stayed(quote! {
            pub Calc {
                ws = [' '];
                Num = ['0'..='9']+;
                semantics;
                reader;
                start expr;
                rule expr {
                    expr "+" expr = "add",
                    Num = "num",
                }
            }
        }) else {
            panic!("ambiguous parser must be refused");
        };
        let s = flat(refused.out);
        assert!(s.contains("pub use self :: grammar :: ast :: * ;"), "{s}");
        assert!(s.contains("pub use self :: grammar :: Reader ;"), "{s}");
        assert!(s.contains("pub use self :: grammar :: semantics ;"), "{s}");
        assert!(s.contains("pub struct Expr { pub span :"), "{s}");
        assert!(s.contains("pub trait Semantics < 'i >"), "{s}");
        assert!(s.contains("dsl_docs :: semantics ;"), "{s}");
        assert!(s.contains("dsl_docs :: rule ;"), "{s}");
    }
}
