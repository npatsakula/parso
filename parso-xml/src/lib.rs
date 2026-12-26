//! XML on parso.
//!
//! Derive [`ReadXml`] on your types and call [`read`]; a field is a child
//! element of its name, and `#[xml(attr)]` marks one that is an attribute:
//!
//! ```
//! use parso_xml::ReadXml;
//!
//! #[derive(ReadXml, Debug, PartialEq)]
//! struct Book {
//!     #[xml(attr)]
//!     id: u64,
//!     title: String,
//!     pages: u64,
//! }
//!
//! let doc = r#"<book id="7"><title>Dune</title><pages>412</pages></book>"#;
//! let book: Book = parso_xml::read(doc, "book")?;
//! assert_eq!(book, Book { id: 7, title: "Dune".into(), pages: 412 });
//! # Ok::<(), parso_xml::Error>(())
//! ```
//!
//! [`write`] is the other way, from a type that derives [`WriteXml`],
//! which reads the same attributes, so that what it writes reads back.
//! A type marked `#[xml(ns = "http://www.w3.org/2005/Atom")]` is matched
//! by its namespace's URI whatever prefix names it, and written with its
//! `xmlns`. [`Typed::each`] reads a document's records one at a time, as
//! they come, none kept.
//!
//! What else is here:
//!
//! * [`events`] walks a document as [`Event`]s, borrowing from the input.
//! * [`dom`] builds a small tree ([`Document`], [`Element`], [`Node`]).
//! * [`Xml`] is the same with a nesting limit of your choosing, and reads
//!   from a byte source in windows ([`Xml::events_reader`]).
//! * [`Typed`] is the cursor a [`ReadXml`] written by hand reads from.
//! * [`grammar`] is XML's definition: the tokens, in modes, and the rules,
//!   each a macro call. The walks are derived from it when this crate
//!   compiles, so nothing is built at run time. The grammar itself as a
//!   parser, the reference the walks are held to, is
//!   [`grammar::XmlGrammar`].
//!
//! # The token set, in modes
//!
//! A name, a quoted value and a run of text can't share one token set: `'` has to
//! start a value in a tag, so it can't also be text. So the lexer has modes:
//!
//! * `main`, outside the document element: comments, PIs, `<!DOCTYPE`, and `<`.
//! * `tag`: names, `=`, quoted values. `>` goes to `content`, `/>` pops.
//! * `content`, which is raw: `Text` is `[^<&]+`, so quotes, `>` and whitespace are
//!   ordinary text. Entities, comments, CDATA and PIs are their own tokens, `<` pushes
//!   `tag`, and `</` goes to `close`.
//! * `close`: a name and `>`, which pops.
//! * `doc` and `subset`: a DOCTYPE and its internal subset, which nest. Quoted values
//!   and comments are tokens so a `]` or `>` inside one doesn't end anything. The
//!   DOCTYPE is skipped, not interpreted, so `&nbsp;` from a DTD stays an error.
//!
//! An element holds one stack slot however long it runs, and the stack mirrors the
//! nesting, though end-tag names stay the walk's to check. Attribute values, comments,
//! CDATA and PIs are single tokens that decide their own contents, as they always have.
//!
//! # Printing
//!
//! [`grammar::print_tokens`] replays the modes: one tab between tokens in a mode with
//! whitespace and nothing in a raw one. So `< a  b = "c" >` prints normalized and text
//! comes back exactly. Byte-exact reproduction of a whole document is out of scope.
//!
//! # Text is exact
//!
//! [`Event::Text`] is the run's bytes with entities decoded, whitespace included, as
//! XML has it, so an indented document has whitespace-only text between its elements.
//! Reading typed values with [`ReadXml`] drops the runs that are only whitespace.
//!
//! # Out of scope, deliberately
//!
//! * **DTD entities and validation.** Only the five predefined entities plus numeric
//!   `&#123;` and `&#x1F;`. `&nbsp;` is a lex error at the `&`, with the engine's
//!   expected set, not a passthrough.
//! * **Namespace resolution** (`xml:lang` is a plain name), **XML Name-production
//!   validation** (a name is whatever the token accepts), and **encoding declarations**
//!   (input is UTF-8, period).
//! * **Line-ending normalization.** `\r\n` in text stays `\r\n`.
//! * **`]]>` in text.** XML forbids it. The lexer can't see it, since longest match would
//!   only split the run, and the walk doesn't look, so it reads as text, as in quick-xml.
//! * **`<` in attribute values**, XML's rule; `>` is read there, as XML has it.
//!
//! Well-formedness is in two places. The **grammar** says what may stand
//! where, and the event walks ask it at every token (`syntax.rs`, through
//! the `choose_*` functions `grammar!` emits), so they refuse what it
//! refuses. What a CFG cannot say is in `checks.rs`, once, for the walks
//! as they go and for [`grammar::XmlGrammar::validate`] over the parsed AST: matching
//! end-tag names, unique attributes, a processing instruction's target,
//! references that name a character, a nesting limit.

#![forbid(unsafe_code)]

use parso_core::lex::Spanned;

mod checks;
mod dom;
mod error;
mod events;
pub mod grammar;
mod stream;
mod syntax;
mod typed;
mod write;

pub use dom::{Document, Element, Node, dom};
pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use events::{Attr, Event, Events, events};
pub use stream::{DEFAULT_MAX_WINDOW, EventStep, ReaderEvents, StreamEvents};
pub use typed::{Any, Cdata, ElementHead, EventSource, HeadValue, ReadXml, Typed, XML_NAMESPACE, each, read, read_with};
pub use parso_core::format::Limits;
// The derive and the trait share the name (serde's pattern: they
// live in different namespaces and resolve by use site).
pub use parso_xml_derive::{ReadXml, WriteXml};
pub use write::{write, write_into, WriteValue, WriteXml, Writer};

use grammar::{print_tokens, xmllex};

/// What `#[derive(ReadXml)]` expands to calls of, and what the tests hold
/// to the scanner. Not an API.
#[doc(hidden)]
pub mod __private {
    pub use crate::typed::{NsFound, NsWalk, tag_in, tag_of};
}

/// The XML reader: [`Xml::events`] walks a document as events,
/// [`Xml::dom`] builds a tree, [`Xml::events_reader`] streams from a
/// byte source, and [`Typed`] over any of them reads types that derive
/// [`ReadXml`]. The handle is the nesting limit and nothing else, so
/// making one costs nothing and there is nothing to share or build once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xml {
    max_depth: u32,
}

/// The default nesting limit, matching json's: the DOM builder walks
/// the event stream iteratively, but consumers of the events recurse.
pub const DEFAULT_MAX_DEPTH: u32 = 128;

impl Default for Xml {
    fn default() -> Xml {
        Xml::new()
    }
}

impl Xml {
    /// A handle with [`DEFAULT_MAX_DEPTH`] nesting.
    pub const fn new() -> Xml {
        Xml::with_max_depth(DEFAULT_MAX_DEPTH)
    }

    /// A handle with an explicit nesting limit.
    pub const fn with_max_depth(max_depth: u32) -> Xml {
        Xml { max_depth }
    }

    /// The token stream: spans and offsets are bytes, from the
    /// EMITTED scanner (the runtime tables' equal, pinned by the
    /// differential; the handle carries no engine of its own — the
    /// emitted `lex` returns the struct-of-arrays shape, zipped here
    /// for the public `Spanned` list).
    pub fn lex(&self, input: &str) -> Result<Vec<Spanned>, Error> {
        xmllex::structural(input)
            .map(|s| {
                s.spans
                    .iter()
                    .zip(&s.kinds)
                    .map(|(&(start, end), &k)| Spanned {
                        kind: k as usize,
                        start: start as usize,
                        len: (end - start) as usize,
                    })
                    .collect()
            })
            .map_err(error::moded)
    }

    /// The streaming event walk — the flagship path. The document is
    /// lexed once into a materialized batch (the emitted scanner —
    /// equal to this handle's tables by the differential suites, and
    /// faster: baked tables, no construction) and the walk then runs
    /// over memory, so the returned cursor borrows only the input.
    /// Events borrow from the input (names, comment/CDATA bodies,
    /// entity-free text runs are zero-copy); a lexing failure surfaces
    /// when the walk reaches it, as it does when streaming.
    pub fn events<'a>(&self, input: &'a str) -> Events<'a> {
        Events::new(input, self.max_depth)
    }

    /// `print_tokens` after `lex`: whitespace inside tags normalizes and text comes
    /// back exactly. `None` is out of reach from a lex, by the second law.
    pub fn round_trip(&self, input: &str) -> Result<String, Error> {
        let spans = self.lex(input)?;
        print_tokens(input, &spans)
            .ok_or_else(|| Error::custom("a lexed document always prints"))
    }
}
