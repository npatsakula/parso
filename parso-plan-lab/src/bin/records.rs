//! `parso_core::record` on generated logs against `regex` captures, and on
//! the access log against `split_once` by hand, `nom` and `combine` too:
//! MB/s, instructions a byte and cycles a byte on performance cores, the
//! best of the passes. Each reads the same fields, converts the same ones,
//! and is held to the same sum first.
//!
//! `records [LINES] [PASSES]`

use parso_core::record::records;
use parso_plan_lab::counters::retired;
use parso_plan_lab::logs::{Access, App, Event, Lines, Order, OrderByName, Syslog};
use regex::bytes::Regex;
use std::hint::black_box;
use std::net::Ipv4Addr;
use std::time::Instant;

fn row(name: &str, stage: &str, bytes: usize, passes: usize, mut run: impl FnMut() -> u64) -> u64 {
    let sum = run();
    let (mut best, mut ins, mut cycles) = (f64::MAX, u64::MAX, u64::MAX);
    for _ in 0..passes {
        let (before, clock) = (retired(), Instant::now());
        black_box(run());
        let (took, after) = (clock.elapsed().as_secs_f64(), retired());
        best = best.min(took);
        ins = ins.min(after[0] - before[0]);
        // A pass counts for cycles if a performance core did all of it.
        if after[2] - before[2] == after[0] - before[0] {
            cycles = cycles.min(after[1] - before[1]);
        }
    }
    let per = |n: u64| n as f64 / bytes as f64;
    let cycles = if cycles == u64::MAX { "     E".to_string() } else { format!("{:6.2}", per(cycles)) };
    println!("{name:10}{stage:10}{:8.0} MB/s {:7.2} in/B {cycles} cy/B", bytes as f64 / best / 1e6, per(ins));
    sum
}

/// The access log read three other ways, each into the fields `Access`
/// has and as one would write it: no control is tuned.
mod controls {
    use std::net::Ipv4Addr;

    pub struct Access<'a> {
        pub ip: Ipv4Addr,
        pub user: &'a str,
        pub time: &'a str,
        pub method: &'a str,
        pub path: &'a [u8],
        pub proto: &'a str,
        pub status: u16,
        pub bytes: Option<u64>,
        pub referer: &'a str,
        pub agent: &'a str,
    }

    /// `split_once`, a field at a time. It takes one space where the
    /// record takes one or more, and checks nothing it doesn't convert.
    pub fn by_hand(line: &str) -> Option<Access<'_>> {
        let (ip, rest) = line.split_once(" - ")?;
        let (user, rest) = rest.split_once(" [")?;
        let (time, rest) = rest.split_once("] \"")?;
        let (method, rest) = rest.split_once(' ')?;
        let (path, rest) = rest.split_once(' ')?;
        let (proto, rest) = rest.split_once("\" ")?;
        let (status, rest) = rest.split_once(' ')?;
        let (bytes, rest) = rest.split_once(" \"")?;
        let (referer, rest) = rest.split_once("\" \"")?;
        let agent = rest.strip_suffix('"')?;
        Some(Access {
            ip: ip.parse().ok()?,
            user,
            time,
            method,
            path: path.as_bytes(),
            proto,
            status: status.parse().ok()?,
            bytes: match bytes {
                "-" => None,
                bytes => Some(bytes.parse().ok()?),
            },
            referer,
            agent,
        })
    }

    pub fn nom(input: &[u8]) -> nom::IResult<&[u8], Access<'_>> {
        use nom::branch::alt;
        use nom::bytes::complete::{tag, take_till, take_till1};
        use nom::character::complete::{digit1, line_ending, space1};
        use nom::combinator::{map, map_res};
        use nom::sequence::{delimited, preceded, terminated};
        use std::str::from_utf8;

        let word = |i| map_res(take_till1(|b| b == b' ' || b == b'\n'), from_utf8)(i);
        let quoted = |i| map_res(terminated(take_till(|b| b == b'"' || b == b'\n'), tag("\"")), from_utf8)(i);
        let (i, ip) = map_res(word, str::parse)(input)?;
        let (i, user) = preceded(delimited(space1, tag("-"), space1), word)(i)?;
        let (i, time) = preceded(space1, delimited(tag("["), map_res(take_till(|b| b == b']'), from_utf8), tag("]")))(i)?;
        let (i, method) = preceded(preceded(space1, tag("\"")), word)(i)?;
        let (i, path) = preceded(space1, take_till1(|b| b == b' '))(i)?;
        let (i, proto) = preceded(space1, quoted)(i)?;
        let (i, status) = preceded(space1, map_res(map_res(digit1, from_utf8), str::parse))(i)?;
        let (i, bytes) =
            preceded(space1, alt((map(tag("-"), |_| None), map(map_res(map_res(digit1, from_utf8), str::parse), Some))))(i)?;
        let (i, referer) = preceded(preceded(space1, tag("\"")), quoted)(i)?;
        let (i, agent) = preceded(preceded(space1, tag("\"")), quoted)(i)?;
        let (i, _) = line_ending(i)?;
        Ok((i, Access { ip, user, time, method, path, proto, status, bytes, referer, agent }))
    }

    pub fn combine(input: &[u8]) -> Result<(Access<'_>, &[u8]), combine::error::UnexpectedParse> {
        use combine::error::UnexpectedParse;
        use combine::parser::byte::byte;
        use combine::parser::range::{take_while, take_while1};
        use combine::Parser;

        fn utf8(bytes: &[u8]) -> Result<&str, UnexpectedParse> {
            std::str::from_utf8(bytes).map_err(|_| UnexpectedParse::Unexpected)
        }
        fn parsed<T: std::str::FromStr>(bytes: &[u8]) -> Result<T, UnexpectedParse> {
            utf8(bytes)?.parse().map_err(|_| UnexpectedParse::Unexpected)
        }
        let space = || take_while1(|b: u8| b == b' ' || b == b'\t');
        let word = || take_while1(|b: u8| b != b' ' && b != b'\n');
        let digits = || take_while1(|b: u8| b.is_ascii_digit());
        let quoted = || take_while(|b: u8| b != b'"' && b != b'\n').skip(byte(b'"')).and_then(utf8);
        let head = (
            word().and_then(parsed::<Ipv4Addr>),
            space().with(byte(b'-')).with(space()).with(word().and_then(utf8)),
            space().with(byte(b'[')).with(take_while(|b: u8| b != b']')).skip(byte(b']')).and_then(utf8),
            space().with(byte(b'"')).with(word().and_then(utf8)),
            space().with(word()),
        );
        let tail = (
            space().with(quoted()),
            space().with(digits().and_then(parsed::<u16>)),
            space().with(byte(b'-').map(|_| None).or(digits().and_then(parsed::<u64>).map(Some))),
            space().with(byte(b'"')).with(quoted()),
            space().with(byte(b'"')).with(quoted()).skip(byte(b'\n')),
        );
        let (((ip, user, time, method, path), (proto, status, bytes, referer, agent)), rest) = (head, tail).parse(input)?;
        Ok((Access { ip, user, time, method, path, proto, status, bytes, referer, agent }, rest))
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let lines: usize = args.next().map_or(200_000, |v| v.parse().unwrap());
    let passes: usize = args.next().map_or(15, |v| v.parse().unwrap());
    let mut make = Lines::new(2026);

    let log = make.access(lines);
    let ours = row("access", "record", log.len(), passes, || {
        let mut sum = 0u64;
        for record in records::<Access>(black_box(log.as_bytes())) {
            let a = record.unwrap();
            sum += u64::from(a.status) + a.bytes.unwrap_or(0) + u64::from(u32::from(a.ip)) + (a.agent.len() + a.path.len()) as u64;
        }
        sum
    });
    let re = Regex::new(r#"(?m)^(\S+) +- +(\S+) +\[([^\]\n]*)\] +"(\S+) +(\S+) +([^"\n]*)" +(\d+) +(\d+|-) +"([^"\n]*)" +"([^"\n]*)"$"#).unwrap();
    let theirs = row("access", "regex", log.len(), passes, || {
        let mut sum = 0u64;
        for c in re.captures_iter(black_box(log.as_bytes())) {
            let ip: Ipv4Addr = text(&c[1]).parse().unwrap();
            let (user, time, method, proto, referer) = (text(&c[2]), text(&c[3]), text(&c[4]), text(&c[6]), text(&c[9]));
            black_box((user, time, method, proto, referer));
            let status: u16 = text(&c[7]).parse().unwrap();
            let bytes: Option<u64> = text(&c[8]).parse().ok();
            sum += u64::from(status) + bytes.unwrap_or(0) + u64::from(u32::from(ip)) + (text(&c[10]).len() + c[5].len()) as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "access: the two read different things");
    let theirs = row("access", "by hand", log.len(), passes, || {
        let mut sum = 0u64;
        for line in text(black_box(log.as_bytes())).lines() {
            let a = controls::by_hand(line).unwrap();
            black_box((a.user, a.time, a.method, a.proto, a.referer));
            sum += u64::from(a.status) + a.bytes.unwrap_or(0) + u64::from(u32::from(a.ip)) + (a.agent.len() + a.path.len()) as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "access: by hand reads something else");
    let theirs = row("access", "nom", log.len(), passes, || {
        let (mut sum, mut input) = (0u64, black_box(log.as_bytes()));
        while !input.is_empty() {
            let (rest, a) = controls::nom(input).unwrap();
            input = rest;
            black_box((a.user, a.time, a.method, a.proto, a.referer));
            sum += u64::from(a.status) + a.bytes.unwrap_or(0) + u64::from(u32::from(a.ip)) + (a.agent.len() + a.path.len()) as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "access: nom reads something else");
    let theirs = row("access", "combine", log.len(), passes, || {
        let (mut sum, mut input) = (0u64, black_box(log.as_bytes()));
        while !input.is_empty() {
            let (a, rest) = controls::combine(input).unwrap();
            input = rest;
            black_box((a.user, a.time, a.method, a.proto, a.referer));
            sum += u64::from(a.status) + a.bytes.unwrap_or(0) + u64::from(u32::from(a.ip)) + (a.agent.len() + a.path.len()) as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "access: combine reads something else");

    let log = make.syslog(lines);
    let ours = row("syslog", "record", log.len(), passes, || {
        let mut sum = 0u64;
        for record in records::<Syslog>(black_box(log.as_bytes())) {
            let s = record.unwrap();
            sum += u64::from(s.day) + u64::from(s.pid) + (s.message.len() + s.host.len() + s.process.len()) as u64;
        }
        sum
    });
    let re = Regex::new(r"(?m)^(\S+) +(\d+) +(\S+) +(\S+) +([^\[\n]*)\[(\d+)\]: +(.*)$").unwrap();
    let theirs = row("syslog", "regex", log.len(), passes, || {
        let mut sum = 0u64;
        for c in re.captures_iter(black_box(log.as_bytes())) {
            let (month, time) = (text(&c[1]), text(&c[3]));
            black_box((month, time));
            let day: u8 = text(&c[2]).parse().unwrap();
            let pid: u32 = text(&c[6]).parse().unwrap();
            sum += u64::from(day) + u64::from(pid) + (text(&c[7]).len() + text(&c[4]).len() + text(&c[5]).len()) as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "syslog: the two read different things");

    let log = make.app(lines);
    let ours = row("app", "record", log.len(), passes, || {
        let mut sum = 0u64;
        for record in records::<App>(black_box(log.as_bytes())) {
            sum += match record.unwrap() {
                App::Entry { level, thread, message, .. } => level as u64 + (thread.len() + message.len()) as u64,
                App::Restart { n } => u64::from(n),
                App::Other(line) => line.len() as u64,
            };
        }
        sum
    });
    let entry = Regex::new(r"^(\S+) +(\S+) +(DEBUG|INFO|WARN|ERROR) +\[([^\]]*)\] +(\S+) +- +(.*)$").unwrap();
    let restart = Regex::new(r"^--- +restart +(\d+) +---$").unwrap();
    let theirs = row("app", "regex", log.len(), passes, || {
        let mut sum = 0u64;
        for line in black_box(log.as_bytes()).split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
            sum += if let Some(c) = entry.captures(line) {
                let (date, time, logger) = (text(&c[1]), text(&c[2]), text(&c[5]));
                black_box((date, time, logger));
                let level = ["DEBUG", "INFO", "WARN", "ERROR"].iter().position(|l| l.as_bytes() == &c[3]).unwrap();
                level as u64 + (text(&c[4]).len() + text(&c[6]).len()) as u64
            } else if let Some(c) = restart.captures(line) {
                text(&c[1]).parse::<u64>().unwrap()
            } else {
                text(line).len() as u64
            };
        }
        sum
    });
    assert_eq!(ours, theirs, "app: the two read different things");

    // CSV against the `csv` crate three ways: its rows as bytes with the cells converted by
    // hand, `serde` into a struct by place, and by the header's names.
    let file = make.orders(lines);
    let sum_of = |id: u64, customer: &str, country: &str, items: u32, total: f64, coupon: Option<&str>, note: &str| {
        id + u64::from(items) + total as u64 + (customer.len() + country.len() + coupon.map_or(0, str::len) + note.len()) as u64
    };
    let ours = row("orders", "record", file.len(), passes, || {
        let mut sum = 0u64;
        for order in parso_core::record::csv::rows::<Order>(black_box(file.as_bytes())).unwrap() {
            let o = order.unwrap();
            sum += sum_of(o.id, &o.customer, o.country, o.items, o.total, o.coupon, &o.note);
        }
        sum
    });
    let named = row("orders", "by name", file.len(), passes, || {
        let mut sum = 0u64;
        for order in parso_core::record::csv::rows::<OrderByName>(black_box(file.as_bytes())).unwrap() {
            let o = order.unwrap();
            sum += sum_of(o.id, &o.customer, o.country, o.items, o.total, o.coupon, &o.note);
        }
        sum
    });
    assert_eq!(ours, named, "orders: by place and by name read different things");
    let theirs = row("orders", "csv bytes", file.len(), passes, || {
        let mut reader = csv::ReaderBuilder::new().from_reader(black_box(file.as_bytes()));
        let (mut sum, mut record) = (0u64, csv::ByteRecord::new());
        while reader.read_byte_record(&mut record).unwrap() {
            let coupon = Some(text(&record[5])).filter(|c| !c.is_empty());
            sum += sum_of(
                text(&record[0]).parse().unwrap(),
                text(&record[1]),
                text(&record[2]),
                text(&record[3]).parse().unwrap(),
                text(&record[4]).parse().unwrap(),
                coupon,
                text(&record[6]),
            );
        }
        sum
    });
    assert_eq!(ours, theirs, "orders: the two read different things");
    type Placed<'a> = (u64, &'a str, &'a str, u32, f64, Option<&'a str>, &'a str);
    let theirs = row("orders", "csv place", file.len(), passes, || {
        let mut reader = csv::ReaderBuilder::new().from_reader(black_box(file.as_bytes()));
        let (mut sum, mut record) = (0u64, csv::StringRecord::new());
        while reader.read_record(&mut record).unwrap() {
            let (id, customer, country, items, total, coupon, note): Placed = record.deserialize(None).unwrap();
            sum += sum_of(id, customer, country, items, total, coupon, note);
        }
        sum
    });
    assert_eq!(ours, theirs, "orders: the two read different things");
    #[derive(serde::Deserialize)]
    struct Named<'a> {
        id: u64,
        customer: &'a str,
        country: &'a str,
        items: u32,
        total: f64,
        coupon: Option<&'a str>,
        note: &'a str,
    }
    let theirs = row("orders", "csv names", file.len(), passes, || {
        let mut reader = csv::ReaderBuilder::new().from_reader(black_box(file.as_bytes()));
        let headers = reader.headers().unwrap().clone();
        let (mut sum, mut record) = (0u64, csv::StringRecord::new());
        while reader.read_record(&mut record).unwrap() {
            let o: Named = record.deserialize(Some(&headers)).unwrap();
            sum += sum_of(o.id, o.customer, o.country, o.items, o.total, o.coupon, o.note);
        }
        sum
    });
    assert_eq!(ours, theirs, "orders: the two read different things");

    let log = make.events(lines);
    let ours = row("events", "record", log.len(), passes, || {
        let mut sum = 0u64;
        for record in records::<Event>(black_box(log.as_bytes())) {
            let e = record.unwrap();
            sum += e.payload.user + e.payload.ms as u64 + (e.payload.action.len() + e.time.len()) as u64 + e.level as u64;
        }
        sum
    });
    #[derive(serde::Deserialize)]
    struct Payload<'a> {
        user: u64,
        action: &'a str,
        ms: f64,
    }
    let re = Regex::new(r"^(\S+) +(DEBUG|INFO|WARN|ERROR) +(.*)$").unwrap();
    let theirs = row("events", "regex", log.len(), passes, || {
        let mut sum = 0u64;
        for line in black_box(log.as_bytes()).split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
            let c = re.captures(line).unwrap();
            let level = ["DEBUG", "INFO", "WARN", "ERROR"].iter().position(|l| l.as_bytes() == &c[2]).unwrap();
            let payload: Payload = serde_json::from_slice(&c[3]).unwrap();
            sum += payload.user + payload.ms as u64 + (payload.action.len() + text(&c[1]).len()) as u64 + level as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "events: the two read different things");

    // The payloads alone, each a document: what of the row above is JSON's.
    let payloads: Vec<&str> = log.lines().map(|line| &line[line.find('{').unwrap()..]).collect();
    let bytes: usize = payloads.iter().map(|p| p.len()).sum();
    let ours = row("payload", "parso", bytes, passes, || {
        let mut sum = 0u64;
        for payload in black_box(&payloads) {
            let p: parso_plan_lab::logs::Payload = parso_json::read(payload).unwrap();
            sum += p.user + p.ms as u64 + p.action.len() as u64;
        }
        sum
    });
    let theirs = row("payload", "serde", bytes, passes, || {
        let mut sum = 0u64;
        for payload in black_box(&payloads) {
            let p: Payload = serde_json::from_str(payload).unwrap();
            sum += p.user + p.ms as u64 + p.action.len() as u64;
        }
        sum
    });
    assert_eq!(ours, theirs, "payload: the two read different things");
    // What of a payload is its tokens found, and what a reader made of them.
    let (mut spans, mut kinds) = (Vec::new(), Vec::new());
    let tokens = row("payload", "scan", bytes, passes, || {
        let mut sum = 0u64;
        for payload in black_box(&payloads) {
            parso_json::grammar::jsontoken::structural_into(payload, &mut spans, &mut kinds).unwrap();
            sum += kinds.len() as u64;
        }
        sum
    });
    row("payload", "reader", bytes, passes, || {
        let mut sum = 0u64;
        for payload in black_box(&payloads) {
            sum += parso_json::Reader::new(payload).is_ok() as u64;
        }
        sum
    });
    println!("{:.1} bytes and {:.1} tokens a payload", bytes as f64 / payloads.len() as f64, tokens as f64 / payloads.len() as f64);
}
