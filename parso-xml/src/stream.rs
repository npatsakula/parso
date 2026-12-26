//! The streaming event adapter (docs/streaming.md, rung 2b): the
//! event machine as a **pull over the chunk protocol** — no
//! materialized batch, the caller's window passed per call, every
//! borrow in the signature.
//!
//! The cursor owns no buffer and no byte of the document: tokens are
//! `Step::Token` offsets from [`ByteLexer::scan_step`], events borrow
//! the window the caller handed in (`'b`), and the only owned state
//! is the open-element stack — names of elements still open, which
//! may have started in an earlier window than the one that closes
//! them, so they must outlive any single call.
//!
//! In-progress events restart on [`EventStep::NeedInput`]: maximal
//! munch is a pure function of (bytes, start), and so is an event —
//! the cursor rewinds to the event's start token and re-derives it
//! against the fuller window. Events are short; the re-derivation is
//! bounded by one event's bytes.

use crate::{Attr, Error, Event, Xml};
use parso_core::lex::{ByteLexer, Step};
use std::borrow::Cow;

use crate::{
    K_ATTRDQ, K_ATTRSQ, K_CDATA, K_COMMENT, K_ENTITY, K_EQ, K_GT, K_LT,
    K_LTSLASH, K_PI, K_SLASH, K_SLASHGT, K_WORD,
};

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
pub struct StreamEvents<'h> {
    engine: &'h ByteLexer,
    /// The stream-absolute cursor (scan_step's).
    pos: u64,
    /// One-token pushback (run lookahead, tag tails).
    pending: Option<Tok>,
    /// Open elements (name, the `<` offset) — names owned: a start
    /// tag and its end tag may live in different windows; the offset
    /// is where an unclosed-element error points.
    stack: Vec<(String, u64)>,
    seen_root: bool,
}

impl Xml {
    /// The streaming events pull: `next_event_step` over caller-owned
    /// windows (docs/streaming.md). The resident [`Xml::events`] is
    /// the degenerate one-window case.
    pub fn events_stream(&self) -> StreamEvents<'_> {
        StreamEvents {
            engine: &self.byte_lexer,
            pos: 0,
            pending: None,
            stack: Vec::new(),
            seen_root: false,
        }
    }
}

fn wstr(window: &[u8], base: u64, start: u64, end: u64) -> &str {
    let s = (start - base) as usize;
    let e = (end - base) as usize;
    std::str::from_utf8(&window[s..e])
        .expect("completed tokens are char-aligned")
}

impl<'h> StreamEvents<'h> {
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
        match self.step(window, base, last) {
            Ok(step) => Ok(step),
            Err(Halt::Need) => {
                // Restart the event against the fuller window.
                self.pos = event_start;
                self.pending = None;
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
        match first.kind {
            K_LT => self.start_tag(first, window, base, last),
            K_LTSLASH => self.end_tag(first, window, base, last),
            K_WORD | K_ENTITY | K_EQ | K_SLASH => {
                self.text_run(first, window, base, last)
            }
            K_COMMENT => {
                let body = wstr(window, base, first.start + 4, first.end - 3);
                Ok(EventStep::Event(Event::Comment(body)))
            }
            K_CDATA => {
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
            K_PI => {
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
            _ => Err(Halt::Err(self.out_of_place(first, window, base))),
        }
    }

    // --- the pull machinery ----------------------------------------

    fn pull(
        &mut self,
        window: &[u8],
        base: u64,
        last: bool,
    ) -> PResult<Tok> {
        if let Some(t) = self.pending.take() {
            return Ok(t);
        }
        match self
            .engine
            .scan_step(window, base, &mut self.pos, last)
        {
            Step::Token { kind, start, end } => Ok(Tok { kind, start, end }),
            Step::NeedInput { .. } => Err(Halt::Need),
            Step::Done => Err(Halt::Done),
            Step::Stuck(e) => Err(Halt::Err(Error::from_lex(e))),
        }
    }

    fn expect(
        &mut self,
        want: usize,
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
        if t.kind != want {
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
        let name_tok = self.expect(K_WORD, "a name", window, base, last)?;
        let name = wstr(window, base, name_tok.start, name_tok.end);
        let mut attrs: Vec<Attr<'b>> = Vec::new();
        loop {
            let t = match self.pull(window, base, last) {
                Ok(t) => t,
                Err(Halt::Done) => {
                    return Err(Halt::Err(Error::syntax(
                        self.pos as usize,
                        "expected an attribute, '>' or '/>', \
                         found end of input",
                    )));
                }
                Err(h) => return Err(h),
            };
            match t.kind {
                K_GT => {
                    self.seen_root = true;
                    self.stack.push((name.to_string(), lt.start));
                    return Ok(EventStep::Event(Event::StartTag {
                        name,
                        attrs,
                        self_closing: false,
                    }));
                }
                K_SLASHGT => {
                    self.seen_root = true;
                    return Ok(EventStep::Event(Event::StartTag {
                        name,
                        attrs,
                        self_closing: true,
                    }));
                }
                K_WORD => {
                    let aname = wstr(window, base, t.start, t.end);
                    if attrs.iter().any(|a| a.name == aname) {
                        return Err(Halt::Err(Error::syntax(
                            t.start as usize,
                            format!("duplicate attribute `{aname}`"),
                        )));
                    }
                    self.expect(
                        K_EQ,
                        "'=' between an attribute name and value",
                        window,
                        base,
                        last,
                    )?;
                    let q = self.pull(window, base, last)?;
                    if !matches!(q.kind, K_ATTRDQ | K_ATTRSQ) {
                        return Err(Halt::Err(Error::syntax(
                            q.start as usize,
                            "expected a quoted attribute value",
                        )));
                    }
                    let quoted = wstr(window, base, q.start, q.end);
                    let value = crate::attr_value(quoted, q.start as usize)
                        .map_err(Halt::Err)?;
                    attrs.push(Attr { name: aname, value });
                }
                _ => {
                    let found = wstr(window, base, t.start, t.end);
                    return Err(Halt::Err(Error::syntax(
                        t.start as usize,
                        format!(
                            "expected an attribute, '>' or '/>', found \
                             `{}`",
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
        let name_tok = self.expect(K_WORD, "a name", window, base, last)?;
        let name = wstr(window, base, name_tok.start, name_tok.end);
        self.expect(K_GT, "'>'", window, base, last)?;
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

    /// The text run, tier-two borrowing fused: the verbatim prefix
    /// borrows the window until an entity decodes or a gap wider than
    /// one space normalizes, then the prefix seeds the builder and the
    /// run continues — one pass, no double iteration (the resident
    /// walker's fused probe, streamed).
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
        let run_start = first.start;
        let mut verbatim = first.kind != K_ENTITY;
        let mut v_end = first.end;
        let mut acc: Option<String> = None;
        let mut cur = first;
        let mut prev_end = first.start; // leading whitespace: dropped
        loop {
            if !verbatim && acc.is_none() {
                acc = Some(String::new());
            }
            if let Some(s) = acc.as_mut() {
                if prev_end < cur.start {
                    s.push(' '); // a whitespace gap: one space
                }
                if cur.kind == K_ENTITY {
                    let tok = wstr(window, base, cur.start, cur.end);
                    s.push(
                        crate::expand_entity(tok, cur.start as usize)
                            .map_err(Halt::Err)?,
                    );
                } else {
                    // Word bytes, and the bare `=`/`/`: verbatim.
                    s.push_str(wstr(window, base, cur.start, cur.end));
                }
            }
            prev_end = cur.end;
            let next = self.pull(window, base, last)?;
            if !matches!(next.kind, K_WORD | K_ENTITY | K_EQ | K_SLASH) {
                self.pending = Some(next);
                break;
            }
            if verbatim {
                let wide_gap = prev_end < next.start && {
                    let gap =
                        &window[(prev_end - base) as usize..(next.start - base) as usize];
                    gap != b" "
                };
                if next.kind == K_ENTITY || wide_gap {
                    // The prefix borrows until here; from here, build.
                    let prefix = wstr(window, base, run_start, v_end);
                    let mut s =
                        String::with_capacity(prefix.len() + 8);
                    s.push_str(prefix);
                    acc = Some(s);
                    verbatim = false;
                } else {
                    v_end = next.end;
                }
            }
            cur = next;
        }
        let text = if verbatim {
            let slice = wstr(window, base, run_start, v_end);
            Cow::Borrowed(slice)
        } else {
            Cow::Owned(acc.expect("the build path seeds the accumulator"))
        };
        Ok(EventStep::Event(Event::Text(text)))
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
