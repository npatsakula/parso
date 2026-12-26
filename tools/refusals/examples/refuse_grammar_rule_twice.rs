//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub Vocab {
        ws = [' '];
        Id = ['a'..='z']+;
    }
}
parso::grammar! {
    g {
        tokens vocab;
        start a;
        rule a { Id = "one" }
        rule a { Id Id = "two" }
    }
}

fn main() {}
