//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser! {
    cyc {
        ws = [' '];
        Id = ['a'..='z']+;
        start a;
        rule a {
            a  = "again",
            Id = "id",
               = "nil",
        }
    }
}

fn main() {}
