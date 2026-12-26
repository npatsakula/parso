//! `#[derive(Scan)]` and `#[derive(Print)]`: records by their patterns.

#![cfg(feature = "macros")]

use parso::record::{lines, records, scan, Print, ReadError, Scan};
use std::net::{IpAddr, Ipv6Addr};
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
    assert_eq!(error.to_string(), "at `to.port`: syntax error at byte 25: expected a number, found `http {} 1ms x`");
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
    assert_eq!(error.to_string(), "at `ratio`: invalid float literal (byte 0)");
    let mut both = records::<Reading>(b"0.25 kg [x] y\n0.5 kg [\xff] y\n");
    assert!(both.next().unwrap().is_ok());
    assert_eq!(both.next().unwrap().unwrap_err().to_string(), "at `tag`: syntax error at byte 22: expected text, found bytes that are not UTF-8");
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
        "at `level`: syntax error at byte 0: expected INFO, INFORM or WARN, found `DEBUG: 1`"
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
    assert_eq!(error("@@ x"), "at `from`: syntax error at byte 3: expected a number, found `x`");
    assert_eq!(error("WARN 10.0.0.1"), "at `1`: syntax error at byte 13: expected `:`, found the end of the record");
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

/// Numbers with fractions, yes and no, and addresses of either kind.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{client} [{server}]:{port} {took}s {ratio} cached={cached}")]
struct Request {
    client: IpAddr,
    server: Ipv6Addr,
    port: u16,
    took: f64,
    ratio: f32,
    cached: bool,
}

#[test]
fn floats_addresses_and_booleans_end_themselves() {
    let line = "203.0.113.9 [2001:db8::1]:443 0.125s -1.5e3 cached=true";
    let request: Request = scan(line.as_bytes()).unwrap();
    assert_eq!(
        request,
        Request {
            client: "203.0.113.9".parse().unwrap(),
            server: "2001:db8::1".parse().unwrap(),
            port: 443,
            took: 0.125,
            ratio: -1500.0,
            cached: true,
        }
    );
    assert_eq!(printed(&request), "203.0.113.9 [2001:db8::1]:443 0.125s -1500 cached=true");
    let v6: Request = scan(b"::ffff:10.0.0.1 [::1]:1 3s 2 cached=false").unwrap();
    assert_eq!((v6.client, v6.took, v6.ratio, v6.cached), ("::ffff:10.0.0.1".parse().unwrap(), 3.0, 2.0, false));
    // A `.` or an `e` with no digit after it is not the number's.
    assert_eq!(scan::<f64>(b"12.").unwrap_err().to_string(), "syntax error at byte 2: expected the end of the record, found `.`");
    let mut at = 0;
    assert_eq!((<f64 as Scan>::scan(b"7e", &mut at), at), (Ok(7.0), 1));
    let mut at = 0;
    assert_eq!((<f64 as Scan>::scan(b"7e-2,", &mut at), at), (Ok(0.07), 4));
    let error = |line: &str| scan::<Request>(line.as_bytes()).unwrap_err().to_string();
    assert_eq!(
        error("203.0.113 [::1]:1 3s 2 cached=no"),
        "at `client`: syntax error at byte 0: expected an IP address, found `203.0.113 [::1]:…`"
    );
    assert_eq!(
        error("::1 [::1]:1 3s 2 cached=no"),
        "at `cached`: syntax error at byte 24: expected true or false, found `no`"
    );
    assert_eq!(error("::1 [::1]:1 fast 2 cached=no"), "at `took`: syntax error at byte 12: expected a number, found `fast 2 cached=no`");
}

/// A stream is read a line at a time, a record borrowing the line held.
#[test]
fn a_stream_is_read_a_line_at_a_time() {
    let text = "10.0.0.1:443 -> 10.0.0.2:8080 {SYN} 3ms first\r\nnot a hop\n10.0.0.2:8080 -> 10.0.0.1:443 {ACK} 4ms last";
    // A reader that hands out seven bytes at a time: a line is whole however it arrives.
    let mut input = lines(std::io::BufReader::with_capacity(7, text.as_bytes()));
    let (mut notes, mut bad) = (Vec::new(), Vec::new());
    while let Some(hop) = input.read::<Hop>() {
        match hop {
            Ok(hop) => notes.push((hop.took, hop.note)),
            Err(e) => bad.push((input.line(), input.offset(), e.to_string())),
        }
    }
    assert_eq!(notes, [(3, "first".to_string()), (4, "last".to_string())]);
    assert_eq!(input.line(), 3);
    assert_eq!(bad, [(2, 47, "line 2: at `from.host`: syntax error at byte 47: expected an IPv4 address, found `not a hop`".to_string())]);
    assert!(input.read::<Hop>().is_none());

    struct Broken;
    impl std::io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the pipe is gone"))
        }
    }
    let mut input = lines(std::io::BufReader::new(Broken));
    assert!(matches!(input.read::<Mark>(), Some(Err(ReadError::Io(e))) if e.to_string() == "the pipe is gone"));
}

/// Another format's value in the middle of a line, and at its end.
#[cfg(feature = "json")]
mod json {
    use parso::json::{Inline, ReadJson};
    use parso::record::{scan, Scan};

    #[derive(ReadJson, Debug, PartialEq)]
    struct Payload<'a> {
        user: u64,
        action: &'a str,
    }

    #[derive(Scan, Debug, PartialEq)]
    #[scan("{code} {payload} {took}ms {tail}")]
    struct Event<'a> {
        code: u16,
        payload: Inline<Payload<'a>>,
        took: u32,
        #[scan(with = parso::json::read)]
        tail: Vec<u8>,
    }

    #[test]
    fn json_stands_in_a_line_and_ends_itself() {
        let line = br#"200 {"user":7,"action":"log in} now"} 12ms [1, 2]"#;
        let event: Event = scan(line).unwrap();
        assert_eq!(event, Event { code: 200, payload: Inline(Payload { user: 7, action: "log in} now" }), took: 12, tail: vec![1, 2] });
        assert_eq!(event.payload.action, "log in} now");
        let mut out = Vec::new();
        parso::record::Print::print(&Inline(vec![(1u8, "a b")]), &mut out);
        assert_eq!(out, br#"[[1,"a b"]]"#);
        let error = scan::<Event>(br#"200 {"user":"x","action":"a"} 12ms []"#).unwrap_err();
        assert_eq!(error.offset(), Some(12), "{error}");
        assert_eq!(error.path_text(), "payload.user", "{error}");
        let error = scan::<Event>(br#"200 {"user":1 12ms []"#).unwrap_err();
        assert_eq!(error.to_string(), "at `payload`: syntax error at byte 4: expected a JSON value, found `{\\\"user\\\":1 12ms […`");
    }
}

/// A record of a type parameter: the rule is asked of each type it is.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{key}={value}")]
struct Setting2<'a, T> {
    key: &'a str,
    value: T,
}

#[derive(Scan, Print, Debug, PartialEq)]
enum Either<A, B> {
    #[scan("left {0}")]
    Left(A),
    #[scan("right {0}")]
    Right(B),
}

/// A field of a type that is not ours to implement `Print` for, made of
/// its text and written by `Display`, and one made of its bytes.
#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{took} {digest} {peer}")]
struct Served {
    #[scan(with = parse_millis, print = print_millis)]
    took: std::time::Duration,
    #[scan(with_bytes = hex, print = print_hex)]
    digest: [u8; 2],
    #[scan(with = str::parse, print = parso::record::display)]
    peer: std::net::SocketAddr,
}

fn parse_millis(text: &str) -> Result<std::time::Duration, String> {
    let millis = text.strip_suffix("ms").ok_or("a duration is in ms")?;
    millis.parse().map(std::time::Duration::from_millis).map_err(|_| format!("`{millis}` is no number of ms"))
}

fn print_millis(took: &std::time::Duration, out: &mut Vec<u8>) {
    out.extend_from_slice(format!("{}ms", took.as_millis()).as_bytes());
}

fn hex(bytes: &[u8]) -> Result<[u8; 2], &'static str> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    match bytes {
        [a, b, c, d] => Ok([digit(*a).zip(digit(*b)), digit(*c).zip(digit(*d))].map(|pair| pair.map(|(hi, lo)| hi << 4 | lo)))
            .and_then(|[hi, lo]| hi.zip(lo).map(|(hi, lo)| [hi, lo]).ok_or("a digest is hex")),
        _ => Err("a digest is four hex digits"),
    }
}

fn print_hex(digest: &[u8; 2], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("{:02x}{:02x}", digest[0], digest[1]).as_bytes());
}

#[test]
fn a_record_of_a_parameter_and_fields_written_by_a_function() {
    let number: Setting2<u32> = scan(b"retries=3").unwrap();
    assert_eq!(number, Setting2 { key: "retries", value: 3 });
    let nested: Setting2<Either<u8, Peer>> = scan(b"peer=right 10.0.0.1:80").unwrap();
    assert_eq!(nested.value, Either::Right(Peer { host: Ipv4Addr::new(10, 0, 0, 1), port: 80 }));
    assert_eq!(printed(&nested), "peer=right 10.0.0.1:80");
    assert_eq!(scan::<Either<u8, bool>>(b"left 7"), Ok(Either::Left(7)));
    assert!(<Setting2<u32> as Scan>::CONTINUE.contains(b'1') && <Setting2<bool> as Scan>::CONTINUE.is_empty());

    let served: Served = scan(b"12ms 0aff 10.0.0.1:8080").unwrap();
    assert_eq!(
        served,
        Served { took: std::time::Duration::from_millis(12), digest: [0x0a, 0xff], peer: "10.0.0.1:8080".parse().unwrap() }
    );
    assert_eq!(printed(&served), "12ms 0aff 10.0.0.1:8080");
    let error = |line: &str| scan::<Served>(line.as_bytes()).unwrap_err().to_string();
    assert_eq!(error("12s 0aff /x"), "at `took`: a duration is in ms (byte 0)");
    assert_eq!(error("12ms 0afg /x"), "at `digest`: a digest is hex (byte 5)");
}

mod csv {
    use parso::record::csv::{self, Row};
    use parso::record::{records, scan, Print, Scan};
    use std::borrow::Cow;

    #[derive(Scan, Print, Debug, PartialEq, Clone)]
    #[scan(csv)]
    struct City<'a> {
        name: Cow<'a, str>,
        #[scan(column = "Country code")]
        country: &'a str,
        population: u64,
        latitude: f64,
        note: Option<&'a str>,
    }

    #[derive(Scan, Print, Debug, PartialEq)]
    #[scan(csv = ";")]
    struct Pair(u8, Option<bool>);

    fn printed<T: Print>(row: &T) -> String {
        let mut out = Vec::new();
        row.print(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_row_is_its_cells_quoted_or_not() {
        let plain: City = scan(b"Oslo,NO,709037,59.91,capital").unwrap();
        assert_eq!(
            plain,
            City { name: "Oslo".into(), country: "NO", population: 709037, latitude: 59.91, note: Some("capital") }
        );
        assert!(matches!(plain.name, Cow::Borrowed(_)));
        assert_eq!(printed(&plain), "Oslo,NO,709037,59.91,capital");

        // Quotes around any cell, a number among them, and a delimiter inside; a cell of nothing is `None`.
        let line = "\"Washington, D.C.\",US,\"689545\",38.9,\r\n";
        let quoted: City = scan(line.as_bytes()).unwrap();
        assert_eq!(
            quoted,
            City { name: "Washington, D.C.".into(), country: "US", population: 689545, latitude: 38.9, note: None }
        );
        assert!(matches!(quoted.name, Cow::Borrowed(_)));
        assert_eq!(printed(&quoted), "\"Washington, D.C.\",US,689545,38.9,");

        // A quote written twice and a newline, in a cell that can own them; quotes around nothing are `Some`.
        let line = "\"The \"\"Big\"\" Apple\nNY\",US,8336817,40.71,\"\"";
        let owned: City = scan(line.as_bytes()).unwrap();
        assert_eq!(owned.name, "The \"Big\" Apple\nNY");
        assert!(matches!(owned.name, Cow::Owned(_)));
        assert_eq!(owned.note, Some(""));
        assert_eq!(printed(&owned), line);
        assert_eq!(scan::<City>(printed(&owned).as_bytes()).unwrap(), owned);

        assert_eq!(scan::<Pair>(b"7;true"), Ok(Pair(7, Some(true))));
        assert_eq!(scan::<Pair>(b"7;"), Ok(Pair(7, None)));
        assert_eq!(printed(&Pair(7, None)), "7;");
        assert_eq!(<City as Row>::COLUMNS, ["name", "Country code", "population", "latitude", "note"]);
        assert_eq!((<City as Row>::DELIMITER, <Pair as Row>::DELIMITER), (b',', b';'));
    }

    #[test]
    fn what_is_wrong_with_a_row_is_said_where_it_is() {
        let error = |line: &str| scan::<City>(line.as_bytes()).unwrap_err().to_string();
        assert_eq!(error("Oslo,NO,709037"), "syntax error at byte 14: expected its column `latitude`, found the end of the row");
        assert_eq!(error("Oslo,NO,many,59.91,"), "at `population`: syntax error at byte 8: expected a number, found `many`");
        assert_eq!(error("Oslo,NO,70x,59.91,"), "at `population`: syntax error at byte 10: expected the end of the cell, found `x`");
        assert_eq!(error("\"Oslo,NO,1,2.0,"), "the input ends inside a quoted cell at byte 15");
        assert_eq!(
            error("\"Oslo\"x,NO,1,2.0,"),
            "syntax error at byte 6: expected the end of the cell after its closing quote, found `x,NO,1,2.0,`"
        );
        assert_eq!(
            error("Oslo,\"N\"\"O\",1,2.0,"),
            "a quote written twice in `country`, which is borrowed: make the field a `Cow<str>` or a `String` at byte 6"
        );
        assert_eq!(error("Oslo,NO,1,2.0,,more"), "syntax error at byte 14: expected the end of the record, found `,more`");
    }

    #[test]
    fn rows_after_a_header_and_over_lines() {
        let mut file = b"\xEF\xBB\xBF".to_vec();
        csv::header::<City>(&mut file);
        assert_eq!(&file[3..], b"name,Country code,population,latitude,note\n");
        file.extend_from_slice(b"Oslo,NO,709037,59.91,capital\n\"two\nlines\",NO,x,1.0,\nBergen,NO,291940,60.39,\n");
        let read: Vec<_> = csv::rows::<City>(&file).unwrap().collect();
        assert_eq!(read.len(), 4);
        assert_eq!(read[0].as_ref().unwrap().name, "Oslo");
        // A row that doesn't read is its own error, and the next is read from the line after the
        // one it began on: here the rest of that row, an error of its own, and then a row again.
        assert_eq!(read[1].as_ref().unwrap_err().path_text(), "population", "{:?}", read[1]);
        assert!(read[2].is_err());
        assert_eq!(read[3].as_ref().unwrap().name, "Bergen");
        // With no header the same rows are `records`, and one may go over lines.
        let rows: Vec<City> = records(b"\"two\nlines\",NO,1,1.0,\nBergen,NO,291940,60.39,\n").map(Result::unwrap).collect();
        assert_eq!((rows[0].name.as_ref(), rows[1].name.as_ref()), ("two\nlines", "Bergen"));

        let header = |text: &str| csv::rows::<City>(text.as_bytes()).err().map(|e| e.to_string());
        assert_eq!(header("name,Country code,population,latitude,note"), None);
        assert_eq!(
            header("name,country,population,latitude,note\n"),
            Some("missing field `Country code` at byte 37".to_string())
        );
        assert_eq!(
            header("name,Country code,name,population,latitude\n"),
            Some("column `name` given twice at byte 18".to_string())
        );
    }

    #[test]
    fn a_header_says_which_column_is_which_field() {
        // Another order, columns the type has no field for, and none for `note`, which is an `Option`.
        let file = "id,population,Country code,name,area,latitude\n\
                    1,709037,NO,Oslo,454,59.91\n\
                    2,689545,US,\"Washington, D.C.\",\"177\",38.9\n\
                    3,many,SE,Stockholm,188,59.33\n\
                    4,975551,SE,Stockholm\n";
        let rows: Vec<_> = csv::rows::<City>(file.as_bytes()).unwrap().collect();
        assert_eq!(
            rows[0],
            Ok(City { name: "Oslo".into(), country: "NO", population: 709037, latitude: 59.91, note: None })
        );
        assert_eq!(rows[1].as_ref().unwrap().name, "Washington, D.C.");
        let error = |row: usize| rows[row].as_ref().unwrap_err().to_string();
        assert_eq!(error(2), "at `population`: syntax error at byte 117: expected a number, found `many`");
        assert_eq!(error(3), "syntax error at byte 166: expected as many cells as the header has columns, found the end of the row");
        assert_eq!(rows.len(), 4);
        let short = csv::rows::<City>(b"name,latitude,population,Country code\nOslo,59.91\n").unwrap().next().unwrap();
        assert_eq!(short.unwrap_err().to_string(), "syntax error at byte 48: expected its column `population`, found the end of the row");

        // The type's own order is read by place, and gives the same.
        let placed = "name,Country code,population,latitude,note\nOslo,NO,709037,59.91,\n";
        assert_eq!(csv::rows::<City>(placed.as_bytes()).unwrap().next(), Some(rows[0].clone()));
    }

    #[test]
    fn csv_with_and_with_bytes_unescape_doubled_quotes() {
        fn take_str(s: &str) -> Result<String, &'static str> {
            Ok(s.to_owned())
        }
        fn take_bytes(b: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(b.to_vec())
        }
        #[derive(Scan, Debug, PartialEq)]
        #[scan(csv)]
        struct WithRow {
            #[scan(with = take_str)]
            a: String,
            #[scan(with_bytes = take_bytes)]
            b: Vec<u8>,
        }
        let row: WithRow = scan(br#""{""k"":1}","say ""hi""!""#).unwrap();
        assert_eq!(row.a, r#"{"k":1}"#);
        assert_eq!(row.b, br#"say "hi"!"#);
    }
}
