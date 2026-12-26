//! `Parser::include`: another parser's rules and tokens under a prefix,
//! the whole checked as one parser — by a `use` in the text a reader
//! resolves, or called for a parser in hand.

use parso_dsl::{At, Pos, handle::Handle, parser, print, text};

const DATE: &str = r#"date {
    ws = [' '];
    let digit = ['0'..='9'];
    Year = digit digit digit digit;
    Two  = digit digit;
    Dash = "-";
    label Two = "two digits";
    start stamp;
    rule stamp { date:date "T" time:time }
    rule date { year:Year Dash month:Two Dash day:Two }
    rule time { hour:Two ":" minute:Two }
}"#;

/// The reader of a `use date as d;`: the date parser, and nothing else.
fn read(name: &str) -> Option<parser::Parser> {
    (name == "date").then(|| text::parser(DATE).unwrap())
}

/// A sum whose `+` is written as the text it is and declared no token
/// of its own: included in a mode, the mode makes the token.
const SUM: &str = r#"sum {
    ws = [' '];
    let digit = ['0'..='9'];
    Num = digit+;
    start sum;
    rule sum { lhs:Num "+" rhs:Num }
}"#;

fn whole(outer: &str, mode: Option<&str>) -> Result<Handle, String> {
    let (outer, date) = (text::parser(outer).unwrap(), text::parser(DATE).unwrap());
    let whole = outer.include("d", At { at: 0, source: 0 }, &date, mode).map_err(|e| e.message)?;
    Handle::build(&whole).map_err(|e| e.message)
}

#[test]
fn the_rules_reached_are_included_under_the_prefix() {
    let outer = text::parser(r#"conf { ws = [' ']; Key = ['a'..='z']+; Minus = "-"; start entry; rule entry { key:Key "=" on:d_date Minus? } }"#).unwrap();
    let whole = outer.include("d", At { at: 0, source: 0 }, &text::parser(DATE).unwrap(), None).unwrap();
    // `stamp` and `time` are reached by no rule, and are not there; the
    // token of `-` is the outer's, one token for one text.
    assert_eq!(
        print::parser(&whole),
        r#"conf {
    let d_digit = ['0'..='9'];
    ws = [' '];
    Key = ['a'..='z']+;
    Minus = "-";
    DYear = d_digit d_digit d_digit d_digit;
    DTwo = d_digit d_digit;
    start entry;
    label DTwo = "two digits";
    rule entry {
        key:Key "=" on:d_date [Minus],
    }
    rule d_date {
        year:DYear Minus month:DTwo Minus day:DTwo,
    }
}
"#
    );
    let handle = Handle::build(&whole).unwrap();
    let tree = handle.parse("born = 1999-12-31").unwrap();
    assert_eq!(tree.sexpr(b"born = 1999-12-31", false), "(entry\n  (Key \"born\")\n  (d_date (DYear \"1999\") (DTwo \"12\") (DTwo \"31\")))\n");
    assert_eq!(handle.parse("born = 1999-12").err().unwrap().offset(), Some(14));
}

#[test]
fn the_whole_is_refused_as_one_parser_is() {
    let overlap = whole(r#"conf { ws = [' ']; Int = ['0'..='9']+; start entry; rule entry { key:Int "=" on:d_date } }"#, None);
    assert_eq!(overlap.err().unwrap().split(':').nth(1).unwrap(), " tokens `Int` and `DYear` both match `0000`, and no order decides between tokens");
    let ambiguous = whole(r#"conf { ws = [' ']; start value; rule value { d_date = "on", DYear "-" DTwo "-" DTwo = "raw", } }"#, None);
    assert_eq!(ambiguous.err().unwrap(), "the grammar is ambiguous: `DYear '-' DTwo '-' DTwo` parses to two or more trees");
    let unused = whole(r#"conf { ws = [' ']; Key = ['a'..='z']+; start entry; rule entry { key:Key } }"#, None);
    assert_eq!(unused.err().unwrap(), "no rule here names a rule of `d`: one is said as `d_<rule>`");
    let twice = whole(r#"conf { ws = [' ']; Key = ['a'..='z']+; start entry; rule entry { key:Key d_date } rule d_date { Key } }"#, None);
    assert!(twice.err().unwrap().starts_with("`d_date` is a rule of the parser already"));
}

#[test]
fn a_mode_takes_the_included_tokens() {
    let outer = r#"tpl {
        use date as d in inside;
        ws = [' '];
        Open = "<" => push inside;
        mode inside { ws = [' ']; Close = ">" => pop; }
        start tpl;
        rule tpl { Open on:d_stamp Close }
    }"#;
    let whole = text::parser_with(outer, &read).unwrap();
    // The mode the `use` names is kept, for what is included in it.
    assert_eq!(
        whole.uses,
        [parser::Use {
            alias: "d".to_string(),
            mode: Some("inside".to_string()),
            at: At { at: outer.find("as d in").expect("the use") as u32 + "as ".len() as u32, source: 0 },
            text: Some(std::sync::Arc::from(DATE)),
        }]
    );
    let handle = Handle::build(&whole).unwrap();
    assert!(handle.parse("< 1999-12-31T10:15 >").is_ok());
    assert_eq!(handle.kinds(), ["Open", "Close", "DYear", "DTwo", "DDash", "DT", "DColon"]);
    assert_eq!(handle.parse("< 1999-12-31T10 >").err().unwrap().offset(), Some(16));
}

#[test]
fn a_use_in_the_text_reads_the_parser_it_names() {
    let outer = r#"conf {
        use date as d;
        ws = [' '];
        Key = ['a'..='z']+;
        Minus = "-";
        start entry;
        rule entry { key:Key "=" on:d_date [Minus] }
    }"#;
    let whole = text::parser_with(outer, &read).unwrap();
    // The same union `Parser::include` makes of the parser without the
    // `use`, which is what the `use` is read as.
    let plain = r#"conf {
        ws = [' '];
        Key = ['a'..='z']+;
        Minus = "-";
        start entry;
        rule entry { key:Key "=" on:d_date [Minus] }
    }"#;
    let made = text::parser(plain).unwrap().include("d", At { at: 0, source: 0 }, &text::parser(DATE).unwrap(), None).unwrap();
    assert_eq!(print::parser(&whole), print::parser(&made));
    let handle = Handle::build(&whole).unwrap();
    let tree = handle.parse("born = 1999-12-31").unwrap();
    assert_eq!(tree.sexpr(b"born = 1999-12-31", false), "(entry\n  (Key \"born\")\n  (d_date (DYear \"1999\") (DTwo \"12\") (DTwo \"31\")))\n");
    assert_eq!(handle.parse("born = 1999-12").err().unwrap().offset(), Some(14));
}

#[test]
fn a_use_names_no_parser_the_reader_did_not_give() {
    let read = |name: &str| (name == "other").then(|| text::parser(DATE).unwrap());
    let with = text::parser_with(r#"conf { use date as d; ws = [' ']; start entry; rule entry { on:d_date } }"#, &read);
    assert_eq!(with.err().unwrap().message, "a use names no parser the reader gave: `date` is not one of them");
    // No reader at all: `text::parser` has none.
    let plain = text::parser(r#"conf { use date as d; ws = [' ']; start entry; rule entry { on:d_date } }"#);
    assert_eq!(plain.err().unwrap().message, "a use names no parser the reader gave: `date` is not one of them");
}

#[test]
fn a_refusal_in_the_included_parser_is_at_the_use_and_names_its_line() {
    let outer = r#"conf {
        use date as d;
        ws = [' '];
        Int = ['0'..='9']+;
        start entry;
        rule entry { key:Int "=" on:d_date }
    }"#;
    let whole = text::parser_with(outer, &read).unwrap();
    let error = Handle::build(&whole).err().unwrap();
    assert_eq!(
        error.to_string(),
        "the lexer fails construction: tokens `Int` and `DYear` both match `0000`, and no order decides between tokens: \
         make them disjoint (a keyword that is also a name is read as the name and told apart after)\n\
         note: in `d`: `Year = digit digit digit digit;`"
    );
    // The refusal is drawn at the `use`, over this parser's text, and
    // not at the byte of the parser included, which is not of it.
    assert_eq!(error.at, Pos { at: outer.find("as d;").expect("the use") as u32 + "as ".len() as u32, source: 0 });
}

#[test]
fn other_whitespace_than_the_parsers_own_is_refused() {
    let outer = r#"conf {
        use date as d;
        ws = [' ' '\n'];
        Key = ['a'..='z']+;
        start entry;
        rule entry { key:Key "=" on:d_date }
    }"#;
    let error = text::parser_with(outer, &read).unwrap_err();
    assert_eq!(error.message, "`d` skips other whitespace than this parser: enter it by a mode, `use … as d in mode;`");
    assert_eq!(error.at, Pos { at: outer.find("as d;").expect("the use") as u32 + "as ".len() as u32, source: 0 });
    // The mode's whitespace is the parser's own there, and passes.
    let by_mode = r#"tpl {
        use date as d in inside;
        ws = [' '];
        Open = "<" => push inside;
        mode inside { ws = [' ']; Close = ">" => pop; }
        start tpl;
        rule tpl { Open on:d_stamp Close }
    }"#;
    assert!(text::parser_with(by_mode, &read).is_ok());
}

#[test]
fn the_same_text_inside_the_mode_is_the_modes_token() {
    let outer = r#"tpl {
        use sum as d in interp;
        ws = [' '];
        Word = ['a'..='z']+;
        Plus = "+";
        Open = "${" => push interp;
        mode interp { ws = [' ']; Close = "}" => pop; }
        start tpl;
        rule tpl { part+ }
        rule part { sum = "sum", Open on:d_sum Close = "interp", }
        rule sum { lhs:Word "+" rhs:Word }
    }"#;
    let read = |name: &str| (name == "sum").then(|| text::parser(SUM).unwrap());
    let whole = text::parser_with(outer, &read).unwrap();
    // The one text is two tokens — the top level's `Plus` and the mode's
    // made `DPlus` — each rule's text its own side's, and the whole as
    // printed says both and no `use`.
    let printed = print::parser(&whole);
    assert!(printed.contains("Plus = \"+\";") && printed.contains("DPlus = \"+\";"), "{printed}");
    assert!(printed.contains("rule d_sum") && printed.contains("mode interp") && !printed.contains("use "), "{printed}");
    let handle = Handle::build(&whole).unwrap();
    let text = "left + right ${ 1 + 2 }";
    let tree = handle.parse(text).expect("the one text parses on both sides of the mode");
    assert_eq!(
        tree.sexpr(text.as_bytes(), false),
        "(tpl\n  (part:sum\n    (sum (Word \"left\") (Word \"right\")))\n  (part:interp\n    (d_sum (DNum \"1\") (DNum \"2\"))))\n"
    );
    // One text, two tokens, two kinds: the top level's `Plus` beside
    // the mode's made `DPlus`.
    assert_eq!(handle.kinds(), ["Word", "Plus", "Open", "Close", "DNum", "DPlus"]);
    assert_eq!(handle.parse("${ 1 + }").err().unwrap().offset(), Some(7));
}

/// A `use` in a mode, in a parser a `use` includes in a mode of its
/// own: the inner's mode is renamed under the includer's prefix, and
/// the text of what it included resolves in the renamed one, one text
/// the top level's and each mode's own.
#[test]
fn a_use_in_a_mode_included_in_a_mode_keeps_its_own() {
    // The middle parser: its `calc` mode, the sum included in it.
    const EXPRS: &str = r#"exprs {
        use sum as d in calc;
        ws = [' '];
        Open = "(" => push calc;
        mode calc { ws = [' ']; Close = ")" => pop; }
        start exprs;
        rule exprs { Open on:d_sum Close }
    }"#;
    let outer = r#"deep {
        use exprs as e in interp;
        ws = [' '];
        Word = ['a'..='z']+;
        Plus = "+";
        Open = "${" => push interp;
        mode interp { ws = [' ']; Close = "}" => pop; }
        start deep;
        rule deep { Open on:e_exprs Close }
    }"#;
    let read = |name: &str| match name {
        "sum" => Some(text::parser(SUM).unwrap()),
        "exprs" => Some(text::parser_with(EXPRS, &|name| (name == "sum").then(|| text::parser(SUM).unwrap())).unwrap()),
        _ => None,
    };
    let whole = text::parser_with(outer, &read).unwrap();
    // The middle's `use` is kept with its mode renamed as its tokens
    // are, so the rule of the sum it included resolves its `+` there.
    assert_eq!(
        whole.uses.iter().map(|use_| (use_.alias.as_str(), use_.mode.as_deref())).collect::<Vec<_>>(),
        [("e", Some("interp")), ("d", Some("e_calc"))]
    );
    let handle = Handle::build(&whole).unwrap();
    let text = "${ ( 1 + 2 ) }";
    let tree = handle.parse(text).expect("the sum's `+` is the renamed mode's own");
    assert_eq!(
        tree.sexpr(text.as_bytes(), false),
        "(deep\n  (e_exprs\n    (e_d_sum (EDNum \"1\") (EDNum \"2\"))))\n"
    );
    // The kinds: the top level's `Plus`, and each mode's own — `EPlus`
    // made in `interp` for the middle's reached text, `EDPlus` in
    // `e_calc` for the sum's, the one text three tokens.
    assert_eq!(
        handle.kinds(),
        ["Word", "Plus", "Open", "Close", "EOpen", "EPlus", "EClose", "EDNum", "EDPlus"]
    );
    // The one text three tokens: the top level's, and each mode's own.
    assert!(handle.parse("( 1 + 2 )").is_err(), "the modes' tokens are not the top level's");
}
