//! The include half at the token level: a `parser!` whose `use` names
//! another parser — here in the same test — resolves it through what
//! the named parser's export feeds back. The first expansion is a
//! fetch round, an invocation of the export's `description!` with a
//! callback of `parser!` itself; what the callback is fed — the
//! description, the crate it is of, and what the fetch was given —
//! read back, the parser expands as one whole, the included rules and
//! tokens under their prefix and the union checked here.

use proc_macro2::{Delimiter, Group, TokenStream as TokenStream2, TokenTree};
use quote::quote;

use crate::parser::parser_tokens;

/// The inner parser, whose description a `use` fetches: a date and a
/// time, its `stamp` the rule the includer names.
const DATE: &str = r#"date {
    ws = [' '];
    let digit = ['0'..='9'];
    Year = digit digit digit digit;
    Two  = digit digit;
    start stamp;
    rule stamp { date:date "T" time:time }
    rule date  { year:Year "-" month:Two "-" day:Two }
    rule time  { hour:Two ":" minute:Two }
}"#;

/// What the export of a parser of this description feeds a callback:
/// the crate it says it is of, and the description's tokens — the
/// printed description, as the export re-quotes it.
fn exported(description: &str) -> (String, TokenStream2) {
    let parser = parso_dsl::text::parser(description).expect("the inner is a description");
    let printed = parso_dsl::print::parser(&parser);
    (String::from("inner"), printed.parse().expect("the printed description is Rust tokens"))
}

/// The fetch round an expansion emits: the path it fetches, the
/// callback it names, and what it is given — the `description!`
/// invocation, the last thing of a first expansion.
fn fetching(expansion: &TokenStream2) -> (TokenStream2, TokenStream2, Group) {
    let trees: Vec<TokenTree> = expansion.clone().into_iter().collect();
    let at = trees
        .iter()
        .zip(trees.iter().skip(1))
        .position(|(word, bang)| matches!((word, bang), (TokenTree::Ident(name), TokenTree::Punct(p)) if name == "description" && p.as_char() == '!'))
        .expect("the expansion fetches through `description!`");
    let path: TokenStream2 = trees[..at].iter().cloned().collect();
    let [TokenTree::Punct(bang), TokenTree::Group(invoked)] = &trees[at + 1..] else { panic!("the invocation is one group: {expansion}") };
    assert!(bang.as_char() == '!');
    let trees: Vec<TokenTree> = invoked.stream().into_iter().collect();
    match &trees[..] {
        [TokenTree::Group(callback), TokenTree::Group(given)] => (path, callback.stream(), given.clone()),
        _ => panic!("the callback and what it is given: {expansion}"),
    }
}

/// One fetch round re-entered: `parser!` invoked with what the export
/// fed the callback — `@included "<crate>" { <tokens> } { … }` — the
/// payload of `fetched`, the given `given`.
fn reentered(fetched: (String, TokenStream2), given: &Group) -> TokenStream2 {
    let (of, tokens) = fetched;
    let tokens = Group::new(Delimiter::Brace, tokens);
    parser_tokens(quote! { @included #of #tokens #given })
}

/// The parser a `use` includes: one round of the fetch for each
/// description the round is given, the given taken from the expansion
/// before it — the first round's from the parser's own expansion, each
/// later one's from the fetch the round before it emitted, which is
/// given everything fetched so far.
fn included(outer: TokenStream2, inner: &str, more: &[&str]) -> (TokenStream2, TokenStream2) {
    let round = parser_tokens(outer);
    let (_, callback, given) = fetching(&round);
    // The callback is `parser!` where this crate has it, the export
    // feeding what it fetched back into the macro.
    assert!(callback.to_string().ends_with("parser !"), "the callback is `parser!`: {callback}");
    let mut out = reentered(exported(inner), &given);
    for each in more {
        // The round before fetched nothing yet of the next: its
        // expansion is the next fetch, which is given everything
        // fetched so far.
        let (next, _, given) = fetching(&out);
        assert!(!next.is_empty(), "the next round fetches a path: {out}");
        out = reentered(exported(each), &given);
    }
    (round, out)
}

#[test]
fn a_use_fetches_what_the_named_parser_exports() {
    let outer = quote! {
        pub conf {
            use inner::date as d;
            ws = [' '];
            Key = ['a'..='z' '_']+;
            start entry;
            rule entry { key:Key "=" on:d_date }
        }
    };
    let (round, whole) = included(outer, DATE, &[]);
    // The first expansion is the fetch round alone: the `use` names
    // `inner::date`, and nothing of the parser is expanded yet.
    let round = round.to_string();
    assert!(round.contains("inner :: date :: description !"), "{round}");
    assert!(!round.contains("mod conf"), "{round}");
    // What the callback was fed: the whole parser, the included rules
    // under `d_`, its tokens `D`-prefixed, the export of its own.
    let whole = whole.to_string();
    assert!(whole.contains("mod conf") && whole.contains("d_date") && whole.contains("DYear"), "{whole}");
    assert!(!whole.contains("compile_error"), "{whole}");
    assert!(whole.contains("macro_rules ! __parso_conf_h"), "the includer exports its whole: {whole}");
}

#[test]
fn a_refusal_of_the_union_is_at_the_use_and_names_its_line() {
    let outer = quote! {
        pub conf {
            use inner::date as d;
            ws = [' '];
            Int = ['0'..='9']+;
            start entry;
            rule entry { key:Int "=" on:d_date }
        }
    };
    let (_, whole) = included(outer, DATE, &[]);
    let whole = whole.to_string();
    // The union is refused as one parser is, the tokens of the two
    // both matching some text — said at the `use`, drawn over the
    // includer, with a note of the line of the token in the parser
    // included.
    assert!(whole.contains("compile_error"), "{whole}");
    assert!(
        whole.contains(r#"tokens `Int` and `DYear` both match `0000`, and no order decides between tokens"#),
        "{whole}"
    );
    assert!(whole.contains(r#"note: in `d`: `Year = digit digit digit digit;`"#), "{whole}");
    // A refused includer still exports: the description of the union
    // beside the names that stay of it.
    assert!(whole.contains("macro_rules ! __parso_conf_h"), "{whole}");
}

#[test]
fn an_ambiguous_union_is_refused_as_one_parser_is() {
    // Two productions of the union parse one sentence: the inner's
    // rule under `d_` and the includer's own of the inner's tokens.
    let outer = quote! {
        pub conf {
            use inner::date as d;
            ws = [' '];
            Key = ['a'..='z']+;
            Semi = ";";
            start value;
            rule value {
                key:Key "=" on:d_date semi:Semi = "stamp",
                Key "=" DYear "-" DTwo "-" DTwo Semi = "raw",
            }
        }
    };
    let (_, whole) = included(outer, DATE, &[]);
    let whole = whole.to_string();
    assert!(whole.contains("compile_error"), "{whole}");
    assert!(
        whole.contains("the grammar is ambiguous: `Key '=' DYear '-' DTwo '-' DTwo ';'` parses to two or more trees"),
        "{whole}"
    );
}

#[test]
fn two_uses_are_fetched_one_round_each() {
    // Two parsers included, a round for each: the first fetches the
    // one the first `use` names, the second the other, given what the
    // first fetched, and the third round is the whole of the three.
    let tag = r#"tag {
        ws = [' '];
        Name = ['g'..='m']+;
        start tag;
        rule tag { name:Name }
    }"#;
    let outer = quote! {
        pub conf {
            use inner::date as d;
            use inner::tag as n;
            ws = [' '];
            start entry;
            rule entry { on:d_date "and" count:n_tag }
        }
    };
    let (round, whole) = included(outer, DATE, &[tag]);
    let round = round.to_string();
    assert!(round.contains("inner :: date :: description !"), "{round}");
    assert!(!round.contains("inner :: tag :: description !"), "{round}");
    let whole = whole.to_string();
    assert!(whole.contains("mod conf") && whole.contains("d_date") && whole.contains("n_tag"), "{whole}");
    assert!(whole.contains("DYear") && whole.contains("NName"), "{whole}");
    assert!(!whole.contains("compile_error"), "{whole}");
}

#[test]
fn a_mode_takes_the_included_tokens() {
    // A `use` that names a mode: the included tokens join it, the
    // whole read as one parser and expanded as the moded lexer it is.
    let outer = quote! {
        pub tpl {
            use inner::date as d in inside;
            ws = [' '];
            Open = "<" => push inside;
            mode inside { ws = [' ']; Close = ">" => pop; }
            start tpl;
            rule tpl { Open on:d_stamp Close }
        }
    };
    let (round, whole) = included(outer, DATE, &[]);
    let round = round.to_string();
    assert!(round.contains("inner :: date :: description !"), "{round}");
    let whole = whole.to_string();
    assert!(whole.contains("mod tpl") && whole.contains("d_stamp"), "{whole}");
    // The tokens of the inner are of the mode, and the mode's own are
    // the outer's.
    assert!(whole.contains("DYear") && whole.contains("DT") && whole.contains("Close"), "{whole}");
    assert!(!whole.contains("compile_error"), "{whole}");
}
