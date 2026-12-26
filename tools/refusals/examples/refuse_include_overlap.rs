//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`. The union of the includer and the
//! parser its `use` names is refused as one parser is — the tokens of
//! the two both matching some text — said at the `use`, over this
//! parser, with a note of the line in the parser included.
parso::parser! {
    pub conf {
        use inner::date as d;
        ws = [' '];
        Int = ['0'..='9']+;
        start entry;
        rule entry { key:Int "=" on:d_date }
    }
}

fn main() {}
