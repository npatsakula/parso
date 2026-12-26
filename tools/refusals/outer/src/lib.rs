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
