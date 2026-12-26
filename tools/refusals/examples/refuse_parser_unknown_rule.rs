//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser! {
    pub lang {
        ws = [' '];
        Id = ['a'..='z']+;
        start e;
        rule e {
            Id tail = "bind",
        }
    }
}

fn main() {}
