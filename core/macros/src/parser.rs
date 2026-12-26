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

use proc_macro2::{Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::{quote, quote_spanned};

use crate::Refused;
use crate::abi::KindAbi;
use crate::bytes;
use crate::file;
use crate::grammar::{expand_grammar, GrammarInput, GrammarOut};
use crate::handle;
use crate::head::head;
use crate::include;
use crate::lexer::{LexerOut, LexerSource, expand_lexer};
use crate::paths::resolve_runtime;
use crate::spans::Spans;
use crate::stub;

/// The module both halves go in, with the tree and `parse` at its top.
/// `export` is the description's, where one was read: the macro beside
/// the module's other names. `semantics` is the parser's `semantics;`:
/// its module, in the grammar's, is re-exported here as it is in a
/// `grammar!`'s.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wrap(
    vis: &TokenStream2,
    name: &Ident,
    lexer: TokenStream2,
    grammar: TokenStream2,
    whole: bool,
    has_ast: bool,
    reader: bool,
    semantics: bool,
    dsl: Option<&str>,
    export: Option<TokenStream2>,
    hover: TokenStream2,
) -> TokenStream2 {
    let dsl = dsl.map(|text| crate::lexer::dsl_const("parser", text));
    let module = crate::head::module_ident(name, false).unwrap_or_else(|_| crate::head::raw_safe_ident(&name.to_string(), name.span()));
    let uses = if whole {
        let ast = has_ast.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::ast::*;
        });
        let reader = reader.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::Reader;
        });
        let semantics = semantics.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::semantics;
        });
        quote_spanned! { name.span() =>
            #ast
            #reader
            #semantics
        }
    } else {
        TokenStream2::new()
    };
    quote! {
        #vis mod #module {
            #dsl
            #export
            #lexer
            #grammar
            #uses
        }
        #hover
    }
}

/// The digest of a description's text, FNV-1a 64 bits: the export's
/// disambiguator — two parsers of one name in one crate, each
/// `#[macro_export]`ed to the crate's root, are distinct macros unless
/// their descriptions are one.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Whether the parser is `pub` — bare, and not `pub(crate)` or
/// `pub(in …)`: what another crate may name, whose export crosses the
/// crate's edge.
fn is_pub(vis: &TokenStream2) -> bool {
    matches!(vis.clone().into_iter().collect::<Vec<_>>()[..], [TokenTree::Ident(ref word)] if word == "pub")
}

/// `description!`, what a parser of text exports beside its module: a
/// parser that includes it — a `use` naming this one, in a description
/// another `parser!` reads — invokes the macro with a callback of its
/// own, and the callback is fed the crate the description is of, the
/// description's tokens, and what the invocation was given:
/// `cb! { @included "<crate>" { <tokens> } <given> }`. This is the
/// export half of the include lane; the include half, a `parser!`
/// whose `use` resolves to this macro, comes later.
///
/// A parser over bytes exports nothing — nothing includes one — and
/// neither does one whose description was not read: there is no
/// description to feed back. A refused one still exports, the export
/// riding the module beside the stub as much as the whole, so a parser
/// that includes it still sees the description.
///
/// The re-export under the module's path is `pub` only where the
/// parser is, and it needs `#[macro_export]` — the root's name — to
/// cross the crate's edge at all; a private parser's is `pub(crate)`,
/// which names nothing outside. The `allow` is for a re-export no one
/// invokes yet: the include half that will is not written.
fn description(name: &Ident, vis: &TokenStream2, dsl: &str) -> TokenStream2 {
    let called = Ident::new(
        &format!("__parso_{}_h{:016x}", name.to_string().trim_start_matches("r#"), digest(dsl)),
        name.span(),
    );
    // The crate the description is of: how an includer in another crate
    // names the source of it.
    let of = std::env::var("CARGO_PKG_NAME").unwrap_or_default();
    // The description's text, as tokens again — what a `macro_rules!`
    // template can carry and feed back. No `$` of its own: the reader
    // takes a punctuation only as the fixed word of a construct, so a
    // bare one — which a template would read as its own — is refused
    // before the description is.
    let tokens: TokenStream2 = dsl.parse().expect("the printed description is Rust tokens");
    let pub_ = is_pub(vis);
    let export = pub_.then(|| quote! { #[macro_export] });
    let use_ = if pub_ { quote! { pub } } else { quote! { pub(crate) } };
    quote! {
        #[doc(hidden)]
        #export
        macro_rules! #called {
            (($($cb:tt)*) $($given:tt)*) => { $($cb)* { @included #of { #tokens } $($given)* } };
        }
        #[allow(unused_imports)]
        #use_ use #called as description;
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
    if let Some(round) = include::round(&input) {
        // `@included "<crate>" { <tokens> } …`: a fetch round, what the
        // export of the parser a `use` names fed the callback. The
        // parser the `use` is in is read with it.
        return include::run(round);
    }
    if let Some(out) = file::expand(&input, file::Kind::Parser, parser_stayed_in) {
        return Ok(out);
    }
    expand_parser_in(input, &include::State::default(), true)
}

pub(crate) fn parser_stayed_in(input: TokenStream2, emit_hover: bool) -> Result<TokenStream2, Refused> {
    expand_parser_in(input, &include::State::default(), emit_hover)
}

pub(crate) fn expand_parser(input: TokenStream2, fetches: &include::State) -> Result<TokenStream2, Refused> {
    expand_parser_in(input, fetches, true)
}

pub(crate) fn expand_parser_in(input: TokenStream2, fetches: &include::State, emit_hover: bool) -> Result<TokenStream2, Refused> {
    use parso_dsl::parser::{Split, Tokens};
    let (overrides, input) = if input.clone().into_iter().next().is_some_and(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == '#')) {
        let (ov, vis, rest) = crate::head::macro_head(input, true).map_err(Refused::from)?;
        (ov, quote! { #vis #rest })
    } else {
        (None, input)
    };
    let runtime = resolve_runtime().ok();
    let head = head(input.clone());
    let bytes = bytes::is_byte_lexer(&input);
    let hover = if emit_hover {
        runtime
            .as_ref()
            .map(|rt| crate::hover::emit(&input, if bytes { crate::hover::Kind::Bytes } else { crate::hover::Kind::Parser }, rt))
            .unwrap_or_default()
    } else {
        TokenStream2::new()
    };
    let mut spans = Spans::default();
    let wants = std::cell::RefCell::new(include::Wants::default());
    let (recovered, read_err) = spans.read_recover(input.clone(), |trees, end| {
        parso_dsl::text::parser_recover(trees, end, &|path| fetches.resolve(path, &wants))
    });
    let stub_from_parser = |_vis: &TokenStream2, name: &Ident, body: &TokenStream2, parsed: Option<&parso_dsl::parser::Parser>| {
        let here = Span::call_site();
        let token_enum = Ident::new("Token", name.span());
        let lexer_stub = match parsed.map(|p| &p.tokens) {
            Some(Tokens::Text(lex)) => {
                let mut seen = std::collections::BTreeSet::new();
                let mut names: Vec<Ident> = lex
                    .tokens
                    .iter()
                    .chain(lex.modes.iter().flat_map(|m| &m.tokens))
                    .filter(|t| seen.insert(t.name.clone()))
                    .map(|t| crate::head::raw_safe_ident(&t.name, here))
                    .collect();
                for (cname, _) in parso_dsl::lexer::Comment::tokens(&lex.comments) {
                    if seen.insert(cname.clone()) {
                        names.push(crate::head::raw_safe_ident(&cname, here));
                    }
                }
                let mut raw_names = Vec::new();
                stub::token_names(body.clone(), &mut raw_names);
                for rn in raw_names {
                    if seen.insert(crate::head::strip_raw(&rn)) {
                        names.push(rn);
                    }
                }
                stub::lexer_module(&quote! { pub }, &token_enum, &names, runtime.clone())
            }
            Some(Tokens::Bytes(lex)) => {
                let mut names: Vec<Ident> = lex.tokens.iter().map(|t| crate::head::raw_safe_ident(&t.name, here)).collect();
                if let Some(ref end) = lex.end {
                    names.push(crate::head::raw_safe_ident(&end.name, here));
                }
                stub::lexer_module(&quote! { pub }, &token_enum, &names, runtime.clone())
            }
            None => stub::lexer(quote! { pub Token { #body } }, runtime.clone()),
        };
        let gstub = stub::grammar_stub(
            &Ident::new("grammar", here),
            parsed.map(|p| &p.grammar),
            body,
            true,
            bytes,
            runtime.as_ref(),
        );
        (lexer_stub, gstub)
    };

    if let Some(e) = read_err {
        // A `use` names a parser no round fetched: the next round
        // fetches its description, given this parser's own and
        // what the rounds have.
        if let Some(path) = wants.borrow().missing() {
            let at = include::use_at(&input, &path);
            return Ok(include::fetch(&path, at, &input, &fetches.fetched));
        }
        if let Some((path, error)) = wants.borrow_mut().broken() {
            return Err(Refused::from(syn::Error::new(
                Span::call_site(),
                format!("the description fetched of `{path}` is not one: {error}"),
            )));
        }
        let mut refused = Refused::from(e);
        if let Some((vis, name, body)) = head {
            let (lexer_stub, gstub) = stub_from_parser(&vis, &name, &body, recovered.as_ref());
            refused.stayed = wrap(
                &vis,
                &name,
                lexer_stub,
                gstub.module,
                true,
                gstub.has_ast,
                gstub.has_reader,
                gstub.has_semantics,
                None,
                None,
                hover,
            );
            refused.out.extend(refused.stayed.clone());
        }
        return Err(refused);
    }

    let written = recovered.expect("no read error implies parser model");
    spans.set_uses(&written.uses);
    let Split { tokens, grammar: split, spelling } = match parso_dsl::parser::split(&written) {
        Ok(split) => split,
        Err(e) => {
            let mut refused = Refused::from(spans.error(&e));
            if let Some((vis, name, body)) = head {
                let (lexer_stub, gstub) = stub_from_parser(&vis, &name, &body, Some(&written));
                refused.stayed = wrap(
                    &vis,
                    &name,
                    lexer_stub,
                    gstub.module,
                    true,
                    gstub.has_ast,
                    gstub.has_reader,
                    gstub.has_semantics,
                    None,
                    None,
                    hover,
                );
                refused.out.extend(refused.stayed.clone());
            }
            return Err(refused);
        }
    };
    let (vis, name, raw_body) = head.expect("a parser read has a name and a body");
    let dsl = parso_dsl::print::parser(&written);
    // The export: a parser of text describes itself, refused as much as
    // whole, so another parser can include it; a parser over bytes does
    // not, for nothing includes one.
    let export = (!bytes).then(|| description(&name, &vis, &dsl));

    // `lang;`: the split's grammar and the spans of its places kept for
    // the language, said once both halves stand and the names it walks
    // are checked; and the split's lexer lowered once more, for the
    // tokens' languages, the half lowering it again for its own. A
    // lexer half that does not lower refuses the parser before the
    // language is asked of it.
    let (lang_split, lang_spans) = match split.lang {
        Some(_) => (Some(split.clone()), Some(spans.clone())),
        None => (None, None),
    };
    let lowered_of_tokens = match &tokens {
        Tokens::Text(model) => model.lower().ok(),
        Tokens::Bytes(_) => None,
    };

    // The grammar: what `split` made of it, said again for the emission.
    // Its `semantics;` is the parser's own: the module is re-exported at
    // the parser's root, as a `grammar!`'s is reached through its own.
    let semantics = split.semantics.is_some();
    let has_ast = split.ast.is_some();
    let here = Span::call_site();
    let mut grammar = GrammarInput::of(split, spans.clone());
    grammar.ast = has_ast.then_some(here);
    grammar.by_parser = true;
    grammar.is_bytes = bytes;
    grammar.reader = grammar.reader.map(|_| here);
    grammar.spelling = spelling;
    let known: Vec<String> = match &tokens {
        Tokens::Text(lexer) => {
            let made = parso_dsl::lexer::Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            let mut seen = std::collections::BTreeSet::new();
            lexer
                .tokens
                .iter()
                .chain(lexer.modes.iter().flat_map(|mode| &mode.tokens))
                .map(|token| token.name.clone())
                .chain(made)
                .filter(|name| seen.insert(name.clone()))
                .collect()
        }
        Tokens::Bytes(lexer) => lexer.tokens.iter().map(|token| token.name.clone()).chain(lexer.end.iter().map(|end| end.name.clone())).collect(),
    };
    let reader = grammar.reader.is_some();

    let token_enum = Ident::new("Token", name.span());
    // The parse of a half is its refusal too, and reaches the names
    // the dance keeps with the rest.
    let lexer: Result<LexerOut, Refused> = match tokens {
        Tokens::Text(model) => {
            let source = LexerSource { overrides, vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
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
    let grammar_model = grammar.model.clone();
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
            // `lang;`: the parser's language, now that both halves stand.
            // A language that cannot be said refuses the whole parser,
            // its names standing beside the refusal as a refused
            // half's do.
            let lang = match (lang_split, &lowered_of_tokens) {
                (Some(split), Some(lowered)) => {
                    match parso_dsl::lang::of_parser(&split, lowered)
                        .map_err(|e| Refused::from(lang_spans.expect("kept for the language").error(&e)))
                        .and_then(|lang| crate::lang::items(&lang, "parser"))
                    {
                        Ok(items) => items,
                        Err(mut refused) => {
                            let names: Vec<Ident> = known.iter().map(|name| crate::head::raw_safe_ident(name, here)).collect();
                            let token_names = stub::lexer_module(&quote! { pub }, &token_enum, &names, runtime.clone());
                            let gstub = stub::grammar_stub(&Ident::new("grammar", here), Some(&grammar_model), &raw_body, true, bytes, runtime.as_ref());
                            refused.stayed = wrap(&vis, &name, token_names, gstub.module, true, gstub.has_ast, gstub.has_reader, gstub.has_semantics, None, export.clone(), hover.clone());
                            refused.out.extend(refused.stayed.clone());
                            return Err(refused);
                        }
                    }
                }
                // `lang;` in a parser over bytes is refused where it is
                // said, and a lexer half that did not lower has refused
                // the parser before here.
                _ => TokenStream2::new(),
            };
            let grammar = grammar.module;
            Ok(wrap(&vis, &name, lexer.module, quote! { #grammar #handle #lang }, true, has_ast, reader, semantics, Some(&dsl), export, hover))
        }
        (lexer, grammar) => {
            // A half refused keeps its names, and the other, whole, would
            // stand on what is refused: it is its names too.
            let names: Vec<Ident> = known.iter().map(|name| crate::head::raw_safe_ident(name, here)).collect();
            let token_names = || stub::lexer_module(&quote! { pub }, &token_enum, &names, runtime.clone());
            let gstub = stub::grammar_stub(&Ident::new("grammar", here), Some(&grammar_model), &raw_body, true, bytes, runtime.as_ref());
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
                Ok(_) => gstub.module.clone(),
                Err(refused) => {
                    let mut half = refused.out.clone();
                    half.extend(gstub.module.clone());
                    half
                }
            };
            let out = wrap(&vis, &name, lexer_half, grammar_half, true, gstub.has_ast, gstub.has_reader, gstub.has_semantics, None, export.clone(), hover.clone());
            let stayed = match &lexer {
                Ok(out) => wrap(&vis, &name, out.module.clone(), gstub.module, true, gstub.has_ast, gstub.has_reader, gstub.has_semantics, None, export, hover),
                Err(_) => wrap(&vis, &name, token_names(), gstub.module, true, gstub.has_ast, gstub.has_reader, gstub.has_semantics, None, export, hover),
            };
            Err(Refused { out, stayed })
        }
    }
}
