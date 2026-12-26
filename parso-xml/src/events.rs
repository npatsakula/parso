//! The event walk: a pull API of XML events over any
//! [`TokSource`](parso_core::source::TokSource) — the generic
//! [`EventCursor`] with its lookahead buffer and raw fast path, the
//! resident [`Events`]/[`OwnedEvents`] entry points, and the
//! entity/attribute decoders only the walk calls.

use std::borrow::Cow;
use std::collections::VecDeque;

use parso_core::lex::Spanned;
use parso_core::source::TokSource;

use crate::source::{BatchSource, ScanTokSource};
use crate::xmllex::kind_of;
use crate::xmllex::XmlLex as K;
use crate::{DEFAULT_MAX_DEPTH, Error, Result};

/// The streaming event walk over one document, no handle needed — the
/// batch producer is the compile-time emitted scanner, so the free
/// entry point costs one scan and nothing else. Lexing failures
/// surface on the first pull, byte-exact.
pub fn events(input: &str) -> OwnedEvents<'_> {
    OwnedEvents { cursor: EventCursor::new(input, DEFAULT_MAX_DEPTH) }
}

/// An events cursor owning its batch — the free [`events`] entry
/// point. Same pull API as [`Events`].
pub struct OwnedEvents<'a> {
    cursor: EventCursor<'a, BatchSource<'a>>,
}

impl<'a> OwnedEvents<'a> {
    /// Pulls the next event; `None` at the end of a well-formed
    /// document.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.cursor.next_event()
    }
}

/// One streaming event. Text borrows when the run is a single
/// entity-free word (the common case); attribute values borrow when
/// the body has no entities and no tabs/newlines.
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

/// The streaming walk: a pull API over a **materialized token batch**
/// — the document is lexed once (the emitted scanner; the differential
/// suites pin it equal to the handle's runtime tables, spans and
/// errors both) and the walk then runs over memory with its own
/// open-element stack (like json's `Stream`). This is json's
/// fused-walk lesson applied: interleaving scanner branches with the
/// walk thrashes locality, batch beats interleaved. Construct via
/// [`Xml::events`].
pub struct Events<'a> {
    cursor: EventCursor<'a, BatchSource<'a>>,
}

impl<'a> Events<'a> {
    /// The handle's constructor (the resident batch source, the
    /// handle's depth limit).
    pub(crate) fn new(input: &'a str, max_depth: u32) -> Self {
        Events {
            cursor: EventCursor::new(input, max_depth),
        }
    }

    /// Pulls the next event, or `None` at the end of a well-formed
    /// document.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.cursor.next_event()
    }

    /// The next token's byte offset (input end at the tail) — the
    /// `EventSource` error position.
    pub fn byte_offset(&self) -> usize {
        self.cursor.byte_offset()
    }
}

/// The walker's cursor state: the token SOURCE (the tier — batch or
/// pull), a lookahead buffer over it, the open-element stack, the
/// document phase. Everything an [`Events`] or an [`OwnedEvents`]
/// needs to drive one document; any [`TokSource`] can feed it.
pub struct EventCursor<'a, S: TokSource<'a, Error>> {
    input: &'a str,
    src: S,
    /// Tokens pulled but not yet consumed — `text_run`'s probes read
    /// ahead without committing; a peeked span waits here for the
    /// consuming pull. (Empty in the raw regime — see `raw_i`.)
    pending: VecDeque<Spanned>,
    /// The raw regime: when the source exposes its arrays
    /// (`raw() -> Some`, the batch fast path), the cursor indexes
    /// them directly — its OWN index, one accessor per token — and
    /// the buffer stays empty. Entered once (the arrays, once
    /// exposed, never change; the source's index hands over the
    /// position at the boundary).
    in_raw: bool,
    raw_i: usize,
    /// Open elements: (name, byte offset of the `<`).
    stack: Vec<(&'a str, usize)>,
    seen_root: bool,
    depth: u32,
    max_depth: u32,
}

impl<'a> EventCursor<'a, BatchSource<'a>> {
    /// A cursor that lexes its own batch on the first pull.
    pub fn new(input: &'a str, max_depth: u32) -> EventCursor<'a, BatchSource<'a>> {
        EventCursor::over(input, BatchSource::new(input), max_depth)
    }

    /// A cursor over an already-lexed batch — for callers that lexed
    /// the document once and want the walk (or several walks) over the
    /// same spans.
    pub fn from_spans(
        input: &'a str,
        spans: Vec<Spanned>,
        max_depth: u32,
    ) -> EventCursor<'a, BatchSource<'a>> {
        EventCursor::over(input, BatchSource::from_spans(input, spans), max_depth)
    }
}

impl<'a> EventCursor<'a, ScanTokSource<'a>> {
    /// A cursor over the compiled pull core — one `scan_one` per
    /// token, no batch, no allocation: the early-exit tier (a batch
    /// lexes the whole document even when the consumer stops at the
    /// first match; pulls stop when the walk stops).
    pub fn new_scan(input: &'a str, max_depth: u32) -> EventCursor<'a, ScanTokSource<'a>> {
        EventCursor::over(input, ScanTokSource::new(input), max_depth)
    }
}

impl<'a, S: TokSource<'a, Error>> EventCursor<'a, S> {
    fn over(input: &'a str, src: S, max_depth: u32) -> Self {
        EventCursor {
            input,
            src,
            pending: VecDeque::new(),
            in_raw: false,
            raw_i: 0,
            stack: Vec::new(),
            seen_root: false,
            depth: 0,
            max_depth,
        }
    }

    /// The next token's byte offset (input end at the tail; 0 before
    /// the first pull materializes the batch) — the source's offset
    /// contract, the buffered span first.
    pub fn byte_offset(&self) -> usize {
        if let Some(s) = self.pending.front() {
            return s.start;
        }
        if self.in_raw
            && let Some((pairs, _)) = self.src.raw()
            && let Some(&(s, _)) = pairs.get(self.raw_i)
        {
            return s as usize;
        }
        self.src.offset()
    }

    /// Pulls one token from the source, surfacing a sticky failure
    /// (the protocol's channel: `TK_END` + `take_sticky`).
    fn pull(&mut self) -> Result<Option<Spanned>, Error> {
        let t = self.src.next_tok();
        if t.is_end() {
            if let Some(e) = self.src.take_sticky() {
                return Err(e);
            }
            return Ok(None);
        }
        Ok(Some(Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        }))
    }

    /// Enters the raw regime when the buffer is drained and the
    /// source exposes its arrays (once in, always in — the arrays
    /// never change once exposed).
    fn enter_raw(&mut self) {
        if !self.in_raw && self.pending.is_empty() && self.src.raw().is_some() {
            self.in_raw = true;
            self.raw_i = self.src.index();
        }
    }

    /// The raw read at the cursor's index, as a `Spanned`.
    fn raw_at(&self, pairs: &[(u32, u32)], kinds: &[u8]) -> Option<Spanned> {
        pairs.get(self.raw_i).map(|&(s, e)| Spanned {
            kind: kinds[self.raw_i] as usize,
            start: s as usize,
            len: (e - s) as usize,
        })
    }

    /// Peeks the next unconsumed token — the lookahead primitive
    /// (does not consume). In the raw regime: one accessor, one index
    /// read, no buffering. Over a pull tier: pulls into the buffer.
    fn peek(&mut self) -> Result<Option<Spanned>, Error> {
        if self.in_raw || self.pending.front().is_none() {
            self.enter_raw();
            if self.in_raw {
                let Some((pairs, kinds)) = self.src.raw() else {
                    unreachable!("raw arrays, once exposed, never disappear")
                };
                return Ok(self.raw_at(pairs, kinds));
            }
            if let Some(s) = self.pull()? {
                self.pending.push_back(s);
            }
        }
        Ok(self.pending.front().copied())
    }

    /// Consumes one peeked token: the buffered one (pull tiers), or
    /// the raw index bump (nothing was buffered).
    fn consume(&mut self) {
        if self.in_raw {
            self.raw_i += 1;
        } else {
            self.pending.pop_front();
        }
    }

    /// The next token, or `None` at end of input.
    fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        // Nothing is ever buffered once raw, so this comes first.
        if !self.in_raw {
            if let Some(s) = self.pending.pop_front() {
                return Ok(Some(s));
            }
            self.enter_raw();
        }
        if self.in_raw {
            let Some((pairs, kinds)) = self.src.raw() else {
                unreachable!("raw arrays, once exposed, never disappear")
            };
            let t = self.raw_at(pairs, kinds);
            self.raw_i += 1;
            return Ok(t);
        }
        self.pull()
    }

    /// One step of the walk. Lexing failures pass through with the
    /// engine's expected set; structural failures carry the offending
    /// token's byte offset.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        let span = match self.next_token()? {
            Some(s) => s,
            None => return self.at_eof(),
        };
        match kind_of(span.kind) {
            K::Lt => self.start_tag(span),
            K::LtSlash => self.end_tag(span),
            K::Word | K::Entity | K::Eq | K::Slash => self.text_run(span),
            K::Comment => Ok(Some(Event::Comment(self.slice(span, 4, 3)))),
            K::Cdata => self.cdata(span),
            K::PI => self.pi(span),
            // The four that never open an event: a `>` or `/>` with no
            // open tag, a quoted value outside an attribute. Named —
            // a lexer-grown token lands here only after this match
            // grew its arm (a decision, never a silent fall-through).
            K::Gt | K::SlashGt | K::AttrDq | K::AttrSq => {
                Err(self.out_of_place(span))
            }
        }
    }

    fn text(&self, span: Spanned) -> &'a str {
        &self.input[span.start..span.start + span.len]
    }

    fn slice(&self, span: Spanned, open: usize, close: usize) -> &'a str {
        &self.input[span.start + open..span.start + span.len - close]
    }

    fn found(&self, span: Spanned) -> String {
        format!("found `{}`", self.text(span).escape_debug())
    }

    /// An unexpected token where the document shape wanted something
    /// else. The message depends on where in the document we are.
    fn out_of_place(&self, span: Spanned) -> Error {
        if self.stack.is_empty() && !self.seen_root {
            Error::syntax(span.start, format!("expected an element, {}", self.found(span)))
        } else if self.stack.is_empty() {
            Error::syntax(
                span.start,
                format!("content after the document element, {}", self.found(span)),
            )
        } else {
            Error::syntax(
                span.start,
                format!("expected text or '<', {}", self.found(span)),
            )
        }
    }

    fn at_eof(&mut self) -> Result<Option<Event<'a>>, Error> {
        if !self.seen_root {
            return Err(Error::syntax(
                self.input.len(),
                "expected an element, found end of input",
            ));
        }
        if let Some(&(name, offset)) = self.stack.last() {
            return Err(Error::syntax(offset, format!("unclosed element `{name}`")));
        }
        Ok(None)
    }

    fn expect(&mut self, kind: K, what: &str) -> Result<Spanned, Error> {
        match self.next_token()? {
            Some(s) if kind_of(s.kind) == kind => Ok(s),
            Some(s) => Err(Error::syntax(s.start, format!("expected {what}, {}", self.found(s)))),
            None => Err(Error::syntax(
                self.input.len(),
                format!("expected {what}, found end of input"),
            )),
        }
    }

    fn start_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.seen_root && self.stack.is_empty() {
            return Err(Error::syntax(
                span.start,
                "content after the document element",
            ));
        }
        let name_span = self.expect(K::Word, "a name")?;
        let name = self.text(name_span);
        let mut attrs: Vec<Attr<'a>> = Vec::new();
        let self_closing;
        loop {
            let s = match self.next_token()? {
                Some(s) => s,
                None => {
                    return Err(Error::syntax(
                        self.input.len(),
                        "expected '>' or an attribute, found end of input",
                    ))
                }
            };
            match kind_of(s.kind) {
                K::Gt => {
                    self_closing = false;
                    break;
                }
                K::SlashGt => {
                    self_closing = true;
                    break;
                }
                K::Word => {
                    let attr_name = self.text(s);
                    if attrs.iter().any(|a| a.name == attr_name) {
                        return Err(Error::syntax(
                            s.start,
                            format!("duplicate attribute `{attr_name}`"),
                        ));
                    }
                    self.expect(K::Eq, "'=' after an attribute name")?;
                    let value = match self.next_token()? {
                        Some(v)
                            if matches!(
                                kind_of(v.kind),
                                K::AttrDq | K::AttrSq
                            ) =>
                        {
                            v
                        }
                        Some(v) => {
                            return Err(Error::syntax(
                                v.start,
                                format!("expected a quoted value, {}", self.found(v)),
                            ))
                        }
                        None => {
                            return Err(Error::syntax(
                                self.input.len(),
                                "expected a quoted value, found end of input",
                            ))
                        }
                    };
                    let value = attr_value(self.text(value), value.start)?;
                    attrs.push(Attr { name: attr_name, value });
                }
                _ => {
                    return Err(Error::syntax(
                        s.start,
                        format!("expected '>' or an attribute, {}", self.found(s)),
                    ))
                }
            }
        }
        if !self_closing {
            self.depth += 1;
            if self.depth > self.max_depth {
                return Err(Error::syntax(span.start, "nesting limit exceeded"));
            }
            self.stack.push((name, span.start));
        }
        self.seen_root = true;
        Ok(Some(Event::StartTag { name, attrs, self_closing }))
    }

    fn end_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            let what = if self.seen_root {
                "content after the document element"
            } else {
                "expected an element"
            };
            return Err(Error::syntax(span.start, what));
        }
        let name_span = self.expect(K::Word, "a name")?;
        let name = self.text(name_span);
        self.expect(K::Gt, "'>'")?;
        let (open, _) = self.stack.pop().expect("stack is nonempty");
        self.depth -= 1;
        if open != name {
            return Err(Error::syntax(
                span.start,
                format!("mismatched end tag: expected `</{open}>`, found `</{name}>`"),
            ));
        }
        Ok(Some(Event::EndTag { name }))
    }

    /// One text event per run of Word/Entity/Eq/Slash tokens: interior
    /// whitespace runs (the raw-byte gaps between token spans)
    /// collapse to a single space, entities decode, a lone Word
    /// borrows.
    ///
    /// Tier-2 borrowing first: a run whose tokens are all **verbatim**
    /// (Words and the bare `=`/`/` — their bytes are the input's
    /// bytes) and whose every gap is exactly one space is
    /// byte-identical to the input slice, because a single space is
    /// precisely what the normalization would re-emit. Entities are
    /// the only token that rewrites bytes; a wider gap the only other
    /// difference — either forces the build path.
    fn text_run(&mut self, first: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            return Err(self.out_of_place(first));
        }
        // The verbatim pre-scan — one pass, fused with the build: on
        // the first non-verbatim token (an entity that decodes, a gap
        // wider than one space) the verbatim PREFIX so far seeds the
        // builder (the prefix slice equals what accumulating it would
        // produce) and the loop below continues from the violating
        // span. No span is walked twice. (The pin caught the first
        // draft breaking here without building — a borrowed half-run
        // and a split event.)
        //
        // The probe PEEKS — pulls into the lookahead buffer without
        // consuming — so a violating span stays buffered for the
        // build loop's first pull.
        let mut verbatim_end = first.start + first.len;
        // An entity as `first` leaves no verbatim prefix at all — the
        // entry guard matters: the streaming differential caught the
        // probe walking past a leading entity and swallowing it raw
        // into the "prefix" (an entity-first run rendered with its
        // first entity raw and the rest decoded).
        let mut verbatim = kind_of(first.kind) != K::Entity;
        let mut have_prefix = false;
        if verbatim {
            'probe: loop {
                let Some(s) = self.peek()? else {
                    break 'probe; // batch end: run over — borrow ok
                };
                if !matches!(
                    kind_of(s.kind),
                    K::Word | K::Entity | K::Eq | K::Slash
                ) {
                    break 'probe; // markup: run over — borrow ok
                }
                if kind_of(s.kind) == K::Entity {
                    verbatim = false; // decodes: the slice would be raw
                    break 'probe;
                }
                // One byte of exactly-space keeps the run verbatim;
                // anything wider (or a different single byte, which
                // the normalization rewrites) forces the build. Two
                // compares, no libc memcmp — the profile put the
                // slice compare's call at 1.5% of the whole walk.
                let gap = s.start - verbatim_end;
                if gap > 1
                    || (gap == 1
                        && self.input.as_bytes()[verbatim_end] != b' ')
                {
                    verbatim = false; // a wider gap normalizes
                    break 'probe;
                }
                verbatim_end = s.start + s.len;
                have_prefix = true;
                self.consume();
            }
        }
        if verbatim {
            let text = Cow::Borrowed(&self.input[first.start..verbatim_end]);
            return Ok(Some(Event::Text(text)));
        }
        // The build's one allocation, sized up front: in the raw
        // regime the arrays carry the run's whole extent, and every
        // gap of N input bytes emits one space while entities decode
        // shorter — so the input extent is an exact upper bound. The
        // growth ladder this replaces (reserve + realloc per
        // fragment) was a fifth of the text builder in the events
        // profile. Zero outside the raw regime: the pull tier keeps
        // its incremental reserves.
        let cap = self.run_capacity(first.start);
        enum Acc<'x> {
            None,
            Word(&'x str),
            Built(String),
        }
        // Seed the builder with the verbatim prefix (empty when
        // `first` itself was an entity, or the probe's first peek
        // violated) and continue at the violating span — re-peeked
        // (raw peeks index without buffering, pull peeks read the
        // buffer; either way it is the next unconsumed token) and
        // consumed here. The loop's convention: `span` is already
        // pulled. (The raw-mode bench caught the first draft assuming
        // the pull mode's buffer — its shape joined the corpus.)
        let (mut acc, mut prev_end, mut span) = if !have_prefix {
            // The pre-scan rejected `first` itself.
            (Acc::None, first.start, first)
        } else {
            let mut prefix = String::with_capacity(cap.max(verbatim_end - first.start));
            prefix.push_str(&self.input[first.start..verbatim_end]);
            let next = self
                .peek()?
                .expect("the probe peeked the violating span");
            self.consume(); // the prefix spans plus the violating one
            (Acc::Built(prefix), verbatim_end, next)
        };
        loop {
            if prev_end < span.start {
                // A whitespace run between tokens: one space.
                match &mut acc {
                    Acc::None => {} // leading whitespace of the run: dropped
                    Acc::Word(w) => {
                        let mut s = String::with_capacity(cap.max(w.len() + 1));
                        s.push_str(w);
                        s.push(' ');
                        acc = Acc::Built(s);
                    }
                    Acc::Built(s) => s.push(' '),
                }
            }
            match kind_of(span.kind) {
                K::Word => {
                    let t = self.text(span);
                    match acc {
                        Acc::None => acc = Acc::Word(t),
                        Acc::Word(w) => {
                            // The join without the fmt machinery —
                            // the format! call was visible in the
                            // profile for what is two copies into a
                            // pre-sized buffer.
                            let mut s =
                                String::with_capacity(cap.max(w.len() + t.len()));
                            s.push_str(w);
                            s.push_str(t);
                            acc = Acc::Built(s);
                        }
                        Acc::Built(ref mut s) => s.push_str(t),
                    }
                }
                K::Entity => {
                    let c = expand_entity(self.text(span), span.start)?;
                    match acc {
                        Acc::None => {
                            let mut s = String::with_capacity(cap.max(4));
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Word(w) => {
                            let mut s =
                                String::with_capacity(cap.max(w.len() + 1));
                            s.push_str(w);
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Built(ref mut s) => s.push(c),
                    }
                }
                // Eq and the bare Slash: one character of text each.
                _ => {
                    let c = if kind_of(span.kind) == K::Eq {
                        '='
                    } else {
                        '/'
                    };
                    match acc {
                        Acc::None => {
                            let mut s = String::with_capacity(cap.max(1));
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Word(w) => {
                            let mut s =
                                String::with_capacity(cap.max(w.len() + 1));
                            s.push_str(w);
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Built(ref mut s) => s.push(c),
                    }
                }
            }
            prev_end = span.start + span.len;
            // Lookahead: continue the run, or stop without consuming —
            // a peeked non-run span stays buffered for the next
            // event's pull.
            match self.peek()? {
                Some(s)
                    if matches!(
                        kind_of(s.kind),
                        K::Word | K::Entity | K::Eq | K::Slash
                    ) =>
                {
                    span = s;
                    self.consume();
                }
                _ => break,
            }
        }
        let text = match acc {
            Acc::None => unreachable!("a text run has at least one token"),
            Acc::Word(w) => Cow::Borrowed(w),
            Acc::Built(s) => Cow::Owned(s),
        };
        Ok(Some(Event::Text(text)))
    }

    /// The byte extent from `from` through the last run-kind token at
    /// or after the cursor — the raw regime's exact upper bound for
    /// the text a run builds (gaps shrink to one space, entities
    /// decode shorter). Zero outside the raw regime: the pull tier
    /// cannot look ahead without consuming, so its builds keep the
    /// incremental reserves.
    fn run_capacity(&self, from: usize) -> usize {
        if !self.in_raw {
            return 0;
        }
        let Some((pairs, kinds)) = self.src.raw() else {
            return 0;
        };
        let mut end = from;
        let mut i = self.raw_i;
        while i < pairs.len() {
            if !matches!(
                kind_of(kinds[i] as usize),
                K::Word | K::Entity | K::Eq | K::Slash
            ) {
                break;
            }
            end = pairs[i].1 as usize;
            i += 1;
        }
        end.saturating_sub(from)
    }

    fn cdata(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            let what = if self.seen_root {
                "CDATA after the document element"
            } else {
                "CDATA before the document element"
            };
            return Err(Error::syntax(span.start, what));
        }
        Ok(Some(Event::Cdata(self.slice(span, 9, 3))))
    }

    fn pi(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        let body = self.slice(span, 2, 2);
        let (target, data) = match body.find(char::is_whitespace) {
            Some(i) => (&body[..i], body[i..].trim()),
            None => (body, ""),
        };
        if target.is_empty() {
            return Err(Error::syntax(span.start, "expected a processing instruction target"));
        }
        Ok(Some(Event::PI { target, data }))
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
                return Err(Error::syntax(
                    offset,
                    format!("invalid character reference `{tok}`"),
                ));
            }
            u32::from_str_radix(digits, radix).map_err(|_| {
                Error::syntax(offset, format!("invalid character reference `{tok}`"))
            })?
        }
        _ => {
            return Err(Error::syntax(
                offset,
                format!("undefined entity `{tok}`"),
            ))
        }
    };
    char::from_u32(code).ok_or_else(|| {
        Error::syntax(offset, format!("invalid character reference `{tok}`"))
    })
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
