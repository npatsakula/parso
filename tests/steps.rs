//! `steps;` and `skip` against the LR tables: a reader written with
//! nothing but the positions `grammar!` emits, and the recognizer it
//! emits for a `skip` rule, accept exactly what the tables accept and
//! stop where they stop.
//!
//! The emitted tiers exist per `grammar!`, so random grammars can't reach
//! them here; the plan they are emitted from is tested on those in
//! `tests/gplan.rs`.
//!
//! The readers below are what a hand-written reader looks like on steps:
//! one function per rule that recurses, a loop where the grammar has a
//! list, `delegated()` where another function read the rule. They decide
//! nothing; every `match` is on a `Choice_*` the plan filled in. The
//! grammars cover what changes the emitted code: lists that loop in
//! place, nesting that has to come back, productions that can be empty,
//! a choice taken on what follows, and a rule below the start skipped.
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
        skip line;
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

// An empty production is taken on any kind that may follow its rule
// somewhere. Here `n` is followed by `+` in one place and `,` in the
// other, so `( +` passes `n` as empty and then has to be refused at the
// `,` it doesn't find: the terminal after an empty production is checked
// against a kind already read.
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
        let tok = Tok { kind: self.peek_kind(), start: self.at as u32, len: 1 };
        if self.at < self.kinds.len() {
            self.at += 1;
            self.taken.push(tok);
        }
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
                    Choice_item_sep2::some(first) => {
                        // After a comma is where the list began, an item
                        // and a tail to come, and it is the same type: the
                        // loop has one head and reads an item in one place.
                        let mut before_item = first;
                        loop {
                            item(cur)?;
                            match before_item.delegated().enter().choose(cur.peek_kind())? {
                                Choice_item_tail2::empty(close) => break close,
                                Choice_item_tail2::more(at) => before_item = at.take(cur)?,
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

/// `lines` again, by a reader that pulls a token and then asks what it
/// is, as a cursor made for pulling wants: the token is held until the
/// position that reads it accepts it, so each function is handed the
/// token its rule starts with. A refusal is the token's index.
mod pull_lines {
    use super::lines::steps::*;
    use super::*;

    type Refusal = (&'static Refused, usize);

    fn at(held: &Held) -> usize {
        held.tok().start as usize
    }

    fn found((refused, tok): (&'static Refused, Tok)) -> Refusal {
        (refused, tok.start as usize)
    }

    pub fn doc(mut t: Held, cur: &mut Cur<'_>) -> Result<Root, Refusal> {
        let Choice_doc::doc(start) = begin().choose(t.kind()).map_err(|r| (r, at(&t)))?;
        let mut rep = start.enter();
        loop {
            match rep.choose(t.kind()).map_err(|r| (r, at(&t)))? {
                Choice_doc_rep1::empty(bang) => return bang.accept(t).map_err(found),
                Choice_doc_rep1::more(before) => {
                    line(t, cur)?;
                    rep = before.delegated().enter();
                    t = pull(cur);
                }
            }
        }
    }

    fn line(t: Held, cur: &mut Cur<'_>) -> Result<Root, Refusal> {
        match begin_line().choose(t.kind()).map_err(|r| (r, at(&t)))? {
            Choice_line::set(before) => {
                let (_, before) = before.accept(t).map_err(found)?;
                let t = pull(cur);
                let (before, mut t) = match before.enter().choose(t.kind()).map_err(|r| (r, at(&t)))? {
                    Choice_line_opt2::empty(before) => (before, t),
                    Choice_line_opt2::some(plus) => {
                        let num = plus.accept(t).map_err(found)?;
                        (num.accept(pull(cur)).map_err(found)?.1, pull(cur))
                    }
                };
                let mut words = before.enter();
                loop {
                    match words.choose(t.kind()).map_err(|r| (r, at(&t)))? {
                        Choice_words::none(comma) => return comma.accept(t).map_err(found),
                        Choice_words::more(num) => {
                            words = num.accept(t).map_err(found)?.1.enter();
                            t = pull(cur);
                        }
                    }
                }
            }
            Choice_line::block(open) => {
                let before = open.accept(t).map_err(found)?;
                doc(pull(cur), cur)?;
                before.delegated().accept(pull(cur)).map_err(found)
            }
            Choice_line::star(star) => star.accept(t).map_err(found),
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
/// input, in order, none twice. The recognizer's scratch stack comes back
/// as it went in, and what it says it expected where it stops is
/// something the grammar has, and never the whole of what the tables
/// list when an empty production was passed on the way: `7` in a tuple
/// may be followed by `!`, and the state that fails is the one after the
/// optional gave up on it.
macro_rules! against_the_tables {
    ($grammar:ident, $read:path, $skip:ident, $expected:ident, $kinds:expr) => {{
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
        let mut stack = vec![7u16, 9];
        let skipped = $grammar::$skip(&mut s, &mut stack);
        prop_assert_eq!(&stack, &vec![7u16, 9]);
        prop_assert_eq!((skipped.is_ok(), s.at), (ours.is_ok(), cur.at));
        if let (Err(e), Err(state)) = (&tables, skipped) {
            let said = $grammar::$expected(state);
            prop_assert!(!said.is_empty());
            prop_assert!(e.expected.iter().any(|want| said.contains(want)), "{:?} vs {:?}", said, e.expected);
        }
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
        let _ = against_the_tables!(tuples, read_tuples::item, skip_item, skip_item_expected, &kinds);
    }

    #[test]
    fn follows_read_what_the_tables_parse(kinds in proptest::collection::vec(
        prop_oneof![Just(words::K_Id), Just(words::K_Plus), Just(words::K_Open), Just(words::K_Close), Just(words::K_Comma)],
        0..10,
    )) {
        let _ = against_the_tables!(follows, read_follows::s, skip_s, skip_s_expected, &kinds);
    }

    #[test]
    fn lines_read_what_the_tables_parse(kinds in proptest::collection::vec(kind(), 0..14)) {
        let _ = against_the_tables!(lines, read_lines::doc, skip_doc, skip_doc_expected, &kinds);
    }

    /// Pulling first reads the same language as looking first: the same
    /// verdict, a refusal at the same token wanting the same, and the
    /// same tokens handed over.
    #[test]
    fn pulling_reads_what_looking_reads(kinds in proptest::collection::vec(kind(), 0..14)) {
        let mut looking = Cur::new(&kinds);
        let looked = read_lines::doc(&mut looking);
        let mut pulling = Cur::new(&kinds);
        let first = lines::steps::pull(&mut pulling);
        match (looked, pull_lines::doc(first, &mut pulling)) {
            (Ok(_), Ok(_)) => {
                prop_assert_eq!(looking.at, pulling.at);
                // Looking takes only what a payload step hands over off the
                // cursor; pulling takes every token off it.
                let payload: Vec<Tok> =
                    pulling.taken.iter().copied().filter(|t| t.kind == words::K_Id || t.kind == words::K_Num).collect();
                prop_assert_eq!(&looking.taken, &payload);
                prop_assert_eq!(pulling.taken.len(), pulling.at);
            }
            (Err(wanted), Err((refused, at))) => {
                prop_assert_eq!(wanted, refused);
                prop_assert_eq!(looking.at, at);
                // The refused token was pulled, and every one before it read.
                prop_assert_eq!(pulling.at, (at + 1).min(kinds.len()));
            }
            (looked, pulled) => prop_assert!(false, "{:?} vs {:?}", looked.is_ok(), pulled.is_ok()),
        }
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
                0 => against_the_tables!(tuples, read_tuples::item, skip_item, skip_item_expected, &k),
                1 => against_the_tables!(lines, read_lines::doc, skip_doc, skip_doc_expected, &k),
                _ => against_the_tables!(follows, read_follows::s, skip_s, skip_s_expected, &k),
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
    use parso::lr::{ExpectedTerm, Term::{Exact, Payload}};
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
    assert_eq!((refused.expected, refused.words, cur.at), (&[ExpectedTerm::Term(Exact('+'))][..], "'+'", 0));
    // A payload terminal says its name, or its label where it has one.
    let Ok(Choice_n::id(at)) = begin_n().choose(words::K_Id) else { panic!("an Id starts an n") };
    let refused = at.take(&mut cur).expect_err("`,` is no Id");
    assert_eq!((refused.expected, refused.words), (&[ExpectedTerm::Term(Payload("Id"))][..], "Id"));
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
    use parso::lr::Term::Exact;
    use parso::lr::ExpectedTerm;
    assert_eq!(refused.expected, [ExpectedTerm::Term(Exact(')')), ExpectedTerm::Term(Exact(','))]);
}

/// A rule with one production is entered without a look, and a token
/// that isn't its first is refused by the step that reads it.
#[test]
fn one_production_is_no_choice() {
    use lines::steps::*;
    let kinds = [words::K_Num, words::K_Bang];
    let mut cur = Cur::new(&kinds);
    // `doc` has one production and it starts with what may be empty.
    let rep = begin().only().enter();
    let Ok(Choice_doc_rep1::more(_)) = begin().only().enter().choose(words::K_Star) else { panic!("`*` starts a line") };
    let refused = rep.choose(cur.peek_kind()).err().expect("a number starts no line");
    assert_eq!(refused.words, "'!', '(', '*' or Id");
    // A held token is refused with itself, to be reported.
    let Ok(Choice_line::star(star)) = begin_line().choose(words::K_Star) else { panic!("`*` is a line") };
    let (refused, tok) = star.accept(pull(&mut cur)).expect_err("a number is no `*`");
    assert_eq!((refused.words, tok.kind, tok.start, cur.at), ("'*'", words::K_Num, 0, 1));
    // At the end a pull is the end, as often as it is asked.
    let mut cur = Cur::new(&[]);
    assert_eq!((pull(&mut cur).kind(), pull(&mut cur).kind(), cur.at), (TK_END, TK_END, 0));
}

/// A rule that is nothing or one thing is told apart by the kinds that
/// select nothing: where `choose` has an answer `unless_empty` has the
/// same one, and where `choose` refuses it gives the production there is,
/// whose first step refuses the token with its own row.
#[test]
fn nothing_or_one_thing_is_one_compare() {
    use follows::steps::*;
    for kind in (0..=12).chain([TK_END]) {
        let fast = begin_n().unless_empty(kind);
        match (begin_n().choose(kind), fast) {
            (Ok(Choice_n::none(_)), Choice_n::none(_)) | (Ok(Choice_n::id(_)), Choice_n::id(_)) => {}
            (Err(_), Choice_n::id(id)) => {
                let kinds = [kind];
                let refused = id.take(&mut Cur::new(&kinds)).err().expect("no name");
                assert_eq!(refused.words, "Id", "kind {kind}");
            }
            _ => panic!("kind {kind}: `unless_empty` and `choose` part ways"),
        }
    }
    // The kinds that select nothing are what may follow an `n`, and no
    // other: `+` and `,`.
    let empty: Vec<u8> =
        (0..=12).filter(|&k| matches!(begin_n().unless_empty(k), Choice_n::none(_))).collect();
    assert_eq!(empty, [words::K_Plus, words::K_Comma]);
}

/// What a reader made is handed back for the `Root` that reading the
/// whole rule yields, and for nothing else.
#[test]
fn a_whole_rule_buys_the_value() {
    use lines::steps::*;
    fn stars(cur: &mut Cur<'_>) -> Result<usize, &'static Refused> {
        let mut rep = begin().only().enter();
        let mut n = 0;
        loop {
            match rep.choose(cur.peek_kind())? {
                Choice_doc_rep1::empty(bang) => return Ok(bang.take(cur)?.give(n)),
                Choice_doc_rep1::more(before) => {
                    let Choice_line::star(star) = begin_line().choose(cur.peek_kind())? else {
                        return Err(begin_line().choose(TK_END).err().expect("the end is no line"));
                    };
                    let _: Root = star.take(cur)?;
                    n += 1;
                    rep = before.delegated().enter();
                }
            }
        }
    }
    let kinds = kinds_of("* * * !");
    let mut cur = Cur::new(&kinds);
    assert_eq!((stars(&mut cur), cur.at), (Ok(3), 4));
    let kinds = kinds_of("* *");
    assert_eq!(stars(&mut Cur::new(&kinds)).map_err(|r| r.words), Err("'!', '(', '*' or Id"));
}

/// A reader whose caller comes back between tokens says where it is when
/// it is called again: the place a rule was read up to has `resumed`, and
/// from there the order is typed again.
#[test]
fn a_reader_called_again_says_where_it_is() {
    use lines::steps::*;
    let kinds = kinds_of("( * ! )");
    let mut cur = Cur::new(&kinds);
    // One call reads the `(` and hands control back with the block open.
    let Ok(Choice_line::block(open)) = begin_line().choose(cur.peek_kind()) else { panic!("`(` is a block") };
    let _before_doc = open.take(&mut cur).unwrap();
    // The caller reads the `doc` inside, and the next call is after it.
    read_lines::doc(&mut cur).unwrap();
    let _whole: Root = At_line_block_2::resumed().take(&mut cur).unwrap();
    assert_eq!(cur.at, kinds.len());
    // What it resumes at still refuses what doesn't stand there.
    let mut cur = Cur::new(&kinds);
    assert_eq!(At_line_block_2::resumed().take(&mut cur).err().map(|r| r.words), Some("')'"));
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

/// A kind that selected an empty production still has to be the terminal
/// that comes next.
#[test]
fn a_kind_that_follows_elsewhere_is_refused_here() {
    for (text, stops) in [("( + + )", 1), ("( a + + )", 2), (", +", 0), ("( , ) +", 2)] {
        let kinds = kinds_of(text);
        let mut s = KindSlice { kinds: &kinds, at: 0 };
        assert!(follows::skip_s(&mut s, &mut Vec::new()).is_err(), "{text}");
        assert_eq!(s.at, stops, "{text}");
    }
    for text in ["+", "a +", "( , + )", "( a , ( , a + ) )"] {
        let kinds = kinds_of(text);
        let mut s = KindSlice { kinds: &kinds, at: 0 };
        assert_eq!(follows::skip_s(&mut s, &mut Vec::new()), Ok(()), "{text}");
        assert_eq!(s.at, kinds.len(), "{text}");
    }
}

/// `choose` is the plan's row for a rule: the production a kind begins,
/// the empty one where the kind may follow, and nothing anywhere else.
#[test]
fn choose_is_the_plans_row() {
    use follows::Prod;
    let all = [words::K_Id, words::K_Num, words::K_Plus, words::K_Star, words::K_Open, words::K_Close, words::K_Comma, words::K_Bang, TK_END];
    for k in all {
        let s = match k {
            words::K_Id | words::K_Plus => Some(Prod::plus),
            words::K_Open => Some(Prod::paren),
            _ => None,
        };
        let n = match k {
            words::K_Id => Some(Prod::id),
            words::K_Plus | words::K_Comma => Some(Prod::none),
            _ => None,
        };
        let no_s = s.is_none();
        assert_eq!((follows::choose_s(k), follows::choose_n(k)), (s, n), "kind {k}");
        // A rule a kind doesn't start is where its recognizer fails on that kind.
        let kinds = [k];
        let mut at = KindSlice { kinds: &kinds, at: 0 };
        let refused_at_once = follows::skip_s(&mut at, &mut Vec::new()).is_err() && at.at == 0;
        assert_eq!(no_s, refused_at_once || k == TK_END, "kind {k}");
    }
    use parso::lr::{ExpectedTerm, Term::{Exact, Payload}};
    assert_eq!(follows::choose_s_expected(), [ExpectedTerm::Term(Exact('(')), ExpectedTerm::Term(Exact('+')), ExpectedTerm::Term(Payload("Id"))]);
    assert_eq!(follows::choose_n_expected(), [ExpectedTerm::Term(Exact('+')), ExpectedTerm::Term(Exact(',')), ExpectedTerm::Term(Payload("Id"))]);
    assert_eq!(follows::choose_s_expected_text(), "'(', '+' or Id");
    assert_eq!(follows::choose_n_expected_text(), "a name, or nothing");
}

/// A recognizer for a rule below the start takes one of it and stops,
/// wherever the stream goes next.
#[test]
fn a_rule_below_the_start_is_skipped_alone() {
    let kinds = kinds_of("a + 1 2 , ( * ! ) * !");
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    let mut stack = Vec::new();
    let mut stops = Vec::new();
    while lines::skip_line(&mut s, &mut stack).is_ok() {
        stops.push(s.at);
    }
    // `a + 1 2 ,` then `( * ! )` then `*`, and `!` starts no line.
    assert_eq!(stops, [5, 9, 10]);
    assert_eq!(s.at, 10);
    assert!(stack.is_empty());
}

/// Nesting is on the heap: a recognizer goes as deep as the input does.
#[test]
fn nesting_is_on_the_heap() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Open; depth];
    kinds.push(words::K_Id);
    kinds.extend(std::iter::repeat_n(words::K_Close, depth));
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert_eq!(tuples::skip_item(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, kinds.len());
    // One close short: refused at the end of input.
    kinds.pop();
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert!(tuples::skip_item(&mut s, &mut Vec::new()).is_err());
    assert_eq!((s.at, s.peek_kind()), (kinds.len(), TK_END));
}

/// A kind the grammar never mentions is refused where it stands, not
/// taken for the end of input.
#[test]
fn a_kind_outside_the_grammar_is_refused() {
    let kinds = [words::K_Open, words::K_Plus, words::K_Close];
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert!(tuples::skip_item(&mut s, &mut Vec::new()).is_err());
    assert_eq!(s.at, 1);
    let kinds = [words::K_Id, 200];
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert_eq!(tuples::skip_item(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, 1);
}
