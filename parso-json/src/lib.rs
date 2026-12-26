//! JSON on parso — a serde integration that exercises the whole stack:
//! tokens whose definitions the six lexer checks validate at
//! construction, structure through the CFG (JSON's grammar is LR(1)
//! conflict-free, so it parses on the promoted O(n) engine), and
//! serialization through the reversible printer.
//!
//! The [`Json`] handle is the API: construct once (checks, byte
//! tables, LR tables), parse and serialize many times.
//!
//! What the construction-time validation buys: invalid escapes
//! (`"a\q"`), leading-zero numbers (`01`) and stray `-` fail **at lex
//! time with byte offsets**, because the token regexes only accept
//! grammatical JSON in the first place — nothing downstream re-checks
//! them.

pub use fused::{FusedCursor, FusedSource};
use parso_core::cfg::Ast;
use parso_core::cfg::Grammar;
use parso_core::cfg::Tok;
use parso_core::lex::LexError;
use parso_core::lex::Lexer;
use parso_core::lex::Spanned;
use parso_macros::grammar;
use parso_macros::lexer;
pub use parso_macros::{ReadJson, WriteJson};
use serde::Deserialize;
use serde::Serialize;
#[cfg(feature = "simd")]
pub use simd_source::MaskSource;
pub use typed::{
    BatchSource, JsonSource, JsonTyped, ReadJson, StructuralSource, TokSource, WriteJson,
    read, unescape_value, write,
};
pub use value::{NumText, Value};

#[cfg(test)]
mod error_tests;
#[cfg(test)]
mod escape_pins;
#[cfg(test)]
mod reference;
#[cfg(test)]
mod serializer_tests;

mod fused;
mod serde_de;
mod serde_ser;
#[cfg(feature = "simd")]
mod simd_source;
mod typed;

#[doc(hidden)]
pub mod oracle;
mod value;

lexer! {
    JsonToken {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
        Num    = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        LBrace = "{";
        RBrace = "}";
        LBracket = "[";
        RBracket = "]";
        Comma  = ",";
        Colon  = ":";
        True   = "true";
        False  = "false";
        Null   = "null";
    }
}

/// The generated scanner's kinds, mapped through the emitted kind
/// ABI (`kind_index` — the declaration-order indices, single-sourced
/// from the DSL; the emitted `lex` carries them natively in its
/// struct-of-arrays shape, zipped here into `Spanned`s).
pub fn scan(input: &str) -> Result<Vec<Spanned>, LexError> {
    jsontoken::lex(input).map(|s| {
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
}

/// The macro-emitted structural pass (simdjson-style stage 1) for this
/// grammar: one validating pass, one `(start, end)` pair per token,
/// kinds beside. The streaming path's scanner, published for
/// benchmarking and direct use.
pub fn scan_structural(input: &str) -> Result<jsontoken::Structural, LexError> {
    jsontoken::structural(input)
}

/// Constructs the JSON lexer — the DSL's own emission, built from
/// the same parsed rules the six reversible-lexer construction checks
/// validated at expansion (the checks re-run, deterministically Ok).
/// The rule list has ONE source: the `lexer!` invocation (the hand
/// `Re<char>` mirror this delegate replaced was the sixth copy of
/// the bridge's facts).
pub fn lexer() -> &'static Lexer<char> {
    // the macro's own OnceLock cache — construction is deterministic
    jsontoken::lexer()
}

// The JSON grammar, written in the `grammar!` DSL: one node per
// semantic type, lists in an explicit nil/cons/rest shape
// (ε-productions are fine in both engines), payload terminals the
// token names (`Str`/`Num`). Constructed and validated at compile
// time.
grammar! {
    json_grammar {
        tokens jsontoken;
        start value;
        label Str = "a string";
        label Num = "a number";
        label 't' = "true";
        label 'f' = "false";
        label 'n' = "null";
        // The scanner↔parser bridge (C1): every exact terminal
        // linked to the token that produces it — the mapping is
        // declared here once, proved closed at construction
        // (parso_core::compat::Bridge), and never hand-mirrored.
        terminal '{' = LBrace;
        terminal '}' = RBrace;
        terminal '[' = LBracket;
        terminal ']' = RBracket;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal 't' = True;
        terminal 'f' = False;
        terminal 'n' = Null;
        // A value nobody reads is still read by the grammar: the
        // recognizer the typed readers skip with.
        skip value;
        // What one token decides at each rule, for the readers that map
        // productions onto types: they ask here and keep no separator
        // logic of their own. A rule's label is what a reader says it
        // expected where the rule may start.
        choose value, members, members_rest, pair, elements, elements_rest;
        label value = "a value";
        label pair = "a string key";
        label members = "a string key or '}'";
        label elements = "']' or a value";
        // The same rules as positions: a reader moves through a production
        // by the one method each place has, so it reads every token of it,
        // once and in order, or doesn't compile. After a comma an item has
        // to come, and these are the words for what didn't.
        steps;
        label members1 = "a string key";
        label elements1 = "a value";

        rule value {
            '{' members '}' = "object",
            '[' elements ']' = "array",
            Str              = "string",
            Num              = "number",
            't'              = "true",
            'f'              = "false",
            'n'              = "null",
        }
        rule members {
                              = "nil",
            pair members_rest = "cons",
        }
        rule members_rest {
                     = "nil",
            // A comma is always followed by a *non-empty* list: no
            // trailing commas, which JSON forbids.
            ',' members1 = "more",
        }
        rule members1 {
            pair members_rest = "cons",
        }
        rule pair {
            Str ':' value = "pair",
        }
        rule elements {
                                = "nil",
            value elements_rest = "cons",
        }
        rule elements_rest {
                     = "nil",
            ',' elements1 = "more",
        }
        rule elements1 {
            value elements_rest = "cons",
        }
    }
}

/// The JSON grammar: one node per semantic type. Lists use an explicit
/// nil/cons/rest shape (ε-productions are fine; the span-forest and
/// LR(1) engines both handle them). A thin delegate over the
/// compile-time-checked DSL module.
pub fn grammar(
) -> Grammar<char, &'static str, json_grammar::Node, json_grammar::Prod, json_grammar::Node> {
    json_grammar::grammar()
}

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
    let found = spans
        .get(pe.pos)
        .map(|s| {
            let text = &input[s.start..s.start + s.len];
            format!("found `{}`", text.escape_debug())
        })
        .unwrap_or_else(|| "found end of input".to_string());
    let list = expected_list(&pe.expected);
    Error::syntax(offset, format!("expected {list}, {found}"))
}

/// An expected set in words, through the grammar's `label`s: `a`, `a or
/// b`, `a, b or c`, cut at six.
pub(crate) fn expected_list(
    expected: &[parso_core::lr::ExpectedTerm<char, &'static str>],
) -> String {
    let mut parts: Vec<String> = expected.iter().map(json_grammar::describe_expected).collect();
    if parts.len() > 6 {
        parts.truncate(6);
        parts.push("...".to_string());
    }
    parts.iter().enumerate().fold(String::new(), |acc, (i, p)| {
        if i == 0 {
            p.clone()
        } else if i + 1 == parts.len() {
            format!("{acc} or {p}")
        } else {
            format!("{acc}, {p}")
        }
    })
}

/// A reusable JSON parser: all construction — the six lexer checks,
/// the byte-level tables, grammar validation, the bridge proof, LR(1)
/// compilation — happens once in [`Json::new`] (or, for the default
/// depth, never more than once per process via [`Json::shared`]);
/// [`Json::parse`] and [`Json::to_string`] reuse everything.
pub struct Json {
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
    /// Nesting limit: the streaming recursion goes through serde
    /// visitors, so unbounded depth would overflow the stack — the
    /// same reason serde_json caps at 128.
    max_depth: u32,
}

/// The default nesting limit, matching serde_json.
pub const DEFAULT_MAX_DEPTH: u32 = 128;

impl Json {
    /// Builds and validates everything once, with
    /// [`DEFAULT_MAX_DEPTH`] nesting.
    pub fn new() -> Result<Json, Error> {
        Json::with_max_depth(DEFAULT_MAX_DEPTH)
    }

    /// Like [`Json::new`], with an explicit nesting limit.
    /// The shared default handle: construction is DETERMINISTIC (the
    /// DSL's checks ran at expansion, the bridge proof holds for this
    /// build), so the default-depth handle is built once and lent.
    pub fn shared() -> &'static Json {
        static SHARED: std::sync::OnceLock<Json> = std::sync::OnceLock::new();
        SHARED.get_or_init(|| {
            Json::with_max_depth(DEFAULT_MAX_DEPTH).expect(
                "construction is deterministic: \
                         validated at expansion, bridge proved",
            )
        })
    }

    pub fn with_max_depth(max_depth: u32) -> Result<Json, Error> {
        let grammar = grammar();
        grammar
            .validate(&json_grammar::START)
            .map_err(|e| Error::custom(format!("grammar failed: {e}")))?;
        // The closure proof (C1): the DSL's declared mapping vs the
        // runtime lexer's rules and the grammar's vocabulary —
        // bijection both directions, spellings derived from the
        // rules. A drifted mapping dies HERE.
        let bridge = parso_core::compat::Bridge::new(
            &grammar,
            jsontoken::lexer().regexes(),
            &json_grammar::TERMINALS,
            &json_grammar::TERMINAL_KINDS,
        )
        .map_err(|e| Error::custom(format!("scanner↔parser bridge failed: {e}")))?;
        let lr = parso_core::lr::Lr::try_compile(&grammar, &json_grammar::START);
        Ok(Json {
            grammar,
            lr,
            bridge,
            max_depth,
        })
    }

    /// The PROVED scanner↔parser bridge — kind→terminal lookup and
    /// the rule-derived print spellings, for consumers and tests.
    pub fn bridge(&self) -> &parso_core::compat::Bridge<&'static str> {
        &self.bridge
    }

    /// Lexes and parses a whole document to the named-AST form (the
    /// deserialization-free half of [`Json::parse`]).
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<
        Ast<JsonTok<'a>, json_grammar::Node, json_grammar::Prod>,
        Error,
    > {
        // The emitted scanner (the runtime tables' equal, pinned by
        // the differential; the handle carries no engine of its own).
        let spans: Vec<Spanned> = scan(input).map_err(Error::from_lex)?;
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

    /// Deserializes any serde type from JSON, parso underneath —
    /// streaming: no AST is materialized (see the deserialization
    /// section), and structural errors carry byte offsets.
    pub fn parse<'de, T: Deserialize<'de>>(&self, input: &'de str) -> Result<T, Error> {
        // The native DOM first (the pinned read tier — every byte
        // decision there), then the pure adapter (no JSON knowledge).
        let mut cur = JsonTyped::new(StructuralSource::new(input)?).with_max_depth(self.max_depth);
        let dom = cur.value::<crate::value::Value>()?;
        if !cur.peek_raw().is_end() {
            return Err(Error::syntax(
                cur.peek_raw().start as usize,
                "trailing characters",
            ));
        }
        T::deserialize(crate::serde_de::ValueDe(&dom))
    }

    /// Serializes any serde type to JSON, streaming: tokens are
    /// appended as the `Serialize` walk proceeds, no intermediate tree
    /// (the AST/print path is kept as a test reference, pinned equal).
    pub fn to_string<T: ?Sized + Serialize>(&self, value: &T) -> Result<String, Error> {
        let mut out = String::new();
        value.serialize(serde_ser::Ser { out: &mut out })?;
        Ok(out)
    }

    /// The lexer this handle was built from (already checked,
    /// cached — the macro's own `OnceLock`).
    pub fn lexer(&self) -> &'static Lexer<char> {
        lexer()
    }
}

impl Json {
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
        for s in spans {
            let text = &input[s.start..s.start + s.len];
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

/// A typed facade over [`Json`]: build once for your type, parse many.
/// `JsonParser::<Point>::new()?.parse(text)`
pub struct JsonParser<T> {
    inner: Json,
    _marker: std::marker::PhantomData<fn() -> T>,
}

impl<T: serde::de::DeserializeOwned> JsonParser<T> {
    pub fn new() -> Result<Self, Error> {
        Ok(JsonParser {
            inner: Json::new()?,
            _marker: std::marker::PhantomData,
        })
    }

    pub fn parse(&self, input: &str) -> Result<T, Error> {
        self.inner.parse(input)
    }

    pub fn to_json_string<S: ?Sized + Serialize>(&self, value: &S) -> Result<String, Error> {
        self.inner.to_string(value)
    }
}

// ---------------------------------------------------------------------
// Errors

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
}

/// One of two shapes: free-form text (serde contract messages,
/// escapes, duplicate and missing fields) or an engine-backed syntax
/// error carrying its byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ErrorKind {
    Message(String),
    Syntax { offset: usize, what: String },
}

impl Error {
    fn custom(msg: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Message(msg.into()),
        }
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

impl serde::de::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error::custom(msg.to_string())
    }
}

impl serde::ser::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error::custom(msg.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

// ---------------------------------------------------------------------
// String escapes

// ---------------------------------------------------------------------
/// The escape mappings, ONE table for both directions: (the char
/// after `\`, the plain byte it decodes to, whether the writer ever
/// emits it). `/` decodes but never encodes — the writer's canonical
/// form emits `/` raw. The read side (`unescape`) and the write side
/// (`JsonEscapeMap`) both read these rows, so the directions cannot
/// drift; `unescape_agrees_with_the_str_automaton` pins the table to
/// the Str token's own automaton transitively.
pub(crate) const SIMPLE_ESCAPES: [(u8, u8, bool); 8] = [
    (b'"', b'"', true),
    (b'\\', b'\\', true),
    (b'/', b'/', false),
    (b'b', 0x08, true),
    (b'f', 0x0c, true),
    (b'n', b'\n', true),
    (b'r', b'\r', true),
    (b't', b'\t', true),
];

/// escapee → plain byte (read side), built once at compile time.
const PLAIN: [Option<u8>; 128] = {
    let mut t = [None; 128];
    let mut k = 0;
    while k < SIMPLE_ESCAPES.len() {
        let (escapee, plain, _) = SIMPLE_ESCAPES[k];
        t[escapee as usize] = Some(plain);
        k += 1;
    }
    t
};

/// Decodes a JSON string body (without quotes); returns a borrowed
/// slice when there are no escapes, otherwise builds an owned string.
///
/// What stands between two backslashes is copied as one run, and an
/// escape is read from the bytes: by `char`, with every plain one pushed
/// on its own, the body of an escaped string decoded at 0.74 to 0.86 ns a
/// byte, which was the whole of what `twitterescaped` read slower than
/// `twitter` (BENCHMARKS.md, "Numbers and escapes").
pub(crate) fn unescape(raw: &str) -> Result<std::borrow::Cow<'_, str>> {
    let bytes = raw.as_bytes();
    let Some(mut i) = backslash(bytes, 0) else {
        return Ok(std::borrow::Cow::Borrowed(raw));
    };
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..i]);
    loop {
        // `bytes[i]` is a backslash.
        let Some(&e) = bytes.get(i + 1) else {
            return Err(Error::custom("invalid escape in string"));
        };
        if e == b'u' {
            let hi = hex4(bytes, i + 2)?;
            i += 6;
            let code = if (0xD800..0xDC00).contains(&hi) {
                // Surrogate pair: expect a low surrogate next.
                if !(bytes.get(i) == Some(&b'\\') && bytes.get(i + 1) == Some(&b'u')) {
                    return Err(Error::custom("lone leading surrogate in \\u escape"));
                }
                let lo = hex4(bytes, i + 2)?;
                i += 6;
                if !(0xDC00..0xE000).contains(&lo) {
                    return Err(Error::custom("invalid low surrogate in \\u escape"));
                }
                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
            } else if (0xDC00..0xE000).contains(&hi) {
                return Err(Error::custom("lone trailing surrogate in \\u escape"));
            } else {
                hi
            };
            out.push(char::from_u32(code).ok_or_else(|| Error::custom("invalid \\u escape"))?);
        } else {
            match PLAIN.get(e as usize).copied().flatten() {
                Some(p) => out.push(p as char),
                None => return Err(Error::custom("invalid escape in string")),
            }
            i += 2;
        }
        // Escapes come in runs, text written `\uXXXX` a character: the
        // next one is looked for where it most often is before anywhere.
        if bytes.get(i) == Some(&b'\\') {
            continue;
        }
        // The run up to the next escape. Both ends are ASCII's, a
        // backslash or what an escape ended with, so they are boundaries.
        match backslash(bytes, i) {
            Some(next) => {
                out.push_str(&raw[i..next]);
                i = next;
            }
            None => {
                out.push_str(&raw[i..]);
                return Ok(std::borrow::Cow::Owned(out));
            }
        }
    }
}

/// Where the next backslash at or after `from` stands. Eight bytes at a
/// time and then one: most strings are a dozen bytes with none, which a
/// search set up for long haystacks spends longer starting than looking.
#[inline]
fn backslash(bytes: &[u8], from: usize) -> Option<usize> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let mut i = from;
    while let Some(chunk) = bytes.get(i..i + 8) {
        let word = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
        let x = word ^ (ONES * b'\\' as u64);
        let hit = x.wrapping_sub(ONES) & !x & HIGH;
        if hit != 0 {
            return Some(i + (hit.trailing_zeros() / 8) as usize);
        }
        i += 8;
    }
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The four hex digits of a `\u` escape at `at`.
#[inline]
fn hex4(bytes: &[u8], at: usize) -> Result<u32> {
    let Some(&[a, b, c, d]) = bytes.get(at..at + 4).and_then(|four| <&[u8; 4]>::try_from(four).ok()) else {
        return Err(Error::custom("invalid \\u escape"));
    };
    let (a, b, c, d) = (HEX[a as usize], HEX[b as usize], HEX[c as usize], HEX[d as usize]);
    // 255 for a byte that is no digit, so one test for the four.
    if (a | b | c | d) > 15 {
        return Err(Error::custom("invalid \\u escape"));
    }
    Ok((a as u32) << 12 | (b as u32) << 8 | (c as u32) << 4 | d as u32)
}

/// A hex digit's value by its byte, 255 for a byte that is none.
const HEX: [u8; 256] = {
    let mut t = [255u8; 256];
    let mut b = 0;
    while b < 256 {
        t[b] = match b as u8 {
            b'0'..=b'9' => b as u8 - b'0',
            b'a'..=b'f' => b as u8 - b'a' + 10,
            b'A'..=b'F' => b as u8 - b'A' + 10,
            _ => 255,
        };
        b += 1;
    }
    t
};

/// A JSON number's text as an `f64`, correctly rounded: `None` only for
/// text `str::parse` refuses too, which the lexer's `Num` never is.
///
/// A number of at most seventeen bytes after its sign whose digits are an integer of at
/// most 2^53 and whose power of ten is at most 22 either way is exact in
/// one multiplication or one division, both operands being exact and the
/// operation rounding once (Clinger's case); it is read here in one pass
/// over the digits. Every other number goes to `str::parse`, which is
/// also right and reads the text again from its start.
#[inline]
pub fn parse_f64(text: &str) -> Option<f64> {
    // Seventeen digits are past 2^53 but for the few that begin with
    // zeros, and a text of more than seventeen bytes after its sign has
    // them unless it has an exponent, which is as rare: it isn't looked
    // at, so that a document of such numbers, coordinates written out in
    // full, pays nothing here. The sign is counted out because half of
    // such a document has none: with eighteen bytes let in whatever the
    // first, `canada` read 5.2% slower. It is also why the digits can't
    // wrap in `exact_f64`: seventeen bytes are at most seventeen of them,
    // and nineteen fit.
    let bytes = text.as_bytes();
    let signed = (bytes.first() == Some(&b'-')) as usize;
    if bytes.len() - signed <= 17
        && let Some(v) = exact_f64(bytes)
    {
        return Some(v);
    }
    text.parse::<f64>().ok()
}

/// Eight ASCII digits as their number, or `None` where one of the eight
/// bytes is no digit: the pairs, the fours and the eight summed in three
/// multiplications, as fast_float and simdjson read them.
#[inline(always)]
fn eight_digits(bytes: &[u8]) -> Option<u64> {
    let v = u64::from_le_bytes(bytes.try_into().ok()?);
    let all_digits = (v & 0xF0F0_F0F0_F0F0_F0F0) | ((v.wrapping_add(0x0606_0606_0606_0606) & 0xF0F0_F0F0_F0F0_F0F0) >> 4);
    if all_digits != 0x3333_3333_3333_3333 {
        return None;
    }
    let v = (v & 0x0F0F_0F0F_0F0F_0F0F).wrapping_mul(2561) >> 8;
    let v = (v & 0x00FF_00FF_00FF_00FF).wrapping_mul(6_553_601) >> 16;
    Some((v & 0x0000_FFFF_0000_FFFF).wrapping_mul(42_949_672_960_001) >> 32)
}

/// Powers of ten an `f64` holds exactly.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Clinger's case of [`parse_f64`], or `None` for a number outside it and
/// for text that isn't a JSON number. For at most seventeen bytes after
/// a sign, which [`parse_f64`] sees to.
#[inline(never)]
fn exact_f64(b: &[u8]) -> Option<f64> {
    // Where one IEEE operation on doubles is one rounding. 32-bit x86
    // may compute in wider registers and round twice.
    if !cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
        return None;
    }
    let negative = b.first() == Some(&b'-');
    let mut i = negative as usize;
    let start = i;
    let mut mantissa = 0u64;
    while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
        mantissa = mantissa.wrapping_mul(10).wrapping_add(d as u64);
        i += 1;
    }
    if i == start {
        return None;
    }
    let mut exponent = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let point = i;
        // Eight digits in one multiplication chain where eight stand.
        if let Some(eight) = b.get(i..i + 8).and_then(eight_digits) {
            mantissa = mantissa.wrapping_mul(100_000_000).wrapping_add(eight);
            i += 8;
        }
        while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
            mantissa = mantissa.wrapping_mul(10).wrapping_add(d as u64);
            i += 1;
        }
        if i == point {
            return None;
        }
        exponent = -((i - point) as i64);
    }
    if mantissa > 1 << 53 {
        return None;
    }
    if let Some(b'e' | b'E') = b.get(i) {
        i += 1;
        let minus = match b.get(i) {
            Some(b'-') => {
                i += 1;
                true
            }
            Some(b'+') => {
                i += 1;
                false
            }
            _ => false,
        };
        let from = i;
        let mut written = 0i64;
        while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
            // Past any exponent this case takes, and far from wrapping.
            if written > 1_000 {
                return None;
            }
            written = written * 10 + d as i64;
            i += 1;
        }
        if i == from {
            return None;
        }
        exponent += if minus { -written } else { written };
    }
    if i != b.len() {
        return None;
    }
    let value = mantissa as f64;
    let value = match exponent {
        0 => value,
        1..=22 => value * POW10[exponent as usize],
        -22..=-1 => value / POW10[(-exponent) as usize],
        _ => return None,
    };
    Some(if negative { -value } else { value })
}

/// The Str token's escape set, as data: the derived body-exit bytes
/// (baked by `lexer!` from the token's own shape — the same needles
/// the scanner's SWAR skip watches) joined with json's policy bytes
/// (control conservatism `< 0x20`, which the body class genuinely
/// admits). The union is exactly the hand-written set it replaces —
/// pinned byte-for-byte by `escape_set_is_the_derived_union`.
use parso_core::escape::{EscapeMap, EscapeSpec};

const STR_ESCAPE: EscapeSpec<2> = EscapeSpec {
    ceiling: 0x20,
    needles: jsontoken::ESCAPE_NEEDLES_Str,
};

/// The write side of [`SIMPLE_ESCAPES`] — the decode table's inverse,
/// same rows (cold path: one call per escaped byte).
struct JsonEscapeMap;

impl EscapeMap for JsonEscapeMap {
    fn simple(&self, b: u8) -> Option<char> {
        SIMPLE_ESCAPES
            .iter()
            .find(|&&(_, plain, emit)| emit && plain == b)
            .map(|&(escapee, _, _)| escapee as char)
    }
    fn control(&self, b: u8, out: &mut String) {
        out.push_str("\\u00");
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
}

fn escape_into(s: &str, out: &mut String) {
    STR_ESCAPE.escape_into(s, out, &JsonEscapeMap)
}

pub fn write_u64(out: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&buf[i..]).expect("digits are ascii"));
}

pub fn write_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
        write_u64(out, v.unsigned_abs());
    } else {
        write_u64(out, v as u64);
    }
}

/// Writes a token as the lexer spells it, one of `json_grammar::spelling`. A
/// one-byte token is pushed as a `char` made in a constant, which is the push the
/// writers did when they spelled punctuation themselves, instruction for
/// instruction in the DOM's writer; `push_str` of one byte wrote arrays of numbers
/// 13% to 22% slower.
#[macro_export]
macro_rules! spell {
    ($out:expr, $token:expr) => {{
        const TOKEN: &str = $token;
        const FIRST: char = TOKEN.as_bytes()[0] as char;
        if TOKEN.len() == 1 {
            $out.push(FIRST)
        } else {
            $out.push_str(TOKEN)
        }
    }};
}

/// The float rule (one source for every path): non-finite rejected,
/// core's shortest-round-trip text, and the `.0` suffix that keeps
/// integers-as-floats lexing as `Num` on the way back.
pub fn write_f64(out: &mut String, v: f64) -> Result<()> {
    if !v.is_finite() {
        return Err(Error::custom("floats must be finite"));
    }
    let text = v.to_string();
    out.push_str(&text);
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        out.push_str(".0");
    }
    Ok(())
}

/// A JSON string token: quote, the derived escaper, quote.
pub fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    escape_into(s, out);
    out.push('"');
}

/// The per-record capacity calibration for sequence writers
/// (measured ~9% of typed to_string — one reserve up front beats
/// growth).
pub const RECORD_HINT: usize = 96;
