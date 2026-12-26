//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub bytes T {
        A = 0x01 items(u8);
        end E;
        end F;
    }
}

fn main() {}
