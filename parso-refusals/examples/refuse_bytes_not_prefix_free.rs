//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::lexer! {
    pub bytes T {
        A = 0x01;
        B = 0x01 0x02 bytes(u8);
    }
}

fn main() {}
