//! A head read by each profile's grammar: one reading, written once and
//! spelled out for each grammar by `profile!`, its few differences
//! constants the compiler takes out of the others' code.

use crate::{Error, Header, HeadLimits, Headers, Prefix, Request, Response, Result, Status};

/// What the headers say of the body's length so far: a head whose
/// headers would say it two ways is refused, as RFC 9112 §6.3 has a
/// recipient do, the two ways being how one message is smuggled past
/// another reader as two.
#[derive(Default)]
pub(crate) struct Framing {
    length: Option<u64>,
    chunked: bool,
}

impl Framing {
    #[inline]
    pub(crate) fn see(&mut self, header: &Header<'_>, at: usize) -> Result<()> {
        match header.name.len() {
            14 if header.name.eq_ignore_ascii_case("content-length") => {
                // RFC 9112 §6.3 rule 5: one number, or a list of it;
                // 19 digits or fewer always fit a u64.
                let value = header.value;
                let parsed = if (1..=19).contains(&value.len()) && value.iter().all(u8::is_ascii_digit) {
                    value.iter().fold(0u64, |n, &d| n * 10 + u64::from(d - b'0'))
                } else {
                    crate::body::content_length(std::slice::from_ref(header))
                        .map_err(|e| e.with_span(at..at))?
                        .expect("Content-Length header")
                };
                if self.length.is_some_and(|length| length != parsed) {
                    return Err(Error::duplicate(at, "header", "Content-Length"));
                }
                self.length = Some(parsed);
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

/// A head read whole is held to `head`; one cut, to `head` and the line
/// it is cut in to `line`: what is there already passes them, so no
/// more bytes would mend it.
pub(crate) fn bounded<T>(read: Prefix<T>, input: &[u8], limits: &HeadLimits) -> Result<Prefix<T>> {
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

/// Where a head ends, its bytes scanned once as they come: an empty
/// line after the first, or a line of spaces right after it (a
/// lenient head of no header). Past a limit, or at a line of spaces
/// before the first, the head is said to end, for the read to say why.
struct HeadEnds {
    limits: HeadLimits,
    /// The bytes scanned, where the line being scanned begins, and the
    /// lines so far that are no fold.
    scanned: usize,
    line_start: usize,
    lines: usize,
}

impl crate::Ends for HeadEnds {
    fn walk(&mut self, bytes: &[u8]) -> Result<Prefix<()>> {
        while let Some(at) = bytes[self.scanned..].iter().position(|&b| b == b'\n') {
            let (start, end) = (self.line_start, self.scanned + at + 1);
            (self.scanned, self.line_start) = (end, end);
            let line = &bytes[start..end];
            let spaces = line.iter().all(|b| b" \t\r\n".contains(b));
            match (self.lines, spaces) {
                (0, true) if matches!(line, b"\r\n" | b"\n") => continue,
                (_, true) if matches!(line, b"\r\n" | b"\n") || self.lines < 2 => return Ok(Prefix::Value((), end)),
                _ if line.len() > self.limits.line => return Ok(Prefix::Value((), end)),
                _ => self.lines += usize::from(self.lines == 0 || !matches!(line[0], b' ' | b'\t')),
            }
            if self.lines > self.limits.headers.saturating_add(1) {
                return Ok(Prefix::Value((), end));
            }
        }
        self.scanned = bytes.len();
        match bytes.len() > self.limits.head || bytes.len() - self.line_start > self.limits.line {
            true => Ok(Prefix::Value((), bytes.len())),
            false => Ok(Prefix::Needed(bytes.len() + 1)),
        }
    }

    fn clear(&mut self) {
        (self.scanned, self.line_start, self.lines) = (0, 0, 0);
    }
}

/// What says where a head ends as its bytes come, under `limits`, for
/// [`Buffered::with_ends`](crate::Buffered::with_ends): a head is then
/// read once, when it is whole or past a limit, however slowly its
/// bytes come; a [`Parser`](crate::Parser)'s, of its limits.
pub fn ends_with(limits: HeadLimits) -> impl crate::Ends + Send {
    HeadEnds { limits, scanned: 0, line_start: 0, lines: 0 }
}

/// [`ends_with`] under [`HeadLimits::DEFAULT`], [`request`](crate::request)'s
/// and [`response`](crate::response)'s.
pub fn ends() -> impl crate::Ends + Send {
    ends_with(HeadLimits::DEFAULT)
}

/// A line read whole, held to `line`.
#[inline]
pub(crate) fn line_within(start: usize, len: usize, limits: &HeadLimits) -> Result<()> {
    match len > limits.line {
        true => Err(Error::limit(start, "bytes in a line", limits.line)),
        false => Ok(()),
    }
}

/// A line's token with its newline left off.
#[inline]
pub(crate) fn line(token: &[u8]) -> &[u8] {
    let token = &token[..token.len() - 1];
    token.strip_suffix(b"\r").unwrap_or(token)
}

/// Bytes the lexer took as ASCII or as UTF-8, as text.
#[inline]
pub(crate) fn ascii(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("the lexer takes UTF-8 here")
}

/// A status's three digits.
#[inline]
fn status(digits: &[u8]) -> Status {
    Status::from_digits([digits[0], digits[1], digits[2]])
}

/// A header's line, its newline left off, as the strict and the
/// compatible grammars have it: a name, a colon, the value.
#[inline]
fn plain_header(text: &[u8]) -> Header<'_> {
    let colon = text.iter().position(|&b| b == b':').expect("a header has a colon");
    Header { name: ascii(&text[..colon]), value: text[colon + 1..].trim_ascii() }
}

/// A header as the lenient grammar has it, `at` its first byte: spaces
/// between the name and the colon, and before the name where it is the
/// first header, which the reader takes off. A request's spaced before
/// its colon is refused, RFC 9112 §5.1 being a MUST of a server and
/// `httparse` refusing it in a request under any flag. The value's
/// start, for a fold to go on from, with the header.
#[inline]
fn lenient_header(text: &[u8], at: usize, request: bool) -> Result<(Header<'_>, usize)> {
    let lead = text.len() - text.trim_ascii_start().len();
    let name = text[lead..].iter().position(|&b| !is_tchar(b)).unwrap_or(text.len() - lead) + lead;
    let colon = name + text[name..].iter().position(|&b| b != b' ' && b != b'\t').unwrap_or(text.len() - name);
    // A header's token has this shape; a line of spaces before its name
    // is a fold's token, which may be anything.
    if name == lead || text.get(colon) != Some(&b':') {
        return Err(Error::syntax(at + colon, "a header after the spaces", "no header"));
    }
    if request && colon > name {
        return Err(Error::syntax(at + name, "a header's name right before its colon in a request", "a space"));
    }
    Ok((Header { name: ascii(&text[lead..name]), value: text[colon + 1..].trim_ascii() }, colon + 1))
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

macro_rules! profile {
    ($grammar:ident, lenient = $lenient:literal $(, fold = $fold:ident)?) => {
        pub(crate) mod $grammar {
            use super::*;
            use crate::grammar::$grammar::grammar::Prod;
            use crate::grammar::$grammar::token::{K_Blank, K_Header $(, $fold)?};
            use crate::grammar::$grammar::Reader;

            pub(crate) fn request<'i>(input: &'i [u8], limits: &HeadLimits) -> Result<Prefix<Request<'i>>> {
                let mut cur = Reader::new(input);
                let read = read_request(&mut cur, input, limits);
                bounded(Prefix::of_read(read, cur.ran_out(), input.len())?, input, limits)
            }

            pub(crate) fn response<'i>(input: &'i [u8], limits: &HeadLimits) -> Result<Prefix<Response<'i>>> {
                let mut cur = Reader::new(input);
                let read = read_response(&mut cur, input, limits);
                bounded(Prefix::of_read(read, cur.ran_out(), input.len())?, input, limits)
            }

            fn read_request<'i>(cur: &mut Reader<'i>, input: &'i [u8], limits: &HeadLimits) -> Result<(Request<'i>, usize)> {
                let line = first_line(cur, Prod::request, "a request line", limits)?;
                // `METHOD target HTTP/1.x`: the method to the first
                // space, the version the last eight bytes, and spaces
                // more than one between them where the grammar lets them.
                let space = line.iter().position(|&b| b == b' ').expect("a request line has a space");
                let target = &line[space + 1..line.len() - 9];
                let target = if $lenient { target.trim_ascii() } else { target };
                let (method, target) = (ascii(&line[..space]), ascii(target));
                let minor = line[line.len() - 1] - b'0';
                let (headers, took) = headers(cur, input, limits, true)?;
                Ok((Request { method, target, minor, headers: Headers(headers) }, took))
            }

            fn read_response<'i>(cur: &mut Reader<'i>, input: &'i [u8], limits: &HeadLimits) -> Result<(Response<'i>, usize)> {
                let line = first_line(cur, Prod::response, "a status line", limits)?;
                // `HTTP/1.x ddd` and then nothing, or a space and the
                // reason; more spaces where the grammar lets them, which
                // go before the reason as `httparse` has it.
                let minor = line[7] - b'0';
                let (status, reason) = if $lenient {
                    let rest = line[8..].trim_ascii_start();
                    let reason = rest[3..].strip_prefix(b" ").map_or(&b""[..], |reason| {
                        let spaces = reason.iter().take_while(|&&b| b == b' ').count();
                        &reason[spaces..]
                    });
                    (super::status(&rest[..3]), reason)
                } else {
                    (super::status(&line[9..12]), line.get(13..).unwrap_or_default())
                };
                let (headers, took) = headers(cur, input, limits, false)?;
                Ok((Response { minor, status, reason, headers: Headers(headers) }, took))
            }

            /// The head's first line with its newline left off, past the
            /// empty lines before it.
            fn first_line<'i>(cur: &mut Reader<'i>, wanted: Prod, what: &str, limits: &HeadLimits) -> Result<&'i [u8]> {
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

            /// The headers and the empty line after them: the headers,
            /// and where the head ends.
            #[allow(unused_variables, unused_mut, unused_assignments)]
            fn headers<'i>(cur: &mut Reader<'i>, input: &'i [u8], limits: &HeadLimits, request: bool) -> Result<(Vec<Header<'i>>, usize)> {
                let mut headers = Vec::new();
                let mut framing = Framing::default();
                // Where the last header's value begins and the header
                // itself, where folds may go on with it: it is seen by
                // `framing` once the token after it is no fold.
                let (mut value_from, mut last_at) = (0, 0);
                loop {
                    let Some(token) = cur.peek() else { return Err(cur.refused("a header or an empty line")) };
                    $(
                        if token.kind == $fold {
                            line_within(token.start(), token.len(), limits)?;
                            let text = line(cur.text(token));
                            let end = token.start() + token.len();
                            match headers.last_mut() {
                                // Right after the first line: a line of
                                // spaces ends a head of no header, and
                                // another is the first header.
                                None if text.trim_ascii().is_empty() => return Ok((headers, end)),
                                None => {
                                    if headers.len() == limits.headers {
                                        return Err(Error::limit(token.start(), "headers", limits.headers));
                                    }
                                    let (header, from) = lenient_header(text, token.start(), request)?;
                                    (value_from, last_at) = (token.start() + from, token.start());
                                    headers.push(header);
                                }
                                Some(_) if request => {
                                    return Err(Error::syntax(token.start(), "a request's header on one line", "a line folded onto it"));
                                }
                                // A folded header is one line: held to the
                                // line's limit as a whole.
                                Some(last) => {
                                    line_within(last_at, end - last_at, limits)?;
                                    last.value = input[value_from..end].trim_ascii();
                                }
                            }
                            cur.bump();
                            continue;
                        }
                    )?
                    if $lenient && let Some(last) = headers.last() {
                        framing.see(last, last_at)?;
                    }
                    if token.kind != K_Header {
                        // The empty line is not taken: what is after it
                        // is a body, and no token of this grammar.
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
                    if $lenient {
                        let (header, from) = lenient_header(text, token.start(), request)?;
                        (value_from, last_at) = (token.start() + from, token.start());
                        headers.push(header);
                    } else {
                        let header = plain_header(text);
                        framing.see(&header, token.start())?;
                        headers.push(header);
                    }
                    cur.bump();
                }
            }
        }
    };
}

profile!(strict, lenient = false);
profile!(compatible, lenient = false);
profile!(lenient, lenient = true, fold = K_Fold);
