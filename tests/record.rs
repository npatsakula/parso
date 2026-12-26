//! `#[derive(Scan)]` and `#[derive(Print)]`: records by their patterns.

#![cfg(feature = "macros")]

use parso::record::{records, scan, Print, Scan};
use std::net::Ipv4Addr;

/// A record inside a record: it ends itself by its last field.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{host}:{port}")]
struct Peer {
    host: Ipv4Addr,
    port: u16,
}

#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{from} -> {to} {{{flags}}} {took}ms {note}")]
struct Hop<'a> {
    from: Peer,
    to: Peer,
    flags: &'a [u8],
    took: i32,
    note: String,
}

fn printed(record: &impl Print) -> String {
    let mut out = Vec::new();
    record.print(&mut out);
    String::from_utf8(out).unwrap()
}

#[test]
fn records_nest_and_braces_are_literals() {
    let line = "10.0.0.1:443 -> 10.0.0.2:8080 {SYN,ACK} -12ms retried twice";
    let hop: Hop = scan(line.as_bytes()).unwrap();
    assert_eq!(
        hop,
        Hop {
            from: Peer { host: Ipv4Addr::new(10, 0, 0, 1), port: 443 },
            to: Peer { host: Ipv4Addr::new(10, 0, 0, 2), port: 8080 },
            flags: b"SYN,ACK",
            took: -12,
            note: "retried twice".to_string(),
        }
    );
    assert_eq!(printed(&hop), line);
    // A space of the pattern is any run of spaces and tabs, and is written as one.
    let wide: Hop = scan(b"10.0.0.1:443  ->\t10.0.0.2:8080   {SYN,ACK} \t-12ms  retried twice").unwrap();
    assert_eq!(wide, hop);
    // An error inside a nested record is at its byte and names the inner field and the outer.
    let error = scan::<Hop>(b"10.0.0.1:443 -> 10.0.0.2:http {} 1ms x").unwrap_err();
    assert_eq!(error.to_string(), "syntax error at byte 25: expected a number, found `http {} 1ms x` in `port` in `to`");
}

/// A field made by a function of its text, and text that may be absent.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{ratio} {unit} [{tag}] {comment}", what = "a reading")]
struct Reading<'a> {
    #[scan(with = str::parse)]
    ratio: f64,
    #[scan(none = "-")]
    unit: Option<&'a str>,
    #[scan(none = "")]
    tag: Option<String>,
    #[scan(none = "n/a")]
    comment: Option<&'a str>,
}

#[test]
fn a_field_is_made_of_its_text_and_text_can_be_absent() {
    let reading: Reading = scan(b"0.25 kg [scale-3] steady").unwrap();
    assert_eq!(reading, Reading { ratio: 0.25, unit: Some("kg"), tag: Some("scale-3".to_string()), comment: Some("steady") });
    assert_eq!(printed(&reading), "0.25 kg [scale-3] steady");
    let bare: Reading = scan(b"1e3 - [] n/a").unwrap();
    assert_eq!(bare, Reading { ratio: 1000.0, unit: None, tag: None, comment: None });
    assert_eq!(printed(&bare), "1000 - [] n/a");
    assert_eq!(<Reading as Scan>::WHAT, "a reading");
    // The function's error is the record's, where the field stands.
    let error = scan::<Reading>(b"0.25 kg [x] y\nhalf kg [x] y".split(|&b| b == b'\n').nth(1).unwrap()).unwrap_err();
    assert_eq!(error.to_string(), "syntax error at byte 0: invalid float literal in `ratio`");
    let mut both = records::<Reading>(b"0.25 kg [x] y\n0.5 kg [\xff] y\n");
    assert!(both.next().unwrap().is_ok());
    assert_eq!(both.next().unwrap().unwrap_err().to_string(), "syntax error at byte 22: bytes that are not UTF-8 in `tag`");
}

/// A record of no fields: a line that is only what it says.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("-- MARK --")]
struct Mark;

#[test]
fn a_record_of_no_fields_is_its_literals() {
    assert_eq!(scan::<Mark>(b"--   MARK --\r\n"), Ok(Mark));
    assert_eq!(printed(&Mark), "-- MARK --");
    assert_eq!(
        scan::<Mark>(b"-- MARC --").unwrap_err().to_string(),
        "syntax error at byte 3: expected `MARK`, found `MARC --`"
    );
}

/// What a record says of itself to the record it is put in: the bytes
/// its first piece begins with and the ones its last could go on with.
#[test]
fn a_record_begins_and_continues_as_its_ends_do() {
    assert!(Peer::FIRST.contains(b'7') && !Peer::FIRST.contains(b':'));
    assert!(Peer::CONTINUE.contains(b'7') && !Peer::CONTINUE.contains(b'.'));
    assert!(Mark::FIRST.contains(b'-') && !Mark::FIRST.contains(b'M'));
    assert!(Mark::CONTINUE.is_empty());
    assert!(Hop::CONTINUE.is_full(), "text to the end of the line can't be followed");
    assert!(Reading::FIRST.is_full(), "text can begin with anything");
}

/// Keywords, one the beginning of another: the longer is tried first
/// wherever it is written, and the shorter says what could make it longer.
#[derive(Scan, Print, Debug, PartialEq, Clone, Copy)]
enum Level {
    #[scan("INFO")]
    Info,
    #[scan("INFORM")]
    Inform,
    #[scan("WARN")]
    Warn,
}

#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{level}: {n}")]
struct Leveled {
    level: Level,
    n: u32,
}

#[test]
fn keywords_are_an_enum_and_the_longer_is_tried_first() {
    assert_eq!(scan::<Level>(b"INFO"), Ok(Level::Info));
    assert_eq!(scan::<Level>(b"INFORM"), Ok(Level::Inform));
    assert_eq!(scan::<Leveled>(b"INFORM: 3"), Ok(Leveled { level: Level::Inform, n: 3 }));
    assert_eq!(printed(&Leveled { level: Level::Warn, n: 7 }), "WARN: 7");
    // No variant read a byte: the error is the enum's, and lists what it is.
    assert_eq!(
        scan::<Level>(b"WARM").unwrap_err().to_string(),
        "syntax error at byte 0: expected INFO, INFORM or WARN, found `WARM`"
    );
    assert_eq!(
        scan::<Leveled>(b"DEBUG: 1").unwrap_err().to_string(),
        "syntax error at byte 0: expected INFO, INFORM or WARN, found `DEBUG: 1` in `level`"
    );
    // `INFO` could go on with the `R` of `INFORM`, and says so to what it is put before.
    assert!(Level::CONTINUE.contains(b'R') && !Level::CONTINUE.contains(b'O'));
    assert!(Level::FIRST.contains(b'I') && Level::FIRST.contains(b'W') && !Level::FIRST.contains(b'D'));
}

/// A line that is one of several, the patterns proved apart: a literal
/// against a literal, one type in one place and then what differs, and
/// what the types say of their first bytes.
#[derive(Scan, Print, Debug, PartialEq)]
enum Change<'a> {
    #[scan("+ {0}")]
    Added(&'a str),
    #[scan("~ {0}")]
    Removed(&'a str),
    #[scan("@@ {from} items")]
    Items { from: u32 },
    #[scan("@@ {from} lines {note}")]
    Lines { from: u32, note: &'a str },
    #[scan("{0}")]
    Mark(Mark),
    #[scan("{0} {1}")]
    At(Level, Peer),
}

#[test]
fn a_line_is_the_variant_its_pattern_reads() {
    let text = "+ a line\n~ another\n@@ 12 items\n@@ 12 lines of text\n-- MARK --\nWARN 10.0.0.1:80\n";
    let lines: Vec<Change> = records(text.as_bytes()).collect::<Result<_, _>>().unwrap();
    assert_eq!(
        lines,
        [
            Change::Added("a line"),
            Change::Removed("another"),
            Change::Items { from: 12 },
            Change::Lines { from: 12, note: "of text" },
            Change::Mark(Mark),
            Change::At(Level::Warn, Peer { host: Ipv4Addr::new(10, 0, 0, 1), port: 80 }),
        ]
    );
    let mut back = Vec::new();
    for line in &lines {
        line.print(&mut back);
        back.push(b'\n');
    }
    assert_eq!(back, text.as_bytes());
    // The error is of the variant that read furthest.
    let error = |line: &str| scan::<Change>(line.as_bytes()).unwrap_err().to_string();
    assert_eq!(error("@@ 12 pages"), "syntax error at byte 6: expected `items`, found `pages`");
    assert_eq!(error("@@ x"), "syntax error at byte 3: expected a number, found `x` in `from`");
    assert_eq!(error("WARN 10.0.0.1"), "syntax error at byte 13: expected `:`, found the end of the record in `1`");
    assert_eq!(error("? what"), "syntax error at byte 0: expected `Change`, found `? what`");
}

/// With a variant for what is none of the rest, a line is another
/// variant only if it is all of that variant.
#[derive(Scan, Print, Debug, PartialEq)]
enum Line<'a> {
    #[scan("set {key}={value}")]
    Pair { key: &'a str, value: u32 },
    #[scan("# {0}")]
    Comment(&'a str),
    #[scan(other)]
    Other(&'a str),
}

/// The proof given up: the first that reads, in the order written.
#[derive(Scan, Debug, PartialEq)]
#[scan(ordered, what = "a setting")]
enum Setting<'a> {
    #[scan("{0}={1}")]
    Number(&'a str, u32),
    #[scan("{0}={1}")]
    Text(&'a str, &'a str),
}

#[test]
fn what_is_none_of_the_rest_and_what_is_tried_in_order() {
    let text = "set retries=3\nset retries=3 times\n# a note\n\n#not a note\n";
    let lines: Vec<Line> = records(text.as_bytes()).collect::<Result<_, _>>().unwrap();
    assert_eq!(
        lines,
        [
            Line::Pair { key: "retries", value: 3 },
            Line::Other("set retries=3 times"),
            Line::Comment("a note"),
            Line::Other(""),
            Line::Other("#not a note"),
        ]
    );
    assert!(Line::FIRST.is_full() && Line::CONTINUE.is_full());
    assert_eq!(scan::<Setting>(b"retries=3"), Ok(Setting::Number("retries", 3)));
    assert_eq!(scan::<Setting>(b"name=parso"), Ok(Setting::Text("name", "parso")));
    assert_eq!(
        scan::<Setting>(b"no setting").unwrap_err().to_string(),
        "syntax error at byte 10: expected `=`, found the end of the record"
    );
    assert_eq!(<Setting as Scan>::WHAT, "a setting");
}
