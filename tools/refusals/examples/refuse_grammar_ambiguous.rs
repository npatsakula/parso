//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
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
        start e;
        terminal '+' = Plus;
        rule e {
            e '+' e = "add",
            Id = "one",
        }
    }
}

fn main() {}
