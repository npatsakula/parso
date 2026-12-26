//! XML events pulled from a document that arrives in pieces
//! (docs/streaming.md): [`StreamEvents`] is given the caller's window on
//! each call and keeps no buffer, and [`ReaderEvents`] reads from any
//! `std::io::Read` through a window it owns.
//!
//! The cursor owns no buffer and no byte of the document: tokens are
//! `Step::Token` offsets from [`LexIr::scan_step`], events borrow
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
use parso_core::ir::LexIr;
use parso_core::modes::{ModeStack, Transition};
use std::borrow::Cow;

use crate::syntax::{self, st, Next, Place};
use crate::checks;

/// The kind of a fetched token, for a choice; the end of input is the
/// kind no production has.
#[inline(always)]
fn kind(t: Option<Tok>) -> u8 {
    t.map_or(parso_core::source::TK_END, |t| t.kind as u8)
}

/// Reads the fetched token `$t` at the position `$at`: the token with
/// what the step gives, or the walk's error for a token the position
/// refuses, the end of input being one.
macro_rules! accept {
    ($self:ident, $at:expr, $t:expr, $window:expr, $base:expr) => {{
        let at = $at;
        let t: Option<Tok> = $t;
        match at.accept(syntax::held(t.map(|t| t.kind as u8))) {
            Ok(next) => (t.expect("no position accepts the end of input"), next),
            Err((refused, _)) => return Err($self.refused(refused.words, t, $window, $base)),
        }
    }};
}

/// What [`StreamEvents::next_event_step`] returns: an event borrowing
/// the window, a request for more bytes, or the end of the document.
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

/// What [`StreamEvents::rewind`] restores: the walk before one event.
#[derive(Clone, Copy)]
struct Mark {
    pos: u64,
    pending: Option<Tok>,
    seen_root: bool,
    seen_doctype: bool,
    stack_len: usize,
    /// The innermost open element, which an end tag pops.
    top: Option<(usize, u64)>,
    names_len: usize,
}

/// Why an in-event pull stopped.
enum Halt {
    Need,
    Done,
    Err(Error),
}

type PResult<T> = Result<T, Halt>;

/// A cursor that returns XML events from windows the caller passes in.
/// Made by [`Xml::events_stream`]; it borrows nothing from the handle.
#[derive(Clone)]
pub struct StreamEvents {
    engine: &'static LexIr,
    /// The stream-absolute cursor (scan_step's).
    pos: u64,
    /// The mode the next token lexes in. A token's transition applies when it's taken,
    /// so a pushed-back token hasn't moved it.
    modes: ModeStack,
    /// The depth and the mode of `modes` at the start of the event in
    /// progress, for a restart ([`restore`]).
    event_modes: (usize, usize),
    /// One-token pushback (run lookahead).
    pending: Option<Tok>,
    /// The names of the open elements, one after another: a start tag
    /// and its end tag may live in different windows, so they are kept.
    /// Those of the open elements are `names[..names_len]`; an end tag
    /// leaves its name's bytes behind until the next start tag, so that
    /// a walk rewound over it ([`Mark`]) has them still.
    names: String,
    names_len: usize,
    /// Open elements: where each's name starts in `names`, and the `<`
    /// offset, where an unclosed-element error points.
    stack: Vec<(usize, u64)>,
    seen_root: bool,
    seen_doctype: bool,
    /// The handle's nesting limit, as the resident walk keeps it.
    max_depth: u32,
}

impl Xml {
    /// The streaming events pull: `next_event_step` over caller-owned
    /// windows (docs/streaming.md). The resident [`Xml::events`] is
    /// the degenerate one-window case.
    pub fn events_stream(&self) -> StreamEvents {
        StreamEvents {
            engine: &crate::grammar::xmllex::IR,
            pos: 0,
            modes: ModeStack::new(),
            event_modes: (0, 0),
            pending: None,
            names: String::new(),
            names_len: 0,
            stack: Vec::new(),
            seen_root: false,
            seen_doctype: false,
            max_depth: self.max_depth,
        }
    }
}

/// `modes` as they were at `(depth, mode)`, the start of an event. An
/// event moves them one level at most, a start tag pushing one and an end
/// tag popping one (a DOCTYPE pushes and pops above), and changes no mode
/// under the one it started in, so the depth and the mode there are all
/// a restart needs: a copy of the stack would be as deep as the document.
fn restore(modes: &mut ModeStack, (depth, mode): (usize, usize)) {
    while modes.depth() > depth {
        let _ = modes.apply(Transition::Pop);
    }
    debug_assert!(modes.depth() + 1 >= depth, "an event pops one mode at most");
    let _ = modes.apply(if modes.depth() < depth { Transition::Push(mode) } else { Transition::Goto(mode) });
}

/// A token's text. The lexer's classes take any byte past ASCII as
/// part of a name or a text, so a token's bytes are UTF-8 only once
/// they are checked here.
fn wstr(window: &[u8], base: u64, start: u64, end: u64) -> PResult<&str> {
    let s = (start - base) as usize;
    let e = (end - base) as usize;
    std::str::from_utf8(&window[s..e]).map_err(|e| Halt::Err(not_utf8(start as usize + e.valid_up_to())))
}

#[cold]
fn not_utf8(at: usize) -> Error {
    Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8")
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
        self.event_modes = (self.modes.depth(), self.modes.current());
        if self.pos == 0 && self.pending.is_none() {
            // A UTF-8 byte order mark before the document is passed
            // over, as the resident walk passes it.
            match crate::events::bom_len(window) {
                Some(len) => self.pos = len as u64,
                None if !last => return Ok(EventStep::NeedInput { carry_from: 0 }),
                None => {}
            }
        }
        let event_start =
            self.pending.map_or(self.pos, |t| t.start).min(self.pos);
        match self.step(window, base, last) {
            Ok(step) => Ok(step),
            Err(Halt::Need) => {
                // Restart the event against the fuller window.
                self.pos = event_start;
                self.pending = None;
                restore(&mut self.modes, self.event_modes);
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
                    return Err(Halt::Err(Error::unexpected(self.pos as usize, ["an element"], None)));
                }
                if let Some(&(from, at)) = self.stack.last() {
                    let (name, at) = (&self.names[from..self.names_len], at as usize);
                    return Err(Halt::Err(Error::unclosed(self.pos as usize, format!("element `{name}`"), Some(at..at + 1 + name.len()))));
                }
                return Err(Halt::Done);
            }
            Err(h) => return Err(h),
        };
        let place = self.place();
        match syntax::next(place, first.kind as u8) {
            Some(Next::Start) => self.start_tag(first, window, base, last),
            Some(Next::End) => self.end_tag(first, window, base, last),
            Some(Next::Run) => self.text_run(first, window, base, last),
            Some(Next::Comment) => {
                let body = wstr(window, base, first.start + 4, first.end - 3)?;
                Ok(EventStep::Event(Event::Comment(body)))
            }
            Some(Next::Cdata) => {
                let body = wstr(window, base, first.start + 9, first.end - 3)?;
                Ok(EventStep::Event(Event::Cdata(body)))
            }
            Some(Next::Pi) => match checks::pi_parts(wstr(window, base, first.start + 2, first.end - 2)?) {
                Some((target, data)) => Ok(EventStep::Event(Event::PI { target, data })),
                None => Err(Halt::Err(Error::at(first.start as usize, checks::no_pi_target()))),
            },
            Some(Next::Doctype) => self.doctype(first, window, base, last),
            None => {
                let text = wstr(window, base, first.start, first.end)?;
                Err(Halt::Err(Error::at(first.start as usize, syntax::refused(place, first.kind as u8, text))))
            }
        }
    }

    /// Where the walk stands, for [`Self::rewind`] to come back to.
    fn mark(&self) -> Mark {
        let (stack_len, top) = (self.stack.len(), self.stack.last().copied());
        Mark { pos: self.pos, pending: self.pending, seen_root: self.seen_root, seen_doctype: self.seen_doctype, stack_len, top, names_len: self.names_len }
    }

    /// Back to `m`, taken just before the last [`Self::next_event_step`]:
    /// one event moves the stack by one element at most, and the name
    /// of an element it closed is still in `names`.
    fn rewind(&mut self, m: Mark) {
        (self.pos, self.pending, self.seen_root, self.seen_doctype) = (m.pos, m.pending, m.seen_root, m.seen_doctype);
        restore(&mut self.modes, self.event_modes);
        self.stack.truncate(m.stack_len);
        if let Some(top) = m.top.filter(|_| self.stack.len() < m.stack_len) {
            self.stack.push(top);
        }
        self.names_len = m.names_len;
    }

    /// Where in the document the next token stands.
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

    /// Skips a DOCTYPE and goes on to the event after it. The restart point stays at
    /// its start, so a DOCTYPE longer than the window grows the window.
    fn doctype<'b>(
        &mut self,
        open: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        match syntax::doctype(open, |t| t.kind as u8, || self.fetch(window, base, last))? {
            Ok(_whole) => {}
            Err((_, None)) => {
                let at = open.start as usize;
                return Err(Halt::Err(Error::unclosed(self.pos as usize, "a DOCTYPE", Some(at..at + 9))));
            }
            Err((words, found)) => return Err(self.refused(words, found, window, base)),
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
            Step::Stuck(e) => Err(Halt::Err(parso_core::syntax::Lexing::into_syntax(e, 0))),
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
        self.modes.apply(self.engine.then(t.kind)).map_err(|_| {
            Halt::Err(Error::syntax(t.start as usize, "a token", "a close of nothing open"))
        })?;
        Ok(t)
    }

    /// A fetch inside an event: the token, or `None` where the input
    /// ends, which no event in progress survives but the step that reads
    /// there is the one to say so.
    fn fetch(&mut self, window: &[u8], base: u64, last: bool) -> PResult<Option<Tok>> {
        match self.pull(window, base, last) {
            Ok(t) => Ok(Some(t)),
            // EOF inside an unfinished event is not a clean stream end —
            // the differential caught Done escaping as `EventStep::Done`
            // from a truncated tag.
            Err(Halt::Done) => Ok(None),
            Err(h) => Err(h),
        }
    }

    /// The error for a token a step refused: what the grammar wanted
    /// there, and what stood there.
    #[cold]
    fn refused(&self, words: &str, found: Option<Tok>, window: &[u8], base: u64) -> Halt {
        Halt::Err(match found {
            Some(t) => {
                let text = match wstr(window, base, t.start, t.end) {
                    Ok(text) => text,
                    Err(halt) => return halt,
                };
                let found = crate::Found::Text(text.escape_debug().to_string());
                Error::unexpected(t.start as usize, [words.to_string()], Some(found))
            }
            None => Error::unexpected(self.pos as usize, [words.to_string()], None),
        })
    }

    // --- the events --------------------------------------------------

    /// `'<' tag` from after the `<`: `Name attrs close`, up to the `>` that
    /// opens the content or the `/>` that ends the element. Nothing of the
    /// walk changes until the tag is whole, so a tag cut by the window is
    /// read again from its `<`.
    fn start_tag<'b>(
        &mut self,
        lt: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        let (name_tok, (_, after_name)) =
            accept!(self, st::begin_tag().only().enter().only(), self.fetch(window, base, last)?, window, base);
        let name = wstr(window, base, name_tok.start, name_tok.end)?;
        let mut attrs: Vec<Attr<'b>> = Vec::new();
        let mut before = after_name.enter();
        let open = loop {
            let t = self.fetch(window, base, last)?;
            match before.choose(kind(t)) {
                Ok(st::Choice_attrs::cons(attr)) => {
                    let (t, (_, eq)) = accept!(self, attr.enter().only().enter().only(), t, window, base);
                    let aname = wstr(window, base, t.start, t.end)?;
                    if checks::among_first(&attrs, aname) {
                        return Err(Halt::Err(Error::at(t.start as usize, checks::duplicate(aname))));
                    }
                    let (_, value) = accept!(self, eq, self.fetch(window, base, last)?, window, base);
                    let q = self.fetch(window, base, last)?;
                    let (q, (_, rest)) = match value.enter().choose(kind(q)) {
                        Ok(st::Choice_value::dq(quoted)) => accept!(self, quoted, q, window, base),
                        Ok(st::Choice_value::sq(quoted)) => accept!(self, quoted, q, window, base),
                        Err(refused) => return Err(self.refused(refused.words, q, window, base)),
                    };
                    let quoted = wstr(window, base, q.start, q.end)?;
                    let value = crate::events::attr_value(quoted, q.start as usize).map_err(Halt::Err)?;
                    attrs.push(Attr { name: aname, value });
                    before = rest.enter();
                }
                Ok(st::Choice_attrs::nil(close)) => match close.enter().choose(kind(t)) {
                    Ok(st::Choice_close::pair(gt)) => break Some(accept!(self, gt.enter().only().enter().only(), t, window, base).1),
                    Ok(st::Choice_close::empty(slash)) => {
                        let _whole: st::Root = accept!(self, slash.enter().only(), t, window, base).1;
                        break None;
                    }
                    Err(refused) => return Err(self.refused(refused.words, t, window, base)),
                },
                Err(refused) => return Err(self.refused(refused.words, t, window, base)),
            }
        };
        if attrs.len() > checks::FIRST {
            if let Some((_, name)) = checks::repeated_late(attrs.iter().map(|a| a.name)) {
                let at = base + (name.as_ptr() as usize - window.as_ptr() as usize) as u64;
                return Err(Halt::Err(Error::at(at as usize, checks::duplicate(name))));
            }
        }
        self.seen_root = true;
        let self_closing = open.is_none();
        // The place inside the element isn't kept: this walk is copied
        // to look an event ahead, and a place can't be.
        if let Some(_inside) = open {
            if self.stack.len() >= self.max_depth as usize {
                return Err(Halt::Err(Error::at(lt.start as usize, checks::too_deep(self.max_depth))));
            }
            self.names.truncate(self.names_len);
            self.stack.push((self.names_len, lt.start));
            self.names.push_str(name);
            self.names_len = self.names.len();
        }
        Ok(EventStep::Event(Event::StartTag { name, attrs, self_closing }))
    }

    /// The end of the innermost open element: `'</' EndName '>'` from the
    /// place after the element's content, which this walk says it is at.
    /// The batch walk is handed that place by the start tag; this one is
    /// copied to look an event ahead and can keep no place.
    fn end_tag<'b>(
        &mut self,
        ltslash: Tok,
        window: &'b [u8],
        base: u64,
        last: bool,
    ) -> PResult<EventStep<'b>> {
        let (_, at) = accept!(self, syntax::Closing::resumed(), Some(ltslash), window, base);
        let (name_tok, (_, at)) = accept!(self, at, self.fetch(window, base, last)?, window, base);
        let name = wstr(window, base, name_tok.start, name_tok.end)?;
        let _whole: st::Root = accept!(self, at, self.fetch(window, base, last)?, window, base).1;
        let (from, _open_at) = self.stack.pop().expect("an end tag is content, so an element is open");
        let open = &self.names[from..self.names_len];
        if open != name {
            return Err(Halt::Err(Error::at(ltslash.start as usize, checks::mismatched(open, name))));
        }
        self.names_len = from;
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
        let is_run = |t: &Option<Tok>| t.is_some_and(|t| syntax::run_goes_on(t.kind as u8));
        let mut out: Option<String> = None;
        let mut cur = first;
        loop {
            // The stream ending right after text is the caller's error to find next,
            // so it ends the run like any other token that isn't text.
            let next = match self.peek(window, base, last) {
                Ok(t) => Some(t),
                Err(Halt::Done) => None,
                Err(h) => return Err(h),
            };
            if out.is_none() && !syntax::is_entity(first.kind as u8) && !is_run(&next) {
                let text = wstr(window, base, first.start, first.end)?;
                return Ok(EventStep::Event(Event::Text(Cow::Borrowed(text))));
            }
            let s = out.get_or_insert_with(String::new);
            let tok = wstr(window, base, cur.start, cur.end)?;
            if syntax::is_entity(cur.kind as u8) {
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
}

// ---------------------------------------------------------------------
// The window driver: a `Read` source through a caller-sized window with
// the keep-and-grow policy spelled once. The lending shape is the contract — each event
// borrows the driver, and the next call's `&mut self` retires it.

/// Streaming events over any byte source (docs/streaming.md): the
/// cursor plus the window, owned here so callers don't write drivers.
///
/// ```
/// # fn main() -> Result<(), parso_xml::Error> {
/// let xml = parso_xml::Xml::new();
/// // Any `std::io::Read`: a file, a socket, or bytes in memory.
/// let mut r = xml.events_reader(&b"<a x='1'>hi</a>"[..]);
/// let mut events = 0;
/// while let Some(ev) = r.next_event()? {
///     println!("{ev:?}");
///     events += 1;
/// }
/// assert_eq!(events, 3);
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
    /// The most the window may grow to, [`ReaderEvents::with_max_window`].
    max_window: usize,
}

/// What [`ReaderEvents`] grows its window to at most by default: a
/// token longer than this, a text run or a comment, is refused.
pub const DEFAULT_MAX_WINDOW: usize = 64 * 1024 * 1024;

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
            max_window: DEFAULT_MAX_WINDOW,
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

    /// The most the window grows to when an event outruns it, by
    /// default [`DEFAULT_MAX_WINDOW`]: an event that needs more is
    /// refused, where it would hold the whole of an endless token.
    pub fn with_max_window(mut self, bytes: usize) -> Self {
        self.max_window = bytes;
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
    /// the next fill. So the pump probes the cursor and rewinds it to a
    /// `Mark` (`#![forbid(unsafe_code)]` holds; a clone would copy the
    /// open names, quadratic in a deep document), and the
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
            let mark = self.cursor.mark();
            let step = self.cursor.next_event_step(
                &self.buf[..self.filled],
                self.base,
                self.eof,
            );
            if matches!(step, Ok(EventStep::Event(Event::Text(Cow::Borrowed(t)))) if skip_blank && crate::typed::is_blank(t)) {
                return Ok(None);
            }
            self.cursor.rewind(mark);
            match step {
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
                        if self.buf.len() >= self.max_window {
                            return Err(Error::limit(carry_from as usize, "bytes of an event", self.max_window));
                        }
                        let grown = (self.buf.len() * 2).min(self.max_window);
                        self.buf.resize(grown, 0);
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
