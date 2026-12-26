//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser! {
    pub lang {
        ws = [' '];
        Id = ['a'..='z']+;
        Word = ['a'..='c']+;
        start e;
        rule e {
            "let" Id = "bind",
            Word = "word",
        }
    }
}

fn main() {}
