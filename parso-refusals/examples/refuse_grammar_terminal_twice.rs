//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::lexer! {
    pub Vocab {
        ws = [' '];
        Id = ['a'..='z']+;
        Plus = "+";
    }
}
parso::grammar! {
    g {
        tokens vocab;
        start a;
        terminal '+' = Plus;
        terminal '+' = Plus;
        rule a { Id '+' Id = "add" }
    }
}

fn main() {}
