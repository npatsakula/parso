//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub T {
        ws = [' '];
        Let = "let";
        Id = ['a'..='z']+;
    }
}

fn main() {}
