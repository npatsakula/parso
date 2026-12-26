//! `steps;` against the LR tables: a reader written with nothing but the
//! positions `grammar!` emits accepts exactly what the tables accept and
//! stops where they stop.
//!
//! The readers below are what a hand-written reader looks like on steps:
//! one function per rule that recurses, a loop where the grammar has a
//! list, `delegated()` where another function read the rule. They decide
//! nothing; every `match` is on a `Choice_*` the plan filled in. The
//! grammars are those of `tests/descent.rs`, for the same reasons: lists
//! that loop, nesting, empty productions, a choice taken on what follows.
//!
//! What a reader can't do with steps is in `src/lib.rs`, as doctests
//! that must not compile.

#![cfg(feature = "macros")]
#![allow(non_camel_case_types)]

use parso::source::{KindSlice, Kinds, TK_END, Tok, Toks};
use proptest::prelude::*;

parso::lexer! {
    Words {
        ws = [' '];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        Plus = "+";
        Star = "*";
        Open = "(";
        Close = ")";
        Comma = ",";
        Bang = "!";
    }
}

parso::grammar! {
    tuples {
        tokens words;
        start item;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        skip item;
        steps;
        rule item {
            Id = "id",
            Num '!'? = "num",
            '(' sep(item, ',') ')' = "tuple",
        }
    }
}

parso::grammar! {
    lines {
        tokens words;
        start doc;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        skip doc;
        steps;
        rule doc {
            line* '!' = "doc",
        }
        rule line {
            Id [ '+' Num ] words ',' = "set",
            '(' doc ')' = "block",
            '*' = "star",
        }
        rule words {
            = "none",
            Num words = "more",
        }
    }
}

parso::grammar! {
    follows {
        tokens words;
        start s;
        terminal '+' = Plus;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        skip s;
        choose s, n;
        steps;
        label n = "a name, or nothing";
        // The start is not the first rule, which go by name: `begin()` is
        // where the `start` declaration says.
        rule n {
            = "none",
            Id = "id",
        }
        rule s {
            n '+' = "plus",
            '(' n ',' s ')' = "paren",
        }
    }
}

/// Kinds with their index for a span: all a test needs of a token.
struct Cur<'a> {
    kinds: &'a [u8],
    at: usize,
    /// Every token a payload step handed over, to hold them to the input.
    taken: Vec<Tok>,
}

impl<'a> Cur<'a> {
    fn new(kinds: &'a [u8]) -> Self {
        Cur { kinds, at: 0, taken: Vec::new() }
    }
}

impl Kinds for Cur<'_> {
    fn peek_kind(&mut self) -> u8 {
        self.kinds.get(self.at).copied().unwrap_or(TK_END)
    }
    fn advance(&mut self) {
        self.at += 1;
    }
}

impl Toks for Cur<'_> {
    fn take(&mut self) -> Tok {
        let tok = Tok { kind: self.kinds[self.at], start: self.at as u32, len: 1 };
        self.at += 1;
        self.taken.push(tok);
        tok
    }
}

mod read_tuples {
    use super::tuples::steps::*;
    use super::*;

    pub fn item(cur: &mut Cur<'_>) -> Result<Root, &'static Refused> {
        match begin_item().choose(cur.peek_kind())? {
            Choice_item::id(at) => Ok(at.take(cur)?.1),
            Choice_item::num(at) => {
                let (_, at) = at.take(cur)?;
                match at.enter().choose(cur.peek_kind())? {
                    Choice_item_opt1::empty(done) => Ok(done),
                    Choice_item_opt1::some(at) => at.take(cur),
                }
            }
            Choice_item::tuple(at) => {
                let at = at.take(cur)?;
                let close = match at.enter().choose(cur.peek_kind())? {
                    Choice_item_sep2::empty(close) => close,
                    Choice_item_sep2::some(at) => {
                        item(cur)?;
                        // The list comes round to one type: nothing nests
                        // however long it is.
                        let mut tail = at.delegated().enter();
                        loop {
                            match tail.choose(cur.peek_kind())? {
                                Choice_item_tail2::empty(close) => break close,
                                Choice_item_tail2::more(at) => {
                                    let at = at.take(cur)?;
                                    item(cur)?;
                                    tail = at.delegated().enter();
                                }
                            }
                        }
                    }
                };
                close.take(cur)
            }
        }
    }
}

mod read_lines {
    use super::lines::steps::*;
    use super::*;

    pub fn doc(cur: &mut Cur<'_>) -> Result<Root, &'static Refused> {
        let Choice_doc::doc(at) = begin().choose(cur.peek_kind())?;
        let mut rep = at.enter();
        let bang = loop {
            match rep.choose(cur.peek_kind())? {
                Choice_doc_rep1::empty(bang) => break bang,
                Choice_doc_rep1::more(at) => {
                    line(cur)?;
                    rep = at.delegated().enter();
                }
            }
        };
        bang.take(cur)
    }

    fn line(cur: &mut Cur<'_>) -> Result<Root, &'static Refused> {
        match begin_line().choose(cur.peek_kind())? {
            Choice_line::set(at) => {
                let (_, at) = at.take(cur)?;
                let at = match at.enter().choose(cur.peek_kind())? {
                    Choice_line_opt2::empty(at) => at,
                    Choice_line_opt2::some(at) => at.take(cur)?.take(cur)?.1,
                };
                let mut words = at.enter();
                let comma = loop {
                    match words.choose(cur.peek_kind())? {
                        Choice_words::none(comma) => break comma,
                        Choice_words::more(at) => words = at.take(cur)?.1.enter(),
                    }
                };
                comma.take(cur)
            }
            Choice_line::block(at) => {
                let at = at.take(cur)?;
                doc(cur)?;
                at.delegated().take(cur)
            }
            Choice_line::star(at) => at.take(cur),
        }
    }
}

mod read_follows {
    use super::follows::steps::*;
    use super::*;

    pub fn s(cur: &mut Cur<'_>) -> Result<Root, &'static Refused> {
        match begin().choose(cur.peek_kind())? {
            Choice_s::plus(at) => n(at.enter(), cur)?.take(cur),
            Choice_s::paren(at) => {
                let at = n(at.take(cur)?.enter(), cur)?.take(cur)?;
                s(cur)?;
                at.delegated().take(cur)
            }
        }
    }

    /// A rule read for whoever entered it: `K` is theirs, and the only
    /// way to have one to return is to read an `n`.
    fn n<K>(at: Enter_n<K>, cur: &mut Cur<'_>) -> Result<K, &'static Refused> {
        match at.choose(cur.peek_kind())? {
            Choice_n::none(done) => Ok(done),
            Choice_n::id(at) => Ok(at.take(cur)?.1),
        }
    }
}

fn kind() -> impl Strategy<Value = u8> {
    use words::*;
    prop_oneof![
        3 => Just(K_Id),
        3 => Just(K_Num),
        1 => Just(K_Plus),
        1 => Just(K_Star),
        3 => Just(K_Open),
        3 => Just(K_Close),
        3 => Just(K_Comma),
        2 => Just(K_Bang),
    ]
}

/// A reader on steps against `parse_kinds` and against the recognizer
/// `skip` emits from the same plan. With the tables: the whole input is
/// read exactly when they accept it, and otherwise the reader stops, one
/// way or the other, at the token they refuse, wanting something they
/// list. With the recognizer: the same verdict at the same token, always.
/// And every token a payload step handed over is a payload token of the
/// input, in order, none twice.
macro_rules! against_the_tables {
    ($grammar:ident, $read:path, $skip:ident, $kinds:expr) => {{
        let kinds: &[u8] = $kinds;
        let tables = $grammar::parse_kinds(kinds, &mut Vec::new());
        let mut cur = Cur::new(kinds);
        let ours = $read(&mut cur);
        match (&tables, &ours) {
            (Ok(()), r) => prop_assert!(r.is_ok() && cur.at == kinds.len(), "{:?} at {}", r, cur.at),
            (Err(e), Ok(_)) => prop_assert_eq!(cur.at, e.pos, "read a prefix"),
            (Err(e), Err(refused)) => {
                prop_assert_eq!(cur.at, e.pos);
                prop_assert!(!refused.expected.is_empty() && !refused.words.is_empty());
                prop_assert!(
                    e.expected.iter().any(|want| refused.expected.contains(want)),
                    "{:?} vs {:?}", refused.expected, e.expected
                );
            }
        }
        let mut s = KindSlice { kinds, at: 0 };
        let skipped = $grammar::$skip(&mut s, &mut Vec::new());
        prop_assert_eq!((skipped.is_ok(), s.at), (ours.is_ok(), cur.at));
        let payload = |k: u8| k == words::K_Id || k == words::K_Num;
        let want: Vec<u32> = (0..cur.at as u32).filter(|&i| payload(kinds[i as usize])).collect();
        let got: Vec<u32> = cur.taken.iter().map(|t| t.start).collect();
        prop_assert_eq!(got, want);
        prop_assert!(cur.taken.iter().all(|t| t.kind == kinds[t.start as usize]));
        tables.is_ok()
    }};
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    #[test]
    fn tuples_read_what_the_tables_parse(kinds in proptest::collection::vec(kind(), 0..14)) {
        let _ = against_the_tables!(tuples, read_tuples::item, skip_item, &kinds);
    }

    #[test]
    fn follows_read_what_the_tables_parse(kinds in proptest::collection::vec(
        prop_oneof![Just(words::K_Id), Just(words::K_Plus), Just(words::K_Open), Just(words::K_Close), Just(words::K_Comma)],
        0..10,
    )) {
        let _ = against_the_tables!(follows, read_follows::s, skip_s, &kinds);
    }

    #[test]
    fn lines_read_what_the_tables_parse(kinds in proptest::collection::vec(kind(), 0..14)) {
        let _ = against_the_tables!(lines, read_lines::doc, skip_doc, &kinds);
    }
}

fn kinds_of(text: &str) -> Vec<u8> {
    words::structural(text).unwrap().kinds
}

/// Sentences written out, so the properties above aren't only about
/// refusals: each is read whole, and each with one token dropped is
/// judged as the tables judge it.
#[test]
fn written_sentences_and_their_damage() {
    let run = |which: u8, text: &str| -> Result<bool, TestCaseError> {
        let kinds = kinds_of(text);
        let mut accepted = false;
        for drop in 0..=kinds.len() {
            let mut k = kinds.clone();
            if drop < k.len() {
                k.remove(drop);
            }
            let ok = match which {
                0 => against_the_tables!(tuples, read_tuples::item, skip_item, &k),
                1 => against_the_tables!(lines, read_lines::doc, skip_doc, &k),
                _ => against_the_tables!(follows, read_follows::s, skip_s, &k),
            };
            accepted |= ok && drop == kinds.len();
        }
        Ok(accepted)
    };
    for text in ["a", "7", "7 !", "()", "(a)", "(a, 7 !, (), ((b)), 1)", "((((a))))", "(1, 2, 3, 4, 5, 6, 7, 8)"] {
        assert!(run(0, text).unwrap(), "{text}");
    }
    for text in ["!", "* !", "a , !", "a + 1 2 3 , !", "a 1 , b , * ( * ! ) !", "( ( ( ! ) ! ) ! ) !", "a + 1 , a 2 2 , !"] {
        assert!(run(1, text).unwrap(), "{text}");
    }
    for text in ["+", "a +", "( , + )", "( a , ( , a + ) )"] {
        assert!(run(2, text).unwrap(), "{text}");
    }
}

/// What a refusal says is the plan's: at a rule, the row `choose` has for
/// it and the rule's label; at a terminal, that terminal.
#[test]
fn a_refusal_is_the_plans_row() {
    use follows::steps::*;
    use parso::lr::ExpectedTerm::{Exact, Payload};
    let all = [words::K_Id, words::K_Num, words::K_Plus, words::K_Star, words::K_Open, words::K_Close, words::K_Comma, words::K_Bang, TK_END, 200];
    for k in all {
        // `choose` on a position and `choose_<rule>` are one row.
        let s = match begin_s().choose(k) {
            Ok(Choice_s::plus(_)) => Some(follows::Prod::plus),
            Ok(Choice_s::paren(_)) => Some(follows::Prod::paren),
            Err(refused) => {
                assert_eq!(refused.expected, follows::choose_s_expected());
                assert_eq!(refused.words, follows::choose_s_expected_text());
                None
            }
        };
        assert_eq!(s, follows::choose_s(k), "kind {k}");
        let n = match begin_n().choose(k) {
            Ok(Choice_n::none(_)) => Some(follows::Prod::none),
            Ok(Choice_n::id(_)) => Some(follows::Prod::id),
            Err(refused) => {
                assert_eq!(refused.expected, follows::choose_n_expected());
                assert_eq!(refused.words, "a name, or nothing");
                None
            }
        };
        assert_eq!(n, follows::choose_n(k), "kind {k}");
    }
    // An empty `n` taken on `,`, which follows it elsewhere, and then the
    // `+` that has to come here doesn't: refused at the terminal, in its
    // own words, with nothing read.
    let kinds = [words::K_Comma];
    let mut cur = Cur::new(&kinds);
    let Ok(Choice_s::plus(at)) = begin_s().choose(words::K_Plus) else { panic!("`+` selects `plus`") };
    let Ok(Choice_n::none(at)) = at.enter().choose(cur.peek_kind()) else { panic!("`,` may follow an n") };
    let refused = at.take(&mut cur).expect_err("`,` is no `+`");
    assert_eq!((refused.expected, refused.words, cur.at), (&[Exact('+')][..], "'+'", 0));
    // A payload terminal says its name, or its label where it has one.
    let Ok(Choice_n::id(at)) = begin_n().choose(words::K_Id) else { panic!("an Id starts an n") };
    let refused = at.take(&mut cur).expect_err("`,` is no Id");
    assert_eq!((refused.expected, refused.words), (&[Payload("Id")][..], "Id"));
}

/// A token is handed over by the step that reads it, with the position
/// after it.
#[test]
fn a_payload_step_hands_the_token_over() {
    let kinds = kinds_of("(a, 7 !, b)");
    let mut cur = Cur::new(&kinds);
    read_tuples::item(&mut cur).unwrap();
    let got: Vec<(u8, u32)> = cur.taken.iter().map(|t| (t.kind, t.start)).collect();
    assert_eq!(got, [(words::K_Id, 1), (words::K_Num, 3), (words::K_Id, 6)]);
}

/// A list is a loop on one type: as long as the input, with nothing
/// nested and nothing on any stack.
#[test]
fn a_list_reads_in_a_loop() {
    let items = 200_000;
    let mut kinds = vec![words::K_Open];
    for i in 0..items {
        if i > 0 {
            kinds.push(words::K_Comma);
        }
        kinds.push(words::K_Id);
    }
    kinds.push(words::K_Close);
    let mut cur = Cur::new(&kinds);
    assert!(read_tuples::item(&mut cur).is_ok());
    assert_eq!((cur.at, cur.taken.len()), (kinds.len(), items));
    // One close short: refused at the end of input, wanting what a list
    // can go on with.
    kinds.pop();
    let mut cur = Cur::new(&kinds);
    let refused = read_tuples::item(&mut cur).expect_err("the tuple isn't closed");
    assert_eq!((cur.at, cur.peek_kind()), (kinds.len(), TK_END));
    use parso::lr::ExpectedTerm::Exact;
    assert_eq!(refused.expected, [Exact(')'), Exact(',')]);
}

/// Positions are nothing at run time: a reader carries no state for
/// them, whatever it is owed.
#[test]
fn positions_are_zero_sized() {
    use std::mem::size_of_val;
    let at = follows::steps::begin();
    assert_eq!(size_of_val(&at), 0);
    let Ok(follows::steps::Choice_s::paren(at)) = at.choose(words::K_Open) else { panic!("`(` selects `paren`") };
    assert_eq!(size_of_val(&at), 0);
    let inner = at.take(&mut Cur::new(&[words::K_Open])).unwrap().enter();
    assert_eq!(size_of_val(&inner), 0);
    // A choice is which production, and no more.
    assert_eq!(size_of_val(&inner.choose(words::K_Comma).unwrap()), 1);
}
