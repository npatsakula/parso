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

use serde::Deserialize;
use serde::Serialize;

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
/// from the DSL).
pub fn scan(input: &str) -> Result<Vec<Spanned>, LexError> {
    jsontoken::lex(input).map(|spans| {
        spans
            .into_iter()
            .map(|(k, range)| Spanned {
                kind: k.kind_index() as usize,
                start: range.start,
                len: range.end - range.start,
            })
            .collect()
    })
}

/// The macro-emitted structural pass (simdjson-style stage 1) for this
/// grammar: one validating pass, one `(start, end)` pair per token,
/// kinds beside. The streaming path's scanner, published for
/// benchmarking and direct use.
pub fn scan_structural(
    input: &str,
) -> Result<jsontoken::Structural, LexError> {
    jsontoken::structural(input)
}

use parso_macros::grammar;

#[cfg(feature = "simd")]
mod simd_source;
mod fused;
mod typed;
mod serde_de;
mod value;
pub use value::{NumText, Value};
#[cfg(feature = "simd")]
pub use simd_source::MaskSource;
pub use fused::{FusedCursor, FusedSource};
pub use typed::{
    read, write, unescape_value, BatchSource, JsonSource, JsonTyped,
    ReadJson, StructuralSource, WriteJson, EOF_KIND,
};
pub use parso_macros::{ReadJson, WriteJson};
/// The scanner's named kind ABI (u8), published for the derive's
/// emitted comparisons — the literals are never baked.
#[doc(hidden)]
pub mod kinds {
    pub use crate::jsontoken::{
        K_Colon, K_Comma, K_False, K_LBrace, K_LBracket,
        K_Null, K_Num, K_RBrace, K_RBracket, K_Str, K_True,
    };
}

use parso_macros::lexer;
#[allow(unused_imports)]
use parso_core::cfg::Ast;
use parso_core::cfg::Grammar;
use parso_core::cfg::Tok;
use parso_core::lex::LexCtorError;
use parso_core::lex::LexError;
use parso_core::lex::Lexer;
use parso_core::lex::Spanned;

// Token kinds: the emitted ABI, aliased through typed.rs's consts
// (patterns need const PATHS, and the cast lives in the const item)
// — no hand numbers anywhere.
use crate::typed::{
    K_COLON, K_COMMA, K_FALSE, K_LBRACE, K_LBRACKET, K_NUMBER,
    K_NULL, K_RBRACE, K_RBRACKET, K_STRING, K_TRUE,
};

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
pub fn grammar() -> Grammar<char, &'static str, &'static str, &'static str, &'static str> {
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
    // The DSL's `label` declarations name the vocabulary.
    let mut parts: Vec<String> = pe
        .expected
        .iter()
        .map(json_grammar::describe_expected)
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

/// A reusable JSON parser: all construction — the six lexer checks,
/// the byte-level tables, grammar validation, the bridge proof, LR(1)
/// compilation — happens once in [`Json::new`] (or, for the default
/// depth, never more than once per process via [`Json::shared`]);
/// [`Json::parse`] and [`Json::to_string`] reuse everything.
pub struct Json {
    byte_lexer: parso_core::lex::ByteLexer,
    grammar: Grammar<char, &'static str, &'static str, &'static str, &'static str>,
    lr: Option<parso_core::lr::Lr<char, &'static str, &'static str, &'static str>>,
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
        static SHARED: std::sync::OnceLock<Json> =
            std::sync::OnceLock::new();
        SHARED.get_or_init(|| {
            Json::with_max_depth(DEFAULT_MAX_DEPTH)
                .expect("construction is deterministic: \
                         validated at expansion, bridge proved")
        })
    }

    pub fn with_max_depth(max_depth: u32) -> Result<Json, Error> {
        let lexer = jsontoken::lexer();
        let byte_lexer = lexer
            .compile_bytes()
            .expect("the JSON lexer compiles a byte lexer");
        let grammar = grammar();
        grammar
            .validate(&"value")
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
        .map_err(|e| {
            Error::custom(format!("scanner↔parser bridge failed: {e}"))
        })?;
        let lr = parso_core::lr::Lr::try_compile(&grammar, &"value");
        Ok(Json {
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

    /// Lexes and parses a whole document to the named-AST form (the
    /// deserialization-free half of [`Json::parse`]).
    pub fn parse_ast<'a>(
        &self,
        input: &'a str,
    ) -> Result<Ast<JsonTok<'a>, &'static str, &'static str>, Error> {
        // The byte-level lexer: spans and offsets are bytes, and it is
        // the fast path anyway.
        let spans: Vec<Spanned> = self
            .byte_lexer
            .lex_str(input)
            .map_err(Error::from_lex)?;
        let tokens: Vec<Tok<char, JsonTok<'_>>> = self.map_tokens(input, &spans)?;
        let mut asts = match &self.lr {
            Some(lr) => match lr.parse(&convert, &tokens) {
                Ok(ast) => vec![ast],
                Err(pe) => return Err(lr_error(input, &spans, &pe)),
            },
            None => self.grammar.parse(&"value", convert, &tokens),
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
        let mut cur = JsonTyped::new(StructuralSource::new(input)?)
            .with_max_depth(self.max_depth);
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
        value.serialize(Ser { out: &mut out })?;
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
                K::LBrace | K::RBrace | K::LBracket | K::RBracket
                | K::Comma | K::Colon | K::True | K::False
                | K::Null => match term {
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
pub(crate) fn unescape(raw: &str) -> Result<std::borrow::Cow<'_, str>> {
    if !raw.contains('\\') {
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(e) if (e as u32) < 128 => match PLAIN[e as usize] {
                Some(p) => out.push(p as char),
                None => match e {
                    'u' => {
                        let hi = hex4(&mut chars)?;
                        let code = if (0xD800..0xDC00).contains(&hi) {
                            // Surrogate pair: expect a low surrogate next.
                            if !(chars.next() == Some('\\')
                                && chars.next() == Some('u'))
                            {
                                return Err(Error::custom(
                                    "lone leading surrogate in \\u escape",
                                ));
                            }
                            let lo = hex4(&mut chars)?;
                            if !(0xDC00..0xE000).contains(&lo) {
                                return Err(Error::custom(
                                    "invalid low surrogate in \\u escape",
                                ));
                            }
                            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return Err(Error::custom(
                                "lone trailing surrogate in \\u escape",
                            ));
                        } else {
                            hi
                        };
                        out.push(
                            char::from_u32(code)
                                .ok_or_else(|| Error::custom("invalid \\u escape"))?,
                        );
                    }
                    _ => return Err(Error::custom("invalid escape in string")),
                },
            },
            Some(_) => return Err(Error::custom("invalid escape in string")),
            None => return Err(Error::custom("invalid escape in string")),
        }
    }
    Ok(std::borrow::Cow::Owned(out))
}

fn hex4(chars: &mut std::str::Chars<'_>) -> Result<u32> {
    let mut v = 0u32;
    for _ in 0..4 {
        let d = chars
            .next()
            .and_then(|c| c.to_digit(16))
            .ok_or_else(|| Error::custom("invalid \\u escape"))?;
        v = v * 16 + d;
    }
    Ok(v)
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

#[cfg(test)]
mod escape_pins {
    use super::*;

    /// The derived set ≡ the hand set it replaced, byte for byte:
    /// the body-exit needles (from the token's own shape) joined
    /// with the control policy.
    #[test]
    fn escape_set_is_the_derived_union() {
        for b in 0..=255u8 {
            assert_eq!(
                STR_ESCAPE.needs(b),
                b < 0x20 || b == b'"' || b == b'\\',
                "byte {b:#04x}"
            );
        }
        assert_eq!(jsontoken::ESCAPE_NEEDLES_Str, [b'"', b'\\']);
    }

    /// The mapping table, both directions: every `emit` row escapes
    /// to `\` + escapee; `/` decodes but is NEVER emitted (the
    /// writer's canonical form keeps it raw).
    #[test]
    fn escape_table_rows_round_trip() {
        for &(escapee, plain, emit) in SIMPLE_ESCAPES.iter() {
            assert_eq!(PLAIN[escapee as usize], Some(plain));
            if emit {
                let mut out = String::new();
                escape_into(&(plain as char).to_string(), &mut out);
                assert_eq!(out, format!("\\{}", escapee as char));
            }
        }
        let mut out = String::new();
        escape_into("/", &mut out);
        assert_eq!(out, "/");
    }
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

// ---------------------------------------------------------------------
// Deserialization: the serde surface is a pure adapter over the
// native `Value` (src/serde_de.rs) — `parse` materializes the DOM
// through the pinned read tier, then translates. The streaming
// hand-walker this replaced is retired: the JSON structure lives
// once, in `Value`'s `ReadJson` impl.



struct Ser<'a> {
    out: &'a mut String,
}

impl<'a> serde::Serializer for Ser<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'a>;
    type SerializeTuple = Compound<'a>;
    type SerializeTupleStruct = Compound<'a>;
    type SerializeTupleVariant = VariantTuple<'a>;
    type SerializeMap = MapCompound<'a>;
    type SerializeStruct = MapCompound<'a>;
    type SerializeStructVariant = VariantStruct<'a>;

    fn serialize_bool(self, v: bool) -> Result<()> {
        self.out.push_str(if v { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<()> {
        write_i64(self.out, v);
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<()> {
        write_u64(self.out, v);
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<()> {
        self.serialize_f64(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<()> {
        write_f64(self.out, v)
    }

    fn serialize_char(self, v: char) -> Result<()> {
        self.serialize_str(&v.to_string())
    }

    fn serialize_str(self, v: &str) -> Result<()> {
        write_json_string(v, self.out);
        Ok(())
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<()> {
        Err(Error::custom("bytes are not JSON"))
    }

    fn serialize_none(self) -> Result<()> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<()> {
        value.serialize(Ser { out: self.out })
    }

    fn serialize_unit(self) -> Result<()> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_unit_variant(self, _name: &'static str, _index: u32, variant: &'static str) -> Result<()> {
        self.out.push('"');
        escape_into(variant, self.out);
        self.out.push('"');
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(Ser { out: self.out })
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<()> {
        self.out.push_str("{\"");
        escape_into(variant, self.out);
        self.out.push_str("\":");
        value.serialize(Ser { out: &mut *self.out })?;
        self.out.push('}');
        Ok(())
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Compound<'a>> {
        // Records serialize to ~100 bytes each; reserving by element
        // count avoids the doubling copies of growing a megabyte-scale
        // document (measured ~9% of typed to_string in growth plus
        // memcpy).
        if let Some(n) = len {
            self.out.reserve(n.saturating_mul(RECORD_HINT));
        }
        self.out.push('[');
        Ok(Compound { out: self.out, first: true })
    }

    fn serialize_tuple(self, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<VariantTuple<'a>> {
        self.out.push_str("{\"");
        escape_into(variant, self.out);
        self.out.push_str("\":[");
        Ok(VariantTuple { out: self.out, first: true })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<MapCompound<'a>> {
        self.out.push('{');
        Ok(MapCompound { out: self.out, first: true })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapCompound<'a>> {
        self.serialize_map(None)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<VariantStruct<'a>> {
        self.out.push_str("{\"");
        escape_into(variant, self.out);
        self.out.push_str("\":{");
        Ok(VariantStruct { out: self.out, first: true })
    }
}

/// Arrays and tuples: `[a, b, c]`.
struct Compound<'a> {
    out: &'a mut String,
    first: bool,
}

impl Compound<'_> {
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        value.serialize(Ser { out: &mut *self.out })
    }
}

impl serde::ser::SerializeSeq for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        self.out.push(']');
        Ok(())
    }
}

impl serde::ser::SerializeTuple for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        self.out.push(']');
        Ok(())
    }
}

impl serde::ser::SerializeTupleStruct for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        self.out.push(']');
        Ok(())
    }
}

/// Tuple variants: `{"V": [a, b]}`.
struct VariantTuple<'a> {
    out: &'a mut String,
    first: bool,
}

impl serde::ser::SerializeTupleVariant for VariantTuple<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        value.serialize(Ser { out: &mut *self.out })
    }

    fn end(self) -> Result<()> {
        self.out.push_str("]}");
        Ok(())
    }
}

/// Objects and structs: `{"k": v}`.
struct MapCompound<'a> {
    out: &'a mut String,
    first: bool,
}

impl serde::ser::SerializeMap for MapCompound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        key.serialize(KeySer { out: &mut *self.out })?;
        self.out.push(':');
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(Ser { out: &mut *self.out })
    }

    fn end(self) -> Result<()> {
        self.out.push('}');
        Ok(())
    }
}

impl serde::ser::SerializeStruct for MapCompound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        self.out.push('"');
        escape_into(key, self.out);
        self.out.push_str("\":");
        value.serialize(Ser { out: &mut *self.out })
    }

    fn end(self) -> Result<()> {
        self.out.push('}');
        Ok(())
    }
}

/// Struct variants: `{"V": {…}}`.
struct VariantStruct<'a> {
    out: &'a mut String,
    first: bool,
}

impl serde::ser::SerializeStructVariant for VariantStruct<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        self.out.push('"');
        escape_into(key, self.out);
        self.out.push_str("\":");
        value.serialize(Ser { out: &mut *self.out })
    }

    fn end(self) -> Result<()> {
        self.out.push_str("}}");
        Ok(())
    }
}

/// Map keys: strings only.
struct KeySer<'a> {
    out: &'a mut String,
}

impl<'a> serde::Serializer for KeySer<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Never;
    type SerializeTuple = Never;
    type SerializeTupleStruct = Never;
    type SerializeTupleVariant = Never;
    type SerializeMap = Never;
    type SerializeStruct = Never;
    type SerializeStructVariant = Never;

    fn serialize_bool(self, _v: bool) -> Result<()> {
        key_reject()
    }
    fn serialize_i8(self, _v: i8) -> Result<()> {
        key_reject()
    }
    fn serialize_i16(self, _v: i16) -> Result<()> {
        key_reject()
    }
    fn serialize_i32(self, _v: i32) -> Result<()> {
        key_reject()
    }
    fn serialize_i64(self, _v: i64) -> Result<()> {
        key_reject()
    }
    fn serialize_u8(self, _v: u8) -> Result<()> {
        key_reject()
    }
    fn serialize_u16(self, _v: u16) -> Result<()> {
        key_reject()
    }
    fn serialize_u32(self, _v: u32) -> Result<()> {
        key_reject()
    }
    fn serialize_u64(self, _v: u64) -> Result<()> {
        key_reject()
    }
    fn serialize_f32(self, _v: f32) -> Result<()> {
        key_reject()
    }
    fn serialize_f64(self, _v: f64) -> Result<()> {
        key_reject()
    }
    fn serialize_char(self, v: char) -> Result<()> {
        let s = v.to_string();
        self.serialize_str(&s)
    }
    fn serialize_str(self, v: &str) -> Result<()> {
        self.out.push('"');
        escape_into(v, self.out);
        self.out.push('"');
        Ok(())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<()> {
        key_reject()
    }
    fn serialize_none(self) -> Result<()> {
        key_reject()
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _value: &T) -> Result<()> {
        key_reject()
    }
    fn serialize_unit(self) -> Result<()> {
        key_reject()
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        key_reject()
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _value: &T,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple(self, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Never> {
        key_reject()
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Never> {
        key_reject()
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Never> {
        key_reject()
    }

}

fn key_reject<T>() -> Result<T> {
    Err(Error::custom("object keys must be strings"))
}

/// Placeholder for `KeySer`'s never-produced container types.
enum Never {}

impl serde::ser::SerializeSeq for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTuple for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTupleStruct for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTupleVariant for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeMap for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, _key: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeStruct for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _key: &'static str, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeStructVariant for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _key: &'static str, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}

#[cfg(test)]
mod reference {
    use super::*;

    fn render(tokens: Vec<Tok<char, JsonTokOwn>>) -> Result<String, Error> {
        // The exact-terminal spellings come from the PROVED bridge —
        // derived from the lexer's own rules at handle construction,
        // never a hand `'t' => "true"` table (the section law's
        // weakest link, closed).
        let json = crate::Json::new()?;
        let mut out = String::new();
        for token in tokens {
            match token {
                Tok::Exact(c) => out.push_str(
                    json.bridge
                        .exact_spelling(c)
                        .expect("the bridge proved print spellings"),
                ),
                Tok::Payload(JsonTokOwn::Str(s)) => {
                    out.push('"');
                    escape_into(&s, &mut out);
                    out.push('"');
                }
                Tok::Payload(JsonTokOwn::Num(s)) => out.push_str(&s),
            }
        }
        Ok(out)
    }



    type AstOwn = Ast<JsonTokOwn, &'static str, &'static str>;

    #[derive(Debug, Clone, PartialEq)]
    enum JsonTokOwn {
        Str(String),
        Num(String),
    }

    fn convert_own(t: &JsonTokOwn) -> &'static str {
        match t {
            JsonTokOwn::Str(_) => "Str",
            JsonTokOwn::Num(_) => "Num",
        }
    }

    fn value_ast(prod: &'static str, children: Vec<AstOwn>) -> AstOwn {
        Ast::NonTerminal {
            node: "value",
            prod,
            children,
        }
    }

    fn terminal_str(s: String) -> AstOwn {
        value_ast("string", vec![Ast::Terminal(JsonTokOwn::Str(s))])
    }

    fn terminal_num(s: String) -> AstOwn {
        value_ast("number", vec![Ast::Terminal(JsonTokOwn::Num(s))])
    }

    /// Right-folds items into the nil/cons/more chain the grammar prints.
    fn elements_chain(items: Vec<AstOwn>) -> AstOwn {
        // Built right-to-left with pure moves: each cons is referenced
        // exactly once (cloning the accumulated chain would be quadratic).
        let nil_rest = || Ast::NonTerminal {
            node: "elements_rest",
            prod: "nil",
            children: vec![],
        };
        let mut rest: Option<AstOwn> = None;
        let mut elements = Ast::NonTerminal {
            node: "elements",
            prod: "nil",
            children: vec![],
        };
        for (i, item) in items.into_iter().enumerate().rev() {
            // The head cons belongs to `elements`; a cons after a comma
            // belongs to `elements1`.
            let node = if i == 0 { "elements" } else { "elements1" };
            let r = rest.take().unwrap_or_else(nil_rest);
            let cons = Ast::NonTerminal {
                node,
                prod: "cons",
                children: vec![item, r],
            };
            if i == 0 {
                elements = cons;
            } else {
                // more = [E ',', N elements1] → one child.
                rest = Some(Ast::NonTerminal {
                    node: "elements_rest",
                    prod: "more",
                    children: vec![cons],
                });
            }
        }
        elements
    }

    fn members_chain(pairs: Vec<AstOwn>) -> AstOwn {
        // Built right-to-left with pure moves (cloning would be quadratic).
        let nil_rest = || Ast::NonTerminal {
            node: "members_rest",
            prod: "nil",
            children: vec![],
        };
        let mut rest: Option<AstOwn> = None;
        let mut members = Ast::NonTerminal {
            node: "members",
            prod: "nil",
            children: vec![],
        };
        for (i, pair) in pairs.into_iter().enumerate().rev() {
            // The head cons belongs to `members`; a cons after a comma
            // belongs to `members1`.
            let node = if i == 0 { "members" } else { "members1" };
            let r = rest.take().unwrap_or_else(nil_rest);
            let cons = Ast::NonTerminal {
                node,
                prod: "cons",
                children: vec![pair, r],
            };
            if i == 0 {
                members = cons;
            } else {
                rest = Some(Ast::NonTerminal {
                    node: "members_rest",
                    prod: "more",
                    children: vec![cons],
                });
            }
        }
        members
    }

    fn pair_ast(key: String, value: AstOwn) -> AstOwn {
        // pair = [P str, E ':', N value] → children = [key, value].
        Ast::NonTerminal {
            node: "pair",
            prod: "pair",
            children: vec![Ast::Terminal(JsonTokOwn::Str(key)), value],
        }
    }

    struct RefSer;

    impl serde::Serializer for RefSer {
        type Ok = AstOwn;
        type Error = Error;
        type SerializeSeq = SeqSer;
        type SerializeTuple = SeqSer;
        type SerializeTupleStruct = SeqSer;
        type SerializeTupleVariant = TupleVariantSer;
        type SerializeMap = MapSer;
        type SerializeStruct = MapSer;
        type SerializeStructVariant = StructVariantSer;

        fn serialize_bool(self, v: bool) -> Result<AstOwn> {
            Ok(value_ast(if v { "true" } else { "false" }, vec![]))
        }

        fn serialize_i8(self, v: i8) -> Result<AstOwn> {
            self.serialize_i64(v as i64)
        }
        fn serialize_i16(self, v: i16) -> Result<AstOwn> {
            self.serialize_i64(v as i64)
        }
        fn serialize_i32(self, v: i32) -> Result<AstOwn> {
            self.serialize_i64(v as i64)
        }
        fn serialize_i64(self, v: i64) -> Result<AstOwn> {
            Ok(terminal_num(v.to_string()))
        }
        fn serialize_u8(self, v: u8) -> Result<AstOwn> {
            self.serialize_u64(v as u64)
        }
        fn serialize_u16(self, v: u16) -> Result<AstOwn> {
            self.serialize_u64(v as u64)
        }
        fn serialize_u32(self, v: u32) -> Result<AstOwn> {
            self.serialize_u64(v as u64)
        }
        fn serialize_u64(self, v: u64) -> Result<AstOwn> {
            Ok(terminal_num(v.to_string()))
        }
        fn serialize_f32(self, v: f32) -> Result<AstOwn> {
            self.serialize_f64(v as f64)
        }
        fn serialize_f64(self, v: f64) -> Result<AstOwn> {
            if !v.is_finite() {
                return Err(Error::custom("floats must be finite"));
            }
            let mut text = v.to_string();
            if !text.contains('.') && !text.contains('e') && !text.contains('E') {
                text.push_str(".0");
            }
            Ok(terminal_num(text))
        }

        fn serialize_char(self, v: char) -> Result<AstOwn> {
            self.serialize_str(&v.to_string())
        }

        fn serialize_str(self, v: &str) -> Result<AstOwn> {
            Ok(terminal_str(v.to_string()))
        }

        fn serialize_bytes(self, _v: &[u8]) -> Result<AstOwn> {
            Err(Error::custom("bytes are not JSON"))
        }

        fn serialize_none(self) -> Result<AstOwn> {
            Ok(value_ast("null", vec![]))
        }

        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<AstOwn> {
            value.serialize(self)
        }

        fn serialize_unit(self) -> Result<AstOwn> {
            Ok(value_ast("null", vec![]))
        }

        fn serialize_unit_struct(self, _name: &'static str) -> Result<AstOwn> {
            Ok(value_ast("null", vec![]))
        }

        fn serialize_unit_variant(
            self,
            _name: &'static str,
            _index: u32,
            variant: &'static str,
        ) -> Result<AstOwn> {
            Ok(terminal_str(variant.to_string()))
        }

        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<AstOwn> {
            value.serialize(self)
        }

        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            _index: u32,
            variant: &'static str,
            value: &T,
        ) -> Result<AstOwn> {
            let inner = value.serialize(RefSer)?;
            let members = members_chain(vec![pair_ast(variant.to_string(), inner)]);
            Ok(value_ast("object", vec![members]))
        }

        fn serialize_seq(self, _len: Option<usize>) -> Result<SeqSer> {
            Ok(SeqSer { items: Vec::new() })
        }

        fn serialize_tuple(self, len: usize) -> Result<SeqSer> {
            self.serialize_seq(Some(len))
        }

        fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqSer> {
            self.serialize_seq(Some(len))
        }

        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            _index: u32,
            variant: &'static str,
            len: usize,
        ) -> Result<TupleVariantSer> {
            Ok(TupleVariantSer {
                variant: variant.to_string(),
                items: Vec::with_capacity(len),
            })
        }

        fn serialize_map(self, _len: Option<usize>) -> Result<MapSer> {
            Ok(MapSer {
                pairs: Vec::new(),
                key: None,
            })
        }

        fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapSer> {
            self.serialize_map(None)
        }

        fn serialize_struct_variant(
            self,
            _name: &'static str,
            _index: u32,
            variant: &'static str,
            _len: usize,
        ) -> Result<StructVariantSer> {
            Ok(StructVariantSer {
                variant: variant.to_string(),
                pairs: Vec::new(),
            })
        }
    }

    struct SeqSer {
        items: Vec<AstOwn>,
    }

    impl SeqSer {
        fn finish(self) -> AstOwn {
            value_ast("array", vec![elements_chain(self.items)])
        }
    }

    impl serde::ser::SerializeSeq for SeqSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
            self.items.push(value.serialize(RefSer)?);
            Ok(())
        }

        fn end(self) -> Result<AstOwn> {
            Ok(self.finish())
        }
    }

    impl serde::ser::SerializeTuple for SeqSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
            serde::ser::SerializeSeq::serialize_element(self, value)
        }

        fn end(self) -> Result<AstOwn> {
            serde::ser::SerializeSeq::end(self)
        }
    }

    impl serde::ser::SerializeTupleStruct for SeqSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
            serde::ser::SerializeSeq::serialize_element(self, value)
        }

        fn end(self) -> Result<AstOwn> {
            serde::ser::SerializeSeq::end(self)
        }
    }

    struct TupleVariantSer {
        variant: String,
        items: Vec<AstOwn>,
    }

    impl serde::ser::SerializeTupleVariant for TupleVariantSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
            self.items.push(value.serialize(RefSer)?);
            Ok(())
        }

        fn end(self) -> Result<AstOwn> {
            let array = value_ast("array", vec![elements_chain(self.items)]);
            let members = members_chain(vec![pair_ast(self.variant, array)]);
            Ok(value_ast("object", vec![members]))
        }
    }

    struct MapSer {
        pairs: Vec<(AstOwn, AstOwn)>,
        key: Option<AstOwn>,
    }

    impl MapSer {
        fn finish(self) -> AstOwn {
            let pairs: Vec<AstOwn> = self
                .pairs
                .into_iter()
                .map(|(k, v)| match k {
                    Ast::Terminal(JsonTokOwn::Str(key)) => pair_ast(key, v),
                    _ => unreachable!("keys are validated strings"),
                })
                .collect();
            value_ast("object", vec![members_chain(pairs)])
        }
    }

    impl serde::ser::SerializeMap for MapSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
            let ast = key.serialize(RefSer)?;
            match ast {
                // Keys serialize as value/string nodes; store the bare
                // terminal the pair node carries.
                Ast::NonTerminal { prod: "string", children, .. } if matches!(
                    children.first(),
                    Some(Ast::Terminal(JsonTokOwn::Str(_)))
                ) =>
                {
                    self.key = Some(children[0].clone());
                    Ok(())
                }
                _ => Err(Error::custom("object keys must be strings")),
            }
        }

        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
            let key = self.key.take().expect("serialize_key first");
            self.pairs.push((key, value.serialize(RefSer)?));
            Ok(())
        }

        fn end(self) -> Result<AstOwn> {
            Ok(self.finish())
        }
    }

    impl serde::ser::SerializeStruct for MapSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<()> {
            self.pairs
                .push((Ast::Terminal(JsonTokOwn::Str(key.to_string())), value.serialize(RefSer)?));
            Ok(())
        }

        fn end(self) -> Result<AstOwn> {
            Ok(self.finish())
        }
    }

    struct StructVariantSer {
        variant: String,
        pairs: Vec<(AstOwn, AstOwn)>,
    }

    impl serde::ser::SerializeStructVariant for StructVariantSer {
        type Ok = AstOwn;
        type Error = Error;

        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<()> {
            self.pairs
                .push((Ast::Terminal(JsonTokOwn::Str(key.to_string())), value.serialize(RefSer)?));
            Ok(())
        }

        fn end(mut self) -> Result<AstOwn> {
            let inner = MapSer {
                pairs: std::mem::take(&mut self.pairs),
                key: None,
            }
            .finish();
            let members = members_chain(vec![pair_ast(self.variant.clone(), inner)]);
            Ok(value_ast("object", vec![members]))
        }
    }

    /// The reference serializer: build the named AST, print through
    /// the reversible grammar, render. Pinned byte-equal to the
    /// streaming path by test.
    pub(super) fn to_string_reference<T: ?Sized + Serialize>(
        value: &T,
    ) -> Result<String, Error> {
        let ast = value.serialize(RefSer)?;
        let tokens = grammar()
            .print(&"value", convert_own, &ast)
            .map_err(|e| Error::custom(format!("printing failed: {e}")))?;
        render(tokens)
    }
}

#[cfg(test)]
mod serializer_tests {
    use super::*;

    #[derive(Serialize)]
    enum Shape {
        Circle(f64),
        Rect { w: u64, h: u64 },
        Unit,
        Pair(i32, String),
    }

    #[test]
    fn streaming_matches_print_reference() {
        let values = vec![
            serde_json::json!(null),
            serde_json::json!(true),
            serde_json::json!(false),
            serde_json::json!(0),
            serde_json::json!(-0.0),
            serde_json::json!(42),
            serde_json::json!(-17),
            serde_json::json!(3.25),
            serde_json::json!(-2.5e10),
            serde_json::json!(1e-3),
            serde_json::json!(1.0),
            serde_json::json!(""),
            serde_json::json!("hello"),
            serde_json::json!("a\nb\t\"\\/\u{1F600}"),
            serde_json::json!("é中"),
            serde_json::json!([]),
            serde_json::json!([1, 2, 3]),
            serde_json::json!([1, [2, [3, []]], null]),
            serde_json::json!({}),
            serde_json::json!({"a": 1}),
            serde_json::json!({"a": {"b": [true, false, null]}}),
        ];
        let json = Json::new().unwrap();
        for v in values {
            assert_eq!(
                json.to_string(&v).unwrap(),
                reference::to_string_reference(&v).unwrap(),
                "divergence on {v}"
            );
        }
        for shape in [
            Shape::Circle(2.5),
            Shape::Rect { w: 3, h: 4 },
            Shape::Unit,
            Shape::Pair(-1, "x".to_string()),
        ] {
            assert_eq!(
                json.to_string(&shape).unwrap(),
                reference::to_string_reference(&shape).unwrap()
            );
        }
    }

}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn error_kinds_render_in_the_house_format() {
        assert_eq!(
            Error::syntax(7, "expected ','").to_string(),
            "syntax error at byte 7: expected ','"
        );
        assert_eq!(Error::custom("duplicate field `id`").to_string(), "duplicate field `id`");
        assert_eq!(Error::syntax(7, "expected ','").offset(), Some(7));
        assert_eq!(Error::custom("boom").offset(), None);
    }

    #[test]
    fn lex_failures_carry_the_engine_expected_set() {
        // The facade no longer flattens a lex error into "invalid
        // token": the engine's set and found byte flow through.
        let json = crate::Json::new().unwrap();
        let err = json.parse::<serde_json::Value>("\"a\\q\"").unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("byte 0") && text.contains("found `q`"),
            "got: {text}"
        );
        assert!(text.contains("expected"), "got: {text}");
        assert_eq!(err.offset(), Some(0));
    }
}

/// The read tier's oracle (bench shape, off the facade): the hand
/// reader the derived tiers race against — still ahead; see
/// BENCHMARKS.md. Hidden from docs; the differential pins and the
/// bench live on it.
#[doc(hidden)]
pub mod oracle {
    #[allow(unused_imports)]
    use crate::typed::{
        K_COLON, K_COMMA, K_FALSE, K_LBRACE, K_LBRACKET, K_NUMBER,
        K_NULL, K_RBRACE, K_RBRACKET, K_STRING, K_TRUE,
    };
    use crate::{scan_structural, unescape, Error, Result};
    /// The bench document's record, as a plain public type.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Entry {
        pub id: u64,
        pub name: String,
        pub tags: Vec<String>,
        pub active: bool,
        pub score: f64,
    }

    /// Reads `[Entry, …]` straight off the structural index. The same
    /// error format as the streaming path; unknown fields are skipped
    /// (the derive default), duplicates last-wins, missing fields error.
    pub fn read_entries(input: &str) -> Result<Vec<Entry>> {
        let b = input.as_bytes();
        let structural = scan_structural(input).map_err(Error::from_lex)?;
        let index = structural.spans;
        // Past the last token: a kind that matches nothing, so every
        // expect-path errors with the end-of-input offset.
        const K_EOF: usize = 200;
        let kind = |p: usize| {
            structural.kinds.get(p).map_or(K_EOF, |&k| k as usize)
        };
        let err = |p: usize, what: &str| {
            let offset = index
                .get(p)
                .map(|&(s, _)| s as usize)
                .unwrap_or(b.len());
            Error::syntax(offset, what)
        };
        let mut p = 0usize;
        // '['
        if kind(p) != K_LBRACKET {
            return Err(err(p, "expected '['"));
        }
        p += 1;
        let mut out: Vec<Entry> = Vec::with_capacity(64);
        if kind(p) == K_RBRACKET {
            p += 1;
        } else {
            loop {
                out.push(read_entry(b, &index, &mut p, &kind, &err)?);
                match kind(p) {
                    K_COMMA => p += 1,
                    K_RBRACKET => {
                        p += 1;
                        break;
                    }
                    _ => return Err(err(p, "expected ',' or ']'")),
                }
            }
        }
        if p != index.len() {
            return Err(err(p, "trailing characters"));
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn read_entry(
        b: &[u8],
        index: &[(u32, u32)],
        p: &mut usize,
        kind: &impl Fn(usize) -> usize,
        err: &impl Fn(usize, &str) -> Error,
    ) -> Result<Entry> {
        if kind(*p) != K_LBRACE {
            return Err(err(*p, "expected '{'"));
        }
        *p += 1;
        let mut id = None;
        let mut name = None;
        let mut tags = None;
        let mut active = None;
        let mut score = None;
        if kind(*p) == K_RBRACE {
            *p += 1;
        } else {
            loop {
                if kind(*p) != K_STRING {
                    return Err(err(*p, "expected a string key"));
                }
                let (ks, ke) = index[*p];
                let (ks, ke) = (ks as usize, ke as usize);
                *p += 1;
                if kind(*p) != K_COLON {
                    return Err(err(*p, "expected ':'"));
                }
                *p += 1;
                // Dispatch on (first content byte, quoted length).
                match (b[ks + 1], ke - ks) {
                    (b'i', 4) if &b[ks..ke] == b"\"id\"" => {
                        if id.is_some() {
                            return Err(Error::custom("duplicate field `id`"));
                        }
                        id = Some(read_u64(b, index, p, kind, err)?);
                    }
                    (b'n', 6) if &b[ks..ke] == b"\"name\"" => {
                        if name.is_some() {
                            return Err(Error::custom("duplicate field `name`"));
                        }
                        name = Some(read_string(b, index, p, kind, err)?);
                    }
                    (b't', 6) if &b[ks..ke] == b"\"tags\"" => {
                        if tags.is_some() {
                            return Err(Error::custom("duplicate field `tags`"));
                        }
                        tags = Some(read_tags(b, index, p, kind, err)?);
                    }
                    (b'a', 8) if &b[ks..ke] == b"\"active\"" => {
                        if active.is_some() {
                            return Err(Error::custom("duplicate field `active`"));
                        }
                        active = Some(match kind(*p) {
                            K_TRUE => {
                                *p += 1;
                                true
                            }
                            K_FALSE => {
                                *p += 1;
                                false
                            }
                            _ => return Err(err(*p, "expected a boolean")),
                        });
                    }
                    (b's', 7) if &b[ks..ke] == b"\"score\"" => {
                        if kind(*p) != K_NUMBER {
                            return Err(err(*p, "expected a number"));
                        }
                        let (vs, ve) = index[*p];
                        *p += 1;
                        if score.is_some() {
                            return Err(Error::custom("duplicate field `score`"));
                        }
                        score = Some(
                            std::str::from_utf8(&b[vs as usize..ve as usize])
                                .ok()
                                .and_then(|t| t.parse::<f64>().ok())
                                .ok_or_else(|| {
                                    Error::custom("invalid number")
                                })?,
                        );
                    }
                    _ => skip_value(index, p, kind, err)?,
                }
                match kind(*p) {
                    K_COMMA => *p += 1,
                    K_RBRACE => {
                        *p += 1;
                        break;
                    }
                    _ => return Err(err(*p, "expected ',' or '}'")),
                }
            }
        }
        Ok(Entry {
            id: id.ok_or_else(|| Error::custom("missing field `id`"))?,
            name: name.ok_or_else(|| Error::custom("missing field `name`"))?,
            tags: tags.ok_or_else(|| Error::custom("missing field `tags`"))?,
            active: active
                .ok_or_else(|| Error::custom("missing field `active`"))?,
            score: score
                .ok_or_else(|| Error::custom("missing field `score`"))?,
        })
    }

    fn read_u64(
        b: &[u8],
        index: &[(u32, u32)],
        p: &mut usize,
        kind: &impl Fn(usize) -> usize,
        err: &impl Fn(usize, &str) -> Error,
    ) -> Result<u64> {
        if kind(*p) != K_NUMBER {
            return Err(err(*p, "expected a number"));
        }
        let (vs, ve) = index[*p];
        *p += 1;
        let span = &b[vs as usize..ve as usize];
        // Fast path: short digit runs parse in place.
        if !span.starts_with(b"-") && span.len() <= 18 {
            let mut acc: u64 = 0;
            for &d in span {
                acc = acc * 10 + (d - b'0') as u64;
            }
            return Ok(acc);
        }
        std::str::from_utf8(span)
            .ok()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| Error::custom("invalid number"))
    }

    fn read_string(
        b: &[u8],
        index: &[(u32, u32)],
        p: &mut usize,
        kind: &impl Fn(usize) -> usize,
        err: &impl Fn(usize, &str) -> Error,
    ) -> Result<String> {
        if kind(*p) != K_STRING {
            return Err(err(*p, "expected a string"));
        }
        let (vs, ve) = index[*p];
        *p += 1;
        let body = &b[vs as usize + 1..ve as usize - 1];
        if !body.contains(&b'\\') {
            // Escape-free: one allocation, no copy through Cow.
            return Ok(unsafe_from_utf8(body));
        }
        let text = std::str::from_utf8(body)
            .map_err(|_| Error::custom("invalid utf-8 in string"))?;
        Ok(unescape(text)?.into_owned())
    }

    /// Escape-free JSON string bodies are valid UTF-8 (every multi-byte
    /// sequence survives; escapes are the only non-ASCII-introduced
    /// hazards and there are none here).
    fn unsafe_from_utf8(bytes: &[u8]) -> String {
        std::string::String::from_utf8_lossy(bytes).into_owned()
    }

    fn read_tags(
        b: &[u8],
        index: &[(u32, u32)],
        p: &mut usize,
        kind: &impl Fn(usize) -> usize,
        err: &impl Fn(usize, &str) -> Error,
    ) -> Result<Vec<String>> {
        if kind(*p) != K_LBRACKET {
            return Err(err(*p, "expected '['"));
        }
        *p += 1;
        let mut out = Vec::new();
        if kind(*p) == K_RBRACKET {
            *p += 1;
            return Ok(out);
        }
        loop {
            out.push(read_string(b, index, p, kind, err)?);
            match kind(*p) {
                K_COMMA => *p += 1,
                K_RBRACKET => {
                    *p += 1;
                    break;
                }
                _ => return Err(err(*p, "expected ',' or ']'")),
            }
        }
        Ok(out)
    }

    /// Skips one value of any shape — the index makes this a token walk
    /// with depth counting, no re-scanning.
    fn skip_value(
        index: &[(u32, u32)],
        p: &mut usize,
        kind: &impl Fn(usize) -> usize,
        err: &impl Fn(usize, &str) -> Error,
    ) -> Result<()> {
        match kind(*p) {
            K_LBRACKET | K_LBRACE => {
                let mut depth = 0usize;
                loop {
                    match kind(*p) {
                        K_LBRACKET | K_LBRACE => depth += 1,
                        K_RBRACKET | K_RBRACE => {
                            depth -= 1;
                            if depth == 0 {
                                *p += 1;
                                return Ok(());
                            }
                        }
                        _ => {}
                    }
                    *p += 1;
                    if *p >= index.len() {
                        return Err(err(*p, "unterminated container"));
                    }
                }
            }
            K_STRING | K_NUMBER | K_TRUE | K_FALSE | K_NULL => {
                *p += 1;
                Ok(())
            }
            _ => return Err(err(*p, "expected a value")),
        }
    }

}
