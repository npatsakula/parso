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
        skip f;
        rule e { Id '+' = "id" }
    }
}

fn main() {}
