//! A program the macros refuse: what they say of it and where is pinned
//! by `parso-plan-lab/pins.py spans`. One token does not decide whether
//! an `else` is the inner `if`'s, and no sentence the search reaches has
//! two trees: a shift/reduce conflict with no witness.
parso::parser! {
    pub stmt {
        ws = [' '];
        Id = ['a'..='z']+;
        start s;
        rule s {
            "if" Id "then" s = "if",
            "if" Id "then" s "else" s = "ifelse",
            Id = "id",
        }
    }
}

fn main() {}
