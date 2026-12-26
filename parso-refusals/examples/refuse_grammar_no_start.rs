//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::lexer! {
    pub Vocab {
        ws = [' '];
        Id = ['a'..='z']+;
    }
}
parso::grammar! {
    g {
        tokens vocab;
        start missing;
        rule a { Id = "one" }
    }
}

fn main() {}
