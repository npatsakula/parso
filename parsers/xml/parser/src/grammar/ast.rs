//! The grammar path: a document lexed, mapped onto the grammar's tokens
//! through the proved bridge, and parsed by the direct-coded LR tier to
//! its reductions. [`XmlGrammar::validate`] checks what a CFG cannot say
//! through the grammar's `semantics;` — a method per production, which
//! the LR walk runs as the production reduces over the scanner's raw
//! spans and kinds and [`checks::Checker`] folds into summaries — building
//! no tree, token list or span list. [`XmlGrammar::parse_ast`] maps the
//! whole stream through the bridge and folds the same reductions into
//! the named AST.
//!
//! Nothing a reader needs is here. The event walks ask the grammar
//! through what `grammar!` emits at compile time and build nothing at run
//! time. This is the reference they are held to, by the differential
//! tests and the benches: the grammar validated and the scanner↔parser
//! bridge proved in [`XmlGrammar::new`], which is why that costs
//! milliseconds and [`Xml::new`](crate::Xml::new) costs nothing.

use super::xml::{grammar as xml_grammar, semantics, token as xmllex};
use crate::{Error, checks};
use parso_core::cfg::{Ast, Grammar, Tok};
use parso_core::compat::{Bridge, Term};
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
    Cdata(&'a str),
    PI(&'a str),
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
    /// The PROVED scanner↔parser bridge: kind↔terminal bijection
    /// plus derived print spellings, closed at construction — a
    /// drifted mapping is a construction failure, never a silent
    /// misparse (`</` lexed but read as `?`'s stand-in, say).
    bridge: Bridge<&'static str>,
    max_depth: u32,
}

impl XmlGrammar {
    /// Validates the grammar and proves the bridge, with
    /// [`Limits::DEFAULT`](crate::Limits::DEFAULT) nesting.
    pub fn new() -> Result<XmlGrammar, Error> {
        XmlGrammar::with_limits(crate::Limits::DEFAULT)
    }

    /// Like [`XmlGrammar::new`], with an explicit nesting limit for
    /// [`XmlGrammar::validate`].
    pub fn with_limits(limits: crate::Limits) -> Result<XmlGrammar, Error> {
        let grammar = xml_grammar::grammar();
        grammar
            .validate(&xml_grammar::START)
            .map_err(|e| Error::custom(format!("grammar failed: {e}")))?;
        // The closure proof: the declared mapping vs the runtime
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
        Ok(XmlGrammar { grammar, bridge, max_depth: limits.depth_u32() })
    }

    /// The PROVED scanner↔parser bridge — kind→terminal lookup and
    /// the rule-derived print spellings, for consumers and tests.
    pub fn bridge(&self) -> &Bridge<&'static str> {
        &self.bridge
    }

    /// Lexes and parses to the named-AST form. The AST carries no byte offsets,
    /// so its structural errors render from the LR row.
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<Ast<XmlTok<'a>, xml_grammar::Node, xml_grammar::Prod>, Error> {
        let (tree, tokens) = self.parse_tree(input)?;
        let shapes = xml_grammar::rule_shapes();
        Ok(tree.to_ast(&shapes, |t| match &tokens[t as usize] {
            Tok::Payload(p) => p.clone(),
            Tok::Exact(_) => unreachable!("exact terminals are not children"),
        }))
    }

    fn parse_tree<'a>(
        &self,
        input: &'a str,
    ) -> Result<(parso_core::tape::Tree, Vec<Tok<char, XmlTok<'a>>>), Error> {
        let (tokens, tape) = self.parse_tape(input)?;
        let shapes = xml_grammar::rule_shapes();
        let mut tree = parso_core::tape::Tree::new();
        tree.fold(&shapes, &tape);
        Ok((tree, tokens))
    }

    /// Lexes and maps the tokens, keeping their spans for parser errors.
    fn scan_tokens<'a>(
        &self,
        input: &'a str,
    ) -> Result<(Vec<Tok<char, XmlTok<'a>>>, Vec<Spanned>), Error> {
        let (scanned, bom) = scan(input)?;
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
        Ok((tokens, spans))
    }

    /// Parses the mapped tokens to the reduce tape.
    fn parse_tape<'a>(
        &self,
        input: &'a str,
    ) -> Result<(Vec<Tok<char, XmlTok<'a>>>, Vec<parso_core::tape::Reduction>), Error> {
        let (tokens, spans) = self.scan_tokens(input)?;
        // The direct-coded tier: same decisions and errors as `Lr::parse`
        // (tests/direct_lr.rs), and the grammar is LR(1) by its own pin.
        let kinds: Vec<u8> = spans.iter().map(|s| s.kind as u8).collect();
        let mut tape = Vec::with_capacity(kinds.len() * 2);
        if let Err(pe) = xml_grammar::parse_kinds(&kinds, &mut tape) {
            return Err(lr_error(input, spans.get(pe.pos).map(|s| (s.start, s.len)), &pe));
        }
        Ok((tokens, tape))
    }

    /// The grammar path's full verdict: parse, then check what a CFG
    /// cannot express and the event walk refuses (end-tag name equality,
    /// attribute uniqueness, character references in range, a processing
    /// instruction's target, the nesting limit). The grammar's semantics
    /// (`checks::Checker`) fold summaries as the direct LR walk reduces,
    /// over the scanner's raw spans and kinds; no tape, tree, token list
    /// or span list is built. A method reads a production's own symbols:
    /// a name where a rule reads one, a text where a check reads it.
    pub fn validate(&self, input: &str) -> Result<(), Error> {
        let (scanned, bom) = scan(input)?;
        let mut checker = checks::Checker::new(self.max_depth);
        match xml_grammar::semantics::parse_tokens(&input[bom..], &scanned.spans, &scanned.kinds, &mut checker) {
            Ok(root) => checker.finish(root),
            Err(semantics::Error::Semantic(never)) => match never {},
            Err(semantics::Error::Syntax(_)) => {
                // The walk refused the tokens; its row is asked of the
                // same walk again, cold, for the error the walks' own
                // wording renders (the semantics' is the tree's).
                let mut tape = Vec::new();
                match xml_grammar::parse_kinds(&scanned.kinds, &mut tape) {
                    Err(pe) => Err(lr_error(input, found_at(&scanned.spans, bom, pe.pos), &pe)),
                    Ok(()) => unreachable!("the same walk over the same tokens refused"),
                }
            }
        }
    }
}

/// The scan after a byte order mark, which is passed over as the event
/// walks pass it: `bom` is where the scanned text begins in `input`, and
/// the scan's spans are of that text. Ending inside a mode is left to
/// the parser, which can say what it expected.
fn scan(input: &str) -> Result<(xmllex::Structural, usize), Error> {
    let bom = crate::events::bom_len(input.as_bytes()).unwrap_or(0);
    let scanned = xmllex::structural_open(&input[bom..])
        .map_err(|e| crate::error::moded(e).shifted(bom))?
        .0;
    Ok((scanned, bom))
}

/// The token at `pos` of the scan, as the input's bytes: its start and
/// length in the whole input, `bom` past the mark. `None` where the
/// grammar wanted more than there is.
fn found_at(spans: &[(u32, u32)], bom: usize, pos: usize) -> Option<(usize, usize)> {
    spans.get(pos).map(|&(start, end)| (bom + start as usize, (end - start) as usize))
}

impl XmlGrammar {
    /// Maps byte-engine spans to CFG tokens through the PROVED bridge,
    /// each by the facade's one exhaustive dispatch on the lexer's kind
    /// (`map_token`): the AST path's mapping, published for benchmarks
    /// and direct use.
    pub fn map_tokens<'a>(
        &self,
        input: &'a str,
        spans: &[Spanned],
    ) -> Result<Vec<Tok<char, XmlTok<'a>>>, Error> {
        use xmllex::Token as K;
        let mut out = Vec::with_capacity(spans.len());
        let mut depth = 0usize;
        for s in spans {
            match xmllex::kind_of(s.kind) {
                K::Enter => {
                    if depth >= self.max_depth as usize {
                        return Err(Error::limit(s.start, "nesting", self.max_depth as usize));
                    }
                    depth += 1;
                }
                K::Closing => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            out.push(self.map_token(s.kind, &input[s.start..s.start + s.len])?);
        }
        Ok(out)
    }

    /// One scanner token as a CFG token through the PROVED bridge: THE
    /// dispatch every path maps by, on the EMITTED KIND ENUM — one
    /// variant per token, total by macro construction — so a token
    /// added to the lexer is a COMPILE ERROR here until this facade
    /// grows its arm (never a string match on payload names, never
    /// a catch-all, which would fold any lexer-grown kind into a
    /// stand-in). [`map_tokens`](Self::map_tokens) runs it over a whole
    /// document. Payload arms build this facade's own exhaustive
    /// `XmlTok`; the exact arms take their char from the BRIDGE's proved
    /// kind→terminal data — the grammar's free vocabulary (`</` is its
    /// `\`, `/>` its `?`) is never spelled in code. (`validate` reads no
    /// tokens through here: the grammar's semantics hand each production
    /// its own payloads' text, by the grammar's `terminal` declarations
    /// the bridge is proved from.)
    #[inline]
    pub(crate) fn map_token<'a>(&self, kind: usize, text: &'a str) -> Result<Tok<char, XmlTok<'a>>, Error> {
        use xmllex::Token as K;
        // the kind is inside the proved mapping (the bridge's
        // own totality — kinds beyond it cannot come from the
        // scanner this handle lexed with)
        let term = self.bridge.term_of(kind).ok_or_else(|| {
            Error::custom(format!(
                "token kind {kind} is outside the proved bridge"
            ))
        })?;
        Ok(match xmllex::kind_of(kind) {
            K::Name => Tok::Payload(XmlTok::Name(text)),
            K::EndName => Tok::Payload(XmlTok::EndName(text)),
            K::Text => Tok::Payload(XmlTok::Text(text)),
            K::Entity => Tok::Payload(XmlTok::Entity(text)),
            K::AttrDq => Tok::Payload(XmlTok::AttrDq(text)),
            K::AttrSq => Tok::Payload(XmlTok::AttrSq(text)),
            K::Comment => Tok::Payload(XmlTok::Comment(text)),
            K::Cdata => Tok::Payload(XmlTok::Cdata(text)),
            K::PI => Tok::Payload(XmlTok::PI(text)),
            K::DocText => Tok::Payload(XmlTok::Doctype("DocText", text)),
            K::DocDq => Tok::Payload(XmlTok::Doctype("DocDq", text)),
            K::DocSq => Tok::Payload(XmlTok::Doctype("DocSq", text)),
            K::SubText => Tok::Payload(XmlTok::Doctype("SubText", text)),
            K::SubDq => Tok::Payload(XmlTok::Doctype("SubDq", text)),
            K::SubSq => Tok::Payload(XmlTok::Doctype("SubSq", text)),
            K::Open | K::Child | K::Closing | K::Empty | K::Enter | K::End
            | K::Eq | K::DocOpen | K::DocEnd | K::Subset | K::SubEnd | K::SubGt
            | K::SubEntity | K::SubElement | K::SubAttlist | K::SubNotation => match term {
                Term::Exact(c) => Tok::Exact(*c),
                Term::Payload(_) => {
                    return Err(Error::custom(format!(
                        "kind {kind} is declared exact in the \
                         bridge but carries a payload — the \
                         declarations drifted from the facade"
                    )))
                }
            },
        })
    }
}

/// Renders an LR failure in the house format: the byte offset of the
/// offending token — `found`, its start and length in the input; none
/// when the grammar wanted more, which is the input's end — the
/// expected-terminal row named through the DSL's labels, and what was
/// found.
fn lr_error(
    input: &str,
    found: Option<(usize, usize)>,
    pe: &parso_core::lr::ParseError<char, &'static str>,
) -> Error {
    let offset = found.map_or(input.len(), |(start, _)| start);
    let found = found.map(|(start, len)| {
        crate::Found::Text(input[start..start + len].escape_debug().to_string())
    });
    let expected: Vec<String> = pe.expected.iter().map(xml_grammar::describe_expected).collect();
    Error::unexpected(offset, expected, found)
}

