//! The outer half of the include lane's two-crate fixture: a parser
//! whose `use` names `inner::date`, included under `d` at expansion
//! time through the description the inner exports — the rules and
//! tokens of it a sub-language of this parser's, the whole checked as
//! one parser is, each includer paying for proving the union.

parso::parser! {
    pub conf {
        use inner::date as d;
        ws = [' '];
        Key = ['a'..='z' '_']+;
        start entry;
        rule entry { key:Key "=" on:d_stamp }
    }
}

#[cfg(test)]
mod tests {
    use super::conf;

    #[test]
    fn parses_included_dstamp() {
        let text = "a_record_of_the_time_of_last_change = 1999-12-31T10:15:37";
        let tree = conf::parse(text).expect("the whole parses the two as one");
        let conf::Entry { key, on, .. } = &tree;
        assert_eq!(*key, "a_record_of_the_time_of_last_change");
        let conf::DStamp { date, time, .. } = on;
        assert_eq!(&text[date.span().range()], "1999-12-31");
        assert_eq!(&text[time.span().range()], "10:15:37");
        assert_eq!(on.span().range(), 38..57);
    }
}
