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
                            if !(chars.next() == Some('\\') && chars.next() == Some('u')) {
                                return Err(Error::custom("lone leading surrogate in \\u escape"));
                            }
                            let lo = hex4(&mut chars)?;
                            if !(0xDC00..0xE000).contains(&lo) {
                                return Err(Error::custom("invalid low surrogate in \\u escape"));
                            }
                            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return Err(Error::custom("lone trailing surrogate in \\u escape"));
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
