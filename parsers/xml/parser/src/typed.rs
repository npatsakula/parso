//! Typed reads over the event streams, resident or streaming: one
//! `ReadXml` reads from either. What the derives read and write is in
//! `docs/derive.md`, "XML".
//!
//! Two decisions shape the file:
//!
//! * **Two phases, enforced by borrows.** XML's head/body shape maps
//!   to `head()` (attributes, borrowed from the pulled event — no
//!   pulls while it lives; the borrow checker enforces it) and
//!   `body()` (the pulling cursor). The self-reference that sinks
//!   naive designs — attributes borrowing the window while children
//!   need the next pull — cannot even be written here.
//! * **Lending pulls, owned handoffs.** `text()` borrows the driver;
//!   everything crossing a pull boundary is owned. Value adapters
//!   compose as types (`HeadValue`), but *structure*
//!   composes as cursor methods — a child carries a tag name, which a
//!   `Vec<T>` cannot know. A hand reader that knows its order calls
//!   `element`, `elements` and `text`; the derive, which takes
//!   children by name in whatever order they come, calls `child`,
//!   `child_body` and `skip_child`, and a `Vec<Book>` field is a slot
//!   it pushes to, not a `ReadXml for Vec`.

use crate::events::{attr_at, content_at, verbatim_at};
use crate::{Attr, Error, ErrorKind, Event, Events, Found};
use parso_format::lang::Message;
use parso_format::{Got, TextAdapter, TextAt};
use std::borrow::Cow;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::atomic::{AtomicU8, Ordering};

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
    /// The document's bytes from `at` on, where the walk holds them
    /// whole: a resident one does, and an error of a text a value
    /// parsed further — an attribute's value, an element's text — is
    /// said at the byte of the document the byte it is about stood at.
    /// A streaming one does not (its window is past, or was never the
    /// document's), and such an error is said where the attribute or
    /// the element is instead. `None` also where `at` is past the end.
    fn source_from(&self, at: usize) -> Option<&str> {
        let _ = at;
        None
    }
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
    fn source_from(&self, at: usize) -> Option<&str> {
        Events::source_from(self, at)
    }
}

impl<'a> EventSource for crate::events::SemanticEvents<'a> {
    fn next_event(&mut self) -> Result<Option<Event<'_>>, Error> {
        crate::events::SemanticEvents::next_event(self)
    }
    fn skip_blank(&mut self) -> Result<(), Error> {
        crate::events::SemanticEvents::skip_blank(self)
    }
    fn offset(&self) -> usize {
        self.byte_offset()
    }
    fn source_from(&self, at: usize) -> Option<&str> {
        crate::events::SemanticEvents::source_from(self, at)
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
    /// The namespace declarations in scope, this tag's own among them;
    /// none where the reader does not keep them.
    scope: Option<&'e Scope>,
}

/// A namespace declaration in scope: `xmlns:prefix="uri"`, or `xmlns="uri"`
/// with the prefix empty, on the element at `depth` in the path.
#[derive(Debug)]
pub(crate) struct Decl {
    depth: usize,
    prefix: Box<str>,
    uri: Box<str>,
}

/// The namespace the prefix `xml` is bound to, by definition and undeclared.
pub const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// The namespace declarations of the open elements, outermost first, each
/// at its depth, and where each prefix's stand among them, innermost last:
/// a prefix is found by its own declarations, not by a walk past all the
/// others in scope.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    decls: Vec<Decl>,
    by_prefix: HashMap<Box<str>, Vec<usize>>,
}

/// The namespace `prefix` (empty: the default) stands for in `scope`: the
/// innermost declaration of it, none where it is undeclared or declared
/// empty (`xmlns=""`).
fn resolve<'s>(scope: &'s Scope, prefix: &str) -> Option<&'s str> {
    if prefix == "xml" {
        return Some(XML_NAMESPACE);
    }
    let &i = scope.by_prefix.get(prefix)?.last()?;
    Some(&*scope.decls[i].uri).filter(|u| !u.is_empty())
}

/// The scope as it is inside the element whose tag holds `attrs`, opened
/// at `depth`, where a scope is kept: the declarations of elements no
/// longer open dropped, its own pushed.
#[inline(always)]
fn enter(scope: &mut Option<Scope>, depth: usize, attrs: &[Attr<'_>]) {
    if let Some(scope) = scope
        && !(attrs.is_empty() && scope.decls.is_empty())
    {
        enter_some(scope, depth, attrs);
    }
}

#[inline(never)]
fn enter_some(scope: &mut Scope, depth: usize, attrs: &[Attr<'_>]) {
    while let Some(d) = scope.decls.pop_if(|d| d.depth >= depth) {
        scope.by_prefix.get_mut(&d.prefix).and_then(Vec::pop);
    }
    for a in attrs {
        if let Some(rest) = a.name.strip_prefix("xmlns") {
            let prefix = match rest.strip_prefix(':') {
                Some(p) => p,
                None if rest.is_empty() => "",
                None => continue,
            };
            let at = scope.decls.len();
            match scope.by_prefix.get_mut(prefix) {
                Some(stands) => stands.push(at),
                None => drop(scope.by_prefix.insert(prefix.into(), vec![at])),
            }
            scope.decls.push(Decl { depth, prefix: prefix.into(), uri: (*a.value).into() });
        }
    }
}

impl<'e> ElementHead<'e> {
    /// The name after its prefix: `entry` of `atom:entry` and of `entry`.
    pub fn local_name(&self) -> &'e str {
        self.name.split_once(':').map_or(self.name, |(_, local)| local)
    }

    /// The namespace the element is in, by its prefix or the default in
    /// scope; none where its prefix, or the default, is undeclared, and
    /// where the reader keeps no scope (see [`Typed::namespaces`]).
    pub fn namespace(&self) -> Option<&'e str> {
        let prefix = self.name.split_once(':').map_or("", |(p, _)| p);
        resolve(self.scope?, prefix)
    }

    pub fn attr(&self, name: &str) -> Option<&'e Attr<'e>> {
        self.attrs.iter().find(|a| a.name == name)
    }

    /// A required attribute, typed.
    pub fn require<T: HeadValue>(&self, name: &str) -> Result<T, Error> {
        let a = self
            .attr(name)
            .ok_or_else(|| Error::new(ErrorKind::Missing { field: format!("@{name}").into() }))?;
        T::parse_attr(&a.value)
    }

    /// Where `attr`, one of this tag's, starts in bytes of the document.
    /// Its name is a piece of the text the tag's name is, the tag being
    /// whole in what a walk holds of the input, so this is found and
    /// not kept: an attribute is as wide as it was.
    pub fn offset_of(&self, attr: &Attr<'_>) -> usize {
        // The name stands right after the `<` at `at`.
        self.at + 1 + (attr.name.as_ptr() as usize).wrapping_sub(self.name.as_ptr() as usize)
    }

    /// An error about this element, for a `head` that refuses it. It is
    /// given the element's offset and path where it surfaces.
    pub fn error(&self, what: impl std::fmt::Display) -> Error {
        Error::custom(what.to_string())
    }

    /// Holds the tag to the attributes a strict reader asks for: one named
    /// by none of `names` is an error that says which. `xmlns` and
    /// `xmlns:…` are let be, a namespace declaration being about the names
    /// in the element and not an attribute of it.
    pub fn only(&self, names: &[&str]) -> Result<(), Error> {
        for a in self.attrs {
            if !names.contains(&&*a.name) && a.name != "xmlns" && !a.name.starts_with("xmlns:") {
                let kind = crate::ErrorKind::Unknown { what: "attribute", name: a.name.to_string(), nearest: None, of: None };
                let at = self.offset_of(a);
                return Err(Error::new(kind).with_span(at..at + a.name.len()));
            }
        }
        Ok(())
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

    /// A required attribute's value through the text adapter `A` —
    /// `#[parso(as = …)]` on an `#[xml(attr)]` field — which parses the
    /// value's text: its error, kept with the text and the attribute's
    /// name in [`InAttr`], is the body's to place by
    /// [`Typed::attr_as`], the head having no source to place it with.
    /// A missing attribute is kept the same way, its error at the
    /// element.
    pub fn attr_as<A: TextAdapter<T>, T>(&self, name: &str) -> Result<T, InAttr> {
        self.attr_read::<A, T>(name).unwrap_or_else(|| Err(self.missing(name)))
    }

    /// An optional attribute's value likewise: `Ok(None)` where the
    /// attribute is absent.
    pub fn attr_opt<A: TextAdapter<T>, T>(&self, name: &str) -> Result<Option<T>, InAttr> {
        self.attr_read::<A, T>(name).transpose()
    }

    fn attr_read<A: TextAdapter<T>, T>(&self, name: &str) -> Option<Result<T, InAttr>> {
        let a = self.attr(name)?;
        Some(A::parse(&a.value).map_err(|e| InAttr(e, a.value.to_string(), self.offset_of(a))))
    }

    fn missing(&self, name: &str) -> InAttr {
        InAttr(
            Error::new(ErrorKind::Missing { field: format!("@{name}").into() }),
            String::new(),
            self.at,
        )
    }
}

/// An attribute's value parsed by its [`TextAdapter`] and refused: the
/// parse's own error — whose span is in bytes of the *text*, which says
/// nothing of the document — with the text and where the attribute's
/// name stands in the document, for the body to place it with (the
/// head, where the attribute is read, holds no source). Made by
/// [`ElementHead::attr_as`]; placed by [`Typed::attr_as`].
#[derive(Debug)]
pub struct InAttr(pub Error, pub String, pub usize);

/// Attribute-value parsing — the primitive side of the head phase.
pub trait HeadValue: Sized {
    fn parse_attr(value: &str) -> Result<Self, Error>;
    /// The same from text a reader already owns, an element's `#[xml(text)]`
    /// gathered over its runs, so a `String` is that buffer and not a copy.
    fn from_text(text: String) -> Result<Self, Error> {
        Self::parse_attr(&text)
    }
}

fn value_err(value: &str, ty: &'static str) -> Error {
    Error::new(not_a(value, ty))
}

/// `value`, which is no `ty`.
fn not_a(value: &str, ty: &'static str) -> ErrorKind {
    ErrorKind::Type { expected: ty.into(), found: format!("`{value}`").into() }
}

/// A number or a boolean as XML Schema spells one: whitespace about it
/// passed over, as `xs:integer` and the rest collapse it, and a boolean
/// `true`, `false`, `1` or `0`.
trait Lexical: Sized {
    fn lexical(text: &str) -> Option<Self>;
}

/// The whitespace of XML, which a value's text is trimmed of.
fn xml_trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\r', '\n'])
}

macro_rules! lexical_via_from_str {
    ($($t:ty),*) => {$(
        impl Lexical for $t {
            #[inline]
            fn lexical(text: &str) -> Option<Self> {
                xml_trim(text).parse().ok()
            }
        }
    )*};
}
lexical_via_from_str!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32, f64);

impl Lexical for bool {
    fn lexical(text: &str) -> Option<Self> {
        match xml_trim(text) {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }
}

macro_rules! head_value_via_from_str {
    ($($t:ty),*) => {$(
        impl HeadValue for $t {
            fn parse_attr(value: &str) -> Result<Self, Error> {
                <$t as Lexical>::lexical(value).ok_or_else(|| value_err(value, stringify!($t)))
            }
        }
    )*};
}
head_value_via_from_str!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32, f64, bool);

impl HeadValue for String {
    fn parse_attr(value: &str) -> Result<Self, Error> {
        Ok(value.to_string())
    }
    fn from_text(text: String) -> Result<Self, Error> {
        Ok(text)
    }
}

// ---------------------------------------------------------------------
// The typed reader trait: head then body.

/// A derived type's answer to [`ReadXml::namespaced`], kept once found:
/// a `static` of each type, unknown until the first read asks. Its
/// address is the type's identity in the walk. Made by
/// `#[derive(ReadXml)]`; not an API.
#[doc(hidden)]
pub struct NsFound(AtomicU8);

const UNKNOWN: u8 = 0;
const NO: u8 = 1;
const YES: u8 = 2;

impl NsFound {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> NsFound {
        NsFound(AtomicU8::new(UNKNOWN))
    }

    /// The answer kept, or the walk from this type run once and kept:
    /// the call a derived `namespaced` is.
    #[inline]
    pub fn get(&'static self, walk: fn(&mut NsWalk) -> bool) -> bool {
        match self.0.load(Ordering::Relaxed) {
            NO => false,
            YES => true,
            _ => self.find(walk),
        }
    }

    #[cold]
    #[inline(never)]
    fn find(&'static self, walk: fn(&mut NsWalk) -> bool) -> bool {
        let found = walk(&mut NsWalk::new());
        self.0.store(if found { YES } else { NO }, Ordering::Relaxed);
        found
    }
}

/// The walk of the graph of types behind [`ReadXml::namespaced`]: each
/// derived type entered once, so a type that holds itself, or two that
/// hold each other, end it; a type whose answer is kept is not walked
/// again. Not an API.
#[doc(hidden)]
pub struct NsWalk {
    seen: Vec<&'static NsFound>,
    seen_generic: Vec<fn(&mut NsWalk) -> bool>,
}

impl NsWalk {
    pub fn new() -> NsWalk {
        NsWalk { seen: Vec::new(), seen_generic: Vec::new() }
    }

    /// `None` where the type of `found` is to be walked now; its answer
    /// where it is kept, and `false` where the walk has been through it
    /// (whatever is below it is being, or has been, looked at).
    pub fn enter(&mut self, found: &'static NsFound) -> Option<bool> {
        match found.0.load(Ordering::Relaxed) {
            NO => return Some(false),
            YES => return Some(true),
            _ => {}
        }
        if self.seen.iter().any(|s| std::ptr::eq(*s, found)) {
            return Some(false);
        }
        self.seen.push(found);
        None
    }

    /// Records a generic type's walk function for cycle breaking; returns
    /// `true` if it has already been entered in this walk.
    pub fn enter_generic(&mut self, walk: fn(&mut NsWalk) -> bool) -> bool {
        if self.seen_generic.iter().any(|s| std::ptr::fn_addr_eq(*s, walk)) {
            return true;
        }
        self.seen_generic.push(walk);
        false
    }
}

/// A type that reads itself from one element: attributes in `head`
/// (no pulls — the head is borrowed), children in `body` (the pulling
/// cursor). `closed` says the element was self-closing — text readers
/// error there rather than inventing an empty value.
pub trait ReadXml: Sized {
    type State;
    /// The element names this type reads, where it is the type that says: an
    /// enum is one of several elements and each variant has its own. `None`
    /// is every other type, which reads whatever element its place names, a
    /// field's name or the tag a caller asks for.
    const TAGS: Option<&'static [&'static str]> = None;
    /// The namespace this type's element is in, matched by its URI
    /// whatever prefix names it (`#[xml(ns = "…")]`). `None`: by the name
    /// as written, or, as a field of a type that has one, in that one.
    const NS: Option<&'static str> = None;
    /// Whether reading this type as the document element needs the
    /// declarations of namespaces kept: it says one, or a type it holds
    /// does, at any depth. The derive answers by a walk of the graph of
    /// its fields' types, each derived type entered once (so a type that
    /// holds itself, or two that hold each other, end it), run at the
    /// first read and kept in a `static` of the type, a load after. A
    /// hand-written impl says it here; one that holds a namespaced type
    /// and does not say so is read with [`Typed::namespaces`].
    fn namespaced() -> bool {
        Self::NS.is_some()
    }
    /// This type in that walk: by default `namespaced`, holding nothing
    /// the walk goes into; a derived type enters itself and its fields'
    /// types; `Box<T>` is `T`.
    #[doc(hidden)]
    fn __ns_walk(_walk: &mut NsWalk) -> bool {
        Self::namespaced()
    }
    fn head(_head: &ElementHead<'_>) -> Result<Self::State, Error>;
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        state: Self::State,
        closed: bool,
    ) -> Result<Self, Error>;
}

/// The name `T` is read under where `name` stands for it: `place`, the
/// field's own tag, for a type that takes its place's name, and the
/// variant's tag for an enum. `None` where `name` isn't `T`'s.
#[inline]
pub fn tag_of<'p, T: ReadXml>(name: &str, place: &'p str) -> Option<&'p str> {
    match T::TAGS {
        None => (name == place).then_some(place),
        Some(tags) => tags.iter().copied().find(|t| *t == name),
    }
}

/// The first child field an element could be read as along with one
/// before it, by its index, with the refusal of it: the two fields in
/// their order and the element both read — "`a` and `b` both read the
/// element `<item>`: a field before this one reads it too, and would
/// take its value" — as a [`Message`], built without a heap for the
/// `const` that says it. Each field's set is its type's
/// [`ReadXml::TAGS`], or else its name. A derived struct refuses, at
/// compile time, the field this names.
pub const fn children_meet(sets: &[(&str, Option<&[&str]>)]) -> Option<(usize, Message)> {
    const fn same(a: &str, b: &str) -> bool {
        let (a, b) = (a.as_bytes(), b.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut i = 0;
        while i < a.len() {
            if a[i] != b[i] {
                return false;
            }
            i += 1;
        }
        true
    }
    const fn tags<'a>(set: &'a (&'a str, Option<&'a [&'a str]>)) -> &'a [&'a str] {
        match set.1 {
            Some(tags) => tags,
            None => core::slice::from_ref(&set.0),
        }
    }
    let mut at = 1;
    while at < sets.len() {
        let mine = tags(&sets[at]);
        let mut before = 0;
        while before < at {
            let theirs = tags(&sets[before]);
            let mut i = 0;
            while i < mine.len() {
                let mut j = 0;
                while j < theirs.len() {
                    if same(mine[i], theirs[j]) {
                        let m = Message::new()
                            .text("`")
                            .text(sets[before].0)
                            .text("` and `")
                            .text(sets[at].0)
                            .text("` both read the element `<")
                            .text(mine[i])
                            .text(">`: a field before this one reads it too, and would take its value");
                        return Some((at, m));
                    }
                    j += 1;
                }
                i += 1;
            }
            before += 1;
        }
        at += 1;
    }
    None
}

/// [`tag_of`] where namespaces are said: `T`'s, or else `parent`'s, the
/// struct `T` is a field of, the element's namespace by URI and its name
/// after its prefix; where neither says one, the name as written. An
/// error where a namespace is said and the reader keeps no scope.
#[inline]
pub fn tag_in<'p, T: ReadXml>(head: &ElementHead<'_>, place: &'p str, parent: Option<&str>) -> Result<Option<&'p str>, Error> {
    let ns = match (T::NS, parent) {
        (Some(ns), _) | (None, Some(ns)) => ns,
        (None, None) => return Ok(tag_of::<T>(head.name, place)),
    };
    let Some(scope) = head.scope else { return Err(untracked(ns)) };
    let prefix = head.name.split_once(':').map_or("", |(p, _)| p);
    Ok(match resolve(scope, prefix) == Some(ns) {
        true => tag_of::<T>(head.local_name(), place),
        false => None,
    })
}

/// What was wanted and what stood, where `head` is not the `want`ed
/// element of `T`: of the same local name in another namespace, each
/// said with its namespace, so `<entry>` is not said to differ from
/// `<entry>`.
#[cold]
fn not_wanted<T: ReadXml>(head: &ElementHead<'_>, want: &str, or: &str) -> ErrorKind {
    let found = match (T::NS, tag_of::<T>(head.local_name(), want)) {
        (Some(ns), Some(_)) => {
            let theirs = head.namespace().map_or("no namespace".to_string(), |n| format!("`{n}`"));
            return wanted(format!("<{want}> in `{ns}`{or}"), Found::Named(format!("<{}> in {theirs}", head.name).into()));
        }
        _ => format!("<{}>", head.name),
    };
    wanted(format!("<{want}>{or}"), Found::Named(found.into()))
}

#[cold]
fn untracked(ns: &str) -> Error {
    Error::custom(format!(
        "a type in the namespace `{ns}` is read where no namespace declarations are kept: \
         they are where the document element's type or a type it holds says one, and by `Typed::namespaces` \
         where a hand-written `ReadXml` holds one and does not say so"
    ))
}

// ---------------------------------------------------------------------
// The driver.

struct PathSeg<'p> {
    tag: &'p str,
    index: Option<usize>,
    /// Where the element's `<` stands, for an error about the element as a
    /// whole, found only once its end tag is behind.
    at: usize,
}

/// One piece of the text a body gathers: where it stood in the
/// document, how many bytes of the gathered text it is, and whether it
/// is a CDATA section — verbatim in the document, not walked as a
/// text run's references are. Kept by the gathers that record
/// ([`Typed::child_at`], [`Typed::text_content_at`]), for
/// [`Typed::text_as`] to say where in the document a byte of the text
/// an error is about stood. Not an API: those gathers and `text_as`
/// name it, the code a derive emits holds it without spelling it.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Piece {
    pub(crate) at: usize,
    pub(crate) len: usize,
    pub(crate) cdata: bool,
}

/// What the text a body gathers is gathered into: the text alone, or
/// the text with where each piece of it stood. The plain one is the
/// read's own path — nothing of it is kept, and the walk over it is
/// the walk a read without an adapter takes; the recording one is made
/// of the caller's text and places by [`Typed::child_at`] and
/// [`Typed::text_content_at`], a text parsed through an adapter asking
/// for its error to be placed. Each is its own instantiation of the
/// one walk, so one costs the other nothing.
trait Gather {
    /// The text gathered into.
    fn text(&mut self) -> &mut String;
    /// One piece of the text, `at` the document's offset of its first
    /// byte: kept, where the gather records.
    #[inline]
    fn place(&mut self, at: usize, len: usize, cdata: bool) {
        let _ = (at, len, cdata);
    }
}

/// The text alone.
impl Gather for String {
    fn text(&mut self) -> &mut String {
        self
    }
}

/// The text with its places.
struct At<'t> {
    text: &'t mut String,
    places: &'t mut Vec<Piece>,
}

impl Gather for At<'_> {
    fn text(&mut self) -> &mut String {
        self.text
    }
    fn place(&mut self, at: usize, len: usize, cdata: bool) {
        // A CDATA section's content is nine bytes past its `<!`.
        self.places.push(Piece { at: at + if cdata { 9 } else { 0 }, len, cdata });
    }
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
    /// Where the child [`Typed::child`] last opened starts, kept for
    /// [`Typed::child_body`], which is called once the event is gone.
    child_at: usize,
    /// The namespace declarations of the open elements, outermost first,
    /// each at its depth; those of an element closed are dropped at the
    /// next start tag. None where they are not kept.
    scope: Option<Scope>,
}

/// `at byte N (path: a.b[2])` — rendered only on errors.
#[cold]
fn err_at(path: &[PathSeg<'_>], offset: usize, kind: ErrorKind) -> Error {
    within(path, Error::at(offset, kind))
}

/// `e` inside the elements of `path`.
#[cold]
fn within(path: &[PathSeg<'_>], mut e: Error) -> Error {
    for seg in path.iter().rev() {
        if let Some(i) = seg.index {
            e = e.in_index(i);
        }
        e = e.in_field(seg.tag.to_owned());
    }
    e
}

/// Head-phase errors arrive without an offset — anchor them at the
/// element's start, the path rendered (the differential caught the
/// first draft dropping it: `invalid value \`x\`` with no
/// `(path: library.book[0])`).
fn anchor(path: &[PathSeg<'_>], at: usize, e: Error) -> Error {
    match e.offset() {
        // Placed in the tag, an attribute: in the element's path all the same.
        Some(_) if e.path().is_empty() => within(path, e),
        Some(_) => e,
        None => within(path, e.with_span(at..at)),
    }
}

impl<'p, S: EventSource> Typed<'p, S> {
    pub fn new(src: S) -> Self {
        Typed { src, path: Vec::new(), end_consumed: false, child_at: 0, scope: None }
    }

    /// Keeps the declarations of namespaces as it reads, which a type of
    /// `#[xml(ns = "…")]` is matched by. They are kept without asking where
    /// the document element's type, or a type it holds at any depth, says
    /// a namespace ([`ReadXml::namespaced`]); a reader whose namespaced
    /// types are behind a hand-written impl that does not say so asks
    /// here, and is refused, saying so, without it.
    pub fn namespaces(mut self) -> Self {
        self.scope.get_or_insert_with(Scope::default);
        self
    }

    /// Reads what follows the document element to the end: blank text,
    /// comments and processing instructions pass, anything else is the
    /// source's own refusal.
    pub fn finish(&mut self) -> Result<(), Error> {
        loop {
            self.src.skip_blank()?;
            let at = self.src.offset();
            match self.src.next_event()? {
                None => return Ok(()),
                Some(Event::Comment(_) | Event::PI { .. }) => {}
                Some(other) => return Err(Error::at(at, wanted("the end of input".into(), Found::Named(format!("{other:?}").into())))),
            }
        }
    }

    /// The source, returned — readers that finish early hand it back.
    pub fn into_source(self) -> S {
        self.src
    }

    /// The current path (tests and error rendering).
    pub fn error_here(&self, kind: ErrorKind) -> Error {
        err_at(&self.path, self.src.offset(), kind)
    }

    /// An error about the child [`Self::child`] last opened, at its `<`: one
    /// that shouldn't have come, found before its body is read.
    pub fn error_at_child(&self, kind: ErrorKind) -> Error {
        err_at(&self.path, self.child_at, kind)
    }

    /// An error about the open element as a whole, at its `<`: a child it
    /// should have had, known only at its end tag.
    pub fn error_in_element(&self, kind: ErrorKind) -> Error {
        let at = self.path.last().map_or_else(|| self.src.offset(), |seg| seg.at);
        err_at(&self.path, at, kind)
    }

    /// `e`, a refusal of the open element's text, placed at its `<` and in
    /// its path where it has no byte of its own, its kind kept.
    #[doc(hidden)]
    pub fn in_element(&self, e: Error) -> Error {
        let at = self.path.last().map_or_else(|| self.src.offset(), |seg| seg.at);
        anchor(&self.path, at, e)
    }

    /// Reads one `<want>…</want>` (or `<want/>`) element as `T`.
    ///
    /// The two phases are visible here as borrows: the head runs
    /// while the pulled event lives (the `path` field is disjoint
    /// from the source, so errors still render), the event is dropped
    /// to release the source, and only then does the body pull.
    pub fn element<T: ReadXml>(&mut self, want: &'p str) -> Result<T, Error> {
        let Typed { src, path, scope, .. } = self;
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
                        wanted(format!("<{want}>"), Found::End)))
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
                wanted(format!("<{want}>"), Found::Named(format!("{ev:?}").into()))));
        };
        if scope.is_none() && T::namespaced() {
            *scope = Some(Scope::default());
        }
        enter(scope, path.len() + 1, attrs);
        let head = ElementHead { name, at, attrs, scope: scope.as_ref() };
        let routed = match tag_in::<T>(&head, want, None) {
            Ok(r) => r,
            Err(e) => return Err(anchor(path, at, e)),
        };
        let Some(want) = routed else {
            return Err(err_at(path, at, not_wanted::<T>(&head, want, "")));
        };
        path.push(PathSeg { tag: want, index: None, at });
        let state = match T::head(&head) {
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
                Ok(Some(Event::EndTag { name })) if name == want || name.split_once(':').is_some_and(|(_, l)| l == want) => {}
                Ok(Some(other)) => {
                    return Err(err_at(&self.path, at,
                        wanted(format!("</{want}>"), Found::Named(format!("{other:?}").into()))));
                }
                Ok(None) => {
                    return Err(err_at(&self.path, at,
                        wanted(format!("</{want}>"), Found::End)));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(v)
    }

    /// An attribute's text parsed and refused — [`InAttr`], from
    /// [`ElementHead::attr_as`] — placed: the byte it is about at where
    /// it stood in the document, the value's references walked, where
    /// the source holds the document's bytes; at the attribute's name
    /// where it does not (a streaming source) or the error says no byte
    /// of the text. In the element's path either way.
    pub fn attr_as<T>(&self, read: Result<T, InAttr>) -> Result<T, Error> {
        read.map_err(|InAttr(error, text, name_offset)| {
            within(&self.path, self.place_attr(error, &text, name_offset))
        })
    }

    /// The placement of an attribute's parse, its error's span in bytes
    /// of the value's text: through the document's bytes from the
    /// attribute's name — `name="` walked past, the value's references
    /// walked — where the source holds them; at the name where not.
    fn place_attr(&self, e: Error, text: &str, name_offset: usize) -> Error {
        match (e.span(), self.src.source_from(name_offset)) {
            (Some(_), Some(raw)) => TextAt::new(
                Cow::Borrowed(text),
                name_offset..name_offset + text.len(),
                raw.as_bytes(),
                attr_at,
            )
            .place(e),
            _ => e.with_span(name_offset..name_offset),
        }
    }

    /// `e`, an error of a text the element's body gathered — its own
    /// `#[xml(text)]` field's, or a child's through [`Got`] — with
    /// `text` the text and `places` where each piece of it stood (the
    /// recording gathers, [`Typed::child_at`] and
    /// [`Typed::text_content_at`]), placed: the byte it is about at
    /// where it stood in the document, each piece of the text through
    /// the source's bytes — a run's references walked, a CDATA
    /// section's content as it is — where the source holds the document
    /// whole; at the element's `<`, in its path, where it does not (a
    /// streaming source), where the error says no byte of the text, or
    /// where the text is not the source's.
    pub fn text_as(&self, e: Error, text: &str, places: &[Piece]) -> Error {
        let at = self.path.last().map_or_else(|| self.src.offset(), |seg| seg.at);
        within(&self.path, self.place_text(e, text, places).unwrap_or_else(|e| e.with_span(at..at)))
    }

    /// The placement of an error of a gathered text, its span in bytes
    /// of the text: the piece the byte it is about is in — the last
    /// where it is the text's end — through the document's bytes from
    /// where the piece stood, which is the piece's own placement; the
    /// error back, for the element's, where the source holds no bytes
    /// or the text no piece.
    fn place_text(&self, e: Error, text: &str, places: &[Piece]) -> Result<Error, Error> {
        let Some(inner) = e.span() else { return Err(e) };
        let Some((p, from, raw, piece_text)) = self.piece_of(inner.start, text, places) else {
            return Err(e);
        };
        // A CDATA section's content is the document's bytes as they
        // are; a text run's, its references walked.
        let escaped: fn(&[u8], usize) -> Range<usize> = if p.cdata { verbatim_at } else { content_at };
        let at = TextAt::new(Cow::Borrowed(piece_text), p.at..p.at + p.len, raw.as_bytes(), escaped);
        // The error's span, said in the piece's bytes, placed by the
        // text's own machinery: each place it has, where it is in the
        // document.
        Ok(at.place(e.with_span(inner.start - from..inner.end - from)))
    }

    /// The piece of the gathered `text` that byte `at` of it is in —
    /// the last, where it is the text's end — with where the piece
    /// began in the text and its bytes in the document: a CDATA
    /// section's content as it is, and no more of the document's bytes;
    /// a text run's from where it stood, for its references to be
    /// walked.
    fn piece_of<'s, 't>(&'s self, at: usize, text: &'t str, places: &[Piece]) -> Option<(Piece, usize, &'s str, &'t str)> {
        let mut from = 0;
        let mut hit = None;
        for &p in places {
            if at < from + p.len {
                hit = Some((p, from));
                break;
            }
            from += p.len;
        }
        let (p, from) = hit.or_else(|| {
            places.last().map(|&last| (last, text.len().saturating_sub(last.len)))
        })?;
        let raw = match p.cdata {
            true => self.src.source_from(p.at)?.get(..p.len)?,
            false => self.src.source_from(p.at)?,
        };
        Some((p, from, raw, text.get(from..from + p.len)?))
    }

    /// The raw next event with its stream-absolute offset (lending)
    /// — the escape hatch for content the typed methods do not shape:
    /// CDATA adapters, and the span-preserving `Any` capture.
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
        loop {
            src.skip_blank()?;
            let at = src.offset();
            match src.next_event() {
                Ok(Some(Event::Comment(_) | Event::PI { .. })) => continue,
                Ok(Some(Event::Text(t))) => return Ok(Cow::Owned(t.into_owned())),
                Ok(Some(Event::Cdata(t))) => return Ok(Cow::Owned(t.to_owned())),
                Ok(Some(other)) => {
                    return Err(err_at(path, at, wanted(format!("text"), Found::Named(format!("{other:?}").into()))));
                }
                Ok(None) => return Err(err_at(path, at, wanted(format!("text"), Found::End))),
                Err(e) => return Err(e),
            }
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
            let Typed { src, path, end_consumed, scope, .. } = self;
            src.skip_blank()?;
            let at = src.offset();
            let ev = match src.next_event() {
                Ok(Some(e)) => e,
                Ok(None) => {
                    return Err(err_at(path, at,
                        wanted(format!("the end tag"), Found::End)))
                }
                Err(e) => return Err(e),
            };
            match ev {
                Event::StartTag { name, attrs, self_closing } => {
                    enter(scope, path.len() + 1, &attrs);
                    let head = ElementHead { name, at, attrs: &attrs[..], scope: scope.as_ref() };
                    let routed = match tag_in::<T>(&head, tag, None) {
                        Ok(r) => r,
                        Err(e) => return Err(anchor(path, at, e)),
                    };
                    let Some(tag) = routed else {
                        return Err(err_at(path, at, not_wanted::<T>(&head, tag, " or the end tag")));
                    };
                    path.push(PathSeg {
                        tag,
                        index: Some(index),
                        at,
                    });
                    index += 1;
                    let state =
                        match T::head(&head) {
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
                Event::Comment(_) | Event::PI { .. } => continue,
                Event::EndTag { .. } => {
                    *end_consumed = true;
                    return Ok(out);
                }
                other => {
                    return Err(err_at(path, at,
                        wanted(format!("an element or the end tag"), Found::Named(format!("{other:?}").into()))))
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Children by name: what a derived struct reads its body with.

impl<'p, S: EventSource> Typed<'p, S> {
    /// The next child of the open element, for a reader that takes its
    /// children by name, in whatever order they come.
    ///
    /// A start tag is shown to `head` while the event that holds it lives,
    /// which is the only time its name and attributes can be read; what
    /// `head` makes of them comes back with whether the element was empty,
    /// and the caller then reads the body with [`Self::child_body`] or
    /// passes over it with [`Self::skip_child`]. A `head` that refuses says
    /// which child it took the element for, its tag and its place among
    /// its siblings, so the error carries that child's path. `None` is the
    /// enclosing element's end tag, taken here, as [`Self::elements`]
    /// takes it.
    ///
    /// Text and CDATA go to `text` when the reader has somewhere to put
    /// them and are an error otherwise; a run that is only whitespace is
    /// dropped either way, and so are comments and processing instructions.
    pub fn child<P>(
        &mut self,
        text: Option<&mut String>,
        head: impl FnOnce(&ElementHead<'_>) -> Result<P, (Error, &'p str, Option<usize>)>,
    ) -> Result<Option<(P, bool)>, Error> {
        self.child_gather(text, head)
    }

    /// [`Typed::child`] with where each piece of the text gathered
    /// stood kept: what a body with a `#[xml(text)]` field read through
    /// an adapter gathers with, for [`Typed::text_as`] to place the
    /// parse's error at the byte of the document the byte it is about
    /// stood at. `places` is the caller's, gathered across the calls of
    /// a body as the text is.
    pub fn child_at<P>(
        &mut self,
        text: Option<&mut String>,
        places: &mut Vec<Piece>,
        head: impl FnOnce(&ElementHead<'_>) -> Result<P, (Error, &'p str, Option<usize>)>,
    ) -> Result<Option<(P, bool)>, Error> {
        let mut gathered = text.map(|text| At { text, places });
        self.child_gather(gathered.as_mut(), head)
    }

    fn child_gather<G: Gather, P>(
        &mut self,
        mut text: Option<&mut G>,
        head: impl FnOnce(&ElementHead<'_>) -> Result<P, (Error, &'p str, Option<usize>)>,
    ) -> Result<Option<(P, bool)>, Error> {
        loop {
            let Typed { src, path, end_consumed, child_at, scope } = self;
            src.skip_blank()?;
            let at = src.offset();
            match src.next_event()? {
                Some(Event::StartTag { name, attrs, self_closing }) => {
                    *child_at = at;
                    enter(scope, path.len() + 1, &attrs);
                    return match head(&ElementHead { name, at, attrs: &attrs[..], scope: scope.as_ref() }) {
                        Ok(p) => Ok(Some((p, self_closing))),
                        Err((e, tag, index)) => {
                            path.push(PathSeg { tag, index, at });
                            let anchored = anchor(path, at, e);
                            path.pop();
                            Err(anchored)
                        }
                    };
                }
                Some(Event::EndTag { .. }) => {
                    *end_consumed = true;
                    return Ok(None);
                }
                Some(Event::Text(t)) => match text.as_mut() {
                    Some(g) => {
                        g.place(at, t.len(), false);
                        g.text().push_str(&t);
                    }
                    None => return Err(err_at(path, at, wanted(format!("an element or the end tag"), Found::Named("text".into())))),
                },
                Some(Event::Cdata(t)) => match text.as_mut() {
                    Some(g) => {
                        g.place(at, t.len(), true);
                        g.text().push_str(t);
                    }
                    None => return Err(err_at(path, at, wanted(format!("an element or the end tag"), Found::Named("CDATA".into())))),
                },
                Some(Event::Comment(_) | Event::PI { .. }) => {}
                None => return Err(err_at(path, at, wanted(format!("the end tag"), Found::End))),
            }
        }
    }

    /// The body and end tag of the child whose head [`Self::child`] just
    /// read, under `tag` in the path, with its place among its siblings
    /// when it is one of many.
    pub fn child_body<T: ReadXml>(
        &mut self,
        state: T::State,
        closed: bool,
        tag: &'p str,
        index: Option<usize>,
    ) -> Result<T, Error> {
        self.path.push(PathSeg { tag, index, at: self.child_at });
        let v = Self::body_and_end::<T>(self, state, closed, tag);
        self.path.pop();
        v
    }

    /// An element's text as one string: its text runs and CDATA sections
    /// joined, comments and processing instructions passed over, up to the
    /// end tag, taken here. An element with nothing in it is the empty
    /// string. A child element is an error.
    pub fn text_content(&mut self) -> Result<String, Error> {
        let mut out = String::new();
        self.gather_content(&mut out)?;
        Ok(out)
    }

    /// [`Typed::text_content`] with where each piece of the text stood
    /// kept in `places`: what a `Got` gathers with, for
    /// [`Typed::text_as`] to place the parse's error at the byte of the
    /// document the byte it is about stood at.
    pub fn text_content_at(&mut self, places: &mut Vec<Piece>) -> Result<String, Error> {
        let mut out = String::new();
        let mut gathered = At { text: &mut out, places };
        self.gather_content(&mut gathered)?;
        Ok(out)
    }

    fn gather_content<G: Gather>(&mut self, g: &mut G) -> Result<(), Error> {
        let Typed { src, path, end_consumed, .. } = self;
        src.skip_blank()?;
        loop {
            let at = src.offset();
            match src.next_event()? {
                Some(Event::Text(t)) => {
                    g.place(at, t.len(), false);
                    let out = g.text();
                    if out.is_empty() {
                        *out = t.into_owned();
                    } else {
                        out.push_str(&t);
                    }
                }
                Some(Event::Cdata(t)) => {
                    g.place(at, t.len(), true);
                    g.text().push_str(t);
                }
                Some(Event::Comment(_) | Event::PI { .. }) => {}
                Some(Event::EndTag { .. }) => {
                    *end_consumed = true;
                    return Ok(());
                }
                Some(other) => return Err(err_at(path, at, wanted(format!("text"), Found::Named(format!("{other:?}").into())))),
                None => return Err(err_at(path, at, wanted(format!("text"), Found::End))),
            }
        }
    }

    /// Passes over the child [`Self::child`] just opened, end tag included.
    pub fn skip_child(&mut self, closed: bool) -> Result<(), Error> {
        if !closed {
            self.skip()?;
            // The end tag `skip` took was the child's, not the reader's own.
            self.end_consumed = false;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// A record at a time.

impl<'p, S: EventSource> Typed<'p, S> {
    /// Each `<tag>` child of the element at `within`, the document
    /// element's name first, read as `T` and handed to `f` as it is read,
    /// none kept: over a streaming source a document of any length is
    /// read in the memory of one record. The number read comes back.
    ///
    /// The elements on the way are found among their siblings by name,
    /// the first of each; the children of the last that are not `tag`,
    /// and everything after it to the document element's end tag, are
    /// passed over. An error `f` returns ends the loop, as it is.
    ///
    /// ```
    /// use parso_xml::{ReadXml, Typed, Xml};
    ///
    /// #[derive(ReadXml)]
    /// struct Item { title: String }
    ///
    /// let doc = "<rss><channel><title>c</title><item><title>a</title></item><item><title>b</title></item></channel></rss>";
    /// let mut titles = Vec::new();
    /// let n = Typed::new(Xml::new().events_reader(doc.as_bytes()))
    ///     .each::<Item>(&["rss", "channel"], "item", |item| Ok(titles.push(item.title)))?;
    /// assert_eq!((n, titles), (2, vec!["a".to_string(), "b".to_string()]));
    /// # Ok::<(), parso_xml::Error>(())
    /// ```
    pub fn each<T: ReadXml>(
        &mut self,
        within: &[&'p str],
        tag: &'p str,
        mut f: impl FnMut(T) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let Some((&root, inner)) = within.split_first() else {
            return Err(Error::custom("`each` is given the document element's name first"));
        };
        // The text a record's container holds beside its children: passed
        // over, its runs one at a time.
        let mut text = String::new();
        let depth = self.path.len();
        if self.scope.is_none() && T::namespaced() {
            self.scope = Some(Scope::default());
        }
        let mut open = self.open_root(root)?;
        let mut count = 0;
        // Down to the records' container.
        for &want in inner {
            if !open {
                break;
            }
            loop {
                text.clear();
                match self.child(Some(&mut text), |head| Ok(head.name == want))? {
                    Some((true, closed)) => {
                        self.path.push(PathSeg { tag: want, index: None, at: self.child_at });
                        open = !closed;
                        break;
                    }
                    Some((false, closed)) => self.skip_child(closed)?,
                    None => {
                        self.end_consumed = false;
                        return Err(self.error_in_element(ErrorKind::Missing { field: format!("<{want}>").into() }));
                    }
                }
            }
        }
        // The records.
        if open && self.path.len() == depth + within.len() {
            loop {
                text.clear();
                let index = count;
                let next = self.child(Some(&mut text), |head| match tag_in::<T>(head, tag, None).map_err(|e| (e, tag, Some(index)))? {
                    Some(t) => T::head(head).map(|st| Some((st, t))).map_err(|e| (e, t, Some(index))),
                    None => Ok(None),
                })?;
                match next {
                    Some((Some((st, t)), closed)) => {
                        f(self.child_body::<T>(st, closed, t, Some(index))?)?;
                        count += 1;
                    }
                    Some((None, closed)) => self.skip_child(closed)?,
                    None => break,
                }
            }
            self.end_consumed = false;
            self.path.pop();
        } else if self.path.len() > depth {
            // A container on the way closed as it opened: `<channel/>`.
            self.path.pop();
        }
        // Up to the document element's end tag.
        while self.path.len() > depth {
            loop {
                text.clear();
                match self.child(Some(&mut text), |_| Ok(()))? {
                    Some(((), closed)) => self.skip_child(closed)?,
                    None => break,
                }
            }
            self.end_consumed = false;
            self.path.pop();
        }
        Ok(count)
    }

    /// The document element's start tag, named `root`, past the prolog: its
    /// segment pushed where it has a body, whether it has one returned.
    fn open_root(&mut self, root: &'p str) -> Result<bool, Error> {
        let Typed { src, path, scope, .. } = self;
        loop {
            src.skip_blank()?;
            let at = src.offset();
            match src.next_event()? {
                Some(Event::Comment(_) | Event::PI { .. }) => continue,
                Some(Event::StartTag { name, attrs, self_closing }) if name == root => {
                    enter(scope, path.len() + 1, &attrs);
                    if !self_closing {
                        path.push(PathSeg { tag: root, index: None, at });
                    }
                    return Ok(!self_closing);
                }
                Some(other) => return Err(err_at(path, at, wanted(format!("<{root}>"), Found::Named(format!("{other:?}").into())))),
                None => return Err(err_at(path, at, wanted(format!("<{root}>"), Found::End))),
            }
        }
    }
}

/// [`Typed::each`] over `input`: each `<tag>` child of the element at
/// `within`, read as `T` and handed to `f`.
pub fn each<T: ReadXml>(input: &str, within: &[&str], tag: &str, f: impl FnMut(T) -> Result<(), Error>) -> Result<usize, Error> {
    let mut typed = Typed::new(crate::events(input));
    let n = typed.each(within, tag, f)?;
    typed.finish().map(|()| n)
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
                    return Err(cur.error_here(ErrorKind::Type { expected: "text".into(), found: "a self-closing element".into() }));
                }
                let fallback_at = cur.src.offset();
                let mut places = Vec::new();
                let t = cur.text_content_at(&mut places)?;
                match <$t as Lexical>::lexical(&t) {
                    Some(v) => Ok(v),
                    None => {
                        let at = places.first().map_or(fallback_at, |p| p.at);
                        // the kind while `t` still borrows; the
                        // error after its last use
                        let kind = not_a(&t, stringify!($t));
                        Err(err_at(&cur.path, at, kind))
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
            return Ok(String::new());
        }
        cur.text_content()
    }
}

/// A `T` the text adapter `P` reads from one element's text: the
/// element's runs and CDATA sections joined, `P` parsing them — the
/// runtime half of an `as = Text<P>` field of a derive, which reads
/// the child through this — its error placed at the byte of the
/// document the byte it is about stood at ([`Typed::text_as`]), the
/// element's `<` over a streaming source. `Got` is a marker, not
/// printed.
impl<P: TextAdapter<T>, T> ReadXml for Got<P, T> {
    type State = ();
    fn head(_: &ElementHead<'_>) -> Result<(), Error> {
        Ok(())
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        (): (),
        closed: bool,
    ) -> Result<Got<P, T>, Error> {
        if closed {
            return Err(cur.error_here(ErrorKind::Type { expected: "text".into(), found: "a self-closing element".into() }));
        }
        let mut places = Vec::new();
        let text = cur.text_content_at(&mut places)?;
        match P::parse(&text) {
            Ok(v) => Ok(Got(v, PhantomData)),
            Err(e) => Err(cur.text_as(e, &text, &places)),
        }
    }
}

/// A boxed `T` is read as `T` is, under the same names: what lets a type
/// hold itself outside a `Vec`, `Option<Box<Node>>`.
impl<T: ReadXml> ReadXml for Box<T> {
    type State = T::State;
    const TAGS: Option<&'static [&'static str]> = T::TAGS;
    const NS: Option<&'static str> = T::NS;
    fn namespaced() -> bool {
        T::namespaced()
    }
    fn __ns_walk(walk: &mut NsWalk) -> bool {
        T::__ns_walk(walk)
    }
    fn head(head: &ElementHead<'_>) -> Result<T::State, Error> {
        T::head(head)
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        state: T::State,
        closed: bool,
    ) -> Result<Self, Error> {
        T::body(cur, state, closed).map(Box::new)
    }
}


/// An element whose body is verbatim — CDATA (or plain text), its
/// sections joined, as a `]]>` in it is written across two. The escape
/// hatch as a type: the lending pulls (an owned outcome per pull) are
/// here, once, instead of in every reader that meets a CDATA section.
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
            return Err(cur.error_here(ErrorKind::Type { expected: "a verbatim body".into(), found: "a self-closing element".into() }));
        }
        // Its sections and text runs joined, a `]]>` in what was written
        // being two sections, the first ending before its `>`; whitespace
        // between them that is only indentation passed over.
        let mut out = String::new();
        loop {
            cur.src.skip_blank()?;
            let found = match cur.next_raw_at()? {
                Some((Event::Cdata(t), _)) => {
                    out.push_str(t);
                    continue;
                }
                Some((Event::Text(t), _)) => {
                    out.push_str(&t);
                    continue;
                }
                Some((Event::Comment(_) | Event::PI { .. }, _)) => continue,
                Some((Event::EndTag { .. }, _)) => {
                    cur.end_consumed = true;
                    return Ok(Cdata(out));
                }
                Some((other, _)) => Found::Named(format!("{other:?}").into()),
                None => Found::End,
            };
            return Err(cur.error_here(Error::syntax(0, "verbatim content", found).kind().clone()));
        }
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
                None => return Err(self.error_here(ErrorKind::Eof { expected: "the end tag".into(), open: None })),
            }
        }
    }

    /// Captures the current element's content — mixed or not — until
    /// its end tag, consumed here (the enclosing `element` tolerates
    /// it, the `end_consumed` protocol). Iterative: document nesting
    /// cannot deepen the call stack: the capture keeps its own stack
    /// of open children.
    pub fn mixed(&mut self) -> Result<Vec<Any>, Error> {
        let mut roots: Vec<Any> = Vec::new();
        let mut open: Vec<(String, usize, Vec<Any>)> = Vec::new();
        loop {
            let outcome: Result<Option<Any>, Error> = match self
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
                Some((Event::PI { .. }, _)) => Ok(None),
                None => Err(Error::syntax(0, "the end tag", Found::End)),
            };
            match outcome {
                Ok(Some(node)) => {
                    match open.last_mut() {
                        Some((.., children)) => children.push(node),
                        None => roots.push(node),
                    }
                }
                Ok(None) => {}
                Err(e) => return Err(self.error_here(e.kind().clone())),
            }
        }
    }
}

/// Reads a document whose root element is `root` as a `T`: the typed
/// reader over [`events`](crate::events), with the default nesting limit.
/// What follows the root is read to the end ([`Typed::finish`]). For a
/// byte source or another limit, put [`Typed`] over
/// [`Xml::events_reader`](crate::Xml::events_reader) or
/// [`Xml::events`](crate::Xml::events).
pub fn read<T: ReadXml>(input: &str, root: &str) -> Result<T, Error> {
    let mut typed = Typed::new(crate::events(input));
    let t = typed.element(root)?;
    typed.finish().map(|()| t)
}

/// [`read`] under `limits`: elements nest as deep as `limits.depth`, 128
/// unless said ([`Limits::DEFAULT`](crate::Limits::DEFAULT)).
pub fn read_with<T: ReadXml>(input: &str, root: &str, limits: parso_format::Limits) -> Result<T, Error> {
    let mut typed = Typed::new(crate::Xml::with_limits(limits).events(input));
    let t = typed.element(root)?;
    typed.finish().map(|()| t)
}

/// `expected` where `found` stands, or the end of input.
#[cold]
fn wanted(expected: String, found: Found) -> ErrorKind {
    Error::syntax(0, crate::Expected::Names(vec![expected.into()]), found).kind().clone()
}
