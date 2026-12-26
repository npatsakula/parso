//! The custom semantics `semantics;` emits: a trait with a type a rule
//! and a fallible method a production, run once per reduction over the
//! user's own state, from the tokens the grammar was parsed from.
//!
//! Left recursion through a named tier, a `Vec`, an `Option`, a payload
//! borrowed from the input, a `&mut` state that counts its reductions, a
//! method's error and a syntax error: all on one small grammar, by every
//! entry point, which have to agree to the reduction.
//!
//! The same run as a session, `semantics::Parser`, its caller's to keep:
//! a token at a time, stopping after every positioned action has run, and
//! saying what the batch says: the same root, the same events in the same
//! order, the same syntax error, and a method's error at once where the
//! batch walks on to let a syntax error take priority.
//!
//! Where one token decides every production, both the batch entry points and
//! the session run on the structured `WalkIr` descent, each method called where
//! the LR walk would make its reduction; the tape fold stays on the LR walk.
//! A grammar whose start rule is tiered or non-predictive keeps the LR walk.
//! Both are held to the tape.

#![cfg(feature = "macros")]

use parso::span::Span;
use parso::ErrorKind;
use values::semantics::{Error, Semantics};

parso::parser! {
    values {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        rule value {
            left { value "+" Num = "add" }
            Num = "num",
            "[" sep(value, ",") "]" = "list",
            "(" [value] ")" = "opt",
        }
    }
}

// The same grammar from tables, which has no direct-coded walk: the
// tape is its one path, and the reference for the direct one.
parso::parser! {
    tabled {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        tables;
        rule value {
            left { value "+" Num = "add" }
            Num = "num",
            "[" sep(value, ",") "]" = "list",
            "(" [value] ")" = "opt",
        }
    }
}

// A nesting limit, counted as the values are built.
parso::parser! {
    bounded {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        nesting 4;
        rule value {
            "(" value ")" = "paren",
            Num = "num",
        }
    }
}

// Lists of move-only values, in input order, with a repetition, a
// separated list and one that may end in its separator side by side.
parso::parser! {
    names {
        ws = [' '];
        Id = ['a'..='z']+;
        Semi = ";";
        start list;
        semantics;
        rule list { sep1(Id, ";") Id* = "many", "(" sep1_trailing(Id, ",") ")" = "trailing" }
    }
}

// A `grammar!` over a lexer of its own: the module under the grammar's
// name, reached as a `parser!`'s is.
parso::lexer! {
    Toks {
        ws = [' '];
        Num = ['0'..='9']+;
        Plus = "+";
    }
}

parso::grammar! {
    sum {
        tokens toks;
        start sum;
        terminal '+' = Plus;
        semantics;
        rule sum { sum '+' Num = "add", Num = "num" }
    }
}

// The action consumes the move-only left operand. Its output, rather than
// that operand, is what the completed production receives.
parso::parser! {
    positioned {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        rule value {
            left { value "+" @head Num = "add" }
            Num = "num",
        }
    }
}

parso::parser! {
    positioned_tables {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        tables;
        rule value {
            left { value "+" @head Num = "add" }
            Num = "num",
        }
    }
}

// Empty prefixes, several actions in one production, an action at its
// end, and an action in the nested rule besides.
parso::parser! {
    nested {
        ws = [' '];
        Num = ['0'..='9']+;
        start list;
        semantics;
        rule atom { @make Num = "number" }
        rule list { @before atom @middle atom @after atom @last = "items" }
    }
}

// An action at the end of a production consumes the synthetic collection
// value; the enclosing production sees only the action's output.
parso::parser! {
    collections {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        rule value {
            "(" items:sep1(Num, ",") ")" @items = "list",
            [Num] @optional = "opt",
        }
    }
}

parso::parser! {
    grouped {
        ws = [' '];
        Num = ['0'..='9']+;
        Id = ['a'..='z']+;
        start value;
        semantics;
        rule value { op:( Num @done | Id ) = "node" }
    }
}

// Comments no rule sees: a line one, a mode nothing may end at the end
// of the input, and a block one; and a string, a mode the rules do see.
// A session that scans must filter the comments as `parse` does, and
// judge the end inside a mode as it does: whole where the last token is
// one no rule sees, refused where it is a string's.
parso::parser! {
    noted {
        ws = [' '];
        Num = ['0'..='9']+;
        Plus = "+";
        Str = "\"" => push text;
        mode text {
            Chars = [^'"']+;
            End = "\"" => pop;
        }
        comment "#";
        comment "/*" "*/";
        start value;
        semantics;
        rule value {
            left { value "+" @head Num = "add" }
            Num = "num",
            Str Chars* End = "text",
        }
    }
}

// A string is a mode of its own, and nothing is ignored: an input that
// ends inside one is refused as the whole scan refuses it.
parso::parser! {
    quoted {
        ws = [' '];
        Num = ['0'..='9']+;
        Str = "\"" => push text;
        mode text {
            Chars = [^'"']+;
            End = "\"" => pop;
        }
        start value;
        semantics;
        rule value {
            @begin Str Chars* End = "text",
            Num = "num",
        }
    }
}

// An action does not add a level to the nesting limit.
parso::parser! {
    bounded_actions {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        nesting 4;
        rule value {
            @enter "(" value ")" = "paren",
            Num @number = "num",
        }
    }
}

// A rule that may be nothing in two places of one production, where
// different tokens may follow it: the walk reduces each empty production on
// the lookaheads that may follow it where it stands, and so must the descent.
parso::parser! {
    around {
        ws = [' '];
        A = "a";
        B = "b";
        C = "c";
        start doc;
        semantics;
        rule doc { pre mid post = "doc" }
        rule pre { = "none", A = "a" }
        rule mid { B = "b" }
        rule post { = "none", C = "c" }
    }
}

// A right-recursive rule with an action of no symbol before the recursion:
// the action runs where the recursion is entered, before the item is read.
parso::parser! {
    chain {
        ws = [' '];
        Id = ['a'..='z']+;
        start chain;
        semantics;
        rule chain { @head item chain = "cons", = "nil" }
        rule item { Id = "id" }
    }
}

// `output` names the commits: `head` is the one stop, and the item's
// method and the end's the parse's own, run inside the steps that say them.
parso::parser! {
    chain_out {
        ws = [' '];
        Id = ['a'..='z']+;
        start chain;
        semantics;
        output head;
        rule chain { @head item chain = "cons", = "nil" }
        rule item { Id = "id" }
    }
}

// The actions before the atoms and after them are the commits; the ones
// around each atom run where they reduce, inside the steps.
parso::parser! {
    nested_out {
        ws = [' '];
        Num = ['0'..='9']+;
        start list;
        semantics;
        output before, last;
        rule atom { @make Num = "number" }
        rule list { @before atom @middle atom @after atom @last = "items" }
    }
}

// A right recursion whose item's method is the commit: the production open
// across each stop is a continuation, closed over the tail at the end.
parso::parser! {
    listed {
        ws = [' '];
        Id = ['a'..='z']+;
        start listed;
        semantics;
        output item_made;
        rule listed { item listed = "cons", = "nil" }
        rule item { @seen Id = "made" }
    }
}

// Runs of payload tokens, a loop whose recursive productions carry the
// piece read; the commits come after each run, so the run itself is one
// region, folded when its end is seen. A `;` ends a piece, as markup ends
// a run of text.
parso::parser! {
    runs {
        ws = [' '];
        Text = ['a'..='z']+;
        Num = ['0'..='9']+;
        Semi = ";";
        start doc;
        semantics;
        output run_text, run_num;
        rule doc { = "nil", piece Semi doc = "cons" }
        rule piece { Text more @run_text = "text", Num more @run_num = "num" }
        rule more { = "nil", Text more = "text", Num more = "num" }
    }
}

// The action is between the operand and the right-recursive tail.
parso::parser! {
    right_actions {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        rule value {
            right { Num "::" @tail value = "cons" }
            Num = "num",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Overflow;

impl std::fmt::Display for Overflow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Overflow")
    }
}

impl std::error::Error for Overflow {}

/// The state is the implementor: every method has it by `&mut`.
struct Calc {
    reductions: usize,
}

fn calc() -> Calc {
    Calc { reductions: 0 }
}

/// The same implementor for every grammar with the `value` shape: each
/// grammar's trait is its own, and this is what implementing one is.
macro_rules! calc_of {
    ($grammar:ident) => {
        impl<'i> $grammar::semantics::Semantics<'i> for Calc {
            type Error = Overflow;
            type Value = u64;

            fn value_num(&mut self, _span: Span, text: &str) -> Result<u64, Overflow> {
                self.reductions += 1;
                text.parse().map_err(|_| Overflow)
            }

            fn value_add(&mut self, _span: Span, lhs: u64, rhs: &str) -> Result<u64, Overflow> {
                self.reductions += 1;
                lhs.checked_add(rhs.parse().map_err(|_| Overflow)?).ok_or(Overflow)
            }

            fn value_list(&mut self, _span: Span, values: Vec<u64>) -> Result<u64, Overflow> {
                self.reductions += 1;
                values.into_iter().try_fold(0u64, |sum, value| sum.checked_add(value).ok_or(Overflow))
            }

            fn value_opt(&mut self, _span: Span, value: Option<u64>) -> Result<u64, Overflow> {
                self.reductions += 1;
                Ok(value.unwrap_or(0))
            }
        }
    };
}

calc_of!(values);
calc_of!(tabled);

impl<'i> bounded::semantics::Semantics<'i> for Calc {
    type Error = Overflow;
    type Value = u64;

    fn value_num(&mut self, _span: Span, text: &str) -> Result<u64, Overflow> {
        self.reductions += 1;
        text.parse().map_err(|_| Overflow)
    }

    fn value_paren(&mut self, _span: Span, inner: u64) -> Result<u64, Overflow> {
        self.reductions += 1;
        Ok(inner)
    }
}

#[test]
fn a_value_is_built_from_its_productions_once_each() {
    let mut state = calc();
    assert_eq!(values::semantics::parse("[1, (2 + 3)]", &mut state), Ok(6));
    // `[`, `1`, `,`, `(`, `2`, `+`, `3`, `)`, `]`: two numbers, an add,
    // an option, a list.
    assert_eq!(state.reductions, 5);
    let mut state = calc();
    assert_eq!(values::semantics::parse("()", &mut state), Ok(0));
    assert_eq!(state.reductions, 1);
    let mut state = calc();
    assert_eq!(values::semantics::parse("[]", &mut state), Ok(0));
    assert_eq!(state.reductions, 1);
    // Left recursion is the tables' alone, and the tier's `$next` is no
    // production of the trait: the operand passes through.
    let mut state = calc();
    assert_eq!(values::semantics::parse("1 + 2 + 3 + 4", &mut state), Ok(10));
    assert_eq!(state.reductions, 4);
}

#[test]
fn a_method_s_error_is_semantic_and_no_other_method_runs_after_it() {
    let mut state = calc();
    let error = values::semantics::parse("[1, 99999999999999999999]", &mut state).unwrap_err();
    assert_eq!(error, Error::Semantic(Overflow));
    assert_eq!(format!("{error}"), "Overflow");
    // The first number, then the overflow: the list is never asked for.
    assert_eq!(state.reductions, 2);
    let mut state = calc();
    let error = values::semantics::parse("18446744073709551615 + 1", &mut state).unwrap_err();
    assert_eq!(error, Error::Semantic(Overflow));
    // The right operand is the `add`'s own text: the number, then the add.
    assert_eq!(state.reductions, 2);
}

#[test]
fn a_syntax_error_has_priority_and_partial_actions_are_not_rolled_back() {
    let mut state = calc();
    let error = values::semantics::parse("[", &mut state).unwrap_err();
    let Error::Syntax(syntax) = &error else { panic!("{error:?}") };
    assert_eq!(state.reductions, 0);
    // The same words the grammar's tree has for it.
    assert_eq!(syntax.to_string(), values::parse("[").unwrap_err().to_string());
    let mut state = calc();
    let error = values::semantics::parse("1 +", &mut state).unwrap_err();
    let Error::Syntax(syntax) = &error else { panic!("{error:?}") };
    assert_eq!(syntax.to_string(), values::parse("1 +").unwrap_err().to_string());
    assert_eq!(state.reductions, 1, "the number reduced before the missing operand was found");
    // The tape entry point recognizes first, so no method runs on bad syntax.
    let scan = values::token::structural("1 +").unwrap();
    let mut state = calc();
    let error = values::semantics::parse_tokens_by_tape("1 +", &scan.spans, &scan.kinds, &mut state).unwrap_err();
    assert!(matches!(error, Error::Syntax(_)));
    assert_eq!(state.reductions, 0);
    // A token the lexer doesn't read, before any parse.
    let mut state = calc();
    let error = values::semantics::parse("1 #", &mut state).unwrap_err();
    assert!(matches!(error, Error::Syntax(_)));
    assert_eq!(state.reductions, 0);
}

#[test]
fn every_entry_point_agrees_with_the_tape() {
    for text in ["[1, (2 + 3)]", "1", "((((1))))", "[]", "[1, 2, [3, 4], (5 + 6)]", "1 + 2 + 3"] {
        let scan = values::token::structural(text).expect("lexes");
        let mut by_parse = calc();
        let parsed = values::semantics::parse(text, &mut by_parse).expect("parses");
        let mut by_tokens = calc();
        let tokens = values::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_tokens).expect("parses");
        let mut by_tape = calc();
        let taped = values::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape).expect("parses");
        let mut tape = Vec::new();
        values::grammar::parse_kinds(&scan.kinds, &mut tape).expect("recognizes");
        let mut by_fold = calc();
        let folded = values::semantics::fold(text, &scan.spans, &tape, &mut by_fold).expect("folds");
        assert_eq!((parsed, by_parse.reductions), (tokens, by_tokens.reductions), "{text}");
        assert_eq!((tokens, by_tokens.reductions), (taped, by_tape.reductions), "{text}");
        assert_eq!((taped, by_tape.reductions), (folded, by_fold.reductions), "{text}");
    }
}

#[test]
fn the_tables_tape_is_the_same_semantics() {
    let mut state = calc();
    assert_eq!(tabled::semantics::parse("[1, (2 + 3)]", &mut state), Ok(6));
    assert_eq!(state.reductions, 5);
    let text = "[1, 2, [3]]";
    let scan = tabled::token::structural(text).expect("lexes");
    let mut by_tape = calc();
    let taped = tabled::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape).expect("parses");
    let mut by_parse = calc();
    assert_eq!(tabled::semantics::parse(text, &mut by_parse), Ok(taped));
    assert_eq!(by_parse.reductions, by_tape.reductions);
    let mut state = calc();
    assert_eq!(
        tabled::semantics::parse("[", &mut state).unwrap_err().to_string(),
        values::parse("[").unwrap_err().to_string()
    );
    assert_eq!(state.reductions, 0);
}

#[test]
fn a_nesting_limit_is_a_syntax_error_where_the_depth_was_passed() {
    for depth in 0..=6 {
        let text = format!("{}5{}", "(".repeat(depth), ")".repeat(depth));
        let mut state = calc();
        let parsed = bounded::semantics::parse(&text, &mut state);
        // Each production is a level, the number's included: past the
        // limit where the depth is, as the tree's fold counts it.
        match depth < 4 {
            true => assert_eq!(parsed, Ok(5), "depth {depth}"),
            false => {
                let error: bounded::semantics::Error<Overflow> = parsed.unwrap_err();
                let bounded::semantics::Error::Syntax(error) = &error else { panic!("depth {depth}") };
                assert_eq!(error.kind(), &ErrorKind::Limit { what: "nesting", limit: 4 }, "depth {depth}");
            }
        }
    }
    // The syntax is recognized first: an input too deep and wrong is
    // refused as wrong, before the fold finds the limit.
    let mut state = calc();
    let error = bounded::semantics::parse("((((((5", &mut state).unwrap_err();
    let bounded::semantics::Error::Syntax(error) = &error else { panic!("{error:?}") };
    assert!(!matches!(error.kind(), ErrorKind::Limit { .. }));
}

/// A value nobody can copy: the lists keep it as it is.
#[derive(Debug, PartialEq, Eq)]
struct Own(String);

type Event = (&'static str, std::ops::Range<usize>);

fn event(name: &'static str, span: Span) -> Event {
    (name, span.range())
}

struct Moves {
    events: Vec<Event>,
    fail_head: bool,
}

macro_rules! moves_of {
    ($grammar:ident) => {
        impl<'i> $grammar::semantics::Semantics<'i> for Moves {
            type Error = &'static str;
            type Value = Own;
            type Head = Own;

            fn value_num(&mut self, span: Span, text: &str) -> Result<Own, Self::Error> {
                self.events.push(event("num", span));
                Ok(Own(text.to_string()))
            }

            fn head(&mut self, span: Span, lhs: Own) -> Result<Own, Self::Error> {
                self.events.push(event("head", span));
                if self.fail_head {
                    return Err("head refused");
                }
                Ok(lhs)
            }

            fn value_add(&mut self, span: Span, head: Own, rhs: &str) -> Result<Own, Self::Error> {
                self.events.push(event("add", span));
                Ok(Own(format!("{}{rhs}", head.0)))
            }
        }
    };
}

moves_of!(positioned);
moves_of!(positioned_tables);

struct Nested {
    events: Vec<Event>,
    fail_middle: bool,
}

impl<'i> nested::semantics::Semantics<'i> for Nested {
    type Error = &'static str;
    type Atom = u8;
    type Make = u8;
    type List = Vec<u8>;
    type Before = u8;
    type Middle = u8;
    type After = u8;
    type Last = u8;

    fn make(&mut self, span: Span) -> Result<u8, Self::Error> {
        self.events.push(event("make", span));
        Ok(0)
    }

    fn atom_number(&mut self, span: Span, made: u8, text: &str) -> Result<u8, Self::Error> {
        self.events.push(event("number", span));
        Ok(made + text.parse::<u8>().unwrap())
    }

    fn before(&mut self, span: Span) -> Result<u8, Self::Error> {
        self.events.push(event("before", span));
        Ok(0)
    }

    fn middle(&mut self, span: Span, before: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("middle", span));
        if self.fail_middle {
            return Err("middle refused");
        }
        Ok(before + atom)
    }

    fn after(&mut self, span: Span, middle: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("after", span));
        Ok(middle + atom)
    }

    fn last(&mut self, span: Span, after: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("last", span));
        Ok(after + atom)
    }

    fn list_items(&mut self, span: Span, last: u8) -> Result<Vec<u8>, Self::Error> {
        self.events.push(event("items", span));
        Ok(vec![last])
    }
}

struct Collections {
    events: Vec<Event>,
}

impl<'i> collections::semantics::Semantics<'i> for Collections {
    type Error = &'static str;
    type Value = String;
    type Items = Vec<String>;
    type Optional = Option<String>;

    fn items(&mut self, span: Span, values: Vec<&str>) -> Result<Vec<String>, Self::Error> {
        self.events.push(event("items", span));
        Ok(values.into_iter().map(str::to_string).collect())
    }

    fn optional(&mut self, span: Span, value: Option<&str>) -> Result<Option<String>, Self::Error> {
        self.events.push(event("optional", span));
        Ok(value.map(str::to_string))
    }

    fn value_list(&mut self, span: Span, items: Vec<String>) -> Result<String, Self::Error> {
        self.events.push(event("list", span));
        Ok(items.concat())
    }

    fn value_opt(&mut self, span: Span, value: Option<String>) -> Result<String, Self::Error> {
        self.events.push(event("opt", span));
        Ok(value.unwrap_or_default())
    }
}

struct Grouped {
    events: Vec<Event>,
}

impl<'i> grouped::semantics::Semantics<'i> for Grouped {
    type Error = &'static str;
    type Value = String;
    type ValueOp = String;
    type Done = String;

    fn done(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("done", span));
        Ok(text.to_string())
    }

    fn value_op_alt0(&mut self, span: Span, done: String) -> Result<String, Self::Error> {
        self.events.push(event("alt0", span));
        Ok(done)
    }

    fn value_op_alt1(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("alt1", span));
        Ok(text.to_string())
    }

    fn value_node(&mut self, span: Span, op: String) -> Result<String, Self::Error> {
        self.events.push(event("node", span));
        Ok(op)
    }
}

struct BoundedActions;

impl<'i> bounded_actions::semantics::Semantics<'i> for BoundedActions {
    type Error = Overflow;
    type Value = u64;
    type Enter = ();
    type Number = u64;

    fn enter(&mut self, _span: Span) -> Result<(), Overflow> {
        Ok(())
    }

    fn number(&mut self, _span: Span, text: &str) -> Result<u64, Overflow> {
        text.parse().map_err(|_| Overflow)
    }

    fn value_paren(&mut self, _span: Span, _enter: (), inner: u64) -> Result<u64, Overflow> {
        Ok(inner)
    }

    fn value_num(&mut self, _span: Span, number: u64) -> Result<u64, Overflow> {
        Ok(number)
    }
}

struct RightActions {
    events: Vec<Event>,
}

impl<'i> right_actions::semantics::Semantics<'i> for RightActions {
    type Error = &'static str;
    type Value = String;
    type Tail = String;

    fn tail(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("tail", span));
        Ok(text.to_string())
    }

    fn value_num(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("num", span));
        Ok(text.to_string())
    }

    fn value_cons(&mut self, span: Span, tail: String, rest: String) -> Result<String, Self::Error> {
        self.events.push(event("cons", span));
        Ok(format!("{tail}({rest})"))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Never;

struct Collector;

impl<'i> names::semantics::Semantics<'i> for Collector {
    type Error = Never;
    type List = Vec<Own>;

    fn list_many(&mut self, _span: Span, first: Vec<&str>, rest: Vec<&str>) -> Result<Vec<Own>, Never> {
        Ok(first.into_iter().chain(rest).map(|text| Own(text.to_string())).collect())
    }

    fn list_trailing(&mut self, _span: Span, items: Vec<&str>) -> Result<Vec<Own>, Never> {
        Ok(items.into_iter().map(|text| Own(text.to_string())).collect())
    }
}

#[test]
fn lists_keep_move_only_values_in_input_order() {
    let mut state = Collector;
    let parsed = names::semantics::parse("a; b c d", &mut state).expect("parses");
    assert_eq!(parsed, ["a", "b", "c", "d"].map(|s| Own(s.to_string())));
    let mut state = Collector;
    assert_eq!(names::semantics::parse("x", &mut state), Ok(vec![Own("x".to_string())]));
    // A trailing separator carries nothing, there or not.
    for text in ["(a, b,)", "(a, b)", "(a)"] {
        let mut state = Collector;
        let parsed = names::semantics::parse(text, &mut state).expect("parses");
        let items = &["a", "b"][..text.chars().filter(char::is_ascii_alphabetic).count()];
        assert_eq!(parsed, items.iter().map(|s| Own(s.to_string())).collect::<Vec<_>>(), "{text}");
    }
    let mut state = Collector;
    assert!(matches!(names::semantics::parse("(a, b", &mut state), Err(names::semantics::Error::Syntax(_))));
}

/// Validation alone: every type is `()`, every method looks and says `Ok`.
struct Validator;

impl<'i> Semantics<'i> for Validator {
    type Error = Overflow;
    type Value = ();

    fn value_num(&mut self, _span: Span, text: &str) -> Result<(), Overflow> {
        text.parse::<u64>().map(|_| ()).map_err(|_| Overflow)
    }

    fn value_add(&mut self, _span: Span, _lhs: (), rhs: &str) -> Result<(), Overflow> {
        rhs.parse::<u64>().map(|_| ()).map_err(|_| Overflow)
    }

    fn value_list(&mut self, _span: Span, values: Vec<()>) -> Result<(), Overflow> {
        let _ = values.len();
        Ok(())
    }

    fn value_opt(&mut self, _span: Span, _value: Option<()>) -> Result<(), Overflow> {
        Ok(())
    }
}

#[test]
fn a_validator_runs_the_same_grammar_for_its_syntax_and_methods() {
    assert_eq!(values::semantics::parse("[1, (2 + 3)]", &mut Validator), Ok(()));
    assert_eq!(values::semantics::parse("[1, 99999999999999999999]", &mut Validator), Err(Error::Semantic(Overflow)));
    assert!(matches!(values::semantics::parse("[", &mut Validator), Err(Error::Syntax(_))));
}

#[test]
fn a_grammar_over_a_lexer_of_its_own_has_the_module_too() {
    struct Sum(usize);
    impl<'i> sum::semantics::Semantics<'i> for Sum {
        type Error = Overflow;
        type Sum = u64;
        fn sum_num(&mut self, _span: Span, text: &str) -> Result<u64, Overflow> {
            self.0 += 1;
            text.parse().map_err(|_| Overflow)
        }
        fn sum_add(&mut self, _span: Span, lhs: u64, rhs: &str) -> Result<u64, Overflow> {
            self.0 += 1;
            lhs.checked_add(rhs.parse().map_err(|_| Overflow)?).ok_or(Overflow)
        }
    }
    let text = "1 + 2 + 3";
    let scan = toks::lex(text).expect("lexes");
    let mut state = Sum(0);
    assert_eq!(sum::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut state), Ok(6));
    assert_eq!(state.0, 3);
    let mut tape = Vec::new();
    sum::parse_kinds(&scan.kinds, &mut tape).expect("recognizes");
    assert_eq!(sum::semantics::fold(text, &scan.spans, &tape, &mut Sum(0)), Ok(6));
    let bad = toks::lex("1 +").expect("lexes");
    let error = sum::semantics::parse_tokens("1 +", &bad.spans, &bad.kinds, &mut Sum(0)).unwrap_err();
    let sum::semantics::Error::Syntax(syntax) = &error else { panic!("{error:?}") };
    assert_eq!(syntax.to_string(), "expected Num, found end of input inside `sum` at byte 3");
}

macro_rules! assert_positioned_agree {
    ($grammar:ident) => {{
        let text = "1 + 2";
        let expected = vec![
            ("num", 0..1),
            ("head", 0..3),
            ("add", 0..5),
        ];
        let mut by_parse = Moves { events: Vec::new(), fail_head: false };
        let parsed = $grammar::semantics::parse(text, &mut by_parse).unwrap();
        assert_eq!(parsed, Own("12".to_string()));
        assert_eq!(by_parse.events, expected);

        let scan = $grammar::token::structural(text).unwrap();
        let mut by_tokens = Moves { events: Vec::new(), fail_head: false };
        let tokens = $grammar::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_tokens).unwrap();
        assert_eq!(tokens, parsed);
        assert_eq!(by_tokens.events, expected);

        let mut by_tape = Moves { events: Vec::new(), fail_head: false };
        let taped = $grammar::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape).unwrap();
        assert_eq!(taped, parsed);
        assert_eq!(by_tape.events, expected);

        let mut tape = Vec::new();
        $grammar::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
        let mut by_fold = Moves { events: Vec::new(), fail_head: false };
        let folded = $grammar::semantics::fold(text, &scan.spans, &tape, &mut by_fold).unwrap();
        assert_eq!(folded, parsed);
        assert_eq!(by_fold.events, expected);

        use $grammar::ValueKind;
        let tree = $grammar::parse(text).unwrap();
        let ValueKind::Add(lhs, rhs) = &tree.kind else { panic!("{:?}", tree.kind) };
        assert_eq!(lhs.kind, ValueKind::Num("1"));
        assert_eq!(*rhs, "2");
        let taped_tree = $grammar::grammar::ast::parse_tokens_by_tape(text, &scan.spans, &scan.kinds).unwrap();
        assert_eq!(taped_tree, tree);
        assert_eq!($grammar::lossless(text).unwrap().print(), text.as_bytes());
    }};
}

#[test]
fn positioned_actions_run_at_the_prefix_and_direct_tape_and_fold_agree() {
    assert_positioned_agree!(positioned);
    assert_positioned_agree!(positioned_tables);
}

#[test]
fn several_actions_in_one_production_receive_earlier_outputs_and_the_suffix() {
    let text = "1 2 3";
    let expected = vec![
        ("before", 0..0),
        ("make", 0..0),
        ("number", 0..1),
        ("middle", 0..1),
        ("make", 1..1),
        ("number", 2..3),
        ("after", 0..3),
        ("make", 3..3),
        ("number", 4..5),
        ("last", 0..5),
        ("items", 0..5),
    ];
    let mut by_parse = Nested { events: Vec::new(), fail_middle: false };
    assert_eq!(nested::semantics::parse(text, &mut by_parse), Ok(vec![6]));
    assert_eq!(by_parse.events, expected);

    let scan = nested::token::structural(text).unwrap();
    let mut by_tape = Nested { events: Vec::new(), fail_middle: false };
    assert_eq!(nested::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape), Ok(vec![6]));
    assert_eq!(by_tape.events, expected);
    let mut tape = Vec::new();
    nested::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
    let mut by_fold = Nested { events: Vec::new(), fail_middle: false };
    assert_eq!(nested::semantics::fold(text, &scan.spans, &tape, &mut by_fold), Ok(vec![6]));
    assert_eq!(by_fold.events, expected);
}

#[test]
fn positioned_actions_consume_option_and_list_values_and_keep_the_ast_surface() {
    for (text, names, value) in [
        ("(1, 2, 3)", vec![("items", 0..9), ("list", 0..9)], "123"),
        ("4", vec![("optional", 0..1), ("opt", 0..1)], "4"),
        ("", vec![("optional", 0..0), ("opt", 0..0)], ""),
    ] {
        let expected: Vec<Event> = names;
        let mut by_parse = Collections { events: Vec::new() };
        assert_eq!(collections::semantics::parse(text, &mut by_parse), Ok(value.to_string()), "{text:?}");
        assert_eq!(by_parse.events, expected, "{text:?}");
        let scan = collections::token::structural(text).unwrap();
        let mut by_tape = Collections { events: Vec::new() };
        assert_eq!(collections::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape), Ok(value.to_string()));
        assert_eq!(by_tape.events, expected);
        let mut tape = Vec::new();
        collections::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
        let mut by_fold = Collections { events: Vec::new() };
        assert_eq!(collections::semantics::fold(text, &scan.spans, &tape, &mut by_fold), Ok(value.to_string()));
        assert_eq!(by_fold.events, expected);
    }

    use collections::ValueKind;
    let list = collections::parse("(1, 2, 3)").unwrap();
    let ValueKind::List { items } = &list.kind else { panic!("{:?}", list.kind) };
    assert_eq!(items, &["1", "2", "3"]);
    let empty = collections::parse("").unwrap();
    assert!(matches!(empty.kind, ValueKind::Opt(None)));
}

#[test]
fn a_group_alternative_action_feeds_its_alternative_and_the_typed_ast_is_unchanged() {
    for (text, names, expected) in [
        ("1", vec![("done", 0..1), ("alt0", 0..1), ("node", 0..1)], "1"),
        ("x", vec![("alt1", 0..1), ("node", 0..1)], "x"),
    ] {
        let expected_events: Vec<Event> = names;
        let mut by_parse = Grouped { events: Vec::new() };
        assert_eq!(grouped::semantics::parse(text, &mut by_parse), Ok(expected.to_string()));
        assert_eq!(by_parse.events, expected_events);
        let scan = grouped::token::structural(text).unwrap();
        let mut by_tape = Grouped { events: Vec::new() };
        assert_eq!(grouped::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape), Ok(expected.to_string()));
        assert_eq!(by_tape.events, expected_events);
        let mut tape = Vec::new();
        grouped::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
        let mut by_fold = Grouped { events: Vec::new() };
        assert_eq!(grouped::semantics::fold(text, &scan.spans, &tape, &mut by_fold), Ok(expected.to_string()));
        assert_eq!(by_fold.events, expected_events);
    }

    use grouped::{ValueKind, ValueOpKind};
    let tree = grouped::parse("1").unwrap();
    let ValueKind::Node { op } = &tree.kind;
    let ValueOpKind::Alt0(text) = &op.kind else { panic!("{:?}", op.kind) };
    assert_eq!(*text, "1");
    let tree = grouped::parse("x").unwrap();
    let ValueKind::Node { op } = &tree.kind;
    let ValueOpKind::Alt1(text) = &op.kind else { panic!("{:?}", op.kind) };
    assert_eq!(*text, "x");
}

#[test]
fn positioned_actions_do_not_add_nesting_levels() {
    for depth in 0..=6 {
        let text = format!("{}5{}", "(".repeat(depth), ")".repeat(depth));
        let mut state = BoundedActions;
        let parsed = bounded_actions::semantics::parse(&text, &mut state);
        match depth < 4 {
            true => assert_eq!(parsed, Ok(5), "depth {depth}"),
            false => {
                let error: bounded_actions::semantics::Error<Overflow> = parsed.unwrap_err();
                let bounded_actions::semantics::Error::Syntax(error) = &error else { panic!("depth {depth}") };
                assert_eq!(error.kind(), &ErrorKind::Limit { what: "nesting", limit: 4 }, "depth {depth}");
            }
        }
    }
    let text = "(((5)))";
    let scan = bounded_actions::token::structural(text).unwrap();
    let mut by_tape = BoundedActions;
    assert_eq!(bounded_actions::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape), Ok(5));
}

#[test]
fn a_right_associative_action_runs_before_the_tail_is_reduced() {
    let text = "1 :: 2 :: 3";
    let expected = vec![
        ("tail", 0..4),
        ("tail", 5..9),
        ("num", 10..11),
        ("cons", 5..11),
        ("cons", 0..11),
    ];
    let mut by_parse = RightActions { events: Vec::new() };
    assert_eq!(right_actions::semantics::parse(text, &mut by_parse), Ok("1(2(3))".to_string()));
    assert_eq!(by_parse.events, expected);
    let scan = right_actions::token::structural(text).unwrap();
    let mut by_tape = RightActions { events: Vec::new() };
    assert_eq!(right_actions::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape), Ok("1(2(3))".to_string()));
    assert_eq!(by_tape.events, expected);
    let mut tape = Vec::new();
    right_actions::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
    let mut by_fold = RightActions { events: Vec::new() };
    assert_eq!(right_actions::semantics::fold(text, &scan.spans, &tape, &mut by_fold), Ok("1(2(3))".to_string()));
    assert_eq!(by_fold.events, expected);
}

#[test]
fn positioned_action_errors_stop_later_actions_and_syntax_still_wins() {
    let mut by_parse = Moves { events: Vec::new(), fail_head: true };
    assert_eq!(
        positioned::semantics::parse("1 + 2", &mut by_parse),
        Err(positioned::semantics::Error::Semantic("head refused"))
    );
    assert_eq!(by_parse.events, [("num", 0..1), ("head", 0..3)]);
    let scan = positioned::token::structural("1 + 2").unwrap();
    let mut by_tape = Moves { events: Vec::new(), fail_head: true };
    assert_eq!(
        positioned::semantics::parse_tokens_by_tape("1 + 2", &scan.spans, &scan.kinds, &mut by_tape),
        Err(positioned::semantics::Error::Semantic("head refused"))
    );
    assert_eq!(by_tape.events, by_parse.events);

    let mut nested_state = Nested { events: Vec::new(), fail_middle: true };
    assert_eq!(
        nested::semantics::parse("1 2 3", &mut nested_state),
        Err(nested::semantics::Error::Semantic("middle refused"))
    );
    assert_eq!(nested_state.events, [("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1)]);

    // A later syntax error wins over actions already run by the direct
    // sink; the recognizing tape path runs none of them.
    let mut direct = Moves { events: Vec::new(), fail_head: false };
    let error = positioned::semantics::parse("1 + 2 +", &mut direct).unwrap_err();
    assert!(matches!(error, positioned::semantics::Error::Syntax(_)));
    assert_eq!(direct.events, [("num", 0..1), ("head", 0..3), ("add", 0..5)]);
    let scan = positioned::token::structural("1 + 2 +").unwrap();
    let mut taped = Moves { events: Vec::new(), fail_head: false };
    let error = positioned::semantics::parse_tokens_by_tape("1 + 2 +", &scan.spans, &scan.kinds, &mut taped).unwrap_err();
    assert!(matches!(error, positioned::semantics::Error::Syntax(_)));
    assert!(taped.events.is_empty());
}

struct Around {
    events: Vec<Event>,
}

impl<'i> around::semantics::Semantics<'i> for Around {
    type Error = &'static str;
    type Doc = ();
    type Pre = ();
    type Mid = ();
    type Post = ();

    fn doc_doc(&mut self, span: Span, _pre: (), _mid: (), _post: ()) -> Result<(), Self::Error> {
        self.events.push(event("doc", span));
        Ok(())
    }

    fn pre_none(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("none", span));
        Ok(())
    }

    fn pre_a(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("a", span));
        Ok(())
    }

    fn mid_b(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("b", span));
        Ok(())
    }

    fn post_none(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("post", span));
        Ok(())
    }

    fn post_c(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("c", span));
        Ok(())
    }
}

struct Chain {
    events: Vec<Event>,
}

impl<'i> chain::semantics::Semantics<'i> for Chain {
    type Error = &'static str;
    type Chain = ();
    type Head = ();
    type Item = ();

    fn head(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("head", span));
        Ok(())
    }

    fn item_id(&mut self, span: Span, _text: &str) -> Result<(), Self::Error> {
        self.events.push(event("id", span));
        Ok(())
    }

    fn chain_cons(&mut self, span: Span, _head: (), _item: (), _chain: ()) -> Result<(), Self::Error> {
        self.events.push(event("cons", span));
        Ok(())
    }

    fn chain_nil(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("nil", span));
        Ok(())
    }
}

/// Every entry point of a grammar one token decides: the descent's batch
/// beside the LR walk's, each held to the tape.
macro_rules! assert_frames_agree {
    ($grammar:ident, $text:expr, $init:expr, $events:expr) => {{
        let text = $text;
        let scan = $grammar::token::structural(text).expect("lexes");
        let mut by_parse = $init;
        let parsed = $grammar::semantics::parse(text, &mut by_parse);
        let mut by_tokens = $init;
        let tokens = $grammar::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_tokens);
        let mut by_tape = $init;
        let taped = $grammar::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape);
        let mut by_frames = $init;
        let frames = $grammar::semantics::__parso_parse_tokens_lr(text, &scan.spans, &scan.kinds, &mut by_frames);
        fn words<E: ::core::fmt::Display>(r: ::core::result::Result<(), E>) -> ::std::string::String {
            match r {
                ::core::result::Result::Ok(()) => ::std::string::String::from("ok"),
                ::core::result::Result::Err(e) => e.to_string(),
            }
        }
        let (parsed, tokens, taped, frames) = (
            words(parsed.map(|_| ())),
            words(tokens.map(|_| ())),
            words(taped.map(|_| ())),
            words(frames.map(|_| ())),
        );
        // The errors are said the same.
        assert_eq!(parsed, tokens, "{text}: parse");
        assert_eq!(tokens, taped, "{text}: tokens");
        assert_eq!(tokens, frames, "{text}: frames");
        // The direct walks run the reductions before a syntax error; the
        // tape recognizes first and runs none.
        assert_eq!(by_tokens.events, $events, "{text}: tokens");
        assert_eq!(by_frames.events, $events, "{text}: frames");
        let mut tape = Vec::new();
        if $grammar::grammar::parse_kinds(&scan.kinds, &mut tape).is_err() {
            assert!(by_tape.events.is_empty(), "{text}: the tape runs no method on bad syntax");
            return;
        }
        assert_eq!(by_tape.events, $events, "{text}: tape");
        let mut by_fold = $init;
        let folded = $grammar::semantics::fold(text, &scan.spans, &tape, &mut by_fold);
        assert_eq!(words(folded.map(|_| ())), taped, "{text}: tape");
        assert_eq!(by_fold.events, $events, "{text}: fold");
    }};
}

#[test]
fn a_descent_through_frames_agrees_with_the_lr_walk_and_the_tape() {
    // An empty production where two tokens may follow it, and another where
    // the end does: each on what may follow it where it stands.
    for (text, events) in [
        ("b", vec![("none", 0..0), ("b", 0..1), ("post", 1..1), ("doc", 0..1)]),
        ("a b", vec![("a", 0..1), ("b", 2..3), ("post", 3..3), ("doc", 0..3)]),
        ("b c", vec![("none", 0..0), ("b", 0..1), ("c", 2..3), ("doc", 0..3)]),
        ("a b c", vec![("a", 0..1), ("b", 2..3), ("c", 4..5), ("doc", 0..5)]),
    ] {
        let expected: Vec<Event> = events;
        assert_frames_agree!(around, text, Around { events: Vec::new() }, expected);
    }
    // The first `pre` may be nothing only where `b` follows: `a` is its own.
    assert_frames_agree!(around, "a a", Around { events: Vec::new() }, vec![("a", 0..1)]);
    // A right recursion with an action of no symbol at its head.
    for (text, events) in [
        ("", vec![("nil", 0..0)]),
        ("x", vec![("head", 0..0), ("id", 0..1), ("nil", 1..1), ("cons", 0..1)]),
        ("x y", vec![("head", 0..0), ("id", 0..1), ("head", 1..1), ("id", 2..3), ("nil", 3..3), ("cons", 1..3), ("cons", 0..3)]),
    ] {
        let expected: Vec<Event> = events;
        assert_frames_agree!(chain, text, Chain { events: Vec::new() }, expected);
    }
}

// ---- the session: `semantics::Parser`, a token at a time, a stop after
// every positioned action

/// The session of `$grammar` over `$text`, whose lexer's scan is `$scan`,
/// with `$state`: a token at a time, the end of input after them, and
/// `Pending` after every `Output`, as a caller goes on. What is kept is
/// the session, and in order what each step said with `$snap` of the
/// state as it stood after the step.
macro_rules! session_over {
    ($grammar:ident, $text:expr, $scan:expr, $state:expr, $snap:expr) => {{
        let state = &mut $state;
        let snap = $snap;
        let mut session: $grammar::semantics::Parser<'_, '_, _> = $grammar::semantics::Parser::new($text, &$scan.spans);
        let mut said = Vec::new();
        let mut input = match $scan.kinds.first() {
            Some(&kind) => $grammar::semantics::Input::Token(kind),
            None => $grammar::semantics::Input::Eof,
        };
        loop {
            let progress = session.advance(input, state);
            said.push((progress, snap(&*state)));
            match progress {
                $grammar::semantics::Progress::NeedInput => {
                    input = match $scan.kinds.get(session.position()) {
                        Some(&kind) => $grammar::semantics::Input::Token(kind),
                        None => $grammar::semantics::Input::Eof,
                    }
                }
                $grammar::semantics::Progress::Output => input = $grammar::semantics::Input::Pending,
                $grammar::semantics::Progress::Finished | $grammar::semantics::Progress::Error => break,
            }
        }
        (session, said)
    }};
}

/// The session of `$grammar` over `$text`, with the state `$init` makes,
/// must say what `parse_tokens` does: the same root, the same events in
/// the same order, and one `Output` right after each action in
/// `$actions`, the events at every stop a prefix of the batch's.
macro_rules! assert_session_matches_batch {
    ($grammar:ident, $text:expr, $init:expr, $actions:expr, $state:ty) => {{
        use $grammar::semantics::Progress;
        let text = $text;
        let scan = $grammar::token::structural(text).expect("lexes");
        let mut by_batch = $init;
        let batch = $grammar::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
        let mut by_session = $init;
        let (mut session, said) = session_over!($grammar, text, scan, by_session, |s: &$state| s.events.clone());
        assert_eq!(said.last().map(|s| s.0), Some(Progress::Finished), "{text}: {said:?}");
        assert_eq!(session.take_root(), batch, "{text}");
        assert_eq!(by_session.events, by_batch.events, "{text}");
        for (progress, events) in &said {
            assert!(by_batch.events.starts_with(events), "{text}: {progress:?} is ahead of the batch: {events:?}");
        }
        let actions: Vec<Event> = by_batch.events.iter().filter(|e| $actions.contains(&e.0)).cloned().collect();
        let outputs: Vec<Vec<Event>> = said.iter().filter(|s| s.0 == Progress::Output).map(|s| s.1.clone()).collect();
        assert_eq!(outputs.len(), actions.len(), "{text}: {said:?}");
        for (at, (output, action)) in outputs.iter().zip(&actions).enumerate() {
            assert_eq!(output.last(), Some(action), "{text}: the output {at}");
        }
        assert_eq!(session.position(), scan.kinds.len(), "{text}: every token was taken");
    }};
}

/// The session's steps as their names, one line of words, to compare
/// one grammar's with another's.
macro_rules! steps_of {
    ($said:expr) => {
        $said.iter().map(|s| format!("{:?}", s.0)).collect::<Vec<String>>().join(" ")
    };
}

#[test]
fn a_session_agrees_with_parse_tokens_on_a_direct_and_a_tabled_grammar() {
    macro_rules! calc_session {
        ($grammar:ident) => {{
            use $grammar::semantics::Progress;
            let mut agreed = 0;
            for text in ["[1, (2 + 3)]", "1", "((((1))))", "[]", "[1, 2, [3, 4], (5 + 6)]", "1 + 2 + 3"] {
                let scan = $grammar::token::structural(text).expect("lexes");
                let mut by_batch = calc();
                let batch = $grammar::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
                let mut by_session = calc();
                let (mut session, said) = session_over!($grammar, text, scan, by_session, |s: &Calc| s.reductions);
                assert_eq!(said.last().map(|s| s.0), Some(Progress::Finished), "{text}: {said:?}");
                assert_eq!(session.take_root(), batch, "{text}");
                assert_eq!(by_session.reductions, by_batch.reductions, "{text}");
                // No action, so no output: a token asked for once each,
                // and the root's reductions are the batch's by the end.
                assert_eq!(said.iter().filter(|s| s.0 == Progress::NeedInput).count(), scan.kinds.len(), "{text}");
                assert!(said.iter().all(|s| s.0 != Progress::Output), "{text}");
                assert_eq!(said.last().map(|s| s.1), Some(by_batch.reductions), "{text}");
                agreed += 1;
            }
            agreed
        }};
    }
    assert_eq!(calc_session!(values), 6);
    assert_eq!(calc_session!(tabled), 6);
}

#[test]
fn a_session_pauses_once_after_a_positioned_action_and_resumes_without_replay() {
    macro_rules! positioned_session {
        ($grammar:ident) => {{
            let expected = vec![("num", 0..1), ("head", 0..3), ("add", 0..5)];
            assert_session_matches_batch!($grammar, "1 + 2", Moves { events: Vec::new(), fail_head: false }, ["head"], Moves);
            // The walk, step by step: `1` is shifted, the number said
            // with it; `+` is shifted; `2` looked at makes the action,
            // which is the stop; `Pending` shifts the `2`; the end makes
            // the addition.
            let text = "1 + 2";
            let scan = $grammar::token::structural(text).unwrap();
            let mut state = Moves { events: Vec::new(), fail_head: false };
            let (mut session, said) = session_over!($grammar, text, scan, state, |s: &Moves| s.events.clone());
            assert_eq!(steps_of!(said), "NeedInput NeedInput Output NeedInput Finished", "{said:?}");
            // The number is a unit rule, said with the shift of `1`; the
            // `+` is shifted, and makes nothing.
            assert_eq!(said[0].1, [expected[0].clone()]);
            assert_eq!(said[1].1, [expected[0].clone()]);
            // The action's output is a stop of its own: the method has
            // run, and nothing after it has. The `2` is the addition's
            // own terminal, and makes nothing when shifted.
            assert_eq!(said[2].1, [expected[0].clone(), expected[1].clone()]);
            assert_eq!(said[3].1, [expected[0].clone(), expected[1].clone()]);
            assert_eq!(said[4].1, expected);
            assert_eq!(state.events, said[4].1);
            assert_eq!(session.take_root(), Own("12".to_string()));
            assert_session_matches_batch!($grammar, "7 + 8 + 9", Moves { events: Vec::new(), fail_head: false }, ["head"], Moves);
        }};
    }
    positioned_session!(positioned);
    positioned_session!(positioned_tables);
    // The direct and the tabled session say the same steps.
    let text = "1 + 2 + 3";
    let scan = positioned::token::structural(text).unwrap();
    let (_, direct) = session_over!(positioned, text, scan, Moves { events: Vec::new(), fail_head: false }, |_: &Moves| ());
    let scan = positioned_tables::token::structural(text).unwrap();
    let (_, tabled) = session_over!(positioned_tables, text, scan, Moves { events: Vec::new(), fail_head: false }, |_: &Moves| ());
    assert_eq!(steps_of!(direct), steps_of!(tabled));
}

#[test]
fn a_session_stops_at_every_action_of_a_production_and_not_at_other_reductions() {
    // Actions before, between and after the atoms, and in the nested
    // rule; the numbers and the list are ordinary reductions, which go
    // on inside a step.
    assert_session_matches_batch!(nested, "1 2 3", Nested { events: Vec::new(), fail_middle: false }, ["before", "make", "middle", "after", "last"], Nested);
    let text = "1 2 3";
    let scan = nested::token::structural(text).unwrap();
    let (_, said) = session_over!(nested, text, scan, Nested { events: Vec::new(), fail_middle: false }, |s: &Nested| s.events.clone());
    // Before anything is taken, the empty `@before`; then `@make` before
    // each atom, and the actions after the atoms before it; the numbers
    // and the list go on inside the steps that say them.
    assert_eq!(
        steps_of!(said),
        "Output Output NeedInput Output Output NeedInput Output Output NeedInput Output Finished",
        "{said:?}"
    );
    // Every output's last event is an action's, and a step that asks
    // for a token made nothing: the events are those of the stop before.
    for (before, (progress, events)) in said.iter().enumerate() {
        if format!("{progress:?}") == "Output" {
            assert!(matches!(events.last().map(|e| e.0), Some("before" | "make" | "middle" | "after" | "last")), "{progress:?}: {events:?}");
        } else if format!("{progress:?}") == "NeedInput" {
            assert_eq!(events, &said[before - 1].1, "{progress:?}: {events:?}");
        }
    }
    // The first stop is the empty `@before`, before any token is taken.
    assert_eq!(said[0].1, vec![("before", 0..0)]);
}

#[test]
fn a_session_keeps_option_list_group_and_right_recursive_actions_as_the_batch_does() {
    assert_session_matches_batch!(collections, "(1, 2, 3)", Collections { events: Vec::new() }, ["items", "optional"], Collections);
    assert_session_matches_batch!(collections, "4", Collections { events: Vec::new() }, ["items", "optional"], Collections);
    assert_session_matches_batch!(grouped, "1", Grouped { events: Vec::new() }, ["done"], Grouped);
    assert_session_matches_batch!(grouped, "x", Grouped { events: Vec::new() }, ["done"], Grouped);
    assert_session_matches_batch!(right_actions, "1 :: 2 :: 3", RightActions { events: Vec::new() }, ["tail"], RightActions);
    assert_session_matches_batch!(right_actions, "7", RightActions { events: Vec::new() }, ["tail"], RightActions);
    assert_session_matches_batch!(positioned, "1 + 2 + 3", Moves { events: Vec::new(), fail_head: false }, ["head"], Moves);
    assert_session_matches_batch!(positioned_tables, "1 + 2 + 3", Moves { events: Vec::new(), fail_head: false }, ["head"], Moves);
    // No action at all: a `Vec` of move-only values, the batch's root
    // from a session.
    for text in ["a; b c d", "x", "(a, b,)", "(a)"] {
        let scan = names::token::structural(text).expect("lexes");
        let mut by_batch = Collector;
        let batch = names::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
        let (mut session, said) = session_over!(names, text, scan, Collector, |_: &Collector| ());
        assert!(steps_of!(said).ends_with("Finished"), "{text}: {said:?}");
        assert_eq!(session.take_root(), batch, "{text}");
    }
}

#[test]
fn a_session_through_frames_keeps_empty_and_right_recursive_actions_as_the_batch_does() {
    assert_session_matches_batch!(around, "a b c", Around { events: Vec::new() }, [], Around);
    assert_session_matches_batch!(chain, "x y", Chain { events: Vec::new() }, ["head"], Chain);
    assert_session_matches_batch!(chain, "", Chain { events: Vec::new() }, ["head"], Chain);
    // The empty production's reduction is the next token's to decide: the
    // steps that ask for a token made nothing past the shift before them.
    let text = "b";
    let scan = around::token::structural(text).unwrap();
    let (_, said) = session_over!(around, text, scan, Around { events: Vec::new() }, |s: &Around| s.events.clone());
    assert_eq!(steps_of!(said), "NeedInput Finished", "{said:?}");
    assert_eq!(said[0].1, [("none", 0..0), ("b", 0..1)]);
    assert_eq!(said[1].1, [("none", 0..0), ("b", 0..1), ("post", 1..1), ("doc", 0..1)]);
    // The action of no symbol at the recursion's head is a stop before the
    // item is read, at each level.
    let text = "x y";
    let scan = chain::token::structural(text).unwrap();
    let (_, said) = session_over!(chain, text, scan, Chain { events: Vec::new() }, |s: &Chain| s.events.clone());
    // The end is the rule's own production's, not an action's: made with
    // the two reductions over it in the last step.
    assert_eq!(steps_of!(said), "Output NeedInput Output NeedInput Finished", "{said:?}");
    assert_eq!(said[0].1, [("head", 0..0)]);
    assert_eq!(said[3].1, [("head", 0..0), ("id", 0..1), ("head", 1..1), ("id", 2..3)]);
    assert_eq!(said[4].1, [("head", 0..0), ("id", 0..1), ("head", 1..1), ("id", 2..3), ("nil", 3..3), ("cons", 2..3), ("cons", 0..3)]);
    // A token the grammar refuses, after the reductions before it.
    let text = "a a";
    let scan = around::token::structural(text).unwrap();
    let mut by_batch = Around { events: Vec::new() };
    let batch = around::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
    let (session, said) = session_over!(around, text, scan, Around { events: Vec::new() }, |s: &Around| s.events.clone());
    assert!(steps_of!(said).ends_with("Error"), "{said:?}");
    assert_eq!(session.error(), Some(&batch), "{text}");
}

#[test]
fn a_session_refuses_syntax_as_the_batch_does_and_says_it_again() {
    macro_rules! refused {
        ($grammar:ident, $text:expr, $init:expr, $state:ty) => {{
            use $grammar::semantics::Progress;
            let text = $text;
            let scan = $grammar::token::structural(text).expect("lexes");
            let mut by_batch = $init;
            let batch = $grammar::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
            let mut by_session = $init;
            let (mut session, said) = session_over!($grammar, text, scan, by_session, |s: &$state| s.events.clone());
            assert_eq!(said.last().map(|s| s.0), Some(Progress::Error), "{text}: {said:?}");
            assert_eq!(by_session.events, by_batch.events, "{text}");
            assert_eq!(session.error(), Some(&batch), "{text}");
            assert_eq!(session.take_error(), batch, "{text}");
            assert_eq!(session.error(), None, "{text}: taken");
            // Refused for good: whatever it is given, the same word, and
            // no method runs.
            let before = by_session.events.len();
            for input in [
                $grammar::semantics::Input::Pending,
                $grammar::semantics::Input::Eof,
                $grammar::semantics::Input::Token(scan.kinds[0]),
            ] {
                assert_eq!(session.advance(input, &mut by_session), Progress::Error, "{text}");
            }
            assert_eq!(by_session.events.len(), before, "{text}");
        }};
    }
    refused!(positioned, "1 + 2 +", Moves { events: Vec::new(), fail_head: false }, Moves);
    refused!(positioned_tables, "1 + 2 +", Moves { events: Vec::new(), fail_head: false }, Moves);
    refused!(nested, "1 2", Nested { events: Vec::new(), fail_middle: false }, Nested);
    // The words are the tree's, as the batch's are.
    let scan = positioned::token::structural("1 + 2 +").unwrap();
    let (mut session, _) = session_over!(positioned, "1 + 2 +", scan, Moves { events: Vec::new(), fail_head: false }, |_: &Moves| ());
    assert_eq!(session.take_error().to_string(), positioned::parse("1 + 2 +").unwrap_err().to_string());

    // A rule's grammar, without actions: the number reduced before the
    // refusal, as the batch has it.
    for text in ["[", "1 +", "]", "1 + + 2"] {
        let scan = values::token::structural(text).expect("lexes");
        let mut by_batch = calc();
        let batch = values::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
        let mut by_session = calc();
        let (session, said) = session_over!(values, text, scan, by_session, |s: &Calc| s.reductions);
        assert!(steps_of!(said).ends_with("Error"), "{text}: {said:?}");
        assert_eq!(session.error(), Some(&batch), "{text}");
        assert_eq!(by_session.reductions, by_batch.reductions, "{text}");
        assert_eq!(said.last().map(|s| s.1), Some(by_batch.reductions), "{text}");
    }
}

#[test]
fn a_session_fails_fast_where_the_batch_gives_a_syntax_error_priority() {
    use positioned::semantics::Progress;
    // A method's error is the session's last word: said by the step that
    // would have stopped at the action, and nothing after it runs.
    let text = "1 + 2 +";
    let scan = positioned::token::structural(text).unwrap();
    let mut by_batch = Moves { events: Vec::new(), fail_head: true };
    let batch = positioned::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
    assert!(matches!(batch, positioned::semantics::Error::Syntax(_)));
    // The batch walks on past the finding, so the walk finds the missing
    // operand; no other method runs after it, by either.
    assert_eq!(by_batch.events, [("num", 0..1), ("head", 0..3)]);
    let mut by_session = Moves { events: Vec::new(), fail_head: true };
    let (mut session, said) = session_over!(positioned, text, scan, by_session, |s: &Moves| s.events.clone());
    assert_eq!(steps_of!(said), "NeedInput NeedInput Error", "{said:?}");
    assert_eq!(by_session.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.error(), Some(&positioned::semantics::Error::Semantic("head refused")));
    assert_eq!(session.take_error(), positioned::semantics::Error::Semantic("head refused"));
    // The same error by the batch where the syntax is whole.
    for text in ["1 + 2", "1 + 2 + 3"] {
        let scan = positioned::token::structural(text).unwrap();
        let mut by_batch = Moves { events: Vec::new(), fail_head: true };
        let batch = positioned::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
        let mut by_session = Moves { events: Vec::new(), fail_head: true };
        let (session, said) = session_over!(positioned, text, scan, by_session, |s: &Moves| s.events.clone());
        assert_eq!(said.last().map(|s| s.0), Some(Progress::Error), "{text}");
        assert_eq!(session.error(), Some(&batch), "{text}");
        assert_eq!(by_session.events, by_batch.events, "{text}");
    }
    // Mid-production: the actions before the failing one ran, the ones
    // after it did not.
    let text = "1 2 3";
    let scan = nested::token::structural(text).unwrap();
    let mut by_session = Nested { events: Vec::new(), fail_middle: true };
    let (session, said) = session_over!(nested, text, scan, by_session, |s: &Nested| s.events.clone());
    // Said by the step that would have stopped at the action.
    assert_eq!(steps_of!(said), "Output Output NeedInput Error", "{said:?}");
    assert_eq!(by_session.events, [("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1)]);
    assert_eq!(session.error().map(|e| e.to_string()), Some("middle refused".to_string()));
    // Tables too: the same steps, and the finding at once.
    let text = "1 + 2 +";
    let scan = positioned_tables::token::structural(text).unwrap();
    let mut by_batch = Moves { events: Vec::new(), fail_head: true };
    let batch = positioned_tables::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
    assert!(matches!(batch, positioned_tables::semantics::Error::Syntax(_)));
    let mut by_session = Moves { events: Vec::new(), fail_head: true };
    let (session, said) = session_over!(positioned_tables, text, scan, by_session, |s: &Moves| s.events.clone());
    assert_eq!(steps_of!(said), "NeedInput NeedInput Error", "{said:?}");
    assert_eq!(by_session.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.error().map(|e| e.to_string()), Some("head refused".to_string()));
}

#[test]
fn a_session_takes_the_root_and_is_reset_and_reused() {
    use values::semantics::{Input, Progress};
    let texts = ["[1, (2 + 3)]", "1 + 2 + 3", "[", "7"];
    let scans: Vec<_> = texts.iter().map(|text| values::token::structural(text).unwrap()).collect();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(texts[0], &scans[0].spans);
    // To the end, step by step as a caller would: the token asked for,
    // then the end; the root taken once.
    let mut state = calc();
    let mut input = Input::Token(scans[0].kinds[0]);
    let mut asked = 0;
    loop {
        match session.advance(input, &mut state) {
            Progress::NeedInput => {
                asked += 1;
                input = match scans[0].kinds.get(session.position()) {
                    Some(&kind) => Input::Token(kind),
                    None => Input::Eof,
                }
            }
            Progress::Finished => break,
            Progress::Output => input = Input::Pending,
            Progress::Error => panic!("refused"),
        }
    }
    assert_eq!(asked, scans[0].kinds.len());
    assert_eq!(session.position(), scans[0].kinds.len());
    assert_eq!(state.reductions, 5);
    assert_eq!(session.take_root(), 6);
    // After the end it says so again, whatever it is given, and takes nothing.
    for input in [Input::Pending, Input::Eof, Input::Token(scans[0].kinds[0])] {
        assert_eq!(session.advance(input, &mut state), Progress::Finished);
    }
    assert_eq!((state.reductions, session.position()), (5, scans[0].kinds.len()));
    // Reset: another input, with its own scan, and the same session.
    session.reset(texts[1], &scans[1].spans);
    assert_eq!(session.position(), 0);
    assert_eq!(session.error(), None);
    let mut state = calc();
    let (mut session, said) = session_over!(values, texts[1], scans[1], state, |s: &Calc| s.reductions);
    assert!(steps_of!(said).ends_with("Finished"), "{said:?}");
    assert_eq!((state.reductions, session.position()), (3, scans[1].kinds.len()));
    assert_eq!(session.take_root(), 6);
    // A refusal, then the start again; the error is the batch's.
    session.reset(texts[2], &scans[2].spans);
    let mut state = calc();
    let (mut session, said) = session_over!(values, texts[2], scans[2], state, |s: &Calc| s.reductions);
    assert_eq!(said.last().map(|s| format!("{:?}", s.0)), Some("Error".to_string()));
    assert_eq!(state.reductions, 0);
    let mut by_batch = calc();
    let batch = values::semantics::parse_tokens(texts[2], &scans[2].spans, &scans[2].kinds, &mut by_batch).unwrap_err();
    assert_eq!(session.take_error(), batch);
    session.reset(texts[3], &scans[3].spans);
    assert_eq!((session.error(), session.position()), (None, 0));
    let mut state = calc();
    let (mut session, said) = session_over!(values, texts[3], scans[3], state, |s: &Calc| s.reductions);
    // The number is made with its shift, before the end is asked for.
    assert_eq!(said, vec![(Progress::NeedInput, 1), (Progress::Finished, 1)]);
    assert_eq!(session.take_root(), 7);
}

#[test]
#[should_panic(expected = "the root is taken after `Progress::Finished`")]
fn the_root_is_not_taken_before_the_end() {
    let text = "1";
    let scan = values::token::structural(text).unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(text, &scan.spans);
    let _ = session.take_root();
}

#[test]
#[should_panic(expected = "the root was taken")]
fn the_root_is_taken_once() {
    use values::semantics::{Input, Progress};
    let text = "1";
    let scan = values::token::structural(text).unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(text, &scan.spans);
    let mut state = calc();
    assert_eq!(session.advance(Input::Token(scan.kinds[0]), &mut state), Progress::NeedInput);
    assert_eq!(session.advance(Input::Eof, &mut state), Progress::Finished);
    assert_eq!(session.take_root(), 1);
    let _ = session.take_root();
}

#[test]
#[should_panic(expected = "an error is taken after `Progress::Error`")]
fn an_error_is_not_taken_before_the_end() {
    use values::semantics::Input;
    let text = "1";
    let scan = values::token::structural(text).unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(text, &scan.spans);
    let mut state = calc();
    let _ = session.advance(Input::Pending, &mut state);
    let _ = session.take_error();
}

#[test]
#[should_panic(expected = "the error was taken")]
fn an_error_is_taken_once() {
    let text = "[";
    let scan = values::token::structural(text).unwrap();
    let mut state = calc();
    let (mut session, _) = session_over!(values, text, scan, state, |s: &Calc| s.reductions);
    let _ = session.take_error();
    let _ = session.take_error();
}

#[test]
#[should_panic(expected = "a token is given only once the parser has asked for input")]
fn a_session_is_given_a_token_only_when_it_asks_after_an_output() {
    use positioned::semantics::{Input, Progress};
    let text = "1 + 2";
    let scan = positioned::token::structural(text).unwrap();
    let mut session: positioned::semantics::Parser<'_, '_, Moves> = positioned::semantics::Parser::new(text, &scan.spans);
    let mut state = Moves { events: Vec::new(), fail_head: false };
    assert_eq!(session.advance(Input::Token(scan.kinds[0]), &mut state), Progress::NeedInput);
    assert_eq!(session.advance(Input::Token(scan.kinds[1]), &mut state), Progress::NeedInput);
    // The action's stop, with `2` kept as what made it: a token now is a
    // second one for the same position; `Pending` goes on to shift it.
    assert_eq!(session.advance(Input::Token(scan.kinds[2]), &mut state), Progress::Output);
    session.advance(Input::Token(scan.kinds[2]), &mut state);
}

#[test]
fn a_session_of_an_empty_input_and_the_end_of_input() {
    use collections::semantics::Progress;
    // The empty input is the empty option, and its action a stop.
    assert_session_matches_batch!(collections, "", Collections { events: Vec::new() }, ["items", "optional"], Collections);
    let scan = collections::token::structural("").unwrap();
    let (_, said) = session_over!(collections, "", scan, Collections { events: Vec::new() }, |s: &Collections| s.events.clone());
    assert_eq!(said, vec![(Progress::Output, vec![("optional", 0..0)]), (Progress::Finished, vec![("optional", 0..0), ("opt", 0..0)])]);
    // A grammar whose start is not empty refuses it as the batch does,
    // before any token.
    for text in ["", " "] {
        let scan = values::token::structural(text).unwrap();
        let mut by_batch = calc();
        let batch = values::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
        let mut by_session = calc();
        let (session, said) = session_over!(values, text, scan, by_session, |s: &Calc| s.reductions);
        assert_eq!(said, vec![(values::semantics::Progress::Error, 0)], "{text:?}");
        assert_eq!(session.error(), Some(&batch), "{text:?}");
        assert_eq!(session.position(), 0);
    }
    // `Pending` with nothing kept asks for the token again, and goes on.
    let text = "1";
    let scan = values::token::structural(text).unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(text, &scan.spans);
    let mut state = calc();
    assert_eq!(session.advance(values::semantics::Input::Pending, &mut state), values::semantics::Progress::NeedInput);
    assert_eq!(session.position(), 0);
    assert_eq!(session.advance(values::semantics::Input::Token(scan.kinds[0]), &mut state), values::semantics::Progress::NeedInput);
    assert_eq!(session.position(), 1);
    assert_eq!(session.advance(values::semantics::Input::Eof, &mut state), values::semantics::Progress::Finished);
    assert_eq!((state.reductions, session.position()), (1, 1));
    assert_eq!(session.take_root(), 1);
}

#[test]
fn a_session_keeps_the_nesting_limit_as_the_batch_finds_it() {
    for depth in 0..=6 {
        let text = format!("{}5{}", "(".repeat(depth), ")".repeat(depth));
        let scan = bounded::token::structural(&text).unwrap();
        let mut by_batch = calc();
        let batch = bounded::semantics::parse_tokens(&text, &scan.spans, &scan.kinds, &mut by_batch);
        let mut by_session = calc();
        let (mut session, said) = session_over!(bounded, &text, scan, by_session, |s: &Calc| s.reductions);
        match &batch {
            Ok(root) => {
                assert!(steps_of!(said).ends_with("Finished"), "depth {depth}: {said:?}");
                assert_eq!(session.take_root(), *root, "depth {depth}");
            }
            Err(error) => {
                assert!(steps_of!(said).ends_with("Error"), "depth {depth}: {said:?}");
                assert_eq!(session.error(), Some(error), "depth {depth}");
                let bounded::semantics::Error::Syntax(syntax) = error else { panic!("depth {depth}") };
                assert_eq!(syntax.kind(), &ErrorKind::Limit { what: "nesting", limit: 4 }, "depth {depth}");
            }
        }
        assert_eq!(by_session.reductions, by_batch.reductions, "depth {depth}");
    }
    // Too deep and wrong: refused as wrong, before the limit, by both.
    let text = "((((((5";
    let scan = bounded::token::structural(text).unwrap();
    let mut by_batch = calc();
    let batch = bounded::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
    assert!(!matches!(&batch, bounded::semantics::Error::Syntax(e) if matches!(e.kind(), ErrorKind::Limit { .. })));
    let mut by_session = calc();
    let (session, _) = session_over!(bounded, text, scan, by_session, |s: &Calc| s.reductions);
    assert_eq!(session.error(), Some(&batch));
    // Actions add no level, from a session either.
    for (text, ok) in [("(((5)))", true), ("((((5))))", false), ("5", true)] {
        let scan = bounded_actions::token::structural(text).unwrap();
        let mut by_batch = BoundedActions;
        let batch = bounded_actions::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch);
        let (mut session, said) = session_over!(bounded_actions, text, scan, BoundedActions, |_: &BoundedActions| ());
        match (&batch, ok) {
            (Ok(root), true) => {
                assert!(steps_of!(said).ends_with("Finished"), "{text}");
                assert_eq!(session.take_root(), *root, "{text}");
            }
            (Err(error), false) => {
                assert!(steps_of!(said).ends_with("Error"), "{text}");
                assert_eq!(session.error(), Some(error), "{text}");
            }
            _ => panic!("{text}: {batch:?}"),
        }
    }
}

struct Summing(usize);

impl<'i> sum::semantics::Semantics<'i> for Summing {
    type Error = Overflow;
    type Sum = u64;
    fn sum_num(&mut self, _span: Span, text: &str) -> Result<u64, Overflow> {
        self.0 += 1;
        text.parse().map_err(|_| Overflow)
    }
    fn sum_add(&mut self, _span: Span, lhs: u64, rhs: &str) -> Result<u64, Overflow> {
        self.0 += 1;
        lhs.checked_add(rhs.parse().map_err(|_| Overflow)?).ok_or(Overflow)
    }
}

#[test]
fn a_session_of_a_grammar_over_a_lexer_of_its_own() {
    let text = "1 + 2 + 3";
    let scan = toks::lex(text).expect("lexes");
    let mut by_batch = Summing(0);
    let batch = sum::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
    let mut by_session = Summing(0);
    let (mut session, said) = session_over!(sum, text, scan, by_session, |s: &Summing| s.0);
    assert!(steps_of!(said).ends_with("Finished"), "{said:?}");
    assert_eq!(steps_of!(said).matches("NeedInput").count(), scan.kinds.len());
    assert_eq!((by_session.0, session.position()), (3, scan.kinds.len()));
    assert_eq!(session.take_root(), batch);
    // The same refusal as the batch, in the batch's words.
    let text = "1 +";
    let bad = toks::lex(text).expect("lexes");
    let mut by_batch = Summing(0);
    let batch = sum::semantics::parse_tokens(text, &bad.spans, &bad.kinds, &mut by_batch).unwrap_err();
    let mut by_session = Summing(0);
    let (mut session, said) = session_over!(sum, text, bad, by_session, |s: &Summing| s.0);
    assert_eq!(steps_of!(said), "NeedInput NeedInput Error", "{said:?}");
    assert_eq!(session.error(), Some(&batch));
    assert_eq!(session.take_error().to_string(), "expected Num, found end of input inside `sum` at byte 3");
    assert_eq!(by_session.0, 1);
}

// ---- a session that scans its resident input: `Parser::scan`, driven by
// `advance_scan`, which gives the walk its tokens from the lexer's
// `TokenSource` a chunk at a time, then the end, and resumes it after a stop

/// The scanning session of `$grammar` over the resident `$text`, with
/// `$state`: `advance_scan` to the end, as a caller goes on after every
/// `Output`. The session, and in order what each step said with `$snap`
/// of the state as it stood after the step; `NeedInput` is never said.
macro_rules! scanning_over {
    ($grammar:ident, $text:expr, $state:expr, $snap:expr) => {{
        let state = &mut $state;
        let snap = $snap;
        let mut session: $grammar::semantics::Parser<'_, '_, _> = $grammar::semantics::Parser::scan($text);
        let mut said = Vec::new();
        loop {
            let progress = session.advance_scan(state);
            assert_ne!(progress, $grammar::semantics::Progress::NeedInput, "a scanning session asks for no token");
            said.push((progress, snap(&*state)));
            if ::core::matches!(progress, $grammar::semantics::Progress::Finished | $grammar::semantics::Progress::Error) {
                break;
            }
        }
        (session, said)
    }};
}

/// The scanning session of `$grammar` over `$text`, the state `$init`
/// makes and `$snap` of it, must say what the one given its tokens says,
/// `NeedInput` aside: the same stops in the same order, the state the
/// same at each, and the root `parse`'s.
macro_rules! assert_scan_matches_manual {
    ($grammar:ident, $text:expr, $init:expr, $snap:expr) => {{
        let text = $text;
        let scan = $grammar::token::structural(text).expect("lexes");
        let mut by_manual = $init;
        let (mut manual, said) = session_over!($grammar, text, scan, by_manual, $snap);
        let mut by_scan = $init;
        let (mut scanning, scanned) = scanning_over!($grammar, text, by_scan, $snap);
        let stops: Vec<_> = said.iter().filter(|s| s.0 != $grammar::semantics::Progress::NeedInput).collect();
        assert_eq!(stops.len(), scanned.len(), "{text}: {said:?} vs {scanned:?}");
        for (at, ((progress, events), scan_at)) in stops.iter().zip(&scanned).enumerate() {
            assert_eq!((format!("{progress:?}"), events.clone()), (format!("{:?}", scan_at.0), scan_at.1.clone()), "{text}: the stop {at}");
        }
        let root = manual.take_root();
        assert_eq!(scanning.take_root(), root, "{text}");
        assert_eq!($grammar::semantics::parse(text, &mut $init), Ok(root), "{text}");
        assert_eq!(scanning.position(), scan.kinds.len(), "{text}: every token was given");
    }};
}

#[test]
fn a_scanning_session_says_what_the_one_given_its_tokens_does() {
    assert_scan_matches_manual!(values, "[1, (2 + 3)]", calc(), |s: &Calc| s.reductions);
    assert_scan_matches_manual!(values, "1 + 2 + 3", calc(), |s: &Calc| s.reductions);
    assert_scan_matches_manual!(tabled, "[1, 2, [3, 4], (5 + 6)]", calc(), |s: &Calc| s.reductions);
    assert_scan_matches_manual!(positioned, "1 + 2", Moves { events: Vec::new(), fail_head: false }, |s: &Moves| s.events.clone());
    assert_scan_matches_manual!(positioned_tables, "1 + 2 + 3", Moves { events: Vec::new(), fail_head: false }, |s: &Moves| s.events.clone());
    assert_scan_matches_manual!(nested, "1 2 3", Nested { events: Vec::new(), fail_middle: false }, |s: &Nested| s.events.clone());
    assert_scan_matches_manual!(collections, "(1, 2, 3)", Collections { events: Vec::new() }, |s: &Collections| s.events.clone());
    assert_scan_matches_manual!(collections, "4", Collections { events: Vec::new() }, |s: &Collections| s.events.clone());
    assert_scan_matches_manual!(grouped, "1", Grouped { events: Vec::new() }, |s: &Grouped| s.events.clone());
    assert_scan_matches_manual!(right_actions, "1 :: 2 :: 3", RightActions { events: Vec::new() }, |s: &RightActions| s.events.clone());
    assert_scan_matches_manual!(names, "a; b c d", Collector, |_: &Collector| ());
    assert_scan_matches_manual!(bounded, "(((5)))", calc(), |s: &Calc| s.reductions);
    assert_scan_matches_manual!(bounded_actions, "(((5)))", BoundedActions, |_: &BoundedActions| ());
    // `parse` over a grammar whose lexer is its own, from a scan.
    let (mut session, said) = scanning_over!(sum, "1 + 2 + 3", Summing(0), |s: &Summing| s.0);
    assert_eq!(steps_of!(said), "Finished");
    assert_eq!(session.take_root(), 6);
}

#[test]
fn a_scanning_session_stops_after_each_action_and_resumes_by_itself() {
    // `1` is shifted, `+` shifted, `2` looked at makes the action: a
    // stop; the step after shifts the `2` by `Pending`, and the end
    // makes the addition. Tables say the same.
    let text = "1 + 2";
    let mut state = Moves { events: Vec::new(), fail_head: false };
    let (mut session, said) = scanning_over!(positioned, text, state, |s: &Moves| s.events.clone());
    assert_eq!(steps_of!(said), "Output Finished", "{said:?}");
    assert_eq!(said[0].1, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(said[1].1, [("num", 0..1), ("head", 0..3), ("add", 0..5)]);
    assert_eq!(session.take_root(), Own("12".to_string()));
    assert_eq!(session.position(), 3);
    let (_, tabled) = scanning_over!(positioned_tables, text, Moves { events: Vec::new(), fail_head: false }, |_: &Moves| ());
    assert_eq!(steps_of!(tabled), steps_of!(said));
    // Every action of a production is a stop, and the numbers and the
    // list are not: the manual session's stops, in its order.
    let (mut session, said) = scanning_over!(nested, "1 2 3", Nested { events: Vec::new(), fail_middle: false }, |s: &Nested| s.events.clone());
    assert_eq!(steps_of!(said), "Output Output Output Output Output Output Output Finished", "{said:?}");
    assert_eq!(session.take_root(), vec![6]);
    assert_eq!(steps_of!(said).matches("Output").count(), 7);
}

#[test]
fn a_scanning_session_crosses_chunks_and_lands_on_the_end() {
    // A word a token: one chunk is 64, so these end inside a chunk, on
    // its bound, and just past it; the root and the end are the batch's.
    for count in [1usize, 63, 64, 65, 128, 129, 200] {
        let text = vec!["a"; count].join(" ");
        let mut by_parse = Collector;
        let parsed = names::semantics::parse(&text, &mut by_parse).expect("parses");
        let (mut session, said) = scanning_over!(names, &text, Collector, |_: &Collector| ());
        assert_eq!(steps_of!(said), "Finished", "{count}");
        assert_eq!(session.take_root(), parsed, "{count}");
        assert_eq!(session.position(), count, "{count}");
    }
    // Actions across the bound: forty additions are seventy-nine tokens.
    let text = vec!["1"; 40].join(" + ");
    let mut by_parse = Moves { events: Vec::new(), fail_head: false };
    let parsed = positioned::semantics::parse(&text, &mut by_parse).expect("parses");
    let (mut session, said) = scanning_over!(positioned, &text, Moves { events: Vec::new(), fail_head: false }, |s: &Moves| s.events.clone());
    assert_eq!(steps_of!(said).matches("Output").count(), 39, "{said:?}");
    assert!(steps_of!(said).ends_with("Finished"), "{said:?}");
    assert_eq!(session.take_root(), parsed);
    // A list of thirty-one numbers is sixty-three tokens, its action at
    // the end of it; one more is sixty-five.
    for count in [31usize, 32] {
        let text = format!("({})", (1..=count).map(|n| n.to_string()).collect::<Vec<_>>().join(", "));
        let mut by_parse = Collections { events: Vec::new() };
        let parsed = collections::semantics::parse(&text, &mut by_parse).expect("parses");
        let (mut session, said) = scanning_over!(collections, &text, Collections { events: Vec::new() }, |s: &Collections| s.events.clone());
        assert_eq!(steps_of!(said), "Output Finished", "{count}");
        assert_eq!(session.take_root(), parsed, "{count}");
    }
}

#[test]
fn a_scanning_session_of_an_empty_input_and_the_end() {
    // The empty input is the empty option, its action a stop, then the end.
    let (mut session, said) = scanning_over!(collections, "", Collections { events: Vec::new() }, |s: &Collections| s.events.clone());
    assert_eq!(steps_of!(said), "Output Finished", "{said:?}");
    assert_eq!(session.take_root(), String::new());
    assert_eq!(session.position(), 0);
    // Said again after the end, whatever the caller does, and nothing
    // more is scanned or run.
    let mut state = Collections { events: Vec::new() };
    let mut session: collections::semantics::Parser<'_, '_, Collections> = collections::semantics::Parser::scan("");
    assert_eq!(session.advance_scan(&mut state), collections::semantics::Progress::Output);
    assert_eq!(session.advance_scan(&mut state), collections::semantics::Progress::Finished);
    for _ in 0..3 {
        assert_eq!(session.advance_scan(&mut state), collections::semantics::Progress::Finished);
    }
    assert_eq!(state.events, [("optional", 0..0), ("opt", 0..0)]);
    assert_eq!(session.take_root(), String::new());
    // A start that is not empty refuses it as `parse` does.
    let text = "";
    let mut by_parse = calc();
    let error = values::semantics::parse(text, &mut by_parse).unwrap_err();
    let mut state = calc();
    let (mut session, said) = scanning_over!(values, text, state, |s: &Calc| s.reductions);
    assert_eq!(steps_of!(said), "Error", "{said:?}");
    assert_eq!(session.take_error(), error);
    assert_eq!(state.reductions, 0);
}

struct Notes {
    events: Vec<Event>,
    fail_head: bool,
}

impl<'i> noted::semantics::Semantics<'i> for Notes {
    type Error = &'static str;
    type Value = String;
    type Head = String;

    fn value_num(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("num", span));
        Ok(text.to_string())
    }

    fn head(&mut self, span: Span, lhs: String) -> Result<String, Self::Error> {
        self.events.push(event("head", span));
        if self.fail_head {
            return Err("head refused");
        }
        Ok(lhs)
    }

    fn value_add(&mut self, span: Span, head: String, rhs: &str) -> Result<String, Self::Error> {
        self.events.push(event("add", span));
        Ok(format!("{head}{rhs}"))
    }

    fn value_text(&mut self, span: Span, chars: Vec<&str>) -> Result<String, Self::Error> {
        self.events.push(event("text", span));
        Ok(chars.concat())
    }
}

impl<'i> quoted::semantics::Semantics<'i> for Notes {
    type Error = &'static str;
    type Value = String;
    type Begin = u8;

    fn begin(&mut self, span: Span) -> Result<u8, Self::Error> {
        self.events.push(event("begin", span));
        Ok(0)
    }

    fn value_num(&mut self, span: Span, text: &str) -> Result<String, Self::Error> {
        self.events.push(event("num", span));
        Ok(text.to_string())
    }

    fn value_text(&mut self, span: Span, _begin: u8, chars: Vec<&str>) -> Result<String, Self::Error> {
        self.events.push(event("text", span));
        Ok(chars.concat())
    }
}

#[test]
fn a_scanning_session_filters_ignored_tokens_and_judges_the_end_inside_a_mode() {
    // Comments are no rule's: the spans the reductions see are those of
    // the tokens that are, and the root is `parse`'s.
    for text in ["1 + /* x */ 2", "1 + /**/ 2", "1 + 2 # hi", "\"a # b\" # /* c */", "1 # /* x", "1 /* x */ # y", "\"\"#", "\"a\"#"] {
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let parsed = noted::semantics::parse(text, &mut by_parse).expect("parses");
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(noted, text, state, |s: &Notes| s.events.clone());
        assert!(steps_of!(said).ends_with("Finished"), "{text}: {said:?}");
        assert_eq!(session.take_root(), parsed, "{text}");
        assert_eq!(state.events, by_parse.events, "{text}");
    }
    // The whole input is a comment, the last token one no rule sees: the
    // end inside the mode is whole, and the grammar refuses the rest as
    // `parse` does.
    for text in ["1 + 2 #", "1 + #", "#"] {
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let parsed = noted::semantics::parse(text, &mut by_parse);
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(noted, text, state, |s: &Notes| s.events.clone());
        match &parsed {
            Ok(root) => {
                assert_eq!(session.take_root(), *root, "{text}");
                assert_eq!(state.events, by_parse.events, "{text}");
            }
            Err(error) => {
                assert_eq!(session.take_error(), *error, "{text}");
            }
        }
        let _ = said;
    }
    // The end inside a string is refused as the whole scan refuses it:
    // one mode, the token before the end one the rules see. (A string
    // where the walk refuses its opening is the walk's refusal first, as
    // `7 "x` is to `quoted` below.)
    for text in ["\"ab", "\"a", "\"", "\"x y"] {
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let error = noted::semantics::parse(text, &mut by_parse).unwrap_err();
        assert_eq!(error.to_string(), format!("the input ends inside 1 mode at byte {}", text.len()), "{text}");
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(noted, text, state, |s: &Notes| s.events.clone());
        assert_eq!(steps_of!(said), "Error", "{text}: {said:?}");
        assert_eq!(session.take_error(), error, "{text}");
        assert_eq!(state.events, by_parse.events, "{text}: no action over a string the mode left open");
    }
}

#[test]
fn a_scanning_session_says_a_lex_error_after_the_tokens_before_it() {
    // The lexer refuses the `@`: after the tokens it made before, which
    // the walk took, and the actions over them, which are not run again.
    for (text, before) in [("1 + 2 @", vec![("num", 0..1), ("head", 0..3), ("add", 0..5)]), ("1 + 2 + 3 @", Vec::<Event>::new()), ("@", Vec::new())] {
        let _ = before;
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let error = noted::semantics::parse(text, &mut by_parse).unwrap_err();
        assert!(matches!(error, noted::semantics::Error::Syntax(_)));
        assert!(by_parse.events.is_empty(), "the whole scan refuses before any action: {text}");
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(noted, text, state, |s: &Notes| s.events.clone());
        assert!(steps_of!(said).ends_with("Error"), "{text}: {said:?}");
        assert_eq!(session.take_error(), error, "{text}");
    }
    // Step by step: the addition's action is a stop before the error,
    // and nothing after the error runs.
    let mut state = Notes { events: Vec::new(), fail_head: false };
    let mut session: noted::semantics::Parser<'_, '_, Notes> = noted::semantics::Parser::scan("1 + 2 @");
    assert_eq!(session.advance_scan(&mut state), noted::semantics::Progress::Output);
    assert_eq!(state.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.position(), 2);
    assert_eq!(session.advance_scan(&mut state), noted::semantics::Progress::Error);
    assert_eq!(state.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.position(), 3);
    for _ in 0..3 {
        assert_eq!(session.advance_scan(&mut state), noted::semantics::Progress::Error);
    }
    assert_eq!(state.events.len(), 2);
    assert!(session.error().is_some());
    // A block comment nothing ends is the lexer's refusal too, after the
    // tokens before it: the number and the action ran, and the addition
    // did not.
    let text = "1 + 2 /* never";
    let mut by_parse = Notes { events: Vec::new(), fail_head: false };
    let error = noted::semantics::parse(text, &mut by_parse).unwrap_err();
    let mut state = Notes { events: Vec::new(), fail_head: false };
    let (mut session, said) = scanning_over!(noted, text, state, |s: &Notes| s.events.clone());
    assert_eq!(steps_of!(said), "Output Error", "{said:?}");
    assert_eq!(state.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.take_error(), error);
    assert_eq!(error.to_string(), "expected '\\x00'..='\\x7f' or '\\xc2'..='\\xf4', found end of input at byte 6");
}

#[test]
fn a_scanning_session_refuses_a_mode_left_open_as_structural_does() {
    // Nothing is ignored here, so the end inside the string is the
    // lexer's own `Unclosed`, said as `structural` says it, once the
    // tokens before it were given: the action over the string's opening
    // is a stop before the error, and is not run again.
    for text in ["\"abc", "\"a"] {
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let error = quoted::semantics::parse(text, &mut by_parse).unwrap_err();
        assert_eq!(error.to_string(), format!("the input ends inside 1 mode at byte {}", text.len()), "{text}");
        assert!(by_parse.events.is_empty(), "{text}: the whole scan refuses before any action");
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(quoted, text, state, |s: &Notes| s.events.clone());
        assert_eq!(steps_of!(said), "Output Error", "{text}: {said:?}");
        assert_eq!(state.events, [("begin", 0..0)], "{text}");
        assert_eq!(session.take_error(), error, "{text}");
        // The opening and the text were given, the end refused.
        let whole = quoted::token::structural_open(text).expect("lexes").0.kinds.len();
        assert_eq!(session.position(), whole, "{text}");
    }
    // A whole string is a value, its action a stop before it.
    for (text, root) in [("\"abc\"", "abc"), ("\"\"", "")] {
        let mut by_parse = Notes { events: Vec::new(), fail_head: false };
        let parsed = quoted::semantics::parse(text, &mut by_parse).expect("parses");
        assert_eq!(parsed, root, "{text}");
        let mut state = Notes { events: Vec::new(), fail_head: false };
        let (mut session, said) = scanning_over!(quoted, text, state, |s: &Notes| s.events.clone());
        assert_eq!(steps_of!(said), "Output Finished", "{text}: {said:?}");
        assert_eq!(session.take_root(), parsed, "{text}");
        assert_eq!(state.events, by_parse.events, "{text}");
    }
    // A string after a whole value: the walk refuses its opening, a token
    // it has, before the scanner comes to the end inside the mode. The
    // batch, which scans the whole input first, says the mode instead.
    let text = "7 \"x";
    let mut state = Notes { events: Vec::new(), fail_head: false };
    let (mut session, said) = scanning_over!(quoted, text, state, |s: &Notes| s.events.clone());
    assert_eq!(steps_of!(said), "Error", "{said:?}");
    assert_eq!(state.events, [("num", 0..1)]);
    assert_eq!(session.take_error().to_string(), "syntax error at byte 2: expected end of input, found `\"`");
    assert_eq!(quoted::semantics::parse(text, &mut Notes { events: Vec::new(), fail_head: false }).unwrap_err().to_string(), "the input ends inside 1 mode at byte 4");
}

#[test]
fn a_scanning_session_fails_fast_on_a_method_and_keeps_syntax_words() {
    let text = "1 + 2";
    let mut by_parse = Moves { events: Vec::new(), fail_head: true };
    let error = positioned::semantics::parse(text, &mut by_parse).unwrap_err();
    let mut state = Moves { events: Vec::new(), fail_head: true };
    let (mut session, said) = scanning_over!(positioned, text, state, |s: &Moves| s.events.clone());
    assert_eq!(steps_of!(said), "Error", "{said:?}");
    assert_eq!(session.take_error(), error);
    assert_eq!(state.events, [("num", 0..1), ("head", 0..3)]);
    // A syntax refusal: the batch's words, and the actions before it.
    let text = "1 + 2 +";
    let mut by_parse = Moves { events: Vec::new(), fail_head: false };
    let error = positioned::semantics::parse(text, &mut by_parse).unwrap_err();
    let mut state = Moves { events: Vec::new(), fail_head: false };
    let (mut session, said) = scanning_over!(positioned, text, state, |s: &Moves| s.events.clone());
    // The one action before the refusal is a stop; the addition is no
    // action, and the end is refused after it.
    assert_eq!(steps_of!(said), "Output Error", "{said:?}");
    assert_eq!(session.take_error(), error);
    assert_eq!(error.to_string(), positioned::parse(text).unwrap_err().to_string());
    // A token the grammar refuses, in the words the tree has for it.
    let text = "[1, 2";
    let error = values::semantics::parse(text, &mut calc()).unwrap_err();
    let mut state = calc();
    let (mut session, _) = scanning_over!(values, text, state, |s: &Calc| s.reductions);
    assert_eq!(session.take_error(), error);
}

#[test]
fn a_scanning_session_is_reset_and_reused_and_turns_from_given_tokens() {
    use values::semantics::Progress;
    let texts = ["[1, (2 + 3)]", "1 + 2 + 3", "[", "7"];
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::scan(texts[0]);
    let mut state = calc();
    assert_eq!(session.advance_scan(&mut state), Progress::Finished);
    assert_eq!((state.reductions, session.position()), (5, 9));
    assert_eq!(session.take_root(), 6);
    // Reset to another resident input: the same session, the room kept.
    session.reset_scan(texts[1]);
    assert_eq!((session.position(), session.error()), (0, None));
    let mut state = calc();
    assert_eq!(session.advance_scan(&mut state), Progress::Finished);
    assert_eq!((state.reductions, session.position()), (3, 5));
    assert_eq!(session.take_root(), 6);
    session.reset_scan(texts[2]);
    let mut state = calc();
    assert_eq!(session.advance_scan(&mut state), Progress::Error);
    let mut by_parse = calc();
    assert_eq!(session.take_error(), values::semantics::parse(texts[2], &mut by_parse).unwrap_err());
    session.reset_scan(texts[3]);
    assert_eq!(session.error(), None);
    let mut state = calc();
    assert_eq!(session.advance_scan(&mut state), Progress::Finished);
    assert_eq!(session.take_root(), 7);
    // Reset from the middle of a chunk, the walk stopped at an action with
    // tokens of the chunk still to give: nothing of the old chunk is
    // given to the new input, whose own tokens come from its own scan.
    let mut session: positioned::semantics::Parser<'_, '_, Moves> = positioned::semantics::Parser::scan("1 + 2 + 3");
    let mut state = Moves { events: Vec::new(), fail_head: false };
    assert_eq!(session.advance_scan(&mut state), positioned::semantics::Progress::Output);
    assert_eq!(session.position(), 2);
    session.reset_scan("7 + 8");
    assert_eq!(session.position(), 0);
    let mut state = Moves { events: Vec::new(), fail_head: false };
    assert_eq!(session.advance_scan(&mut state), positioned::semantics::Progress::Output);
    assert_eq!(state.events, [("num", 0..1), ("head", 0..3)]);
    assert_eq!(session.advance_scan(&mut state), positioned::semantics::Progress::Finished);
    assert_eq!(session.take_root(), Own("78".to_string()));
    assert_eq!(session.position(), 3);
    // A session given its tokens becomes one that scans, and one that
    // scans becomes one given its tokens.
    let scan = values::token::structural(texts[0]).unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new(texts[0], &scan.spans);
    assert_eq!(session.advance(values::semantics::Input::Eof, &mut calc()), Progress::Error);
    session.reset_scan(texts[1]);
    assert_eq!(session.advance_scan(&mut calc()), Progress::Finished);
    assert_eq!(session.take_root(), 6);
    session.reset(texts[0], &scan.spans);
    assert_eq!(session.position(), 0);
    let mut input = values::semantics::Input::Token(scan.kinds[0]);
    let mut state = calc();
    loop {
        match session.advance(input, &mut state) {
            Progress::NeedInput => {
                input = match scan.kinds.get(session.position()) {
                    Some(&kind) => values::semantics::Input::Token(kind),
                    None => values::semantics::Input::Eof,
                }
            }
            Progress::Finished => break,
            Progress::Output => input = values::semantics::Input::Pending,
            Progress::Error => panic!("refused"),
        }
    }
    assert_eq!(session.take_root(), 6);
}

#[test]
#[should_panic(expected = "a session made by `new` is given its tokens; `scan` makes one that scans its own")]
fn a_session_given_its_tokens_does_not_scan() {
    let scan = values::token::structural("1").unwrap();
    let mut session: values::semantics::Parser<'_, '_, Calc> = values::semantics::Parser::new("1", &scan.spans);
    let _ = session.advance_scan(&mut calc());
}

#[test]
fn a_scanning_session_keeps_the_nesting_limit() {
    for (text, deep) in [("(((5)))", false), ("((((5))))", true), ("(((((5)))))", true)] {
        let mut by_parse = calc();
        let parsed = bounded::semantics::parse(text, &mut by_parse);
        let mut state = calc();
        let (mut session, said) = scanning_over!(bounded, text, state, |s: &Calc| s.reductions);
        match (&parsed, deep) {
            (Ok(root), false) => {
                assert_eq!(steps_of!(said), "Finished", "{text}");
                assert_eq!(session.take_root(), *root, "{text}");
            }
            (Err(error), true) => {
                assert_eq!(steps_of!(said), "Error", "{text}: {said:?}");
                assert_eq!(session.take_error(), *error, "{text}");
                assert!(matches!(error, bounded::semantics::Error::Syntax(e) if matches!(e.kind(), ErrorKind::Limit { what: "nesting", limit: 4 })), "{text}");
            }
            _ => panic!("{text}: {parsed:?}"),
        }
        assert_eq!(state.reductions, by_parse.reductions, "{text}");
    }
}

#[test]
fn a_session_may_own_its_spans() {
    use values::semantics::{Input, Progress};
    for text in ["[1, (2 + 3)]", "1 +", "7", "["] {
        let scan = values::token::structural(text).unwrap();
        let (mut given, said_given) = session_over!(values, text, scan, calc(), |s: &Calc| s.reductions);
        let (spans, kinds) = (scan.spans.clone(), scan.kinds.clone());
        let mut owned: values::semantics::Parser<'_, 'static, Calc> = values::semantics::Parser::owned(text, spans);
        let mut state = calc();
        let mut said = Vec::new();
        let mut input = match kinds.first() {
            Some(&kind) => Input::Token(kind),
            None => Input::Eof,
        };
        loop {
            let progress = owned.advance(input, &mut state);
            said.push((progress, state.reductions));
            match progress {
                Progress::NeedInput => {
                    input = match kinds.get(owned.position()) {
                        Some(&kind) => Input::Token(kind),
                        None => Input::Eof,
                    }
                }
                Progress::Output => input = Input::Pending,
                Progress::Finished | Progress::Error => break,
            }
        }
        assert_eq!(said, said_given, "{text}");
        // The spans are the session's own, read as a given session's are.
        for (at, &span) in scan.spans.iter().enumerate() {
            assert_eq!(owned.span_at(at), Some(span), "{text}: token {at}");
        }
        assert_eq!(owned.span_at(scan.spans.len()), None, "{text}: past the last");
        match said.last().map(|s| s.0) {
            Some(Progress::Finished) => assert_eq!(owned.take_root(), given.take_root(), "{text}"),
            Some(Progress::Error) => assert_eq!(owned.take_error(), given.take_error(), "{text}"),
            _ => panic!("{text}: {said:?}"),
        }
    }
}

// ---- `output`: the commits a session stops after, the other methods the
// parse's own, run in regions between the stops

struct ChainOut {
    events: Vec<Event>,
}

impl<'i> chain_out::semantics::Semantics<'i> for ChainOut {
    type Error = &'static str;
    type Chain = ();
    type Head = ();
    type Item = ();

    fn head(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("head", span));
        Ok(())
    }

    fn item_id(&mut self, span: Span, _text: &str) -> Result<(), Self::Error> {
        self.events.push(event("id", span));
        Ok(())
    }

    fn chain_cons(&mut self, span: Span, _head: (), _item: (), _chain: ()) -> Result<(), Self::Error> {
        self.events.push(event("cons", span));
        Ok(())
    }

    fn chain_nil(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("nil", span));
        Ok(())
    }
}

struct NestedOut {
    events: Vec<Event>,
    fail_middle: bool,
    /// The tokens a session told it of, as they were taken.
    told: Vec<(u8, u32)>,
}

impl NestedOut {
    fn told(&mut self, kind: u8, at: u32) {
        self.told.push((kind, at));
    }
}

impl<'i> nested_out::semantics::Semantics<'i> for NestedOut {
    type Error = &'static str;
    type Atom = u8;
    type Make = u8;
    type List = Vec<u8>;
    type Before = u8;
    type Middle = u8;
    type After = u8;
    type Last = u8;

    fn make(&mut self, span: Span) -> Result<u8, Self::Error> {
        self.events.push(event("make", span));
        Ok(0)
    }

    fn atom_number(&mut self, span: Span, made: u8, text: &str) -> Result<u8, Self::Error> {
        self.events.push(event("number", span));
        Ok(made + text.parse::<u8>().unwrap())
    }

    fn before(&mut self, span: Span) -> Result<u8, Self::Error> {
        self.events.push(event("before", span));
        Ok(0)
    }

    fn middle(&mut self, span: Span, before: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("middle", span));
        if self.fail_middle {
            return Err("middle refused");
        }
        Ok(before + atom)
    }

    fn after(&mut self, span: Span, middle: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("after", span));
        Ok(middle + atom)
    }

    fn last(&mut self, span: Span, after: u8, atom: u8) -> Result<u8, Self::Error> {
        self.events.push(event("last", span));
        Ok(after + atom)
    }

    fn list_items(&mut self, span: Span, last: u8) -> Result<Vec<u8>, Self::Error> {
        self.events.push(event("items", span));
        Ok(vec![last])
    }
}

struct Listed {
    events: Vec<Event>,
    /// The tokens a session told it of, as they were taken.
    told: Vec<(u8, u32)>,
}

impl Listed {
    fn told(&mut self, kind: u8, at: u32) {
        self.told.push((kind, at));
    }
}

impl<'i> listed::semantics::Semantics<'i> for Listed {
    type Error = &'static str;
    type Listed = ();
    type Item = ();
    type Seen = ();

    fn seen(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("seen", span));
        Ok(())
    }

    fn item_made(&mut self, span: Span, _seen: (), _text: &str) -> Result<(), Self::Error> {
        self.events.push(event("made", span));
        Ok(())
    }

    fn listed_cons(&mut self, span: Span, _item: (), _rest: ()) -> Result<(), Self::Error> {
        self.events.push(event("cons", span));
        Ok(())
    }

    fn listed_nil(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("nil", span));
        Ok(())
    }
}

/// The events of `listed` over `count` items, each `seen` before it is
/// read and `made` as it is, the end after them and a `cons` a item from
/// the last back.
fn listed_events(count: usize) -> Vec<Event> {
    let mut events = Vec::new();
    for at in 0..count {
        // The `seen` before an item is where the one before it ended.
        let before = at.saturating_sub(1) * 2 + 1;
        events.extend([("seen", before..before), ("made", at * 2..at * 2 + 1)]);
    }
    for item in (0..count).rev() {
        events.push(("cons", item * 2..count * 2 - 1));
    }
    if count == 0 {
        return vec![("nil", 0..0)];
    }
    events.insert(count * 2, ("nil", count * 2 - 1..count * 2 - 1));
    events
}

#[test]
fn a_session_stops_only_at_the_output_methods_and_the_others_run_inside_its_steps() {
    // The batch's events are the same as without `output`; the stops are
    // the named methods' only.
    for (text, events) in [
        ("", vec![("nil", 0..0)]),
        ("x", vec![("head", 0..0), ("id", 0..1), ("nil", 1..1), ("cons", 0..1)]),
        ("x y", vec![("head", 0..0), ("id", 0..1), ("head", 1..1), ("id", 2..3), ("nil", 3..3), ("cons", 2..3), ("cons", 0..3)]),
        ("x y z", vec![("head", 0..0), ("id", 0..1), ("head", 1..1), ("id", 2..3), ("head", 3..3), ("id", 4..5), ("nil", 5..5), ("cons", 4..5), ("cons", 2..5), ("cons", 0..5)]),
    ] {
        let expected: Vec<Event> = events;
        assert_frames_agree!(chain_out, text, ChainOut { events: Vec::new() }, expected);
        assert_session_matches_batch!(chain_out, text, ChainOut { events: Vec::new() }, ["head"], ChainOut);
        assert_scan_matches_manual!(chain_out, text, ChainOut { events: Vec::new() }, |s: &ChainOut| s.events.clone());
    }
    for (text, events) in [
        ("1 2 3", vec![("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1), ("make", 1..1), ("number", 2..3), ("after", 0..3), ("make", 3..3), ("number", 4..5), ("last", 0..5), ("items", 0..5)]),
        ("1 2 3 4", vec![("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1), ("make", 1..1), ("number", 2..3), ("after", 0..3), ("make", 3..3), ("number", 4..5)]),
    ] {
        let expected: Vec<Event> = events;
        assert_frames_agree!(nested_out, text, NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() }, expected);
    }
    assert_session_matches_batch!(nested_out, "1 2 3", NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() }, ["before", "last"], NestedOut);
    for (count, text) in [(0, ""), (1, "x"), (2, "x y"), (3, "x y z")] {
        assert_frames_agree!(listed, text, Listed { events: Vec::new(), told: Vec::new() }, listed_events(count));
        assert_session_matches_batch!(listed, text, Listed { events: Vec::new(), told: Vec::new() }, ["made"], Listed);
        assert_scan_matches_manual!(listed, text, Listed { events: Vec::new(), told: Vec::new() }, |s: &Listed| s.events.clone());
    }
    // The atoms' actions are inside the steps: two stops over `1 2 3`, the
    // first before any token is taken, a token asked for after each atom.
    let text = "1 2 3";
    let scan = nested_out::token::structural(text).unwrap();
    let (mut session, said) = session_over!(nested_out, text, scan, NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() }, |s: &NestedOut| s.events.clone());
    assert_eq!(steps_of!(said), "Output NeedInput NeedInput NeedInput Output Finished", "{said:?}");
    assert_eq!(said[0].1, [("before", 0..0)]);
    assert_eq!(said[4].1, [("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1), ("make", 1..1), ("number", 2..3), ("after", 0..3), ("make", 3..3), ("number", 4..5), ("last", 0..5)]);
    assert_eq!(said[5].1, [("before", 0..0), ("make", 0..0), ("number", 0..1), ("middle", 0..1), ("make", 1..1), ("number", 2..3), ("after", 0..3), ("make", 3..3), ("number", 4..5), ("last", 0..5), ("items", 0..5)]);
    assert_eq!(session.take_root(), vec![6]);
    // The item's method is a stop after each item, the `seen` before it
    // inside the step; the end is asked for once after the last item.
    let text = "x y z";
    let scan = listed::token::structural(text).unwrap();
    let (mut session, said) = session_over!(listed, text, scan, Listed { events: Vec::new(), told: Vec::new() }, |s: &Listed| s.events.clone());
    assert_eq!(steps_of!(said), "Output NeedInput Output NeedInput Output NeedInput Finished", "{said:?}");
    assert_eq!(said[0].1, [("seen", 0..0), ("made", 0..1)]);
    assert_eq!(said[4].1, [("seen", 0..0), ("made", 0..1), ("seen", 1..1), ("made", 1..2)]);
    assert_eq!(said[7].1, [("seen", 0..0), ("made", 0..1), ("seen", 1..1), ("made", 1..2), ("seen", 2..2), ("made", 2..3), ("nil", 3..3), ("cons", 2..3), ("cons", 1..3), ("cons", 0..3)]);
    assert_eq!(session.take_root(), ());
    // A syntax error past the commits: the same error and position as the
    // batch's, the events up to it.
    let text = "1 2 3 4";
    let scan = nested_out::token::structural(text).unwrap();
    let mut by_batch = NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() };
    let error = nested_out::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap_err();
    let mut by_session = NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() };
    let (mut session, said) = session_over!(nested_out, text, scan, by_session, |s: &NestedOut| s.events.clone());
    // The last commit is chosen on the end: a number there refuses before it.
    assert_eq!(steps_of!(said), "Output NeedInput NeedInput NeedInput Error", "{said:?}");
    assert_eq!(session.take_error(), error, "{said:?}");
    assert_eq!(session.position(), 3);
    assert_eq!(by_session.events, by_batch.events, "{said:?}");
    // A method's error is said at once by the session, with nothing after
    // it run; the batch's first finding is under the syntax error.
    let text = "1 2 3";
    let scan = nested_out::token::structural(text).unwrap();
    let mut by_batch = NestedOut { events: Vec::new(), fail_middle: true, told: Vec::new() };
    assert!(matches!(nested_out::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch), Err(nested_out::semantics::Error::Semantic("middle refused"))));
    let mut by_session = NestedOut { events: Vec::new(), fail_middle: true, told: Vec::new() };
    let (mut session, said) = session_over!(nested_out, text, scan, by_session, |s: &NestedOut| s.events.clone());
    assert_eq!(steps_of!(said), "Output NeedInput Error", "{said:?}");
    assert_eq!(session.take_error(), nested_out::semantics::Error::Semantic("middle refused"));
    assert_eq!(by_session.events, by_batch.events, "{said:?}");
    assert_eq!(by_session.events.last().map(|e| e.0), Some("middle"));
}

/// A session of `$grammar` over `$text` with the state `$ty` fed the tokens
/// by slices, as a reader that keeps them does: `owned_told`, told of each
/// token, the rest of the tokens one call each (`$one` a token a call,
/// else all at once), a commit a step, and the end after them. The
/// session, and what each call said.
macro_rules! slices_over {
    ($grammar:ident, $text:expr, $state:expr, $one:expr, $ty:ty) => {{
        slices_over!($grammar, $text, $state, $one, 1, $ty)
    }};
    ($grammar:ident, $text:expr, $state:expr, $one:expr, $budget:expr, $ty:ty) => {{
        let text = $text;
        let scan = $grammar::token::structural(text).expect("lexes");
        let state = &mut $state;
        let mut session: $grammar::semantics::Parser<'_, 'static, $ty> = $grammar::semantics::Parser::owned_told(text, scan.spans.clone(), |s: &mut $ty, kind, at| s.told(kind, at));
        let mut said = Vec::new();
        loop {
            let from = session.position();
            let rest = if $one { &scan.kinds[from..(from + 1).min(scan.kinds.len())] } else { &scan.kinds[from..] };
            let progress = session.advance_kinds(rest, false, $budget, state);
            said.push((progress, state.events.clone()));
            if let $grammar::semantics::Progress::NeedInput = progress {
                // Every token given: the end after them, once.
                if session.position() == scan.kinds.len() {
                    let at_end = session.advance_kinds(&[], true, $budget, state);
                    said.push((at_end, state.events.clone()));
                    assert_ne!(at_end, $grammar::semantics::Progress::NeedInput, "the end is given: {said:?}");
                    if ::core::matches!(at_end, $grammar::semantics::Progress::Finished | $grammar::semantics::Progress::Error) {
                        break;
                    }
                }
                continue;
            }
            if ::core::matches!(progress, $grammar::semantics::Progress::Finished | $grammar::semantics::Progress::Error) {
                break;
            }
        }
        (session, said)
    }};
}

#[test]
fn a_regions_session_fed_slices_of_the_tokens_says_what_one_fed_tokens_does() {
    use listed::semantics::Progress;
    for (text, outputs) in [("x", 1), ("x y", 2), ("x y z", 3)] {
        let scan = listed::token::structural(text).unwrap();
        let mut by_batch = Listed { events: Vec::new(), told: Vec::new() };
        let batch = listed::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
        let mut by_manual = Listed { events: Vec::new(), told: Vec::new() };
        let (mut manual, said) = session_over!(listed, text, scan, by_manual, |s: &Listed| s.events.clone());
        let stops: Vec<_> = said.iter().map(|s| (s.0, s.1.clone())).collect();
        for one in [false, true] {
            let mut by_slices = Listed { events: Vec::new(), told: Vec::new() };
            let (mut session, slices) = slices_over!(listed, text, by_slices, one, Listed);
            assert!(matches!(slices.last(), Some((Progress::Finished, _))), "{text}: {slices:?}");
            assert_eq!(session.take_root(), batch, "{text}");
            assert_eq!(by_slices.events, by_batch.events, "{text}");
            // The stops are the manual session's, in its order, with the
            // state as it stood at each; a call that asked for the rest of
            // the tokens made nothing.
            let slice_stops: Vec<(Progress, Vec<Event>)> = slices.iter().filter(|s| s.0 != Progress::NeedInput).cloned().collect();
            assert_eq!(slice_stops.iter().filter(|s| s.0 == Progress::Output).count(), outputs, "{text}: {slices:?}");
            let manual_stops: Vec<_> = stops.iter().filter(|s| s.0 != Progress::NeedInput).cloned().collect();
            assert_eq!(slice_stops, manual_stops, "{text}: {slices:?} vs {said:?}");
            assert_eq!(by_slices.told, scan.kinds.iter().zip(scan.spans.iter().map(|s| s.0)).map(|(k, at)| (*k, at)).collect::<Vec<_>>(), "{text}: every token told as it was taken");
            assert_eq!(session.position(), scan.kinds.len(), "{text}");
        }
        assert_eq!(manual.take_root(), batch, "{text}");
    }
    // The commits before and after the atoms: told of each token as it is
    // taken, before any method over the tokens after it runs.
    let text = "1 2 3";
    let scan = nested_out::token::structural(text).unwrap();
    let mut state = NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() };
    let mut session: nested_out::semantics::Parser<'_, 'static, _> = nested_out::semantics::Parser::owned_told(text, scan.spans.clone(), |s: &mut NestedOut, kind, at| s.told(kind, at));
    assert_eq!(session.advance_kinds(&scan.kinds, false, 1, &mut state), nested_out::semantics::Progress::Output);
    assert_eq!((state.events.clone(), state.told.clone()), (vec![("before", 0..0)], vec![]));
    // The three atoms, their actions inside; then the end is asked for, as
    // the last commit is chosen on it.
    assert_eq!(session.advance_kinds(&scan.kinds, false, 1, &mut state), nested_out::semantics::Progress::NeedInput);
    assert_eq!(session.position(), 3);
    assert_eq!(state.told, vec![(scan.kinds[0], 0), (scan.kinds[1], 2), (scan.kinds[2], 4)]);
    // The third atom's number waits for the end, its lookahead.
    assert_eq!(state.events.last().map(|e| e.0), Some("make"));
    assert_eq!(session.advance_kinds(&[], true, 1, &mut state), nested_out::semantics::Progress::Output);
    assert_eq!(state.events.last().map(|e| e.0), Some("last"));
    assert_eq!(session.advance_kinds(&[], true, 1, &mut state), nested_out::semantics::Progress::Finished);
    assert_eq!(state.events.last().map(|e| e.0), Some("items"));
    // The rest with the end after it, a call each: the atoms to the last
    // commit, then the end and the root.
    let mut state = NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() };
    let mut session: nested_out::semantics::Parser<'_, 'static, _> = nested_out::semantics::Parser::owned_told(text, scan.spans.clone(), |s: &mut NestedOut, kind, at| s.told(kind, at));
    assert_eq!(session.advance_kinds(&scan.kinds, true, 1, &mut state), nested_out::semantics::Progress::Output);
    assert_eq!(session.advance_kinds(&scan.kinds[session.position()..], true, 1, &mut state), nested_out::semantics::Progress::Output);
    assert_eq!(state.events.last().map(|e| e.0), Some("last"));
    assert_eq!(session.advance_kinds(&[], true, 1, &mut state), nested_out::semantics::Progress::Finished);
    assert_eq!(state.events.last().map(|e| e.0), Some("items"));
    // A scanning session: the chunk's tokens run through the regions.
    let mut state = NestedOut { events: Vec::new(), fail_middle: false, told: Vec::new() };
    let (mut session, said) = scanning_over!(nested_out, text, state, |s: &NestedOut| s.events.clone());
    assert_eq!(steps_of!(said), "Output Output Finished", "{said:?}");
    assert_eq!(session.take_root(), vec![6]);
    let mut state = Listed { events: Vec::new(), told: Vec::new() };
    let (_, said) = scanning_over!(listed, "x y", state, |s: &Listed| s.events.clone());
    assert_eq!(steps_of!(said), "Output Output Finished", "{said:?}");
    assert_eq!(state.events, [("seen", 0..0), ("made", 0..1), ("seen", 1..1), ("made", 2..3), ("nil", 3..3), ("cons", 2..3), ("cons", 0..3)]);
}



struct Runs {
    events: Vec<Event>,
    /// The tokens a session told it of, as they were taken.
    told: Vec<(u8, u32)>,
}

impl Runs {
    fn told(&mut self, kind: u8, at: u32) {
        self.told.push((kind, at));
    }
}

impl<'i> runs::semantics::Semantics<'i> for Runs {
    type Error = &'static str;
    type Doc = ();
    type Piece = ();
    type More = Vec<&'i str>;
    type RunText = ();
    type RunNum = ();

    fn run_text(&mut self, span: Span, first: &'i str, mut more: Vec<&'i str>) -> Result<(), Self::Error> {
        self.events.push(event("run_text", span));
        more.insert(0, first);
        Ok(())
    }

    fn run_num(&mut self, span: Span, _first: &'i str, _more: Vec<&'i str>) -> Result<(), Self::Error> {
        self.events.push(event("run_num", span));
        Ok(())
    }

    fn more_nil(&mut self, span: Span) -> Result<Vec<&'i str>, Self::Error> {
        self.events.push(event("nil", span));
        Ok(Vec::new())
    }

    fn more_text(&mut self, span: Span, text: &'i str, mut rest: Vec<&'i str>) -> Result<Vec<&'i str>, Self::Error> {
        self.events.push(event("more_text", span));
        rest.insert(0, text);
        Ok(rest)
    }

    fn more_num(&mut self, span: Span, _text: &'i str, rest: Vec<&'i str>) -> Result<Vec<&'i str>, Self::Error> {
        self.events.push(event("more_num", span));
        Ok(rest)
    }

    fn piece_text(&mut self, span: Span, _run: ()) -> Result<(), Self::Error> {
        self.events.push(event("text", span));
        Ok(())
    }

    fn piece_num(&mut self, span: Span, _run: ()) -> Result<(), Self::Error> {
        self.events.push(event("num", span));
        Ok(())
    }

    fn doc_nil(&mut self, span: Span) -> Result<(), Self::Error> {
        self.events.push(event("doc_nil", span));
        Ok(())
    }

    fn doc_cons(&mut self, span: Span, _piece: (), _rest: ()) -> Result<(), Self::Error> {
        self.events.push(event("doc_cons", span));
        Ok(())
    }
}

#[test]
fn a_loop_of_payload_tokens_is_one_region_folded_at_its_end() {
    for (text, events) in [
        ("ab ;", vec![("nil", 2..2), ("run_text", 0..2), ("text", 0..2), ("doc_nil", 4..4), ("doc_cons", 0..4)]),
        ("1 ;", vec![("nil", 1..1), ("run_num", 0..1), ("num", 0..1), ("doc_nil", 3..3), ("doc_cons", 0..3)]),
        (
            "ab cd 12 ; 1 2 ;",
            vec![
                ("nil", 8..8),
                ("more_num", 6..8),
                ("more_text", 3..8),
                ("run_text", 0..8),
                ("text", 0..8),
                ("nil", 14..14),
                ("more_num", 13..14),
                ("run_num", 11..14),
                ("num", 11..14),
                ("doc_nil", 16..16),
                ("doc_cons", 11..16),
                ("doc_cons", 0..16),
            ],
        ),
    ] {
        let expected: Vec<Event> = events;
        assert_frames_agree!(runs, text, Runs { events: Vec::new(), told: Vec::new() }, expected);
        assert_scan_matches_manual!(runs, text, Runs { events: Vec::new(), told: Vec::new() }, |s: &Runs| s.events.clone());
    }
    // A stop after each run, the run's own reductions inside the step that
    // says it; the tokens asked for one at a time.
    let text = "ab cd 12 ;";
    let scan = runs::token::structural(text).unwrap();
    let (mut session, said) = session_over!(runs, text, scan, Runs { events: Vec::new(), told: Vec::new() }, |s: &Runs| s.events.clone());
    // The `;` is the lookahead the run ends on: the run's reductions and
    // its commit in the step that takes it, the piece on the step after.
    assert_eq!(steps_of!(said), "NeedInput NeedInput NeedInput Output NeedInput Finished", "{said:?}");
    assert_eq!(said[2].1, []);
    assert_eq!(said[3].1, [("nil", 8..8), ("more_num", 6..8), ("more_text", 3..8), ("run_text", 0..8)]);
    assert_eq!(said[4].1.last(), Some(&("text", 0..8)));
    assert_eq!(said[5].1.last(), Some(&("doc_cons", 0..10)));
    assert_eq!(session.take_root(), ());
    for text in ["ab ;", "ab cd 12 ; 1 2 ;", "1 2 3 ;"] {
        assert_session_matches_batch!(runs, text, Runs { events: Vec::new(), told: Vec::new() }, ["run_text", "run_num"], Runs);
        for one in [false, true] {
            let scan = runs::token::structural(text).unwrap();
            let mut by_batch = Runs { events: Vec::new(), told: Vec::new() };
            let batch = runs::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).expect("parses");
            let mut by_slices = Runs { events: Vec::new(), told: Vec::new() };
            let (mut session, slices) = slices_over!(runs, text, by_slices, one, Runs);
            assert!(matches!(slices.last(), Some((runs::semantics::Progress::Finished, _))), "{text}: {slices:?}");
            assert_eq!(session.take_root(), batch, "{text}");
            assert_eq!(by_slices.events, by_batch.events, "{text}");
        }
    }
    // Runs across the scanner's chunk bound: sixty-five tokens and more,
    // a stop at each piece's end.
    for count in [31usize, 32, 40] {
        let text = (1..=count).map(|n| format!("{} ;", "x".repeat(n))).collect::<Vec<_>>().join(" ");
        let mut by_parse = Runs { events: Vec::new(), told: Vec::new() };
        let parsed = runs::semantics::parse(&text, &mut by_parse).expect("parses");
        let (mut session, said) = scanning_over!(runs, &text, Runs { events: Vec::new(), told: Vec::new() }, |s: &Runs| s.events.clone());
        assert_eq!(steps_of!(said).matches("Output").count(), count, "{count}: {said:?}");
        assert!(steps_of!(said).ends_with("Finished"), "{count}");
        assert_eq!(session.take_root(), parsed, "{count}");
    }
}

/// A step stops after its budget of commits; where the walk stood at each,
/// `committed` says, whether the step stopped there or went on, and those
/// are the positions a step of one commit stops at. The events at each stop
/// are the batch's prefix, the same at every budget.
macro_rules! budgeted_stops {
    ($grammar:ident, $text:expr, $state:ty, $init:expr, $budget:expr) => {{
        let text = $text;
        let scan = $grammar::token::structural(text).unwrap();
        let mut state = $init;
        let mut session: $grammar::semantics::Parser<'_, 'static, $state> = $grammar::semantics::Parser::owned_told(text, scan.spans.clone(), |s: &mut $state, kind, at| s.told(kind, at));
        let mut calls = Vec::new();
        loop {
            let from = session.position();
            let said = session.advance_kinds(&scan.kinds[from..], true, $budget, &mut state);
            let made: Vec<u32> = session.committed().collect();
            calls.push((said, made, session.position(), state.events.len()));
            if matches!(said, $grammar::semantics::Progress::Finished | $grammar::semantics::Progress::Error) {
                break;
            }
        }
        (session, calls, state)
    }};
}

#[test]
fn a_regions_step_stops_after_its_budget_of_commits_and_says_where_each_stood() {
    for (text, commits) in [("", 0usize), ("x", 1), ("x y z", 3)] {
        let scan = listed::token::structural(text).unwrap();
        let mut by_batch = Listed { events: Vec::new(), told: Vec::new() };
        let batch = listed::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap();
        // A commit a step: a stop at each, where the walk then stood.
        let (mut one, calls, _) = budgeted_stops!(listed, text, Listed, Listed { events: Vec::new(), told: Vec::new() }, 1);
        let stops: Vec<usize> = calls.iter().filter(|(said, _, _, _)| matches!(said, listed::semantics::Progress::Output)).map(|(_, made, at, _)| {
            assert_eq!(made.len(), 1, "{text}: {calls:?}");
            assert_eq!(made[0] as usize, *at, "{text}: the stop is where the commit was made");
            *at
        }).collect();
        assert_eq!(stops.len(), commits, "{text}: a stop an event");
        assert_eq!(one.take_root(), batch, "{text}");
        for budget in [1u32, 2, 3, 4, 8, 32] {
            let (mut session, calls, state) = budgeted_stops!(listed, text, Listed, Listed { events: Vec::new(), told: Vec::new() }, budget);
            let mut all = Vec::new();
            let mut made_so_far = 0usize;
            for (said, made, at, events) in &calls {
                match said {
                    listed::semantics::Progress::Output => {
                        assert!(!made.is_empty() && made.len() <= budget as usize, "{text} (budget {budget}): {calls:?}");
                        assert_eq!(*made.last().unwrap() as usize, *at, "{text} (budget {budget}): the stop is where its last commit was made");
                    }
                    listed::semantics::Progress::Finished => {}
                    listed::semantics::Progress::NeedInput => unreachable!("the end is given with the tokens"),
                    listed::semantics::Progress::Error => unreachable!("{text} parses"),
                }
                made_so_far += made.len();
                let _ = made_so_far;
                assert!(by_batch.events.starts_with(&state.events[..*events]), "{text} (budget {budget}): the events at each stop are the batch's prefix");
                all.extend(made.iter().map(|&p| p as usize));
            }
            assert_eq!(all, stops, "{text} (budget {budget}): the commits' positions are the stops' of a commit a step");
            assert_eq!(session.take_root(), batch, "{text} (budget {budget})");
            assert_eq!(state.events, by_batch.events, "{text} (budget {budget})");
        }
    }
    // Two runs in one step: the stops of a commit a step, in one call.
    let text = "ab cd 12 ; 1 2 ;";
    let scan = runs::token::structural(text).unwrap();
    let (_, one, _) = budgeted_stops!(runs, text, Runs, Runs { events: Vec::new(), told: Vec::new() }, 1);
    let stops: Vec<usize> = one.iter().filter_map(|(said, made, _, _)| matches!(said, runs::semantics::Progress::Output).then(|| made[0] as usize)).collect();
    assert_eq!(stops.len(), 2, "{one:?}");
    let mut by_batch = Runs { events: Vec::new(), told: Vec::new() };
    let batch = runs::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_batch).unwrap();
    // A budget of two: a stop after both runs, the end in the step after.
    let (mut session, calls, state) = budgeted_stops!(runs, text, Runs, Runs { events: Vec::new(), told: Vec::new() }, 2);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(matches!(calls[0].0, runs::semantics::Progress::Output) && calls[0].1.iter().map(|&p| p as usize).eq(stops.iter().copied()), "{calls:?}");
    // The second run's piece waits for what ends it, as the document's own three wait for the end.
    assert_eq!(calls[0].3, by_batch.events.len() - 4, "{calls:?}: the two runs' events");
    assert!(matches!(calls[1].0, runs::semantics::Progress::Finished), "{calls:?}");
    assert_eq!(session.take_root(), batch);
    assert_eq!(state.events, by_batch.events);
    // A budget past the document's commits: the whole of it in one step, no
    // stop said, the commits' positions still told.
    let (mut session, calls, state) = budgeted_stops!(runs, text, Runs, Runs { events: Vec::new(), told: Vec::new() }, 8);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(matches!(calls[0].0, runs::semantics::Progress::Finished) && calls[0].1.iter().map(|&p| p as usize).eq(stops.iter().copied()), "{calls:?}");
    assert_eq!(session.take_root(), batch);
    assert_eq!(state.events, by_batch.events);
}

// `silent` rules emit no trait type or methods, omit themselves from caller
// method arguments, do not bump nesting depth, and preserve exact spans and
// agreement across every entry point (LR batch, parse, tape, fold, session).
parso::parser! {
    silent_doc {
        ws = [' '];
        L = "(";
        R = ")";
        BL = "[";
        BR = "]";
        Num = ['0'..='9']+;
        start doc;
        semantics;
        silent wrap, sep;
        nesting 2;
        rule doc { wrap BL item sep BR = "doc" }
        rule item { Num = "num" }
        rule wrap { sep = "w" }
        rule sep { L R = "pair", = "nil" }
    }
}

struct SilentState {
    events: Vec<Event>,
}

impl<'i> silent_doc::semantics::Semantics<'i> for SilentState {
    type Error = Overflow;
    type Doc = ();
    type Item = &'i str;
    fn item_num(&mut self, span: Span, text: &'i str) -> Result<&'i str, Overflow> {
        self.events.push(event("item", span));
        Ok(text)
    }
    fn doc_doc(&mut self, span: Span, text: &'i str) -> Result<(), Overflow> {
        self.events.push(event(if text == "42" { "doc42" } else { "doc" }, span));
        Ok(())
    }
}

#[test]
fn silent_rules_omit_trait_items_and_agree_across_entry_points() {
    for text in ["[42]", "()[42]", "[42()]", "()[42()]", "[42", ""] {
        let scan = silent_doc::token::structural(text).unwrap();
        let mut by_parse = SilentState { events: Vec::new() };
        let parsed = silent_doc::semantics::parse(text, &mut by_parse);
        let mut by_tokens = SilentState { events: Vec::new() };
        let tokens = silent_doc::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut by_tokens);
        assert_eq!(parsed, tokens, "{text}");
        assert_eq!(by_parse.events, by_tokens.events, "{text}");

        let mut tape = Vec::new();
        if silent_doc::grammar::parse_kinds(&scan.kinds, &mut tape).is_ok() {
            assert!(parsed.is_ok(), "{text}");
            let mut by_tape = SilentState { events: Vec::new() };
            let taped = silent_doc::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut by_tape);
            let mut by_fold = SilentState { events: Vec::new() };
            let folded = silent_doc::semantics::fold(text, &scan.spans, &tape, &mut by_fold);
            assert_eq!(taped, tokens, "{text}");
            assert_eq!(folded, tokens, "{text}");
            assert_eq!(by_tape.events, by_tokens.events, "{text}");
            assert_eq!(by_fold.events, by_tokens.events, "{text}");

            // Session (structured walk) agrees too.
            let mut by_sess = SilentState { events: Vec::new() };
            let mut session = silent_doc::semantics::Parser::new(text, &scan.spans);
            let mut next = 0usize;
            loop {
                let p = if next < scan.kinds.len() {
                    let k = scan.kinds[next];
                    next += 1;
                    session.advance(silent_doc::semantics::Input::Token(k), &mut by_sess)
                } else {
                    session.advance(silent_doc::semantics::Input::Eof, &mut by_sess)
                };
                match p {
                    silent_doc::semantics::Progress::NeedInput => {}
                    silent_doc::semantics::Progress::Output => {}
                    silent_doc::semantics::Progress::Finished => break,
                    silent_doc::semantics::Progress::Error => panic!("unexpected error on {text}: {:?}", session.take_error()),
                }
            }
            assert_eq!(by_sess.events, by_tokens.events, "{text}");
        }
    }
    // Verify exact span on `()[42()]` covers the whole input including silent `wrap`.
    let mut state = SilentState { events: Vec::new() };
    assert!(silent_doc::semantics::parse("()[42()]", &mut state).is_ok());
    assert_eq!(state.events, [("item", 3..5), ("doc42", 0..8)]);
}

// ---------------------------------------------------------------------------
// Stage 2: Unified WalkIr emitter regression & stress tests
// ---------------------------------------------------------------------------

// A mutually-recursive list (`expr*` inside a `Cyclic` SCC) with move-only
// values: verifies exact input order and zero leaked/double-dropped values on
// success, semantic error, and syntax error.
parso::parser! {
    cyclic_list_move_only {
        ws = [' '];
        Num = ['0'..='9']+;
        start expr;
        semantics;
        rule expr {
            "(" expr* ")" = "list",
            Num = "num",
        }
    }
}

struct OwnDrop {
    text: String,
    alive: std::rc::Rc<std::cell::Cell<usize>>,
}

impl OwnDrop {
    fn new(text: String, alive: &std::rc::Rc<std::cell::Cell<usize>>) -> Self {
        alive.set(alive.get() + 1);
        OwnDrop { text, alive: std::rc::Rc::clone(alive) }
    }
}

impl Drop for OwnDrop {
    fn drop(&mut self) {
        self.alive.set(self.alive.get() - 1);
    }
}

struct OwnDropState {
    alive: std::rc::Rc<std::cell::Cell<usize>>,
    log: Vec<String>,
    fail_on: Option<&'static str>,
}

impl OwnDropState {
    fn new(fail_on: Option<&'static str>) -> Self {
        OwnDropState {
            alive: std::rc::Rc::new(std::cell::Cell::new(0)),
            log: Vec::new(),
            fail_on,
        }
    }
}

impl<'i> cyclic_list_move_only::semantics::Semantics<'i> for OwnDropState {
    type Error = &'static str;
    type Expr = OwnDrop;

    fn expr_list(&mut self, _span: cyclic_list_move_only::semantics::Span, items: Vec<OwnDrop>) -> Result<OwnDrop, &'static str> {
        let mut s = String::from("[");
        for (i, item) in items.into_iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&item.text);
        }
        s.push(']');
        self.log.push(format!("list:{s}"));
        Ok(OwnDrop::new(s, &self.alive))
    }

    fn expr_num(&mut self, _span: cyclic_list_move_only::semantics::Span, text: &'i str) -> Result<OwnDrop, &'static str> {
        self.log.push(format!("num:{text}"));
        if self.fail_on == Some(text) {
            return Err("boom");
        }
        Ok(OwnDrop::new(text.to_string(), &self.alive))
    }
}

#[test]
fn cyclic_list_move_only_preserves_order_and_drops_safely() {
    // 1. Valid nested list: exact input order & zero leaks across batch, LR, tape, and session.
    let text = "(1 (2 3) () 4)";
    let scan = cyclic_list_move_only::token::structural(text).unwrap();
    let mut s_walk = OwnDropState::new(None);
    let r_walk = cyclic_list_move_only::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut s_walk).unwrap();
    let mut s_lr = OwnDropState::new(None);
    let r_lr = cyclic_list_move_only::semantics::__parso_parse_tokens_lr(text, &scan.spans, &scan.kinds, &mut s_lr).unwrap();
    assert_eq!(r_walk.text, "[1,[2,3],[],4]");
    drop(r_walk);
    assert_eq!(s_walk.alive.get(), 0);
    assert_eq!(r_lr.text, "[1,[2,3],[],4]");
    drop(r_lr);
    assert_eq!(s_lr.alive.get(), 0);
    assert_eq!(s_walk.log, s_lr.log);

    let mut s_sess = OwnDropState::new(None);
    let mut sess = cyclic_list_move_only::semantics::Parser::new(text, &scan.spans);
    let mut idx = 0usize;
    loop {
        let p = if idx < scan.kinds.len() {
            let k = scan.kinds[idx];
            idx += 1;
            sess.advance(cyclic_list_move_only::semantics::Input::Token(k), &mut s_sess)
        } else {
            sess.advance(cyclic_list_move_only::semantics::Input::Eof, &mut s_sess)
        };
        match p {
            cyclic_list_move_only::semantics::Progress::NeedInput | cyclic_list_move_only::semantics::Progress::Output => {}
            cyclic_list_move_only::semantics::Progress::Finished => break,
            cyclic_list_move_only::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
        }
    }
    let r_sess = sess.take_root();
    assert_eq!(r_sess.text, "[1,[2,3],[],4]");
    drop(r_sess);
    assert_eq!(s_sess.alive.get(), 0);
    assert_eq!(s_sess.log, s_lr.log);

    // 2. Semantic error on valid input: no subsequent method runs & zero leaks.
    let mut s_err = OwnDropState::new(Some("2"));
    let err = cyclic_list_move_only::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut s_err).err().unwrap();
    assert_eq!(err, cyclic_list_move_only::semantics::Error::Semantic("boom"));
    assert_eq!(s_err.alive.get(), 0);
    assert_eq!(s_err.log, ["num:1", "num:2"]);

    // 3. Syntax error after partial values: zero leaks.
    let bad = "(1 (2 3)";
    let scan_bad = cyclic_list_move_only::token::structural(bad).unwrap();
    let mut s_syn = OwnDropState::new(None);
    let err = cyclic_list_move_only::semantics::parse_tokens(bad, &scan_bad.spans, &scan_bad.kinds, &mut s_syn).err().unwrap();
    assert!(matches!(err, cyclic_list_move_only::semantics::Error::Syntax(_)));
    assert_eq!(s_syn.alive.get(), 0);

    // 4. Semantic error followed by later syntax error: semantic stops, syntax wins, zero leaks.
    let mut s_prio = OwnDropState::new(Some("2"));
    let err = cyclic_list_move_only::semantics::parse_tokens(bad, &scan_bad.spans, &scan_bad.kinds, &mut s_prio).err().unwrap();
    assert!(matches!(err, cyclic_list_move_only::semantics::Error::Syntax(_)));
    assert_eq!(s_prio.log, ["num:1", "num:2"]);
    assert_eq!(s_prio.alive.get(), 0);
}

// Macro-level Blocker 1 regression: fused single-entry chain with nesting limit.
parso::parser! {
    blocker1_chain_depth {
        ws = [' '];
        A = "a";
        start doc;
        semantics;
        nesting 3;
        rule doc { item = "doc" }
        rule item { "(" wrap ")" = "wrap", A = "a" }
        rule wrap { inner = "w" }
        rule inner { item = "i" }
    }
}

struct ChainDepthState;
impl<'i> blocker1_chain_depth::semantics::Semantics<'i> for ChainDepthState {
    type Error = std::convert::Infallible;
    type Doc = ();
    type Item = ();
    type Wrap = ();
    type Inner = ();
    fn doc_doc(&mut self, _: blocker1_chain_depth::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { Ok(()) }
    fn item_wrap(&mut self, _: blocker1_chain_depth::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { Ok(()) }
    fn item_a(&mut self, _: blocker1_chain_depth::semantics::Span) -> Result<(), std::convert::Infallible> { Ok(()) }
    fn wrap_w(&mut self, _: blocker1_chain_depth::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { Ok(()) }
    fn inner_i(&mut self, _: blocker1_chain_depth::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { Ok(()) }
}

#[test]
fn macro_blocker1_fused_chain_nesting_matches_lr() {
    for text in ["a", "(a)", "((a))", "(((a)))"] {
        let scan = blocker1_chain_depth::token::structural(text).unwrap();
        let w = blocker1_chain_depth::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut ChainDepthState);
        let l = blocker1_chain_depth::semantics::__parso_parse_tokens_lr(text, &scan.spans, &scan.kinds, &mut ChainDepthState);
        let t = blocker1_chain_depth::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut ChainDepthState);
        assert_eq!(w, l, "{text}: walk vs lr");
        assert_eq!(w, t, "{text}: walk vs tape");
    }
}

// Macro-level Blocker 2 regression: multi-context nullable non-empty wrapper
// must NOT run inner semantic methods on invalid lookahead for either context.
parso::parser! {
    blocker2_nullable_wrapper {
        ws = [' '];
        start s;
        semantics;
        rule s {
            "[" w "a" = "sa",
            "{" w "b" = "sb",
        }
        rule w { opt = "w" }
        rule opt { "(" ")" = "pair", = "nil" }
    }
}

#[derive(Default)]
struct B2State {
    events: Vec<&'static str>,
}
impl<'i> blocker2_nullable_wrapper::semantics::Semantics<'i> for B2State {
    type Error = std::convert::Infallible;
    type S = ();
    type W = ();
    type Opt = ();
    fn s_sa(&mut self, _: blocker2_nullable_wrapper::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { self.events.push("sa"); Ok(()) }
    fn s_sb(&mut self, _: blocker2_nullable_wrapper::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { self.events.push("sb"); Ok(()) }
    fn w_w(&mut self, _: blocker2_nullable_wrapper::semantics::Span, _: ()) -> Result<(), std::convert::Infallible> { self.events.push("w"); Ok(()) }
    fn opt_pair(&mut self, _: blocker2_nullable_wrapper::semantics::Span) -> Result<(), std::convert::Infallible> { self.events.push("pair"); Ok(()) }
    fn opt_nil(&mut self, _: blocker2_nullable_wrapper::semantics::Span) -> Result<(), std::convert::Infallible> { self.events.push("nil"); Ok(()) }
}

#[test]
fn macro_blocker2_nullable_wrapper_runs_no_spurious_methods_on_invalid_input() {
    for text in ["[a", "{b", "[()a", "{()b"] {
        let scan = blocker2_nullable_wrapper::token::structural(text).unwrap();
        let mut sw = B2State::default();
        let mut sl = B2State::default();
        assert!(blocker2_nullable_wrapper::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut sw).is_ok());
        assert!(blocker2_nullable_wrapper::semantics::__parso_parse_tokens_lr(text, &scan.spans, &scan.kinds, &mut sl).is_ok());
        assert_eq!(sw.events, sl.events, "{text}");
    }
    // Crossed contexts `[b` and `{a` MUST refuse with ZERO semantic events!
    for bad in ["", ")", "[b", "{a"] {
        let scan = blocker2_nullable_wrapper::token::structural(bad).unwrap();
        let mut sw = B2State::default();
        let mut sl = B2State::default();
        assert!(blocker2_nullable_wrapper::semantics::parse_tokens(bad, &scan.spans, &scan.kinds, &mut sw).is_err(), "{bad:?}");
        assert!(blocker2_nullable_wrapper::semantics::__parso_parse_tokens_lr(bad, &scan.spans, &scan.kinds, &mut sl).is_err(), "{bad:?}");
        assert_eq!(sw.events, sl.events, "{bad:?}");
        assert!(sw.events.is_empty(), "spurious events on {bad:?}: {:?}", sw.events);
    }
}

// Empty-only start rule compiles cleanly (no E0392) and agrees across entry points.
parso::parser! {
    empty_only_start {
        ws = [' '];
        X = "x";
        start s;
        semantics;
        rule s { = "empty" }
    }
}

struct EmptyStartState(usize);
impl<'i> empty_only_start::semantics::Semantics<'i> for EmptyStartState {
    type Error = std::convert::Infallible;
    type S = usize;
    fn s_empty(&mut self, _: empty_only_start::semantics::Span) -> Result<usize, std::convert::Infallible> {
        self.0 += 1;
        Ok(self.0)
    }
}

#[test]
fn empty_only_start_compiles_and_agrees() {
    let mut s = EmptyStartState(0);
    assert_eq!(empty_only_start::semantics::parse("", &mut s), Ok(1));
    assert_eq!(s.0, 1);
    let scan = empty_only_start::token::structural("").unwrap();
    let mut s2 = EmptyStartState(0);
    assert_eq!(empty_only_start::semantics::__parso_parse_tokens_lr("", &scan.spans, &scan.kinds, &mut s2), Ok(1));
    let mut s3 = EmptyStartState(0);
    let mut sess = empty_only_start::semantics::Parser::new("", &scan.spans);
    loop {
        match sess.advance(empty_only_start::semantics::Input::Eof, &mut s3) {
            empty_only_start::semantics::Progress::NeedInput | empty_only_start::semantics::Progress::Output => {}
            empty_only_start::semantics::Progress::Finished => break,
            empty_only_start::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
        }
    }
    assert_eq!(sess.take_root(), 1);
}

// 50,000 flat siblings and 50,000 deep nested elements on a small stack (1 MiB)
// in BOTH WalkIr batch and WalkIr pull session.
parso::parser! {
    deep_and_wide_silent {
        ws = [' '];
        L = "<";
        E = "</>";
        T = "t";
        start doc;
        semantics;
        silent nodes, node;
        rule doc { nodes = "doc" }
        rule nodes { node nodes = "cons", = "nil" }
        rule node { L nodes E = "elem", T = "text" }
    }
}

struct UnitDocState;
impl<'i> deep_and_wide_silent::semantics::Semantics<'i> for UnitDocState {
    type Error = std::convert::Infallible;
    type Doc = ();
    fn doc_doc(&mut self, _: deep_and_wide_silent::semantics::Span) -> Result<(), std::convert::Infallible> { Ok(()) }
}

#[test]
fn fifty_thousand_flat_and_deep_stay_off_call_stack() {
    parso_test_support::small(|| {
        let wide = "t".repeat(50_000);
        let deep = format!("{}{}", "<".repeat(50_000), "</>".repeat(50_000));
        for text in [&wide, &deep] {
            let scan = deep_and_wide_silent::token::structural(text).unwrap();
            assert!(deep_and_wide_silent::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut UnitDocState).is_ok());

            let mut sess = deep_and_wide_silent::semantics::Parser::new(text, &scan.spans);
            let mut idx = 0usize;
            loop {
                let p = if idx < scan.kinds.len() {
                    let k = scan.kinds[idx];
                    idx += 1;
                    sess.advance(deep_and_wide_silent::semantics::Input::Token(k), &mut UnitDocState)
                } else {
                    sess.advance(deep_and_wide_silent::semantics::Input::Eof, &mut UnitDocState)
                };
                match p {
                    deep_and_wide_silent::semantics::Progress::NeedInput | deep_and_wide_silent::semantics::Progress::Output => {}
                    deep_and_wide_silent::semantics::Progress::Finished => break,
                    deep_and_wide_silent::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
                }
            }
            sess.take_root();
        }
    });
}

// ---------------------------------------------------------------------------
// Stage 3: Hybrid per-SCC LrSubwalk end-to-end tests
// ---------------------------------------------------------------------------

// Predictive outer (`program -> stmt*`, cyclic `stmt` with `if` blocks, `let`,
// `emit @before expr`), tiered `expr` with `left`/`right` tiers and positioned
// action `@add_lhs` inside `expr`, `nesting 12`, and move-only AST nodes.
parso::parser! {
    hybrid_lang {
        ws = [' ' '\n' '\t'];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        start program;
        semantics;
        nesting 12;
        rule program { stmt* = "prog" }
        rule stmt {
            "let" Id "=" expr ";" = "assign",
            "emit" @before expr ";" = "emit",
            "if" expr "{" stmt* "}" = "branch",
        }
        rule expr {
            left { expr "+" @add_lhs expr = "add" }
            left { expr "*" expr = "mul" }
            right { "-" expr = "neg" }
            "(" expr ")" = "paren",
            Num = "num",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct HybridNode(String);

#[derive(Debug, PartialEq, Eq)]
struct HybridErr(String);

impl std::fmt::Display for HybridErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for HybridErr {}

#[derive(Default)]
struct HybridState {
    events: Vec<String>,
    fail_on_num: Option<String>,
}

impl<'i> hybrid_lang::semantics::Semantics<'i> for HybridState {
    type Error = HybridErr;
    type Program = HybridNode;
    type Stmt = HybridNode;
    type Expr = HybridNode;
    type Before = ();
    type AddLhs = HybridNode;

    fn program_prog(&mut self, _: Span, stmts: Vec<HybridNode>) -> Result<HybridNode, HybridErr> {
        let joined = stmts.into_iter().map(|n| n.0).collect::<Vec<_>>().join(",");
        self.events.push(format!("prog({joined})"));
        Ok(HybridNode(format!("[{joined}]")))
    }

    fn stmt_assign(&mut self, _: Span, id: &str, expr: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("let({id}={})", expr.0));
        Ok(HybridNode(format!("let {id}={}", expr.0)))
    }

    fn before(&mut self, _: Span) -> Result<(), HybridErr> {
        self.events.push("before".into());
        Ok(())
    }

    fn stmt_emit(&mut self, _: Span, (): (), expr: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("emit({})", expr.0));
        Ok(HybridNode(format!("emit {}", expr.0)))
    }

    fn stmt_branch(&mut self, _: Span, cond: HybridNode, body: Vec<HybridNode>) -> Result<HybridNode, HybridErr> {
        let joined = body.into_iter().map(|n| n.0).collect::<Vec<_>>().join(",");
        self.events.push(format!("if({},[{joined}])", cond.0));
        Ok(HybridNode(format!("if {} {{{joined}}}", cond.0)))
    }

    fn add_lhs(&mut self, _: Span, lhs: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("add_lhs({})", lhs.0));
        Ok(lhs)
    }

    fn expr_add(&mut self, _: Span, lhs: HybridNode, rhs: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("add({},{})", lhs.0, rhs.0));
        Ok(HybridNode(format!("({}+{})", lhs.0, rhs.0)))
    }

    fn expr_mul(&mut self, _: Span, lhs: HybridNode, rhs: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("mul({},{})", lhs.0, rhs.0));
        Ok(HybridNode(format!("({}*{})", lhs.0, rhs.0)))
    }

    fn expr_neg(&mut self, _: Span, x: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("neg({})", x.0));
        Ok(HybridNode(format!("(-{})", x.0)))
    }

    fn expr_paren(&mut self, _: Span, x: HybridNode) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("paren({})", x.0));
        Ok(HybridNode(format!("({})", x.0)))
    }

    fn expr_num(&mut self, _: Span, text: &str) -> Result<HybridNode, HybridErr> {
        self.events.push(format!("num({text})"));
        if self.fail_on_num.as_deref() == Some(text) {
            return Err(HybridErr(format!("bad {text}")));
        }
        Ok(HybridNode(text.to_string()))
    }
}

fn drive_hybrid_session(text: &str, fail_on_num: Option<&str>) -> (Result<HybridNode, hybrid_lang::semantics::Error<HybridErr>>, Vec<String>, usize) {
    use hybrid_lang::semantics::{Input, Parser, Progress};
    let scan = hybrid_lang::token::structural(text).unwrap();
    let mut sess = Parser::new(text, &scan.spans);
    let mut st = HybridState { events: Vec::new(), fail_on_num: fail_on_num.map(str::to_string) };
    let mut idx = 0usize;
    let mut outputs = 0usize;
    let mut paused = false;
    loop {
        let inp = if paused {
            paused = false;
            Input::Pending
        } else if idx < scan.kinds.len() {
            let k = scan.kinds[idx];
            idx += 1;
            Input::Token(k)
        } else {
            Input::Eof
        };
        match sess.advance(inp, &mut st) {
            Progress::NeedInput => {}
            Progress::Output => {
                outputs += 1;
                paused = true;
            }
            Progress::Finished => return (Ok(sess.take_root()), st.events, outputs),
            Progress::Error => return (Err(sess.take_error()), st.events, outputs),
        }
    }
}

fn drive_hybrid_scan(sess: &mut hybrid_lang::semantics::Parser<'_, '_, HybridState>, st: &mut HybridState) -> (Result<HybridNode, hybrid_lang::semantics::Error<HybridErr>>, usize) {
    use hybrid_lang::semantics::Progress;
    let mut outputs = 0usize;
    loop {
        match sess.advance_scan(st) {
            Progress::Output => outputs += 1,
            Progress::NeedInput => unreachable!("advance_scan never returns NeedInput"),
            Progress::Finished => return (Ok(sess.take_root()), outputs),
            Progress::Error => return (Err(sess.take_error()), outputs),
        }
    }
}

#[test]
fn hybrid_lang_matches_lr_and_handles_pauses_errors_and_resets() {
    let inputs = [
        "",
        "let a = 1 + 2 * 3;",
        "emit -1 + (2 + 3) * 4;",
        "if 1 + 2 { let x = 3; emit 4 + 5; }",
        "let a = 1; if 2 { if 3 { emit 4; } } let b = 5;",
    ];
    for text in inputs {
        let scan = hybrid_lang::token::structural(text).unwrap();
        let mut s_walk = HybridState::default();
        let mut s_lr = HybridState::default();
        let mut s_tape = HybridState::default();
        let r_parse = hybrid_lang::semantics::parse(text, &mut HybridState::default());
        let r_walk = hybrid_lang::semantics::parse_tokens(text, &scan.spans, &scan.kinds, &mut s_walk);
        let r_lr = hybrid_lang::semantics::__parso_parse_tokens_lr(text, &scan.spans, &scan.kinds, &mut s_lr);
        let r_tape = hybrid_lang::semantics::parse_tokens_by_tape(text, &scan.spans, &scan.kinds, &mut s_tape);
        assert_eq!(r_parse, r_lr, "{text:?}");
        assert_eq!(r_walk, r_lr, "{text:?}");
        assert_eq!(r_tape, r_lr, "{text:?}");
        assert_eq!(s_walk.events, s_lr.events, "{text:?}");
        assert_eq!(s_tape.events, s_lr.events, "{text:?}");

        let (r_sess, sess_events, outputs) = drive_hybrid_session(text, None);
        assert_eq!(r_sess, r_lr, "{text:?}");
        assert_eq!(sess_events, s_lr.events, "{text:?}");
        let expected_outputs = s_lr.events.iter().filter(|e| *e == "before" || e.starts_with("add_lhs(")).count();
        assert_eq!(outputs, expected_outputs, "commit pauses mismatch on {text:?}");
    }

    // Verify Parser::reset and Parser::reset_scan update sub_build.input properly.
    let a = "let x = 111 + 222;";
    let b = "emit 333 + 444;";
    let sa = hybrid_lang::token::structural(a).unwrap();
    let sb = hybrid_lang::token::structural(b).unwrap();
    let mut sess = hybrid_lang::semantics::Parser::new(a, &sa.spans);
    let mut st = HybridState::default();
    let mut idx = 0usize;
    let mut paused = false;
    let ra = loop {
        let inp = if paused {
            paused = false;
            hybrid_lang::semantics::Input::Pending
        } else if idx < sa.kinds.len() {
            idx += 1;
            hybrid_lang::semantics::Input::Token(sa.kinds[idx - 1])
        } else {
            hybrid_lang::semantics::Input::Eof
        };
        match sess.advance(inp, &mut st) {
            hybrid_lang::semantics::Progress::Output => paused = true,
            hybrid_lang::semantics::Progress::Finished => break sess.take_root(),
            hybrid_lang::semantics::Progress::NeedInput => {}
            hybrid_lang::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
        }
    };
    assert_eq!(ra.0, "[let x=(111+222)]");
    sess.reset(b, &sb.spans);
    st = HybridState::default();
    idx = 0;
    paused = false;
    let rb = loop {
        let inp = if paused {
            paused = false;
            hybrid_lang::semantics::Input::Pending
        } else if idx < sb.kinds.len() {
            idx += 1;
            hybrid_lang::semantics::Input::Token(sb.kinds[idx - 1])
        } else {
            hybrid_lang::semantics::Input::Eof
        };
        match sess.advance(inp, &mut st) {
            hybrid_lang::semantics::Progress::Output => paused = true,
            hybrid_lang::semantics::Progress::Finished => break sess.take_root(),
            hybrid_lang::semantics::Progress::NeedInput => {}
            hybrid_lang::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
        }
    };
    assert_eq!(rb.0, "[emit (333+444)]");

    let mut scan_sess = hybrid_lang::semantics::Parser::scan(a);
    let mut st1 = HybridState::default();
    let (r1, o1) = drive_hybrid_scan(&mut scan_sess, &mut st1);
    assert_eq!(r1.unwrap().0, "[let x=(111+222)]");
    assert_eq!(o1, 1);
    scan_sess.reset_scan(b);
    let mut st2 = HybridState::default();
    let (r2, o2) = drive_hybrid_scan(&mut scan_sess, &mut st2);
    assert_eq!(r2.unwrap().0, "[emit (333+444)]");
    assert_eq!(o2, 2);

    // Semantic error inside expr + later syntax error outside expr:
    // batch prioritizes syntax error and runs no methods after finding;
    // session stops immediately at semantic error.
    let bad = "let x = 9 + 1; let y = ;";
    let scan_bad = hybrid_lang::token::structural(bad).unwrap();
    let mut sw = HybridState { events: Vec::new(), fail_on_num: Some("9".into()) };
    let mut sl = HybridState { events: Vec::new(), fail_on_num: Some("9".into()) };
    let ew = hybrid_lang::semantics::parse_tokens(bad, &scan_bad.spans, &scan_bad.kinds, &mut sw).unwrap_err();
    let el = hybrid_lang::semantics::__parso_parse_tokens_lr(bad, &scan_bad.spans, &scan_bad.kinds, &mut sl).unwrap_err();
    assert_eq!(ew, el);
    assert!(matches!(ew, hybrid_lang::semantics::Error::Syntax(_)));
    assert_eq!(sw.events, vec!["num(9)"]);
    assert_eq!(sl.events, vec!["num(9)"]);
    let (es, sess_ev, _) = drive_hybrid_session(bad, Some("9"));
    assert_eq!(es.unwrap_err(), hybrid_lang::semantics::Error::Semantic(HybridErr("bad 9".into())));
    assert_eq!(sess_ev, vec!["num(9)"]);

    // Nesting limit crossing stmt/expr boundary matches LR.
    let deep_expr = format!("let x = {}{}{};", "(".repeat(12), "1", ")".repeat(12));
    let scan_de = hybrid_lang::token::structural(&deep_expr).unwrap();
    let ed_w = hybrid_lang::semantics::parse_tokens(&deep_expr, &scan_de.spans, &scan_de.kinds, &mut HybridState::default());
    let ed_l = hybrid_lang::semantics::__parso_parse_tokens_lr(&deep_expr, &scan_de.spans, &scan_de.kinds, &mut HybridState::default());
    assert_eq!(ed_w, ed_l);
    assert!(matches!(ed_w, Err(hybrid_lang::semantics::Error::Syntax(_))));
    let (ed_s, _, _) = drive_hybrid_session(&deep_expr, None);
    assert_eq!(ed_s, ed_l);

    // 5,000 flat statements and deep `if` nesting stay off the Rust call stack.
    let wide = "let x = 1;".repeat(5_000);
    parso_test_support::small(move || {
        let scan_w = hybrid_lang::token::structural(&wide).unwrap();
        let rw = hybrid_lang::semantics::parse_tokens(&wide, &scan_w.spans, &scan_w.kinds, &mut HybridState::default());
        assert!(rw.is_ok());
    });
}

// Multi-context nullable `LrSubwalk`: refuses invalid caller follow contexts
// with zero semantic calls and agrees completely with LR in batch and session.
parso::parser! {
    hybrid_nullable_subwalk {
        ws = [' '];
        One = "1";
        Two = "2";
        P = "p";
        Q = "q";
        X = "x";
        start doc;
        semantics;
        rule doc { One sub P = "one", Two sub Q = "two" }
        rule sub { = "nil", sub X = "more" }
    }
}

#[derive(Default)]
struct HybNullState(Vec<String>);
impl<'i> hybrid_nullable_subwalk::semantics::Semantics<'i> for HybNullState {
    type Error = std::convert::Infallible;
    type Doc = String;
    type Sub = usize;
    fn doc_one(&mut self, _: Span, n: usize) -> Result<String, std::convert::Infallible> {
        self.0.push(format!("one({n})"));
        Ok(format!("1:{n}"))
    }
    fn doc_two(&mut self, _: Span, n: usize) -> Result<String, std::convert::Infallible> {
        self.0.push(format!("two({n})"));
        Ok(format!("2:{n}"))
    }
    fn sub_nil(&mut self, _: Span) -> Result<usize, std::convert::Infallible> {
        self.0.push("nil".into());
        Ok(0)
    }
    fn sub_more(&mut self, _: Span, n: usize) -> Result<usize, std::convert::Infallible> {
        self.0.push(format!("more({n})"));
        Ok(n + 1)
    }
}

#[test]
fn hybrid_nullable_subwalk_matches_lr_and_refuses_bad_follow() {
    for good in ["1 p", "1 x x p", "2 q", "2 x q"] {
        let scan = hybrid_nullable_subwalk::token::structural(good).unwrap();
        let mut sw = HybNullState::default();
        let mut sl = HybNullState::default();
        assert_eq!(
            hybrid_nullable_subwalk::semantics::parse_tokens(good, &scan.spans, &scan.kinds, &mut sw),
            hybrid_nullable_subwalk::semantics::__parso_parse_tokens_lr(good, &scan.spans, &scan.kinds, &mut sl),
            "{good:?}"
        );
        assert_eq!(sw.0, sl.0, "{good:?}");
        let mut ss = HybNullState::default();
        let mut sess = hybrid_nullable_subwalk::semantics::Parser::new(good, &scan.spans);
        let mut idx = 0usize;
        loop {
            let inp = if idx < scan.kinds.len() {
                idx += 1;
                hybrid_nullable_subwalk::semantics::Input::Token(scan.kinds[idx - 1])
            } else {
                hybrid_nullable_subwalk::semantics::Input::Eof
            };
            match sess.advance(inp, &mut ss) {
                hybrid_nullable_subwalk::semantics::Progress::NeedInput
                | hybrid_nullable_subwalk::semantics::Progress::Output => {}
                hybrid_nullable_subwalk::semantics::Progress::Finished => break,
                hybrid_nullable_subwalk::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
            }
        }
        assert_eq!(ss.0, sl.0, "{good:?}");
    }

    for bad in ["1 q", "2 p", "1 x q"] {
        let scan = hybrid_nullable_subwalk::token::structural(bad).unwrap();
        let mut sw = HybNullState::default();
        let mut sl = HybNullState::default();
        assert!(hybrid_nullable_subwalk::semantics::parse_tokens(bad, &scan.spans, &scan.kinds, &mut sw).is_err(), "{bad:?}");
        assert!(hybrid_nullable_subwalk::semantics::__parso_parse_tokens_lr(bad, &scan.spans, &scan.kinds, &mut sl).is_err(), "{bad:?}");
        assert_eq!(sw.0, sl.0, "{bad:?}");
        if bad == "1 q" || bad == "2 p" {
            assert!(sw.0.is_empty(), "expected zero calls on {bad:?}, got {:?}", sw.0);
        }
    }
}

// Byte parser with `semantics;`: cursor-fused `parse`, `parse_cursor`, and
// `parse_one` alongside token-batch `parse_tokens`, LR, tape, and `Parser::scan`.
parso::parser! {
    pub bytes byte_sem_demo {
        Nil = 0xC0;
        Byte = 0xCC any;
        Arr = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16);
        Map = [0x80..=0x8F] items(2 * (tag & 0x0F));
        end End;
        start value;
        semantics;
        label value = "a value";
        rule value {
            Nil = "nil",
            Byte = "byte",
            Arr value* End = "array",
            Map pair* End = "map",
        }
        rule pair {
            value value = "pair",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BVal {
    Nil,
    Byte(u8),
    Arr(Vec<BVal>),
    Map(Vec<(BVal, BVal)>),
}

#[derive(Default)]
struct BState {
    fail_on: Option<u8>,
    calls: usize,
}

impl<'i> byte_sem_demo::semantics::Semantics<'i> for BState {
    type Error = String;
    type Value = BVal;
    type Pair = (BVal, BVal);
    fn value_nil(&mut self, _: Span) -> Result<BVal, String> {
        self.calls += 1;
        Ok(BVal::Nil)
    }
    fn value_byte(&mut self, _: Span, b: &'i [u8]) -> Result<BVal, String> {
        self.calls += 1;
        let v = b[1];
        if self.fail_on == Some(v) {
            return Err(format!("bad byte {v}"));
        }
        Ok(BVal::Byte(v))
    }
    fn value_array(&mut self, _: Span, _hdr: &'i [u8], items: Vec<BVal>) -> Result<BVal, String> {
        self.calls += 1;
        Ok(BVal::Arr(items))
    }
    fn value_map(&mut self, _: Span, _hdr: &'i [u8], pairs: Vec<(BVal, BVal)>) -> Result<BVal, String> {
        self.calls += 1;
        Ok(BVal::Map(pairs))
    }
    fn pair_pair(&mut self, _: Span, k: BVal, v: BVal) -> Result<(BVal, BVal), String> {
        self.calls += 1;
        Ok((k, v))
    }
}

#[test]
fn byte_semantics_cursor_matches_batch_lr_tape_and_session() {
    let inputs: Vec<Vec<u8>> = vec![
        vec![0xC0],
        vec![0xCC, 42],
        vec![0x90],
        vec![0x93, 0xCC, 1, 0xC0, 0x91, 0xCC, 2],
        vec![0x82, 0xCC, 1, 0xCC, 2, 0xCC, 3, 0x90],
        // Truncated / malformed inputs:
        vec![],
        vec![0xCC],
        vec![0x92, 0xCC, 1],
        vec![0xC0, 0xC0],
    ];
    for bytes in &inputs {
        let mut s_parse = BState::default();
        let mut s_cur = BState::default();
        let r_parse = byte_sem_demo::semantics::parse(bytes, &mut s_parse);
        let mut ahead = byte_sem_demo::token::ahead(bytes);
        let r_cur = byte_sem_demo::semantics::parse_cursor(&mut ahead, &mut s_cur);
        match byte_sem_demo::token::lex(bytes) {
            Ok(scan) => {
                let mut s_tok = BState::default();
                let mut s_lr = BState::default();
                let mut s_tape = BState::default();
                let r_tok = byte_sem_demo::semantics::parse_tokens(bytes, &scan.spans, &scan.kinds, &mut s_tok);
                let r_lr = byte_sem_demo::semantics::__parso_parse_tokens_lr(bytes, &scan.spans, &scan.kinds, &mut s_lr);
                let r_tape = byte_sem_demo::semantics::parse_tokens_by_tape(bytes, &scan.spans, &scan.kinds, &mut s_tape);
                assert_eq!(r_parse, r_tok, "{bytes:?}");
                assert_eq!(r_tok, r_lr, "{bytes:?}");
                assert_eq!(r_lr, r_tape, "{bytes:?}");
                assert_eq!(r_parse.is_ok(), r_cur.is_ok(), "{bytes:?}");
                if let (Ok(a), Ok(b)) = (&r_parse, &r_cur) {
                    assert_eq!(a, b, "{bytes:?}");
                    assert_eq!(s_parse.calls, s_tok.calls, "{bytes:?}");
                    assert_eq!(s_parse.calls, s_lr.calls, "{bytes:?}");
                    assert_eq!(s_parse.calls, s_tape.calls, "{bytes:?}");
                    assert_eq!(s_parse.calls, s_cur.calls, "{bytes:?}");
                }
                // Verify Parser::scan agrees on valid inputs.
                if r_parse.is_ok() {
                    let mut s_sess = BState::default();
                    let mut sess = byte_sem_demo::semantics::Parser::scan(bytes);
                    loop {
                        match sess.advance_scan(&mut s_sess) {
                            byte_sem_demo::semantics::Progress::NeedInput
                            | byte_sem_demo::semantics::Progress::Output => {}
                            byte_sem_demo::semantics::Progress::Finished => break,
                            byte_sem_demo::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
                        }
                    }
                    assert_eq!(sess.take_root(), *r_parse.as_ref().unwrap(), "{bytes:?}");
                    assert_eq!(s_sess.calls, s_parse.calls, "{bytes:?}");
                }
            }
            Err(_) => {
                assert!(r_parse.is_err(), "{bytes:?}");
                assert!(r_cur.is_err(), "{bytes:?}");
            }
        }
    }

    // parse_one leaves trailing tokens untouched for the caller.
    let two = [0x92, 0xCC, 7, 0xC0, 0xCC, 9];
    let mut ahead = byte_sem_demo::token::ahead(&two);
    let mut s = BState::default();
    assert_eq!(
        byte_sem_demo::semantics::parse_one(&mut ahead, &mut s),
        Ok(BVal::Arr(vec![BVal::Byte(7), BVal::Nil]))
    );
    assert_eq!(
        byte_sem_demo::semantics::parse_one(&mut ahead, &mut s),
        Ok(BVal::Byte(9))
    );
    assert_eq!(parso::read::Lookahead::kind(&ahead), parso::source::TK_END);

    // Semantic finding vs later syntax error priority on `parse`.
    let bad_after_finding = [0x92, 0xCC, 5, 0xFF];
    let mut sf_parse = BState { fail_on: Some(5), calls: 0 };
    let mut sf_cur = BState { fail_on: Some(5), calls: 0 };
    let err_parse = byte_sem_demo::semantics::parse(&bad_after_finding, &mut sf_parse).unwrap_err();
    assert!(matches!(err_parse, byte_sem_demo::semantics::Error::Syntax(_)), "syntax must beat finding: {err_parse:?}");
    let mut ahead = byte_sem_demo::token::ahead(&bad_after_finding);
    let err_cur = byte_sem_demo::semantics::parse_cursor(&mut ahead, &mut sf_cur).unwrap_err();
    assert_eq!(err_cur, byte_sem_demo::semantics::Error::Semantic("bad byte 5".into()));

    // Default byte-lexer nesting limit (512) is enforced cleanly.
    let mut too_deep = vec![0x91; 513];
    too_deep.push(0xC0);
    let mut s = BState::default();
    let e = byte_sem_demo::semantics::parse(&too_deep, &mut s).unwrap_err();
    assert!(matches!(e, byte_sem_demo::semantics::Error::Syntax(ref se) if matches!(se.kind(), parso::ErrorKind::Limit { what: "nesting", limit: 512 })), "{e:?}");

    // Valid deep nesting (20,000 levels) must stay off the Rust call stack.
    let depth = 20_000usize;
    let mut deep = vec![0x91; depth];
    deep.push(0xC0);
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut ahead = byte_sem_demo::token::ahead(&deep);
            ahead.set_max_depth(depth + 1);
            let mut s = BState::default();
            let mut v = byte_sem_demo::semantics::parse_cursor(&mut ahead, &mut s).expect("deep byte parse");
            let mut levels = 0usize;
            while let BVal::Arr(mut items) = v {
                assert_eq!(items.len(), 1);
                v = items.pop().unwrap();
                levels += 1;
            }
            assert_eq!(levels, depth);
            assert_eq!(v, BVal::Nil);
        })
        .unwrap()
        .join()
        .unwrap();
}

// Text grammar exercising `is_cyclic_list` with 10,000-element flat lists and deep nesting.
parso::parser! {
    cyclic_list_demo {
        ws = [' '];
        N = ['0'..='9']+;
        start val;
        semantics;
        rule val {
            N = "num",
            "[" val* "]" = "arr",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CVal {
    Num(i64),
    Arr(Vec<CVal>),
}

#[derive(Default)]
struct CState;
impl<'i> cyclic_list_demo::semantics::Semantics<'i> for CState {
    type Error = std::convert::Infallible;
    type Val = CVal;
    fn val_num(&mut self, _: Span, s: &'i str) -> Result<CVal, std::convert::Infallible> {
        Ok(CVal::Num(s.parse().unwrap()))
    }
    fn val_arr(&mut self, _: Span, items: Vec<CVal>) -> Result<CVal, std::convert::Infallible> {
        Ok(CVal::Arr(items))
    }
}

#[test]
fn cyclic_list_accumulator_matches_lr_tape_and_cursor() {
    let mut wide = String::from("[");
    for i in 0..10_000 {
        if i > 0 {
            wide.push(' ');
        }
        wide.push_str(&i.to_string());
    }
    wide.push(']');
    let nested = "[1 [2 3] [] [4 [5 6] 7] 8]";
    for input in [nested, wide.as_str()] {
        let scan = cyclic_list_demo::token::structural(input).unwrap();
        let rw = cyclic_list_demo::semantics::parse_tokens(input, &scan.spans, &scan.kinds, &mut CState).unwrap();
        let rl = cyclic_list_demo::semantics::__parso_parse_tokens_lr(input, &scan.spans, &scan.kinds, &mut CState).unwrap();
        let rt = cyclic_list_demo::semantics::parse_tokens_by_tape(input, &scan.spans, &scan.kinds, &mut CState).unwrap();
        let mut ta = cyclic_list_demo::token::ahead(input);
        let rc = cyclic_list_demo::semantics::parse_cursor(&mut ta, &mut CState).unwrap();
        let mut ba = parso::read::Batch::new(input, scan.spans.clone(), scan.kinds.clone());
        let rb = cyclic_list_demo::semantics::parse_cursor(&mut ba, &mut CState).unwrap();
        assert_eq!(rw, rl);
        assert_eq!(rl, rt);
        assert_eq!(rt, rc);
        assert_eq!(rc, rb);
    }
}

// Text grammar exercising cyclic `sep(expr, ",")` across batch, LR, tape, cursor, and session.
parso::parser! {
    cyclic_sep_demo {
        ws = [' '];
        N = ['0'..='9']+;
        start expr;
        semantics;
        rule expr {
            N = "num",
            "[" sep(expr, ",") "]" = "arr",
        }
    }
}

#[derive(Default)]
struct SepState;
impl<'i> cyclic_sep_demo::semantics::Semantics<'i> for SepState {
    type Error = std::convert::Infallible;
    type Expr = CVal;
    fn expr_num(&mut self, _: Span, s: &'i str) -> Result<CVal, std::convert::Infallible> {
        Ok(CVal::Num(s.parse().unwrap()))
    }
    fn expr_arr(&mut self, _: Span, items: Vec<CVal>) -> Result<CVal, std::convert::Infallible> {
        Ok(CVal::Arr(items))
    }
}

#[test]
fn cyclic_sep_matches_lr_tape_cursor_and_session() {
    let mut wide = String::from("[");
    for i in 0..10_000 {
        if i > 0 {
            wide.push(',');
        }
        wide.push_str(&i.to_string());
    }
    wide.push(']');
    let cases = ["[]", "[1]", "[1,2,3,4]", "[[1,2],[3,[4,5]],6]", wide.as_str()];
    for input in cases {
        let scan = cyclic_sep_demo::token::structural(input).unwrap();
        let rw = cyclic_sep_demo::semantics::parse_tokens(input, &scan.spans, &scan.kinds, &mut SepState).unwrap();
        let rl = cyclic_sep_demo::semantics::__parso_parse_tokens_lr(input, &scan.spans, &scan.kinds, &mut SepState).unwrap();
        let mut tape = Vec::new();
        cyclic_sep_demo::grammar::parse_kinds(&scan.kinds, &mut tape).unwrap();
        let rf = cyclic_sep_demo::semantics::fold(input, &scan.spans, &tape, &mut SepState).unwrap();
        let mut ta = cyclic_sep_demo::token::ahead(input);
        let rc = cyclic_sep_demo::semantics::parse_cursor(&mut ta, &mut SepState).unwrap();
        let mut ba = parso::read::Batch::new(input, scan.spans.clone(), scan.kinds.clone());
        let ro = cyclic_sep_demo::semantics::parse_one(&mut ba, &mut SepState).unwrap();
        assert_eq!(rw, rl, "batch vs LR on len {}", input.len());
        assert_eq!(rl, rf, "LR vs fold on len {}", input.len());
        assert_eq!(rf, rc, "fold vs cursor on len {}", input.len());
        assert_eq!(rc, ro, "cursor vs parse_one on len {}", input.len());

        // Whole-slice session.
        let mut sess = cyclic_sep_demo::semantics::Parser::new(input, &scan.spans);
        let p = sess.advance_kinds(&scan.kinds, true, u32::MAX, &mut SepState);
        assert!(matches!(p, cyclic_sep_demo::semantics::Progress::Finished), "session whole on len {}: {p:?}", input.len());
        assert_eq!(sess.take_root(), rl, "session whole vs LR on len {}", input.len());

        // One-token-at-a-time session.
        if input.len() < 128 {
            let mut sess = cyclic_sep_demo::semantics::Parser::new(input, &scan.spans);
            let mut i = 0usize;
            loop {
                let p = if i < scan.kinds.len() {
                    let k = scan.kinds[i];
                    i += 1;
                    sess.advance(cyclic_sep_demo::semantics::Input::Token(k), &mut SepState)
                } else {
                    sess.advance(cyclic_sep_demo::semantics::Input::Eof, &mut SepState)
                };
                match p {
                    cyclic_sep_demo::semantics::Progress::NeedInput
                    | cyclic_sep_demo::semantics::Progress::Output => {}
                    cyclic_sep_demo::semantics::Progress::Finished => break,
                    cyclic_sep_demo::semantics::Progress::Error => panic!("{:?}", sess.take_error()),
                }
            }
            assert_eq!(sess.take_root(), rl, "session 1-tok vs LR on {input}");
        }
    }
}

// Move-only + nesting-limited cyclic `sep(expr, ",")` verifying zero double-drop / leak.
parso::parser! {
    cyclic_sep_move_only {
        ws = [' '];
        Num = ['0'..='9']+;
        start expr;
        semantics;
        nesting 8;
        rule expr {
            "[" sep(expr, ",") "]" = "arr",
            Num = "num",
        }
    }
}

impl<'i> cyclic_sep_move_only::semantics::Semantics<'i> for OwnDropState {
    type Error = &'static str;
    type Expr = OwnDrop;
    fn expr_arr(&mut self, _: Span, items: Vec<OwnDrop>) -> Result<OwnDrop, &'static str> {
        let mut s = String::from("[");
        for (i, item) in items.into_iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&item.text);
        }
        s.push(']');
        self.log.push(format!("arr:{s}"));
        Ok(OwnDrop::new(s, &self.alive))
    }
    fn expr_num(&mut self, _: Span, text: &'i str) -> Result<OwnDrop, &'static str> {
        self.log.push(format!("num:{text}"));
        if self.fail_on == Some(text) {
            return Err("boom");
        }
        Ok(OwnDrop::new(text.to_string(), &self.alive))
    }
}

// Acyclic `sep(Num, ",")` delegating to a `TailLoop` tail.
parso::parser! {
    acyclic_sep_demo {
        ws = [' '];
        Num = ['0'..='9']+;
        start doc;
        semantics;
        rule doc {
            "[" sep(Num, ",") "]" = "arr",
        }
    }
}

struct AcycSepState;
impl<'i> acyclic_sep_demo::semantics::Semantics<'i> for AcycSepState {
    type Error = std::convert::Infallible;
    type Doc = Vec<i64>;
    fn doc_arr(&mut self, _: Span, items: Vec<&'i str>) -> Result<Vec<i64>, std::convert::Infallible> {
        Ok(items.into_iter().map(|s| s.parse().unwrap()).collect())
    }
}

#[test]
fn sep_move_only_nesting_and_acyclic_tail_loop() {
    for input in ["[]", "[1]", "[1,2,3]", "[[1,2],[3,[4,5]],6]"] {
        let mut sw = OwnDropState::new(None);
        let rw = cyclic_sep_move_only::semantics::parse(input, &mut sw).unwrap();
        let scan = cyclic_sep_move_only::token::structural(input).unwrap();
        let mut sl = OwnDropState::new(None);
        let rl = cyclic_sep_move_only::semantics::__parso_parse_tokens_lr(input, &scan.spans, &scan.kinds, &mut sl).unwrap();
        assert_eq!(rw.text, rl.text);
        assert_eq!(sw.log, sl.log);
        drop(rw);
        drop(rl);
        assert_eq!(sw.alive.get(), 0);
        assert_eq!(sl.alive.get(), 0);
    }
    // Semantic error after seeding first item drops `first` cleanly.
    let mut se = OwnDropState::new(Some("2"));
    let err = cyclic_sep_move_only::semantics::parse("[1,2,3]", &mut se).err().unwrap();
    assert_eq!(err, cyclic_sep_move_only::semantics::Error::Semantic("boom"));
    assert_eq!(se.alive.get(), 0);
    assert_eq!(se.log, ["num:1", "num:2"]);

    // Syntax error after seeding first item drops `first` cleanly.
    let mut ss = OwnDropState::new(None);
    assert!(matches!(cyclic_sep_move_only::semantics::parse("[1,2,", &mut ss).err().unwrap(), cyclic_sep_move_only::semantics::Error::Syntax(_)));
    assert_eq!(ss.alive.get(), 0);

    // Nesting limit enforced accurately through seeded sep.
    let mut sn = OwnDropState::new(None);
    assert!(matches!(cyclic_sep_move_only::semantics::parse("[[[[[[[[1]]]]]]]]", &mut sn).err().unwrap(), cyclic_sep_move_only::semantics::Error::Syntax(_)));
    assert_eq!(sn.alive.get(), 0);

    // Acyclic sep + TailLoop.
    let mut wide = String::from("[");
    let mut want = Vec::new();
    for i in 0..10_000i64 {
        if i > 0 {
            wide.push(',');
        }
        wide.push_str(&i.to_string());
        want.push(i);
    }
    wide.push(']');
    for (input, exp) in [("[]", vec![]), ("[7]", vec![7]), ("[1,2,3]", vec![1, 2, 3]), (wide.as_str(), want)] {
        assert_eq!(acyclic_sep_demo::semantics::parse(input, &mut AcycSepState).unwrap(), exp);
        let mut ahead = acyclic_sep_demo::token::ahead(input);
        assert_eq!(acyclic_sep_demo::semantics::parse_cursor(&mut ahead, &mut AcycSepState).unwrap(), exp);
    }
}

// ---------------------------------------------------------------------------
// Batch 1 regression tests
// ---------------------------------------------------------------------------

// 1. Byte parser with `ignore` compiles and parses input containing ignored tokens.
parso::parser! {
    pub bytes byte_ignore_demo {
        Pad = 0x00;
        Val = 0x01;
        ignore Pad;
        start doc;
        semantics;
        rule doc {
            Val+ = "vals",
        }
    }
}

struct ByteIgnoreState;
impl<'i> byte_ignore_demo::semantics::Semantics<'i> for ByteIgnoreState {
    type Error = &'static str;
    type Doc = usize;
    fn doc_vals(&mut self, _: Span, vals: Vec<()>) -> Result<usize, &'static str> {
        Ok(vals.len())
    }
}

#[test]
fn byte_parser_with_ignore_parses_ignored_tokens() {
    let input = b"\x00\x01\x00\x01\x00";
    assert_eq!(byte_ignore_demo::semantics::parse(input, &mut ByteIgnoreState).unwrap(), 2);
}

// 2. Moded lexer `PopAtBase` does not emit the illegal popping token from `next_chunk`.
parso::lexer! {
    pub ModedPopDemo {
        ws = [' '];
        Open = '(' => push inner;
        Word = ['a'..='z']+;
        StrayClose = ')' => pop;
        mode inner {
            ws = [' '];
            InnerWord = ['a'..='z']+;
            Close = ')' => pop;
        }
    }
}

#[test]
fn moded_lexer_pop_at_base_does_not_leak_illegal_token() {
    let mut src = modedpopdemo::TokenSource::new(")");
    let mut out = modedpopdemo::Structural { spans: Vec::new(), kinds: Vec::new() };
    let res = src.next_chunk(&mut out);
    assert!(res.is_err(), "expected PopAtBase error, got {res:?}");
    assert!(out.kinds.is_empty(), "illegal token must not be emitted: {:?}", out.kinds);

    let mut src2 = modedpopdemo::TokenSource::new("abc )");
    let mut out2 = modedpopdemo::Structural { spans: Vec::new(), kinds: Vec::new() };
    let res2 = src2.next_chunk(&mut out2);
    assert_eq!(res2, Ok(modedpopdemo::Chunk::More), "valid tokens before PopAtBase yield first, got {res2:?}");
    assert_eq!(out2.kinds.len(), 1, "only valid token before StrayClose should be emitted: {:?}", out2.kinds);
    let res3 = src2.next_chunk(&mut out2);
    assert!(res3.is_err(), "expected PopAtBase error on follow-up call, got {res3:?}");
    assert!(out2.kinds.is_empty(), "illegal token must not be emitted: {:?}", out2.kinds);
}

// 3. `parse_cursor` empty reduction at `tok_idx == 0` with leading whitespace produces `Span::new(0, 0)`.
parso::parser! {
    pub leading_empty_demo {
        ws = [' '];
        Id = ['a'..='z']+;
        start doc;
        semantics;
        rule doc {
            opt Id = "doc",
        }
        rule opt {
            = "empty",
        }
    }
}

struct LeadingEmptyState;
impl<'i> leading_empty_demo::semantics::Semantics<'i> for LeadingEmptyState {
    type Error = &'static str;
    type Doc = (u32, u32);
    type Opt = (u32, u32);
    fn opt_empty(&mut self, sp: Span) -> Result<(u32, u32), &'static str> {
        Ok((sp.start, sp.end))
    }
    fn doc_doc(&mut self, _: Span, opt: (u32, u32), _: &'i str) -> Result<(u32, u32), &'static str> {
        Ok(opt)
    }
}

#[test]
fn parse_cursor_empty_span_at_start_matches_parse_tokens() {
    let input = "   abc";
    let tok = leading_empty_demo::semantics::parse(input, &mut LeadingEmptyState).unwrap();
    let mut ahead = leading_empty_demo::token::ahead(input);
    let cur = leading_empty_demo::semantics::parse_cursor(&mut ahead, &mut LeadingEmptyState).unwrap();
    assert_eq!(cur, (0, 0));
    assert_eq!(cur, tok);
}

// 4. `parse_one` succeeds on two consecutive values of a `Lazy({EOF})` start rule.
parso::parser! {
    pub lazy_parse_one_demo {
        ws = [' '];
        Num = ['0'..='9']+;
        start item;
        semantics;
        rule item {
            "(" Num ")" = "wrap",
        }
    }
}

struct LazyOneState;
impl<'i> lazy_parse_one_demo::semantics::Semantics<'i> for LazyOneState {
    type Error = &'static str;
    type Item = i64;
    fn item_wrap(&mut self, _: Span, n: &'i str) -> Result<i64, &'static str> {
        Ok(n.parse().unwrap())
    }
}

#[test]
fn parse_one_reads_consecutive_lazy_start_values() {
    let mut ahead = lazy_parse_one_demo::token::ahead("(1) (2)");
    assert_eq!(lazy_parse_one_demo::semantics::parse_one(&mut ahead, &mut LazyOneState).unwrap(), 1);
    assert_eq!(lazy_parse_one_demo::semantics::parse_one(&mut ahead, &mut LazyOneState).unwrap(), 2);
}

// 5. `sess_nesting_check_at` updates `Parser::position()` on nesting overflow.
// 6. `advance_kinds(..., true, ...)` -> `advance(Input::Pending, ...)` resumes cleanly on fast Cyclic SCC.
#[test]
fn session_nesting_updates_position_and_pending_resume_after_eof_works() {
    let input = "[[[[[[[[[1]]]]]]]]]";
    let scan = cyclic_sep_move_only::token::structural(input).unwrap();
    let mut state = OwnDropState::new(None);
    let mut sess = cyclic_sep_move_only::semantics::Parser::new(input, &scan.spans);
    let p = sess.advance_kinds(&scan.kinds, true, u32::MAX, &mut state);
    assert!(matches!(p, cyclic_sep_move_only::semantics::Progress::Error), "expected nesting error: {p:?}");
    assert!(sess.position() > 0, "position must advance past base on nesting overflow, got 0");
    assert_eq!(state.alive.get(), 0);

    // Resume via `Input::Pending` after `advance_kinds(..., true, 1, ...)`.
    let input2 = "[[1,2],[3,4]]";
    let scan2 = cyclic_sep_demo::token::structural(input2).unwrap();
    let mut sess2 = cyclic_sep_demo::semantics::Parser::new(input2, &scan2.spans);
    let mut p = sess2.advance_kinds(&scan2.kinds, true, 1, &mut SepState);
    while matches!(p, cyclic_sep_demo::semantics::Progress::Output) {
        if sess2.position() == scan2.kinds.len() {
            p = sess2.advance(cyclic_sep_demo::semantics::Input::Pending, &mut SepState);
        } else {
            p = sess2.advance_kinds(&scan2.kinds[sess2.position()..], true, 1, &mut SepState);
        }
    }
    assert!(matches!(p, cyclic_sep_demo::semantics::Progress::Finished), "unexpected progress: {p:?}");
    let want2 = cyclic_sep_demo::semantics::parse(input2, &mut SepState).unwrap();
    assert_eq!(sess2.take_root(), want2);
}

// ---- `@action` inside EBNF (`?`, `*`, `+`, `sep`, `sep1_trailing`) ----

parso::parser! {
    pub ebnf_action_demo {
        ws = [' '];
        Id = ['a'..='z']+;
        start doc;
        semantics;
        rule doc {
            "(" (@opt_hit Id)? ")" "{" (@star_hit Id)* "}" "[" (@plus_hit Id)+ "]" "<" sep(@sep_hit Id, ",") ">" "!" sep1_trailing(@tr_hit Id, ";") = "all",
        }
    }
}

struct EbnfActionState {
    log: Vec<(&'static str, String, (u32, u32))>,
}

impl<'i> ebnf_action_demo::semantics::Semantics<'i> for EbnfActionState {
    type Error = &'static str;
    type Doc = usize;
    type OptHit = &'i str;
    type StarHit = &'i str;
    type PlusHit = &'i str;
    type SepHit = &'i str;
    type TrHit = &'i str;

    fn opt_hit(&mut self, span: Span) -> Result<&'i str, &'static str> {
        self.log.push(("opt", String::new(), (span.start, span.end)));
        Ok("opt")
    }
    fn star_hit(&mut self, span: Span) -> Result<&'i str, &'static str> {
        self.log.push(("star", String::new(), (span.start, span.end)));
        Ok("star")
    }
    fn plus_hit(&mut self, span: Span) -> Result<&'i str, &'static str> {
        self.log.push(("plus", String::new(), (span.start, span.end)));
        Ok("plus")
    }
    fn sep_hit(&mut self, span: Span) -> Result<&'i str, &'static str> {
        self.log.push(("sep", String::new(), (span.start, span.end)));
        Ok("sep")
    }
    fn tr_hit(&mut self, span: Span) -> Result<&'i str, &'static str> {
        self.log.push(("tr", String::new(), (span.start, span.end)));
        Ok("tr")
    }
    fn doc_all(
        &mut self,
        _: Span,
        opt: Option<(&'i str, &'i str)>,
        star: Vec<(&'i str, &'i str)>,
        plus: Vec<(&'i str, &'i str)>,
        sep: Vec<(&'i str, &'i str)>,
        tr: Vec<(&'i str, &'i str)>,
    ) -> Result<usize, &'static str> {
        Ok(usize::from(opt.is_some()) + star.len() + plus.len() + sep.len() + tr.len())
    }
}

#[test]
fn actions_inside_ebnf_match_lr_and_session_and_keep_ast_transparent() {
    for input in [
        "() {} [p] <> ! t",
        "(o) {a b} [p q] <x, y> ! ta; tb;",
    ] {
        let scan = ebnf_action_demo::token::structural(input).unwrap();
        let mut s_walk = EbnfActionState { log: Vec::new() };
        let mut s_lr = EbnfActionState { log: Vec::new() };
        let mut s_sess = EbnfActionState { log: Vec::new() };

        let r_walk = ebnf_action_demo::semantics::parse_tokens(input, &scan.spans, &scan.kinds, &mut s_walk).unwrap();
        let r_lr = ebnf_action_demo::semantics::__parso_parse_tokens_lr(input, &scan.spans, &scan.kinds, &mut s_lr).unwrap();
        let mut sess = ebnf_action_demo::semantics::Parser::new(input, &scan.spans);
        let mut p = sess.advance_kinds(&scan.kinds, true, u32::MAX, &mut s_sess);
        while matches!(p, ebnf_action_demo::semantics::Progress::Output) {
            p = if sess.position() == scan.kinds.len() {
                sess.advance(ebnf_action_demo::semantics::Input::Pending, &mut s_sess)
            } else {
                sess.advance_kinds(&scan.kinds[sess.position()..], true, u32::MAX, &mut s_sess)
            };
        }
        assert!(matches!(p, ebnf_action_demo::semantics::Progress::Finished), "{p:?}");
        let r_sess = sess.take_root();

        assert_eq!(r_walk, r_lr, "{input}");
        assert_eq!(r_walk, r_sess, "{input}");
        assert_eq!(s_walk.log, s_lr.log, "{input}");
        assert_eq!(s_walk.log, s_sess.log, "{input}");

        // AST parses the same input transparently.
        assert!(ebnf_action_demo::parse(input).is_ok(), "{input}");
    }
}
