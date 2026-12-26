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

#[test]
fn the_facade_alone_lexes_and_parses() {
    let tokens = vocab::lexer().lex("a + b".chars()).expect("lexes");
    assert_eq!(tokens.len(), 3);
    assert!(sum::grammar().compile(&sum::START).unwrap().uses_lr());
}
