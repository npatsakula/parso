//! A lexer read from text: what it lowers to, what it is refused for and
//! where.

use parso_dsl::lexer::{Built, Lexer};
use parso_dsl::text;
use parso_dsl::At;

/// Where `needle` first stands in `src`.
fn place(src: &str, needle: &str) -> u32 {
    src.find(needle).unwrap() as u32
}

fn read(src: &str) -> Lexer {
    text::lexer(src).unwrap()
}

/// What a lexer is refused for, read, lowered or built, and the text from
/// where it says so.
fn said(src: &str) -> (String, String) {
    let e = text::lexer(src).and_then(|lexer| lexer.lower()).and_then(|lowered| lowered.build().map(|_| ())).unwrap_err();
    (src[e.at.at as usize..].to_string(), e.message)
}

/// Two descriptions that say the same are equal wherever they say it.
#[test]
fn a_position_is_no_part_of_what_is_said() {
    let a = read("T { ws = [' ']; Id = ['a'..='z']+; }");
    assert_eq!(a, read("T {   ws = [' '];\n    Id = ['a'..='z']+; }"));
    assert_ne!(a, read("T { ws = [' ']; Name = ['a'..='z']+; }"));
}

/// A name stands for what its `let` said, at the place the name is
/// used; and the lexer built of it reads what the written-out one does.
#[test]
fn a_name_is_what_it_was_given() {
    let src = "T { ws = [' ']; let word = ['a'..='z']+; Id = word; }";
    let lowered = read(src).lower().unwrap();
    assert!(src[lowered.modes[0].tokens[0].expr.pos.at as usize..].starts_with("word; }"));
    assert_eq!(lowered, read("T { ws = [' ']; Id = ['a'..='z']+; }").lower().unwrap());
    let Built::Plain(plain) = lowered.build().unwrap() else { panic!("a lexer of no modes") };
    assert_eq!(plain.ws_chars, vec![' ']);
    assert_eq!(plain.checked.lex("ab  c".chars()).map(|tokens| tokens.len()), Ok(2));
}

/// A name is known from its line on: not before it, not in its own
/// `let`, and once.
#[test]
fn a_name_is_known_from_its_line_on() {
    let (at, message) = said("T { ws = [' ']; Id = word; let word = ['a'..='z']+; }");
    assert!(at.starts_with("word; let"));
    assert_eq!(message, "nothing is named `word`: say `let word = …;` on a line before this one");
    assert!(said("T { ws = [' ']; let word = word; Id = ['a'..='z']+; }").0.starts_with("word; Id"));
    let (at, message) = said("T { ws = [' ']; let word = ['a'..='z']+; let word = ['a'..='z']+; Id = word; }");
    assert!(at.starts_with("word = ['a'..='z']+; Id"), "{at}");
    assert_eq!(message, "`word` is named twice");
}

/// `keywords;` takes a token that is one piece of text out of each
/// other token of its mode that matches it, and out of no other.
#[test]
fn keywords_are_taken_out_of_the_tokens_that_match_them() {
    let tokens = r#"Let = "let"; Id = ['a'..='z']+; Plus = '+';"#;
    assert!(said(&format!("T {{ ws = [' ']; {tokens} }}")).1.contains("both match `let`"));
    let lowered = read(&format!("T {{ ws = [' ']; keywords; {tokens} }}")).lower().unwrap();
    let written = read(r#"T { ws = [' ']; Let = "let"; Id = ['a'..='z']+ - "let"; Plus = '+'; }"#).lower().unwrap();
    assert_eq!(lowered.modes[0].tokens, written.modes[0].tokens);
    let Built::Plain(plain) = lowered.build().unwrap() else { panic!("a lexer of no modes") };
    assert!(plain.checked.regexes()[1].matches("lets".chars()) && !plain.checked.regexes()[1].matches("let".chars()));
}

/// A refusal is under the later of the two tokens it is about, by their
/// names, and marks the earlier too, where it is declared.
#[test]
fn a_refusal_names_its_tokens_and_stands_at_the_later() {
    let src = r#"T { ws = [' ']; Let = "let"; Id = ['a'..='z']+; }"#;
    let e = read(src).lower().unwrap().build().map(|_| ()).unwrap_err();
    assert!(src[e.at.at as usize..].starts_with("Id = "), "{}", e.at.at);
    assert_eq!(e.labels.len(), 1, "{e}");
    assert!(src[e.labels[0].0.at as usize..].starts_with("Let = "), "{e}");
    assert_eq!(e.labels[0].1, "`Let` matches `let` too");
    let (at, message) = said(src);
    assert!(at.starts_with("Id = "), "{at}");
    assert!(message.starts_with("the lexer fails construction: tokens `Let` and `Id` both match `let`"), "{message}");
    // In a mode, by the mode's name and the tokens' — before, by numbers
    // counted across the modes, at the lexer's name.
    let (at, message) = said(r#"T { ws = [' ']; Open = "{" => push inner; mode inner { ws = [' ']; Word = ['a'..='z']+; Kw = "if"; Close = "}" => pop; } }"#);
    assert!(at.starts_with("Kw = "), "{at}");
    assert!(message.contains("in mode `inner`, tokens `Word` and `Kw` both match `if`"), "{message}");
    // A token that reads nothing, by its name and where it is.
    let (at, message) = said(r#"T { ws = [' ']; Id = ['a'..='z']+; Pad = '-'*; }"#);
    assert!(at.starts_with("Pad = "), "{at}");
    assert!(message.contains("token `Pad` matches the empty text"), "{message}");
    // The text a token printed and whitespace become, read as another;
    // the earlier token marked too.
    let e = read(r#"T { ws = [' ']; A = "a"; Ab = "a b"; }"#).lower().unwrap().build().map(|_| ()).unwrap_err();
    assert!(e.message.ends_with(": `a b` is read as one `Ab`"), "{e}");
    assert_eq!(e.labels, [((At { at: place(r#"T { ws = [' ']; A = "a""#, "A ="), source: 0 }).into(), "`A` with whitespace after it begins `Ab`".to_string())]);
    // Across a transition: the separator is the mode entered after the
    // shorter token's, not the longer token's own, and the text both
    // would read as is shown of it.
    let (at, message) = said(r#"T { ws = ['\t']; A = "a" => push n; B = "a c"; mode n { ws = [' ']; C = "c"; } }"#);
    assert!(at.starts_with("B = "), "{at}");
    assert_eq!(message, "the lexer fails construction: token `A` with whitespace after it can be read as the start of token `B`: `a c` is read as one `B`");
    let (at, message) = said(r#"T { ws = "  "; Id = ['a'..='z']+; }"#);
    assert!(at.starts_with(r#""  ";"#), "{at}");
    assert_eq!(message, "`ws` must be a plain character set (literals, classes, `|`)");
}

/// Modes: a token goes to a mode by its name, `main` being the top
/// level; what is refused is refused where it was said.
#[test]
fn modes_are_named_and_checked() {
    let string = r#"mode string { Chars = [^'"']+; End = '"' => pop; }"#;
    let lowered = read(&format!(r#"T {{ ws = [' ']; Quote = '"' => push string; Id = ['a'..='z']+; {string} }}"#)).lower().unwrap();
    assert_eq!(lowered.modes.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["main", "string"]);
    let Built::Moded(built) = lowered.build().unwrap() else { panic!("a lexer of modes") };
    assert_eq!(built.seps, [Some(' '), None]);
    use parso_core::modes::Transition;
    assert_eq!(built.mode_transitions, [vec![Transition::Push(1), Transition::Stay], vec![Transition::Stay, Transition::Pop]]);

    let (at, message) = said(&format!(r#"T {{ ws = [' ']; Quote = '"' => push text; Id = ['a'..='z']+; {string} }}"#));
    assert_eq!((&at[..4], message.as_str()), ("text", "no mode is named `text`"));
    let (at, message) = said(&format!(r#"T {{ ws = [' ']; Quote = '"' => push string; {string} mode string {{ }} }}"#));
    assert_eq!((&at[..10], message.as_str()), ("string { }", "mode `string` is declared twice (`main` is the top level)"));
    let (at, message) = said(&format!(r#"T {{ ws = [' ']; Quote = '"' => push string; Id = ['a'..='z']+; mode string {{ Id = 'x'; End = '"' => pop; }} }}"#));
    assert_eq!(
        (&at[..9], message.as_str()),
        ("Id = 'x';", "token `Id` in mode `string` does not match `Id` in mode `main`: tokens shared across modes must match the same language")
    );
    let (at, message) = said(r#"T { ws = [' ']; Id = ['a'..='z']+; Id = 'x'; }"#);
    assert_eq!((&at[..9], message.as_str()), ("Id = 'x';", "duplicate token name in mode `main`"));
}

#[test]
fn any_and_bounded_repetitions_match_print_and_refuse() {
    use parso_dsl::print;

    let src = r#"T {
        ws = [' '];
        let hex = ['0'..='9' 'a'..='f' 'A'..='F'];
        Code = "0x" hex{4};
        Word = ['a'..='z']{2..=4};
        Tag = '#' ['A'..='Z']{1..3};
        Char = '\'' any '\'';
    }"#;
    let lexer = read(src);
    let printed = print::lexer(&lexer);
    assert_eq!(text::lexer(&printed).unwrap(), lexer, "round-trip:\n{printed}");
    assert_eq!(print::lexer(&text::lexer(&printed).unwrap()), printed);

    let Built::Plain(plain) = lexer.lower().unwrap().build().unwrap() else {
        panic!("expected plain lexer");
    };
    let lex_kinds = |input: &str| plain.checked.lex(input.chars()).map(|ts| ts.into_iter().map(|(kind, _)| kind).collect::<Vec<_>>());
    assert_eq!(lex_kinds("0x1a2B"), Ok(vec![0]));
    assert!(lex_kinds("0x123").is_err());
    assert_eq!(lex_kinds("ab abc abcd"), Ok(vec![1, 1, 1]));
    assert!(lex_kinds("abcde").is_err());
    assert_eq!(lex_kinds("#A #AB"), Ok(vec![2, 2]));
    assert!(lex_kinds("#ABC").is_err());
    assert_eq!(lex_kinds("'x' 'λ' '😀'"), Ok(vec![3, 3, 3]));
    assert!(lex_kinds("''").is_err());

    for bad in [
        r#"T { ws = [' ']; A = 'a'{2..}; }"#,
        r#"T { ws = [' ']; A = 'a'{..}; }"#,
        r#"T { ws = [' ']; A = 'a'{4..=2}; }"#,
        r#"T { ws = [' ']; A = 'a'{3..3}; }"#,
        r#"T { ws = [' ']; A = 'a'{10000}; }"#,
        r#"T { ws = [' ']; any = 'a'; }"#,
        r#"T { ws = [' ']; let any = 'a'; A = 'a'; }"#,
    ] {
        assert!(text::lexer(bad).and_then(|l| l.lower()).is_err(), "expected refusal for: {bad}");
    }
}
