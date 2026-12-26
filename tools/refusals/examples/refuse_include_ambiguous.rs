//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`. Two productions of the union parse
//! one sentence — the inner's rule under `d_` and this parser's own of
//! the inner's tokens — so the grammar is ambiguous, and refused.
parso::parser! {
    pub conf {
        use inner::date as d;
        ws = [' '];
        Key = ['a'..='z']+;
        Semi = ";";
        start value;
        rule value {
            key:Key "=" on:d_date semi:Semi = "stamp",
            Key "=" DYear "-" DTwo "-" DTwo Semi = "raw",
        }
    }
}

fn main() {}
