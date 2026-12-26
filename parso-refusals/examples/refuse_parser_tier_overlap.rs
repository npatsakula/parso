//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::parser! {
    pub calc {
        ws = [' '];
        Num = ['0'..='9']+;
        start e;
        rule e {
            left { e "+" e = "add" }
            left { e "+" e = "plus" }
            Num = "num",
        }
    }
}

fn main() {}
