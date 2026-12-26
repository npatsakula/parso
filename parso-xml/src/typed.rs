//! The typed layer (docs/typed.md, rungs 1–2 as an experiment): typed
//! reads over the event streams, resident or streaming — the same
//! `ReadXml` works over either, which is the architecture's proof.
//!
//! Two decisions carry the file:
//!
//! * **Two phases, enforced by borrows.** XML's head/body shape maps
//!   to `head()` (attributes, borrowed from the pulled event — no
//!   pulls while it lives; the borrow checker enforces it) and
//!   `body()` (the pulling cursor). The self-reference that sinks
//!   naive designs — attributes borrowing the window while children
//!   need the next pull — cannot even be written here.
//! * **Lending pulls, owned handoffs.** `text()` borrows the driver;
//!   everything crossing a pull boundary is owned. One deliberate
//!   divergence from the note's deser aspirations, recorded here:
//!   value adapters compose as types (`HeadValue`), but *structure*
//!   composes as cursor methods (`element`, `elements`, `text`) —
//!   repeated children carry a tag name, which a `Vec<T>` cannot
//!   know. If a derive later wants `Vec<Book>`, it lowers to
//!   `elements` calls, not to a `ReadXml for Vec`.

use crate::{Attr, Error, Event, Events};
use std::borrow::Cow;

// ---------------------------------------------------------------------
// The source trait: resident and streaming, one interface.

/// One event at a time — the resident walker and the streaming driver
/// both implement it; the typed layer works over either.
pub trait EventSource {
    fn next_event(&mut self) -> Result<Option<Event<'_>>, Error>;
    /// Moves past a text run that's only literal whitespace, the indentation a typed read
    /// doesn't care about. `&#32;` was written on purpose, so a run with a reference stays.
    fn skip_blank(&mut self) -> Result<(), Error>;
    /// A stream-absolute position for errors (the next token's start,
    /// or the end of input).
    fn offset(&self) -> usize;
}

pub(crate) fn is_blank(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
}

impl<'a> EventSource for Events<'a> {
    fn next_event(&mut self) -> Result<Option<Event<'_>>, Error> {
        Events::next_event(self)
    }
    fn skip_blank(&mut self) -> Result<(), Error> {
        Events::skip_blank(self)
    }
    fn offset(&self) -> usize {
        self.byte_offset()
    }
}

impl<R: std::io::Read> EventSource for crate::ReaderEvents<R> {
    fn next_event(&mut self) -> Result<Option<Event<'_>>, Error> {
        crate::ReaderEvents::next_event(self)
    }
    fn skip_blank(&mut self) -> Result<(), Error> {
        crate::ReaderEvents::skip_blank(self)
    }
    fn offset(&self) -> usize {
        self.stream_offset()
    }
}

// ---------------------------------------------------------------------
// The head phase.

/// The open element's head: name and attributes, borrowed from the
/// pulled event — valid for the head phase only.
pub struct ElementHead<'e> {
    pub name: &'e str,
    /// The `<` offset — state that wants it (the `Any` capture) takes
    /// it owned across the phases.
    pub at: usize,
    attrs: &'e [Attr<'e>],
}

impl<'e> ElementHead<'e> {
    pub fn attr(&self, name: &str) -> Option<&'e Attr<'e>> {
        self.attrs.iter().find(|a| a.name == name)
    }

    /// A required attribute, typed.
    pub fn require<T: HeadValue>(&self, name: &str) -> Result<T, Error> {
        let a = self
            .attr(name)
            .ok_or_else(|| Error::custom(format!("missing attribute `{name}`")))?;
        T::parse_attr(&a.value)
    }

    /// An optional attribute, typed.
    pub fn optional<T: HeadValue>(
        &self,
        name: &str,
    ) -> Result<Option<T>, Error> {
        match self.attr(name) {
            None => Ok(None),
            Some(a) => T::parse_attr(&a.value).map(Some),
        }
    }
}

/// Attribute-value parsing — the primitive side of the head phase.
pub trait HeadValue: Sized {
    fn parse_attr(value: &str) -> Result<Self, Error>;
}

fn value_err(value: &str, what: &str) -> Error {
    Error::custom(format!("invalid value `{value}`: {what}"))
}

macro_rules! head_value_via_from_str {
    ($($t:ty),*) => {$(
        impl HeadValue for $t {
            fn parse_attr(value: &str) -> Result<Self, Error> {
                value
                    .parse::<$t>()
                    .map_err(|_| value_err(value, "cannot parse"))
            }
        }
    )*};
}
head_value_via_from_str!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32, f64, bool);

impl HeadValue for String {
    fn parse_attr(value: &str) -> Result<Self, Error> {
        Ok(value.to_string())
    }
}

// ---------------------------------------------------------------------
// The typed reader trait: head then body.

/// A type that reads itself from one element: attributes in `head`
/// (no pulls — the head is borrowed), children in `body` (the pulling
/// cursor). `closed` says the element was self-closing — text readers
/// error there rather than inventing an empty value.
pub trait ReadXml: Sized {
    type State;
    fn head(_head: &ElementHead<'_>) -> Result<Self::State, Error>;
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        state: Self::State,
        closed: bool,
    ) -> Result<Self, Error>;
}

// ---------------------------------------------------------------------
// The driver.

struct PathSeg<'p> {
    tag: &'p str,
    index: Option<usize>,
}

/// The typed driver over any [`EventSource`].
pub struct Typed<'p, S> {
    src: S,
    /// The path segments borrow the caller's tag literals (derived
    /// code passes 'static strings) — the first draft allocated a
    /// String per element for a path only errors ever read, ~36k
    /// allocations on the bench document (the perf gate found it).
    path: Vec<PathSeg<'p>>,
    /// A body consumed the enclosing end tag (via `elements`);
    /// `element_at` must not expect it again.
    end_consumed: bool,
}

/// `at byte N (path: a.b[2])` — rendered only on errors.
fn err_at(path: &[PathSeg<'_>], offset: usize, what: impl std::fmt::Display) -> Error {
    let mut p = String::new();
    for seg in path {
        if !p.is_empty() {
            p.push('.');
        }
        p.push_str(&seg.tag);
        if let Some(i) = seg.index {
            p.push_str(&format!("[{i}]"));
        }
    }
    if p.is_empty() {
        Error::syntax(offset, what.to_string())
    } else {
        Error::syntax(offset, format!("{what} (path: {p})"))
    }
}

/// Head-phase errors arrive without an offset — anchor them at the
/// element's start, the path rendered (the differential caught the
/// first draft dropping it: `invalid value \`x\`` with no
/// `(path: library.book[0])`).
fn anchor(path: &[PathSeg<'_>], at: usize, e: Error) -> Error {
    if e.is_syntax() {
        e
    } else {
        err_at(path, at, e.to_string())
    }
}

impl<'p, S: EventSource> Typed<'p, S> {
    pub fn new(src: S) -> Self {
        Typed { src, path: Vec::new(), end_consumed: false }
    }

    /// The source, returned — readers that finish early hand it back.
    pub fn into_source(self) -> S {
        self.src
    }

    /// The current path (tests and error rendering).
    pub fn error_here(&self, what: impl std::fmt::Display) -> Error {
        err_at(&self.path, self.src.offset(), what)
    }

    /// Reads one `<want>…</want>` (or `<want/>`) element as `T`.
    ///
    /// The two phases are visible here as borrows: the head runs
    /// while the pulled event lives (the `path` field is disjoint
    /// from the source, so errors still render), the event is dropped
    /// to release the source, and only then does the body pull.
    pub fn element<T: ReadXml>(&mut self, want: &'p str) -> Result<T, Error> {
        let Typed { src, path, .. } = self;
        // At the root, comments and processing instructions are the
        // prolog — skipped, not errors (the bench document opens with
        // an xml declaration and a comment). The pull lives inside
        // the loop: the first non-prolog event is the one read.
        let (ev, at) = loop {
            src.skip_blank()?;
            let at = src.offset();
            let e = match src.next_event() {
                Ok(Some(e)) => e,
                Ok(None) => {
                    return Err(err_at(path, at,
                        format!("expected <{want}>, found end of input")))
                }
                Err(e) => return Err(e),
            };
            match e {
                Event::Comment(_) | Event::PI { .. } if path.is_empty() => continue,
                other => break (other, at),
            }
        };
        let Event::StartTag { name, attrs, self_closing } = &ev else {
            return Err(err_at(path, at,
                format!("expected <{want}>, found {ev:?}")));
        };
        if *name != want {
            return Err(err_at(path, at,
                format!("expected <{want}>, found <{name}>")));
        }
        path.push(PathSeg { tag: want, index: None });
        let state = match T::head(&ElementHead { name, at, attrs }) {
            Ok(st) => st,
            Err(e) => {
                // anchor before the pop: the failing element belongs
                // in its own error's path
                let anchored = anchor(path, at, e);
                path.pop();
                return Err(anchored);
            }
        };
        // `ev`'s borrow of the source ends at its last use above (the
        // head); NLL releases it, and the destructure bindings die
        // unused — `self` is whole for the body.
        let sc = *self_closing;
        let v = Self::body_and_end::<T>(self, state, sc, want);
        self.path.pop();
        v
    }

    /// Body phase plus the end tag.
    fn body_and_end<T: ReadXml>(
        &mut self,
        state: T::State,
        self_closing: bool,
        want: &str,
    ) -> Result<T, Error> {
        let v = T::body(self, state, self_closing)?;
        let ate = std::mem::take(&mut self.end_consumed);
        if !self_closing && !ate {
            self.src.skip_blank()?;
            let at = self.src.offset();
            match self.src.next_event() {
                Ok(Some(Event::EndTag { name })) if name == want => {}
                Ok(Some(other)) => {
                    self.path.pop();
                    return Err(err_at(&self.path, at,
                        format!("expected </{want}>, found {other:?}")));
                }
                Ok(None) => {
                    self.path.pop();
                    return Err(err_at(&self.path, at,
                        format!("expected </{want}>, found end of input")));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(v)
    }

    /// The raw next event with its stream-absolute offset (lending)
    /// — the escape hatch for content the typed methods do not shape:
    /// CDATA adapters, and rung 3's span-preserving `Any` capture.
    pub fn next_raw_at(
        &mut self,
    ) -> Result<Option<(Event<'_>, usize)>, Error> {
        let at = self.src.offset();
        match self.src.next_event()? {
            Some(e) => Ok(Some((e, at))),
            None => Ok(None),
        }
    }

    /// The element's text (lending — borrowed until the next pull).
    pub fn text(&mut self) -> Result<Cow<'_, str>, Error> {
        // The returned text borrows the source (lending); the error
        // arms need only the disjoint path field.
        let Typed { src, path, .. } = self;
        src.skip_blank()?;
        let at = src.offset();
        match src.next_event() {
            Ok(Some(Event::Text(t))) => Ok(t),
            Ok(Some(other)) => Err(err_at(path, at,
                format!("expected text, found {other:?}"))),
            Ok(None) => Err(err_at(path, at,
                "expected text, found end of input")),
            Err(e) => Err(e),
        }
    }

    /// Repeated `<tag>` children until the enclosing element's end
    /// tag, consumed here — the enclosing `element` tolerates that.
    /// The head/body discipline is `element`'s, inlined: the event
    /// lives for the head, the source frees for the body.
    pub fn elements<T: ReadXml>(&mut self, tag: &'p str) -> Result<Vec<T>, Error> {
        let mut out = Vec::new();
        // The repeat index rides each CHILD segment (library.book[2],
        // deser's listeners[1].port) — not the parent.
        let mut index = 0usize;
        loop {
            let Typed { src, path, end_consumed } = self;
            src.skip_blank()?;
            let at = src.offset();
            let ev = match src.next_event() {
                Ok(Some(e)) => e,
                Ok(None) => {
                    return Err(err_at(path, at,
                        "expected the end tag, found end of input"))
                }
                Err(e) => return Err(e),
            };
            match ev {
                Event::StartTag { name, attrs, self_closing } => {
                    if name != tag {
                        return Err(err_at(path, at, format!(
                            "expected <{tag}> or the end tag, found <{name}>")));
                    }
                    path.push(PathSeg {
                        tag,
                        index: Some(index),
                    });
                    index += 1;
                    let state =
                        match T::head(&ElementHead {
                            name,
                            at,
                            attrs: &attrs[..],
                        }) {
                            Ok(st) => st,
                            Err(e) => {
                                let anchored = anchor(path, at, e);
                                path.pop();
                                return Err(anchored);
                            }
                        };
                    // the event's borrow ends with the head; self is
                    // whole again
                    let sc = self_closing;
                    let v = Self::body_and_end::<T>(
                        self, state, sc, tag,
                    );
                    self.path.pop();
                    out.push(v?);
                }
                Event::EndTag { .. } => {
                    *end_consumed = true;
                    return Ok(out);
                }
                other => {
                    return Err(err_at(path, at,
                        format!("unexpected {other:?}")))
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Primitives: text-bodied elements.

macro_rules! text_element_via_from_str {
    ($($t:ty),*) => {$(
        impl ReadXml for $t {
            type State = ();
            fn head(_: &ElementHead<'_>) -> Result<(), Error> {
                Ok(())
            }
            fn body<S: EventSource>(
                cur: &mut Typed<S>,
                (): (),
                closed: bool,
            ) -> Result<Self, Error> {
                if closed {
                    return Err(cur.error_here("expected text, element was self-closing"));
                }
                let t = cur.text()?;
                let parsed: Result<$t, _> = t.parse();
                match parsed {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        // the message while `t` still borrows; the
                        // error after its last use
                        let msg =
                            format!("invalid value `{t}`: cannot parse");
                        Err(cur.error_here(msg))
                    }
                }
            }
        }
    )*};
}
text_element_via_from_str!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32, f64, bool);

impl ReadXml for String {
    type State = ();
    fn head(_: &ElementHead<'_>) -> Result<(), Error> {
        Ok(())
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        (): (),
        closed: bool,
    ) -> Result<Self, Error> {
        if closed {
            return Err(cur.error_here("expected text, element was self-closing"));
        }
        Ok(cur.text()?.into_owned())
    }
}


/// An element whose body is one verbatim block — CDATA (or plain
/// text). The escape hatch as a type: the lending ceremony (owned
/// outcome per pull) lives here, once, instead of in every reader
/// that meets a CDATA section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cdata(pub String);

impl ReadXml for Cdata {
    type State = ();
    fn head(_: &ElementHead<'_>) -> Result<(), Error> {
        Ok(())
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        (): (),
        closed: bool,
    ) -> Result<Cdata, Error> {
        if closed {
            return Err(cur.error_here("expected a verbatim body"));
        }
        cur.src.skip_blank()?;
        let content: Result<String, String> =
            match cur.next_raw_at()? {
            Some((Event::Cdata(t), _)) => Ok(t.to_string()),
            Some((Event::Text(t), _)) => Ok(t.into_owned()),
            Some((Event::EndTag { .. }, _)) => Ok(String::new()),
            Some((other, _)) => {
                Err(format!("expected verbatim content, found {other:?}"))
            }
            None => Err("expected verbatim content".to_string()),
        };
        let content = match content {
            Ok(c) => c,
            Err(msg) => return Err(cur.error_here(msg)),
        };
        // The element's own end tag belongs to the `element` wrapper
        // (body_and_end consumes it) — a body never eats its own
        // close. The parity differential caught the double consume.
        Ok(Cdata(content))
    }
}

// ---------------------------------------------------------------------
// Rung 3: `Any` — the span-preserving capture. Mixed content is the
// one place XML resists typing; the lossless rule says the buffer
// keeps what the format knew, and for us that is byte offsets: every
// captured node carries its own, so positions survive the capture.

/// A captured content node — text, verbatim blocks, or a whole
/// element, recursively. Every node knows where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Any {
    Text { text: String, at: usize },
    Cdata { text: String, at: usize },
    Comment { text: String, at: usize },
    Element { name: String, at: usize, children: Vec<Any> },
}

impl ReadXml for Any {
    type State = (String, usize);
    fn head(h: &ElementHead<'_>) -> Result<(String, usize), Error> {
        Ok((h.name.to_string(), h.at))
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        (name, at): (String, usize),
        closed: bool,
    ) -> Result<Any, Error> {
        let children = if closed { Vec::new() } else { cur.mixed()? };
        Ok(Any::Element { name, at, children })
    }
}

impl<'p, S: EventSource> Typed<'p, S> {
    /// Passes over the current element's content until its end tag, consumed here (the
    /// same protocol as [`Self::mixed`]), keeping nothing. Iterative: it counts depth, and
    /// the walk still checks that end tags match.
    pub fn skip(&mut self) -> Result<(), Error> {
        let mut depth = 0usize;
        loop {
            match self.src.next_event()? {
                Some(Event::StartTag { self_closing: false, .. }) => depth += 1,
                Some(Event::EndTag { .. }) if depth == 0 => {
                    self.end_consumed = true;
                    return Ok(());
                }
                Some(Event::EndTag { .. }) => depth -= 1,
                Some(_) => {}
                None => return Err(self.error_here("expected the end tag")),
            }
        }
    }

    /// Captures the current element's content — mixed or not — until
    /// its end tag, consumed here (the enclosing `element` tolerates
    /// it, the `end_consumed` protocol). Iterative: document nesting
    /// cannot deepen our call stack (docs/typed.md), the capture
    /// keeps its own stack of open children.
    pub fn mixed(&mut self) -> Result<Vec<Any>, Error> {
        let mut roots: Vec<Any> = Vec::new();
        let mut open: Vec<(String, usize, Vec<Any>)> = Vec::new();
        loop {
            let outcome: Result<Option<Any>, String> = match self
                .next_raw_at()?
            {
                // A self-closing tag has no end tag to wait for.
                Some((Event::StartTag { name, self_closing: true, .. }, at)) => {
                    Ok(Some(Any::Element {
                        name: name.to_string(),
                        at,
                        children: Vec::new(),
                    }))
                }
                Some((Event::StartTag { name, .. }, at)) => {
                    open.push((name.to_string(), at, Vec::new()));
                    Ok(None)
                }
                Some((Event::EndTag { .. }, _)) => {
                    match open.pop() {
                        Some((name, at, children)) => Ok(Some(
                            Any::Element { name, at, children },
                        )),
                        // The enclosing element's close: mixed's
                        // contract ends here, the wrapper's begins.
                        None => {
                            self.end_consumed = true;
                            return Ok(roots);
                        }
                    }
                }
                Some((Event::Text(t), at)) => Ok(Some(Any::Text {
                    text: t.into_owned(),
                    at,
                })),
                Some((Event::Cdata(t), at)) => Ok(Some(Any::Cdata {
                    text: t.to_string(),
                    at,
                })),
                Some((Event::Comment(t), at)) => Ok(Some(Any::Comment {
                    text: t.to_string(),
                    at,
                })),
                Some((other, _)) => Err(format!(
                    "unexpected {other:?} in mixed content"
                )),
                None => Err("expected the end tag".to_string()),
            };
            match outcome {
                Ok(Some(node)) => {
                    match open.last_mut() {
                        Some((.., children)) => children.push(node),
                        None => roots.push(node),
                    }
                }
                Ok(None) => {}
                Err(msg) => return Err(self.error_here(msg)),
            }
        }
    }
}
