//! The streaming event adapter (docs/streaming.md, rung 2b): the
//! event machine as a **pull over the chunk protocol** — no
//! materialized batch, the caller's window passed per call, every
//! borrow in the signature.
//!
//! The cursor owns no buffer and no byte of the document: tokens are
//! `Step::Token` offsets from [`ModedByteLexer::scan_step`], events borrow
//! the window the caller handed in (`'b`), and the only owned state
//! is the open-element stack — names of elements still open, which
//! may have started in an earlier window than the one that closes
//! them, so they must outlive any single call — and the mode stack.
//!
//! In-progress events restart on [`EventStep::NeedInput`]: maximal
//! munch is a pure function of (bytes, start), and so is an event —
//! the cursor rewinds to the event's start token and mode stack and
//! re-derives it against the fuller window. Events are short; the re-derivation is
//! bounded by one event's bytes.

use crate::{Attr, Error, Event, Xml};
use parso_core::lex::Step;
use parso_core::modes::{ModeStack, ModedByteLexer};
use std::borrow::Cow;

use crate::xmllex::kind_of;
use crate::xmllex::XmlLex as K;

/// One streaming event pull: an event borrowing the window, the
/// protocol's carry request, or the end of the stream.
#[derive(Debug, Clone)]
pub enum EventStep<'b> {
    Event(Event<'b>),
    /// The event in progress needs more co-resident bytes: keep from
    /// `carry_from` (the event's start), obtain more, call again.
    NeedInput { carry_from: u64 },
    Done,
}

/// One token, offsets only — no borrows survive a window change.
#[derive(Clone, Copy, Debug)]
struct Tok {
    kind: usize,
    start: u64,
    end: u64,
}

/// Why an in-event pull stopped.
enum Halt {
    Need,
    Done,
    Err(Error),
}

type PResult<T> = Result<T, Halt>;

/// The streaming events pull cursor. Build via [`Xml::events_stream`].
/// The engine is the emitted module's lazy `stepper()` (a `'static`
/// `ModedByteLexer`, built on first streaming use) — the cursor borrows
/// nothing from the handle.
#[derive(Clone)]
pub struct StreamEvents {
    engine: &'static ModedByteLexer,
    /// The stream-absolute cursor (scan_step's).
    pos: u64,
    /// The mode the next token lexes in. A token's transition applies when it's taken,
    /// so a pushed-back token hasn't moved it.
    modes: ModeStack,
    /// `modes` at the start of the event in progress, for a restart.
    event_modes: ModeStack,
    /// One-token pushback (run lookahead).
    pending: Option<Tok>,
    /// Open elements (name, the `<` offset) — names owned: a start
    /// tag and its end tag may live in different windows; the offset
    /// is where an unclosed-element error points.
    stack: Vec<(String, u64)>,
    seen_root: bool,
    seen_doctype: bool,
}

impl Xml {
    /// The streaming events pull: `next_event_step` over caller-owned
    /// windows (docs/streaming.md). The resident [`Xml::events`] is
    /// the degenerate one-window case.
    pub fn events_stream(&self) -> StreamEvents {
        StreamEvents {
            engine: crate::xmllex::stepper(),
            pos: 0,
            modes: ModeStack::new(),
            event_modes: ModeStack::new(),
            pending: None,
            stack: Vec::new(),
            seen_root: false,
            seen_doctype: false,
        }
    }
}

fn wstr(window: &[u8], base: u64, start: u64, end: u64) -> &str {
    let s = (start - base) as usize;
    let e = (end - base) as usize;
    std::str::from_utf8(&window[s..e])
        .expect("completed tokens are char-aligned")
}

impl StreamEvents {
    /// The stream-absolute cursor position (the next token's start).
    pub fn offset(&self) -> u64 {
        self.pending.map_or(self.pos, |t| t.start)
    }

    /// One event over one window. `base` is the stream offset of
    /// `window[0]`; `last` declares the stream ends with this window.
    pub fn next_event_step<'b>(
        &mut self,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> Result<EventStep<'b>, Error> {
        // The event's start is the pushback token's start when one is
        // held — the differential caught the first draft rewinding
        // PAST it (pos sat after the pending `</`, the reset dropped
        // it, and `</a>` re-derived as a text run).
        let event_start =
            self.pending.map_or(self.pos, |t| t.start).min(self.pos);
        self.event_modes.copy_from(&self.modes);
        match self.step(window, base, last) {
            Ok(step) => Ok(step),
            Err(Halt::Need) => {
                // Restart the event against the fuller window.
                self.pos = event_start;
                self.pending = None;
                self.modes.copy_from(&self.event_modes);
                Ok(EventStep::NeedInput {
                    carry_from: event_start,
                })
            }
            Err(Halt::Done) => Ok(EventStep::Done),
            Err(Halt::Err(e)) => Err(e),
        }
    }

    fn step<'b>(
        &mut self,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        let first = match self.pull(window, base, last) {
            Ok(t) => t,
            Err(Halt::Done) => {
                // The stream ended cleanly between events — the same
                // end-of-input semantics the resident walk reports.
                if !self.seen_root {
                    return Err(Halt::Err(Error::syntax(
                        self.pos as usize,
                        "expected an element, found end of input",
                    )));
                }
                if let Some((name, at)) = self.stack.last() {
                    return Err(Halt::Err(Error::syntax(
                        *at as usize,
                        format!("unclosed element `{name}`"),
                    )));
                }
                return Err(Halt::Done);
            }
            Err(h) => return Err(h),
        };
        match kind_of(first.kind) {
            K::Open | K::Child => self.start_tag(first, window, base, last),
            K::Closing => self.end_tag(first, window, base, last),
            K::Text | K::Entity => self.text_run(first, window, base, last),
            K::Comment | K::TopComment => {
                let body = wstr(window, base, first.start + 4, first.end - 3);
                Ok(EventStep::Event(Event::Comment(body)))
            }
            K::Cdata => {
                if self.stack.is_empty() {
                    let what = if self.seen_root {
                        "CDATA after the document element"
                    } else {
                        "CDATA before the document element"
                    };
                    return Err(Halt::Err(Error::syntax(
                        first.start as usize,
                        what,
                    )));
                }
                let body = wstr(window, base, first.start + 9, first.end - 3);
                Ok(EventStep::Event(Event::Cdata(body)))
            }
            K::PI | K::TopPI => {
                let body = wstr(window, base, first.start + 2, first.end - 2);
                let (target, data) = match body.find(char::is_whitespace) {
                    Some(i) => (&body[..i], body[i..].trim()),
                    None => (body, ""),
                };
                if target.is_empty() {
                    return Err(Halt::Err(Error::syntax(
                        first.start as usize,
                        "expected a processing instruction target",
                    )));
                }
                Ok(EventStep::Event(Event::PI { target, data }))
            }
            K::DocOpen => self.doctype(first, window, base, last),
            // The modes keep these inside a tag or a DOCTYPE — named (see the
            // cursor's dispatch: a lexer-grown token is a compile error there first).
            K::Name | K::EndName | K::Eq | K::AttrDq | K::AttrSq | K::Enter | K::Empty | K::End
            | K::DocText | K::DocDq | K::DocSq | K::Subset | K::DocEnd | K::SubText | K::SubGt
            | K::SubDq | K::SubSq | K::SubComment | K::SubPI | K::SubEntity | K::SubElement
            | K::SubAttlist | K::SubNotation | K::SubEnd => {
                Err(Halt::Err(self.out_of_place(first, window, base)))
            }
        }
    }

    /// Skips a DOCTYPE and goes on to the event after it. The restart point stays at
    /// its start, so a DOCTYPE longer than the window grows the window.
    fn doctype<'b>(
        &mut self,
        open: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        if self.seen_root || self.seen_doctype {
            let what = if self.seen_root {
                "a DOCTYPE after the document element"
            } else {
                "a second DOCTYPE"
            };
            return Err(Halt::Err(Error::syntax(open.start as usize, what)));
        }
        loop {
            match self.pull(window, base, last) {
                Ok(t) if kind_of(t.kind) == K::DocEnd => break,
                Ok(_) => {}
                Err(Halt::Done) => {
                    return Err(Halt::Err(Error::syntax(open.start as usize, "unclosed DOCTYPE")));
                }
                Err(h) => return Err(h),
            }
        }
        self.seen_doctype = true;
        match self.step(window, base, last) {
            Err(Halt::Need) => {
                self.seen_doctype = false;
                Err(Halt::Need)
            }
            other => other,
        }
    }

    // --- the pull machinery ----------------------------------------

    /// The next token, its transition not yet applied, held for [`Self::pull`].
    fn peek(&mut self, window: &[u8], base: u64, last: bool) -> PResult<Tok> {
        if let Some(t) = self.pending {
            return Ok(t);
        }
        match self.engine.scan_step(self.modes.current(), window, base, &mut self.pos, last) {
            Step::Token { kind, start, end } => {
                let t = Tok { kind, start, end };
                self.pending = Some(t);
                Ok(t)
            }
            Step::NeedInput { .. } => Err(Halt::Need),
            Step::Done => Err(Halt::Done),
            Step::Stuck(e) => Err(Halt::Err(Error::from_lex(e))),
        }
    }

    fn pull(
        &mut self,
        window: &[u8],
        base: u64,
        last: bool,
    ) -> PResult<Tok> {
        let t = self.peek(window, base, last)?;
        self.pending = None;
        self.modes.apply(self.engine.transition(t.kind)).map_err(|_| {
            Halt::Err(Error::syntax(t.start as usize, "closes nothing that is open"))
        })?;
        Ok(t)
    }

    fn expect(
        &mut self,
        want: K,
        what: &str,
        window: &[u8],
        base: u64,
        last: bool,
    ) -> PResult<Tok> {
        // EOF inside an unfinished event is not a clean stream end —
        // the differential caught Done escaping as `EventStep::Done`
        // from a truncated tag.
        let t = match self.pull(window, base, last) {
            Ok(t) => t,
            Err(Halt::Done) => {
                return Err(Halt::Err(Error::syntax(
                    self.pos as usize,
                    format!("expected {what}, found end of input"),
                )));
            }
            Err(h) => return Err(h),
        };
        if kind_of(t.kind) != want {
            let found = wstr(window, base, t.start, t.end);
            return Err(Halt::Err(Error::syntax(
                t.start as usize,
                format!("expected {what}, found `{}`", found.escape_debug()),
            )));
        }
        Ok(t)
    }

    // --- the events --------------------------------------------------

    fn start_tag<'b>(
        &mut self,
        lt: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        if self.seen_root && self.stack.is_empty() {
            return Err(Halt::Err(Error::syntax(
                lt.start as usize,
                "content after the document element",
            )));
        }
        let name_tok = self.expect(K::Name, "a name", window, base, last)?;
        let name = wstr(window, base, name_tok.start, name_tok.end);
        let mut attrs: Vec<Attr<'b>> = Vec::new();
        loop {
            let t = match self.pull(window, base, last) {
                Ok(t) => t,
                Err(Halt::Done) => {
                    return Err(Halt::Err(Error::syntax(
                        self.pos as usize,
                        "expected '>' or an attribute, found end of input",
                    )));
                }
                Err(h) => return Err(h),
            };
            match kind_of(t.kind) {
                K::Enter => {
                    self.seen_root = true;
                    self.stack.push((name.to_string(), lt.start));
                    return Ok(EventStep::Event(Event::StartTag {
                        name,
                        attrs,
                        self_closing: false,
                    }));
                }
                K::Empty => {
                    self.seen_root = true;
                    return Ok(EventStep::Event(Event::StartTag {
                        name,
                        attrs,
                        self_closing: true,
                    }));
                }
                K::Name => {
                    let aname = wstr(window, base, t.start, t.end);
                    if attrs.iter().any(|a| a.name == aname) {
                        return Err(Halt::Err(Error::syntax(
                            t.start as usize,
                            format!("duplicate attribute `{aname}`"),
                        )));
                    }
                    self.expect(
                        K::Eq,
                        "'=' after an attribute name",
                        window,
                        base,
                        last,
                    )?;
                    let q = match self.pull(window, base, last) {
                        Ok(q) => q,
                        Err(Halt::Done) => {
                            return Err(Halt::Err(Error::syntax(
                                self.pos as usize,
                                "expected a quoted value, found end of input",
                            )));
                        }
                        Err(h) => return Err(h),
                    };
                    if !matches!(kind_of(q.kind), K::AttrDq | K::AttrSq) {
                        let found = wstr(window, base, q.start, q.end);
                        return Err(Halt::Err(Error::syntax(
                            q.start as usize,
                            format!("expected a quoted value, found `{}`", found.escape_debug()),
                        )));
                    }
                    let quoted = wstr(window, base, q.start, q.end);
                    let value = crate::events::attr_value(quoted, q.start as usize)
                        .map_err(Halt::Err)?;
                    attrs.push(Attr { name: aname, value });
                }
                _ => {
                    let found = wstr(window, base, t.start, t.end);
                    return Err(Halt::Err(Error::syntax(
                        t.start as usize,
                        format!(
                            "expected '>' or an attribute, found `{}`",
                            found.escape_debug()
                        ),
                    )));
                }
            }
        }
    }

    fn end_tag<'b>(
        &mut self,
        ltslash: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        let name_tok = self.expect(K::EndName, "a name", window, base, last)?;
        let name = wstr(window, base, name_tok.start, name_tok.end);
        self.expect(K::End, "'>'", window, base, last)?;
        let Some((open, _open_at)) = self.stack.pop() else {
            return Err(Halt::Err(Error::syntax(
                ltslash.start as usize,
                if self.seen_root {
                    "content after the document element"
                } else {
                    "expected an element"
                },
            )));
        };
        if open != name {
            return Err(Halt::Err(Error::syntax(
                ltslash.start as usize,
                format!(
                    "mismatched end tag: expected `</{open}>`, found `</{name}>`"
                ),
            )));
        }
        Ok(EventStep::Event(Event::EndTag { name }))
    }

    /// One text event per run of `Text` and `Entity` tokens: the window's bytes with
    /// entities decoded. A run with no entity is one `Text` and borrows the window.
    fn text_run<'b>(
        &mut self,
        first: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        if self.stack.is_empty() {
            return Err(Halt::Err(self.out_of_place(first, window, base)));
        }
        let is_run = |t: &Tok| matches!(kind_of(t.kind), K::Text | K::Entity);
        let mut out: Option<String> = None;
        let mut cur = first;
        loop {
            // The stream ending right after text is the caller's error to find next,
            // so it ends the run like any other token that isn't text.
            let next = match self.peek(window, base, last) {
                Ok(t) => t,
                Err(Halt::Done) => Tok { kind: crate::xmllex::K_Closing as usize, start: 0, end: 0 },
                Err(h) => return Err(h),
            };
            if out.is_none() && kind_of(first.kind) == K::Text && !is_run(&next) {
                let text = wstr(window, base, first.start, first.end);
                return Ok(EventStep::Event(Event::Text(Cow::Borrowed(text))));
            }
            let s = out.get_or_insert_with(String::new);
            let tok = wstr(window, base, cur.start, cur.end);
            if kind_of(cur.kind) == K::Entity {
                s.push(
                    crate::events::expand_entity(tok, cur.start as usize).map_err(Halt::Err)?,
                );
            } else {
                s.push_str(tok);
            }
            if !is_run(&next) {
                break;
            }
            cur = self.pull(window, base, last)?;
        }
        Ok(EventStep::Event(Event::Text(Cow::Owned(out.unwrap_or_default()))))
    }

    // --- shape bookkeeping -------------------------------------------

    fn out_of_place(&self, span: Tok, window: &[u8], base: u64) -> Error {
        let found = wstr(window, base, span.start, span.end);
        if self.stack.is_empty() && !self.seen_root {
            Error::syntax(
                span.start as usize,
                format!(
                    "expected an element, found `{}`",
                    found.escape_debug()
                ),
            )
        } else if self.stack.is_empty() {
            Error::syntax(
                span.start as usize,
                format!(
                    "content after the document element, found `{}`",
                    found.escape_debug()
                ),
            )
        } else {
            Error::syntax(
                span.start as usize,
                format!(
                    "expected text or '<', found `{}`",
                    found.escape_debug()
                ),
            )
        }
    }
}

// ---------------------------------------------------------------------
// The library window driver (the rung-3 adapter, first-class): a
// `Read` source through a caller-sized window with the keep-and-grow
// policy spelled once. The lending shape is the contract — each event
// borrows the driver, and the next call's `&mut self` retires it.

/// Streaming events over any byte source (docs/streaming.md): the
/// cursor plus the window, owned here so callers don't write drivers.
///
/// ```no_run
/// # fn main() -> Result<(), parso_xml::Error> {
/// # let xml = parso_xml::Xml::new().unwrap();
/// # let file = std::fs::File::open("doc.xml").expect("open");
/// let mut r = xml.events_reader(file);
/// while let Some(ev) = r.next_event()? {
///     println!("{ev:?}");
/// }
/// # Ok(())
/// # }
/// ```
pub struct ReaderEvents<R> {
    cursor: StreamEvents,
    src: R,
    buf: Vec<u8>,
    /// Stream offset of `buf[0]`.
    base: u64,
    /// Valid bytes in `buf`.
    filled: usize,
    eof: bool,
}

impl Xml {
    /// Streaming events over a byte source: the library window driver
    /// (default 8 KiB — [`ReaderEvents::with_window`] to choose).
    pub fn events_reader<R: std::io::Read>(&self, src: R) -> ReaderEvents<R> {
        ReaderEvents {
            cursor: self.events_stream(),
            src,
            buf: vec![0u8; 8 * 1024],
            base: 0,
            filled: 0,
            eof: false,
        }
    }
}

impl<R: std::io::Read> ReaderEvents<R> {
    /// The stream-absolute cursor position — the `EventSource`
    /// error position.
    pub fn stream_offset(&self) -> usize {
        self.cursor.offset() as usize
    }

    /// The window size — the one policy the caller might reasonably
    /// want to pick (a document of megabyte tokens wants a megabyte
    /// window, or the growth path pays).
    pub fn with_window(mut self, bytes: usize) -> Self {
        self.buf = vec![0u8; bytes.max(64)];
        self
    }

    fn fill(&mut self) -> std::io::Result<()> {
        while self.filled < self.buf.len() && !self.eof {
            let n = self.src.read(&mut self.buf[self.filled..])?;
            if n == 0 {
                self.eof = true;
            } else {
                self.filled += n;
            }
        }
        Ok(())
    }

    /// The next event, borrowing the driver's window (the next call
    /// retires it — copy what you keep).
    ///
    /// The lending shape — an event borrowing this driver's buffer —
    /// cannot run the pump loop and the borrow in one scope under
    /// NLL: the loop's back edge would flow the window borrow into
    /// the next fill. So the pump runs on a throwaway cursor clone
    /// (mutations only, `#![forbid(unsafe_code)]` holds), and the
    /// validated step re-runs on the real cursor as the tail —
    /// deterministic, because a `NeedInput` rewinds the cursor to
    /// the event's start and every other outcome leaves it poised
    /// for this event. The probe costs one extra walk per event,
    /// noise next to the I/O this tier exists for.
    pub fn next_event(&mut self) -> Result<Option<Event<'_>>, Error> {
        self.pump(false)
    }

    /// Moves past a text run that's only literal whitespace. A run with an entity is
    /// always owned, so a borrowed one is one `Text`.
    pub fn skip_blank(&mut self) -> Result<(), Error> {
        self.pump(true).map(|_| ())
    }

    /// With `skip_blank`, stops after such a run, or before anything else without
    /// taking it, and the result is `None` either way. Otherwise takes the next event.
    fn pump(&mut self, skip_blank: bool) -> Result<Option<Event<'_>>, Error> {
        loop {
            self.fill().map_err(|e| {
                Error::custom(format!("reading the source failed: {e}"))
            })?;
            let mut probe = self.cursor.clone();
            match probe.next_event_step(
                &self.buf[..self.filled],
                self.base,
                self.eof,
            ) {
                Ok(EventStep::Event(Event::Text(Cow::Borrowed(t))))
                    if skip_blank && crate::typed::is_blank(t) =>
                {
                    self.cursor = probe;
                    return Ok(None);
                }
                Ok(EventStep::Event(_) | EventStep::Done) if skip_blank => return Ok(None),
                Ok(EventStep::Event(_)) => break,
                // A failure belongs to the event that hits it, which is still to be pulled.
                Err(_) if skip_blank => return Ok(None),
                Ok(EventStep::Done) => return Ok(None),
                Ok(EventStep::NeedInput { carry_from }) => {
                    let keep = (carry_from - self.base) as usize;
                    self.buf.copy_within(keep..self.filled, 0);
                    self.filled -= keep;
                    self.base = carry_from;
                    // Grow when the token outran the window: at eof
                    // with room left, or mid-stream when the slide
                    // kept everything and the fill cannot add —
                    // without the second case a token longer than the
                    // window with bytes still behind it livelocks
                    // (found by audit; no corpus token exceeds the
                    // smallest test window).
                    if (self.eof && self.filled < self.buf.len())
                        || (keep == 0 && self.filled == self.buf.len())
                    {
                        self.buf.resize(self.buf.len() * 2, 0);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        match self.cursor.next_event_step(
            &self.buf[..self.filled],
            self.base,
            self.eof,
        ) {
            Ok(EventStep::Event(ev)) => Ok(Some(ev)),
            _ => unreachable!("the probe validated this exact step"),
        }
    }
}
