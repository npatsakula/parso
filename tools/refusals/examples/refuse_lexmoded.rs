//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    Moded {
        ws = [' '];
        Id = ['a'..='z']+;
        Open = "{" => push inner;
        mode inner {
            ws = [' '];
            Word = ['a'..='z']+;
            Kw = "if";
            Close = "}" => pop;
        }
    }
}

fn main() {}
