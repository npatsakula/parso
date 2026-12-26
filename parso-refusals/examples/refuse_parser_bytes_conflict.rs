//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::parser! {
    pub bytes fmt {
        Int = 0x01 any;
        Pair = 0x01 any any;
        start v;
        rule v { Int = "int", Pair = "pair" }
    }
}

fn main() {}
