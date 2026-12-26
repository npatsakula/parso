//! What follows a head: its length by RFC 9112 §6.3, and a chunked body
//! read a piece at a time, held to `httparse`'s chunk size where both
//! read one.

use parso_http::{BodyKind, Buffered, ChunkLimits, Chunked, HeadLimits, Piece, Prefix, Status};
use proptest::prelude::*;

fn request_kind(head: &str) -> parso_http::Result<BodyKind> {
    let bytes = format!("{head}\r\n\r\n");
    let (request, _) = parso_http::request(bytes.as_bytes())?.value().unwrap();
    request.body_kind()
}

fn response_kind(head: &str, method: &str) -> parso_http::Result<BodyKind> {
    let bytes = format!("{head}\r\n\r\n");
    let (response, _) = parso_http::response(bytes.as_bytes())?.value().unwrap();
    response.body_kind(method)
}

/// RFC 9112 §6.3's rules for a request, each by its number.
#[test]
fn a_requests_body() {
    for (head, kind) in [
        // Rule 6: neither header, no body.
        ("GET / HTTP/1.1", BodyKind::Empty),
        // Rule 5.
        ("POST / HTTP/1.1\r\nContent-Length: 5", BodyKind::Length(5)),
        ("POST / HTTP/1.1\r\nContent-Length: 0", BodyKind::Length(0)),
        // RFC 9110 §8.6: a list of one number said again is the number.
        ("POST / HTTP/1.1\r\nContent-Length: 5, 5", BodyKind::Length(5)),
        ("POST / HTTP/1.1\r\nContent-Length: 18446744073709551615", BodyKind::Length(u64::MAX)),
        // Rule 4: `chunked` the last coding.
        ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked", BodyKind::Chunked),
        ("POST / HTTP/1.1\r\nTransfer-Encoding: gzip, CHUNKED", BodyKind::Chunked),
        ("POST / HTTP/1.1\r\nTransfer-Encoding: gzip\r\nTransfer-Encoding: chunked", BodyKind::Chunked),
        // RFC 9110 §5.6.1: empty elements of a list are none.
        ("POST / HTTP/1.1\r\nTransfer-Encoding: , chunked ,", BodyKind::Chunked),
    ] {
        assert_eq!(request_kind(head).unwrap(), kind, "{head}");
    }
    // Rule 5, refused as the head is read.
    for (head, said) in [
        ("POST / HTTP/1.1\r\nContent-Length: 5, 6", "at `Content-Length`: syntax error at byte 17: expected one length of digits, found `6`"),
        ("POST / HTTP/1.1\r\nContent-Length: -1", "at `Content-Length`: syntax error at byte 17: expected one length of digits, found `-1`"),
        ("POST / HTTP/1.1\r\nContent-Length: 18446744073709551616", "at `Content-Length`: syntax error at byte 17: expected one length of digits, found `18446744073709551616`"),
        ("POST / HTTP/1.1\r\nContent-Length:", "at `Content-Length`: syntax error at byte 17: expected one length of digits, found ``"),
        // Rule 4: the length of a request whose last coding is another
        // "cannot be determined reliably".
        ("POST / HTTP/1.1\r\nTransfer-Encoding: gzip", "at `Transfer-Encoding`: expected `chunked` as a request's last transfer coding, found `gzip`"),
        // §6.1: chunked once.
        ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked, chunked", "at `Transfer-Encoding`: expected `chunked` as the last transfer coding, found `chunked`"),
        ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked, gzip", "at `Transfer-Encoding`: expected `chunked` as the last transfer coding, found `chunked`"),
        ("POST / HTTP/1.1\r\nTransfer-Encoding: ,", "at `Transfer-Encoding`: expected a transfer coding, found ``"),
        // §6.1: HTTP/1.0 has no transfer coding; its framing is faulty.
        ("POST / HTTP/1.0\r\nTransfer-Encoding: chunked", "at `Transfer-Encoding`: expected no Transfer-Encoding in HTTP/1.0, found `chunked`"),
    ] {
        assert_eq!(request_kind(head).unwrap_err().to_string(), said, "{head}");
    }
    // Rule 3: both headers is refused as the head is read; one made by
    // hand is refused here.
    let request = parso_http::Request {
        method: "POST",
        target: "/",
        minor: 1,
        headers: parso_http::Headers(vec![
            parso_http::Header { name: "Transfer-Encoding", value: b"chunked" },
            parso_http::Header { name: "Content-Length", value: b"5" },
        ]),
    };
    assert!(request.body_kind().is_err());
    let request = parso_http::Request { headers: parso_http::Headers(vec![parso_http::Header { name: "Content-Length", value: b"-1" }]), ..request };
    assert_eq!(request.body_kind().unwrap_err().to_string(), "at `Content-Length`: expected one length of digits, found `-1`");
}

/// RFC 9112 §6.3's rules for a response, each by its number.
#[test]
fn a_responses_body() {
    for (head, method, kind) in [
        // Rule 1: after HEAD, a 1xx, a 204 or a 304, none, whatever the
        // headers say.
        ("HTTP/1.1 200 OK\r\nContent-Length: 5", "HEAD", BodyKind::Empty),
        ("HTTP/1.1 100 Continue", "POST", BodyKind::Empty),
        ("HTTP/1.1 101 Switching Protocols\r\nTransfer-Encoding: chunked", "GET", BodyKind::Empty),
        ("HTTP/1.1 204 No Content\r\nContent-Length: 5", "GET", BodyKind::Empty),
        ("HTTP/1.1 304 Not Modified\r\nContent-Length: 5", "GET", BodyKind::Empty),
        // Rule 2: a 2xx to CONNECT is a tunnel; another is a response.
        ("HTTP/1.1 200 Connection Established\r\nContent-Length: 5", "CONNECT", BodyKind::Tunnel),
        ("HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 5", "CONNECT", BodyKind::Length(5)),
        // Rule 4: `chunked` last, chunked; another last, to the close.
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked", "GET", BodyKind::Chunked),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip", "GET", BodyKind::UntilClose),
        // Rule 6.
        ("HTTP/1.1 200 OK\r\nContent-Length: 12", "GET", BodyKind::Length(12)),
        // Rule 8: neither, to the close.
        ("HTTP/1.1 200 OK", "GET", BodyKind::UntilClose),
        ("HTTP/1.0 200 OK", "GET", BodyKind::UntilClose),
        // A method is case-sensitive (RFC 9110 §9.1): `head` is not HEAD.
        ("HTTP/1.1 200 OK\r\nContent-Length: 5", "head", BodyKind::Length(5)),
    ] {
        assert_eq!(response_kind(head, method).unwrap(), kind, "{head} to {method}");
    }
    for head in ["HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked", "HTTP/1.1 200 OK\r\nContent-Length: x", "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, gzip"] {
        assert!(response_kind(head, "GET").is_err(), "{head}");
    }
}

#[test]
fn a_status() {
    let (response, _) = parso_http::response(b"HTTP/1.1 418 I'm a teapot\r\n\r\n").unwrap().value().unwrap();
    assert_eq!(response.status, 418);
    assert_eq!((response.status.class(), response.status.canonical_reason()), (4, None));
    assert_eq!(format!("{:?}", Status::NOT_FOUND), "Status(404 Not Found)");
    assert_eq!(Status::new(7).unwrap().to_string(), "007");
    assert_eq!(u16::from(Status::OK), 200);
    let classes = [Status::CONTINUE, Status::OK, Status::FOUND, Status::GONE, Status::BAD_GATEWAY];
    for (i, s) in classes.into_iter().enumerate() {
        let said = [s.is_informational(), s.is_success(), s.is_redirection(), s.is_client_error(), s.is_server_error()];
        assert_eq!(said.iter().position(|&b| b), Some(i), "{s:?}");
    }
}

/// Every piece of a chunked body read off `input`, taken as it comes.
fn pieces(mut chunked: Chunked, mut input: &[u8]) -> parso_http::Result<(Vec<u8>, Vec<(u64, Vec<(String, Option<Vec<u8>>)>)>, Vec<(String, Vec<u8>)>, usize)> {
    let (mut data, mut chunks, len) = (Vec::new(), Vec::new(), input.len());
    loop {
        let Prefix::Value(piece, took) = chunked.read(input)? else { return Err(parso_http::Error::custom("cut short")) };
        input = &input[took..];
        match piece {
            Piece::Chunk { size, extensions } => chunks.push((size, extensions.iter().map(|(n, v)| (n.to_string(), v.map(<[u8]>::to_vec))).collect())),
            Piece::Data(bytes) => data.extend_from_slice(bytes),
            Piece::End { extensions, trailers } => {
                chunks.push((0, extensions.iter().map(|(n, v)| (n.to_string(), v.map(<[u8]>::to_vec))).collect()));
                let trailers = trailers.iter().map(|h| (h.name.to_string(), h.value.to_vec())).collect();
                assert!(chunked.is_done());
                return Ok((data, chunks, trailers, len - input.len()));
            }
        }
    }
}

#[test]
fn a_chunked_body() {
    let body = b"4;a=1;b=\"x\\\"y\"\r\nWiki\r\n5 ; c\r\npedia\r\nE\r\n in\r\n\r\nchunks.\r\n0;last\r\nExpires: never\r\nX: y\r\n\r\nNEXT";
    let (data, chunks, trailers, took) = pieces(Chunked::new(), body).unwrap();
    assert_eq!(data, b"Wikipedia in\r\n\r\nchunks.");
    let ext = |n: &str, v: Option<&[u8]>| (n.to_string(), v.map(<[u8]>::to_vec));
    assert_eq!(
        chunks,
        [
            (4, vec![ext("a", Some(b"1")), ext("b", Some(b"x\\\"y"))]),
            (5, vec![ext("c", None)]),
            (14, vec![]),
            (0, vec![ext("last", None)]),
        ]
    );
    assert_eq!(trailers, [("Expires".to_string(), b"never".to_vec()), ("X".to_string(), b"y".to_vec())]);
    assert_eq!(&body[took..], b"NEXT");

    // A piece is waited for whole where it is a line, and handed out as
    // it comes where it is data.
    let mut chunked = Chunked::new();
    assert_eq!(chunked.read(b"4;a=1").unwrap(), Prefix::Needed(6));
    assert_eq!(chunked.read(b"4\r").unwrap(), Prefix::Needed(3));
    assert!(matches!(chunked.read(b"4\r\nWi").unwrap(), Prefix::Value(Piece::Chunk { size: 4, .. }, 3)));
    assert_eq!(chunked.read(b"Wi").unwrap(), Prefix::Value(Piece::Data(b"Wi"), 2));
    assert_eq!(chunked.read(b"").unwrap(), Prefix::Needed(1));
    assert_eq!(chunked.read(b"kiXX").unwrap(), Prefix::Value(Piece::Data(b"ki"), 2));
    assert_eq!(chunked.read(b"\r").unwrap(), Prefix::Needed(2));
    assert_eq!(chunked.read(b"\r\n0\r\n\r\n").unwrap(), Prefix::Value(Piece::End { extensions: Default::default(), trailers: vec![] }, 7));
    assert_eq!(chunked.data_len(), 4);
    assert!(chunked.read(b"").is_err());
}

/// Refused, each at its byte of the input the read was given.
#[test]
fn chunked_refusals() {
    let said = |bytes: &[u8]| pieces(Chunked::new(), bytes).unwrap_err().to_string();
    for (bytes, what) in [
        // RFC 9112 §7.1: `chunk-size = 1*HEXDIG`.
        (&b"\r\n"[..], "syntax error at byte 0"),
        (b"x\r\n", "syntax error at byte 0"),
        // §7.1.1: spaces stand before a `;` alone.
        (b"5 \r\nhello\r\n0\r\n\r\n", "syntax error at byte 0"),
        (b"5;\x01\r\nhello\r\n0\r\n\r\n", "syntax error at byte 0"),
        (b"5;a=\"b\r\nhello\r\n0\r\n\r\n", "syntax error at byte 0"),
        // §2.2 within the body too: no newline alone.
        (b"5\nhello\r\n0\r\n\r\n", "syntax error at byte 0"),
        // The data's end is its CRLF, where the size says.
        (b"5\r\nhello!\r\n0\r\n\r\n", "syntax error at byte 0"),
        (b"5\r\nhello5\r\n0\r\n\r\n", "syntax error at byte 0: expected the end of a chunk's data, found a chunk's size"),
        (b"5\r\nhelloX\r\n", "syntax error at byte 0"),
        (b"11111111111111111\r\n", "does not fit a chunk's size of 16 hex digits at most"),
        // A trailer field as a strict header: no fold, no space before
        // its colon.
        (b"0\r\nA: b\r\n c\r\n\r\n", "syntax error at byte 9"),
        (b"0\r\nA : b\r\n\r\n", "syntax error at byte 3"),
    ] {
        let message = said(bytes);
        assert!(message.starts_with(what) || message.contains(what), "{:?}: {message}", String::from_utf8_lossy(bytes));
    }
    // Limits: a chunk's line, the body's data, the trailers.
    let limits = ChunkLimits { line: 8, body: 10, trailers: parso_http::HeadLimits { headers: 1, ..HeadLimits::DEFAULT } };
    let said = |bytes: &[u8]| pieces(Chunked::with_limits(limits), bytes).unwrap_err().to_string();
    assert_eq!(said(b"5;abcdefg\r\n"), "bytes in a chunk's line past the limit of 8 at byte 0");
    assert_eq!(Chunked::with_limits(limits).read(b"5;abcdefgh").unwrap_err().to_string(), "bytes in a line past the limit of 8 at byte 0");
    assert_eq!(said(b"6\r\nabcdef\r\n6\r\nabcdef\r\n0\r\n\r\n"), "bytes in a chunked body past the limit of 10 at byte 2");
    assert_eq!(said(b"0\r\nA: b\r\nC: d\r\n\r\n"), "trailer fields past the limit of 1 at byte 9");
    assert_eq!(ChunkLimits::DEFAULT, ChunkLimits::default());
}

/// A chunk's line of no limit: 70 KiB of it unfinished is waited on,
/// the limits added without overflow.
#[test]
fn a_line_of_no_limit_is_waited_on() {
    let limits = ChunkLimits { line: usize::MAX, ..ChunkLimits::DEFAULT };
    let line = [&b"5;"[..], &[b'a'; 70 << 10]].concat();
    assert_eq!(Chunked::with_limits(limits).read(&line).unwrap(), Prefix::Needed(line.len() + 1));
}

/// `httparse::parse_chunk_size`'s reading of a line: its length and the
/// size, where it reads one.
fn their_size(line: &[u8]) -> Option<(usize, u64)> {
    match httparse::parse_chunk_size(line) {
        Ok(httparse::Status::Complete((n, size))) => Some((n, size)),
        _ => None,
    }
}

/// Ours, of the line and an empty one after it, which ends a last
/// chunk's trailers: the line's length and the size.
fn our_size(line: &[u8]) -> Option<(usize, u64)> {
    match Chunked::new().read(line) {
        Ok(Prefix::Value(Piece::Chunk { size, .. }, n)) => Some((n, size)),
        Ok(Prefix::Value(Piece::End { trailers, .. }, n)) if trailers.is_empty() => Some((n - 2, 0)),
        _ => None,
    }
}

/// RFC 9112 §7.1's chunk line by a reading of the test's own: hex
/// digits, `*( BWS ";" BWS token [ BWS "=" BWS ( token / quoted-string ) ] )`,
/// CRLF.
fn rfc_line(line: &[u8]) -> bool {
    let tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    let ws = |s: &[u8]| s.iter().take_while(|&&b| b == b' ' || b == b'\t').count();
    let token = |s: &[u8]| s.iter().take_while(|&&b| tchar(b)).count();
    let digits = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if digits == 0 {
        return false;
    }
    let mut s = &line[digits..];
    loop {
        if s == b"\r\n" {
            return true;
        }
        s = &s[ws(s)..];
        let Some(rest) = s.strip_prefix(b";") else { return false };
        s = &rest[ws(rest)..];
        let n = token(s);
        if n == 0 {
            return false;
        }
        s = &s[n..];
        let w = ws(s);
        if let Some(rest) = s[w..].strip_prefix(b"=") {
            s = &rest[ws(rest)..];
            if let Some(mut q) = s.strip_prefix(b"\"") {
                loop {
                    match q.first() {
                        Some(b'"') => break,
                        Some(b'\\') if q.len() > 1 && (q[1] == b'\t' || q[1] >= 0x20) && q[1] != 0x7F => q = &q[2..],
                        Some(&b) if b == b'\t' || (b >= 0x20 && b != 0x7F && b != b'\\') => q = &q[1..],
                        _ => return false,
                    }
                }
                s = &q[1..];
            } else {
                let n = token(s);
                if n == 0 {
                    return false;
                }
                s = &s[n..];
            }
        }
    }
}

fn chunk_line() -> impl Strategy<Value = Vec<u8>> {
    let ows = "[ \t]{0,2}";
    let value = prop_oneof!["[A-Za-z0-9!#$%&'*+.^_`|~-]{1,6}".prop_map(String::into_bytes), "([ !#-\\[\\]-~\t]|\\\\[ -~])*".prop_map(|q| format!("\"{q}\"").into_bytes())];
    let ext = (ows, ows, "[A-Za-z0-9!#$%&'*+.^_`|~-]{1,6}", prop::option::of((ows, ows, value)))
        .prop_map(|(a, b, name, value)| {
            let mut ext = [a.as_bytes(), b";", b.as_bytes(), name.as_bytes()].concat();
            if let Some((c, d, value)) = value {
                ext.extend([c.as_bytes(), b"=", d.as_bytes(), &value].concat());
            }
            ext
        });
    ("[0-9a-fA-F]{1,16}", prop::collection::vec(ext, 0..3)).prop_map(|(size, exts)| [size.as_bytes(), &exts.concat(), b"\r\n"].concat())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    /// A chunk's line of RFC 9112's form is read as `httparse` reads it,
    /// to the same size and length, and is RFC's by the test's reading.
    #[test]
    fn chunk_lines(line in chunk_line()) {
        prop_assert!(rfc_line(&line), "{:?}", String::from_utf8_lossy(&line));
        let input = [&line[..], b"\r\n"].concat();
        prop_assert_eq!(our_size(&input), their_size(&input));
        prop_assert_eq!(our_size(&input).map(|(n, _)| n), Some(line.len()));
    }

    /// A line damaged, empty lines after it: what we read, `httparse`
    /// reads the same; what it reads and we do not is no line of RFC
    /// 9112's form.
    #[test]
    fn damaged_chunk_lines(line in chunk_line(), edits in prop::collection::vec((any::<prop::sample::Index>(), 0..3u8, prop_oneof![any::<u8>(), prop::sample::select(&b" \t\r\n;=\"\\0aF"[..])]), 1..4)) {
        let mut line = line;
        for (at, how, byte) in edits {
            if line.is_empty() { break; }
            let at = at.index(line.len());
            match how {
                0 => drop(line.remove(at)),
                1 => line.insert(at, byte),
                _ => line[at] = byte,
            }
        }
        // An empty line, and one more for a last chunk's trailers.
        let input = [&line[..], b"\r\n\r\n"].concat();
        let (ours, theirs) = (our_size(&input), their_size(&input));
        if ours.is_some() {
            prop_assert_eq!(ours, theirs, "{:?}", String::from_utf8_lossy(&input));
        } else if let Some((n, size)) = theirs {
            // A last chunk's line is read with the trailer section after
            // it, which the damage may have broken: the line alone, an
            // empty section after it, is read the same.
            if size == 0 && rfc_line(&input[..n]) {
                prop_assert_eq!(our_size(&[&input[..n], b"\r\n"].concat()), theirs, "{:?}", String::from_utf8_lossy(&input));
            } else {
                prop_assert!(!rfc_line(&input[..n]), "{:?}", String::from_utf8_lossy(&input));
            }
        }
    }

    /// Any body chunked any way, its pieces given in pieces of any size,
    /// the bytes a read took dropped: the data, the extensions and the
    /// trailers come back, and where the body ends.
    #[test]
    fn chunked_bodies(
        data in prop::collection::vec(any::<u8>(), 0..300),
        cuts in prop::collection::vec(1..40usize, 0..20),
        exts in prop::collection::vec(prop::option::of(("[a-z]{1,4}", prop::option::of("[a-z0-9]{1,4}"))), 0..21),
        trailers in prop::collection::vec(("[A-Za-z][A-Za-z0-9-]{0,8}", "[ -~]{0,10}"), 0..3),
        feed in 1..64usize,
    ) {
        // The body written.
        let mut body = Vec::new();
        let (mut at, mut expected) = (0, Vec::new());
        let ext_of = |i: usize| exts.get(i).cloned().flatten();
        let write_ext = |body: &mut Vec<u8>, ext: &Option<(String, Option<String>)>| if let Some((name, value)) = ext {
            body.extend(format!(";{name}").bytes());
            if let Some(value) = value { body.extend(format!("={value}").bytes()); }
        };
        for (i, &cut) in cuts.iter().enumerate() {
            let end = (at + cut).min(data.len());
            if end == at { break; }
            body.extend(format!("{:x}", end - at).bytes());
            write_ext(&mut body, &ext_of(i));
            body.extend(b"\r\n");
            body.extend(&data[at..end]);
            body.extend(b"\r\n");
            expected.push((end - at) as u64);
            at = end;
        }
        let data = &data[..at];
        body.push(b'0');
        write_ext(&mut body, &ext_of(20));
        body.extend(b"\r\n");
        for (name, value) in &trailers {
            body.extend(format!("{name}: {value}\r\n").bytes());
        }
        body.extend(b"\r\n");
        let whole = body.len();
        body.extend(b"after");

        // Read whole, and through a buffer given `feed` bytes at a time.
        let (got, chunks, got_trailers, took) = pieces(Chunked::new(), &body).unwrap();
        prop_assert_eq!(&got[..], data);
        prop_assert_eq!(took, whole);
        prop_assert_eq!(chunks.iter().map(|c| c.0).collect::<Vec<_>>(), [expected.clone(), vec![0]].concat());
        prop_assert_eq!(got_trailers, trailers.iter().map(|(n, v)| (n.clone(), v.trim().as_bytes().to_vec())).collect::<Vec<_>>());

        let source = std::io::Cursor::new(body.clone());
        let mut stream = Buffered::new(Pieces { inner: source, most: feed });
        let (mut chunked, mut got) = (Chunked::new(), Vec::new());
        while !chunked.is_done() {
            match chunked.read(stream.bytes()).unwrap() {
                Prefix::Value(piece, took) => {
                    if let Piece::Data(bytes) = piece { got.extend_from_slice(bytes); }
                    stream.consume(took);
                }
                Prefix::Needed(_) => { prop_assert!(stream.more().unwrap() > 0, "the source ended"); }
            }
        }
        prop_assert_eq!(&got[..], data);
        prop_assert_eq!(stream.offset(), whole);
    }
}

/// A source that gives at most `most` bytes a read.
struct Pieces<R> {
    inner: R,
    most: usize,
}

impl<R: std::io::Read> std::io::Read for Pieces<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.most);
        self.inner.read(&mut buf[..n])
    }
}

/// Where `httparse::parse_chunk_size` and RFC 9112 part, each pinned:
/// it reads these lines, which are none of §7.1's, and we refuse them.
#[test]
fn pinned_chunk_lines_httparse_reads() {
    for (line, size, rule) in [
        // `chunk-size = 1*HEXDIG`: no digit, which it reads as 0.
        (&b"\r\n"[..], 0, "§7.1 a size of one digit at least"),
        (b";a\r\n", 0, "§7.1 a size of one digit at least"),
        // BWS stands before a `;` alone, and an extension has a name.
        (b"5 \r\n", 5, "§7.1.1 spaces with no extension"),
        (b"5;\r\n", 5, "§7.1.1 an extension with no name"),
        // An extension is tokens and quoted strings; it reads any byte.
        (b"5;a=b c\r\n", 5, "§7.1.1 a value of two tokens"),
        (b"5;\x01\r\n", 5, "§7.1.1 a control in an extension"),
        (b"5;a\nb\r\n", 5, "§7.1.1 a newline in an extension"),
    ] {
        assert_eq!(their_size(line), Some((line.len(), size)), "{rule}");
        assert!(!rfc_line(line), "{rule}");
        assert!(Chunked::new().read(&[line, b"\r\n"].concat()).is_err(), "{rule}");
    }
}

#[test]
fn transfer_encoding_quoted_params_and_chunked_trailer_offset() {
    use parso_http::{BodyKind, Piece, Prefix};

    // Quoted parameter containing comma and escaped quote on a non-chunked coding.
    let head = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: ext; p=\"a, \\\"b\\\"\", chunked\r\n\r\n";
    let Prefix::Value(req, _) = parso_http::request(head).unwrap() else {
        panic!("expected complete request head");
    };
    assert_eq!(req.body_kind().unwrap(), BodyKind::Chunked);

    // Unclosed quote in transfer-encoding must be rejected.
    let bad_quote = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: ext; p=\"oops, chunked\r\n\r\n";
    let Prefix::Value(req, _) = parso_http::request(bad_quote).unwrap() else {
        panic!("expected complete request head");
    };
    assert!(req.body_kind().is_err());

    // Parameters on `chunked` are refused.
    let bad_param = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked; q=1\r\n\r\n";
    let Prefix::Value(req, _) = parso_http::request(bad_param).unwrap() else {
        panic!("expected complete request head");
    };
    assert!(req.body_kind().is_err());

    // Bounded chunked decoder reads chunk, data, and trailer end.
    let mut chunked = Chunked::new();
    let msg = b"3\r\nabc\r\n0\r\nX-End: 1\r\n\r\n";
    let Prefix::Value(Piece::Chunk { size: 3, .. }, used1) = chunked.read(msg).unwrap() else {
        panic!("expected chunk header");
    };
    let rest = &msg[used1..];
    let Prefix::Value(Piece::Data(b"abc"), used2) = chunked.read(rest).unwrap() else {
        panic!("expected chunk data");
    };
    let rest = &rest[used2..];
    let Prefix::Value(Piece::End { trailers, .. }, used3) = chunked.read(rest).unwrap() else {
        panic!("expected trailer end");
    };
    assert_eq!(trailers.len(), 1);
    assert_eq!(used1 + used2 + used3, msg.len());
    assert!(chunked.is_done());
}

#[test]
fn regression_head_ends_transfer_params_and_trailer_lines() {
    use parso_http::{Ends, Prefix};

    // Leading `" \n"` must NOT be silently skipped as an empty line.
    let mut ends = parso_http::ends();
    let res = ends.walk(b" \nGET / HTTP/1.1\r\nHost: a\r\n\r\n").unwrap();
    assert!(matches!(res, Prefix::Value((), 2)), "expected HeadEnds to stop at ` \\n`, got {res:?}");

    // Invalid transfer parameters (missing `=`, empty key) must be rejected.
    for hdr in [
        &b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: ext; bad, chunked\r\n\r\n"[..],
        b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: ext; =v, chunked\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: ext; a=\"x\"y, chunked\r\n\r\n",
    ] {
        let Prefix::Value(req, _) = parso_http::request(hdr).unwrap() else { panic!("expected head") };
        assert!(req.body_kind().is_err(), "expected error for {:?}", String::from_utf8_lossy(hdr));
    }

    // Chunked trailer line limit is enforced before the terminating `\n\r\n`.
    let mut limits = parso_http::ChunkLimits::DEFAULT;
    limits.trailers.headers = 1;
    let mut chunked = Chunked::with_limits(limits);
    let Prefix::Value(parso_http::Piece::Chunk { size: 1, .. }, used1) = chunked.read(b"1\r\na\r\n").unwrap() else {
        panic!("expected chunk");
    };
    let _ = used1;
    let Prefix::Value(parso_http::Piece::Data(b"a"), _) = chunked.read(b"a\r\n").unwrap() else {
        panic!("expected data");
    };
    let err = chunked.read(b"\r\n0\r\nX-1: a\r\nX-2: b\r\n").unwrap_err();
    assert!(err.to_string().contains("trailer"), "{err}");
}
