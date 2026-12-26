//! The event walk: a pull API of XML events over the document's tokens,
//! [`Events`] on the reader every format stands on
//! ([`parso_core::read`]), and the entity and attribute decoders only
//! the walk calls.

use std::borrow::Cow;
use std::ops::Range;

use parso_core::read::Batch;

use crate::grammar::xml::token as xmllex;
use crate::{Error, Found, Limits, Result};

/// The event walk over one document with the default nesting limit:
/// [`Xml::events`](crate::Xml::events) without a handle.
pub fn events(input: &str) -> Events<'_> {
    Events::new(input, Limits::DEFAULT.depth_u32())
}

/// The event walk through the grammar's semantics, the batch prototype
/// ([`grammar::events`](crate::grammar::events)) as a pull reader: the same
/// events and refusals as [`Events`], each made as the grammar's action for
/// it reduces, the session kept from one [`SemanticEvents::next_event`] to
/// the next. Held to `Events` by the differential tests and timed beside
/// it; whether it is the public walk is a question of speed, not of
/// reading. Construct through [`semantic_events`].
pub struct SemanticEvents<'a> {
    session: crate::grammar::events::Session<'a>,
}

/// The document's events through the grammar's semantics under the default
/// nesting limit; for the tests and benches that hold the two walks
/// together, not a reader's entry point.
pub fn semantic_events(input: &str) -> SemanticEvents<'_> {
    SemanticEvents::new(input, Limits::DEFAULT.depth_u32())
}

/// [`semantic_events`] under an explicit nesting limit, as
/// [`Xml::with_limits`](crate::Xml::with_limits).events` is to [`events`].
pub fn semantic_events_with(input: &str, max_depth: u32) -> SemanticEvents<'_> {
    SemanticEvents::new(input, max_depth)
}

/// [`semantic_events_with`], a step of the walk stopping after `budget`
/// committed events: one is a stop an event; the default is
/// [`COMMIT_BUDGET`]. The tests hold every budget to the walk, and the
/// benches measure them.
pub fn semantic_events_budgeted(input: &str, max_depth: u32, budget: u32) -> SemanticEvents<'_> {
    SemanticEvents { session: crate::grammar::events::Session::with_budget(input, max_depth, budget) }
}

/// The commits a step of [`semantic_events`] makes before it stops.
pub const COMMIT_BUDGET: u32 = crate::grammar::events::COMMIT_BUDGET;

impl<'a> SemanticEvents<'a> {
    pub(crate) fn new(input: &'a str, max_depth: u32) -> Self {
        SemanticEvents { session: crate::grammar::events::Session::new(input, max_depth) }
    }

    /// The next token's byte offset, the walk's cursor: [`Events::byte_offset`].
    pub fn byte_offset(&self) -> usize {
        self.session.byte_offset()
    }

    /// [`Events::skip_blank`].
    pub(crate) fn skip_blank(&mut self) -> Result<(), Error> {
        self.session.skip_blank()
    }

    /// [`Events::source_from`].
    pub(crate) fn source_from(&self, at: usize) -> Option<&str> {
        self.session.source_from(at)
    }

    /// One event, [`Events::next_event`]; a refusal once made is said again.
    #[inline]
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.session.next_event()
    }
}

/// One streaming event. Text is the run's exact bytes, and borrows when it has no
/// entities; attribute values borrow when the body has no entities and no
/// tabs/newlines.
#[derive(Debug, Clone, PartialEq)]
pub enum Event<'a> {
    StartTag {
        name: &'a str,
        attrs: Vec<Attr<'a>>,
        self_closing: bool,
    },
    EndTag {
        name: &'a str,
    },
    Text(Cow<'a, str>),
    /// The body between `<!--` and `-->`, verbatim.
    Comment(&'a str),
    /// The body between `<![CDATA[` and `]]>`, verbatim (no entity
    /// decoding — CDATA is character data, not markup).
    Cdata(&'a str),
    PI {
        target: &'a str,
        data: &'a str,
    },
}

/// One attribute: a borrowed name and a value that borrows when it
/// can.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr<'a> {
    pub name: &'a str,
    pub value: Cow<'a, str>,
}

/// The event walk: a pull API backed by the grammar-generated `WalkIr`
/// session (`crate::grammar::events::Session`). Construct via
/// [`Xml::events`](crate::Xml::events).
pub struct Events<'a> {
    session: crate::grammar::events::Session<'a>,
}

/// The document's tokens: the emitted scanner's, and where it refuses
/// the document the byte engine's up to the failure, so that the walk
/// reads what is before it and its own complaint about that comes
/// first; with modes, a tag's bad shape can stand before a later stuck
/// byte. An input that ends inside modes keeps its tokens: the walk
/// says which element was left open, where the scan could only count
/// them. The batch prototype over the grammar's semantics
/// (`grammar::events`) reads the same batch.
pub(crate) fn tokens(input: &str) -> Batch<'_> {
    let Some(bom) = bom_len(input.as_bytes()).filter(|&len| len > 0) else {
        return match xmllex::structural_open(input) {
            Ok((scan, _open)) => Batch::new(input, scan.spans, scan.kinds),
            Err(_) => Batch::lexed_by(input, &xmllex::IR),
        };
    };
    // Lexed after the mark, and its spans put back where they are.
    match xmllex::structural_open(&input[bom..]) {
        Ok((mut scan, _open)) => {
            for span in &mut scan.spans {
                *span = (span.0 + bom as u32, span.1 + bom as u32);
            }
            Batch::new(input, scan.spans, scan.kinds)
        }
        Err(_) => Batch::lexed_from(input, &xmllex::IR, bom),
    }
}

/// The UTF-8 byte order mark's length where `bytes` begins with one, 0
/// where they begin with anything else, and `None` where they are too
/// short to say.
pub(crate) fn bom_len(bytes: &[u8]) -> Option<usize> {
    const BOM: &[u8] = b"\xEF\xBB\xBF";
    if bytes.starts_with(BOM) {
        Some(BOM.len())
    } else if BOM.starts_with(bytes) {
        None
    } else {
        Some(0)
    }
}

impl<'a> Events<'a> {
    pub(crate) fn new(input: &'a str, max_depth: u32) -> Self {
        Events { session: crate::grammar::events::Session::new(input, max_depth) }
    }

    /// The next token's byte offset: the input's end after the last,
    /// and where the lexer failed.
    pub fn byte_offset(&self) -> usize {
        self.session.byte_offset()
    }

    /// Moves past a text run that's only literal whitespace. `Text` is maximal, so one
    /// token is the whole run unless an entity follows it, and then the run has a
    /// reference in it and stays.
    pub(crate) fn skip_blank(&mut self) -> Result<(), Error> {
        self.session.skip_blank()
    }

    /// The document's bytes from `at` on, the walk holding them whole:
    /// what [`EventSource::source_from`](crate::EventSource::source_from)
    /// answers for this walk, `None` where `at` is past the end.
    pub(crate) fn source_from(&self, at: usize) -> Option<&str> {
        self.session.source_from(at)
    }

    /// One step of the walk. Lexing failures pass through with the
    /// engine's expected set; structural failures carry the offending
    /// token's byte offset.
    #[inline]
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.session.next_event()
    }
}

/// Expands one entity token (`&lt;`, `&#38;`, `&#x26;`, …). The token
/// regex guarantees the shape; the *value* can still be out of range
/// (the regex admits any digit run), which is the one failure.
pub(crate) fn expand_entity(tok: &str, offset: usize) -> Result<char> {
    let inner = &tok[1..tok.len() - 1];
    let code = match inner {
        "lt" => return Ok('<'),
        "gt" => return Ok('>'),
        "amp" => return Ok('&'),
        "quot" => return Ok('"'),
        "apos" => return Ok('\''),
        _ if inner.starts_with('#') => {
            let tail = &inner[1..];
            let (radix, digits) = match tail.strip_prefix('x') {
                Some(h) => (16, h),
                None => (10, tail),
            };
            // Beyond eight significant digits the value cannot be a
            // scalar; strip leading zeros so `&#00000000065;` still parses.
            if digits.is_empty() {
                return Err(no_character(offset, tok));
            }
            let trimmed = digits.trim_start_matches('0');
            if trimmed.len() > 8 {
                return Err(no_character(offset, tok));
            }
            if trimmed.is_empty() {
                0
            } else {
                u32::from_str_radix(trimmed, radix).map_err(|_| {
                    no_character(offset, tok)
                })?
            }
        }
        _ => {
            return Err(Error::unknown(offset, "entity", tok))
        }
    };
    // XML 1.0 §2.2 Char production.
    if !matches!(code, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF) {
        return Err(no_character(offset, tok));
    }
    char::from_u32(code).ok_or_else(|| {
        no_character(offset, tok)
    })
}

/// A character reference that names no character.
#[cold]
fn no_character(offset: usize, tok: &str) -> Error {
    Error::syntax(offset, "a reference to a character", Found::Text(tok.to_string()))
}

/// Checks an attribute value without constructing its decoded form.
pub(crate) fn check_attr_value(quoted: &str, offset: usize) -> Result<(), Error> {
    let body = &quoted[1..quoted.len() - 1];
    let bytes = body.as_bytes();
    let mut from = 0;
    loop {
        let amp = parso_core::scan::find_any_of::<2>(bytes, from, &[b'&']);
        if amp == bytes.len() {
            return Ok(());
        }
        let end = bytes[amp..]
            .iter()
            .position(|&b| b == b';')
            .map(|p| amp + p)
            .expect("the token regex closes every entity");
        expand_entity(&body[amp..=end], offset + 1 + amp)?;
        from = end + 1;
    }
}

/// Decodes an attribute value: strip the quotes, expand entities, and
/// apply attribute-value whitespace normalization (each whitespace
/// character becomes a space — runs survive, per the no-DTD rules).
/// Borrows when there is nothing to do.
#[inline]
pub(crate) fn attr_value<'a>(quoted: &'a str, offset: usize) -> Result<Cow<'a, str>, Error> {
    let body = &quoted[1..quoted.len() - 1];
    let needles = [b'&', b'\t', b'\n', b'\r'];
    let first = parso_core::scan::find_any_of::<2>(body.as_bytes(), 0, &needles);
    if first >= body.len() {
        return Ok(Cow::Borrowed(body));
    }
    attr_value_slow(body, first, offset)
}

#[cold]
#[inline(never)]
fn attr_value_slow<'a>(body: &'a str, first: usize, offset: usize) -> Result<Cow<'a, str>, Error> {
    let needles = [b'&', b'\t', b'\n', b'\r'];
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    out.push_str(&body[..first]);
    let mut i = first;
    while i < bytes.len() {
        match bytes[i] {
            b'&' => {
                let end = bytes[i..]
                    .iter()
                    .position(|&b| b == b';')
                    .map(|p| i + p)
                    .expect("the token regex closes every entity");
                out.push(expand_entity(&body[i..=end], offset + 1 + i)?);
                i = end + 1;
            }
            b'\t' | b'\n' | b'\r' => {
                out.push(' ');
                i += 1;
            }
            _ => {
                let next = parso_core::scan::find_any_of::<2>(bytes, i, &needles);
                out.push_str(&body[i..next]);
                i = next;
            }
        }
    }
    Ok(Cow::Owned(out))
}

// ---------------------------------------------------------------------
// Where a byte of a decoded text stood: an attribute's value, a text
// run — what a placed error of a text parsed further asks, the
// text's bytes against the document's.

/// One step of a value's raw bytes at `i`: how many bytes of raw, and
/// how many bytes of the value's text they make — a reference whole,
/// however many bytes it writes, or one byte for one written as it is
/// (a tab, a line feed or a carriage return the one space each became,
/// which is a byte for a byte all the same). The text was decoded once
/// already, and decoded without error; this walks it back, for an
/// error alone, so a reference that does not name a character counts
/// one byte rather than fail.
fn step(raw: &[u8], i: usize) -> (usize, usize) {
    let wide = match raw[i..].iter().position(|&b| b == b';') {
        Some(end) if raw[i] == b'&' => end + 1,
        _ => return (1, 1),
    };
    let made = match std::str::from_utf8(&raw[i..i + wide])
        .ok()
        .and_then(|tok| expand_entity(tok, i).ok())
    {
        Some(c) => c.len_utf8(),
        None => 1,
    };
    (wide, made)
}

/// Where byte `n` of an attribute's value stands in `raw`, the
/// document's bytes from the attribute's name: `name="` walked past (a
/// name holds no quote), then the value's bytes to the quote that
/// closes it — a reference whole, one byte for one written as it is —
/// which is where `n` the value's length stands. Called for an error
/// alone.
pub(crate) fn attr_at(raw: &[u8], mut n: usize) -> Range<usize> {
    let Some(open) = raw.iter().position(|&b| b == b'"' || b == b'\'') else {
        return raw.len()..raw.len();
    };
    let quote = raw[open];
    let mut i = open + 1;
    while i < raw.len() && raw[i] != quote {
        let (wide, made) = step(raw, i);
        if n < made {
            return i..i + wide;
        }
        n -= made;
        i += wide;
    }
    i..i
}

/// Where byte `n` of a text run's text stands in `raw`, the document's
/// bytes from the run's first: a reference whole, however many bytes it
/// writes, or one byte for one written as it is — to the markup the run
/// ends at, every run ending at a `<` or the input's end, which is
/// where `n` the run's length stands. Called for an error alone.
pub(crate) fn content_at(raw: &[u8], mut n: usize) -> Range<usize> {
    let mut i = 0;
    while i < raw.len() && raw[i] != b'<' {
        let (wide, made) = step(raw, i);
        if n < made {
            return i..i + wide;
        }
        n -= made;
        i += wide;
    }
    i..i
}

/// Where byte `n` of a CDATA section's content stands in `raw`, its
/// bytes: the content verbatim, `raw` being it and no more. Called for
/// an error alone.
pub(crate) fn verbatim_at(raw: &[u8], n: usize) -> Range<usize> {
    n..n + usize::from(n < raw.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_expand_or_error() {
        assert_eq!(expand_entity("&lt;", 0), Ok('<'));
        assert_eq!(expand_entity("&apos;", 0), Ok('\''));
        assert_eq!(expand_entity("&#38;", 0), Ok('&'));
        assert_eq!(expand_entity("&#x26;", 0), Ok('&'));
        assert_eq!(expand_entity("&#x1F600;", 0), Ok('\u{1F600}'));
        assert!(expand_entity("&#x110000;", 0).is_err(), "past the scalar range");
        assert!(expand_entity("&#xD800;", 0).is_err(), "surrogate");
        assert!(expand_entity("&#99999999999;", 0).is_err(), "overflowing digit run");
        // Forbidden XML 1.0 §2.2 characters.
        for bad in ["&#0;", "&#x1;", "&#xB;", "&#xFFFE;", "&#xFFFF;"] {
            assert!(expand_entity(bad, 0).is_err(), "{bad} must be rejected");
        }
        // Leading zeros on numeric character references.
        assert_eq!(expand_entity("&#00000000065;", 0), Ok('A'));
        assert_eq!(expand_entity("&#x000000041;", 0), Ok('A'));
    }

    #[test]
    fn attribute_values_normalize() {
        assert_eq!(attr_value("\"plain\"", 0), Ok(Cow::Borrowed("plain")));
        let v = attr_value("\"a&amp;b&#38;c\"", 0).unwrap();
        assert_eq!(v, "a&b&c");
        // Each whitespace character becomes one space; runs survive.
        let v = attr_value("\"x\ty\nz\"", 0).unwrap();
        assert_eq!(v, "x y z");
        // Exact offset of bad entity in attribute value (opening quote at 10, '&' at 12).
        let e = attr_value("\"a&#0;\"", 10).unwrap_err();
        assert_eq!(e.offset(), Some(12), "{e}");
        let e = check_attr_value("\"a&#0;\"", 10).unwrap_err();
        assert_eq!(e.offset(), Some(12), "{e}");
        // Single-quoted attribute positioning: decoded "a&b", byte 1 ('&') is "&amp;" at 4..9.
        assert_eq!(attr_at(b"k='a&amp;b'", 1), 4..9);
    }
}
