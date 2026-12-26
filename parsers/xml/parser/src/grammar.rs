//! XML as parso sees it, one `parser!`: the tokens in modes and the
//! rules, and the grammar run as a parser ([`XmlGrammar`]).
//!
//! Nothing here is needed to read XML. The event walks, the DOM and the
//! typed reader are built on what the macro emits when this crate
//! compiles. The module is public as the worked example of a format with
//! modes, and for the tests and benches that hold the walks to the grammar.

use parso_core::lex::Spanned;
use parso_macros::parser;

mod ast;
/// The batch prototype over the grammar's semantics, held to the walks by
/// the tests; not a reader's entry point.
#[doc(hidden)]
pub mod events;
pub use ast::{XmlGrammar, XmlTok};

parser! {
    pub xml {
        let name    = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r' '!' '?']+;
        let entity  = '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';';
        let comment = "<!--" ( [^'-'] | '-' [^'-'] )* "-->";
        let pi      = "<?" ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* "?>";

        ws = [' ' '\t' '\n' '\r'];
        Open "<"                         = '<' => push tag;
        Comment "a comment"              = comment;
        PI "a processing instruction"    = pi;
        DocOpen "<!DOCTYPE"              = "<!DOCTYPE" => push doc;

        mode tag {
            ws = [' ' '\t' '\n' '\r'];
            Name "a name"                      = name;
            Eq "'=' after an attribute name"   = '=';
            AttrDq "a double-quoted value"     = '"' ( [^'"' '<' '&'] | entity )* '"';
            AttrSq "a single-quoted value"     = '\'' ( [^'\'' '<' '&'] | entity )* '\'';
            Enter                              = '>' => goto content;
            Empty "/>"                         = "/>" => pop;
        }

        mode content {
            Text "text"                   = [^'<' '&']+;
            Entity "an entity"            = entity;
            Comment "a comment"           = comment;
            Cdata "a CDATA section"       = "<![CDATA[" ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* "]]>";
            PI "a processing instruction" = pi;
            Child "<"                     = '<' => push tag;
            Closing "</"                  = "</" => goto close;
        }

        mode close {
            ws = [' ' '\t' '\n' '\r'];
            EndName "a name" = name;
            End ">"          = '>' => pop;
        }

        mode doc {
            DocText = [^'[' '>' '"' '\'']+;
            DocDq   = '"' [^'"']* '"';
            DocSq   = '\'' [^'\'']* '\'';
            Subset  = '[' => push subset;
            DocEnd  = '>' => pop;
        }

        mode subset {
            SubText                       = [^']' '"' '\'' '<' '>']+;
            SubGt                         = '>';
            SubDq                         = '"' [^'"']* '"';
            SubSq                         = '\'' [^'\'']* '\'';
            Comment "a comment"           = comment;
            PI "a processing instruction" = pi;
            SubEntity                     = "<!ENTITY";
            SubElement                    = "<!ELEMENT";
            SubAttlist                    = "<!ATTLIST";
            SubNotation                   = "<!NOTATION";
            SubEnd                        = ']' => pop;
        }

        start document;
        no_ast;
        nesting unlimited;
        semantics;
        // The methods the event walk stops after, each an event as it is
        // made: a start, an empty tag, an end tag, a run of text or of a
        // reference, and a comment, a CDATA section or a processing
        // instruction at either level. `@opened` and `@dup` are the walk's
        // own: they find, they emit nothing, and run inside the walk.
        output start, empty, end, run_text, run_entity, mitem_comment, mitem_pi, markup_comment, markup_cdata, markup_pi;

        rule document {
            misc prolog element misc = "document",
        }
        silent choose rule prolog {
                         = "none",
            doctype misc = "doctyped",
        }
        silent choose rule misc {
                       = "nil",
            mitem misc = "cons",
        }
        choose rule mitem {
            Comment = "comment",
            PI      = "pi",
        }
        silent rule doctype {
            DocOpen docitems DocEnd = "doctype",
        }
        silent choose rule docitems {
                             = "nil",
            docitem docitems = "cons",
        }
        silent choose rule docitem {
            DocText                 = "text",
            DocDq                   = "dq",
            DocSq                   = "sq",
            Subset subitems SubEnd  = "subset",
        }
        silent choose rule subitems {
                             = "nil",
            subitem subitems = "cons",
        }
        silent choose rule subitem {
            SubText     = "text",
            SubGt       = "gt",
            SubDq       = "dq",
            SubSq       = "sq",
            Comment     = "comment",
            PI          = "pi",
            SubEntity   = "entity",
            SubElement  = "element",
            SubAttlist  = "attlist",
            SubNotation = "notation",
        }
        silent choose rule element {
            Open tag = "root",
        }
        silent rule child {
            Child tag = "child",
        }
        silent rule tag {
            Name attrs @opened close = "tag",
        }
        silent choose rule close {
            Enter @start content Closing EndName End @end = "pair",
            Empty @empty                                  = "empty",
        }
        silent choose rule attrs "'>' or an attribute" {
                       = "nil",
            attr attrs = "cons",
        }
        rule attr {
            Name @dup Eq value = "attr",
        }
        choose rule value "a quoted value" {
            AttrDq = "dq",
            AttrSq = "sq",
        }
        // Text and entities that touch are one run, which is one text event: a run
        // is its first piece and `more`, and what comes `after` it is markup or the
        // end tag, never another run.
        silent choose rule content {
                                          = "nil",
            Text more @run_text after     = "text",
            Entity more @run_entity after = "entity",
            markup content                = "markup",
        }
        silent choose rule after {
                           = "nil",
            markup content = "markup",
        }
        silent choose rule more {
                                      = "nil",
            Text @piece_text more     = "text",
            Entity @piece_entity more = "entity",
        }
        choose rule markup {
            child   = "elem",
            Comment = "comment",
            Cdata   = "cdata",
            PI      = "pi",
        }
    }
}

/// The token stream: spans and offsets are bytes, from the
/// EMITTED scanner (the runtime tables' equal, pinned by the
/// differential; the emitted `lex` returns the struct-of-arrays shape, zipped here
/// for the public `Spanned` list).
pub fn lex(input: &str) -> Result<Vec<Spanned>, crate::Error> {
    xml::token::structural(input)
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
        .map_err(crate::error::moded)
}

/// `print_tokens` after `lex`: whitespace inside tags normalizes and text comes
/// back exactly. `None` is out of reach from a lex, by the second law.
pub fn round_trip(input: &str) -> Result<String, crate::Error> {
    let spans = lex(input)?;
    print_tokens(input, &spans)
        .ok_or_else(|| crate::Error::custom("a lexed document always prints"))
}


/// Prints tokens through the modes: one tab between tokens in a mode with
/// whitespace, nothing in the raw modes, so tag whitespace normalizes while text,
/// attribute values, comments, CDATA and PIs come back exactly. `None` for a sequence
/// that doesn't replay through the modes or wouldn't lex back.
pub fn print_tokens(input: &str, spans: &[Spanned]) -> Option<String> {
    let tokens: Vec<_> = spans.iter().map(|s| (s.kind, input[s.start..s.start + s.len].as_bytes())).collect();
    String::from_utf8(xml::token::IR.print(&tokens)?).ok()
}

