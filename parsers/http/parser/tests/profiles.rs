//! What each profile reads, beside `httparse`, and each place where a
//! profile and the `httparse` configuration it is held to part, with
//! the rule that parts them.

use parso_http::{Parser, Profile};

const STRICT: Parser = Parser::new(Profile::Strict);
const COMPATIBLE: Parser = Parser::new(Profile::Compatible);
const LENIENT: Parser = Parser::new(Profile::Lenient);

/// `httparse`'s reading of a head: its length, by default or under
/// every `allow_*` flag.
fn httparse(bytes: &[u8], request: bool, flags: bool) -> Result<Option<usize>, httparse::Error> {
    let mut config = httparse::ParserConfig::default();
    if flags {
        config
            .allow_spaces_after_header_name_in_responses(true)
            .allow_obsolete_multiline_headers_in_responses(true)
            .allow_multiple_spaces_in_request_line_delimiters(true)
            .allow_multiple_spaces_in_response_status_delimiters(true)
            .allow_space_before_first_header_name(true);
    }
    let mut space = [httparse::EMPTY_HEADER; 16];
    let status = match request {
        true => config.parse_request(&mut httparse::Request::new(&mut space), bytes),
        false => config.parse_response(&mut httparse::Response::new(&mut space), bytes),
    };
    status.map(|s| match s {
        httparse::Status::Complete(n) => Some(n),
        httparse::Status::Partial => None,
    })
}

fn took(parser: Parser, bytes: &[u8], request: bool) -> parso_http::Result<Option<usize>> {
    match request {
        true => parser.request(bytes).map(|p| p.value().map(|(_, n)| n)),
        false => parser.response(bytes).map(|p| p.value().map(|(_, n)| n)),
    }
}

/// Heads `httparse` reads by default and RFC 9112 has a recipient
/// refuse: each is read by the compatible profile and refused by the
/// strict one, at the byte the rule is broken.
#[test]
fn strict_refuses_what_httparse_reads() {
    for (bytes, request, at, rule) in [
        // §2.2: "a recipient MAY recognize a single LF as a line
        // terminator", which a strict one does not.
        (&b"GET / HTTP/1.1\nHost: a\n\n"[..], true, 0, "§2.2 a newline alone"),
        (b"\nGET / HTTP/1.1\r\n\r\n", true, 0, "§2.2 an empty line of a newline alone"),
        (b"GET / HTTP/1.1\r\nHost: a\n\r\n", true, 16, "§2.2 a header's newline alone"),
        // §3.2: a request-target is a URI's forms, of ASCII.
        (b"GET /caf\xc3\xa9 HTTP/1.1\r\n\r\n", true, 0, "§3.2 a target past ASCII"),
        // §4: `status-line = HTTP-version SP status-code SP [ reason-phrase ]`.
        (b"HTTP/1.1 204\r\n\r\n", false, 0, "§4 no space after the status"),
        // RFC 9110 §15: "All valid status codes are within the range of
        // 100 to 599".
        (b"HTTP/1.1 000 X\r\n\r\n", false, 0, "RFC 9110 §15 a status below 100"),
        (b"HTTP/1.1 099 X\r\n\r\n", false, 0, "RFC 9110 §15 a status below 100"),
        (b"HTTP/1.1 600 X\r\n\r\n", false, 0, "RFC 9110 §15 a status past 599"),
    ] {
        let n = bytes.len();
        assert_eq!(httparse(bytes, request, false), Ok(Some(n)), "{rule}");
        assert_eq!(took(COMPATIBLE, bytes, request).unwrap(), Some(n), "{rule}");
        let e = took(STRICT, bytes, request).unwrap_err();
        assert_eq!(e.offset(), Some(at), "{rule}: {e}");
    }
}

/// What `httparse` refuses by default, the strict and the compatible
/// profiles refuse; each `allow_*` flag reads it, and so does the
/// lenient profile, to the same length.
#[test]
fn lenient_reads_what_each_flag_does() {
    for (bytes, request, flag) in [
        (&b"HTTP/1.1 200 OK\r\nServer : x\r\n\r\n"[..], false, "allow_spaces_after_header_name_in_responses"),
        (b"HTTP/1.1 200 OK\r\nServer:\tx\r\n \ty\r\n\r\n", false, "allow_obsolete_multiline_headers_in_responses"),
        (b"HTTP/1.1 200 OK\r\nServer:\r\n y\r\n\r\n", false, "allow_obsolete_multiline_headers_in_responses, an empty value"),
        (b"GET  /   HTTP/1.1\r\n\r\n", true, "allow_multiple_spaces_in_request_line_delimiters"),
        (b"HTTP/1.1   200   OK\r\n\r\n", false, "allow_multiple_spaces_in_response_status_delimiters"),
        (b"GET / HTTP/1.1\r\n \tHost: a\r\n\r\n", true, "allow_space_before_first_header_name"),
        (b"HTTP/1.1 200 OK\r\n  \r\n", false, "allow_space_before_first_header_name, no header"),
    ] {
        let n = bytes.len();
        assert!(httparse(bytes, request, false).is_err(), "{flag}");
        assert!(took(STRICT, bytes, request).is_err(), "{flag}");
        assert!(took(COMPATIBLE, bytes, request).is_err(), "{flag}");
        assert_eq!(httparse(bytes, request, true), Ok(Some(n)), "{flag}");
        assert_eq!(took(LENIENT, bytes, request).unwrap(), Some(n), "{flag}");
    }
    let (head, _) = LENIENT.response(b"HTTP/1.1   200   OK\r\nServer:\tx\r\n \ty\r\nA \t: b \r\n\r\n").unwrap().value().unwrap();
    assert_eq!((head.status.code(), head.reason), (200, &b"OK"[..]));
    assert_eq!((head.headers[0].name, head.headers[0].value), ("Server", &b"x\r\n \ty"[..]));
    assert_eq!((head.headers[1].name, head.headers[1].value), ("A", &b"b"[..]));
    let (head, _) = LENIENT.request(b"GET  /a   HTTP/1.0\r\n \tHost: a\r\n\r\n").unwrap().value().unwrap();
    assert_eq!((head.method, head.target, head.minor, head.headers[0].name), ("GET", "/a", 0, "Host"));
}

/// In a request a header spaced before its colon or folded is refused
/// under every profile, RFC 9112 §5.1 and §5.2 being a server's MUSTs;
/// `httparse` has those flags for responses alone.
#[test]
fn a_request_is_not_lenient_of_its_headers() {
    for (bytes, at) in [(&b"GET / HTTP/1.1\r\nHost : a\r\n\r\n"[..], 20), (b"GET / HTTP/1.1\r\nHost: a\r\n b\r\n\r\n", 25)] {
        assert!(httparse(bytes, true, true).is_err());
        assert_eq!(LENIENT.request(bytes).unwrap_err().offset(), Some(at));
    }
    // A fold of the first header is a fold, spaces before it or none.
    assert!(LENIENT.request(b"GET / HTTP/1.1\r\n Host: a\r\n b\r\n\r\n").is_err());
}

/// Where the lenient profile parts from `httparse` under every flag: a
/// target that begins with a colon. With spaces before a header's colon
/// read, `a :b HTTP/1.1` would be a request line and a header both, and
/// the lexer has one token a line; no form of a target in RFC 9112 §3.2
/// begins with a colon (origin-form a `/`, absolute-form a scheme's
/// letter, authority-form a host, asterisk-form `*`), so a target does
/// not.
#[test]
fn pinned_a_lenient_target_does_not_begin_with_a_colon() {
    for bytes in [&b"GET :x HTTP/1.1\r\n\r\n"[..], b"GET  :x HTTP/1.1\r\n\r\n"] {
        assert_eq!(httparse(bytes, true, true), Ok(Some(bytes.len())));
        assert_eq!(
            LENIENT.request(bytes).unwrap_err().to_string(),
            "syntax error at byte 0: expected a request line, found a header"
        );
    }
    // The compatible profile, which reads no space before a colon,
    // reads it, as `httparse` does by default.
    let (head, _) = COMPATIBLE.request(b"GET :x HTTP/1.1\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(head.target, ":x");
}

/// A profile is a value: the default is strict, and so are `request`
/// and `response`.
#[test]
fn the_default_is_strict() {
    assert_eq!(Parser::default(), STRICT);
    assert_eq!(Profile::default(), Profile::Strict);
    assert!(parso_http::request(b"GET / HTTP/1.1\n\n").is_err());
    assert!(parso_http::response(b"HTTP/1.1 200\r\n\r\n").is_err());
    let small = STRICT.with_limits(parso_http::HeadLimits { headers: 1, ..parso_http::HeadLimits::DEFAULT });
    assert!(small.request(b"GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\n\r\n").is_err());
    // A folded header is one line under `line`: 12 bytes and a fold
    // of 13 are 25, newlines with them.
    let folded = b"HTTP/1.1 200 OK\r\nA: 1234567\r\n 1234567890\r\n\r\n";
    assert!(LENIENT.with_limits(parso_http::HeadLimits { line: 25, ..parso_http::HeadLimits::DEFAULT }).response(folded).is_ok());
    assert!(LENIENT.with_limits(parso_http::HeadLimits { line: 24, ..parso_http::HeadLimits::DEFAULT }).response(folded).is_err());
}

/// A folded header is one line, held to the line's limit as a whole: a
/// header and seven folds of 7,000 bytes each is past 8 KiB.
#[test]
fn a_folded_header_is_held_to_the_line_limit() {
    let mut bytes = b"HTTP/1.1 200 OK\r\nX: a\r\n".to_vec();
    for _ in 0..7 {
        bytes.extend(b" ");
        bytes.extend([b'b'; 7000]);
        bytes.extend(b"\r\n");
    }
    bytes.extend(b"\r\n");
    let e = LENIENT.response(&bytes).unwrap_err();
    assert!(matches!(e.kind(), parso_http::ErrorKind::Limit { .. }), "{e}");
    assert_eq!(e.offset(), Some(17), "{e}");
    // Under a line limit it fits, it is read.
    let roomy = LENIENT.with_limits(parso_http::HeadLimits { line: 64 << 10, head: 64 << 10, headers: 100 });
    let (head, _) = roomy.response(&bytes).unwrap().value().unwrap();
    assert_eq!(head.headers[0].value.len(), 1 + 2 + 7 * 7003 - 2);
    // A fold short of the limit is read under the default.
    let (head, _) = LENIENT.response(b"HTTP/1.1 200 OK\r\nX: a\r\n b\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(head.headers[0].value, b"a\r\n b");
}

/// A source that gives its bytes cut at `cut`, then a byte a read when
/// `cut` is 0.
struct Cut<'a>(&'a [u8], usize);

impl std::io::Read for Cut<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.len().min(buf.len()).min(if self.1 == 0 { 1 } else { std::mem::take(&mut self.1) });
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// A head that comes in two pieces, cut anywhere, or a byte a read, is
/// read by `buffered` as it is read whole, under each profile: a head
/// and its length, or the same error.
#[test]
fn every_cut_of_a_head_agrees_with_a_whole_read() {
    let heads: [(&[u8], bool); 9] = [
        (b"GET /a HTTP/1.1\r\nHost: a\r\nX: 1\r\n\r\nbody", true),
        (b"\r\n\r\nGET / HTTP/1.1\r\n\r\n", true),
        (b"GET / HTTP/1.1\nHost: a\n\nbody", true),
        (b"GET / HTTP/1.1\r\nHost a\r\n\r\n", true),
        (b"GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", true),
        (b"HTTP/1.1 200 OK\r\nServer:\tx\r\n \ty\r\n\r\nbody", false),
        (b"HTTP/1.1 200 OK\r\n  \r\nbody", false),
        (b"HTTP/1.1 200 OK\r\n\n\r\n", false),
        (b"HTTP/1.1 204\r\nA: b\r\n\r\n", false),
    ];
    for parser in [STRICT, COMPATIBLE, LENIENT] {
        let read = |b: &[u8], request: bool| match request {
            true => parser.request(b).map(|p| p.map(|h| format!("{h:?}"))),
            false => parser.response(b).map(|p| p.map(|h| format!("{h:?}"))),
        };
        for (bytes, request) in heads {
            let whole = read(bytes, request).map(|p| p.value().map(|(h, _)| h)).map_err(|e| e.to_string());
            for cut in 0..bytes.len() {
                let mut stream = parso_http::Buffered::new(Cut(bytes, cut)).with_ends(parso_http::ends());
                let got = stream.next(|b| read(b, request)).map_err(|e| e.to_string());
                assert_eq!(got, whole, "{parser:?} {:?} cut at {cut}", String::from_utf8_lossy(bytes));
            }
        }
    }
}

/// A `Content-Length` that is not one number is refused at its header,
/// under each profile, by a request and a response: RFC 9112 §6.3 rule
/// 5 has a recipient refuse it, and `body_kind` would.
#[test]
fn a_malformed_content_length_is_refused_at_the_head() {
    for value in ["+5", "5 5", "", "18446744073709551616"] {
        for parser in [STRICT, COMPATIBLE, LENIENT] {
            let request = format!("GET / HTTP/1.1\r\nHost: a\r\nContent-Length: {value}\r\n\r\n");
            let e = parser.request(request.as_bytes()).unwrap_err();
            assert_eq!(e.offset(), Some(25), "{parser:?} {value:?}: {e}");
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {value}\r\n\r\n");
            let e = parser.response(response.as_bytes()).unwrap_err();
            assert_eq!(e.offset(), Some(17), "{parser:?} {value:?}: {e}");
        }
    }
    let (head, _) = STRICT.request(b"GET / HTTP/1.1\r\nContent-Length: 5, 5\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(head.body_kind().unwrap(), parso_http::BodyKind::Length(5));
}
