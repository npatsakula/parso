//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`.
parso::lexer! {
    pub T {
        ws = [' '];
        Pad = " x";
        Id = ['a'..='z']+;
    }
}

fn main() {}
