//! What an HTTP/1 head costs to read, beside `httparse`. The documents are
//! made here from a fixed seed, there being no corpus: `browser`, requests
//! as a browser sends them, a dozen headers and long values; `api`, short
//! requests of three or four headers; `responses`, a server's heads. Each is
//! heads one after another with no bodies, read from the front of what is
//! left.
//!
//! Rows: `scan`, the tokens, a line each; `head`, each head read by the
//! default profile, RFC 9112's; `compatible` and `lenient`, the same by
//! those profiles' grammars; `httparse`, the same by that crate into
//! sixty-four headers on the stack, as its page has it.
//!
//! Before anything is timed each head is read both ways, and the two are the
//! same head of the same length.
//!
//! Figures are instructions a byte and cycles a byte, the least of the passes,
//! the cycles of the passes a performance core did all of, then MB/s by the
//! least time.
//!
//! usage: `http [CORPORA] [PASSES]` (`ab.py` hands every lab binary the corpora's
//! directory, which this one has no use for)
use parso_http::Profile;
use parso_plan_lab::counters;
use std::hint::black_box;
use std::time::Instant;

/// A generator of no quality and no dependency: the documents are the
/// same on every run.
struct Seed(u64);

impl Seed {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }

    fn word(&mut self, least: usize, most: usize) -> String {
        let len = least + self.below(most - least + 1);
        (0..len).map(|_| b"abcdefghijklmnopqrstuvwxyz0123456789"[self.below(36)] as char).collect()
    }

    fn path(&mut self) -> String {
        let mut path = String::new();
        for _ in 0..1 + self.below(4) {
            path.push('/');
            path.push_str(&self.word(2, 12));
        }
        if self.below(3) == 0 {
            path.push_str(&format!("?{}={}&{}={}", self.word(1, 6), self.word(1, 20), self.word(1, 6), self.word(1, 20)));
        }
        path
    }
}

fn browser(seed: &mut Seed) -> String {
    let mut head = format!("GET {} HTTP/1.1\r\nHost: www.{}.example\r\n", seed.path(), seed.word(4, 12));
    head.push_str("Connection: keep-alive\r\n");
    head.push_str(&format!("sec-ch-ua: \"Chromium\";v=\"{0}\", \"Not A Brand\";v=\"{1}\"\r\n", 100 + seed.below(40), seed.below(99)));
    head.push_str("sec-ch-ua-mobile: ?0\r\nsec-ch-ua-platform: \"macOS\"\r\nUpgrade-Insecure-Requests: 1\r\n");
    head.push_str(&format!(
        "User-Agent: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36\r\n",
        100 + seed.below(40)
    ));
    head.push_str("Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8\r\n");
    head.push_str("Sec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n");
    head.push_str(&format!("Referer: https://www.{}.example{}\r\n", seed.word(4, 12), seed.path()));
    head.push_str("Accept-Encoding: gzip, deflate, br, zstd\r\nAccept-Language: en-US,en;q=0.9,nl;q=0.8\r\n");
    head.push_str("Cookie: ");
    for i in 0..2 + seed.below(6) {
        if i > 0 {
            head.push_str("; ");
        }
        head.push_str(&format!("{}={}", seed.word(3, 10), seed.word(8, 48)));
    }
    head.push_str("\r\n\r\n");
    head
}

fn api(seed: &mut Seed) -> String {
    let method = seed.pick(&["GET", "GET", "GET", "POST", "PUT", "DELETE", "PATCH"]);
    let mut head = format!("{method} /v1{} HTTP/1.1\r\nHost: api.example\r\n", seed.path());
    if seed.below(2) == 0 {
        head.push_str(&format!("Authorization: Bearer {}\r\n", seed.word(24, 40)));
    }
    if method != "GET" {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", seed.below(5000)));
    }
    head.push_str("Accept: */*\r\n\r\n");
    head
}

fn a_response(seed: &mut Seed) -> String {
    let status = seed.pick(&["200 OK", "200 OK", "200 OK", "204 No Content", "301 Moved Permanently", "304 Not Modified", "404 Not Found", "500 Internal Server Error"]);
    let mut head = format!("HTTP/1.1 {status}\r\nDate: Sun, {:02} Nov 2026 {:02}:{:02}:{:02} GMT\r\n", 1 + seed.below(28), seed.below(24), seed.below(60), seed.below(60));
    head.push_str(&format!("Content-Type: {}\r\n", seed.pick(&["text/html; charset=utf-8", "application/json", "image/png", "text/css"])));
    head.push_str(&format!("Content-Length: {}\r\n", seed.below(100_000)));
    head.push_str("Server: nginx\r\nVary: Accept-Encoding\r\n");
    if seed.below(2) == 0 {
        head.push_str(&format!("ETag: \"{}\"\r\nCache-Control: public, max-age={}\r\n", seed.word(16, 32), seed.below(86_400)));
    }
    if seed.below(3) == 0 {
        head.push_str(&format!("Set-Cookie: {}={}; Path=/; HttpOnly; Secure; SameSite=Lax\r\n", seed.word(3, 10), seed.word(16, 64)));
    }
    head.push_str("Strict-Transport-Security: max-age=31536000; includeSubDomains\r\nConnection: keep-alive\r\n\r\n");
    head
}

fn row(doc: &str, stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
        return;
    }
    let runs: Vec<([u64; 4], f64)> = (0..passes)
        .map(|_| {
            let (before, t0) = (counters::retired(), Instant::now());
            f();
            let (seconds, after) = (t0.elapsed().as_secs_f64(), counters::retired());
            (std::array::from_fn(|i| after[i] - before[i]), seconds)
        })
        .collect();
    let a_byte = |n: u64| n as f64 / size as f64;
    let instructions = a_byte(runs.iter().map(|(r, _)| r[0]).min().expect("a run"));
    let on_p = runs.iter().filter(|(r, _)| r[2] as f64 >= 0.999 * r[0] as f64).map(|(r, _)| r[1]).min();
    let cycles = match on_p {
        Some(cycles) => format!("{:8.2}  ", a_byte(cycles)),
        None => format!("{:8.2} E", a_byte(runs.iter().map(|(r, _)| r[1]).min().expect("a run"))),
    };
    let fastest = runs.iter().map(|(_, s)| *s).fold(f64::INFINITY, f64::min);
    println!("{doc:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", size as f64 / fastest / 1e6);
}

/// Every head of the input by `read`, which gives how many bytes one took.
fn each(input: &[u8], mut read: impl FnMut(&[u8]) -> usize) -> usize {
    let (mut at, mut heads) = (0, 0);
    while at < input.len() {
        at += read(&input[at..]);
        heads += 1;
    }
    heads
}

fn ours(parser: &parso_http::Parser, request: bool, rest: &[u8]) -> usize {
    if request {
        let (head, took) = parser.request(rest).expect("a head").value().expect("whole");
        black_box(head);
        took
    } else {
        let (head, took) = parser.response(rest).expect("a head").value().expect("whole");
        black_box(head);
        took
    }
}

fn theirs(request: bool, rest: &[u8]) -> usize {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    if request {
        let mut head = httparse::Request::new(&mut headers);
        let took = head.parse(rest).expect("a head").unwrap();
        black_box(head);
        took
    } else {
        let mut head = httparse::Response::new(&mut headers);
        let took = head.parse(rest).expect("a head").unwrap();
        black_box(head);
        took
    }
}

/// The two on every head: the same parts and the same length.
fn check(name: &str, request: bool, input: &[u8]) -> usize {
    each(input, |rest| {
        let mut space = [httparse::EMPTY_HEADER; 64];
        let (first, headers, took): (String, Vec<parso_http::Header<'_>>, usize) = if request {
            let (head, took) = parso_http::request(rest).unwrap().value().unwrap();
            let mut their = httparse::Request::new(&mut space);
            assert_eq!(their.parse(rest), Ok(httparse::Status::Complete(took)), "{name}: lengths differ");
            assert_eq!((their.method, their.path, their.version), (Some(head.method), Some(head.target), Some(head.minor)), "{name}");
            (head.target.to_string(), head.headers.0, took)
        } else {
            let (head, took) = parso_http::response(rest).unwrap().value().unwrap();
            let mut their = httparse::Response::new(&mut space);
            assert_eq!(their.parse(rest), Ok(httparse::Status::Complete(took)), "{name}: lengths differ");
            assert_eq!((their.code, their.reason.map(str::as_bytes), their.version), (Some(head.status.code()), Some(head.reason), Some(head.minor)), "{name}");
            (head.status.to_string(), head.headers.0, took)
        };
        let mut their = [httparse::EMPTY_HEADER; 64];
        let (_, their) = httparse::parse_headers(&rest[rest[..took].iter().position(|&b| b == b'\n').unwrap() + 1..], &mut their).unwrap().unwrap();
        assert!(headers.len() == their.len() && headers.iter().zip(their).all(|(a, b)| a.name == b.name && a.value == b.value), "{name}: headers differ at {first}");
        took
    })
}

fn main() {
    let passes = std::env::args().skip(1).find_map(|n| n.parse().ok()).unwrap_or(9);
    let mut seed = Seed(0x9E37_79B9_7F4A_7C15);
    let documents: [(&str, bool, String); 3] = [
        ("browser", true, (0..2_000).map(|_| browser(&mut seed)).collect()),
        ("api", true, (0..10_000).map(|_| api(&mut seed)).collect()),
        ("responses", false, (0..5_000).map(|_| a_response(&mut seed)).collect()),
    ];
    for (name, request, input) in &documents {
        let (input, request) = (input.as_bytes(), *request);
        let heads = check(name, request, input);
        let n = input.len();
        eprintln!("{name}: {heads} heads, {n} bytes, {} a head", n / heads);
        row(name, "scan", n, passes, || {
            black_box(parso_http::grammar::strict::token::cursor(black_box(input)).map(|t| t.unwrap()).count());
        });
        for (stage, profile) in [("head", Profile::Strict), ("compatible", Profile::Compatible), ("lenient", Profile::Lenient)] {
            let parser = parso_http::Parser::new(profile);
            row(name, stage, n, passes, || {
                black_box(each(black_box(input), |rest| ours(&parser, request, rest)));
            });
        }
        row(name, "httparse", n, passes, || {
            black_box(each(black_box(input), |rest| theirs(request, rest)));
        });
    }
}
