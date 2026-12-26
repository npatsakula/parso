//! HTTP/1 heads on parso: a request's or a response's first line and
//! its headers, read off the front of a buffer.
//!
//! ```
//! let bytes = b"GET /index.html HTTP/1.1\r\nHost: example.com\r\n\r\nbody";
//! let (request, took) = parso_http::request(bytes).unwrap().value().expect("a whole head");
//! assert_eq!((request.method, request.target, request.minor), ("GET", "/index.html", 1));
//! assert_eq!(request.header("host"), Some(&b"example.com"[..]));
//! assert_eq!(&bytes[took..], b"body");
//!
//! // A head that is not all there yet is no error.
//! assert_eq!(parso_http::request(&bytes[..30]).unwrap(), parso_http::Prefix::Needed(31));
//! ```
//!
//! A read gives the head and how many bytes it took, the body being
//! what follows; [`Prefix::Needed`] where the bytes end before the head
//! does, to be asked again when more have come ([`Buffered`]); an error
//! where the bytes that are there are no head, said at the byte that
//! can be in no line of one, or at the end of a line that is not the
//! one due. Nothing is kept between two reads and nothing is copied: a
//! head's parts are slices of the input.
//!
//! The tokens and the rule are in `grammar.rs`, a line a token; held to
//! `httparse`, whose language this is. A head whose headers say the
//! body's length two ways, two `Content-Length`s of other values or one
//! beside a `Transfer-Encoding`, is refused, where `httparse` reads it.
//! Not here: a body, its length or its chunks; a header's value read as
//! anything but bytes; a line folded onto the next, which `httparse`
//! refuses too unless asked.

#![forbid(unsafe_code)]

mod error;
pub mod grammar;

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_core::stream::{Buffered, Prefix};

use grammar::http::grammar::Prod;
use grammar::http::token::{K_Blank, K_Header};
use grammar::http::Reader;

/// A header: its name, and its value with the spaces around it left
/// off. A value is bytes, the format asking no encoding of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header<'i> {
    pub name: &'i str,
    pub value: &'i [u8],
}

/// A request's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request<'i> {
    pub method: &'i str,
    pub target: &'i str,
    /// The version's second number: `HTTP/1.1` is 1.
    pub minor: u8,
    pub headers: Vec<Header<'i>>,
}

/// A response's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response<'i> {
    /// The version's second number: `HTTP/1.1` is 1.
    pub minor: u8,
    pub status: u16,
    /// What follows the status on its line, empty where nothing does.
    pub reason: &'i [u8],
    pub headers: Vec<Header<'i>>,
}

impl<'i> Request<'i> {
    /// The first header of this name, in any case of letters.
    pub fn header(&self, name: &str) -> Option<&'i [u8]> {
        headers_named(&self.headers, name).next()
    }

    /// Every header of this name, in any case of letters, in their
    /// order: a field said on several lines, as `Set-Cookie` is or a
    /// list split over lines.
    pub fn headers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'i [u8]> + 'a {
        headers_named(&self.headers, name)
    }
}

impl<'i> Response<'i> {
    /// The first header of this name, in any case of letters.
    pub fn header(&self, name: &str) -> Option<&'i [u8]> {
        headers_named(&self.headers, name).next()
    }

    /// Every header of this name, in any case of letters, in their
    /// order, as [`Request::headers`].
    pub fn headers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'i [u8]> + 'a {
        headers_named(&self.headers, name)
    }
}

fn headers_named<'a, 'i>(headers: &'a [Header<'i>], name: &'a str) -> impl Iterator<Item = &'i [u8]> + 'a {
    headers.iter().filter(move |h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value)
}

/// What the headers say of the body's length so far: a head whose
/// headers would say it two ways is refused, as RFC 9112 §6.3 has a
/// recipient do, the two ways being how one message is smuggled past
/// another reader as two.
#[derive(Default)]
struct Framing<'i> {
    length: Option<&'i [u8]>,
    chunked: bool,
}

impl<'i> Framing<'i> {
    #[inline]
    fn see(&mut self, header: &Header<'i>, at: usize) -> Result<()> {
        match header.name.len() {
            14 if header.name.eq_ignore_ascii_case("content-length") => {
                if self.length.is_some_and(|length| length != header.value) {
                    return Err(Error::duplicate(at, "header", "Content-Length"));
                }
                self.length = Some(header.value);
            }
            17 if header.name.eq_ignore_ascii_case("transfer-encoding") => self.chunked = true,
            _ => return Ok(()),
        }
        if self.chunked && self.length.is_some() {
            return Err(Error::syntax(at, "the body's length said once", "Content-Length and Transfer-Encoding both"));
        }
        Ok(())
    }
}

/// What a head is refused past, each once it is over: a head whose
/// bytes, a line's bytes or the headers' number pass a limit is an
/// [`ErrorKind::Limit`], said where the line or the head begins, as soon
/// as the bytes that are there pass it, cut or whole. A source that
/// sends a head with no end is refused at `head` bytes and not waited
/// on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most headers.
    pub headers: usize,
    /// The most bytes of a head, the empty line that ends it with them.
    pub head: usize,
    /// The most bytes of a line, its newline with them.
    pub line: usize,
}

/// What [`request`] and [`response`] read under: 100 headers, a head of
/// 64 KiB, a line of 8 KiB.
pub const LIMITS: Limits = Limits { headers: 100, head: 64 << 10, line: 8 << 10 };

impl Default for Limits {
    fn default() -> Limits {
        LIMITS
    }
}

/// Reads a request's head off the front of `input`: the head and how
/// many bytes it took, or [`Prefix::Needed`] where the input ends before
/// the head does, a head saying no length of its own. Under [`LIMITS`].
pub fn request(input: &[u8]) -> Result<Prefix<Request<'_>>> {
    request_with(input, LIMITS)
}

/// [`request`] under `limits`.
pub fn request_with(input: &[u8], limits: Limits) -> Result<Prefix<Request<'_>>> {
    let mut cur = Reader::new(input);
    let read = read_request(&mut cur, &limits);
    bounded(Prefix::of_read(read, cur.ran_out(), input.len())?, input, &limits)
}

/// Reads a response's head off the front of `input`: the head and how
/// many bytes it took, or [`Prefix::Needed`] where the input ends before
/// the head does. Under [`LIMITS`].
pub fn response(input: &[u8]) -> Result<Prefix<Response<'_>>> {
    response_with(input, LIMITS)
}

/// [`response`] under `limits`.
pub fn response_with(input: &[u8], limits: Limits) -> Result<Prefix<Response<'_>>> {
    let mut cur = Reader::new(input);
    let read = read_response(&mut cur, &limits);
    bounded(Prefix::of_read(read, cur.ran_out(), input.len())?, input, &limits)
}

/// A head read whole is held to `head`; one cut, to `head` and the line
/// it is cut in to `line`: what is there already passes them, so no
/// more bytes would mend it.
fn bounded<T>(read: Prefix<T>, input: &[u8], limits: &Limits) -> Result<Prefix<T>> {
    match read {
        Prefix::Value(_, took) if took > limits.head => Err(Error::limit(0, "bytes in a head", limits.head)),
        Prefix::Needed(_) if input.len() > limits.head => Err(Error::limit(0, "bytes in a head", limits.head)),
        Prefix::Needed(n) => {
            let start = input.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
            match input.len() - start > limits.line {
                true => Err(Error::limit(start, "bytes in a line", limits.line)),
                false => Ok(Prefix::Needed(n)),
            }
        }
        read => Ok(read),
    }
}

/// A line read whole, held to `line`.
fn line_within(start: usize, len: usize, limits: &Limits) -> Result<()> {
    match len > limits.line {
        true => Err(Error::limit(start, "bytes in a line", limits.line)),
        false => Ok(()),
    }
}

fn read_request<'i>(cur: &mut Reader<'i, Error>, limits: &Limits) -> Result<(Request<'i>, usize)> {
    let line = first_line(cur, Prod::request, "a request line", limits)?;
    // `METHOD target HTTP/1.x`: the method to the first space, the
    // version the last eight bytes.
    let space = line.iter().position(|&b| b == b' ').expect("a request line has a space");
    let (method, target) = (ascii(&line[..space]), ascii(&line[space + 1..line.len() - 9]));
    let minor = line[line.len() - 1] - b'0';
    let (headers, took) = headers(cur, limits)?;
    Ok((Request { method, target, minor, headers }, took))
}

fn read_response<'i>(cur: &mut Reader<'i, Error>, limits: &Limits) -> Result<(Response<'i>, usize)> {
    let line = first_line(cur, Prod::response, "a status line", limits)?;
    // `HTTP/1.x ddd` and then nothing, or a space and the reason.
    let minor = line[7] - b'0';
    let status = line[9..12].iter().fold(0, |n, &d| n * 10 + (d - b'0') as u16);
    let reason = line.get(13..).unwrap_or_default();
    let (headers, took) = headers(cur, limits)?;
    Ok((Response { minor, status, reason, headers }, took))
}

/// The head's first line with its newline left off, past the empty
/// lines before it.
fn first_line<'i>(cur: &mut Reader<'i, Error>, wanted: Prod, what: &str, limits: &Limits) -> Result<&'i [u8]> {
    while cur.peek().is_some_and(|token| token.kind == K_Blank) {
        cur.bump();
    }
    if cur.peek_line().is_some_and(|line| line != wanted) {
        return Err(cur.refused(what));
    }
    let (_, token) = cur.next_line(what)?;
    line_within(token.start(), token.len(), limits)?;
    Ok(line(cur.text(token)))
}

/// The headers and the empty line after them: the headers, and where
/// the head ends.
fn headers<'i>(cur: &mut Reader<'i, Error>, limits: &Limits) -> Result<(Vec<Header<'i>>, usize)> {
    let mut headers = Vec::new();
    let mut framing = Framing::default();
    loop {
        let Some(token) = cur.peek() else { return Err(cur.refused("a header or an empty line")) };
        if token.kind != K_Header {
            // The empty line is not taken: what is after it is a body,
            // and no token of this grammar.
            if token.kind != K_Blank {
                return Err(cur.unexpected(token, "a header or an empty line"));
            }
            return Ok((headers, token.start() + token.len()));
        }
        if headers.len() == limits.headers {
            return Err(Error::limit(token.start(), "headers", limits.headers));
        }
        line_within(token.start(), token.len(), limits)?;
        let text = line(cur.text(token));
        let colon = text.iter().position(|&b| b == b':').expect("a header has a colon");
        let header = Header { name: ascii(&text[..colon]), value: text[colon + 1..].trim_ascii() };
        framing.see(&header, token.start())?;
        headers.push(header);
        cur.bump();
    }
}

/// A line's token with its newline left off.
fn line(token: &[u8]) -> &[u8] {
    let token = &token[..token.len() - 1];
    token.strip_suffix(b"\r").unwrap_or(token)
}

/// Bytes the lexer took as ASCII or as UTF-8, as text.
fn ascii(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("the lexer takes UTF-8 here")
}
