//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::parser! {
    pub logic {
        ws = [' '];
        Id = ['a'..='z']+;
        start e;
        rule e {
            e "and" e = "and",
            "not" e = "not",
            Id = "id",
        }
    }
}

fn main() {}
