//! parso-xml — XML on parso: a token set the six lexer checks validated
//! at construction (the `lexer!` DSL runs them at compile time), a
//! streaming event walk over a materialized token batch (lex once,
//! then walk memory — json's fused-walk lesson), a small DOM on
//! top of the events, and element structure through the cfg layer (a
//! `grammar!` whose mixed-content shape the grammar validator and the
//! LR promoter both signed off on).
//!
//! The [`Xml`] handle is the API: construct once (lexer checks, byte
//! tables, grammar validation, LR promotion), parse many times. The
//! free functions ([`events`], [`dom`]) construct a fresh `Xml` per
//! call and pay the construction cost every time.
//!
//! # The token set, as the checks taught it
//!
//! * **One `Word` token plays every name-and-text role** — element
//!   names, attribute names, text words. No regular token set can tell
//!   a name from text (same characters, different position); the
//!   grammar and the walker position them.
//! * **Text is whitespace-significant at the token level**: `Word`
//!   excludes whitespace entirely, because a token whose language
//!   continues past the separator cannot exist — check 5 rejects a
//!   broad text token like "anything but <" outright (ab + space is a
//!   prefix of "ab c", so printing two text tokens could re-lex as
//!   one). A text run therefore lexes as `Word` tokens separated by
//!   whitespace runs and the consumer rejoins — exactly XML's
//!   element-content whitespace normalization, and the walk presents
//!   it that way: one [`Event::Text`] per run, interior whitespace
//!   runs collapsed to a single space, leading and trailing
//!   whitespace of the run dropped.
//! * `Word` also excludes the tag punctuation, `/`, `&`, `=` and both
//!   quotes. `<`/`>` because maximal munch would otherwise eat them
//!   into names (check 2 against the punctuation tokens); `&` because
//!   entities are their own token; `=` so the `Eq` token can sit
//!   between an attribute name and its value (again check 2: a Word
//!   containing `=` overlaps `Eq` and no attribute could ever parse).
//!   `/` is the subtle one — *not* a check failure but a maximal-munch
//!   failure the checks cannot see, because the languages stay
//!   disjoint: a Word admitting `/` eats the `/>` of `<a/>` into the
//!   name (`a/` plus a stray `>`), and no self-closing tag ever
//!   closes. So `/` leaves `Word`, a bare `Slash` token carries it in
//!   text, and both the grammar's content rule and the walk's text
//!   runs admit it — like `=`.
//! * Attribute values are **Delimited tokens, one per quote kind,
//!   with entities folded in** — the value's entity references were
//!   validated by the token regex before any consumer sees them.
//! * `Comment`, `Cdata` and `PI` (the `<?xml …?>` declaration
//!   included, PI-shaped) are Delimited tokens; `--` placement inside
//!   comments, `]]` inside CDATA and `?` before `>` inside PIs are
//!   decided by the token definitions, not by downstream re-checking.
//!   Their bodies are derived from run DFAs so they are exact,
//!   trailing runs included (`<!--a--->` is content `a-`,
//!   `<![CDATA[arr[1]]]>` is content `arr[1]`, `<?a???>` is content
//!   `a?`); the textbook three-alternative `]]` idiom is unsound (a
//!   tail class that still admits `]` lets the body spell `]]>`),
//!   and construction check 5 caught three drafts of it in a row,
//!   each as `Cdata` plus separator extending into `Cdata`.
//!
//! # Printing is value-normalizing
//!
//! [`print_tokens`] re-joins token texts with a single separator; it is the
//! engine's reversible printing, which is why whitespace normalizes
//! (runs between tokens collapse to one separator byte) while
//! token-internal whitespace (inside attribute values, comments,
//! CDATA, PIs) survives verbatim. `print_tokens` after `lex` re-lexes to the
//! same token stream; byte-exact source reproduction is out of scope.
//!
//! # Out of scope, deliberately
//!
//! * **DOCTYPE and DTD entities.** Internal subsets nest brackets
//!   inside quoted parameter entities — not a regular language, and
//!   no token set can fix that; `<!DOCTYPE …` lexes as `<` plus a
//!   Word and fails in the walk, one byte in.
//! * **Only the five predefined entities plus numeric `&#123;` and
//!   `&#x1F;`.** `&nbsp;` and friends are not tokens: an undefined
//!   entity is a lex error at the `&`, with the engine's expected
//!   set, not a passthrough.
//! * **Bare `"`, `'` and `>` in text.** A lone-quote token is exactly
//!   what check 5 rejects (a quote plus the separator extends into a
//!   quoted attribute value — quote-space-quote is a value), so the
//!   checks choose reversible quoted values over bare quotes in text:
//!   write them as `&quot;`, `&apos;`, `&gt;`. The first token drafts
//!   tried all three escapes from this rule and the construction
//!   checks rejected each; the rejection tests pin the story.
//! * **Namespace resolution** (`xml:lang` is a plain name), **XML
//!   Name-production validation** (a `Word` is whatever the token set
//!   accepts), and **encoding declarations** (input is UTF-8,
//!   period).
//! * **Whitespace between tokens is invisible** — the token stream is
//!   whitespace-normalizing, like json's: `< a>` and `<a>` lex
//!   identically, and spaces around `=` in attributes are fine
//!   (as XML says). `&sp;`-style source recovery is what [`print_tokens`]
//!   is for, not the walk.
//!
//! Well-formedness is layered: the **walker** (its own stack, like
//! json's Stream) is the authority — one document element, matching
//! end-tag names, unique attributes, a nesting limit; the **grammar**
//! decides structure (what may appear where) and a post-parse walk of
//! its AST checks the two context-sensitive rules a CFG cannot (end
//! tag name equality, attribute uniqueness), so both paths render the
//! same verdict on every input.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::VecDeque;

use parso_core::cfg::Ast;
use parso_core::cfg::Grammar;
use parso_core::cfg::Tok;
use parso_core::lex::ByteLexer;
use parso_core::lex::LexError;
use parso_core::lex::Lexer;
use parso_core::lex::Spanned;
use parso_core::source::TokSource;
use parso_macros::grammar;
use parso_macros::lexer;

mod source;
#[cfg(feature = "simd")]
mod simd_source;
mod stream;
mod typed;
#[cfg(feature = "simd")]
pub use simd_source::MaskSource;
pub use source::{BatchSource, ScanTokSource};
pub use stream::{EventStep, ReaderEvents, StreamEvents};
pub use typed::{Any, Cdata, ElementHead, EventSource, HeadValue, ReadXml, Typed};
// The derive shares the trait's name (serde's pattern — trait and
// derive macro live in different namespaces and resolve by use).
pub use parso_macros::ReadXml;
// The derive and the trait share the name (serde's pattern: they
// live in different namespaces and resolve by use site).


lexer! {
    pub XmlLex {
        ws      = [' ' '\t' '\n' '\r'];
        Word    = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r']+;
        Entity  = '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';';
        Eq      = '=';
        Slash   = '/';
        Lt      = '<';
        LtSlash = "</";
        Gt      = '>';
        SlashGt = "/>";
        AttrDq  = '"' ( [^'"' '<' '>' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '"';
        AttrSq  = '\'' ( [^'\'' '<' '>' '&'] | '&' ( '#' ['0'..='9']+ | '#' 'x' ['0'..='9' 'a'..='f' 'A'..='F']+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';' )* '\'';
        Comment = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-'? '-' '-' '>';
        Cdata   = '<' '!' '[' "CDATA" '[' ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* ']' ']' '>';
        PI      = '<' '?' ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* '?' '>';
    }
}

// Token-kind indices: the emitted ABI (xmllex's named consts, rung
// 1) — patterns need const paths so the cast lives in each item;
// the declaration order is pinned by the differential suites.
pub const K_WORD: usize = xmllex::K_Word as usize;
pub const K_ENTITY: usize = xmllex::K_Entity as usize;
pub const K_EQ: usize = xmllex::K_Eq as usize;
pub const K_SLASH: usize = xmllex::K_Slash as usize;
pub const K_LT: usize = xmllex::K_Lt as usize;
pub const K_LTSLASH: usize = xmllex::K_LtSlash as usize;
pub const K_GT: usize = xmllex::K_Gt as usize;
pub const K_SLASHGT: usize = xmllex::K_SlashGt as usize;
pub const K_ATTRDQ: usize = xmllex::K_AttrDq as usize;
pub const K_ATTRSQ: usize = xmllex::K_AttrSq as usize;
pub const K_COMMENT: usize = xmllex::K_Comment as usize;
pub const K_CDATA: usize = xmllex::K_Cdata as usize;
pub const K_PI: usize = xmllex::K_PI as usize;

/// The characters excluded from `Word` — tag punctuation (`<`, `>`,
/// `/` — a Word containing `/` would eat the `/>` of a self-closing
/// tag, `<a/>` lexing as one Word `a/` plus a stray `>`), the entity
/// mark, the `Eq` marker, both quotes, and whitespace (check 5's
/// teaching: a text token may not continue past the separator).
pub const WORD_EXCLUDED: &[char] = &[
    '<', '>', '/', '&', '=', '"', '\'', ' ', '\t', '\n', '\r',
];

/// Constructs the XML lexer — the DSL's own emission, built from
/// the same parsed rules the six reversible-lexer construction
/// checks validated at expansion (the checks re-run,
/// deterministically Ok). The rule list has ONE source: the
/// `lexer!` invocation — the hand `Re<char>` mirror this delegate
/// replaced was this format's copy of the bridge's facts.
pub fn lexer() -> &'static Lexer<char> {
    // the macro's own OnceLock cache
    xmllex::lexer()
}

// The element-structure grammar: mixed content as a nil/cons list over
// a seven-way item rule (element, text word, the `=` token that text
// admits, entity, comment, CDATA, PI), attributes likewise, one
// document element between the comment/PI misc runs. The end-tag name
// is a Word like any other — a CFG cannot compare it to the start-tag
// name, so the AST check does that afterwards.
grammar! {
    xml_grammar {
        tokens xmllex;
        start document;
        label '<' = "<";
        label '\\' = "</";
        label '?' = "/>";
        label Word = "a name or text";
        label Entity = "an entity";
        label AttrDq = "a double-quoted value";
        label AttrSq = "a single-quoted value";
        label Comment = "a comment";
        label Cdata = "a CDATA section";
        label PI = "a processing instruction";
        // The scanner↔parser bridge (C1): every exact terminal linked
        // to the token that produces it. The vocabulary is free —
        // `</` is the grammar's `\`, `/>` its `?`, a text `/` its
        // `/` — and first-char equality is deliberately NOT a
        // check (`Lt`/`LtSlash` share `<`, `Slash`/`SlashGt` share
        // `/`); the closure proof runs on kinds, not bytes.
        terminal '<' = Lt;
        terminal '\\' = LtSlash;
        terminal '?' = SlashGt;
        terminal '>' = Gt;
        terminal '=' = Eq;
        terminal '/' = Slash;

        rule document {
            misc element misc = "document",
        }
        rule misc {
                     = "nil",
            mitem misc = "cons",
        }
        rule mitem {
            Comment = "comment",
            PI      = "pi",
        }
        rule element {
            '<' Word attrs '>' content '\\' Word '>' = "pair",
            '<' Word attrs '?'                       = "empty",
        }
        rule attrs {
                     = "nil",
            attr attrs = "cons",
        }
        rule attr {
            Word '=' value = "attr",
        }
        rule value {
            AttrDq = "dq",
            AttrSq = "sq",
        }
        rule content {
                      = "nil",
            item content = "cons",
        }
        rule item {
            element = "elem",
            Word    = "word",
            '='     = "eq",
            '/'     = "slash",
            Entity  = "entity",
            Comment = "comment",
            Cdata   = "cdata",
            PI      = "pi",
        }
    }
}

/// The element-structure grammar: a thin delegate over the
/// compile-time-checked DSL module.
pub fn grammar() -> Grammar<char, &'static str, &'static str, &'static str, &'static str> {
    xml_grammar::grammar()
}

/// An XML payload token: the tokens whose text the consumer reads.
/// The variant names double as the payload *names* the CFG matches on.
#[derive(Debug, Clone, PartialEq)]
pub enum XmlTok<'a> {
    Word(&'a str),
    Entity(&'a str),
    AttrDq(&'a str),
    AttrSq(&'a str),
    Comment(&'a str),
    Cdata(&'a str),
    PI(&'a str),
}

fn convert(t: &XmlTok<'_>) -> &'static str {
    match t {
        XmlTok::Word(_) => "Word",
        XmlTok::Entity(_) => "Entity",
        XmlTok::AttrDq(_) => "AttrDq",
        XmlTok::AttrSq(_) => "AttrSq",
        XmlTok::Comment(_) => "Comment",
        XmlTok::Cdata(_) => "Cdata",
        XmlTok::PI(_) => "PI",
    }
}

impl Xml {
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
                K::Word => Tok::Payload(XmlTok::Word(text)),
                K::Entity => Tok::Payload(XmlTok::Entity(text)),
                K::AttrDq => Tok::Payload(XmlTok::AttrDq(text)),
                K::AttrSq => Tok::Payload(XmlTok::AttrSq(text)),
                K::Comment => Tok::Payload(XmlTok::Comment(text)),
                K::Cdata => Tok::Payload(XmlTok::Cdata(text)),
                K::PI => Tok::Payload(XmlTok::PI(text)),
                K::Eq | K::Slash | K::Lt | K::LtSlash | K::Gt
                | K::SlashGt => match term {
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

/// A reusable XML parser: all construction — the six lexer checks, the
/// byte-level tables, grammar validation, LR(1) compilation — happens
/// once in [`Xml::new`]; [`Xml::events`], [`Xml::dom`] and
/// [`Xml::parse_ast`] reuse everything.
pub struct Xml {
    byte_lexer: ByteLexer,
    grammar: Grammar<char, &'static str, &'static str, &'static str, &'static str>,
    lr: Option<parso_core::lr::Lr<char, &'static str, &'static str, &'static str>>,
    /// The PROVED scanner↔parser bridge (C1): kind↔terminal bijection
    /// plus derived print spellings, closed at construction — a
    /// drifted mapping is a construction failure, never a silent
    /// misparse (`</` lexed but read as `?`'s stand-in, say).
    bridge: parso_core::compat::Bridge<&'static str>,
    max_depth: u32,
}

/// The default nesting limit, matching json's: the DOM builder walks
/// the event stream iteratively, but consumers of the events recurse.
pub const DEFAULT_MAX_DEPTH: u32 = 128;

impl Xml {
    /// Builds and validates everything once, with
    /// [`DEFAULT_MAX_DEPTH`] nesting.
    pub fn new() -> Result<Xml, Error> {
        Xml::with_max_depth(DEFAULT_MAX_DEPTH)
    }

    /// Like [`Xml::new`], with an explicit nesting limit.
    /// The shared default handle: construction is DETERMINISTIC (the
    /// DSL's checks ran at expansion, the bridge proof holds for this
    /// build), so the default-depth handle is built once and lent.
    pub fn shared() -> &'static Xml {
        static SHARED: std::sync::OnceLock<Xml> =
            std::sync::OnceLock::new();
        SHARED.get_or_init(|| {
            Xml::with_max_depth(DEFAULT_MAX_DEPTH)
                .expect("construction is deterministic: \
                         validated at expansion, bridge proved")
        })
    }

    pub fn with_max_depth(max_depth: u32) -> Result<Xml, Error> {
        let lexer = xmllex::lexer();
        let byte_lexer = lexer
            .compile_bytes()
            .expect("the XML lexer compiles a byte lexer");
        let grammar = grammar();
        grammar
            .validate(&"document")
            .map_err(|e| Error::custom(format!("grammar failed: {e}")))?;
        // The closure proof (C1): the declared mapping vs the runtime
        // lexer's rules and the grammar's vocabulary — bijection both
        // directions, every exact terminal's spelling derived from
        // its rule (`LtSlash` prints "</", the grammar's `\`).
        let bridge = parso_core::compat::Bridge::new(
            &grammar,
            xmllex::lexer().regexes(),
            &xml_grammar::TERMINALS,
            &xml_grammar::TERMINAL_KINDS,
        )
        .map_err(|e| {
            Error::custom(format!("scanner↔parser bridge failed: {e}"))
        })?;
        let lr = parso_core::lr::Lr::try_compile(&grammar, &"document");
        Ok(Xml {
            byte_lexer,
            grammar,
            lr,
            bridge,
            max_depth,
        })
    }

    /// The PROVED scanner↔parser bridge — kind→terminal lookup and
    /// the rule-derived print spellings, for consumers and tests.
    pub fn bridge(
        &self,
    ) -> &parso_core::compat::Bridge<&'static str> {
        &self.bridge
    }

    /// The byte-level token stream: spans and offsets are bytes.
    pub fn lex(&self, input: &str) -> Result<Vec<Spanned>, Error> {
        self.byte_lexer.lex_str(input).map_err(Error::from_lex)
    }

    /// The streaming event walk — the flagship path. The document is
    /// lexed once into a materialized batch (the emitted scanner —
    /// equal to this handle's tables by the differential suites, and
    /// faster: baked tables, no construction) and the walk then runs
    /// over memory, so the returned cursor borrows only the input.
    /// Events borrow from the input (names, comment/CDATA bodies,
    /// entity-free text runs are zero-copy); lexing failures surface
    /// on the first pull.
    pub fn events<'a>(&self, input: &'a str) -> Events<'a> {
        Events {
            cursor: EventCursor::new(input, self.max_depth),
        }
    }

    /// Parses a whole document to the DOM (an owned-or-borrowed
    /// Element/Text tree with mixed content; comments and PIs are not
    /// DOM nodes — they are events only).
    pub fn dom<'a>(&self, input: &'a str) -> Result<Document<'a>, Error> {
        let mut events = self.events(input);
        let mut stack: Vec<Element> = Vec::new();
        let mut root: Option<Element> = None;
        while let Some(ev) = events.next_event()? {
            match ev {
                Event::StartTag { name, attrs, self_closing } => {
                    if self_closing {
                        let el = Element { name, attrs, children: Vec::new() };
                        attach(&mut stack, &mut root, Node::Element(el));
                    } else {
                        stack.push(Element { name, attrs, children: Vec::new() });
                    }
                }
                Event::EndTag { .. } => {
                    let el = stack.pop().expect("the walker matches every end tag");
                    attach(&mut stack, &mut root, Node::Element(el));
                }
                Event::Text(t) => attach(&mut stack, &mut root, Node::Text(t)),
                // CDATA is character data: a text node, raw body.
                Event::Cdata(t) => attach(&mut stack, &mut root, Node::Text(Cow::Borrowed(t))),
                Event::Comment { .. } | Event::PI { .. } => {}
            }
        }
        let root = root.ok_or_else(|| Error::custom("no document element"))?;
        Ok(Document { root })
    }

    /// Lexes and parses to the named-AST form, the deserialization
    /// half of [`Xml::validate`]. The AST carries no byte offsets, so
    /// its structural errors render from the LR row when the LR tables
    /// compiled and as contract texts otherwise.
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<Ast<XmlTok<'a>, &'static str, &'static str>, Error> {
        let spans = self.lex(input)?;
        let tokens = self.map_tokens(input, &spans)?;
        let mut asts = match &self.lr {
            Some(lr) => match lr.parse(&convert, &tokens) {
                Ok(ast) => vec![ast],
                Err(pe) => return Err(lr_error(input, &spans, &pe)),
            },
            None => self.grammar.parse(&"document", convert, &tokens),
        };
        if asts.len() != 1 {
            return Err(Error::custom("syntax error: not a single XML document"));
        }
        Ok(asts.pop().expect("len == 1"))
    }

    /// The grammar path's full verdict: parse, then check the two
    /// context-sensitive rules a CFG cannot express (end-tag name
    /// equality, attribute uniqueness).
    pub fn validate(&self, input: &str) -> Result<(), Error> {
        let ast = self.parse_ast(input)?;
        check_names(&ast)
    }

    /// The lexer this handle was built from (already checked).
    pub fn lexer(&self) -> &'static Lexer<char> {
        lexer()
    }

    /// `print_tokens` after `lex`: the value-normalizing round trip.
    pub fn round_trip(&self, input: &str) -> Result<String, Error> {
        let spans = self.lex(input)?;
        Ok(print_tokens(input, &spans))
    }
}

impl Default for Xml {
    fn default() -> Self {
        Xml::new().expect("the XML token set satisfies all six checks")
    }
}

/// The streaming event walk over one document, no handle needed — the
/// batch producer is the compile-time emitted scanner, so the free
/// entry point costs one scan and nothing else. Lexing failures
/// surface on the first pull, byte-exact.
pub fn events(input: &str) -> OwnedEvents<'_> {
    OwnedEvents { cursor: EventCursor::new(input, DEFAULT_MAX_DEPTH) }
}

/// An events cursor owning its batch — the free [`events`] entry
/// point. Same pull API as [`Events`].
pub struct OwnedEvents<'a> {
    cursor: EventCursor<'a, BatchSource<'a>>,
}

impl<'a> OwnedEvents<'a> {
    /// Pulls the next event; `None` at the end of a well-formed
    /// document.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.cursor.next_event()
    }
}

/// Parses a whole document to the DOM, constructing the handle per
/// call.
pub fn dom(input: &str) -> Result<Document<'_>, Error> {
    Xml::new()?.dom(input)
}

fn attach<'a>(
    stack: &mut Vec<Element<'a>>,
    root: &mut Option<Element<'a>>,
    node: Node<'a>,
) {
    if let Some(top) = stack.last_mut() {
        top.children.push(node);
    } else if let Node::Element(el) = node {
        // Only the document element can arrive with an empty stack:
        // the walker rejects text and CDATA outside element content.
        *root = Some(el);
    }
}

// ---------------------------------------------------------------------
// Events

/// One streaming event. Text borrows when the run is a single
/// entity-free word (the common case); attribute values borrow when
/// the body has no entities and no tabs/newlines.
#[derive(Debug, Clone, PartialEq)]
pub enum Event<'a> {
    StartTag {
        name: &'a str,
        attrs: Vec<Attr<'a>>,
        self_closing: bool,
    },
    EndTag {
        name: &'a str,
    },
    Text(Cow<'a, str>),
    /// The body between `<!--` and `-->`, verbatim.
    Comment(&'a str),
    /// The body between `<![CDATA[` and `]]>`, verbatim (no entity
    /// decoding — CDATA is character data, not markup).
    Cdata(&'a str),
    PI {
        target: &'a str,
        data: &'a str,
    },
}

/// One attribute: a borrowed name and a value that borrows when it
/// can.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr<'a> {
    pub name: &'a str,
    pub value: Cow<'a, str>,
}

/// The streaming walk: a pull API over a **materialized token batch**
/// — the document is lexed once (the emitted scanner; the differential
/// suites pin it equal to the handle's runtime tables, spans and
/// errors both) and the walk then runs over memory with its own
/// open-element stack (like json's `Stream`). This is json's
/// fused-walk lesson applied: interleaving scanner branches with the
/// walk thrashes locality, batch beats interleaved. Construct via
/// [`Xml::events`].
pub struct Events<'a> {
    cursor: EventCursor<'a, BatchSource<'a>>,
}

impl<'a> Events<'a> {
    /// Pulls the next event, or `None` at the end of a well-formed
    /// document.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        self.cursor.next_event()
    }

    /// The next token's byte offset (input end at the tail) — the
    /// `EventSource` error position.
    pub fn byte_offset(&self) -> usize {
        self.cursor.byte_offset()
    }
}

/// The walker's cursor state: the token SOURCE (the tier — batch or
/// pull), a lookahead buffer over it, the open-element stack, the
/// document phase. Everything an [`Events`] or an [`OwnedEvents`]
/// needs to drive one document; any [`TokSource`] can feed it.
pub struct EventCursor<'a, S: TokSource<'a, Error>> {
    input: &'a str,
    src: S,
    /// Tokens pulled but not yet consumed — `text_run`'s probes read
    /// ahead without committing; a peeked span waits here for the
    /// consuming pull. (Empty in the raw regime — see `raw_i`.)
    pending: VecDeque<Spanned>,
    /// The raw regime: when the source exposes its arrays
    /// (`raw() -> Some`, the batch fast path), the cursor indexes
    /// them directly — its OWN index, one accessor per token — and
    /// the buffer stays empty. Entered once (the arrays, once
    /// exposed, never change; the source's index hands over the
    /// position at the boundary).
    in_raw: bool,
    raw_i: usize,
    /// Open elements: (name, byte offset of the `<`).
    stack: Vec<(&'a str, usize)>,
    seen_root: bool,
    depth: u32,
    max_depth: u32,
}

impl<'a> EventCursor<'a, BatchSource<'a>> {
    /// A cursor that lexes its own batch on the first pull.
    pub fn new(input: &'a str, max_depth: u32) -> EventCursor<'a, BatchSource<'a>> {
        EventCursor::over(input, BatchSource::new(input), max_depth)
    }

    /// A cursor over an already-lexed batch — for callers that lexed
    /// the document once and want the walk (or several walks) over the
    /// same spans.
    pub fn from_spans(
        input: &'a str,
        spans: Vec<Spanned>,
        max_depth: u32,
    ) -> EventCursor<'a, BatchSource<'a>> {
        EventCursor::over(input, BatchSource::from_spans(input, spans), max_depth)
    }
}

impl<'a> EventCursor<'a, ScanTokSource<'a>> {
    /// A cursor over the compiled pull core — one `scan_one` per
    /// token, no batch, no allocation: the early-exit tier (a batch
    /// lexes the whole document even when the consumer stops at the
    /// first match; pulls stop when the walk stops).
    pub fn new_scan(input: &'a str, max_depth: u32) -> EventCursor<'a, ScanTokSource<'a>> {
        EventCursor::over(input, ScanTokSource::new(input), max_depth)
    }
}

impl<'a, S: TokSource<'a, Error>> EventCursor<'a, S> {
    fn over(input: &'a str, src: S, max_depth: u32) -> Self {
        EventCursor {
            input,
            src,
            pending: VecDeque::new(),
            in_raw: false,
            raw_i: 0,
            stack: Vec::new(),
            seen_root: false,
            depth: 0,
            max_depth,
        }
    }

    /// The next token's byte offset (input end at the tail; 0 before
    /// the first pull materializes the batch) — the source's offset
    /// contract, the buffered span first.
    pub fn byte_offset(&self) -> usize {
        if let Some(s) = self.pending.front() {
            return s.start;
        }
        if self.in_raw
            && let Some((pairs, _)) = self.src.raw()
            && let Some(&(s, _)) = pairs.get(self.raw_i)
        {
            return s as usize;
        }
        self.src.offset()
    }

    /// Pulls one token from the source, surfacing a sticky failure
    /// (the protocol's channel: `TK_END` + `take_sticky`).
    fn pull(&mut self) -> Result<Option<Spanned>, Error> {
        let t = self.src.next_tok();
        if t.is_end() {
            if let Some(e) = self.src.take_sticky() {
                return Err(e);
            }
            return Ok(None);
        }
        Ok(Some(Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        }))
    }

    /// Enters the raw regime when the buffer is drained and the
    /// source exposes its arrays (once in, always in — the arrays
    /// never change once exposed).
    fn enter_raw(&mut self) {
        if !self.in_raw && self.pending.is_empty() && self.src.raw().is_some() {
            self.in_raw = true;
            self.raw_i = self.src.index();
        }
    }

    /// The raw read at the cursor's index, as a `Spanned`.
    fn raw_at(&self, pairs: &[(u32, u32)], kinds: &[u8]) -> Option<Spanned> {
        pairs.get(self.raw_i).map(|&(s, e)| Spanned {
            kind: kinds[self.raw_i] as usize,
            start: s as usize,
            len: (e - s) as usize,
        })
    }

    /// Peeks the next unconsumed token — the lookahead primitive
    /// (does not consume). In the raw regime: one accessor, one index
    /// read, no buffering. Over a pull tier: pulls into the buffer.
    fn peek(&mut self) -> Result<Option<Spanned>, Error> {
        if self.pending.front().is_none() {
            self.enter_raw();
            if self.in_raw {
                let Some((pairs, kinds)) = self.src.raw() else {
                    unreachable!("raw arrays, once exposed, never disappear")
                };
                return Ok(self.raw_at(pairs, kinds));
            }
            if let Some(s) = self.pull()? {
                self.pending.push_back(s);
            }
        }
        Ok(self.pending.front().copied())
    }

    /// Consumes one peeked token: the buffered one (pull tiers), or
    /// the raw index bump (nothing was buffered).
    fn consume(&mut self) {
        if self.pending.pop_front().is_none() && self.in_raw {
            self.raw_i += 1;
        }
    }

    /// The next token, or `None` at end of input.
    fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        if let Some(s) = self.pending.pop_front() {
            return Ok(Some(s));
        }
        self.enter_raw();
        if self.in_raw {
            let Some((pairs, kinds)) = self.src.raw() else {
                unreachable!("raw arrays, once exposed, never disappear")
            };
            let t = self.raw_at(pairs, kinds);
            self.raw_i += 1;
            return Ok(t);
        }
        self.pull()
    }

    /// One step of the walk. Lexing failures pass through with the
    /// engine's expected set; structural failures carry the offending
    /// token's byte offset.
    pub fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        let span = match self.next_token()? {
            Some(s) => s,
            None => return self.at_eof(),
        };
        match span.kind {
            K_LT => self.start_tag(span),
            K_LTSLASH => self.end_tag(span),
            K_WORD | K_ENTITY | K_EQ | K_SLASH => self.text_run(span),
            K_COMMENT => Ok(Some(Event::Comment(self.slice(span, 4, 3)))),
            K_CDATA => self.cdata(span),
            K_PI => self.pi(span),
            _ => Err(self.out_of_place(span)),
        }
    }

    fn text(&self, span: Spanned) -> &'a str {
        &self.input[span.start..span.start + span.len]
    }

    fn slice(&self, span: Spanned, open: usize, close: usize) -> &'a str {
        &self.input[span.start + open..span.start + span.len - close]
    }

    fn found(&self, span: Spanned) -> String {
        format!("found `{}`", self.text(span).escape_debug())
    }

    /// An unexpected token where the document shape wanted something
    /// else. The message depends on where in the document we are.
    fn out_of_place(&self, span: Spanned) -> Error {
        if self.stack.is_empty() && !self.seen_root {
            Error::syntax(span.start, format!("expected an element, {}", self.found(span)))
        } else if self.stack.is_empty() {
            Error::syntax(
                span.start,
                format!("content after the document element, {}", self.found(span)),
            )
        } else {
            Error::syntax(
                span.start,
                format!("expected text or '<', {}", self.found(span)),
            )
        }
    }

    fn at_eof(&mut self) -> Result<Option<Event<'a>>, Error> {
        if !self.seen_root {
            return Err(Error::syntax(
                self.input.len(),
                "expected an element, found end of input",
            ));
        }
        if let Some(&(name, offset)) = self.stack.last() {
            return Err(Error::syntax(offset, format!("unclosed element `{name}`")));
        }
        Ok(None)
    }

    fn expect(&mut self, kind: usize, what: &str) -> Result<Spanned, Error> {
        match self.next_token()? {
            Some(s) if s.kind == kind => Ok(s),
            Some(s) => Err(Error::syntax(s.start, format!("expected {what}, {}", self.found(s)))),
            None => Err(Error::syntax(
                self.input.len(),
                format!("expected {what}, found end of input"),
            )),
        }
    }

    fn start_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.seen_root && self.stack.is_empty() {
            return Err(Error::syntax(
                span.start,
                "content after the document element",
            ));
        }
        let name_span = self.expect(K_WORD, "a name")?;
        let name = self.text(name_span);
        let mut attrs: Vec<Attr<'a>> = Vec::new();
        let self_closing;
        loop {
            let s = match self.next_token()? {
                Some(s) => s,
                None => {
                    return Err(Error::syntax(
                        self.input.len(),
                        "expected '>' or an attribute, found end of input",
                    ))
                }
            };
            match s.kind {
                K_GT => {
                    self_closing = false;
                    break;
                }
                K_SLASHGT => {
                    self_closing = true;
                    break;
                }
                K_WORD => {
                    let attr_name = self.text(s);
                    if attrs.iter().any(|a| a.name == attr_name) {
                        return Err(Error::syntax(
                            s.start,
                            format!("duplicate attribute `{attr_name}`"),
                        ));
                    }
                    self.expect(K_EQ, "'=' after an attribute name")?;
                    let value = match self.next_token()? {
                        Some(v) if v.kind == K_ATTRDQ || v.kind == K_ATTRSQ => v,
                        Some(v) => {
                            return Err(Error::syntax(
                                v.start,
                                format!("expected a quoted value, {}", self.found(v)),
                            ))
                        }
                        None => {
                            return Err(Error::syntax(
                                self.input.len(),
                                "expected a quoted value, found end of input",
                            ))
                        }
                    };
                    let value = attr_value(self.text(value), value.start)?;
                    attrs.push(Attr { name: attr_name, value });
                }
                _ => {
                    return Err(Error::syntax(
                        s.start,
                        format!("expected '>' or an attribute, {}", self.found(s)),
                    ))
                }
            }
        }
        if !self_closing {
            self.depth += 1;
            if self.depth > self.max_depth {
                return Err(Error::syntax(span.start, "nesting limit exceeded"));
            }
            self.stack.push((name, span.start));
        }
        self.seen_root = true;
        Ok(Some(Event::StartTag { name, attrs, self_closing }))
    }

    fn end_tag(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            let what = if self.seen_root {
                "content after the document element"
            } else {
                "expected an element"
            };
            return Err(Error::syntax(span.start, what));
        }
        let name_span = self.expect(K_WORD, "a name")?;
        let name = self.text(name_span);
        self.expect(K_GT, "'>'")?;
        let (open, _) = self.stack.pop().expect("stack is nonempty");
        self.depth -= 1;
        if open != name {
            return Err(Error::syntax(
                span.start,
                format!("mismatched end tag: expected `</{open}>`, found `</{name}>`"),
            ));
        }
        Ok(Some(Event::EndTag { name }))
    }

    /// One text event per run of Word/Entity/Eq/Slash tokens: interior
    /// whitespace runs (the raw-byte gaps between token spans)
    /// collapse to a single space, entities decode, a lone Word
    /// borrows.
    ///
    /// Tier-2 borrowing first: a run whose tokens are all **verbatim**
    /// (Words and the bare `=`/`/` — their bytes are the input's
    /// bytes) and whose every gap is exactly one space is
    /// byte-identical to the input slice, because a single space is
    /// precisely what the normalization would re-emit. Entities are
    /// the only token that rewrites bytes; a wider gap the only other
    /// difference — either forces the build path.
    fn text_run(&mut self, first: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            return Err(self.out_of_place(first));
        }
        // The verbatim pre-scan — one pass, fused with the build: on
        // the first non-verbatim token (an entity that decodes, a gap
        // wider than one space) the verbatim PREFIX so far seeds the
        // builder (the prefix slice equals what accumulating it would
        // produce) and the loop below continues from the violating
        // span. No span is walked twice. (The pin caught the first
        // draft breaking here without building — a borrowed half-run
        // and a split event.)
        //
        // The probe PEEKS — pulls into the lookahead buffer without
        // consuming — so a violating span stays buffered for the
        // build loop's first pull.
        let mut verbatim_end = first.start + first.len;
        // An entity as `first` leaves no verbatim prefix at all — the
        // entry guard matters: the streaming differential caught the
        // probe walking past a leading entity and swallowing it raw
        // into the "prefix" (an entity-first run rendered with its
        // first entity raw and the rest decoded).
        let mut verbatim = first.kind != K_ENTITY;
        let mut have_prefix = false;
        if verbatim {
            'probe: loop {
                let Some(s) = self.peek()? else {
                    break 'probe; // batch end: run over — borrow ok
                };
                if !matches!(s.kind, K_WORD | K_ENTITY | K_EQ | K_SLASH) {
                    break 'probe; // markup: run over — borrow ok
                }
                if s.kind == K_ENTITY {
                    verbatim = false; // decodes: the slice would be raw
                    break 'probe;
                }
                if verbatim_end < s.start
                    && &self.input.as_bytes()[verbatim_end..s.start] != b" "
                {
                    verbatim = false; // a wider gap normalizes
                    break 'probe;
                }
                verbatim_end = s.start + s.len;
                have_prefix = true;
                self.consume();
            }
        }
        if verbatim {
            let text = Cow::Borrowed(&self.input[first.start..verbatim_end]);
            return Ok(Some(Event::Text(text)));
        }
        enum Acc<'x> {
            None,
            Word(&'x str),
            Built(String),
        }
        // Seed the builder with the verbatim prefix (empty when
        // `first` itself was an entity, or the probe's first peek
        // violated) and continue at the violating span — re-peeked
        // (raw peeks index without buffering, pull peeks read the
        // buffer; either way it is the next unconsumed token) and
        // consumed here. The loop's convention: `span` is already
        // pulled. (The raw-mode bench caught the first draft assuming
        // the pull mode's buffer — its shape joined the corpus.)
        let (mut acc, mut prev_end, mut span) = if !have_prefix {
            // The pre-scan rejected `first` itself.
            (Acc::None, first.start, first)
        } else {
            let prefix = self.input[first.start..verbatim_end].to_string();
            let next = self
                .peek()?
                .expect("the probe peeked the violating span");
            self.consume(); // the prefix spans plus the violating one
            (Acc::Built(prefix), verbatim_end, next)
        };
        loop {
            if prev_end < span.start {
                // A whitespace run between tokens: one space.
                match &mut acc {
                    Acc::None => {} // leading whitespace of the run: dropped
                    Acc::Word(w) => {
                        let mut s = String::from(*w);
                        s.push(' ');
                        acc = Acc::Built(s);
                    }
                    Acc::Built(s) => s.push(' '),
                }
            }
            match span.kind {
                K_WORD => {
                    let t = self.text(span);
                    match acc {
                        Acc::None => acc = Acc::Word(t),
                        Acc::Word(w) => {
                            acc = Acc::Built(format!("{w}{t}"));
                        }
                        Acc::Built(ref mut s) => s.push_str(t),
                    }
                }
                K_ENTITY => {
                    let c = expand_entity(self.text(span), span.start)?;
                    match acc {
                        Acc::None => acc = Acc::Built(c.to_string()),
                        Acc::Word(w) => {
                            let mut s = String::with_capacity(w.len() + 1);
                            s.push_str(w);
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Built(ref mut s) => s.push(c),
                    }
                }
                // Eq and the bare Slash: one character of text each.
                _ => {
                    let c = if span.kind == K_EQ { '=' } else { '/' };
                    match acc {
                        Acc::None => acc = Acc::Built(c.to_string()),
                        Acc::Word(w) => {
                            let mut s = String::with_capacity(w.len() + 1);
                            s.push_str(w);
                            s.push(c);
                            acc = Acc::Built(s);
                        }
                        Acc::Built(ref mut s) => s.push(c),
                    }
                }
            }
            prev_end = span.start + span.len;
            // Lookahead: continue the run, or stop without consuming —
            // a peeked non-run span stays buffered for the next
            // event's pull.
            match self.peek()? {
                Some(s) if matches!(s.kind, K_WORD | K_ENTITY | K_EQ | K_SLASH) => {
                    span = s;
                    self.consume();
                }
                _ => break,
            }
        }
        let text = match acc {
            Acc::None => unreachable!("a text run has at least one token"),
            Acc::Word(w) => Cow::Borrowed(w),
            Acc::Built(s) => Cow::Owned(s),
        };
        Ok(Some(Event::Text(text)))
    }

    fn cdata(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        if self.stack.is_empty() {
            let what = if self.seen_root {
                "CDATA after the document element"
            } else {
                "CDATA before the document element"
            };
            return Err(Error::syntax(span.start, what));
        }
        Ok(Some(Event::Cdata(self.slice(span, 9, 3))))
    }

    fn pi(&mut self, span: Spanned) -> Result<Option<Event<'a>>, Error> {
        let body = self.slice(span, 2, 2);
        let (target, data) = match body.find(char::is_whitespace) {
            Some(i) => (&body[..i], body[i..].trim()),
            None => (body, ""),
        };
        if target.is_empty() {
            return Err(Error::syntax(span.start, "expected a processing instruction target"));
        }
        Ok(Some(Event::PI { target, data }))
    }
}

// ---------------------------------------------------------------------
// Entities

/// Expands one entity token (`&lt;`, `&#38;`, `&#x26;`, …). The token
/// regex guarantees the shape; the *value* can still be out of range
/// (the regex admits any digit run), which is the one failure.
fn expand_entity(tok: &str, offset: usize) -> Result<char> {
    let inner = &tok[1..tok.len() - 1];
    let code = match inner {
        "lt" => return Ok('<'),
        "gt" => return Ok('>'),
        "amp" => return Ok('&'),
        "quot" => return Ok('"'),
        "apos" => return Ok('\''),
        _ if inner.starts_with('#') => {
            let tail = &inner[1..];
            let (radix, digits) = match tail.strip_prefix('x') {
                Some(h) => (16, h),
                None => (10, tail),
            };
            // Beyond eight digits the value cannot be a scalar; the
            // bound also keeps the fold inside u32.
            if digits.is_empty() || digits.len() > 8 {
                return Err(Error::syntax(
                    offset,
                    format!("invalid character reference `{tok}`"),
                ));
            }
            u32::from_str_radix(digits, radix).map_err(|_| {
                Error::syntax(offset, format!("invalid character reference `{tok}`"))
            })?
        }
        _ => {
            return Err(Error::syntax(
                offset,
                format!("undefined entity `{tok}`"),
            ))
        }
    };
    char::from_u32(code).ok_or_else(|| {
        Error::syntax(offset, format!("invalid character reference `{tok}`"))
    })
}

/// Decodes an attribute value: strip the quotes, expand entities, and
/// apply attribute-value whitespace normalization (each whitespace
/// character becomes a space — runs survive, per the no-DTD rules).
/// Borrows when there is nothing to do.
fn attr_value<'a>(quoted: &'a str, offset: usize) -> Result<Cow<'a, str>, Error> {
    let body = &quoted[1..quoted.len() - 1];
    if !body.as_bytes().contains(&b'&')
        && !body.as_bytes().iter().any(|&b| matches!(b, b'\t' | b'\n' | b'\r'))
    {
        return Ok(Cow::Borrowed(body));
    }
    let mut out = String::with_capacity(body.len());
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'&' => {
                let end = bytes[i..]
                    .iter()
                    .position(|&b| b == b';')
                    .map(|p| i + p)
                    .expect("the token regex closes every entity");
                out.push(expand_entity(&body[i..=end], offset + i)?);
                i = end + 1;
            }
            b'\t' | b'\n' | b'\r' => {
                out.push(' ');
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b'&' | b'\t' | b'\n' | b'\r')
                {
                    i += 1;
                }
                out.push_str(&body[start..i]);
            }
        }
    }
    Ok(Cow::Owned(out))
}

// ---------------------------------------------------------------------
// DOM

/// A DOM node: an element or a text run. Mixed content is the natural
/// shape — both kinds sit in the same children list.
#[derive(Debug, Clone, PartialEq)]
pub enum Node<'a> {
    Element(Element<'a>),
    Text(Cow<'a, str>),
}

/// An element: borrowed name, attributes and children (comments and
/// PIs are events, not nodes).
#[derive(Debug, Clone, PartialEq)]
pub struct Element<'a> {
    pub name: &'a str,
    pub attrs: Vec<Attr<'a>>,
    pub children: Vec<Node<'a>>,
}

/// A parsed document: exactly one root element (the walker enforces
/// that before the DOM is built).
#[derive(Debug, Clone, PartialEq)]
pub struct Document<'a> {
    pub root: Element<'a>,
}

// ---------------------------------------------------------------------
// Printing

/// The separator `print_tokens` inserts between tokens: the lexer's
/// own separator, the smallest whitespace character.
pub const SEPARATOR: char = '\t';

/// Re-joins token texts with a single separator — the engine's
/// reversible printing, value-normalizing by construction: whitespace
/// runs between tokens collapse to one separator, token-internal
/// whitespace (attribute values, comments, CDATA, PIs) survives.
/// `lex(print_tokens(input, &spans))` re-lexes to the same token
/// sequence (the separator shifts byte starts; kinds and lengths are
/// the identity), and printing again is a fixpoint.
pub fn print_tokens(input: &str, spans: &[Spanned]) -> String {
    let mut out = String::with_capacity(input.len());
    for (i, s) in spans.iter().enumerate() {
        if i > 0 {
            out.push(SEPARATOR);
        }
        out.push_str(&input[s.start..s.start + s.len]);
    }
    out
}

// ---------------------------------------------------------------------
// The AST-side context-sensitive checks

/// Checks the two rules a CFG cannot express, over the parsed AST:
/// end-tag name equality and attribute uniqueness. The AST carries no
/// byte offsets, so these render as contract texts; the walk reports
/// the same findings with offsets.
fn check_names(ast: &Ast<XmlTok<'_>, &'static str, &'static str>) -> Result<(), Error> {
    match ast {
        Ast::NonTerminal { node: "element", prod: "pair", children } => {
            let name = children.first();
            let end = children.last();
            match (name, end) {
                (
                    Some(Ast::Terminal(XmlTok::Word(a))),
                    Some(Ast::Terminal(XmlTok::Word(b))),
                ) => {
                    if a != b {
                        return Err(Error::custom(format!(
                            "mismatched end tag: expected `</{a}>`, found `</{b}>`"
                        )));
                    }
                }
                _ => return Err(Error::custom("malformed element")),
            }
            for child in &children[1..children.len() - 1] {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { node: "attrs", prod: "cons", children } => {
            let mut names = Vec::new();
            collect_attr_names(ast, &mut names);
            let mut sorted = names.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != names.len() {
                return Err(Error::custom("duplicate attribute"));
            }
            for child in children {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { children, .. } => {
            for child in children {
                check_names(child)?;
            }
        }
        Ast::Terminal(_) => {}
    }
    Ok(())
}

/// Walks an `attrs` nil/cons chain collecting attribute-name texts.
fn collect_attr_names<'x, 'i>(
    ast: &'x Ast<XmlTok<'i>, &'static str, &'static str>,
    out: &mut Vec<&'x str>,
) {
    let Ast::NonTerminal { node: "attrs", prod: "cons", children } = ast else {
        return;
    };
    if let Some(Ast::NonTerminal { node: "attr", children: attr_children, .. }) = children.first() {
        if let Some(Ast::Terminal(XmlTok::Word(n))) = attr_children.first() {
            out.push(n);
        }
    }
    if let Some(rest) = children.get(1) {
        collect_attr_names(rest, out);
    }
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
    fn from_lex(e: LexError) -> Error {
        Error {
            kind: ErrorKind::Syntax {
                offset: e.offset,
                what: e.detail(),
            },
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

    #[test]
    fn entities_expand_or_error() {
        assert_eq!(expand_entity("&lt;", 0), Ok('<'));
        assert_eq!(expand_entity("&apos;", 0), Ok('\''));
        assert_eq!(expand_entity("&#38;", 0), Ok('&'));
        assert_eq!(expand_entity("&#x26;", 0), Ok('&'));
        assert_eq!(expand_entity("&#x1F600;", 0), Ok('\u{1F600}'));
        assert!(expand_entity("&#x110000;", 0).is_err(), "past the scalar range");
        assert!(expand_entity("&#xD800;", 0).is_err(), "surrogate");
        assert!(expand_entity("&#99999999999;", 0).is_err(), "overflowing digit run");
    }

    #[test]
    fn attribute_values_normalize() {
        assert_eq!(attr_value("\"plain\"", 0), Ok(Cow::Borrowed("plain")));
        let v = attr_value("\"a&amp;b&#38;c\"", 0).unwrap();
        assert_eq!(v, "a&b&c");
        // Each whitespace character becomes one space; runs survive.
        let v = attr_value("\"x\ty\nz\"", 0).unwrap();
        assert_eq!(v, "x y z");
    }
}
