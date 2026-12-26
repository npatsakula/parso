use crate::lexer::{expand_lexer, LexerInput};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

fn expand(src: TokenStream2) -> String {
    let out = expand_lexer(syn::parse2::<LexerInput>(src).expect("parses")).expect("expands");
    out.module.to_string()
}

/// `let` names a part of a token: what says the name is what wrote the
/// part out, in the top level and in a mode, and the name is no token.
#[test]
fn a_named_part_is_what_it_names() {
    let named = expand(quote! {
        T {
            let digit = ['0'..='9'];
            let hex = digit | ['a'..='f'];
            ws = [' '];
            Num = digit+ ('.' digit+)?;
            Open = '<' => push tag;
            mode tag { ws = [' ']; Code = '#' hex hex; Close = '>' => pop; }
        }
    });
    let written = expand(quote! {
        T {
            ws = [' '];
            Num = ['0'..='9']+ ('.' ['0'..='9']+)?;
            Open = '<' => push tag;
            mode tag { ws = [' ']; Code = '#' (['0'..='9'] | ['a'..='f']) (['0'..='9'] | ['a'..='f']); Close = '>' => pop; }
        }
    });
    // All but `DSL`, which says what was written: the names.
    let item = |out: &str| out[out.find("pub const DSL").unwrap()..].split_once(" ; ").map(|(dsl, rest)| (dsl.to_string(), rest.to_string())).unwrap();
    let ((named_dsl, named), (written_dsl, written)) = (item(&named), item(&written));
    assert_eq!(named, written);
    assert!(named_dsl.contains("let hex = digit | ['a'..='f'];") && !written_dsl.contains("let "), "{named_dsl}");
    assert!(!named.contains("compile_error") && !named.contains("K_digit"), "{named}");
    let refused = |src: TokenStream2| syn::parse2::<LexerInput>(src).err().expect("refused").to_string();
    assert_eq!(
        refused(quote! { T { ws = [' ']; Num = digit+; let digit = ['0'..='9']; } }),
        "nothing is named `digit`: say `let digit = …;` on a line before this one"
    );
    assert_eq!(
        refused(quote! { T { let d = ['0'..='9']; let d = ['1'..='9']; ws = [' ']; Num = d+; } }),
        "`d` is named twice"
    );
}

/// A mode whose tokens start alike, two with the same digits, is
/// code as any is, a function of its own, and nothing of the lexer
/// is a table of an automaton's rows.
#[test]
fn a_mode_of_tokens_that_start_alike_is_code() {
    let out = expand(quote! {
        T {
            ws = [' '];
            Eq = '=' => push value;
            Key = ['a'..='z']+;
            mode value {
                ws = [' '];
                Int = ['0'..='9']+ => pop;
                Date = ['0'..='9'] ['0'..='9'] '-' ['0'..='9'] ['0'..='9'] => pop;
            }
        }
    });
    assert!(!out.contains("compile_error"), "{out}");
    assert!(out.contains("pub fn structural_open") && out.contains("fn __mode_1"), "{out}");
    assert!(!out.contains("__PARSO_M_T") && !out.contains("IR . resume"), "{out}");
}

/// A string's body is searched for where the state is come to: come
/// back to after an escape, the byte there is asked first, and come
/// to first it is not.
#[test]
fn an_escape_asks_the_next_byte_itself() {
    let out = expand(quote! {
        T { ws = [' ' '\n']; Str = '"' ([^'"' '\\'] | '\\' ['"' '\\' 'n'])* '"'; Comma = ','; Open = '['; }
    });
    // In the batch scan and in the pull core, each.
    assert_eq!(out.matches("find_any_of").count(), 4, "{out}");
    assert_eq!(out.matches("if ! (i < bytes . len () && :: core :: matches ! (bytes [i] , 34u8 | 92u8))").count(), 2, "{out}");
}

fn numbers(attr: TokenStream2) -> String {
    expand(quote! {
        #attr
        pub Numbers {
            ws = [' '];
            Num = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)?;
            Str = '"' [^'"' '\\']* '"';
            Comma = ',';
            Colon = ':';
            Semi = ';';
        }
    })
}

/// Digits a token starts with are a byte a step and those further
/// in are words; a search reads two words before it asks the
/// machine; final states of three kinds are one arm and a table.
#[test]
fn the_default_is_what_the_printer_decides() {
    let e = numbers(quote! {});
    assert_eq!(e.matches("range_run_end :: < 4 >").count(), 2, "words past the dot only, in each scan: {e}");
    assert!(e.contains("find_any_of :: < 2usize >"));
    assert!(e.contains("__T0 [__b as usize]"), "{e}");
    assert!(!e.contains("IR . resume"), "{e}");
}

/// A budget of states forced leaves the rest to the IR's tables.
#[test]
fn a_forced_budget_reaches_the_emission() {
    let e = numbers(quote! { #[plan(states = 2)] });
    assert!(e.contains("IR . resume (0"), "{e}");
    assert!(!e.contains("range_run_end"), "{e}");
    let moded = expand(quote! {
        #[plan(states = 1)]
        pub Moded { ws = [' ']; Open = "{" => push inner; mode inner { Word = ['a'..='z']+; Close = "}" => pop; } }
    });
    assert!(moded.contains("IR . resume (1usize"), "{moded}");
}

/// States come into at two places of a knot, which no nesting of
/// blocks and loops lays out, are a `match` of the place gone
/// round, and a start that is come back to is a loop's head; both
/// are code, nothing left to the tables.
#[test]
fn a_knot_is_a_match_gone_round() {
    let e = expand(quote! { T { ws = [' ']; Pairs = 'x'? ('x' 'y')* 'z'; Dot = '.'; } });
    assert!(e.contains("match __place {") && e.contains("continue '__k"), "{e}");
    assert!(!e.contains("IR . resume"), "{e}");
    let e = expand(quote! { T { ws = [' ']; Round = ('p' 'q')* 'r'; } });
    assert!(e.contains("continue '__l1 ;") && !e.contains("IR . resume"), "{e}");
}

#[test]
fn refusals_name_the_problem() {
    for (attr, want) in [
        (quote! { #[plan(nonsense = 1)] }, "has one key"),
        (quote! { #[plan(states = many)] }, "expected integer literal"),
        (quote! { #[other(states = 1)] }, "the only attribute here"),
    ] {
        let parsed = syn::parse2::<LexerInput>(quote! {
            #attr
            pub Numbers {
                ws = [' '];
                Num = '-'? ['1'..='9'] ['0'..='9']*;
                Comma = ',';
                Colon = ':';
            }
        });
        let msg = match parsed {
            Ok(p) => match expand_lexer(p) {
                Ok(out) => out.module.to_string(),
                Err(refused) => refused.out.to_string(),
            },
            Err(e) => e.to_string(),
        };
        assert!(msg.contains(want), "{want}: {msg}");
    }
}
