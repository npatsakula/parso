use crate::grammar::{expand_grammar, GrammarInput};
use crate::lexer::{expand_lexer, lexer_stayed, LexerInput};
use crate::parser::parser_tokens;
use proc_macro2::{Delimiter, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};

/// A parser's expansion, or what its parse refused.
fn parser(src: TokenStream2) -> String {
    parser_tokens(src).to_string()
}

/// A grammar's expansion, or what its parse refused.
fn grammar(src: TokenStream2) -> String {
    syn::parse2::<GrammarInput>(src).map_or_else(|e| e.to_string(), |g| match expand_grammar(g, false, None) {
        Ok(out) => out.module.to_string(),
        Err(refused) => refused.out.to_string(),
    })
}

/// A lexer's expansion, or what its parse refused.
fn lexer(src: TokenStream2) -> String {
    syn::parse2::<LexerInput>(src).map_or_else(|e| e.to_string(), |l| match expand_lexer(l) {
        Ok(out) => out.module.to_string(),
        Err(refused) => refused.out.to_string(),
    })
}

/// What the macros refuse that no other layer does: the bridge's
/// terminals, `skip`, `choose`, `steps`, `ast`, separated lists and a
/// lexer's kind cap; and a grammar parso-dsl refuses, which reaches
/// `compile_error!` with its words.
#[test]
fn what_is_refused_is_said() {
    let decided = |decl: TokenStream2| grammar(quote! {
        g { tokens toks; start e; terminal '+' = Plus; #decl rule e { e '+' Id = "add", Id = "id", } }
    });
    let mut decls = Vec::new();
    for i in 0..255 {
        let (n, lit) = (format_ident!("T{i}"), format!("t{i} "));
        decls.push(quote! { #n = #lit; });
    }
    for (out, want) in [
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; rule s { 'a' 'b' = "two" } } }), "'b' names no token: say `terminal 'b' = …;`"),
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'b' = B; rule s { 'a' = "one" } } }), "dead vocabulary"),
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'a' = B; rule s { 'a' = "one" } } }), "terminal 'a' is declared twice"),
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; terminal 'b' = A; rule s { 'a' 'b' = "two" } } }), "`A` backs two terminals"),
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = s; rule s { 'a' = "one" } } }), "`s` is a rule, not a lexer token"),
        (grammar(quote! { g { start s; terminal 'a' = A; rule s { 'a' = "one" } } }), "need a `tokens <module>;` path"),
        (grammar(quote! { g { tokens lex; start s; terminal 'a' = A; rule s { 'a' A = "two" } } }), "cannot be both an exact terminal and a payload"),
        (grammar(quote! { g { start s; rule s { sep(, ';') = "s", } } }), "needs an item"),
        (grammar(quote! { g { start s; rule s { sep(Id) = "s", } } }), "then the separator"),
        (grammar(quote! { g { start s; rule s { sep1(Id, ) = "s", } } }), "needs a separator"),
        (grammar(quote! { g { start s; rule s { sep(Id, ';', Id) = "s", } } }), "after the separator"),
        (decided(quote! { skip e; }), "begins with itself"),
        (grammar(quote! { g { start e; skip e; rule e { Id = "id", } } }), "needs `tokens`"),
        (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; skip f; rule e { Id '+' = "id", } } }), "no such rule"),
        (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; skip e; skip e; rule e { Id '+' = "id", } } }), "declared twice"),
        (decided(quote! { choose e; }), "not decided by one token"),
        (grammar(quote! { g { start e; choose e; rule e { Id = "id", } } }), "needs `tokens`"),
        (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; choose e, f; rule e { Id '+' = "id", } } }), "`choose f`: no such rule"),
        (grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; choose e, e; rule e { Id '+' = "id", } } }), "declared twice"),
        (decided(quote! { steps; }), "`steps` needs every rule decided by one token"),
        (grammar(quote! { g { start e; steps; rule e { Id = "id", } } }), "needs `tokens`"),
        (grammar(quote! { g { tokens toks; start e; steps; steps; rule e { Id = "id", } } }), "`steps` is declared twice"),
        (grammar(quote! { g { start e; ast; rule e { Id = "id", } } }), "`ast` folds the tape of the direct LR tier"),
        (grammar(quote! { g { start e; ast; ast; rule e { Id = "id", } } }), "`ast` is declared twice"),
        (grammar(quote! { g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' sep(Id, Op) = "list", } } }), "has a separator that carries text or a rule"),
        (grammar(quote! { g { tokens toks; start a_b; terminal '(' = Open; ast; rule a_b { '(' aB = "x", } rule aB { Id = "y", } } }), "would both be the type `AB`"),
        (grammar(quote! { g { tokens toks; start e; terminal '(' = Open; ast; rule e { '(' = "a_b", Id = "aB", } } }), "would both be the variant `AB`"),
        (lexer(quote! { Big { ws = [' ']; #(#decls)* } }), "at most 254 tokens"),
        (lexer(quote! { Bad { ws = [' ']; A = "a" => jump x; } }), "expected"),
        // parso-dsl's refusals, with their words: a witness, the tables'
        // conflict, an empty language, two tokens by name.
        (grammar(quote! { g { start s; rule s { s s = "more", 'a' = "one" } } }), "the grammar is ambiguous"),
        (grammar(quote! { g { start s; rule s { ( Id? )* = "s", } } }), "has a cycle: `( Id? )*` derives `( Id? )*` again"),
        (grammar(quote! { g { start s; rule s { 'a' s 'a' = "aa", 'b' s 'b' = "bb", 'a' = "a", 'b' = "b", = "empty", } } }), "no ambiguous string of up to 8 tokens was found, which is not a proof"),
        (grammar(quote! { g { start s; rule s { 'a' s = "more", } } }), "derives no terminal string"),
        (lexer(quote! { Bad { ws = [' ']; Let = "let"; Id = ['a'..='z']+; } }), "tokens `Let` and `Id` both match `let`"),
        (lexer(quote! { Bad { ws = [' ']; A = "a"; B = "a" ' ' "b"; } }), "token `A` with whitespace after it can be read as the start of token `B`: `a b` is read as one `B`"),
        (lexer(quote! { Bad { ws = [' ']; A = "a" => push x; mode x { B = "b" => pop; C = "b"; } } }), "in mode `x`, tokens `B` and `C` both match `b`"),
        // `lang;`: whose it is, said twice, and of what it is not.
        (grammar(quote! { g { tokens toks; start e; lang; rule e { Id = "id", } } }), "`lang;` is a `lexer!`'s and a `parser!`'s: a `grammar!`'s tokens are a `lexer!`'s"),
        (lexer(quote! { Twice { ws = [' ']; A = "a"; lang; lang; } }), "`lang` is declared twice"),
        (parser(quote! { p { ws = [' ']; A = "a"; lang; lang; start s; rule s { A = "one", } } }), "`lang` is declared twice"),
        (parser(quote! { bytes p { lang; } }), "`lang;` says a language of text: a lexer over bytes has none"),
        (lexer_stayed(quote! { bytes B { A = 0x00; end End; lang; } }).unwrap_or_else(|refused| refused.out).to_string(), "`lang;` says a language of text: a lexer over bytes has none"),
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
}

/// The grammar of Safin's post, which a budgeted check once waved
/// through, is refused with its witness; `:` is `::`, `>` is `==>`,
/// `!` is `!!`.
#[test]
fn the_posts_grammar_is_refused_with_its_witness() {
    let out = grammar(quote! {
        pts {
            start t0;
            rule t0 { t1 = "up", '!' Id ':' t0 '.' t0 = "pi", }
            rule t1 { t2 = "up", t2 '>' t1 = "imp", }
            rule t2 { t3 = "up", }
            rule t3 { t4 = "up", t4 ':' t0 = "ann", '%' Id ':' t0 '.' t3 = "lam", }
            rule t4 { t999 = "up", }
            rule t999 { t1000 = "up", t999 t1000 = "app", }
            rule t1000 { Id = "id", '(' t0 ')' = "par", }
        }
    });
    assert!(out.contains("ambiguous") && out.contains("Id ':' Id '>' Id"), "{out}");
}

/// What is taken: a grammar of no bridge, past LR(1), the post's
/// grammar fixed, a rule called `sep`, a token called `mode`, a rule
/// both skipped and chosen.
#[test]
fn what_is_taken_expands() {
    for out in [
        grammar(quote! { g { tokens lex; start s; rule s { 'x' = "one" } } }),
        grammar(quote! { g { start s; rule s { a 'x' 'y' = "left", b 'x' 'z' = "right", } rule a { 'q' = "q", } rule b { 'q' = "q", } } }),
        grammar(quote! { g { start t3; rule t3 { t1000 = "up", t1000 ':' t3 = "ann", } rule t1000 { Id = "id", } } }),
        grammar(quote! { g { start s; rule s { sep ';' sep = "two", } rule sep { Id = "id", } } }),
        grammar(quote! {
            g { tokens toks; start e; terminal '+' = Plus; skip e; choose e, t; rule e { Id t = "e", } rule t { = "none", '+' Id t = "more", } }
        }),
        lexer(quote! { Small { ws = [' ']; mode = "a"; } }),
    ] {
        assert!(!out.contains("compile_error"), "{out}");
    }
}

/// What a grammar's user names: a function per `skip` and `choose`
/// rule, `steps` and `ast` modules, a spelling per exact terminal,
/// and the one-pass tree only where one token decides.
#[test]
fn what_is_emitted_is_named_by_the_grammar() {
    let out = grammar(quote! {
        g {
            tokens toks; start e; terminal '+' = Plus; terminal '(' = Open; terminal ')' = Close;
            skip atom; choose e, atom; steps; ast; label atom = "an atom";
            rule e { atom t = "e", }
            rule t { = "none", '+' atom t = "more", }
            rule atom { Id = "id", '(' e ')' = "paren", }
        }
    });
    for name in [
        "fn skip_atom ", "fn skip_atom_expected ", "fn choose_e ", "fn choose_e_expected ", "fn choose_e_expected_text ",
        "fn choose_atom ", "pub mod steps", "pub mod ast", "pub mod spelling", "pub fn parse_tokens_by_tape <",
        "pub fn parse_recovering", "pub fn lossless",
    ] {
        assert!(out.contains(name), "{name} in {out}");
    }
    assert!(out.contains("\"an atom\"") && out.contains("toks :: S_Plus"), "{out}");
    // Left recursion is the tables' alone: the fold beside the direct
    // typed reduction walk, and no one-pass descent.
    let out = grammar(quote! { g { tokens toks; start e; terminal '+' = Plus; ast; rule e { e '+' Id = "add", Id = "one", } } });
    assert!(out.contains("pub fn fold < 'i >") && out.contains("parse_tokens_by_tape"), "{out}");
    assert!(out.contains("__parso_reduce_kinds") && out.contains("__parso_parse_tokens_direct"), "{out}");
}

/// The named kind ABI, with modes as without: a const per token in
/// declaration order, the count, the inverse, the lexer, and the
/// spelling of a token that is one literal.
#[test]
fn the_kind_abi_is_emitted() {
    let plain = lexer(quote! { Small { ws = [' ']; A = "a"; B = "bb"; Id = ['c'..='z']+; } });
    let moded = lexer(quote! {
        Nested { ws = [' ']; Word = ['a'..='z']+; Open = "(" => push inner; mode inner { Text = ['a'..='z']+; Close = ")" => pop; } }
    });
    for (out, items) in [
        (&plain, ["K_A", "K_B", "pub const S_A : & str = \"a\" ;", "pub const S_B : & str = \"bb\" ;"]),
        (&moded, ["K_Word", "K_Close", "pub const S_Open : & str = \"(\" ;", "pub const S_Close : & str = \")\" ;"]),
    ] {
        for item in items.iter().chain(&["KIND_COUNT", "kind_index", "pub fn lexer"]) {
            assert!(out.contains(item), "{item}");
        }
        assert!(!out.contains("compile_error") && !out.contains("const S_Id") && !out.contains("const S_Word"));
    }
}

/// The tokens of the `lexer()` fn an expansion emitted — the reference
/// lexer's construction, which a wide class must not blow up: the fn's
/// brace group found and counted, a group one token and its own trees
/// counted within it.
fn lexer_fn_tokens(module: &TokenStream2) -> usize {
    fn count(tokens: TokenStream2) -> usize {
        tokens
            .into_iter()
            .map(|tree| match tree {
                TokenTree::Group(group) => 1 + count(group.stream()),
                _ => 1,
            })
            .sum()
    }
    // The expansion is `pub mod name { … }`: the fn is inside the brace.
    let body = module
        .clone()
        .into_iter()
        .find_map(|tree| match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => Some(group.stream()),
            _ => None,
        })
        .expect("the expansion is a module");
    let trees: Vec<TokenTree> = body.into_iter().collect();
    let at = trees
        .windows(2)
        .position(|w| {
            matches!(&w[0], TokenTree::Ident(id) if id == "fn")
                && matches!(&w[1], TokenTree::Ident(id) if id == "lexer")
        })
        .expect("the expansion has a lexer fn");
    let body = trees[at..]
        .iter()
        .find_map(|tree| match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => Some(group.stream()),
            _ => None,
        })
        .expect("the lexer fn has a body");
    count(body)
}

/// A class of every character past ASCII is one literal in the emitted
/// `lexer()` and not a literal a member: the parent's emission of
/// `['\u{80}'..='\u{10FFFF}']` was about 1.1M char literals, which
/// every compile of the module paid for as tokens.
#[test]
fn a_wide_class_is_one_literal_in_the_emitted_lexer() {
    let parsed = syn::parse2::<LexerInput>(quote! {
        Wide { ws = [' ']; Word = ['\u{80}'..='\u{10FFFF}']; }
    })
    .expect("parses");
    let out = expand_lexer(parsed).expect("expands");
    let tokens = lexer_fn_tokens(&out.module);
    assert!(tokens < 200, "{tokens} tokens in the emitted lexer()");
}

/// A refusal carries what stays of the names: `out` is the errors the
/// entry emits beside them, `stayed` the names alone — what a file
/// says over its own text instead (see `file`).
#[test]
fn a_refusal_carries_what_stays_of_it() {
    let raw = quote! { pub Words { ws = [' ']; Id = ['a'..='z']+ | ; } };
    let Err(refused) = lexer_stayed(raw) else {
        panic!("the broken lexer is not refused");
    };
    let out = refused.out.to_string();
    assert!(out.contains("compile_error") && out.contains("pub mod words"), "{out}");
    let stayed = refused.stayed.to_string();
    assert!(stayed.contains("pub mod words") && stayed.contains("pub enum Words { Id }"), "{stayed}");
    assert!(!stayed.contains("compile_error"), "{stayed}");
}

/// What a parser of text exports, `description!`, and what does not:
/// the callback fed the crate the description is of, its tokens, and
/// what it was given — a `pub` parser's re-export crossing the crate's
/// edge (`#[macro_export]`, the root's name), a private one's within
/// the crate, a refused one's beside the stub, and a parser over bytes
/// nothing at all.
#[test]
fn a_parser_of_text_exports_its_description() {
    let of_text = quote! {
        P {
            ws = [' '];
            Id = ['a'..='z']+;
            start s;
            rule s { Id = "id", }
        }
    };
    let pubbed = parser(quote! { pub #of_text });
    assert!(
        pubbed.contains("macro_rules ! __parso_P_h") && pubbed.contains("# [macro_export]") && pubbed.contains("pub use __parso_P_"),
        "{pubbed}"
    );
    let quiet = parser(of_text.clone());
    assert!(
        quiet.contains("macro_rules ! __parso_P_") && quiet.contains("pub (crate) use __parso_P_") && !quiet.contains("macro_export"),
        "{quiet}"
    );
    // Both feed the callback: the crate, the description, the given.
    for out in [&pubbed, &quiet] {
        let at = out.find("@ included").expect("the fed-back shape");
        assert!(out[at..].starts_with(r#"@ included "parso-macros" { P { ws = "#), "{}", &out[at..]);
        assert!(out.contains(r#"$ ($ given : tt) *"#), "the given passes through: {out}");
    }
    // A refused parser still exports, beside the stub.
    let refused = parser(quote! {
        pub P {
            ws = [' '];
            Id = ['a'..='z']+;
            start s;
            rule s { s s = "two", Id = "id", }
        }
    });
    assert!(refused.contains("compile_error"), "{refused}");
    assert!(refused.contains("macro_rules ! __parso_P_") && refused.contains("pub use __parso_P_"), "{refused}");
    // A parser over bytes exports nothing, and neither does one whose
    // description was not read.
    let bytes = parser(quote! {
        pub bytes B {
            P = 0x61;
            start s;
            rule s { P = "p", }
        }
    });
    assert!(!bytes.contains("compile_error"), "{bytes}");
    assert!(!bytes.contains("macro_rules") && !bytes.contains("as description ;"), "{bytes}");
    let unread = parser(quote! { pub P { ws = [' ']; Id = | ; } });
    assert!(unread.contains("compile_error"), "{unread}");
    assert!(!unread.contains("macro_rules"), "{unread}");
}
