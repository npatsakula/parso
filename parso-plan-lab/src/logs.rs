//! Three log formats on `parso_core::record`, each written the way a
//! `#[derive(Scan)]` would write it: the experiment's question is
//! whether that shape reads real lines, says what is wrong with a bad
//! one, and is fast. The lines are generated, seeded, in formats that
//! are real: a web server's combined access log, syslog, an
//! application's log with a level and a thread, and one whose payload
//! is JSON.

use parso_core::lex::ByteSet;
use parso_core::record::{self as r, apart, first_of, Scan, SPACE};
use parso_core::syntax::SyntaxError;
use std::net::Ipv4Addr;

/// `{ip} - {user} [{time}] "{method} {path} {proto}" {status} {bytes} "{referer}" "{agent}"`
#[derive(Debug, PartialEq)]
pub struct Access<'a> {
    pub ip: Ipv4Addr,
    pub user: &'a str,
    pub time: &'a str,
    pub method: &'a str,
    pub path: &'a [u8],
    pub proto: &'a str,
    pub status: u16,
    /// `-` where the server didn't say.
    pub bytes: Option<u64>,
    pub referer: &'a str,
    pub agent: &'a str,
}

// What follows each field that ends itself can't be more of it.
const _: () = assert!(apart(<Ipv4Addr as Scan>::CONTINUE, SPACE), "`ip` can run into what follows it");
const _: () = assert!(apart(<u16 as Scan>::CONTINUE, SPACE), "`status` can run into what follows it");
const _: () = assert!(apart(<u64 as Scan>::CONTINUE, SPACE), "`bytes` can run into what follows it");
const _: () = assert!(apart(<u64 as Scan>::FIRST, first_of(b"-")), "`bytes` can't be told from its `none`");

impl<'i> Scan<'i> for Access<'i> {
    const FIRST: ByteSet = <Ipv4Addr as Scan>::FIRST;
    const CONTINUE: ByteSet = ByteSet::empty();
    const WHAT: &'static str = "an access record";

    #[inline]
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let mut p = *at;
        let ip = r::field(input, &mut p, "ip")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"-")?;
        r::space(input, &mut p)?;
        let user = r::text(r::word(input, &mut p, "user")?, input, "user")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"[")?;
        let time = r::text(r::until(input, &mut p, b"]")?, input, "time")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"\"")?;
        let method = r::text(r::word(input, &mut p, "method")?, input, "method")?;
        r::space(input, &mut p)?;
        let path = r::word(input, &mut p, "path")?;
        r::space(input, &mut p)?;
        let proto = r::text(r::until(input, &mut p, b"\"")?, input, "proto")?;
        r::space(input, &mut p)?;
        let status = r::field(input, &mut p, "status")?;
        r::space(input, &mut p)?;
        let bytes = r::or_none(input, &mut p, b"-", "bytes")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"\"")?;
        let referer = r::text(r::until(input, &mut p, b"\"")?, input, "referer")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"\"")?;
        let agent = r::text(r::until(input, &mut p, b"\"")?, input, "agent")?;
        *at = p;
        Ok(Access { ip, user, time, method, path, proto, status, bytes, referer, agent })
    }

    fn print(&self, out: &mut Vec<u8>) {
        self.ip.print(out);
        out.extend_from_slice(b" - ");
        out.extend_from_slice(self.user.as_bytes());
        out.extend_from_slice(b" [");
        out.extend_from_slice(self.time.as_bytes());
        out.extend_from_slice(b"] \"");
        out.extend_from_slice(self.method.as_bytes());
        out.push(b' ');
        out.extend_from_slice(self.path);
        out.push(b' ');
        out.extend_from_slice(self.proto.as_bytes());
        out.extend_from_slice(b"\" ");
        self.status.print(out);
        out.push(b' ');
        match &self.bytes {
            Some(bytes) => bytes.print(out),
            None => out.push(b'-'),
        }
        out.extend_from_slice(b" \"");
        out.extend_from_slice(self.referer.as_bytes());
        out.extend_from_slice(b"\" \"");
        out.extend_from_slice(self.agent.as_bytes());
        out.push(b'"');
    }
}

/// `{month} {day} {time} {host} {process}[{pid}]: {message}`
#[derive(Debug, PartialEq)]
pub struct Syslog<'a> {
    pub month: &'a str,
    pub day: u8,
    pub time: &'a str,
    pub host: &'a str,
    pub process: &'a str,
    pub pid: u32,
    pub message: &'a str,
}

const _: () = assert!(apart(<u8 as Scan>::CONTINUE, SPACE), "`day` can run into what follows it");
const _: () = assert!(apart(<u32 as Scan>::CONTINUE, first_of(b"]:")), "`pid` can run into what follows it");

impl<'i> Scan<'i> for Syslog<'i> {
    const FIRST: ByteSet = ByteSet::full();
    const CONTINUE: ByteSet = ByteSet::full();
    const WHAT: &'static str = "a syslog record";

    #[inline]
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let mut p = *at;
        let month = r::text(r::word(input, &mut p, "month")?, input, "month")?;
        r::space(input, &mut p)?;
        let day = r::field(input, &mut p, "day")?;
        r::space(input, &mut p)?;
        let time = r::text(r::word(input, &mut p, "time")?, input, "time")?;
        r::space(input, &mut p)?;
        let host = r::text(r::word(input, &mut p, "host")?, input, "host")?;
        r::space(input, &mut p)?;
        let process = r::text(r::until(input, &mut p, b"[")?, input, "process")?;
        let pid = r::field(input, &mut p, "pid")?;
        r::literal(input, &mut p, b"]:")?;
        r::space(input, &mut p)?;
        let message = r::text(r::rest(input, &mut p), input, "message")?;
        *at = p;
        Ok(Syslog { month, day, time, host, process, pid, message })
    }

    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(
            format!("{} {} {} {} {}[{}]: {}", self.month, self.day, self.time, self.host, self.process, self.pid, self.message)
                .as_bytes(),
        );
    }
}

/// A keyword, one of four.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Scan<'_> for Level {
    const FIRST: ByteSet =
        ByteSet::single(b'D').union(ByteSet::single(b'I')).union(ByteSet::single(b'W')).union(ByteSet::single(b'E'));
    /// No level is the start of another.
    const CONTINUE: ByteSet = ByteSet::empty();
    const WHAT: &'static str = "DEBUG, INFO, WARN or ERROR";

    #[inline(always)]
    fn scan(input: &[u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let here = &input[*at..];
        let (level, len) = match here {
            [b'I', b'N', b'F', b'O', ..] => (Level::Info, 4),
            [b'W', b'A', b'R', b'N', ..] => (Level::Warn, 4),
            [b'E', b'R', b'R', b'O', b'R', ..] => (Level::Error, 5),
            [b'D', b'E', b'B', b'U', b'G', ..] => (Level::Debug, 5),
            _ => return Err(r::refused(input, *at, Self::WHAT)),
        };
        *at += len;
        Ok(level)
    }

    fn print(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(match self {
            Level::Debug => b"DEBUG",
            Level::Info => b"INFO",
            Level::Warn => b"WARN",
            Level::Error => b"ERROR",
        });
    }
}

/// An application's log, a line being one of three things.
#[derive(Debug, PartialEq)]
pub enum App<'a> {
    /// `{date} {time} {level} [{thread}] {logger} - {message}`
    Entry { date: &'a str, time: &'a str, level: Level, thread: &'a str, logger: &'a str, message: &'a str },
    /// `--- restart {n} ---`
    Restart { n: u32 },
    /// Anything else: a stack trace's line.
    Other(&'a str),
}

const _: () = assert!(apart(<Level as Scan>::CONTINUE, SPACE), "`level` can run into what follows it");
const _: () = assert!(apart(<u32 as Scan>::CONTINUE, SPACE), "`n` can run into what follows it");

impl<'i> App<'i> {
    #[inline]
    fn entry(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let mut p = *at;
        let date = r::text(r::word(input, &mut p, "date")?, input, "date")?;
        r::space(input, &mut p)?;
        let time = r::text(r::word(input, &mut p, "time")?, input, "time")?;
        r::space(input, &mut p)?;
        let level = r::field(input, &mut p, "level")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"[")?;
        let thread = r::text(r::until(input, &mut p, b"]")?, input, "thread")?;
        r::space(input, &mut p)?;
        let logger = r::text(r::word(input, &mut p, "logger")?, input, "logger")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"-")?;
        r::space(input, &mut p)?;
        let message = r::text(r::rest(input, &mut p), input, "message")?;
        *at = p;
        Ok(App::Entry { date, time, level, thread, logger, message })
    }

    #[inline]
    fn restart(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let mut p = *at;
        r::literal(input, &mut p, b"---")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"restart")?;
        r::space(input, &mut p)?;
        let n = r::field(input, &mut p, "n")?;
        r::space(input, &mut p)?;
        r::literal(input, &mut p, b"---")?;
        *at = p;
        Ok(App::Restart { n })
    }
}

impl<'i> Scan<'i> for App<'i> {
    const FIRST: ByteSet = ByteSet::full();
    const CONTINUE: ByteSet = ByteSet::full();
    const WHAT: &'static str = "a log line";

    /// The variants in turn, each from the start of the line and to its
    /// end, and what is none of them is `Other`.
    #[inline]
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let ends = |p: usize| matches!(input.get(p), None | Some(b'\n' | b'\r'));
        let mut p = *at;
        if let Ok(entry) = App::entry(input, &mut p) {
            *at = p;
            return Ok(entry);
        }
        let mut p = *at;
        if let Ok(restart) = App::restart(input, &mut p)
            && ends(p)
        {
            *at = p;
            return Ok(restart);
        }
        let mut p = *at;
        let other = r::text(r::rest(input, &mut p), input, "the line")?;
        *at = p;
        Ok(App::Other(other))
    }

    fn print(&self, out: &mut Vec<u8>) {
        match self {
            App::Entry { date, time, level, thread, logger, message } => {
                out.extend_from_slice(format!("{date} {time} ").as_bytes());
                level.print(out);
                out.extend_from_slice(format!(" [{thread}] {logger} - {message}").as_bytes());
            }
            App::Restart { n } => out.extend_from_slice(format!("--- restart {n} ---").as_bytes()),
            App::Other(line) => out.extend_from_slice(line.as_bytes()),
        }
    }
}

/// What an event carries, as JSON.
#[derive(parso_json::ReadJson, Debug, PartialEq)]
pub struct Payload<'a> {
    pub user: u64,
    pub action: &'a str,
    pub ms: f64,
}

/// `{time} {level} {payload}`, the payload a JSON object to the end of
/// the line: another format's reader, handed the bytes the record
/// found the extent of.
#[derive(Debug, PartialEq)]
pub struct Event<'a> {
    pub time: &'a str,
    pub level: Level,
    pub payload: Payload<'a>,
}

impl<'i> Scan<'i> for Event<'i> {
    const FIRST: ByteSet = ByteSet::full();
    const CONTINUE: ByteSet = ByteSet::full();
    const WHAT: &'static str = "an event";

    #[inline]
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, SyntaxError> {
        let mut p = *at;
        let time = r::text(r::word(input, &mut p, "time")?, input, "time")?;
        r::space(input, &mut p)?;
        let level = r::field(input, &mut p, "level")?;
        r::space(input, &mut p)?;
        let payload = r::with(r::rest(input, &mut p), input, "payload", parso_json::read::<Payload>)?;
        *at = p;
        Ok(Event { time, level, payload })
    }

    fn print(&self, _out: &mut Vec<u8>) {
        unimplemented!("the experiment writes no JSON")
    }
}

/// A generator of lines, the same for a seed.
pub struct Lines(u64);

impl Lines {
    pub fn new(seed: u64) -> Self {
        Lines(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[(self.next() % of.len() as u64) as usize]
    }

    pub fn access(&mut self, lines: usize) -> String {
        let mut out = String::new();
        for _ in 0..lines {
            let n = self.next();
            let bytes = match n % 11 {
                0 => "-".to_string(),
                _ => (n >> 20 & 0xF_FFFF).to_string(),
            };
            out.push_str(&format!(
                "{}.{}.{}.{} - {} [14/Nov/2026:{:02}:{:02}:{:02} +0000] \"{} /{}/{}?id={} HTTP/1.1\" {} {} \"{}\" \"{}\"\n",
                n & 255,
                n >> 8 & 255,
                n >> 16 & 255,
                n >> 24 & 255,
                self.pick(&["-", "alice", "bob", "carol"]),
                n >> 32 & 15,
                n >> 36 & 31,
                n >> 41 & 31,
                self.pick(&["GET", "GET", "GET", "POST", "PUT", "DELETE"]),
                self.pick(&["api", "static", "img", "v2/users"]),
                self.pick(&["index.html", "app.js", "logo.png", "items", "search"]),
                n >> 44 & 0xFFFF,
                self.pick(&["200", "200", "200", "304", "404", "500"]),
                bytes,
                self.pick(&["-", "https://example.com/", "https://example.org/search?q=parso"]),
                self.pick(&[
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15",
                    "curl/8.7.1",
                    "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
                ]),
            ));
        }
        out
    }

    pub fn syslog(&mut self, lines: usize) -> String {
        let mut out = String::new();
        for _ in 0..lines {
            let n = self.next();
            out.push_str(&format!(
                "Nov {:>2} {:02}:{:02}:{:02} {} {}[{}]: {}\n",
                1 + n % 28,
                n >> 8 & 15,
                n >> 12 & 31,
                n >> 17 & 31,
                self.pick(&["web-1", "web-2", "db-primary", "cache-3"]),
                self.pick(&["sshd", "kernel", "systemd", "cron", "nginx"]),
                n >> 24 & 0xFFFF,
                self.pick(&[
                    "Accepted publickey for deploy from 10.0.3.7 port 51234 ssh2",
                    "Started Session 1432 of user deploy.",
                    "connection reset by peer",
                    "(root) CMD (run-parts /etc/cron.hourly)",
                    "worker process 8841 exited with code 0",
                ]),
            ));
        }
        out
    }

    pub fn app(&mut self, lines: usize) -> String {
        let mut out = String::new();
        for _ in 0..lines {
            let n = self.next();
            match n % 50 {
                0 => out.push_str(&format!("--- restart {} ---\n", n >> 8 & 255)),
                1 | 2 => out.push_str(&format!(
                    "\tat com.example.{}.handle({}.java:{})\n",
                    self.pick(&["Server", "Router", "Pool"]),
                    self.pick(&["Server", "Router", "Pool"]),
                    n >> 8 & 1023
                )),
                _ => out.push_str(&format!(
                    "2026-11-14 {:02}:{:02}:{:02}.{:03} {} [{}-{}] {} - {}\n",
                    n >> 8 & 15,
                    n >> 12 & 31,
                    n >> 17 & 31,
                    n >> 22 & 511,
                    self.pick(&["INFO", "INFO", "INFO", "DEBUG", "WARN", "ERROR"]),
                    self.pick(&["worker", "http", "scheduler"]),
                    n >> 31 & 15,
                    self.pick(&["com.example.Server", "com.example.db.Pool", "com.example.Router"]),
                    self.pick(&[
                        "request served in 12 ms",
                        "connection acquired from the pool, 7 idle",
                        "retrying after a timeout, attempt 2 of 5",
                        "cache miss for key user:4821",
                    ]),
                )),
            }
        }
        out
    }

    pub fn events(&mut self, lines: usize) -> String {
        let mut out = String::new();
        for _ in 0..lines {
            let n = self.next();
            out.push_str(&format!(
                "2026-11-14T{:02}:{:02}:{:02}Z {} {{\"user\":{},\"action\":\"{}\",\"ms\":{}.{}}}\n",
                n >> 8 & 15,
                n >> 12 & 31,
                n >> 17 & 31,
                self.pick(&["INFO", "INFO", "WARN", "ERROR"]),
                n >> 22 & 0xFFFF,
                self.pick(&["login", "logout", "purchase", "view"]),
                n >> 40 & 1023,
                n >> 50 & 7,
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parso_core::record::{records, scan};

    const ACCESS: &str = "203.0.113.9 - alice [14/Nov/2026:10:02:31 +0000] \"GET /api/items?id=7 HTTP/1.1\" 200 5123 \"-\" \"curl/8.7.1\"";

    #[test]
    fn a_record_is_its_fields() {
        let access: Access = scan(ACCESS.as_bytes()).unwrap();
        assert_eq!(
            access,
            Access {
                ip: Ipv4Addr::new(203, 0, 113, 9),
                user: "alice",
                time: "14/Nov/2026:10:02:31 +0000",
                method: "GET",
                path: b"/api/items?id=7",
                proto: "HTTP/1.1",
                status: 200,
                bytes: Some(5123),
                referer: "-",
                agent: "curl/8.7.1",
            }
        );
        let line = "Nov  3 07:12:55 web-1 sshd[4821]: Accepted publickey for deploy";
        let syslog: Syslog = scan(line.as_bytes()).unwrap();
        assert_eq!((syslog.day, syslog.process, syslog.pid), (3, "sshd", 4821));
        assert_eq!(syslog.message, "Accepted publickey for deploy");
    }

    #[test]
    fn an_error_says_where_what_and_in_which_field() {
        let error = |line: &str| scan::<Access>(line.as_bytes()).unwrap_err().to_string();
        let status = ACCESS.find(" 200 ").unwrap() + 1;
        assert_eq!(
            error(&ACCESS.replace(" 200 ", " OK ")),
            format!("syntax error at byte {status}: expected a number, found `OK 5123 \\\"-\\\" \\\"cur…` in `status`")
        );
        assert_eq!(
            error(&ACCESS.replace("203.0.113.9", "203.0.113")),
            "syntax error at byte 0: expected an IPv4 address, found `203.0.113 - alic…` in `ip`"
        );
        assert_eq!(
            error(&ACCESS.replace(" 200 ", " 70000 ")),
            format!("syntax error at byte {status}: a number too large for u16 in `status`")
        );
        assert_eq!(
            error(&ACCESS[..ACCESS.len() - 1]),
            format!("syntax error at byte {}: expected `\\\"`, found the end of the record", ACCESS.len() - 1)
        );
        assert_eq!(
            error(&format!("{ACCESS} more")),
            format!("syntax error at byte {}: expected the end of the record, found ` more`", ACCESS.len())
        );
    }

    #[test]
    fn a_line_is_one_of_several_shapes() {
        let text = "2026-11-14 10:02:31.118 WARN [worker-3] com.example.db.Pool - retrying, attempt 2 of 5\n\
                    \tat com.example.Pool.handle(Pool.java:71)\n\
                    --- restart 12 ---\n\
                    --- restart twelve ---\n";
        let lines: Vec<App> = records(text.as_bytes()).collect::<Result<_, _>>().unwrap();
        assert!(matches!(lines[0], App::Entry { level: Level::Warn, thread: "worker-3", .. }));
        assert_eq!(lines[1], App::Other("\tat com.example.Pool.handle(Pool.java:71)"));
        assert_eq!(lines[2], App::Restart { n: 12 });
        assert_eq!(lines[3], App::Other("--- restart twelve ---"));
    }

    #[test]
    fn a_bad_record_is_its_own_error_and_the_next_is_read() {
        let text = format!("{ACCESS}\r\nnot a record\n{ACCESS}");
        let mut all = records::<Access>(text.as_bytes());
        assert!(all.next().unwrap().is_ok());
        assert_eq!(
            all.next().unwrap().unwrap_err().to_string(),
            format!("syntax error at byte {}: expected an IPv4 address, found `not a record` in `ip`", ACCESS.len() + 2)
        );
        assert!(all.next().unwrap().is_ok());
        assert!(all.next().is_none());
    }

    #[test]
    fn a_payload_is_read_by_another_formats_reader() {
        let line = "2026-11-14T10:02:31Z WARN {\"user\":4821,\"action\":\"login\",\"ms\":12.5}";
        let event: Event = scan(line.as_bytes()).unwrap();
        assert_eq!(event.payload, Payload { user: 4821, action: "login", ms: 12.5 });
        assert_eq!(event.level, Level::Warn);
        let bad = line.replace("4821", "\"x\"");
        let error = scan::<Event>(bad.as_bytes()).unwrap_err();
        assert_eq!(error.offset, 26, "{error}");
        assert!(error.message.ends_with("in `payload`"), "{error}");
    }

    /// What is written is what was read, on generated lines, and a
    /// buffer cut in parts for threads is the same records.
    #[test]
    fn records_print_back_and_split_without_loss() {
        let mut lines = Lines::new(7);
        for text in [lines.access(2_000), lines.syslog(2_000), lines.app(2_000)] {
            let cut: usize = records::<App>(text.as_bytes()).split(7).into_iter().map(|part| part.count()).sum();
            assert_eq!(cut, 2_000);
        }
        let text = lines.access(2_000);
        let mut back = Vec::new();
        for access in records::<Access>(text.as_bytes()) {
            access.unwrap().print(&mut back);
            back.push(b'\n');
        }
        assert_eq!(back, text.as_bytes());
        let text = lines.app(2_000);
        let mut back = Vec::new();
        for line in records::<App>(text.as_bytes()) {
            line.unwrap().print(&mut back);
            back.push(b'\n');
        }
        assert_eq!(back, text.as_bytes());
        assert!(records::<Syslog>(lines.syslog(2_000).as_bytes()).all(|record| record.is_ok()));
        assert!(records::<Event>(lines.events(2_000).as_bytes()).all(|record| record.is_ok()));
    }
}
