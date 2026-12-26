//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub bytes T {
        ws = 0x20;
        A = 0x01;
    }
}

fn main() {}
