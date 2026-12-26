//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`. A grammar of one tree a sentence
//! that no proof here clears: after an `a`, one token does not say
//! whether it was the middle of the sentence.
parso::grammar! {
    pal {
        start s;
        rule s {
            'a' s 'a' = "aa",
            'b' s 'b' = "bb",
            'a' = "a",
            'b' = "b",
            = "empty",
        }
    }
}

fn main() {}
