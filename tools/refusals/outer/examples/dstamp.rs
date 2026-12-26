//! What the includer parses: the inner's `stamp` under `d_`, its tree
//! the outer's own type — a copy, not the inner's — at where it stood
//! in the text. Run by `cargo run -p outer --example dstamp`.

use outer::conf;

fn main() {
    let text = "a_record_of_the_time_of_last_change = 1999-12-31T10:15:37";
    let tree = conf::parse(text).expect("the whole parses the two as one");
    let conf::Entry { key, on, .. } = &tree;
    assert_eq!(*key, "a_record_of_the_time_of_last_change");
    let conf::DStamp { date, time, .. } = on;
    assert_eq!(&text[date.span().range()], "1999-12-31");
    assert_eq!(&text[time.span().range()], "10:15:37");
    assert_eq!(on.span().range(), 38..57);
    println!("{on:?}");
}
