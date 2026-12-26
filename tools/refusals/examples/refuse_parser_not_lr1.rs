//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser! {
    pub two {
        ws = [' '];
        C = 'c';
        X = 'x';
        Y = 'y';
        Z = 'z';
        start s;
        rule s {
            a X Y = "one",
            b X Z = "two",
        }
        rule a { C = "a", }
        rule b { C = "b", }
    }
}

fn main() {}
