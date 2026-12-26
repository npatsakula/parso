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

// A `skip` rule emits a recognizer over `parso::source::Kinds`.
parso::grammar! {
    list {
        tokens vocab;
        start items;
        terminal '+' = Plus;
        skip items;
        choose more;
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
