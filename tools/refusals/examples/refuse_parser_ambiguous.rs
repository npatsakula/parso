//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser! {
    pub calc {
        ws = [' '];
        Num = ['0'..='9']+;
        start e;
        rule e {
            e "+" e = "add",
            e "times" e = "mul",
            Num = "num",
        }
    }
}

fn main() {}
