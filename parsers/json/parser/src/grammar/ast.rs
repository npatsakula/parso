//! The grammar path: a document lexed, mapped onto the grammar's tokens
//! through the proved bridge, and parsed by the LR tables to a named AST.
//!
//! Nothing a reader needs is here. [`read`](crate::read) and
//! [`Json`](crate::Json) ask the grammar through what `grammar!` emits at
//! compile time and build nothing at run time. This is the reference they
//! are held to, by the differential tests and the benches: the grammar
//! validated, the scanner↔parser bridge proved, the LR(1) tables compiled,
//! all in [`JsonGrammar::new`], which is why that costs a millisecond and
//! a reader costs none.

use super::{json_grammar, jsontoken, scan};
use crate::Error;
use parso_core::cfg::{Ast, Grammar, Tok};
use parso_core::lex::Spanned;

/// A JSON token's payload: either a string's or a number's raw text.
/// The variant is the payload *name* the CFG matches on
/// (`Str`/`Num`), so string and number tokens route to different
/// grammar symbols even though both carry `&str` text.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonTok<'a> {
    Str(&'a str),
    Num(&'a str),
}

fn convert(t: &JsonTok<'_>) -> &'static str {
    match t {
        JsonTok::Str(_) => "Str",
        JsonTok::Num(_) => "Num",
    }
}

/// Renders an LR failure in the house format: the byte offset of the
/// offending token (input end when the grammar wanted more), the
/// expected-terminal row — friendly names for the JSON vocabulary,
/// capped at six — and what was found.
fn lr_error(
    input: &str,
    spans: &[Spanned],
    pe: &parso_core::lr::ParseError<char, &'static str>,
) -> Error {
    let offset = spans.get(pe.pos).map(|s| s.start).unwrap_or(input.len());
    let found = spans.get(pe.pos).map(|s| crate::Found::Text(input[s.start..s.start + s.len].escape_debug().to_string()));
    Error::unexpected(offset, crate::grammar::expected_names(&pe.expected), found)
}

/// The grammar path's handle: the validated grammar, the proved bridge
/// and the LR(1) tables, built once in [`JsonGrammar::new`].
pub struct JsonGrammar {
    grammar: Grammar<
        char,
        &'static str,
        json_grammar::Node,
        json_grammar::Prod,
        json_grammar::Node,
    >,
    lr: Option<
        parso_core::lr::Lr<
            char,
            &'static str,
            json_grammar::Prod,
            json_grammar::Node,
        >,
    >,
    /// The PROVED scanner↔parser bridge (C1): the kind↔terminal
    /// bijection plus the derived print spellings — closed at
    /// construction below, so a drifted mapping is a construction
    /// failure, never a silent misparse.
    bridge: parso_core::compat::Bridge<&'static str>,
}

impl JsonGrammar {
    /// Validates the grammar, proves the bridge and compiles the tables.
    pub fn new() -> Result<JsonGrammar, Error> {
        let grammar = json_grammar::grammar();
        grammar
            .validate(&json_grammar::START)
            .map_err(|e| Error::custom(format!("grammar failed: {e}")))?;
        // The closure proof (C1): the DSL's declared mapping vs the
        // runtime lexer's rules and the grammar's vocabulary —
        // bijection both directions, spellings derived from the
        // rules. A drifted mapping dies HERE.
        let bridge = parso_core::compat::Bridge::of_literals(
            &grammar,
            jsontoken::LITERALS,
            &json_grammar::TERMINALS,
            &json_grammar::TERMINAL_KINDS,
        )
        .map_err(|e| Error::custom(format!("scanner↔parser bridge failed: {e}")))?;
        let lr = grammar.checked(&json_grammar::START).ok().and_then(|checked| parso_core::lr::Lr::try_compile(&checked));
        Ok(JsonGrammar { grammar, lr, bridge })
    }

    /// The PROVED scanner↔parser bridge — kind→terminal lookup and
    /// the rule-derived print spellings, for consumers and tests.
    pub fn bridge(&self) -> &parso_core::compat::Bridge<&'static str> {
        &self.bridge
    }

    /// Lexes and parses a whole document to the named-AST form (the
    /// reference the readers are held to).
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<
        Ast<JsonTok<'a>, json_grammar::Node, json_grammar::Prod>,
        Error,
    > {
        // The emitted scanner (the runtime tables' equal, pinned by
        // the differential; the handle carries no engine of its own).
        let spans: Vec<Spanned> = scan(input).map_err(|e| parso_core::syntax::Lexing::into_syntax(e, input.len()))?;
        let tokens: Vec<Tok<char, JsonTok<'_>>> = self.map_tokens(input, &spans)?;
        let mut asts = match &self.lr {
            Some(lr) => match lr.parse(&convert, &tokens) {
                Ok(ast) => vec![ast],
                Err(pe) => return Err(lr_error(input, &spans, &pe)),
            },
            None => self.grammar.parse(&json_grammar::START, convert, &tokens),
        };
        if asts.len() != 1 {
            return Err(Error::custom("syntax error: not a single JSON value"));
        }
        Ok(asts.pop().expect("len == 1"))
    }
}

impl JsonGrammar {
    /// Spans → grammar tokens, through the PROVED bridge. The
    /// dispatch is on the EMITTED KIND ENUM — one variant per token,
    /// total by macro construction — so a token added to the lexer
    /// is a COMPILE ERROR here until this facade grows its arm
    /// (never a string match on payload names, never a catch-all:
    /// the retired `_ => Tok::Exact('n')` arm would have parsed a
    /// lexer-grown kind as null). The exact arms take their char
    /// from the BRIDGE's proved kind→terminal data — the grammar's
    /// vocabulary (`'t'` for the `true` token) is never spelled in
    /// code. Published for benchmarks and direct use.
    pub fn map_tokens<'a>(
        &self,
        input: &'a str,
        spans: &[Spanned],
    ) -> Result<Vec<Tok<char, JsonTok<'a>>>, Error> {
        use jsontoken::JsonToken as K;
        use parso_core::compat::Term;
        let mut out = Vec::with_capacity(spans.len());
        // Nested as deep as the readers allow, so that the tree, which
        // is as deep as the input nests, can be cloned, compared and
        // printed on any stack.
        let (mut depth, max) = (0, <crate::Json as crate::Format>::LIMITS.depth);
        for s in spans {
            let text = &input[s.start..s.start + s.len];
            match jsontoken::kind_of(s.kind) {
                K::LBrace | K::LBracket if depth == max => return Err(Error::limit(s.start, "nesting", max)),
                K::LBrace | K::LBracket => depth += 1,
                K::RBrace | K::RBracket => depth -= usize::from(depth > 0),
                _ => {}
            }
            // the kind is inside the proved mapping (the bridge's
            // own totality)
            let term = self.bridge.term_of(s.kind).ok_or_else(|| {
                Error::custom(format!(
                    "token kind {} is outside the proved bridge",
                    s.kind
                ))
            })?;
            let t = match jsontoken::kind_of(s.kind) {
                K::Str => Tok::Payload(JsonTok::Str(text)),
                K::Num => Tok::Payload(JsonTok::Num(text)),
                K::LBrace
                | K::RBrace
                | K::LBracket
                | K::RBracket
                | K::Comma
                | K::Colon
                | K::True
                | K::False
                | K::Null => match term {
                    Term::Exact(c) => Tok::Exact(*c),
                    Term::Payload(_) => {
                        return Err(Error::custom(format!(
                            "kind {} is declared exact in the \
                             bridge but carries a payload — the \
                             declarations drifted from the facade",
                            s.kind
                        )));
                    }
                },
            };
            out.push(t);
        }
        Ok(out)
    }
}

