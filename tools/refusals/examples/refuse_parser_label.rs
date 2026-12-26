//! A program the macros refuse: what they say of it and where is pinned
//! by `tools/plan-lab/pins.py spans`.
parso::parser!(p { ws = [' ']; Id = ['a'..='z']+; start doc; rule doc { Id = "x-y", Id Id = "two words" } });

fn main() {}
