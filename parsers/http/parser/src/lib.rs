//! HTTP/1 on parso: a request's or a response's head read off the front
//! of a buffer, the length of the body after it, and a chunked body.
//!
//! ```
//! use parso_http::{BodyKind, Status};
//!
//! let bytes = b"GET /index.html HTTP/1.1\r\nHost: example.com\r\n\r\nbody";
//! let (request, took) = parso_http::request(bytes).unwrap().value().expect("a whole head");
//! assert_eq!((request.method, request.target, request.minor), ("GET", "/index.html", 1));
//! assert_eq!(request.headers.value("host"), Some(&b"example.com"[..]));
//! assert_eq!(request.body_kind().unwrap(), BodyKind::Empty);
//! assert_eq!(&bytes[took..], b"body");
//!
//! // A head that is not all there yet is no error.
//! assert_eq!(parso_http::request(&bytes[..30]).unwrap(), parso_http::Prefix::Needed(31));
//!
//! // A response, and what its body is to the request's method.
//! let bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n0\r\n\r\n";
//! let (response, took) = parso_http::response(bytes).unwrap().value().unwrap();
//! assert_eq!(response.status, Status::OK);
//! assert_eq!(response.body_kind("GET").unwrap(), BodyKind::Chunked);
//! assert_eq!(response.body_kind("HEAD").unwrap(), BodyKind::Empty);
//!
//! // The body, a piece at a time, as much as the buffer holds.
//! let mut body = parso_http::Chunked::new();
//! let (mut rest, mut data) = (&bytes[took..], Vec::new());
//! while let Some((piece, took)) = body.read(rest).unwrap().value() {
//!     if let parso_http::Piece::Data(bytes) = piece {
//!         data.extend_from_slice(bytes);
//!     }
//!     rest = &rest[took..];
//!     if body.is_done() {
//!         break;
//!     }
//! }
//! assert_eq!(data, b"hello");
//! ```
//!
//! A read gives the head and how many bytes it took, the body being
//! what follows; [`Prefix::Needed`] where the bytes end before the head
//! does, to be asked again when more have come ([`buffered`]); an error
//! where the bytes that are there are no head, said at the byte that
//! can be in no line of one, or at the end of a line that is not the
//! one due. Nothing is kept between two reads and nothing is copied: a
//! head's parts are slices of the input.
//!
//! # Profiles
//!
//! What a head may be is RFC 9112's unless asked otherwise ([`request`],
//! [`response`]); a [`Parser`] reads under a [`Profile`], each a grammar
//! of its own in `grammar.rs`, so that what the strict one refuses
//! costs its reading nothing:
//!
//! | | [`Profile::Strict`] | [`Profile::Compatible`] | [`Profile::Lenient`] |
//! |---|---|---|---|
//! | a line's end | `\r\n` (§2.2) | `\r\n` or `\n` | `\r\n` or `\n` |
//! | a target | visible ASCII (§3.2) | UTF-8 | UTF-8, not beginning `:` |
//! | a status's space before no reason | there (§4) | may be left out | may be left out |
//! | spaces between the first line's parts | one (§3, §4) | one | any |
//! | spaces before a header's colon | none (§5.1) | none | a response's |
//! | a header folded (obs-fold) | refused (§5.2) | refused | a response's |
//! | spaces before the first header's name | refused (§2.2) | refused | read |
//! | as `httparse` | no flag, and less | no flag | every `allow_*` flag |
//!
//! `Compatible` is what `httparse` reads by default; `Lenient`, what it
//! reads under `ParserConfig` with
//! `allow_spaces_after_header_name_in_responses`,
//! `allow_obsolete_multiline_headers_in_responses`,
//! `allow_multiple_spaces_in_request_line_delimiters`,
//! `allow_multiple_spaces_in_response_status_delimiters` and
//! `allow_space_before_first_header_name`, a target beginning with a
//! colon apart. Its `ignore_invalid_headers_*`, a line dropped where it
//! is no header, has no profile: a header passed over by one reader and
//! read by another is how a request is smuggled. A folded header's value
//! is its bytes as they are, folds with them, as `httparse` gives it.
//!
//! # Bodies
//!
//! A head whose headers say the body's length two ways, two
//! `Content-Length`s of other values or one beside a
//! `Transfer-Encoding`, or a `Content-Length` that is not one number,
//! is refused, where `httparse` reads it. What the
//! body is, [`Request::body_kind`] and [`Response::body_kind`] say by
//! RFC 9112 §6.3; a chunked one is read by [`Chunked`], whose lines are
//! RFC 9112 §7.1's under every profile.
//!
//! Not here: a header's value read as anything but bytes; a body
//! decoded past its framing (gzip and the like).

#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

mod body;
mod chunked;
pub mod grammar;
mod head;
mod status;

pub use body::BodyKind;
pub use chunked::{ChunkLimits, Chunked, Extensions, Piece};
pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use head::{ends, ends_with};
pub use parso_core::stream::{Buffered, Ends, Prefix};
pub use status::Status;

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
    pub headers: Headers<'i>,
}

/// A response's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response<'i> {
    /// The version's second number: `HTTP/1.1` is 1.
    pub minor: u8,
    pub status: Status,
    /// What follows the status on its line, empty where nothing does.
    pub reason: &'i [u8],
    pub headers: Headers<'i>,
}

/// A head's headers, in their order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers<'i>(pub Vec<Header<'i>>);

impl<'i> Headers<'i> {
    /// The first header of this name, in any case of letters.
    pub fn value(&self, name: &str) -> Option<&'i [u8]> {
        self.named(name).next()
    }

    /// Every header of this name, in any case of letters, in their
    /// order: a field said on several lines, as `Set-Cookie` is or a
    /// list split over lines.
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'i [u8]> + 'a {
        self.0.iter().filter(move |h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value)
    }
}

impl<'i> std::ops::Deref for Headers<'i> {
    type Target = [Header<'i>];
    fn deref(&self) -> &[Header<'i>] {
        &self.0
    }
}

/// Which language of heads a [`Parser`] reads: the table in the
/// [crate] documentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    /// RFC 9112, each MUST of a recipient that refuses: what [`request`]
    /// and [`response`] read.
    #[default]
    Strict,
    /// What `httparse` reads by default: a newline alone ends a line, a
    /// target may be UTF-8, a status's line may end at its digits.
    Compatible,
    /// `Compatible` and what `httparse` reads under every one of its
    /// `allow_*` flags.
    Lenient,
}

/// What a head is refused past, each once it is over: a head whose
/// bytes, a line's bytes or the headers' number pass a limit is an
/// [`ErrorKind::Limit`], said where the line or the head begins, as soon
/// as the bytes that are there pass it, cut or whole. A source that
/// sends a head with no end is refused at `head` bytes and not waited
/// on. A folded header is one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadLimits {
    /// The most headers.
    pub headers: usize,
    /// The most bytes of a head, the empty line that ends it with them.
    pub head: usize,
    /// The most bytes of a line, its newline with them.
    pub line: usize,
}

impl HeadLimits {
    /// What [`request`] and [`response`] read under: 100 headers, a head
    /// of 64 KiB, a line of 8 KiB.
    pub const DEFAULT: HeadLimits = HeadLimits { headers: 100, head: 64 << 10, line: 8 << 10 };
}

impl Default for HeadLimits {
    fn default() -> HeadLimits {
        HeadLimits::DEFAULT
    }
}

/// A reading of heads: a [`Profile`] and [`HeadLimits`].
///
/// ```
/// use parso_http::{Parser, Profile};
///
/// let bytes = b"HTTP/1.1 200 OK\nServer : x\n  y\n\n";
/// assert!(parso_http::response(bytes).is_err());
/// let lenient = Parser::new(Profile::Lenient);
/// let (head, _) = lenient.response(bytes).unwrap().value().unwrap();
/// assert_eq!((head.headers[0].name, head.headers[0].value), ("Server", &b"x\n  y"[..]));
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parser {
    pub profile: Profile,
    pub limits: HeadLimits,
}

impl Parser {
    /// Under `profile` and [`HeadLimits::DEFAULT`].
    pub const fn new(profile: Profile) -> Parser {
        Parser { profile, limits: HeadLimits::DEFAULT }
    }

    /// The same under `limits`.
    pub const fn with_limits(self, limits: HeadLimits) -> Parser {
        Parser { limits, ..self }
    }

    /// Reads a request's head off the front of `input`: the head and how
    /// many bytes it took, or [`Prefix::Needed`] where the input ends
    /// before the head does, a head saying no length of its own.
    pub fn request<'i>(&self, input: &'i [u8]) -> Result<Prefix<Request<'i>>> {
        match self.profile {
            Profile::Strict => head::strict::request(input, &self.limits),
            Profile::Compatible => head::compatible::request(input, &self.limits),
            Profile::Lenient => head::lenient::request(input, &self.limits),
        }
    }

    /// Reads a response's head off the front of `input`, as
    /// [`Parser::request`].
    pub fn response<'i>(&self, input: &'i [u8]) -> Result<Prefix<Response<'i>>> {
        match self.profile {
            Profile::Strict => head::strict::response(input, &self.limits),
            Profile::Compatible => head::compatible::response(input, &self.limits),
            Profile::Lenient => head::lenient::response(input, &self.limits),
        }
    }
}

/// `source`'s bytes kept until heads are read of them, each head's end
/// found by [`ends`] as they come: a head is read once, when it is
/// whole, and not again at each read of the source.
pub fn buffered<R>(source: R) -> Buffered<R> {
    Buffered::new(source).with_ends(ends())
}

/// Reads a request's head off the front of `input`, strictly, under
/// [`HeadLimits::DEFAULT`]: the head and how many bytes it took, or
/// [`Prefix::Needed`] where the input ends before the head does.
pub fn request(input: &[u8]) -> Result<Prefix<Request<'_>>> {
    head::strict::request(input, &HeadLimits::DEFAULT)
}

/// Reads a response's head off the front of `input`, strictly, under
/// [`HeadLimits::DEFAULT`]: the head and how many bytes it took, or
/// [`Prefix::Needed`] where the input ends before the head does.
pub fn response(input: &[u8]) -> Result<Prefix<Response<'_>>> {
    head::strict::response(input, &HeadLimits::DEFAULT)
}
