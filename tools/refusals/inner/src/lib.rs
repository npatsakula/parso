//! The inner half of the include lane's two-crate fixture: a date and
//! a time, `stamp` the rule another crate's `use` names. Its
//! `parser!` exports `description!` beside the module, what an
//! includer in another crate fetches at expansion time.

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
