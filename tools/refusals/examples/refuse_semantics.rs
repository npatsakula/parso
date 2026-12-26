//! Semantics directives and actions refused at expansion time: pinned by
//! `tools/plan-lab/pins.py spans`.

parso::parser! {
    action_without_semantics {
        ws = [' '];
        Id = ['a'..='z']+;
        start doc;
        rule doc { Id @act = "one" }
    }
}

parso::parser! {
    output_without_semantics {
        ws = [' '];
        Id = ['a'..='z']+;
        start doc;
        output doc_one;
        rule doc { Id = "one" }
    }
}

parso::parser! {
    silent_without_semantics {
        ws = [' '];
        Id = ['a'..='z']+;
        start doc;
        silent doc;
        rule doc { Id = "one" }
    }
}

fn main() {}
