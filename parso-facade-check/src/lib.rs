//! Builds, or the emission reaches past the facade. See `Cargo.toml`.

parso::lexer! {
    pub Vocab {
        ws = [' '];
        Id = ['a'..='z']+;
        Plus = "+";
    }
}

parso::grammar! {
    sum {
        tokens vocab;
        start total;
        terminal '+' = Plus;

        rule total {
            Id '+' total = "add",
            Id           = "one",
        }
    }
}

// A `skip` rule emits a recognizer over `parso::source::Kinds`, and `steps`
// positions that read through `parso::source::Toks`.
parso::grammar! {
    list {
        tokens vocab;
        start items;
        terminal '+' = Plus;
        skip items;
        choose more;
        steps;
        ast;

        rule items {
            Id more = "first",
        }
        rule more {
            = "end",
            '+' Id more = "next",
        }
    }
}

parso::lexer! {
    pub Nested {
        ws = [' '];
        Word = ['a'..='z']+;
        Open = "(" => push inner;

        mode inner {
            Text = ['a'..='z' ' ']+;
            Close = ")" => pop;
        }
    }
}

#[test]
fn moded_output_resolves_through_the_facade_too() {
    let spans = nested::stepper().lex_str("a (b c) d").expect("lexes");
    assert_eq!(spans.len(), 5);
    assert_eq!(nested::lexer().lex("a (b c) d".chars()).expect("lexes").len(), 5);
}

#[test]
fn the_facade_alone_lexes_and_parses() {
    let tokens = vocab::lexer().lex("a + b".chars()).expect("lexes");
    assert_eq!(tokens.len(), 3);
    assert!(sum::grammar().compile(&sum::START).unwrap().uses_lr());
}

#[test]
fn a_skip_recognizer_resolves_through_the_facade() {
    use parso::source::KindSlice;
    let (good, bad) = ([vocab::K_Id, vocab::K_Plus, vocab::K_Id], [vocab::K_Id, vocab::K_Plus, vocab::K_Plus]);
    let mut s = KindSlice { kinds: &good, at: 0 };
    assert_eq!(list::skip_items(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, 3);
    let mut s = KindSlice { kinds: &bad, at: 0 };
    let state = list::skip_items(&mut s, &mut Vec::new()).expect_err("`+ +` is no list");
    assert_eq!((s.at, list::skip_items_expected(state).len()), (2, 1));
    assert_eq!(list::choose_more(vocab::K_Plus), Some(list::Prod::next));
    assert_eq!(list::choose_more(vocab::K_Id), None);
}

#[test]
fn a_typed_tree_resolves_through_the_facade() {
    use list::ast::{Items, More};
    let text = "a + b";
    let scan = vocab::structural(text).expect("lexes");
    let tree = list::ast::parse_tokens(text, &scan.spans, &scan.kinds).expect("parses");
    assert_eq!(tree, Items::First("a", More::Next("b", Box::new(More::End))));
}

#[test]
fn steps_resolve_through_the_facade() {
    use list::steps::{begin, Choice_items, Choice_more, Refused, Root};
    use parso::source::{Kinds, Tok, Toks, TK_END};
    struct Cur<'a>(&'a [u8], usize);
    impl Kinds for Cur<'_> {
        fn peek_kind(&mut self) -> u8 {
            self.0.get(self.1).copied().unwrap_or(TK_END)
        }
        fn advance(&mut self) {
            self.1 += 1;
        }
    }
    impl Toks for Cur<'_> {
        fn take(&mut self) -> Tok {
            self.1 += 1;
            Tok { kind: self.0[self.1 - 1], start: self.1 as u32 - 1, len: 1 }
        }
    }
    fn items(cur: &mut Cur<'_>) -> Result<(Root, usize), &'static Refused> {
        let Choice_items::first(at) = begin().choose(cur.peek_kind())?;
        let (mut more, mut n) = (at.take(cur)?.1.enter(), 1);
        loop {
            match more.choose(cur.peek_kind())? {
                Choice_more::end(done) => return Ok((done, n)),
                Choice_more::next(at) => (more, n) = (at.take(cur)?.take(cur)?.1.enter(), n + 1),
            }
        }
    }
    let mut cur = Cur(&[vocab::K_Id, vocab::K_Plus, vocab::K_Id], 0);
    assert_eq!(items(&mut cur).map(|(_, n)| n).ok(), Some(2));
    let mut cur = Cur(&[vocab::K_Id, vocab::K_Plus, vocab::K_Plus], 0);
    let refused = items(&mut cur).expect_err("`+ +` is no list");
    assert_eq!((cur.1, refused.words), (2, "Id"));
}

// A byte lexer: counted tokens and an end token, scanned by two tables
// that name `parso::counted`.
parso::lexer! {
    pub bytes Frames {
        Nil  = 0xC0;
        Text = 0xD9 bytes(u8);
        List = [0x90..=0x9F] items(tag & 0x0F);
        end End;
    }
}

/// The kinds of `input`, or none if it doesn't lex.
pub fn frames_kinds(input: &[u8]) -> Vec<u8> {
    let _ = (frames::K_Nil, frames::Frames::Text, frames::Frames::End);
    frames::lex(input).map(|s| s.kinds).unwrap_or_default()
}

// A record by its pattern: what the two derives emit names `parso::record`.
#[derive(parso::record::Scan, parso::record::Print, Debug, PartialEq)]
#[scan("{name}={count}")]
pub struct Count<'a> {
    pub name: &'a str,
    pub count: u32,
}

#[test]
fn a_derived_record_reads_and_writes() {
    use parso::record::Print as _;
    let count: Count = parso::record::scan(b"lines=42").unwrap();
    assert_eq!(count, Count { name: "lines", count: 42 });
    let mut out = Vec::new();
    count.print(&mut out);
    assert_eq!(out, b"lines=42");
}
