//! What a head holds, where it ends, and what is said of bytes that
//! are none.

use parso_http::{request, response, Header, Parser, Profile};

/// The profile `httparse` is by default, for the heads below that
/// end a line in a newline alone.
const COMPATIBLE: Parser = Parser::new(Profile::Compatible);

#[test]
fn a_request() {
    let bytes = b"\r\n\nPOST /a/b?c=d%20e HTTP/1.0\r\nHost: example.com\r\nX-Empty:\r\nx-pad: \t two words \t\r\nContent-Length: 4\n\r\nbody";
    let (head, took) = COMPATIBLE.request(bytes).unwrap().value().unwrap();
    assert_eq!((head.method, head.target, head.minor), ("POST", "/a/b?c=d%20e", 0));
    assert_eq!(
        *head.headers,
        [
            Header { name: "Host", value: b"example.com" },
            Header { name: "X-Empty", value: b"" },
            Header { name: "x-pad", value: b"two words" },
            Header { name: "Content-Length", value: b"4" },
        ]
    );
    assert_eq!(&bytes[took..], b"body");
    assert_eq!(head.headers.value("content-length"), Some(&b"4"[..]));
    assert_eq!(head.headers.value("cookie"), None);
}

#[test]
fn a_response() {
    let bytes = b"HTTP/1.1 404 Not Found\r\nServer: x\r\n\r\n<html>";
    let (head, took) = response(bytes).unwrap().value().unwrap();
    assert_eq!((head.minor, head.status.code(), head.reason), (1, 404, &b"Not Found"[..]));
    assert_eq!(*head.headers, [Header { name: "Server", value: b"x" }]);
    assert_eq!(&bytes[took..], b"<html>");
    // A reason left out, with its space and without.
    for line in [&b"HTTP/1.1 204\r\n\r\n"[..], b"HTTP/1.1 204 \n\n"] {
        let (head, took) = COMPATIBLE.response(line).unwrap().value().unwrap();
        assert_eq!((head.status.code(), head.reason, took), (204, &b""[..], line.len()));
    }
}

#[test]
fn a_head_cut_anywhere_is_waited_for() {
    let bytes = b"GET /\xe2\x98\x83 HTTP/1.1\r\nHost: a\r\nAccept: */*\r\n\r\n";
    for cut in 0..bytes.len() {
        assert_eq!(COMPATIBLE.request(&bytes[..cut]).unwrap().value(), None, "cut at {cut}");
    }
    let (head, took) = COMPATIBLE.request(bytes).unwrap().value().unwrap();
    assert_eq!((head.target, took), ("/☃", bytes.len()));
}

#[test]
fn what_follows_a_head_is_not_looked_at() {
    let mut bytes = b"GET / HTTP/1.1\r\n\r\n".to_vec();
    let head = bytes.len();
    bytes.extend([0xFF, 0x00, b'\r', b'\r']);
    assert_eq!(request(&bytes).unwrap().value().unwrap().1, head);
}

#[test]
fn refusals() {
    let said = |bytes: &[u8]| request(bytes).unwrap_err().to_string();
    for (bytes, what) in [
        (&b"GET  / HTTP/1.1\r\n\r\n"[..], "syntax error at byte 0"),
        (b"GET / HTTP/1.2\r\n\r\n", "syntax error at byte 0"),
        (b"GET / HTTP/1.1\r\nHost : a\r\n\r\n", "syntax error at byte 16"),
        (b"GET / HTTP/1.1\r\n folded\r\n\r\n", "syntax error at byte 16"),
        (b"GET / HTTP/1.1\r\nA: \x00\r\n\r\n", "syntax error at byte 16"),
        (b"GET /\xff HTTP/1.1\r\n\r\n", "syntax error at byte 0"),
        (b"GET / HTTP/1.1\rX", "syntax error at byte 0"),
    ] {
        let message = said(bytes);
        assert!(message.starts_with(what), "{message}");
    }
    // A line of the other kind is said as what it is.
    assert_eq!(
        said(b"HTTP/1.1 200 OK\r\n\r\n"),
        "syntax error at byte 0: expected a request line, found a status line"
    );
    assert_eq!(
        response(b"GET / HTTP/1.1\r\n\r\n").unwrap_err().to_string(),
        "syntax error at byte 0: expected a status line, found a request line"
    );
    // An error is said as soon as the bytes are no head, cut or not.
    assert!(request(b"GET / HTTP/2").is_err());
    assert!(request(b"GET / HTTP/1.1\r\nHost").unwrap().value().is_none());
    assert!(request(b"GET / HTTP/1.1\r\nHost\x00").is_err());
    // But a line that may yet be a line of a head, though not the one
    // due here, is refused at its end: the lexer knows no place.
    assert!(request(b"GET / HTTP/1.1\r\nHo st").unwrap().value().is_none());
    assert!(request(b"GET / HTTP/1.1\r\nHo st\n").is_err());
    assert_eq!(
        request(b"GET / HTTP/1.1\r\nGET / HTTP/1.1\r\n\r\n").unwrap_err().to_string(),
        "syntax error at byte 16: expected a header or an empty line, found a request line"
    );
}

/// Every header of a name, where `header` gives the first only.
#[test]
fn every_header_of_a_name() {
    let bytes = b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nVary: x\r\nset-cookie: b=2\r\n\r\n";
    let (head, _) = response(bytes).unwrap().value().unwrap();
    assert_eq!(head.headers.value("SET-COOKIE"), Some(&b"a=1"[..]));
    assert_eq!(head.headers.named("Set-Cookie").collect::<Vec<_>>(), [&b"a=1"[..], b"b=2"]);
    assert_eq!(head.headers.named("Host").count(), 0);
    let (head, _) = request(b"GET / HTTP/1.1\r\nAccept: a\r\naccept: b\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(head.headers.named("accept").collect::<Vec<_>>(), [&b"a"[..], b"b"]);
}

/// A head whose headers say the body's length two ways is refused, at
/// the header that says the second; it was read, the first header
/// winning for whoever asked `header`.
#[test]
fn a_length_said_two_ways_is_refused() {
    let said = |bytes: &[u8]| request(bytes).unwrap_err().to_string();
    assert_eq!(
        said(b"POST / HTTP/1.1\r\nContent-Length: 3\r\ncontent-length: 4\r\n\r\n"),
        "header `Content-Length` given twice at byte 36"
    );
    assert_eq!(
        said(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n"),
        "syntax error at byte 45: expected the body's length said once, found Content-Length and Transfer-Encoding both"
    );
    assert_eq!(
        response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap_err().to_string(),
        "syntax error at byte 36: expected the body's length said once, found Content-Length and Transfer-Encoding both"
    );
    // The same length twice says it one way.
    let (head, _) = request(b"POST / HTTP/1.1\r\nContent-Length: 3\r\nContent-Length:  3\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(head.headers.named("content-length").count(), 2);
    // Equivalent normalized values (leading zeros, duplicate list) agree.
    assert!(request(b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5, 5\r\n\r\n").is_ok());
    assert!(request(b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 05\r\n\r\n").is_ok());
    assert_eq!(
        said(b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n"),
        "header `Content-Length` given twice at byte 36"
    );
}
