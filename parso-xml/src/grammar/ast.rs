//! The grammar path: a document lexed, mapped onto the grammar's tokens
//! through the proved bridge, parsed by the direct-coded LR tier to a
//! named AST, and checked for what a CFG cannot say.
//!
//! Nothing a reader needs is here. The event walks ask the grammar
//! through what `grammar!` emits at compile time and build nothing at run
//! time. This is the reference they are held to, by the differential
//! tests and the benches: the grammar validated and the scanner↔parser
//! bridge proved in [`XmlGrammar::new`], which is why that costs
//! milliseconds and [`Xml::new`](crate::Xml::new) costs nothing.

use super::{xml_grammar, xmllex};
use crate::{Error, checks};
use parso_core::cfg::{Ast, Grammar, Tok};
use parso_core::lex::Spanned;

/// An XML payload token: the tokens whose text the consumer reads.
/// The names double as the payload names the CFG matches on. A DOCTYPE's
/// tokens are all [`XmlTok::Doctype`], since nothing reads them.
#[derive(Debug, Clone, PartialEq)]
pub enum XmlTok<'a> {
    Name(&'a str),
    EndName(&'a str),
    Text(&'a str),
    Entity(&'a str),
    AttrDq(&'a str),
    AttrSq(&'a str),
    Comment(&'a str),
    TopComment(&'a str),
    Cdata(&'a str),
    PI(&'a str),
    TopPI(&'a str),
    Doctype(&'static str, &'a str),
}

/// The grammar path's handle: the validated grammar and the proved
/// bridge, built once in [`XmlGrammar::new`].
pub struct XmlGrammar {
    #[allow(dead_code)]
    grammar: Grammar<
        char,
        &'static str,
        xml_grammar::Node,
        xml_grammar::Prod,
        xml_grammar::Node,
    >,
    /// The PROVED scanner↔parser bridge (C1): kind↔terminal bijection
    /// plus derived print spellings, closed at construction — a
    /// drifted mapping is a construction failure, never a silent
    /// misparse (`</` lexed but read as `?`'s stand-in, say).
    bridge: parso_core::compat::Bridge<&'static str>,
    max_depth: u32,
}

impl XmlGrammar {
    /// Validates the grammar and proves the bridge, with
    /// [`DEFAULT_MAX_DEPTH`](crate::DEFAULT_MAX_DEPTH) nesting.
    pub fn new() -> Result<XmlGrammar, Error> {
        XmlGrammar::with_max_depth(crate::DEFAULT_MAX_DEPTH)
    }

    /// Like [`XmlGrammar::new`], with an explicit nesting limit for
    /// [`XmlGrammar::validate`].
    pub fn with_max_depth(max_depth: u32) -> Result<XmlGrammar, Error> {
        let grammar = xml_grammar::grammar();
        grammar
            .validate(&xml_grammar::START)
            .map_err(|e| Error::custom(format!("grammar failed: {e}")))?;
        // The closure proof (C1): the declared mapping vs the runtime
        // lexer's rules and the grammar's vocabulary — bijection both
        // directions, every exact terminal's spelling derived from
        // its rule (`LtSlash` prints "</", the grammar's `\`).
        let bridge = parso_core::compat::Bridge::of_literals(
            &grammar,
            xmllex::LITERALS,
            &xml_grammar::TERMINALS,
            &xml_grammar::TERMINAL_KINDS,
        )
        .map_err(|e| Error::custom(format!("scanner↔parser bridge failed: {e}")))?;
        Ok(XmlGrammar { grammar, bridge, max_depth })
    }

    /// The PROVED scanner↔parser bridge — kind→terminal lookup and
    /// the rule-derived print spellings, for consumers and tests.
    pub fn bridge(&self) -> &parso_core::compat::Bridge<&'static str> {
        &self.bridge
    }

    /// Lexes and parses to the named-AST form, the deserialization
    /// half of [`XmlGrammar::validate`]. The AST carries no byte offsets, so
    /// its structural errors render from the LR row.
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<Ast<XmlTok<'a>, xml_grammar::Node, xml_grammar::Prod>, Error> {
        // Ending inside a mode is left to the parser, which can say what it expected.
        // A byte order mark is passed over, as the event walks pass it.
        let bom = crate::events::bom_len(input.as_bytes()).unwrap_or(0);
        let scanned = xmllex::structural_open(&input[bom..])
            .map_err(|e| Error::from_moded(e).shifted(bom))?
            .0;
        let spans: Vec<Spanned> = scanned
            .spans
            .iter()
            .zip(&scanned.kinds)
            .map(|(&(start, end), &k)| Spanned {
                kind: k as usize,
                start: bom + start as usize,
                len: (end - start) as usize,
            })
            .collect();
        let tokens = self.map_tokens(input, &spans)?;
        // The direct-coded tier: same decisions and errors as `Lr::parse`
        // (tests/direct_lr.rs), and the grammar is LR(1) by its own pin.
        let kinds: Vec<u8> = spans.iter().map(|s| s.kind as u8).collect();
        let mut tape = Vec::with_capacity(kinds.len() * 2);
        if let Err(pe) = xml_grammar::parse_kinds(&kinds, &mut tape) {
            return Err(lr_error(input, &spans, &pe));
        }
        let shapes = xml_grammar::rule_shapes();
        let mut tree = parso_core::tape::Tree::new();
        tree.fold(&shapes, &tape);
        Ok(tree.to_ast(&shapes, |t| match &tokens[t as usize] {
            Tok::Payload(p) => p.clone(),
            Tok::Exact(_) => unreachable!("exact terminals are not children"),
        }))
    }

    /// The grammar path's full verdict: parse, then check what a CFG
    /// cannot express and the event walk refuses (end-tag name equality,
    /// attribute uniqueness, character references in range, a processing
    /// instruction's target, the nesting limit).
    pub fn validate(&self, input: &str) -> Result<(), Error> {
        let ast = self.parse_ast(input)?;
        checks::check(&ast, 0, self.max_depth)
    }
}

impl XmlGrammar {
    /// Maps byte-engine spans to CFG tokens through the PROVED
    /// bridge. The dispatch is on the EMITTED KIND ENUM — one
    /// variant per token, total by macro construction — so a token
    /// added to the lexer is a COMPILE ERROR here until this facade
    /// grows its arm (never a string match on payload names, never
    /// a catch-all: the old `_ => Tok::Exact('?')` folded `SlashGt`
    /// and any lexer-grown kind into `/>`'s stand-in). Payload arms
    /// build this facade's own exhaustive `XmlTok`; the exact arms
    /// take their char from the BRIDGE's proved kind→terminal data —
    /// the grammar's free vocabulary (`</` is its `\`, `/>` its
    /// `?`) is never spelled in code. Published for benchmarks and
    /// direct use.
    pub fn map_tokens<'a>(
        &self,
        input: &'a str,
        spans: &[Spanned],
    ) -> Result<Vec<Tok<char, XmlTok<'a>>>, Error> {
        use parso_core::compat::Term;
        use xmllex::XmlLex as K;
        let mut out = Vec::with_capacity(spans.len());
        for s in spans {
            let text = &input[s.start..s.start + s.len];
            // the kind is inside the proved mapping (the bridge's
            // own totality — kinds beyond it cannot come from the
            // scanner this handle lexed with)
            let term = self.bridge.term_of(s.kind).ok_or_else(|| {
                Error::custom(format!(
                    "token kind {} is outside the proved bridge",
                    s.kind
                ))
            })?;
            let t = match xmllex::kind_of(s.kind) {
                K::Name => Tok::Payload(XmlTok::Name(text)),
                K::EndName => Tok::Payload(XmlTok::EndName(text)),
                K::Text => Tok::Payload(XmlTok::Text(text)),
                K::Entity => Tok::Payload(XmlTok::Entity(text)),
                K::AttrDq => Tok::Payload(XmlTok::AttrDq(text)),
                K::AttrSq => Tok::Payload(XmlTok::AttrSq(text)),
                K::Comment => Tok::Payload(XmlTok::Comment(text)),
                K::TopComment => Tok::Payload(XmlTok::TopComment(text)),
                K::Cdata => Tok::Payload(XmlTok::Cdata(text)),
                K::PI => Tok::Payload(XmlTok::PI(text)),
                K::TopPI => Tok::Payload(XmlTok::TopPI(text)),
                K::DocText => Tok::Payload(XmlTok::Doctype("DocText", text)),
                K::DocDq => Tok::Payload(XmlTok::Doctype("DocDq", text)),
                K::DocSq => Tok::Payload(XmlTok::Doctype("DocSq", text)),
                K::SubText => Tok::Payload(XmlTok::Doctype("SubText", text)),
                K::SubDq => Tok::Payload(XmlTok::Doctype("SubDq", text)),
                K::SubSq => Tok::Payload(XmlTok::Doctype("SubSq", text)),
                K::SubComment => Tok::Payload(XmlTok::Doctype("SubComment", text)),
                K::SubPI => Tok::Payload(XmlTok::Doctype("SubPI", text)),
                K::Open | K::Child | K::Closing | K::Empty | K::Enter | K::End
                | K::Eq | K::DocOpen | K::DocEnd | K::Subset | K::SubEnd | K::SubGt
                | K::SubEntity | K::SubElement | K::SubAttlist | K::SubNotation => match term {
                    Term::Exact(c) => Tok::Exact(*c),
                    Term::Payload(_) => {
                        return Err(Error::custom(format!(
                            "kind {} is declared exact in the \
                             bridge but carries a payload — the \
                             declarations drifted from the facade",
                            s.kind
                        )))
                    }
                },
            };
            out.push(t);
        }
        Ok(out)
    }
}

/// Renders an LR failure in the house format: the byte offset of the
/// offending token (input end when the grammar wanted more), the
/// expected-terminal row named through the DSL's labels, and what was
/// found.
fn lr_error(
    input: &str,
    spans: &[Spanned],
    pe: &parso_core::lr::ParseError<char, &'static str>,
) -> Error {
    let offset = spans
        .get(pe.pos)
        .map(|s| s.start)
        .unwrap_or(input.len());
    let found = spans
        .get(pe.pos)
        .map(|s| {
            let text = &input[s.start..s.start + s.len];
            format!("found `{}`", text.escape_debug())
        })
        .unwrap_or_else(|| "found end of input".to_string());
    let mut parts: Vec<String> = pe
        .expected
        .iter()
        .map(xml_grammar::describe_expected)
        .collect();
    if parts.len() > 6 {
        parts.truncate(6);
        parts.push("...".to_string());
    }
    let list = parts
        .iter()
        .enumerate()
        .fold(String::new(), |acc, (i, p)| {
            if i == 0 {
                p.clone()
            } else if i + 1 == parts.len() {
                format!("{acc} or {p}")
            } else {
                format!("{acc}, {p}")
            }
        });
    Error::syntax(offset, format!("expected {list}, {found}"))
}

