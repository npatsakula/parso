//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub T {
        ws = [' '];
        let d = ['0'..='9'];
        let d = ['1'..='9'];
        Num = d+;
    }
}

fn main() {}
