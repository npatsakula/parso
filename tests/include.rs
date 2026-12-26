//! The include lane end to end: a `parser!` whose `use` names another
//! parser of this crate, fetched through the `description!` the named
//! parser exports, and the union the includer expands to — the same
//! two crates the fixture under `tools/refusals` is, in one.

#![cfg(feature = "macros")]

mod inner {
    parso::parser! {
        pub date {
            ws = [' '];
            let digit = ['0'..='9'];
            Year = digit digit digit digit;
            Two  = digit digit;
            start stamp;
            rule stamp { date:date "T" time:time }
            rule date  { year:Year "-" month:Two "-" day:Two }
            rule time  { hour:Two ":" minute:Two ":" second:Two }
        }
    }
}

parso::parser! {
    pub conf {
        use inner::date as d;
        ws = [' '];
        Key = ['a'..='z' '_']+;
        start entry;
        rule entry { key:Key "=" on:d_stamp }
    }
}

/// What the `use` included: the whole parses the inner's language as
/// part of its own, the tree of it in the includer's own types — the
/// included rule a copy, `DStamp` of `d_stamp`, not the inner's — and
/// every node where it stood.
#[test]
fn a_use_includes_the_named_parser_whole() {
    let text = "a_record_of_the_time_of_last_change = 1999-12-31T10:15:37";
    let tree = conf::parse(text).expect("the whole parses the two as one");
    let conf::Entry { key, on, .. } = &tree;
    assert_eq!(*key, "a_record_of_the_time_of_last_change");
    // The stamp is the inner's rule under `d_`, its tree the outer's
    // own type, and its span where it stood in the text.
    let conf::DStamp { date, time, .. } = on;
    assert_eq!(&text[date.span().range()], "1999-12-31");
    assert_eq!(&text[time.span().range()], "10:15:37");
    assert_eq!(on.span().range(), 38..57);
    // What the inner's own start rule was is not the outer's: the
    // entry is done at the stamp, and a stamp cut short is refused
    // where it stops.
    assert!(conf::parse("a_record_of_the_time_of_last_change = 1999-12-31")
        .unwrap_err()
        .offset()
        .is_some());
    // The includer exports its whole: what includes it fetches the
    // union, the `use` lines gone.
    assert!(conf::DSL.contains("rule d_stamp") && !conf::DSL.contains("use "), "{}", conf::DSL);
}
