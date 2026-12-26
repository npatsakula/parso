//! The reversible lexer's acceptance suite: a port of the doctests in
//! `Lex.hs` (lines 122–274), case for case.

use parso::lex::{LexCtorError, Lexed, Lexer};
use parso::re::Re;

fn sym(c: char) -> Re<char> {
    Re::sym(c)
}

fn string(s: &str) -> Re<char> {
    Re::string(s.chars())
}

/// Helper building a lexer over chars with `ws_out = ' '`, `ws = " "`.
fn space_lexer(regexes: Vec<Re<char>>) -> Result<Lexer<char>, LexCtorError> {
    Lexer::new(' ', sym(' '), regexes)
}

/// `s.chars().collect()`, for comparing against lexed token text.
fn cs(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn toks(pairs: &[(usize, &str)]) -> Vec<Lexed<char>> {
    pairs.iter().map(|(i, s)| (*i, cs(s))).collect()
}

fn lex_ok(lexer: &Lexer<char>, input: &str) -> Vec<Lexed<char>> {
    lexer.lex(input.chars()).expect("lexing should succeed")
}

fn print_ok(lexer: &Lexer<char>, tokens: &[Lexed<char>]) -> Vec<char> {
    lexer.print(tokens).expect("printing should succeed")
}

// ---------------------------------------------------------------------
// Basic tests (Lex.hs 122–129)

#[test]
fn basic() {
    let lexer = space_lexer(vec![string("a")]).unwrap();
    assert_eq!(lex_ok(&lexer, ""), toks(&[]));
    assert_eq!(lex_ok(&lexer, " "), toks(&[]));
    assert_eq!(lex_ok(&lexer, "a"), toks(&[(0, "a")]));
    // Haskell only says Nothing; we also report the offset.
    assert_eq!(
        lexer.lex("\n".chars()),
        Err(parso::lex::LexError { offset: 0 })
    );
    assert_eq!(lex_ok(&lexer, "    a    "), toks(&[(0, "a")]));
    assert_eq!(
        lexer.lex("  a  x".chars()),
        Err(parso::lex::LexError { offset: 5 })
    );
}

// ---------------------------------------------------------------------
// LexCtorNullable (Lex.hs 131–138)

#[test]
fn nullable_rejected() {
    let err = space_lexer(vec![sym('a').star()]).unwrap_err();
    assert_eq!(err, LexCtorError::Nullable);

    // r+ = r·r* is fine.
    let lexer = space_lexer(vec![sym('a').plus()]).unwrap();
    assert_eq!(lex_ok(&lexer, "aa"), toks(&[(0, "aa")]));
    assert_eq!(lex_ok(&lexer, "aaa"), toks(&[(0, "aaa")]));
}

// ---------------------------------------------------------------------
// LexCtorIntersect (Lex.hs 140–152)

#[test]
fn intersect_rejected() {
    let err = space_lexer(vec![sym('a').concat(Re::any()), Re::any().concat(sym('b'))]).unwrap_err();
    assert_eq!(err, LexCtorError::OverlappingTokens(0, 1));

    let lexer = space_lexer(vec![sym('a').concat(Re::any()), sym('b').concat(Re::any())]).unwrap();
    assert_eq!(lex_ok(&lexer, "aobo"), toks(&[(0, "ao"), (1, "bo")]));
}

#[test]
fn longest_match_with_disjoint_tokens() {
    // Both orders: "<<" wins by maximal munch, uniqueness guaranteed.
    let l1 = space_lexer(vec![string("<"), string("<<")]).unwrap();
    assert_eq!(lex_ok(&l1, "<<"), toks(&[(1, "<<")]));
    assert_eq!(lex_ok(&l1, "< <"), toks(&[(0, "<"), (0, "<")]));
    let l2 = space_lexer(vec![string("<<"), string("<")]).unwrap();
    assert_eq!(lex_ok(&l2, "<<"), toks(&[(0, "<<")]));
    assert_eq!(lex_ok(&l2, "< <"), toks(&[(1, "<"), (1, "<")]));
}

// ---------------------------------------------------------------------
// LexCtorMatchesWS (Lex.hs 154–169)

#[test]
fn matches_ws_rejected() {
    let err = space_lexer(vec![string(" a")]).unwrap_err();
    assert_eq!(err, LexCtorError::TokenWhitespaceOverlap(0));

    // Token ending with whitespace is fine.
    let lexer = space_lexer(vec![string("a ")]).unwrap();
    assert_eq!(lex_ok(&lexer, " a  "), toks(&[(0, "a ")]));
    assert_eq!(print_ok(&lexer, &toks(&[(0, "a ")])), cs("a "));

    let err = Lexer::new(' ', string(" a"), vec![string(" b")]).unwrap_err();
    assert_eq!(err, LexCtorError::WhitespaceIsNotSeparator);

    let err = Lexer::new(
        ' ',
        string(" a").union(sym(' ')),
        vec![string(" b")],
    )
    .unwrap_err();
    assert_eq!(err, LexCtorError::TokenWhitespaceOverlap(0));

    let err = Lexer::new(' ', string(" "), vec![string(" b")]).unwrap_err();
    assert_eq!(err, LexCtorError::TokenWhitespaceOverlap(0));
}

// ---------------------------------------------------------------------
// LexCtorAnotherWSProblem (Lex.hs 171–181)

#[test]
fn adjacent_tokens_conflict() {
    let err = space_lexer(vec![string("a"), string("a a")]).unwrap_err();
    assert_eq!(err, LexCtorError::AdjacentTokensConflict(0, 1));

    // Quoted tokens avoid the conflict (Lex.hs only deepseqs this one).
    let lexer = space_lexer(vec![
        string("a"),
        string("'a a'"),
        string("'a'"),
    ])
    .unwrap();
    assert_eq!(lex_ok(&lexer, "a"), toks(&[(0, "a")]));

    // A comment-containing whitespace is fine (Lex.hs 179–181).
    let comment_ws = sym(' ')
        .union(sym('\n'))
        .union(string("--").concat(sym('a').star()).concat(sym('\n')));
    let lexer = Lexer::new(' ', comment_ws, vec![string("+"), string("+--")]).unwrap();
    assert_eq!(lex_ok(&lexer, "+--\n"), toks(&[(1, "+--")]));
    assert_eq!(lex_ok(&lexer, "+ --\n"), toks(&[(0, "+")]));
}

// ---------------------------------------------------------------------
// LexCtorWSTooLong (Lex.hs 183–187, 241–254)

#[test]
fn ws_too_long_rejected() {
    let err = Lexer::new(
        ' ',
        sym(' ').union(string(" a")),
        vec![string("a")],
    )
    .unwrap_err();
    assert_eq!(err, LexCtorError::WhitespaceTooLong);

    // " "·" "* (one-or-more spaces) is *not* nullable, so checks 1–5 pass
    // and WSTooLong fires: after a separator, ws can keep eating spaces
    // that belong to the next printed separator (Lex.hs 252).
    let err = Lexer::new(' ', sym(' ').concat(sym(' ').star()), vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::WhitespaceTooLong);
}

// ---------------------------------------------------------------------
// Multiple token kinds, print validation (Lex.hs 190–207)

#[test]
fn multiple_kinds_and_print_validation() {
    let lexer = space_lexer(vec![
        sym('a').concat(sym('a').star()),
        sym('0').concat(sym('0').star()),
        sym('('),
    ])
    .unwrap();
    assert_eq!(lex_ok(&lexer, ""), toks(&[]));
    assert_eq!(lex_ok(&lexer, "   "), toks(&[]));
    assert_eq!(lex_ok(&lexer, "    a    "), toks(&[(0, "a")]));
    assert_eq!(lex_ok(&lexer, "00"), toks(&[(1, "00")]));
    assert_eq!(lex_ok(&lexer, "a 00"), toks(&[(0, "a"), (1, "00")]));
    // Printing canonicalizes: "a00" prints to "a 00".
    assert_eq!(lex_ok(&lexer, "a00"), toks(&[(0, "a"), (1, "00")]));

    // print rejects out-of-range and non-matching tokens.
    assert_eq!(lexer.print(&toks(&[(0, "a")])), Some(cs("a")));
    assert_eq!(lexer.print(&[(!0usize, cs("0"))]), None);
    assert_eq!(lexer.print(&[(10, cs("0"))]), None);
    assert_eq!(lexer.print(&[(1, cs("a"))]), None);

    // Round trip of a two-token stream.
    let ts = toks(&[(0, "a"), (1, "00")]);
    assert_eq!(print_ok(&lexer, &ts), cs("a 00"));
    assert_eq!(lex_ok(&lexer, "a 00"), ts);
}

// ---------------------------------------------------------------------
// "/*" (Lex.hs 209–217)

#[test]
fn slash_star() {
    let l = space_lexer(vec![string("/"), string("*"), string("/*")]).unwrap();
    assert_eq!(lex_ok(&l, "/*"), toks(&[(2, "/*")]));
    assert_eq!(lex_ok(&l, "/ *"), toks(&[(0, "/"), (1, "*")]));

    let block = string("/*")
        .concat(string("a").star())
        .concat(string("*/"));
    let l = space_lexer(vec![string("/"), string("*"), block]).unwrap();
    assert_eq!(lex_ok(&l, "/ *"), toks(&[(0, "/"), (1, "*")]));
    // The block regex needs a closing "*/", so "/*" lexes as "/" "*".
    assert_eq!(lex_ok(&l, "/*"), toks(&[(0, "/"), (1, "*")]));
    assert_eq!(lex_ok(&l, "/*aaa*/"), toks(&[(2, "/*aaa*/")]));
}

// ---------------------------------------------------------------------
// Degenerate whitespace (Lex.hs 219–231, 241–246)

#[test]
fn degenerate_whitespace() {
    let err = Lexer::new(' ', Re::Empty, vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::WhitespaceIsNotSeparator);

    let err = Lexer::new(' ', Re::Eps, vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::Nullable);

    let err = Lexer::new(' ', Re::Eps.union(sym(' ')), vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::Nullable);

    let err = Lexer::new(' ', sym('a').union(sym('b')), vec![string("x")]).unwrap_err();
    assert_eq!(err, LexCtorError::WhitespaceIsNotSeparator);

    let err = Lexer::new(' ', string(""), vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::Nullable);

    let err = Lexer::new(' ', string(" ").star(), vec![string("a")]).unwrap_err();
    assert_eq!(err, LexCtorError::Nullable);
}

// ---------------------------------------------------------------------
// Non-space separator (Lex.hs 232–240)

#[test]
fn non_space_separator() {
    let lexer = Lexer::new('a', sym('a').union(sym('b')), vec![string("x")]).unwrap();
    assert_eq!(lex_ok(&lexer, ""), toks(&[]));
    assert_eq!(lex_ok(&lexer, "a"), toks(&[]));
    assert_eq!(lex_ok(&lexer, "b"), toks(&[]));
    assert_eq!(
        lexer.lex("c".chars()),
        Err(parso::lex::LexError { offset: 0 })
    );
    assert_eq!(lex_ok(&lexer, "aa"), toks(&[]));
    assert_eq!(lex_ok(&lexer, "ab"), toks(&[]));
    assert_eq!(lex_ok(&lexer, "axaxa"), toks(&[(0, "x"), (0, "x")]));
    assert_eq!(
        print_ok(&lexer, &toks(&[(0, "x"), (0, "x")])),
        cs("xax")
    );
}

// ---------------------------------------------------------------------
// Comment whitespace (Lex.hs 247–251)

#[test]
fn comment_whitespace() {
    let block = string("/*")
        .concat(sym('a').star())
        .concat(string("*/"));
    let lexer = Lexer::new(' ', block.union(sym(' ')), vec![string("a")]).unwrap();
    // Unterminated comment: no token, no ws match that helps — stuck at 0.
    assert_eq!(
        lexer.lex("/*aa".chars()),
        Err(parso::lex::LexError { offset: 0 })
    );
    assert_eq!(lex_ok(&lexer, "/*aa*/"), toks(&[]));
    assert_eq!(lex_ok(&lexer, "a/*a*/a"), toks(&[(0, "a"), (0, "a")]));
    assert_eq!(
        print_ok(&lexer, &toks(&[(0, "a"), (0, "a")])),
        cs("a a")
    );
}

// ---------------------------------------------------------------------
// Keywords (Lex.hs 260–274)

#[test]
fn keywords() {
    let letters = Re::union_all(('a'..='z').map(Re::sym));
    let ident = letters.clone().plus().inter(string("if").complement());
    let lexer = space_lexer(vec![ident, string("if")]).unwrap();
    assert_eq!(lex_ok(&lexer, "a"), toks(&[(0, "a")]));
    assert_eq!(lex_ok(&lexer, "if"), toks(&[(1, "if")]));
    // "ifa" is a valid identifier and beats "if" by maximal munch.
    assert_eq!(lex_ok(&lexer, "ifa"), toks(&[(0, "ifa")]));
    assert_eq!(lex_ok(&lexer, "ifif"), toks(&[(0, "ifif")]));
    assert_eq!(lex_ok(&lexer, "if if"), toks(&[(1, "if"), (1, "if")]));
    // "if" is not in the identifier language (it was subtracted).
    assert_eq!(lexer.print(&toks(&[(0, "if")])), None);
    assert_eq!(lexer.print(&toks(&[(0, "a")])), Some(cs("a")));
}

// ---------------------------------------------------------------------
// Streaming: lex_iter must not require the whole input up front.

#[test]
fn lexing_is_incremental() {
    use std::cell::Cell;
    use std::rc::Rc;

    let pulled = Rc::new(Cell::new(0usize));
    let tick = pulled.clone();
    let input = "ab ab".chars().inspect(move |_| tick.set(tick.get() + 1));

    let lexer = space_lexer(vec![string("ab")]).unwrap();
    let mut it = lexer.lex_iter(input);
    let first = it.next().unwrap().unwrap();
    assert_eq!(first, (0, cs("ab")));
    // After the first token only its own text plus the whitespace
    // lookahead has been pulled — not the rest of the input.
    assert!(pulled.get() <= 4, "pulled {} symbols after first token", pulled.get());
    let second = it.next().unwrap().unwrap();
    assert_eq!(second, (0, cs("ab")));
    assert!(it.next().is_none());
}

// ---------------------------------------------------------------------
// Span lexing and engine parity

#[test]
fn spans_match_text_lexing() {
    let lexer = space_lexer(vec![sym('a').plus(), sym('0').plus()]).unwrap();
    let input = "a 00 aaaa";
    let spans = lexer.lex_spans(input.chars()).unwrap();
    let tokens = lexer.lex(input.chars()).unwrap();
    let chars: Vec<char> = input.chars().collect();
    assert_eq!(spans.len(), tokens.len());
    for (span, (kind, text)) in spans.iter().zip(&tokens) {
        assert_eq!(span.kind, *kind);
        assert_eq!(&chars[span.start..span.start + span.len], text.as_slice());
    }
    // Spans also report stuck offsets identically.
    assert_eq!(
        lexer.lex_spans("a x".chars()),
        Err(parso::lex::LexError { offset: 2 })
    );
}

#[test]
fn dfa_engine_matches_reference() {
    // A realistic token set: keywords, identifiers (minus keywords),
    // numbers, operators — run through both engines.
    let letters = Re::union_all(('a'..='z').map(Re::sym));
    let mut ident = letters.clone().plus();
    for kw in ["let", "if"] {
        ident = ident.inter(string(kw).complement());
    }
    let regexes = vec![
        string("let"),
        string("if"),
        ident,
        Re::union_all(('0'..='9').map(Re::sym)).plus(),
        string("=="),
        string("="),
        sym('+'),
        sym(';'),
    ];
    let ws = sym(' ').union(sym('\n'));
    let dfa = Lexer::new(' ', ws.clone(), regexes.clone()).unwrap();
    let reference = Lexer::new_reference(' ', ws, regexes).unwrap();

    for input in [
        "let x1 = 01 ;",
        "if if == ; +",
        "letlet == 1010",
        "x == y ; ; ;",
        "@",          // stuck at 0
        "let @",      // stuck after keyword
        "let",        // ends without separator
        "",
    ] {
        assert_eq!(
            dfa.lex(input.chars()),
            reference.lex(input.chars()),
            "divergence on {input:?}"
        );
        assert_eq!(
            dfa.lex_spans(input.chars()),
            reference.lex_spans(input.chars()),
            "span divergence on {input:?}"
        );
    }
}

