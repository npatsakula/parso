//! XML as parso sees it: the tokens in `lexer!`, in modes, the rules in
//! `grammar!`, and the grammar run as a parser ([`XmlGrammar`]).
//!
//! Nothing here is needed to read XML. The event walks, the DOM and the
//! typed reader are built on what the two macros emit when this crate
//! compiles. The module is public as the worked example of a format with
//! modes, and for the tests and benches that hold the walks to the grammar.

use parso_core::lex::Spanned;
use parso_macros::{grammar, lexer};

mod ast;
/// The batch prototype over the grammar's semantics, held to the walks by
/// the tests; not a reader's entry point.
#[doc(hidden)]
pub mod events;
pub use ast::{XmlGrammar, XmlTok};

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
            AttrDq = '"' ( [^'"' '<' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '"';
            AttrSq = '\'' ( [^'\'' '<' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '\'';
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

// The element-structure grammar over the modes' tokens. The modes already know a name
// from text and a top-level `<` from a child's, so the grammar gets them apart. The end
// tag's name is a token like any other: a CFG can't compare it to the start tag's, so
// the semantic check does that afterwards.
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
        // The scanner↔parser bridge: every exact terminal linked to the token that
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
        // The same rules as the semantics `validate` folds: a method per
        // production, run by the direct LR walk as the production reduces,
        // over the scanner's raw spans and kinds.
        semantics;
        // The methods the event walk stops after, each an event as it is
        // made: a start, an empty tag, an end tag, a run of text or of a
        // reference, and a comment, a CDATA section or a processing
        // instruction at either level. `@opened` and `@dup` are the walk's
        // own: they find, they emit nothing, and run inside the walk.
        output start, empty, end, run_text, run_entity, mitem_comment, mitem_pi, markup_comment, markup_cdata, markup_pi;
        silent prolog, misc, doctype, docitems, docitem, subitems, subitem, element, child, tag, close, attrs, content, after;
        label '=' = "'=' after an attribute name";
        label attrs = "'>' or an attribute";
        label value = "a quoted value";

        // One token decides every production: a DOCTYPE is an optional part of the
        // prolog and not a second shape of the document, and a tag is its name and
        // attributes before it is known to be empty or not.
        //
        // The positioned actions are where an event is made, each named for
        // the one the walks emit there: `@opened` once a tag's name and
        // attributes are read (its duplicates are found there), `@dup` at
        // an attribute's name, `@start` and `@empty` once the `>` or the
        // `/>` says which it is, `@end` once an end tag's `>` is read, and
        // `@run_text`/`@run_entity` once a run of text is whole. An action
        // of more than one symbol reduces on the token after its prefix,
        // so its event is made as the next token is looked at, never after
        // it: a start tag before its first child, a run before the markup
        // that ends it. One of a single symbol (`@dup`, `@start`, `@empty`)
        // the walk reduces as that symbol is shifted, whatever stands after.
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
            Name attrs @opened close = "tag",
        }
        rule close {
            '>' @start content '\\' EndName ')' @end = "pair",
            '?' @empty                           = "empty",
        }
        rule attrs {
                     = "nil",
            attr attrs = "cons",
        }
        rule attr {
            Name @dup '=' value = "attr",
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
            Text more @run_text after     = "text",
            Entity more @run_entity after = "entity",
            markup content                = "markup",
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

/// The token stream: spans and offsets are bytes, from the
/// EMITTED scanner (the runtime tables' equal, pinned by the
/// differential; the emitted `lex` returns the struct-of-arrays shape, zipped here
/// for the public `Spanned` list).
pub fn lex(input: &str) -> Result<Vec<Spanned>, crate::Error> {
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
    String::from_utf8(xmllex::IR.print(&tokens)?).ok()
}

