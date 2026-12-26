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
