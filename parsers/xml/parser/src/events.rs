//! The event walk: a pull API of XML events over the document's tokens,
//! [`Events`] on the reader every format stands on
//! ([`parso_core::read`]), and the entity and attribute decoders only
//! the walk calls.

use std::borrow::Cow;
use std::ops::Range;

use parso_core::lex::Spanned;
use parso_core::read::{Batch, Reader};
use parso_core::source::Tok;

use crate::grammar::xmllex;
use crate::syntax::{self, st, Next, Place};
use crate::{Error, Found, Limits, Result, checks};

/// The kind of a fetched token, for a choice; the end of input is the
/// kind no production has.
#[inline(always)]
fn kind(t: Option<Spanned>) -> u8 {
    t.map_or(parso_core::source::TK_END, |s| s.kind as u8)
}

/// Reads the fetched token `$t` at the position `$at`: the token's span
/// with what the step gives, or the walk's error for a token the
/// position refuses, the end of input being one.
macro_rules! accept {
    ($self:ident, $at:expr, $t:expr) => {{
        let at = $at;
        let t: Option<Spanned> = $t;
        match at.accept(syntax::held(t.map(|s| s.kind as u8))) {
            Ok(next) => (t.expect("no position accepts the end of input"), next),
            Err((refused, _)) => return Err($self.refused(refused.words, t)),
        }
    }};
}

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

/// The event walk: a pull API over the document's tokens, lexed whole
/// before the first event, with its own stack of open elements.
/// Lexing everything first is the faster way for a walk that reads to
/// the end: interleaving the scanner's branches with the walk's cost
/// more than the batch does. Construct via [`Xml::events`](crate::Xml::events).
pub struct Events<'a> {
    input: &'a str,
    cur: Reader<'a, Batch<'a>>,
    /// Open elements: (name, byte offset of the `<`).
    stack: Vec<(&'a str, usize, syntax::Open)>,
    seen_root: bool,
    seen_doctype: bool,
    depth: u32,
    max_depth: u32,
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

#[inline(always)]
fn spanned(t: Tok) -> Spanned {
    Spanned { kind: t.kind as usize, start: t.start as usize, len: t.len as usize }
}

impl<'a> Events<'a> {
    pub(crate) fn new(input: &'a str, max_depth: u32) -> Self {
        Events {
            input,
            cur: Reader::over(tokens(input)),
            stack: Vec::new(),
            seen_root: false,
            seen_doctype: false,
            depth: 0,
            max_depth,
        }
    }

    /// The next token's byte offset: the input's end after the last,
    /// and where the lexer failed.
    pub fn byte_offset(&self) -> usize {
        self.cur.pos()
    }

    /// The next token, not taken; `None` at the end of the input, and
    /// the lexer's error where it failed there.
    #[inline(always)]
    fn peek(&mut self) -> Result<Option<Spanned>, Error> {
        match self.cur.peek() {
            Some(t) => Ok(Some(spanned(t))),
            None => self.cur.is_done().map(|_| None),
        }
    }

    /// Takes the token [`Events::peek`] gave.
    #[inline(always)]
    fn consume(&mut self) {
        self.cur.bump();
    }

    /// Moves past a text run that's only literal whitespace. `Text` is maximal, so one
    /// token is the whole run unless an entity follows it, and then the run has a
    /// reference in it and stays.
    pub(crate) fn skip_blank(&mut self) -> Result<(), Error> {
        let Some(span) = self.peek()? else { return Ok(()) };
        let k = span.kind as u8;
        if !syntax::run_goes_on(k) || syntax::is_entity(k) || !crate::typed::is_blank(self.text(span)) {
            return Ok(());
        }
        if !matches!(self.cur.lexer().after(1), Some(t) if syntax::is_entity(t.kind)) {
            self.consume();
        }
        Ok(())
    }

    /// The next token, or `None` at end of input.
    #[inline(always)]
    fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        let t = self.peek()?;
        self.consume();
        Ok(t)
    }

    /// The document's bytes from `at` on, the walk holding them whole:
    /// what [`EventSource::source_from`](crate::EventSource::source_from)
    /// answers for this walk, `None` where `at` is past the end.
    pub(crate) fn source_from(&self, at: usize) -> Option<&str> {
        self.input.get(at..)
    }

    /// One step of the walk. Lexing failures pass through with the
    /// engine's expected set; structural failures carry the offending
    /// token's byte offset.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        let span = match self.next_token()? {
            Some(s) => s,
            None => return self.at_eof(),
        };
        let place = self.place();
        match syntax::next(place, span.kind as u8) {
            Some(Next::Start) => self.start_tag(span),
            Some(Next::End) => self.end_tag(span),
            Some(Next::Run) => self.text_run(span),
            Some(Next::Comment) => Ok(Some(Event::Comment(self.slice(span, 4, 3)))),
            Some(Next::Cdata) => Ok(Some(Event::Cdata(self.slice(span, 9, 3)))),
            Some(Next::Pi) => self.pi(span),
            Some(Next::Doctype) => self.doctype(span),
            None => Err(Error::at(span.start, syntax::refused(place, span.kind as u8, self.text(span)))),
        }
    }

    /// Where in the document the next token stands.
    #[inline(always)]
    fn place(&self) -> Place {
        if !self.stack.is_empty() {
            Place::Inside
        } else if self.seen_root {
            Place::Epilog
        } else if self.seen_doctype {
            Place::Doctyped
        } else {
            Place::Prolog
        }
    }

    /// Skips a DOCTYPE, which the modes have already matched up, and goes on.
    fn doctype(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        self.seen_doctype = true;
        match syntax::doctype(span, |s| s.kind as u8, || self.next_token())? {
            Ok(_whole) => self.next_event(),
            Err((_, None)) => Err(Error::unclosed(self.input.len(), "a DOCTYPE", Some(span.start..span.start + 9))),
            Err((words, found)) => Err(self.refused(words, found)),
        }
    }

    fn text(&self, span: Spanned) -> &'a str {
        &self.input[span.start..span.start + span.len]
    }

    fn slice(&self, span: Spanned, open: usize, close: usize) -> &'a str {
        &self.input[span.start + open..span.start + span.len - close]
    }

    fn found(&self, span: Spanned) -> Found {
        Found::Text(self.text(span).escape_debug().to_string())
    }

    fn at_eof(&mut self) -> Result<Option<Event<'a>>, Error> {
        if !self.seen_root {
            return Err(Error::unexpected(self.input.len(), ["an element"], None));
        }
        if let Some(&(name, offset, _)) = self.stack.last() {
            return Err(Error::unclosed(self.input.len(), format!("element `{name}`"), Some(offset..offset + 1 + name.len())));
        }
        Ok(None)
    }

    /// The error for a token a step refused: what the grammar wanted
    /// there, and what stood there.
    #[cold]
    fn refused(&self, words: &str, found: Option<Spanned>) -> Error {
        match found {
            Some(s) => Error::unexpected(s.start, [words.to_string()], Some(self.found(s))),
            None => Error::unexpected(self.input.len(), [words.to_string()], None),
        }
    }

    /// `'<' tag` from after the `<`: `Name attrs close`, up to the `>` that
    /// opens the content or the `/>` that ends the element. The grammar's
    /// `@opened` stands over the name and the attributes and `@start`/`@empty`
    /// over the close: the walk enters `@opened`'s rule to read them itself.
    fn start_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        let (name_span, (_, after_name)) = accept!(self, st::begin_tag().only().enter().only(), self.next_token()?);
        let name = self.text(name_span);
        let mut attrs: Vec<Attr<'a>> = Vec::new();
        // Before the attributes that are left, which is where each one
        // read leaves the walk again.
        let mut before = after_name.enter();
        let open = loop {
            let t = self.next_token()?;
            match before.choose(kind(t)) {
                Ok(st::Choice_attrs::cons(attr)) => {
                    let (s, (_, eq)) = accept!(self, attr.enter().only().enter().only(), t);
                    let attr_name = self.text(s);
                    if checks::among_first(&attrs, attr_name) {
                        return Err(Error::at(s.start, checks::duplicate(attr_name)));
                    }
                    let (_, value) = accept!(self, eq, self.next_token()?);
                    let v = self.next_token()?;
                    let (v, (_, rest)) = match value.enter().choose(kind(v)) {
                        Ok(st::Choice_value::dq(quoted)) => accept!(self, quoted, v),
                        Ok(st::Choice_value::sq(quoted)) => accept!(self, quoted, v),
                        Err(refused) => return Err(self.refused(refused.words, v)),
                    };
                    let value = attr_value(self.text(v), v.start)?;
                    attrs.push(Attr { name: attr_name, value });
                    before = rest.enter();
                }
                Ok(st::Choice_attrs::nil(close)) => match close.enter().choose(kind(t)) {
                    Ok(st::Choice_close::pair(gt)) => break Some(accept!(self, gt.enter().only().enter().only(), t).1),
                    Ok(st::Choice_close::empty(slash)) => {
                        let _whole: st::Root = accept!(self, slash.enter().only(), t).1;
                        break None;
                    }
                    Err(refused) => return Err(self.refused(refused.words, t)),
                },
                Err(refused) => return Err(self.refused(refused.words, t)),
            }
        };
        if attrs.len() > checks::FIRST {
            if let Some((_, name)) = checks::repeated_late(attrs.iter().map(|a| a.name)) {
                let at = name.as_ptr() as usize - self.input.as_ptr() as usize;
                return Err(Error::at(at, checks::duplicate(name)));
            }
        }
        let self_closing = open.is_none();
        if let Some(open) = open {
            self.depth += 1;
            if self.depth > self.max_depth {
                return Err(Error::at(span.start, checks::too_deep(self.max_depth)));
            }
            self.stack.push((name, span.start, open));
        }
        self.seen_root = true;
        Ok(Some(Event::StartTag { name, attrs, self_closing }))
    }

    /// The end of the innermost open element from after its `</`, read
    /// from the place its start tag left: the content between was the
    /// events since.
    fn end_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        let (open, _, at) = self.stack.pop().expect("an end tag is content, so an element is open");
        self.depth -= 1;
        let (_, at) = accept!(self, at.delegated(), Some(span));
        let (name_span, (_, at)) = accept!(self, at, self.next_token()?);
        let name = self.text(name_span);
        let _whole: st::Root = accept!(self, at, self.next_token()?).1;
        if open != name {
            return Err(Error::at(span.start, checks::mismatched(open, name)));
        }
        Ok(Some(Event::EndTag { name }))
    }

    /// One text event per run of `Text` and `Entity` tokens, which abut in the raw mode,
    /// so the run is the input's bytes with its entities decoded. A run with no entity
    /// is one `Text` and borrows.
    fn text_run(&mut self, first: Spanned) -> Result<Option<Event<'a>>, Error> {
        let is_run = |s: &Spanned| syntax::run_goes_on(s.kind as u8);
        let next = self.peek()?;
        if !syntax::is_entity(first.kind as u8) && !next.as_ref().is_some_and(is_run) {
            return Ok(Some(Event::Text(Cow::Borrowed(self.text(first)))));
        }
        let mut out = String::with_capacity(self.run_capacity(first.start));
        let mut span = first;
        loop {
            if syntax::is_entity(span.kind as u8) {
                out.push(expand_entity(self.text(span), span.start)?);
            } else {
                out.push_str(self.text(span));
            }
            match self.peek()? {
                Some(s) if is_run(&s) => {
                    span = s;
                    self.consume();
                }
                _ => break,
            }
        }
        Ok(Some(Event::Text(Cow::Owned(out))))
    }

    /// The byte extent from `from` through the last run token at or after the cursor,
    /// an exact upper bound since entities decode shorter.
    fn run_capacity(&self, from: usize) -> usize {
        let run = self.cur.lexer().upcoming().take_while(|t| syntax::run_goes_on(t.kind));
        run.last().map_or(0, |t| ((t.start + t.len) as usize).saturating_sub(from))
    }

    fn pi(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        match checks::pi_parts(self.slice(span, 2, 2)) {
            Some((target, data)) => Ok(Some(Event::PI { target, data })),
            None => Err(Error::at(span.start, checks::no_pi_target())),
        }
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
            // Beyond eight digits the value cannot be a scalar; the
            // bound also keeps the fold inside u32.
            if digits.is_empty() || digits.len() > 8 {
                return Err(no_character(offset, tok));
            }
            u32::from_str_radix(digits, radix).map_err(|_| {
                no_character(offset, tok)
            })?
        }
        _ => {
            return Err(Error::unknown(offset, "entity", tok))
        }
    };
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
        expand_entity(&body[amp..=end], offset + amp)?;
        from = end + 1;
    }
}

/// Decodes an attribute value: strip the quotes, expand entities, and
/// apply attribute-value whitespace normalization (each whitespace
/// character becomes a space — runs survive, per the no-DTD rules).
/// Borrows when there is nothing to do.
pub(crate) fn attr_value<'a>(quoted: &'a str, offset: usize) -> Result<Cow<'a, str>, Error> {
    let body = &quoted[1..quoted.len() - 1];
    let needles = [b'&', b'\t', b'\n', b'\r'];
    if parso_core::scan::find_any_of::<2>(body.as_bytes(), 0, &needles) >= body.len() {
        return Ok(Cow::Borrowed(body));
    }
    let mut out = String::with_capacity(body.len());
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'&' => {
                let end = bytes[i..]
                    .iter()
                    .position(|&b| b == b';')
                    .map(|p| i + p)
                    .expect("the token regex closes every entity");
                out.push(expand_entity(&body[i..=end], offset + i)?);
                i = end + 1;
            }
            b'\t' | b'\n' | b'\r' => {
                out.push(' ');
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b'&' | b'\t' | b'\n' | b'\r')
                {
                    i += 1;
                }
                out.push_str(&body[start..i]);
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
    let Some(open) = raw.iter().position(|&b| b == b'"') else {
        return raw.len()..raw.len();
    };
    let mut i = open + 1;
    while i < raw.len() && raw[i] != b'"' {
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
    }

    #[test]
    fn attribute_values_normalize() {
        assert_eq!(attr_value("\"plain\"", 0), Ok(Cow::Borrowed("plain")));
        let v = attr_value("\"a&amp;b&#38;c\"", 0).unwrap();
        assert_eq!(v, "a&b&c");
        // Each whitespace character becomes one space; runs survive.
        let v = attr_value("\"x\ty\nz\"", 0).unwrap();
        assert_eq!(v, "x y z");
    }
}
