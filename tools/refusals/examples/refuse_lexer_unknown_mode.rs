//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::lexer! {
    pub T {
        ws = [' '];
        Quote = "\"" => push text;
        mode string {
            Chars = [^'"']+;
            End = "\"" => pop;
        }
    }
}

fn main() {}
