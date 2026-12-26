//! A chunked body, RFC 9112 §7.1, read a piece at a time off the front
//! of a buffer.

use crate::grammar::chunked::token::{K_Blank, K_ChunkLine, K_Header};
use crate::grammar::chunked::Reader;
use crate::head::{ascii, line, line_within};
use crate::{Error, Header, HeadLimits, Prefix, Result};

/// What a chunked body is refused past.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkLimits {
    /// The most bytes of a chunk's line, its size, its extensions and
    /// its newline.
    pub line: usize,
    /// The most bytes of data, all chunks together.
    pub body: u64,
    /// The trailer section's: its fields, its bytes and a line's.
    pub trailers: HeadLimits,
}

impl ChunkLimits {
    /// What [`Chunked::new`] reads under: a chunk's line of 4 KiB, a body
    /// of any length, the trailers under [`HeadLimits::DEFAULT`].
    pub const DEFAULT: ChunkLimits = ChunkLimits { line: 4 << 10, body: u64::MAX, trailers: HeadLimits::DEFAULT };
}

impl Default for ChunkLimits {
    fn default() -> ChunkLimits {
        ChunkLimits::DEFAULT
    }
}

/// A piece of a chunked body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece<'i> {
    /// A chunk begins, of `size` bytes of data, more than none.
    Chunk { size: u64, extensions: Extensions<'i> },
    /// Bytes of a chunk's data: as many of them as the buffer had.
    Data(&'i [u8]),
    /// The last chunk and the trailer section after it: the body's end.
    End { extensions: Extensions<'i>, trailers: Vec<Header<'i>> },
}

/// A chunk's extensions, its line's bytes after the size: `;name` and
/// `;name=value` with spaces around the `;` and the `=` (RFC 9112
/// §7.1.1). A value is a token or a quoted string, given as written,
/// a quoted one without its quotes and its escapes as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Extensions<'i>(&'i [u8]);

impl<'i> Extensions<'i> {
    /// As written, empty where there are none.
    pub fn as_bytes(&self) -> &'i [u8] {
        self.0
    }

    /// Each name and its value where it has one.
    pub fn iter(&self) -> impl Iterator<Item = (&'i str, Option<&'i [u8]>)> + 'i {
        let mut rest = self.0;
        std::iter::from_fn(move || {
            let skip = |s: &'i [u8]| s.trim_ascii_start();
            rest = skip(rest).strip_prefix(b";")?;
            rest = skip(rest);
            let name_end = rest.iter().position(|&b| !is_tchar(b)).unwrap_or(rest.len());
            let name = ascii(&rest[..name_end]);
            rest = &rest[name_end..];
            let Some(after) = skip(rest).strip_prefix(b"=") else { return Some((name, None)) };
            rest = skip(after);
            let value = if rest.first() == Some(&b'"') {
                // The grammar has the string closed: the first quote
                // after an even run of escapes.
                let (mut at, mut escaped) = (1, false);
                while escaped || rest[at] != b'"' {
                    escaped = !escaped && rest[at] == b'\\';
                    at += 1;
                }
                let value = &rest[1..at];
                rest = &rest[at + 1..];
                value
            } else {
                let end = rest.iter().position(|&b| !is_tchar(b)).unwrap_or(rest.len());
                let value = &rest[..end];
                rest = &rest[end..];
                value
            };
            Some((name, Some(value)))
        })
    }
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// A chunk's line is next, the end of a chunk's data before it
    /// where one was read.
    Line { after_data: bool },
    /// So many bytes of a chunk's data are still to come.
    Data { left: u64 },
    Done,
}

/// A chunked body read a piece at a time: each [`Chunked::read`] takes
/// what it can off the front of a buffer, and says how many bytes it
/// took or how many it needs. It keeps where in the body it is and
/// nothing of the bytes, so the buffer may move between two reads: what
/// a read took is dropped, and the rest is handed to the next.
///
/// A chunk's line and the trailer section are waited for whole, held to
/// [`ChunkLimits`]; a chunk's data is handed out as it comes, as much as
/// there is, so a chunk need not fit in the buffer. An error's bytes are
/// counted from the front of the buffer the read was given.
///
/// Its lines are RFC 9112 §7.1's: a size of hex digits (sixteen at
/// most), extensions of tokens and quoted strings, `\r\n` after each;
/// trailer fields as a strict head's headers.
#[derive(Clone, Debug)]
pub struct Chunked {
    state: State,
    limits: ChunkLimits,
    /// The data's bytes so far.
    seen: u64,
    /// In the trailer section, the bytes from which to look on for its
    /// empty line, those before having none: what came is not lexed
    /// again until it has. 0 before the last chunk.
    scanned: usize,
    /// Where the trailer section began within the current buffer (`0`
    /// before the last chunk).
    trailer_start: usize,
    /// Number of `\n` bytes seen in the trailer section so far, and the
    /// index within `input` up to which they have been counted.
    trailer_lines: usize,
    trailer_checked: usize,
}

impl Default for Chunked {
    fn default() -> Chunked {
        Chunked::new()
    }
}

impl Chunked {
    /// At a body's first byte, under [`ChunkLimits::DEFAULT`].
    pub fn new() -> Chunked {
        Chunked::with_limits(ChunkLimits::DEFAULT)
    }

    /// At a body's first byte, under `limits`.
    pub fn with_limits(limits: ChunkLimits) -> Chunked {
        Chunked { state: State::Line { after_data: false }, limits, seen: 0, scanned: 0, trailer_start: 0, trailer_lines: 0, trailer_checked: 0 }
    }

    /// Whether the body's end was read: [`Piece::End`] was given.
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// The bytes of data read so far.
    pub fn data_len(&self) -> u64 {
        self.seen
    }

    /// The next piece off the front of `input` and how many bytes it
    /// took, or [`Prefix::Needed`] where `input` ends before it does.
    /// Where it is past the body's end, an error.
    pub fn read<'i>(&mut self, input: &'i [u8]) -> Result<Prefix<Piece<'i>>> {
        match self.state {
            State::Data { left } => {
                if input.is_empty() {
                    return Ok(Prefix::Needed(1));
                }
                let n = left.min(input.len() as u64);
                self.state = match left - n {
                    0 => State::Line { after_data: true },
                    left => State::Data { left },
                };
                Ok(Prefix::Value(Piece::Data(&input[..n as usize]), n as usize))
            }
            State::Line { after_data } => {
                // `\n\r\n`: the line before the empty one with it.
                if self.scanned > 0
                    && let Some(rest) = input.get(self.scanned - 1..)
                    && !rest.windows(3).any(|w| w == b"\n\r\n")
                {
                    if self.trailer_start > 0 {
                        let from = self.trailer_checked.max(self.trailer_start).min(input.len());
                        self.trailer_lines += input[from..].iter().filter(|&&b| b == b'\n').count();
                        self.trailer_checked = input.len();
                    }
                    self.scanned = self.scanned.max(input.len() - 2);
                    return self.bounded(input, input.len() + 1);
                }
                let mut cur = Reader::new(input);
                let read = self.line(&mut cur, after_data);
                let read = Prefix::of_read(read, cur.ran_out(), input.len())?;
                match read {
                    Prefix::Value((piece, state), took) => {
                        (self.state, self.scanned, self.trailer_start, self.trailer_lines, self.trailer_checked) = (state, 0, 0, 0, 0);
                        if let Piece::Chunk { size, .. } = piece {
                            self.seen += size;
                        }
                        Ok(Prefix::Value(piece, took))
                    }
                    Prefix::Needed(n) => self.bounded(input, n),
                }
            }
            State::Done => Err(Error::custom("read past a chunked body's end")),
        }
    }

    /// A chunk's line, the end of the data before it where `after_data`,
    /// and the trailer section after the last: the piece, the state after
    /// it, and the bytes it took.
    fn line<'i>(&mut self, cur: &mut Reader<'i>, after_data: bool) -> Result<((Piece<'i>, State), usize)> {
        if after_data {
            cur.expect(K_Blank, "the end of a chunk's data")?;
        }
        let token = cur.expect(K_ChunkLine, "a chunk's size")?;
        if token.len() > self.limits.line {
            return Err(Error::limit(token.start(), "bytes in a chunk's line", self.limits.line));
        }
        let text = line(cur.text(token));
        let digits = text.iter().position(|b| !b.is_ascii_hexdigit()).unwrap_or(text.len());
        if digits > 16 {
            return Err(Error::range(token.start(), ascii(&text[..digits]), "a chunk's size of 16 hex digits at most"));
        }
        let size = text[..digits].iter().fold(0u64, |n, &d| n << 4 | (d as char).to_digit(16).expect("a hex digit") as u64);
        let extensions = Extensions(&text[digits..]);
        if size > 0 {
            if self.limits.body - self.seen < size {
                return Err(Error::limit(token.start(), "bytes in a chunked body", self.limits.body.min(usize::MAX as u64) as usize));
            }
            return Ok(((Piece::Chunk { size, extensions }, State::Data { left: size }), token.start() + token.len()));
        }
        // The last chunk, and the trailer section to its empty line.
        let start = token.start() + token.len();
        self.scanned = start;
        self.trailer_start = start;
        self.trailer_lines = 0;
        self.trailer_checked = start;
        let limits = &self.limits.trailers;
        let mut trailers = Vec::new();
        loop {
            let Some(token) = cur.peek() else { return Err(cur.refused("a trailer field or an empty line")) };
            if token.start() + token.len() - start > limits.head {
                return Err(Error::limit(start, "bytes in a trailer section", limits.head));
            }
            if token.kind == K_Blank {
                return Ok(((Piece::End { extensions, trailers }, State::Done), token.start() + token.len()));
            }
            if token.kind != K_Header {
                return Err(cur.unexpected(token, "a trailer field or an empty line"));
            }
            if trailers.len() == limits.headers {
                return Err(Error::limit(token.start(), "trailer fields", limits.headers));
            }
            line_within(token.start(), token.len(), limits)?;
            let text = line(cur.text(token));
            let colon = text.iter().position(|&b| b == b':').expect("a field has a colon");
            trailers.push(Header { name: ascii(&text[..colon]), value: text[colon + 1..].trim_ascii() });
            cur.bump();
        }
    }

    /// A read cut short, held to the limits: a chunk's line, or the last
    /// one and its trailers, whose bytes there already pass them.
    fn bounded<T>(&self, input: &[u8], needed: usize) -> Result<Prefix<T>> {
        if self.trailer_start > 0 {
            let tail = &input[self.trailer_start.min(input.len())..];
            if tail.len() > self.limits.trailers.head {
                return Err(Error::limit(self.trailer_start, "bytes in a trailer section", self.limits.trailers.head));
            }
            if self.trailer_lines > self.limits.trailers.headers {
                return Err(Error::limit(self.trailer_start, "trailer fields", self.limits.trailers.headers));
            }
            let start = input.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
            if input.len() - start > self.limits.trailers.line {
                return Err(Error::limit(start, "bytes in a line", self.limits.trailers.line));
            }
            return Ok(Prefix::Needed(needed));
        }
        let start = input.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
        // A line that begins the input, or the data's end before it, is
        // a chunk's; any after it, a trailer field.
        let most = if start <= 2 { self.limits.line } else { self.limits.trailers.line };
        if input.len() - start > most {
            return Err(Error::limit(start, "bytes in a line", most));
        }
        if input.len() > self.limits.line.saturating_add(2).saturating_add(self.limits.trailers.head) {
            return Err(Error::limit(0, "bytes in a trailer section", self.limits.trailers.head));
        }
        Ok(Prefix::Needed(needed))
    }
}
