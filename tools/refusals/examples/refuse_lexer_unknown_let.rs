//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub T {
        ws = [' '];
        let digit = ['0'..='9'];
        Num = digit+ dot digit+;
    }
}

fn main() {}
