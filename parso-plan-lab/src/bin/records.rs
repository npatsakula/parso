//! `parso_core::record` against `regex` captures on generated logs: MB/s,
//! instructions a byte and cycles a byte on performance cores, the best of
//! the passes. Each pair reads the same fields, converts the same ones, and
//! is held to the same sum first.
//!
//! `records [LINES] [PASSES]`

use parso_core::record::records;
use parso_plan_lab::counters::retired;
use parso_plan_lab::logs::{Access, App, Event, Lines, Syslog};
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
}
