//! `parser!`: a lexer and a grammar written as one, for whoever wants a
//! parser and not the two halves of one.
//!
//! ```text
//! parser! {
//!     pub calc {
//!         ws  = [' ' '\n'];
//!         Num = ['0'..='9']+;
//!         start expr;
//!         rule expr {
//!             expr "+" Num = "add",
//!             Num          = "num",
//!         }
//!     }
//! }
//! ```
//!
//! It is `lexer!` and `grammar!` and nothing of its own beyond what they
//! can't do apart, neither seeing the other: a rule writes punctuation
//! and keywords as the text they are, `"+"`, `"true"`, and the token for
//! each, the `terminal` line that ties it to the grammar and the words an
//! error calls it by are made by `parso_dsl::parser::split`. The
//! statements are split by how they begin, `Name = …;` to the lexer and a
//! keyword to the grammar, and each half is then expanded as the macro it
//! belongs to expands it, so every check and every tier is theirs. `ast;`
//! is always on, and with it `parse`.
//!
//! A language is written the same way (docs/dsl.md): `mode`s for
//! strings with expressions in them, `ignore` for comments, a keyword as
//! the word it is beside the token for names, and a rule's operators in
//! `left`, `right` and `none` tiers.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};

use crate::Refused;
use crate::abi::KindAbi;
use crate::bytes;
use crate::file;
use crate::grammar::{expand_grammar, GrammarInput, GrammarOut};
use crate::handle;
use crate::head::head;
use crate::lexer::{LexerOut, LexerSource, expand_lexer};
use crate::paths::resolve_runtime;
use crate::spans::Spans;
use crate::stub;

/// The module both halves go in, with the tree and `parse` at its top.
pub(crate) fn wrap(
    vis: &TokenStream2,
    name: &Ident,
    lexer: TokenStream2,
    grammar: TokenStream2,
    whole: bool,
    reader: bool,
    dsl: Option<&str>,
) -> TokenStream2 {
    let dsl = dsl.map(|text| crate::lexer::dsl_const("parser", text));
    let module = Ident::new(&name.to_string(), name.span());
    let uses = if whole {
        let reader = reader.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::Reader;
        });
        quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::ast::*;
            #reader
        }
    } else {
        TokenStream2::new()
    };
    quote! {
        #vis mod #module {
            #dsl
            #lexer
            #grammar
            #uses
        }
    }
}
/// `parser!` on tokens, which a test can make: the description read
/// and split by `parso-dsl`, and each half expanded as its own macro
/// expands it. Where anything is refused, the refusal, and beside it the
/// names a refused half has (see `stub`).
pub(crate) fn parser_tokens(input: TokenStream2) -> TokenStream2 {
    parser_stayed(input).unwrap_or_else(|refused| refused.out)
}

/// `parser!` on tokens: the expansion, or its refusal with the names
/// kept (see `stub`) — what `file` expands of a description's own
/// file, too.
pub(crate) fn parser_stayed(input: TokenStream2) -> Result<TokenStream2, Refused> {
    use parso_dsl::parser::{Split, Tokens};
    if let Some(out) = file::expand(&input, file::Kind::Parser, parser_stayed) {
        return Ok(out);
    }
    let head = head(input.clone());
    let bytes = bytes::is_byte_lexer(&input);
    let mut spans = Spans::default();
    let read = spans.read(input, |trees, end| parso_dsl::text::parser_in(trees, end, &|_| None)).and_then(|written| {
        let split = parso_dsl::parser::split(&written).map_err(|e| spans.error(&e))?;
        Ok((written, split))
    });
    let (written, Split { tokens, grammar: split, spelling }) = match read {
        Ok(read) => read,
        Err(e) => {
            // Nothing read: the names are what the tokens say.
            let mut refused = Refused::from(e);
            if let Some((vis, name, body)) = head {
                let lexer = stub::lexer(quote! { pub Token { #body } }, resolve_runtime().ok());
                let grammar = stub::grammar(quote! { grammar { #body } });
                refused.stayed = wrap(&vis, &name, lexer, grammar, false, false, None);
                refused.out.extend(refused.stayed.clone());
            }
            return Err(refused);
        }
    };
    let (vis, name, _) = head.expect("a parser read has a name and a body");
    let dsl = parso_dsl::print::parser(&written);

    // The grammar: what `split` made of it, said again for the emission.
    let here = Span::call_site();
    let mut grammar = GrammarInput::of(split, spans.clone());
    grammar.ast = Some(here);
    grammar.by_parser = true;
    grammar.reader = grammar.reader.map(|_| here);
    grammar.spelling = spelling;
    let known: Vec<String> = match &tokens {
        Tokens::Text(lexer) => {
            let made = parso_dsl::lexer::Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            lexer.tokens.iter().chain(lexer.modes.iter().flat_map(|mode| &mode.tokens)).map(|token| token.name.clone()).chain(made).collect()
        }
        Tokens::Bytes(lexer) => lexer.tokens.iter().map(|token| token.name.clone()).chain(lexer.end.iter().map(|end| end.name.clone())).collect(),
    };
    let reader = grammar.reader.is_some();
    let (nodes, prods) = stub::grammar_names(&grammar.model);

    let token_enum = Ident::new("Token", name.span());
    // The parse of a half is its refusal too, and reaches the names
    // the dance keeps with the rest.
    let lexer: Result<LexerOut, Refused> = match tokens {
        Tokens::Text(model) => {
            let source = LexerSource { overrides: None, vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            source.input().map_err(Refused::from).and_then(expand_lexer)
        }
        Tokens::Bytes(model) => {
            let source = bytes::ByteSource { vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            source.input().map_err(Refused::from).and_then(|parsed| {
                let runtime = resolve_runtime().map_err(Refused::from)?;
                bytes::expand(parsed, &runtime)
            })
        }
    };
    let dsl_path = crate::paths::resolve_dsl();
    // The kind ABI of the lexer's half, which the grammar's vocabulary
    // is held to — the half's where it expanded, the split's where it
    // was refused and so has none of its own.
    let split_abi = KindAbi::named(known.clone());
    let abi = match &lexer {
        Ok(out) => &out.kinds,
        Err(_) => &split_abi,
    };
    let grammar: Result<GrammarOut, Refused> = expand_grammar(grammar, dsl_path.is_some(), Some(abi));
    match (lexer, grammar) {
        (Ok(lexer), Ok(grammar)) => {
            // `handle()`, where the crate sees `parso::dsl` and the grammar has
            // its tables: a lexer of text by its `IR`, which one has where a
            // handle can be had of it at all.
            let ir = !bytes && lexer.ir.is_some();
            let handle = match (dsl_path, grammar.tables) {
                (Some(path), Some(tables)) if bytes || ir => handle::emit(&path, &tables, ir),
                _ => TokenStream2::new(),
            };
            let grammar = grammar.module;
            Ok(wrap(&vis, &name, lexer.module, quote! { #grammar #handle }, true, reader, Some(&dsl)))
        }
        (lexer, grammar) => {
            // A half refused keeps its names, and the other, whole, would
            // stand on what is refused: it is its names too.
            let names: Vec<Ident> = known.iter().map(|name| Ident::new(name, here)).collect();
            let token_names = || stub::lexer_module(&quote! { pub }, &token_enum, &names, resolve_runtime().ok());
            let grammar_names = || stub::grammar_module(&Ident::new("grammar", here), &nodes, &prods);
            let lexer_half = match &lexer {
                // Not refused: the lexer's own module stands.
                Ok(out) => out.module.clone(),
                Err(refused) => {
                    let mut half = refused.out.clone();
                    half.extend(token_names());
                    half
                }
            };
            let grammar_half = match &grammar {
                // Not refused: it would stand on what is refused, so its names.
                Ok(_) => grammar_names(),
                Err(refused) => {
                    let mut half = refused.out.clone();
                    half.extend(grammar_names());
                    half
                }
            };
            let out = wrap(&vis, &name, lexer_half, grammar_half, false, false, None);
            let stayed = match &lexer {
                Ok(out) => wrap(&vis, &name, out.module.clone(), grammar_names(), false, false, None),
                Err(_) => wrap(&vis, &name, token_names(), grammar_names(), false, false, None),
            };
            Err(Refused { out, stayed })
        }
    }
}
