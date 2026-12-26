//! parso-xml — XML on parso: a token set in modes that the lexer checks
//! validated at construction (the `lexer!` DSL runs them at compile time), a
//! streaming event walk over a materialized token batch (lex once,
//! then walk memory — json's fused-walk lesson), a small DOM on
//! top of the events, and element structure through the cfg layer (a
//! `grammar!` whose mixed-content shape the grammar validator and the
//! LR promoter both signed off on).
//!
//! The [`Xml`] handle is the API, and it is the nesting limit and no
//! more: the lexer checks, the tables and the grammar's answers are all
//! made when this crate compiles, so a handle costs nothing to make and
//! the free functions ([`events`], [`dom`]) are the same thing with the
//! default limit. The grammar itself as a parser, the reference the
//! walks are held to, is [`XmlGrammar`].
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
//! [`print_tokens`] replays the modes: one [`SEPARATOR`] between tokens in a mode with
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
//! * **`<` or `>` in attribute values.** `<` is XML's rule. `>` is legal XML and refused
//!   here, a choice kept from before modes.
//!
//! Well-formedness is in two places. The **grammar** says what may stand
//! where, and the event walks ask it at every token (`syntax.rs`, through
//! the `choose_*` functions `grammar!` emits), so they refuse what it
//! refuses. What a CFG cannot say is in `checks.rs`, once, for the walks
//! as they go and for [`XmlGrammar::validate`] over the parsed AST: matching
//! end-tag names, unique attributes, a processing instruction's target,
//! references that name a character, a nesting limit.

#![forbid(unsafe_code)]

use parso_core::cfg::Grammar;
use parso_core::lex::LexError;
use parso_core::lex::Spanned;
use parso_core::modes::{ModedLexError, ModedLexer};
use parso_macros::grammar;
use parso_macros::lexer;

mod ast;
mod checks;
mod dom;
mod events;
mod source;
mod stream;
mod syntax;
mod typed;
pub use ast::{XmlGrammar, XmlTok};
pub use dom::{Document, Element, Node, dom};
pub use events::{Attr, Event, EventCursor, Events, OwnedEvents, events};
pub use source::{BatchSource, ScanTokSource};
pub use stream::{EventStep, ReaderEvents, StreamEvents};
pub use typed::{Any, Cdata, ElementHead, EventSource, HeadValue, ReadXml, Typed, tag_of};
// The derive and the trait share the name (serde's pattern: they
// live in different namespaces and resolve by use site).
pub use parso_macros::ReadXml;

lexer! {
    pub XmlLex {
        ws         = [' ' '\t' '\n' '\r'];
        Open       = '<' => push tag;
        TopComment = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-'? '-' '-' '>';
        TopPI      = '<' '?' ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* '?' '>';
        DocOpen    = "<!DOCTYPE" => push doc;

        mode tag {
            ws     = [' ' '\t' '\n' '\r'];
            Name   = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r' '!' '?']+;
            Eq     = '=';
            AttrDq = '"' ( [^'"' '<' '>' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '"';
            AttrSq = '\'' ( [^'\'' '<' '>' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '\'';
            Enter  = '>' => goto content;
            Empty  = "/>" => pop;
        }

        mode content {
            Text    = [^'<' '&']+;
            Entity  = '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';';
            Comment = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-'? '-' '-' '>';
            Cdata   = '<' '!' '[' "CDATA" '[' ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* ']' ']' '>';
            PI      = '<' '?' ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* '?' '>';
            Child   = '<' => push tag;
            Closing = "</" => goto close;
        }

        mode close {
            ws      = [' ' '\t' '\n' '\r'];
            EndName = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r' '!' '?']+;
            End     = '>' => pop;
        }

        mode doc {
            DocText = [^'[' '>' '"' '\'']+;
            DocDq   = '"' [^'"']* '"';
            DocSq   = '\'' [^'\'']* '\'';
            Subset  = '[' => push subset;
            DocEnd  = '>' => pop;
        }

        mode subset {
            SubText     = [^']' '"' '\'' '<' '>']+;
            SubGt       = '>';
            SubDq       = '"' [^'"']* '"';
            SubSq       = '\'' [^'\'']* '\'';
            SubComment  = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-'? '-' '-' '>';
            SubPI       = '<' '?' ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* '?' '>';
            SubEntity   = "<!ENTITY";
            SubElement  = "<!ELEMENT";
            SubAttlist  = "<!ATTLIST";
            SubNotation = "<!NOTATION";
            SubEnd      = ']' => pop;
        }
    }
}

/// Constructs the XML lexer — the DSL's own emission, built from
/// the same parsed rules the six reversible-lexer construction
/// checks validated at expansion (the checks re-run,
/// deterministically Ok). The rule list has ONE source: the
/// `lexer!` invocation — the hand `Re<char>` mirror this delegate
/// replaced was this format's copy of the bridge's facts.
pub fn lexer() -> &'static ModedLexer<char> {
    // the macro's own OnceLock cache
    xmllex::lexer()
}

// The element-structure grammar over the modes' tokens. The modes already know a name
// from text and a top-level `<` from a child's, so the grammar gets them apart. The end
// tag's name is a token like any other: a CFG can't compare it to the start tag's, so
// the AST check does that afterwards.
grammar! {
    xml_grammar {
        tokens xmllex;
        start document;
        label '<' = "<";
        label '(' = "<";
        label '\\' = "</";
        label '?' = "/>";
        label ')' = ">";
        label 'D' = "<!DOCTYPE";
        label Name = "a name";
        label EndName = "a name";
        label Text = "text";
        label Entity = "an entity";
        label AttrDq = "a double-quoted value";
        label AttrSq = "a single-quoted value";
        label Comment = "a comment";
        label TopComment = "a comment";
        label Cdata = "a CDATA section";
        label PI = "a processing instruction";
        label TopPI = "a processing instruction";
        // The scanner↔parser bridge (C1): every exact terminal linked to the token that
        // produces it, in a free vocabulary.
        terminal '<' = Open;
        terminal '(' = Child;
        terminal '\\' = Closing;
        terminal '?' = Empty;
        terminal '>' = Enter;
        terminal ')' = End;
        terminal '=' = Eq;
        terminal 'D' = DocOpen;
        terminal '!' = DocEnd;
        terminal '[' = Subset;
        terminal ']' = SubEnd;
        terminal 'g' = SubGt;
        terminal 'e' = SubEntity;
        terminal 'l' = SubElement;
        terminal 't' = SubAttlist;
        terminal 'n' = SubNotation;
        choose misc, mitem, prolog, element, attrs, close, value, content, after, more, markup;
        // The same rules as positions, for what a walk reads inside one event: a
        // tag's name, its attributes and how it closes, and an end tag.
        steps;
        label '=' = "'=' after an attribute name";
        label attrs = "'>' or an attribute";
        label value = "a quoted value";

        // One token decides every production: a DOCTYPE is an optional part of the
        // prolog and not a second shape of the document, and a tag is its name and
        // attributes before it is known to be empty or not.
        rule document {
            misc prolog element misc = "document",
        }
        rule prolog {
                         = "none",
            doctype misc = "doctyped",
        }
        rule misc {
                     = "nil",
            mitem misc = "cons",
        }
        rule mitem {
            TopComment = "comment",
            TopPI      = "pi",
        }
        rule doctype {
            'D' docitems '!' = "doctype",
        }
        rule docitems {
                     = "nil",
            docitem docitems = "cons",
        }
        rule docitem {
            DocText = "text",
            DocDq   = "dq",
            DocSq   = "sq",
            '[' subitems ']' = "subset",
        }
        rule subitems {
                     = "nil",
            subitem subitems = "cons",
        }
        rule subitem {
            SubText    = "text",
            'g'        = "gt",
            SubDq      = "dq",
            SubSq      = "sq",
            SubComment = "comment",
            SubPI      = "pi",
            'e'        = "entity",
            'l'        = "element",
            't'        = "attlist",
            'n'        = "notation",
        }
        rule element {
            '<' tag = "root",
        }
        rule child {
            '(' tag = "child",
        }
        rule tag {
            Name attrs close = "tag",
        }
        rule close {
            '>' content '\\' EndName ')' = "pair",
            '?'                           = "empty",
        }
        rule attrs {
                     = "nil",
            attr attrs = "cons",
        }
        rule attr {
            Name '=' value = "attr",
        }
        rule value {
            AttrDq = "dq",
            AttrSq = "sq",
        }
        // Text and entities that touch are one run, which is one text event: a run
        // is its first piece and `more`, and what comes `after` it is markup or the
        // end tag, never another run. The pieces are written into the productions
        // and not given a rule of their own, which would be a reduction for each.
        rule content {
                              = "nil",
            Text more after   = "text",
            Entity more after = "entity",
            markup content    = "markup",
        }
        rule after {
                           = "nil",
            markup content = "markup",
        }
        rule more {
                        = "nil",
            Text more   = "text",
            Entity more = "entity",
        }
        rule markup {
            child   = "elem",
            Comment = "comment",
            Cdata   = "cdata",
            PI      = "pi",
        }
    }
}

/// The element-structure grammar: a thin delegate over the
/// compile-time-checked DSL module.
pub fn grammar(
) -> Grammar<char, &'static str, xml_grammar::Node, xml_grammar::Prod, xml_grammar::Node> {
    xml_grammar::grammar()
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
            .map_err(Error::from_moded)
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

// ---------------------------------------------------------------------
// Printing

/// The separator `print_tokens` inserts between tokens: the lexer's
/// own separator, the smallest whitespace character.
pub const SEPARATOR: char = '\t';

/// Prints tokens through the modes: one separator between tokens in a mode with
/// whitespace, nothing in the raw modes, so tag whitespace normalizes while text,
/// attribute values, comments, CDATA and PIs come back exactly. `None` for a sequence
/// that doesn't replay through the modes or wouldn't lex back.
pub fn print_tokens(input: &str, spans: &[Spanned]) -> Option<String> {
    let tokens: Vec<_> = spans
        .iter()
        .map(|s| (s.kind, input[s.start..s.start + s.len].chars().collect::<Vec<char>>()))
        .collect();
    lexer().print(&tokens).map(|chars| chars.into_iter().collect())
}

// ---------------------------------------------------------------------
// Errors

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
}

/// One of two shapes: free-form contract texts or an engine-backed
/// syntax error carrying its byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ErrorKind {
    Message(String),
    Syntax { offset: usize, what: String },
}

impl Error {
    pub(crate) fn custom(msg: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Message(msg.into()),
        }
    }

    /// Whether this error already carries a byte offset (the typed
    /// layer anchors its head-phase errors only when not).
    pub(crate) fn is_syntax(&self) -> bool {
        matches!(self.kind, ErrorKind::Syntax { .. })
    }

    /// A syntax error at `offset`, rendered in the house format.
    fn syntax(offset: usize, what: impl std::fmt::Display) -> Error {
        Error {
            kind: ErrorKind::Syntax {
                offset,
                what: what.to_string(),
            },
        }
    }

    /// A lexing failure, carrying the engine's expected set and found
    /// byte.
    pub(crate) fn from_lex(e: LexError) -> Error {
        Error {
            kind: ErrorKind::Syntax {
                offset: e.offset,
                what: e.detail(),
            },
        }
    }

    /// A failure of the modal scan.
    pub(crate) fn from_moded(e: ModedLexError) -> Error {
        match e {
            ModedLexError::Stuck(e) => Error::from_lex(e),
            ModedLexError::PopAtBase { offset } => {
                Error::syntax(offset, "closes nothing that is open")
            }
            ModedLexError::Unclosed { .. } => Error::custom(e.to_string()),
        }
    }

    /// The byte offset this error points at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        match &self.kind {
            ErrorKind::Message(_) => None,
            ErrorKind::Syntax { offset, .. } => Some(*offset),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ErrorKind::Message(msg) => f.write_str(msg),
            ErrorKind::Syntax { offset, what } => {
                write!(f, "syntax error at byte {offset}: {what}")
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_render_in_the_house_format() {
        assert_eq!(
            Error::syntax(7, "expected '>'").to_string(),
            "syntax error at byte 7: expected '>'"
        );
        assert_eq!(Error::custom("duplicate attribute `id`").to_string(), "duplicate attribute `id`");
        assert_eq!(Error::syntax(7, "expected '>'").offset(), Some(7));
        assert_eq!(Error::custom("boom").offset(), None);
    }

}
