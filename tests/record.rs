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
