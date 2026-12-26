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
    sum {
        tokens vocab;
        start total;
        terminal '+' = Plus;
        rule total {
            Id '+' Number = "add",
            Id = "one",
        }
    }
}

fn main() {}
