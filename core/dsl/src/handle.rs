//! A parser built of a description while a program runs: what
//! `parser!` emits as code, as a value.
//!
//! A handle lexes as the emitted scanner does: the same kinds, numbered
//! as the tokens are declared and a mode's after those of the modes
//! before it, the same spans, and the same error at the same byte. The
//! tokens a grammar ignores are taken out, and an input that ends
//! inside one mode with such a token last, a comment nothing closes, is
//! whole.
//!
//! And it parses as the emitted parser does: the same reductions, by
//! tables built here of the same grammar, the same error in the same
//! words, and the same limit on how deep a tree may be. What it gives
//! is a [`Tree`] whose nodes are known by the names the description
//! says, a rule's and a production's label, since there are no types
//! to give.
//!
//! Its tokens print back ([`Handle::print`]), and its lossless tree
//! ([`Handle::lossless`]) keeps every token and the bytes between them,
//! printing the input byte for byte: the two round trips of the laws,
//! as the emitted lexer's and parser's.
//!
//! ```
//! use parso_dsl::{handle::Handle, text};
//!
//! let calc = text::parser(r##"calc {
//!     ws  = [' '];
//!     Num = ['0'..='9']+;
//!     Id  = ['a'..='z']+;
//!     comment "#";
//!     start expr;
//!     rule expr {
//!         left sum  { expr "+" expr = "add" }
//!         left prod { expr "*" expr = "mul" }
//!         Num = "num", Id = "id", "(" expr ")" = "paren",
//!     }
//! }"##).unwrap();
//! let handle = Handle::build(&calc).unwrap();
//!
//! let tree = handle.parse("a + 12 * b").unwrap();
//! let root = tree.root();
//! assert_eq!((tree.rule(root), tree.label(root)), ("expr", "add"));
//! assert_eq!(tree.sexpr(b"a + 12 * b", false),
//!     "(expr:add\n  (expr:id (Id \"a\"))\n  (expr:mul\n    (expr:num (Num \"12\"))\n    (expr:id (Id \"b\"))))\n");
//! assert_eq!(format!("{tree:?}"),
//!     "expr:add @0..10 [expr:id @0..1 [Id @0..1], expr:mul @4..10 [expr:num @4..6 [Num @4..6], expr:id @9..10 [Id @9..10]]]");
//!
//! // The text of tokens that lexes back to them, a mode's separator
//! // between; `None` for a text not of its kind, `12` read as a name.
//! assert_eq!(handle.print(&[(4, b"12"), (5, b"b")]).as_deref(), Some(&b"12 b"[..]));
//! assert_eq!(handle.print(&[(5, b"12")]), None);
//!
//! // The tree with every token and the comment in it, which prints the
//! // input back; a node the lowered grammar's, a tier's of its own.
//! let text = "a + 12 * b # the rest";
//! let whole = handle.lossless(text.as_bytes()).unwrap();
//! assert_eq!(whole.print(), text.as_bytes());
//! assert_eq!(whole.sexp().lines().next(), Some("(expr:add"));
//!
//! // A rule's new productions, as a new handle; `handle` is unchanged.
//! let more = handle.extend(r#"more { rule expr { left prod { expr "%" expr = "rem" } } }"#).unwrap();
//! let rem = more.parse("a % b").unwrap();
//! assert_eq!(rem.label(rem.root()), "rem");
//! assert!(handle.parse("a % b").is_err());
//!
//! // An error is `parso::Error`, at the byte the emitted parser gives.
//! let e = handle.parse("a + ").err().unwrap();
//! assert_eq!(e.span().map(|s| s.start), Some(4));
//! ```

use parso_core::counted::CountedEngine;
use parso_core::ir::{CompiledScan, LexIr, NoIr};
use parso_core::ir_walk::{self, Backend, CompiledWalk, Interp, ParseIr};
use parso_core::lex::Spanned;
use parso_core::lossless::{Lossless, Role, Shapes};
use parso_core::lr::{Col, ExpectedTerm, Explained, Lr, Nt, RuleId, Term};
use parso_core::modes::ModedLexError;
// The input's error, beside the crate's own of a grammar.
use parso_core::error::Error as SyntaxError;
use parso_core::syntax::{Found, Lexing};
use parso_core::tape::{Reduction, RuleShape, RuleSym};
use parso_core::walk_ir::{NtKind, WalkIr};

use std::borrow::Cow;

use crate::grammar::{By, Grammar, Made, NEXT_TIER};
use crate::parser::{Parser, Split, Tokens, split};
use crate::{Error, Pos, text};
use std::sync::Arc;

/// The work the grammar side of a build may do ([`parso_core::re::bounded_by`]),
/// about a word held or a step taken a unit: the LR(1) states' kernels
/// and rows and their closures' steps, the proof's items and the pairs
/// it walks. Ten times what the Nix grammar spends (641,106), the most
/// of the workspace's; past it the grammar is refused.
const GRAMMAR_WORK: u64 = 6_400_000;

/// A lexer as built of its description, before a back end scans by it.
enum Lexer {
    /// A lexer of text, by its IR.
    Text(Arc<LexIr>),
    Counted(Arc<CountedEngine>),
}

/// How a handle lexes: a lexer of text by its IR and the scan a back end
/// made of it, or one over bytes that counts.
#[derive(Clone)]
enum Scanning {
    Text { ir: Arc<LexIr>, scan: Arc<dyn CompiledScan> },
    Counted(Arc<CountedEngine>),
}

impl Scanning {
    fn lexer(&self) -> Lexer {
        match self {
            Scanning::Text { ir, .. } => Lexer::Text(ir.clone()),
            Scanning::Counted(engine) => Lexer::Counted(engine.clone()),
        }
    }
}

/// The tokens of an input: the kind of each, and where it starts and ends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub kinds: Vec<u32>,
    /// `(start, end)` in bytes.
    pub spans: Vec<(u32, u32)>,
}

/// A parser built while a program runs: what it is made of, shared by
/// the handles of it with another back end, and how this one lexes and
/// walks.
#[derive(Clone)]
pub struct Handle {
    built: Arc<Built>,
    lexing: Scanning,
    /// The walk of the tables, by the back end the handle was built
    /// with or the interpreter where that declined.
    walk: Arc<dyn CompiledWalk>,
    backend: Arc<dyn Backend>,
    declined: Option<Declined>,
}

/// 4-byte packed fold descriptor computed once per rule in
/// [`Handle::assemble`] so [`Handle::tree`] skips the reverse `RuleSym` loop
/// on common production shapes.
///
/// Bit layout:
/// - bits 31..28: shape tag (`0..=12`)
/// - bit 27: `level` (`0` or `1`)
/// - bits 26..0: shape payload (`before`, `after`/`gap`, `len`, or `fold_general` index)
#[derive(Clone, Copy)]
struct FoldRule(u32);

const FOLD_TAG_SHIFT: u32 = 28;
const FOLD_LEVEL_BIT: u32 = 1 << 27;
const FOLD_PAYLOAD_MASK: u32 = (1 << 27) - 1;

const FOLD_EMPTY: u32 = 0;
const FOLD_EXACT_ONLY: u32 = 1;
const FOLD_ONE_PAYLOAD: u32 = 2;
const FOLD_WRAP_PAYLOAD: u32 = 3;
const FOLD_ONE_NT: u32 = 4;
const FOLD_WRAP_NT: u32 = 5;
const FOLD_PAIR_NT: u32 = 6;
const FOLD_TRIPLE_NT: u32 = 7;
const FOLD_QUAD_NT: u32 = 8;
const FOLD_PAYLOAD_NT: u32 = 9;
const FOLD_NT_PAYLOAD: u32 = 10;
const FOLD_PAYLOAD_NT2: u32 = 11;
const FOLD_GENERAL: u32 = 12;

impl FoldRule {
    #[inline]
    fn pack(tag: u32, level: bool, payload: u32) -> FoldRule {
        debug_assert!(payload <= FOLD_PAYLOAD_MASK);
        FoldRule((tag << FOLD_TAG_SHIFT) | (if level { FOLD_LEVEL_BIT } else { 0 }) | payload)
    }

    #[inline(always)]
    fn tag(self) -> u32 {
        self.0 >> FOLD_TAG_SHIFT
    }

    #[inline(always)]
    fn level(self) -> u32 {
        (self.0 & FOLD_LEVEL_BIT) >> 27
    }

    #[inline(always)]
    fn payload(self) -> u32 {
        self.0 & FOLD_PAYLOAD_MASK
    }

    fn of(
        syms: &[RuleSym],
        level: bool,
        fold_syms: &mut Vec<RuleSym>,
        fold_general: &mut Vec<(u32, u16)>,
    ) -> FoldRule {
        match syms {
            [] => FoldRule::pack(FOLD_EMPTY, level, 0),
            [RuleSym::Payload] => FoldRule::pack(FOLD_ONE_PAYLOAD, level, 0),
            [RuleSym::Nt] => FoldRule::pack(FOLD_ONE_NT, level, 0),
            _ => {
                let mut n_nt = 0usize;
                let mut n_pay = 0usize;
                let mut first_nt = 0usize;
                let mut first_pay = 0usize;
                for (i, sym) in syms.iter().enumerate() {
                    match sym {
                        RuleSym::Nt => {
                            if n_nt == 0 {
                                first_nt = i;
                            }
                            n_nt += 1;
                        }
                        RuleSym::Payload => {
                            if n_pay == 0 {
                                first_pay = i;
                            }
                            n_pay += 1;
                        }
                        RuleSym::Exact => {}
                    }
                }
                if n_nt == 0 && n_pay == 0 && syms.len() <= u16::MAX as usize {
                    FoldRule::pack(FOLD_EXACT_ONLY, level, syms.len() as u32)
                } else if n_nt == 0
                    && n_pay == 1
                    && first_pay <= u8::MAX as usize
                    && syms.len() - 1 - first_pay <= u8::MAX as usize
                {
                    let before = first_pay as u32;
                    let after = (syms.len() - 1 - first_pay) as u32;
                    FoldRule::pack(FOLD_WRAP_PAYLOAD, level, before | (after << 8))
                } else if n_pay == 0 && n_nt == 1 && first_nt <= u8::MAX as usize {
                    FoldRule::pack(FOLD_WRAP_NT, level, first_nt as u32)
                } else if n_pay == 0 && n_nt == 2 && first_nt <= u8::MAX as usize {
                    FoldRule::pack(FOLD_PAIR_NT, level, first_nt as u32)
                } else if n_pay == 0 && n_nt == 3 && first_nt <= u8::MAX as usize {
                    FoldRule::pack(FOLD_TRIPLE_NT, level, first_nt as u32)
                } else if n_pay == 0 && n_nt == 4 && first_nt <= u8::MAX as usize {
                    FoldRule::pack(FOLD_QUAD_NT, level, first_nt as u32)
                } else if n_pay == 1
                    && n_nt == 1
                    && first_pay < first_nt
                    && first_pay <= u8::MAX as usize
                    && first_nt - first_pay - 1 <= u8::MAX as usize
                {
                    let before = first_pay as u32;
                    let gap = (first_nt - first_pay - 1) as u32;
                    FoldRule::pack(FOLD_PAYLOAD_NT, level, before | (gap << 8))
                } else if n_pay == 1
                    && n_nt == 1
                    && first_nt < first_pay
                    && first_nt <= u8::MAX as usize
                    && syms.len() - 1 - first_pay <= u8::MAX as usize
                {
                    let before = first_nt as u32;
                    let after = (syms.len() - 1 - first_pay) as u32;
                    FoldRule::pack(FOLD_NT_PAYLOAD, level, before | (after << 8))
                } else if n_pay == 1
                    && n_nt == 2
                    && first_pay < first_nt
                    && first_pay <= u8::MAX as usize
                    && first_nt - first_pay - 1 <= u8::MAX as usize
                {
                    let before = first_pay as u32;
                    let gap = (first_nt - first_pay - 1) as u32;
                    FoldRule::pack(FOLD_PAYLOAD_NT2, level, before | (gap << 8))
                } else {
                    let start = u32::try_from(fold_syms.len()).expect("fold_syms fits u32");
                    let len = u16::try_from(syms.len()).expect("rule syms fit u16");
                    fold_syms.extend_from_slice(syms);
                    let idx = u32::try_from(fold_general.len()).expect("fold_general fits u32");
                    assert!(idx <= FOLD_PAYLOAD_MASK, "too many general fold rules");
                    fold_general.push((start, len));
                    FoldRule::pack(FOLD_GENERAL, level, idx)
                }
            }
        }
    }
}

const LINK_TAG: u32 = 0b11 << 30;
const LINK_PAYLOAD: u32 = (1 << 30) - 1;
const LINK_TAG_NODE: u32 = 0b00 << 30;
const LINK_TAG_TOK: u32 = 0b01 << 30;
const LINK_TAG_PAIR: u32 = 0b10 << 30;
const LINK_TAG_MANY: u32 = 0b11 << 30;
const LINK_EMPTY: u32 = u32::MAX;

#[inline(always)]
fn link_one_node(id: u32, kids: &mut Vec<u32>) -> u32 {
    if id <= LINK_PAYLOAD {
        id
    } else {
        let idx = kids.len() as u32;
        assert!(idx < LINK_PAYLOAD, "kids overflow");
        kids.push(1);
        kids.push(id);
        LINK_TAG_MANY | idx
    }
}

#[inline(always)]
fn link_one_tok(id: u32, kids: &mut Vec<u32>) -> u32 {
    if id <= LINK_PAYLOAD {
        LINK_TAG_TOK | id
    } else {
        let idx = kids.len() as u32;
        assert!(idx < LINK_PAYLOAD, "kids overflow");
        kids.push(1);
        kids.push(id | TOKEN);
        LINK_TAG_MANY | idx
    }
}

#[inline(always)]
fn link_pair(c0: u32, c1: u32, kids: &mut Vec<u32>) -> u32 {
    let idx = kids.len() as u32;
    assert!(idx < LINK_PAYLOAD, "kids overflow");
    kids.push(c0);
    kids.push(c1);
    LINK_TAG_PAIR | idx
}

#[inline(always)]
fn link_triple(c0: u32, c1: u32, c2: u32, kids: &mut Vec<u32>) -> u32 {
    let idx = kids.len() as u32;
    assert!(idx < LINK_PAYLOAD, "kids overflow");
    kids.push(3);
    kids.push(c0);
    kids.push(c1);
    kids.push(c2);
    LINK_TAG_MANY | idx
}

#[inline(always)]
fn link_quad(c0: u32, c1: u32, c2: u32, c3: u32, kids: &mut Vec<u32>) -> u32 {
    let idx = kids.len() as u32;
    assert!(idx < LINK_PAYLOAD, "kids overflow");
    kids.push(4);
    kids.push(c0);
    kids.push(c1);
    kids.push(c2);
    kids.push(c3);
    LINK_TAG_MANY | idx
}

/// What a handle is made of whatever walks it.
struct Built {
    /// The description, where the handle is of one parser.
    parser: Option<Parser>,
    /// Its lexer, as the scanner was built of it.
    tokens: Tokens,
    names: Vec<String>,
    /// The tokens that are one piece of text, `(name, text)`: what a
    /// refusal of an exact terminal no `terminal` declares suggests.
    spelled: Vec<(String, String)>,
    ignored: Vec<bool>,
    lr: Lr<char, String, String, String>,
    /// Of each nonterminal what it begins with and its rank, as an
    /// error says rules ([`Lr::rule_facts`]).
    facts: (Vec<Vec<u16>>, Vec<u16>),
    /// A kind's column of the tables, `u32::MAX` for a token no rule names.
    cols: Vec<u32>,
    /// A column as an error says it, by the grammar's `label`s.
    said: Vec<String>,
    /// The grammar's `label`s of names, a rule's the words an error says
    /// it in.
    words: Vec<(String, String)>,
    rules: Vec<Rule>,
    fold_rules: Vec<FoldRule>,
    fold_syms: Vec<RuleSym>,
    fold_general: Vec<(u32, u16)>,
    /// The rules as its lossless tree reads them, by a tape's rule id.
    shapes: Vec<Shape>,
    nesting: Option<u32>,
    nt_kinds: Vec<NtKind>,
    walk_ir: std::sync::OnceLock<Option<WalkIr>>,
}

impl Built {
    fn walk_ir(&self) -> Option<&WalkIr> {
        self.walk_ir
            .get_or_init(|| {
                let plan = parso_core::gplan::ParsePlan::from_lr(&self.lr);
                WalkIr::build_without_units(
                    &plan,
                    &self.lr,
                    &self.nt_kinds,
                    None,
                    |prod| prod.is_some_and(|p| *p == NEXT_TIER),
                )
            })
            .as_ref()
    }
}

/// A production as the lossless tree sees it: the nonterminal as the
/// grammar was lowered (`expr$lvl1`, a tier's node of its own), its
/// label — `None` a link, no node — and its symbols.
struct Shape {
    node: String,
    prod: Option<String>,
    syms: Vec<RuleSym>,
}

/// The rules of a handle's tables as a lossless tree reads them: the
/// handle's own, kept by the tree, so a tree outlives the handle.
pub struct Rules(Arc<Built>);

impl Shapes<String, String> for Rules {
    fn shape(&self, rule: RuleId) -> RuleShape<'_, String, String> {
        let shape = &self.0.shapes[rule.0 as usize];
        RuleShape { node: &shape.node, prod: shape.prod.as_ref(), syms: &shape.syms }
    }
}

/// Why a back end made no walk of a handle's tables, or no scan of its
/// lexer, the interpreter doing it instead.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Declined {
    pub walk: Option<String>,
    pub scan: Option<String>,
}

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let said: Vec<String> = [("the walk", &self.walk), ("the scan", &self.scan)]
            .into_iter()
            .filter_map(|(what, why)| why.as_ref().map(|why| format!("{what}: {why}")))
            .collect();
        f.write_str(&said.join("; "))
    }
}

/// Whose text an extension's refusal is said of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The extension's: the error's places are bytes of its text.
    Extension,
    /// The parser extended, as it was or with the extension in it.
    Parser,
}

/// What an extension of a handle is refused for, the error said of the
/// extension's text where `side` is it, so that `error.render` draws it
/// over that text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub side: Side,
    pub error: Error,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.side {
            Side::Extension => write!(f, "the extension is refused: {}", self.error),
            Side::Parser => write!(f, "the parser extended is refused: {}", self.error),
        }
    }
}

impl std::error::Error for Refused {}

/// A production as the tables number it.
struct Rule {
    /// The rule it is written in: a tier's is its rule's.
    name: String,
    label: Option<String>,
    /// Whether it is of `x?`, `x*`, `x+`, a group or `sep`, which is no
    /// node of its own.
    sugar: bool,
}

/// A token, already as an error shows it.
struct Said(parso_core::error::Found);

impl Found for Said {
    fn found(&self) -> parso_core::error::Found {
        self.0.clone()
    }
}

/// What a handle is assembled of: a grammar proved, its tables, and its
/// lexer as built.
struct Parts<'a> {
    parser: Option<Parser>,
    tokens: &'a Tokens,
    grammar: &'a Grammar,
    lowered: &'a crate::grammar::Lowered,
    names: Vec<String>,
    spelled: Vec<(String, String)>,
    lexer: Lexer,
    lr: Lr<char, String, String, String>,
}

/// The tokens' names, a kind's at its number; the tokens that are one
/// piece of text, `(name, text)` — what a `terminal` says of a
/// character the lexer spells ([`crate::grammar::names_no_token`]); and the
/// lexer: of text by `ir` where that is given, else by its IR built
/// here. The lexer built, its checks and its automata within
/// [`bounded`](crate::lexer::bounded).
type Lexed = (Vec<String>, Vec<(String, String)>, Lexer);

fn lexer_of(tokens: &Tokens, ir: Option<&LexIr>) -> Result<Lexed, Error> {
    let pos = match tokens {
        Tokens::Text(lexer) => lexer.pos,
        Tokens::Bytes(lexer) => lexer.pos,
    };
    crate::lexer::bounded(pos, || lexer_within(tokens, ir))
}

fn lexer_within(tokens: &Tokens, ir: Option<&LexIr>) -> Result<Lexed, Error> {
    let over_cap = |pos| Error::new(pos, "the lexer's automata are over their cap of states");
    match tokens {
        Tokens::Text(lexer) => {
            let lowered = lexer.lower()?;
            let names = lowered.modes.iter().flat_map(|mode| &mode.tokens).map(|token| token.name.clone()).collect();
            let spelled = lowered.spelled();
            let ir = match ir {
                Some(ir) => ir.clone(),
                None => match lowered.ir()? {
                    Ok(ir) => ir,
                    Err(NoIr::States) => return Err(over_cap(lexer.pos)),
                },
            };
            Ok((names, spelled, Lexer::Text(Arc::new(ir))))
        }
        Tokens::Bytes(lexer) => {
            let lowered = lexer.lower()?;
            let mut names: Vec<String> = lowered.tokens.iter().map(|token| token.name.clone()).collect();
            names.extend(lowered.end.iter().map(|(name, _)| name.clone()));
            let engine = lowered.checked()?.compile().ok_or_else(|| over_cap(lexer.pos))?;
            Ok((names, Vec::new(), Lexer::Counted(Arc::new(engine))))
        }
    }
}

/// The back end's walk of the tables, or the interpreter's and why
/// where it declines.
fn walk_of(built: &Built, ir: &ParseIr, cols: &[u32], backend: &dyn Backend) -> (Arc<dyn CompiledWalk>, Option<String>) {
    let res = if backend.wants_walk_ir() {
        match built.walk_ir() {
            Some(wir) => backend.walk_structured(wir, ir, cols),
            None => backend.walk(ir, cols),
        }
    } else {
        backend.walk(ir, cols)
    };
    match res {
        Ok(walk) => (walk, None),
        Err(why) => (Interp.walk(ir, cols).expect("the interpreter walks every IR"), Some(why.0)),
    }
}

/// How a lexer lexes by the back end: a lexer of text by its scan, or
/// the interpreter's and why where it declines.
fn lexing_of(lexer: Lexer, ignored: &[bool], backend: &dyn Backend) -> (Scanning, Option<String>) {
    match lexer {
        Lexer::Counted(engine) => (Scanning::Counted(engine), None),
        Lexer::Text(ir) => {
            let (scan, declined) = match backend.scan(&ir, ignored) {
                Ok(scan) => (scan, None),
                Err(why) => (Interp.scan(&ir, ignored).expect("the interpreter scans every IR"), Some(why.0)),
            };
            (Scanning::Text { ir, scan }, declined)
        }
    }
}

/// What a walk and a scan declined, none where neither did.
fn declined(walk: Option<String>, scan: Option<String>) -> Option<Declined> {
    (walk.is_some() || scan.is_some()).then_some(Declined { walk, scan })
}

/// `input` as text, a lexer of text taking bytes as UTF-8.
fn utf8(input: &[u8]) -> Result<&str, SyntaxError> {
    std::str::from_utf8(input).map_err(|e| SyntaxError::syntax(e.valid_up_to(), "UTF-8", parso_core::error::Found::Byte(input[e.valid_up_to()])))
}

impl Handle {
    /// A parser's handle, lexed and walked by the interpreter; another
    /// back end is [`Handle::with_backend`]'s. Refused for what
    /// `parser!` refuses the description for, in the same words: a
    /// refusal at a place of a parser a `use` included is at the `use`,
    /// with a note of its line there.
    pub fn build(parser: &Parser) -> Result<Handle, Error> {
        let placed = |error: Error| parser.placed(error);
        let Split { tokens, grammar, spelling } = split(parser).map_err(placed)?;
        Handle::of(Some(parser.clone()), &tokens, &grammar, &spelling, None, Arc::new(Interp)).map_err(placed)
    }

    /// The handle of this parser with the statements of `more` added,
    /// [`text::extension`]'s: tokens, modes, rules, productions of a
    /// rule there is and of a tier said by its name. This handle is as
    /// it was. Where no token is added the lexer is this one's, and
    /// only the grammar is built.
    pub fn extend(&self, more: &str) -> Result<Handle, Refused> {
        // An error at the extension's text is at its bytes, and so are
        // the other places it is about there; one at a place of a parser
        // this one included is at the `use`, with a note of its line.
        let rebased = |pos: Pos| if pos.at >= text::EXTENSION { Pos { at: pos.at - text::EXTENSION, source: pos.source } } else { pos };
        let placed = |error: Error| match &self.built.parser {
            Some(parser) => parser.placed(error),
            None => error,
        };
        let refused = |mut error: Error| {
            let side = if error.at.at >= text::EXTENSION { Side::Extension } else { Side::Parser };
            error.at = rebased(error.at);
            error.labels.iter_mut().for_each(|(pos, _)| *pos = rebased(*pos));
            Refused { side, error: placed(error) }
        };
        let Some(parser) = &self.built.parser else {
            return Err(refused(Error::new(Pos::default(), "a handle of a lexer and a grammar written apart is not extended")));
        };
        let more = text::extension(more).map_err(refused)?;
        let parser = parser.extended(&more).map_err(refused)?;
        let Split { tokens, grammar, spelling } = split(&parser).map_err(refused)?;
        Handle::of(Some(parser), &tokens, &grammar, &spelling, Some(self), self.backend.clone()).map_err(refused)
    }

    /// The handle of a lexer and a grammar written apart, as `lexer!`
    /// and `grammar!` take them.
    pub fn from_parts(tokens: &Tokens, grammar: &Grammar) -> Result<Handle, Error> {
        Handle::of(None, tokens, grammar, &[], None, Arc::new(Interp))
    }

    /// This handle with its lexer scanned and its tables walked as
    /// `backend` has them: the interpreter, or a back end that compiles
    /// them. Where the back end declines the handle does it by the
    /// interpreter, and [`Handle::declined`] says why. Nothing is built
    /// again but the scan and the walk, and a handle extended keeps its
    /// back end.
    pub fn with_backend(&self, backend: Arc<dyn Backend>) -> Handle {
        let ir = ParseIr::of(&self.built.lr).expect("a handle's tables have their IR");
        let (walk, no_walk) = walk_of(&self.built, &ir, &self.built.cols, &*backend);
        let (lexing, no_scan) = lexing_of(self.lexing.lexer(), &self.built.ignored, &*backend);
        Handle { built: self.built.clone(), lexing, walk, backend, declined: declined(no_walk, no_scan) }
    }

    /// Why the back end the handle was built with made no walk of its
    /// tables or no scan of its lexer, the handle doing it by the
    /// interpreter; `None` where it made both.
    pub fn declined(&self) -> Option<&Declined> {
        self.declined.as_ref()
    }

    /// `before` is a handle whose lexer is taken if it is this one.
    fn of(
        parser: Option<Parser>,
        tokens: &Tokens,
        grammar: &Grammar,
        spelling: &[(char, String)],
        before: Option<&Handle>,
        backend: Arc<dyn Backend>,
    ) -> Result<Handle, Error> {
        let (names, spelled, lexer) = match before {
            Some(before) if before.built.tokens == *tokens => (before.built.names.clone(), before.built.spelled.clone(), before.lexing.lexer()),
            _ => lexer_of(tokens, None)?,
        };
        // The grammar is held to what the macro holds it to: its names
        // first, at the name, and then its proof — one call, the
        // construction run once — under one budget, so that a grammar
        // from anyone is built or refused in bounded time.
        let lowered = grammar.lower()?;
        if let Some(unknown) = grammar.unknown(&names) {
            return Err(unknown);
        }
        // An exact terminal is tied to a token of the lexer by a
        // `terminal` alone: one no `terminal` declares no kind reads,
        // and the handle would refuse every input. Refused as the macro
        // refuses it where its bridge is strict, in the same words at
        // the character; a parser's own text declares each of its
        // terminals ([`split`]), so this is a grammar's written apart
        // from its lexer.
        if let Some((c, at)) = grammar.undeclared() {
            let token = spelled.iter().find(|(_, text)| text.len() == c.len_utf8() && text.starts_with(c)).map(|(token, _)| token.as_str());
            return Err(Error::new(at, crate::grammar::names_no_token(c, token)));
        }
        let proved = parso_core::re::bounded_by(GRAMMAR_WORK, || {
            lowered.prove(grammar, spelling, By::Tables("a handle parses by LR(1) tables only"))
        });
        let proven = match proved {
            Some(Ok(proven)) => proven,
            Some(Err(refused)) => return Err(refused.error),
            None => return Err(Error::new(lowered.pos, "building the grammar is past the limit of work")),
        };
        // The tables over the grammar's own names as the handle holds
        // them, `String`s, mapped from the proof's, which borrow — the
        // same rows in the same order as the macro's, which is the
        // proof that they are these. `By::Tables` refused every grammar
        // the tables do not serve: this is the one case the type cannot
        // rule out.
        let lr = proven
            .tables()
            .ok_or_else(|| Error::new(lowered.pos, "a handle parses by LR(1) tables only"))?
            .map_names(|p: &&str| p.to_string(), |p: &&str| p.to_string(), |n: &&str| n.to_string());
        let lr = lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
        Handle::assemble(Parts { parser, tokens, grammar, lowered: &lowered, names, spelled, lexer, lr }, backend)
    }

    /// A parser's handle of what `parser!` baked: its description as
    /// text, its lexer's `IR` where it is a lexer of text, and its tables
    /// as [`crate::baked`] wrote them. No table is built, and the
    /// grammar is not proved again, the macro having proved it; a lexer
    /// over bytes is checked again as its engine is built: what
    /// `handle()` of a `parser!` module is made by. No API.
    #[doc(hidden)]
    pub fn from_baked(dsl: &str, ir: Option<&LexIr>, tables: &str) -> Handle {
        let parser = text::parser(dsl).expect("a parser's own text reads back");
        let Split { tokens, grammar, .. } = split(&parser).expect("a parser's own text splits");
        let (names, spelled, lexer) = lexer_of(&tokens, ir).expect("a parser's own lexer builds");
        let lowered = grammar.lower().expect("a parser's own grammar lowers");
        let lr = Lr::from_parts(crate::baked::decode(tables));
        let parts = Parts { parser: Some(parser.clone()), tokens: &tokens, grammar: &grammar, lowered: &lowered, names, spelled, lexer, lr };
        Handle::assemble(parts, Arc::new(Interp)).expect("a parser's own tables walk")
    }

    /// This handle's tables as [`crate::baked`] writes them, which
    /// [`Handle::from_baked`] reads. No API.
    #[doc(hidden)]
    pub fn baked_tables(&self) -> String {
        crate::baked::encode(&self.built.lr.to_parts())
    }

    /// The handle of a grammar held to its checks, and its tables.
    fn assemble(parts: Parts<'_>, backend: Arc<dyn Backend>) -> Result<Handle, Error> {
        let Parts { parser, tokens, grammar, lowered, names, spelled, lexer, lr } = parts;
        let mut ignored = vec![false; names.len()];
        for name in &grammar.ignores {
            if let Some(kind) = names.iter().position(|token| *token == name.name) {
                ignored[kind] = true;
            }
        }
        let plan = lr.plan();
        // What each column's terminal is called by: the grammar's one
        // wording of a terminal, its `label` words where it says them.
        let said: Vec<String> = (0..plan.cols())
            .map(|col| grammar.said(&plan.term(Col(col as u32))))
            .collect();
        let cols: Vec<u32> = names
            .iter()
            .map(|name| {
                let term = match grammar.terminals.iter().find(|terminal| terminal.token.name == *name) {
                    Some(terminal) => ExpectedTerm::Term(Term::Exact(terminal.exact)),
                    None => ExpectedTerm::Term(Term::Payload(name.clone())),
                };
                (0..plan.cols()).find(|col| plan.term(Col(*col as u32)) == term).map_or(u32::MAX, |col| col as u32)
            })
            .collect();
        let mut rules = Vec::with_capacity(plan.rules());
        let mut fold_rules = Vec::with_capacity(plan.rules());
        let mut fold_syms = Vec::new();
        let mut fold_general = Vec::new();
        // The same rules as the lossless tree reads them: the node as
        // the lowering named it, a tier's own, which is the emitted
        // `rule_shape`'s; the augmented start is never reduced.
        let mut shapes = Vec::with_capacity(plan.rules());
        for rule in 0..plan.rules() {
            let rule = RuleId(rule as u16);
            let lhs = plan.rule_lhs(rule);
            // The augmented start is no nonterminal's, and is never reduced.
            let nt = if (lhs.0 as usize) < plan.nonterminals() { plan.node(lhs).as_str() } else { "" };
            let (of, made) = lowered.origin(nt);
            let (name, sugar) = match made {
                Made::Tier => (of.to_string(), false),
                Made::Rule => (nt.to_string(), false),
                _ => (nt.to_string(), true),
            };
            let level = !sugar || matches!(made, Made::Group(_));
            let (prod, syms) = (plan.rule_prod(rule), plan.rule_syms(rule));
            fold_rules.push(FoldRule::of(&syms, level, &mut fold_syms, &mut fold_general));
            rules.push(Rule { name, label: prod.cloned(), sugar });
            shapes.push(Shape { node: nt.to_string(), prod: prod.cloned(), syms });
        }
        let nt_kinds: Vec<NtKind> = (0..plan.nonterminals())
            .map(|a| {
                let (_, made) = lowered.origin(plan.node(Nt(a as u32)).as_str());
                if matches!(made, Made::Tier) { NtKind::Tier } else { NtKind::Rule }
            })
            .collect();
        let Some(ir) = ParseIr::of(&lr) else {
            return Err(Error::new(grammar.pos, "the grammar's tables are past what a walk's cells hold"));
        };
        let facts = lr.rule_facts(|name| parso_core::lr::said_rule(name));
        let words = grammar.token_labels.clone();
        let built = Arc::new(Built {
            parser,
            tokens: tokens.clone(),
            names,
            spelled,
            ignored,
            lr,
            facts,
            cols,
            said,
            words,
            rules,
            fold_rules,
            fold_syms,
            fold_general,
            shapes,
            nesting: grammar.nesting,
            nt_kinds,
            walk_ir: std::sync::OnceLock::new(),
        });
        let (walk, no_walk) = walk_of(&built, &ir, &built.cols, &*backend);
        let (lexing, no_scan) = lexing_of(lexer, &built.ignored, &*backend);
        Ok(Handle { built, lexing, walk, backend, declined: declined(no_walk, no_scan) })
    }

    /// The tokens' names, a kind's at its number.
    pub fn kinds(&self) -> &[String] {
        &self.built.names
    }

    /// A kind's column of the tables, `u32::MAX` for one no rule names
    /// or that is no kind.
    fn col(&self, kind: u32) -> u32 {
        self.built.cols.get(kind as usize).copied().unwrap_or(u32::MAX)
    }

    /// The tokens of `input` the grammar sees.
    pub fn lex(&self, input: &str) -> Result<Scan, SyntaxError> {
        let end = input.len();
        let (tokens, open) = match &self.lexing {
            Scanning::Text { scan: by, .. } => {
                // The kinds and the spans straight from the scan, what
                // `ignore` names left out as it is read.
                let mut scan = Scan { kinds: Vec::with_capacity(end / 3 + 1), spans: Vec::with_capacity(end / 3 + 1) };
                let seen = by.scan(input, &mut scan.kinds, &mut scan.spans);
                let (open, last_ignored) = seen.map_err(|e| e.into_syntax(end))?;
                // A comment may be the last thing there is, with nothing to end it.
                if open > 1 || (open == 1 && !last_ignored) {
                    return Err(ModedLexError::Unclosed { depth: open }.into_syntax(end));
                }
                return Ok(scan);
            }
            Scanning::Counted(engine) => (engine.lex(input.as_bytes()).map_err(|e| e.into_syntax(end))?, 0),
        };
        self.seen(&tokens, open, end)
    }

    /// [`Handle::lex`] of bytes; a lexer over text takes them as UTF-8.
    pub fn lex_bytes(&self, input: &[u8]) -> Result<Scan, SyntaxError> {
        match &self.lexing {
            Scanning::Counted(engine) => {
                let tokens = engine.lex(input).map_err(|e| e.into_syntax(input.len()))?;
                self.seen(&tokens, 0, input.len())
            }
            Scanning::Text { .. } => self.lex(utf8(input)?),
        }
    }

    /// The tree of `input`, or where it is refused, in bytes, and what
    /// could have stood there, by the grammar's `label`s.
    pub fn parse(&self, input: &str) -> Result<Tree<'_>, SyntaxError> {
        let scan = self.lex(input)?;
        self.tree(scan, input.len(), |from, to| input[from..to].found())
    }

    /// [`Handle::parse`] of bytes; a lexer over text takes them as UTF-8.
    pub fn parse_bytes(&self, input: &[u8]) -> Result<Tree<'_>, SyntaxError> {
        if let Scanning::Text { .. } = self.lexing {
            return self.parse(utf8(input)?);
        }
        let scan = self.lex_bytes(input)?;
        self.tree(scan, input.len(), |from, to| input[from..to].found())
    }

    /// The text of `tokens`, each its kind and its bytes, that lexes back
    /// to them: a mode's separator between the tokens lexed in it, the
    /// tokens of a raw mode abutting; a lexer over bytes prints them
    /// one after another, an end token being no bytes. `None` where a
    /// kind is not the lexer's, a text is not of its kind — an `if`
    /// read as an identifier — a mode is not one the tokens before it
    /// lead to, the modes are not all left at the end, or the text
    /// does not lex back to the tokens ([`LexIr::print`]'s rule, the
    /// first law). The other way round is not the identity: text lexed
    /// and printed has each run of whitespace made one separator.
    pub fn print(&self, tokens: &[(u32, &[u8])]) -> Option<Vec<u8>> {
        match &self.lexing {
            Scanning::Text { ir, .. } => {
                let spelled: Vec<(usize, &[u8])> = tokens.iter().map(|&(kind, text)| (kind as usize, text)).collect();
                ir.print(&spelled)
            }
            Scanning::Counted(engine) => {
                let out: Vec<u8> = tokens.iter().flat_map(|(_, text)| text.iter().copied()).collect();
                let back = engine.lex(&out).ok()?;
                let same = back.len() == tokens.len()
                    && back.iter().zip(tokens).all(|(token, &(kind, text))| token.kind == kind as usize && &out[token.start..token.start + token.len] == text);
                same.then_some(out)
            }
        }
    }

    /// The tree of `input` with every token in it, the ones no rule sees
    /// — comments — and the bytes between them as trivia, printing back
    /// to `input` byte for byte (the third law): a node a production as
    /// the grammar was lowered, `expr$lvl1` a tier's own node, read
    /// through [`Rules`]; a token the lexer's kind. Refused as
    /// [`Handle::parse`] refuses, in the same words; and, as an emitted
    /// `lossless`, built where a typed tree is past the grammar's
    /// `nesting`, its walks not recursing. A lexer over text takes the
    /// bytes as UTF-8.
    pub fn lossless<'i>(&self, input: &'i [u8]) -> Result<Lossless<'i, String, String, Rules>, SyntaxError> {
        // The lexer's whole scan, the ignored tokens among them, read
        // as the emitted `RECOVER` reads them: by the IR itself.
        let tokens = self.whole(input)?;
        let scan = self.kept(&tokens);
        let mut tape = Vec::new();
        if let Err(pos) = self.walk.walk(&scan.kinds, &mut tape) {
            return Err(self.refused(&scan, pos, input.len(), &|from, to| input[from..to].found()));
        }
        let ignored = &self.built.ignored;
        let (kinds, spans): (Vec<u32>, Vec<(u32, u32)>) = tokens.iter().map(|token| (token.kind as u32, (token.start as u32, (token.start + token.len) as u32))).unzip();
        let role = |_, kind: u32| if ignored[kind as usize] { Role::Trivia } else { Role::Token };
        Lossless::build(input, &kinds, &spans, role, &tape, Rules(self.built.clone())).map_err(|_| SyntaxError::custom("the lossless tree is not the parse's"))
    }

    /// Every token of `input`, the ones no rule sees among them, refused
    /// as [`Handle::lex`] refuses: by the lexer's IR, for a text, and by
    /// the engine for bytes.
    fn whole(&self, input: &[u8]) -> Result<Vec<Spanned>, SyntaxError> {
        match &self.lexing {
            Scanning::Text { ir, .. } => {
                let text = utf8(input)?;
                let mut tokens = Vec::with_capacity(text.len() / 8 + 1);
                let open = ir.lex_str(text, |kind, from, to| tokens.push(Spanned { kind, start: from, len: to - from })).map_err(|e| e.into_syntax(input.len()))?;
                self.closed(&tokens, open, input.len())?;
                Ok(tokens)
            }
            Scanning::Counted(engine) => engine.lex(input).map_err(|e| e.into_syntax(input.len())),
        }
    }

    /// The reductions of `kinds`, a lexer's kinds with the ignored ones
    /// taken out, as the emitted `parse_kinds` gives them.
    pub fn parse_kinds(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), parso_core::lr::ParseError<char, String>> {
        let from = tape.len();
        let walk = &self.walk;
        let pos = match walk.walk(kinds, tape) {
            Ok(()) => return Ok(()),
            Err(pos) => pos,
        };
        // Refused: what could have stood there is said from the stack
        // the walk has before it, the tokens before it walked again,
        // cold.
        tape.truncate(from);
        let stack = walk.stack(&kinds[..pos]).expect("the tokens before the one refused are taken");
        Err(ir_walk::refused(&self.built.lr, &stack, pos.checked_sub(1).map(|at| self.col(kinds[at])), pos))
    }

    /// `found` is a token's text as an error shows it, the token being
    /// at these bytes.
    fn tree(&self, scan: Scan, end: usize, found: impl Fn(usize, usize) -> parso_core::error::Found) -> Result<Tree<'_>, SyntaxError> {
        let at = |pos: usize| match scan.spans.get(pos) {
            Some(&(from, to)) => (from as usize, Some(Said(found(from as usize, to as usize)))),
            None => (end, None),
        };
        let mut tape = Vec::with_capacity(scan.kinds.len().saturating_mul(2).max(64));
        if let Err(pos) = self.walk.walk(&scan.kinds, &mut tape) {
            return Err(self.refused(&scan, pos, end, &found));
        }
        // The fold: a node a production, its children in `kids`; beside
        // each value where it starts (and how deep it is when `nesting`
        // is set).
        let mut nodes = Vec::with_capacity(tape.len());
        let mut kids = Vec::with_capacity(tape.len());
        let (fold_rules, fold_syms, fold_general) = (
            &self.built.fold_rules,
            &self.built.fold_syms,
            &self.built.fold_general,
        );
        let root = if let Some(limit) = self.built.nesting {
            let mut stack: Vec<(u32, u32, u32)> = Vec::with_capacity(64);
            for r in &tape {
                let fr = fold_rules[r.rule.0 as usize];
                let payload = fr.payload();
                let (cursor, deep, link) = match fr.tag() {
                    FOLD_EMPTY => (r.end, 0u32, LINK_EMPTY),
                    FOLD_EXACT_ONLY => (r.end - payload, 0u32, LINK_EMPTY),
                    FOLD_ONE_PAYLOAD => {
                        let p = r.end - 1;
                        (p, 0u32, link_one_tok(p, &mut kids))
                    }
                    FOLD_WRAP_PAYLOAD => {
                        let before = payload & 0xFF;
                        let after = (payload >> 8) & 0xFF;
                        let p = r.end - 1 - after;
                        (p - before, 0u32, link_one_tok(p, &mut kids))
                    }
                    FOLD_ONE_NT => {
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        (s0, d0, link_one_node(c0, &mut kids))
                    }
                    FOLD_WRAP_NT => {
                        let before = payload & 0xFF;
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, d0, link_one_node(c0, &mut kids))
                    }
                    FOLD_PAIR_NT => {
                        let before = payload & 0xFF;
                        let (c1, _, d1) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, d0.max(d1), link_pair(c0, c1, &mut kids))
                    }
                    FOLD_TRIPLE_NT => {
                        let before = payload & 0xFF;
                        let (c2, _, d2) = stack.pop().expect("the tape is of these rules");
                        let (c1, _, d1) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, d0.max(d1).max(d2), link_triple(c0, c1, c2, &mut kids))
                    }
                    FOLD_QUAD_NT => {
                        let before = payload & 0xFF;
                        let (c3, _, d3) = stack.pop().expect("the tape is of these rules");
                        let (c2, _, d2) = stack.pop().expect("the tape is of these rules");
                        let (c1, _, d1) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        (
                            s0 - before,
                            d0.max(d1).max(d2).max(d3),
                            link_quad(c0, c1, c2, c3, &mut kids),
                        )
                    }
                    FOLD_PAYLOAD_NT => {
                        let before = payload & 0xFF;
                        let gap = (payload >> 8) & 0xFF;
                        let (c_nt, s_nt, d_nt) = stack.pop().expect("the tape is of these rules");
                        let p = s_nt - 1 - gap;
                        (p - before, d_nt, link_pair(p | TOKEN, c_nt, &mut kids))
                    }
                    FOLD_NT_PAYLOAD => {
                        let before = payload & 0xFF;
                        let after = (payload >> 8) & 0xFF;
                        let (c_nt, s_nt, d_nt) = stack.pop().expect("the tape is of these rules");
                        let p = r.end - 1 - after;
                        (s_nt - before, d_nt, link_pair(c_nt, p | TOKEN, &mut kids))
                    }
                    FOLD_PAYLOAD_NT2 => {
                        let before = payload & 0xFF;
                        let gap = (payload >> 8) & 0xFF;
                        let (c1, _, d1) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0, d0) = stack.pop().expect("the tape is of these rules");
                        let p = s0 - 1 - gap;
                        (
                            p - before,
                            d0.max(d1),
                            link_triple(p | TOKEN, c0, c1, &mut kids),
                        )
                    }
                    _ => {
                        let (start, len) = fold_general[payload as usize];
                        let kstart = kids.len();
                        kids.push(0);
                        let (mut cursor, mut deep) = (r.end, 0u32);
                        let syms = &fold_syms[start as usize..start as usize + len as usize];
                        for sym in syms.iter().rev() {
                            match sym {
                                RuleSym::Exact => cursor -= 1,
                                RuleSym::Payload => {
                                    cursor -= 1;
                                    kids.push(cursor | TOKEN);
                                }
                                RuleSym::Nt => {
                                    let (child, s, d) = stack.pop().expect("the tape is of these rules");
                                    kids.push(child);
                                    cursor = s;
                                    deep = deep.max(d);
                                }
                            }
                        }
                        let count = kids.len() - (kstart + 1);
                        let link = match count {
                            0 => {
                                kids.pop();
                                LINK_EMPTY
                            }
                            1 => {
                                let c = kids.pop().expect("pushed 1");
                                kids.pop();
                                if c & TOKEN != 0 {
                                    link_one_tok(c & !TOKEN, &mut kids)
                                } else {
                                    link_one_node(c, &mut kids)
                                }
                            }
                            2 => {
                                let c0 = kids.pop().expect("left child");
                                let c1 = kids.pop().expect("right child");
                                assert!((kstart as u32) < LINK_PAYLOAD, "kids overflow");
                                kids[kstart] = c0;
                                kids.push(c1);
                                LINK_TAG_PAIR | (kstart as u32)
                            }
                            _ => {
                                assert!((kstart as u32) < LINK_PAYLOAD, "kids overflow");
                                kids[kstart] = count as u32;
                                kids[kstart + 1..].reverse();
                                LINK_TAG_MANY | (kstart as u32)
                            }
                        };
                        (cursor, deep, link)
                    }
                };
                let deep = deep + fr.level();
                if deep > limit {
                    let (offset, _) = at((r.end as usize).saturating_sub(1));
                    return Err(SyntaxError::limit(offset, "nesting", limit as usize));
                }
                stack.push((nodes.len() as u32, cursor, deep));
                nodes.push(Node { from: cursor, link });
            }
            stack.pop().expect("a parse reduces at least once").0
        } else {
            let mut stack: Vec<(u32, u32)> = Vec::with_capacity(64);
            for r in &tape {
                let fr = fold_rules[r.rule.0 as usize];
                let payload = fr.payload();
                let (cursor, link) = match fr.tag() {
                    FOLD_EMPTY => (r.end, LINK_EMPTY),
                    FOLD_EXACT_ONLY => (r.end - payload, LINK_EMPTY),
                    FOLD_ONE_PAYLOAD => {
                        let p = r.end - 1;
                        (p, link_one_tok(p, &mut kids))
                    }
                    FOLD_WRAP_PAYLOAD => {
                        let before = payload & 0xFF;
                        let after = (payload >> 8) & 0xFF;
                        let p = r.end - 1 - after;
                        (p - before, link_one_tok(p, &mut kids))
                    }
                    FOLD_ONE_NT => {
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        (s0, link_one_node(c0, &mut kids))
                    }
                    FOLD_WRAP_NT => {
                        let before = payload & 0xFF;
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, link_one_node(c0, &mut kids))
                    }
                    FOLD_PAIR_NT => {
                        let before = payload & 0xFF;
                        let (c1, _) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, link_pair(c0, c1, &mut kids))
                    }
                    FOLD_TRIPLE_NT => {
                        let before = payload & 0xFF;
                        let (c2, _) = stack.pop().expect("the tape is of these rules");
                        let (c1, _) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, link_triple(c0, c1, c2, &mut kids))
                    }
                    FOLD_QUAD_NT => {
                        let before = payload & 0xFF;
                        let (c3, _) = stack.pop().expect("the tape is of these rules");
                        let (c2, _) = stack.pop().expect("the tape is of these rules");
                        let (c1, _) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        (s0 - before, link_quad(c0, c1, c2, c3, &mut kids))
                    }
                    FOLD_PAYLOAD_NT => {
                        let before = payload & 0xFF;
                        let gap = (payload >> 8) & 0xFF;
                        let (c_nt, s_nt) = stack.pop().expect("the tape is of these rules");
                        let p = s_nt - 1 - gap;
                        (p - before, link_pair(p | TOKEN, c_nt, &mut kids))
                    }
                    FOLD_NT_PAYLOAD => {
                        let before = payload & 0xFF;
                        let after = (payload >> 8) & 0xFF;
                        let (c_nt, s_nt) = stack.pop().expect("the tape is of these rules");
                        let p = r.end - 1 - after;
                        (s_nt - before, link_pair(c_nt, p | TOKEN, &mut kids))
                    }
                    FOLD_PAYLOAD_NT2 => {
                        let before = payload & 0xFF;
                        let gap = (payload >> 8) & 0xFF;
                        let (c1, _) = stack.pop().expect("the tape is of these rules");
                        let (c0, s0) = stack.pop().expect("the tape is of these rules");
                        let p = s0 - 1 - gap;
                        (p - before, link_triple(p | TOKEN, c0, c1, &mut kids))
                    }
                    _ => {
                        let (start, len) = fold_general[payload as usize];
                        let kstart = kids.len();
                        kids.push(0);
                        let mut cursor = r.end;
                        let syms = &fold_syms[start as usize..start as usize + len as usize];
                        for sym in syms.iter().rev() {
                            match sym {
                                RuleSym::Exact => cursor -= 1,
                                RuleSym::Payload => {
                                    cursor -= 1;
                                    kids.push(cursor | TOKEN);
                                }
                                RuleSym::Nt => {
                                    let (child, s) = stack.pop().expect("the tape is of these rules");
                                    kids.push(child);
                                    cursor = s;
                                }
                            }
                        }
                        let count = kids.len() - (kstart + 1);
                        let link = match count {
                            0 => {
                                kids.pop();
                                LINK_EMPTY
                            }
                            1 => {
                                let c = kids.pop().expect("pushed 1");
                                kids.pop();
                                if c & TOKEN != 0 {
                                    link_one_tok(c & !TOKEN, &mut kids)
                                } else {
                                    link_one_node(c, &mut kids)
                                }
                            }
                            2 => {
                                let c0 = kids.pop().expect("left child");
                                let c1 = kids.pop().expect("right child");
                                assert!((kstart as u32) < LINK_PAYLOAD, "kids overflow");
                                kids[kstart] = c0;
                                kids.push(c1);
                                LINK_TAG_PAIR | (kstart as u32)
                            }
                            _ => {
                                assert!((kstart as u32) < LINK_PAYLOAD, "kids overflow");
                                kids[kstart] = count as u32;
                                kids[kstart + 1..].reverse();
                                LINK_TAG_MANY | (kstart as u32)
                            }
                        };
                        (cursor, link)
                    }
                };
                stack.push((nodes.len() as u32, cursor));
                nodes.push(Node { from: cursor, link });
            }
            stack.pop().expect("a parse reduces at least once").0
        };
        Ok(Tree { handle: self, scan, end: end as u32, tape, nodes, kids, root })
    }

    /// What the walk's refusal at `pos` of the tokens the rules see is
    /// as an error: what could have stood there, by the grammar's
    /// `label`s, the rules that could and those in progress — the tokens
    /// before it walked again once, on this cold path only.
    fn refused(&self, scan: &Scan, pos: usize, end: usize, found: &dyn Fn(usize, usize) -> parso_core::error::Found) -> SyntaxError {
        let plan = self.built.lr.plan();
        let before: Vec<u32> = scan.kinds[..pos].iter().map(|kind| self.col(*kind)).collect();
        let (first, rank) = &self.built.facts;
        let (pos, Explained { expected, rules, frames }) = match parso_core::lr::Walk::explain(&self.built.lr, plan.cols(), pos, |i: usize| before[i] as usize, first, rank) {
            Some(explained) => (pos, explained),
            // Tables that are no grammar's: they say it in their way.
            None => {
                let mut tape = Vec::new();
                let e = self.parse_kinds(&scan.kinds, &mut tape).expect_err("refused by the walk");
                let col_of = |t: &ExpectedTerm<char, String>| (0..self.built.said.len()).find(|&c| plan.term(Col(c as u32)) == *t).expect("a column of the tables");
                (e.pos, Explained { expected: e.expected.iter().map(col_of).collect(), ..Explained::default() })
            }
        };
        let (offset, found) = match scan.spans.get(pos) {
            Some(&(from, to)) => (from as usize, Some(Said(found(from as usize, to as usize)))),
            None => (end, None),
        };
        let start = |pos: usize| scan.spans.get(pos).map_or(end, |&(from, _)| from as usize);
        parso_core::syntax::refusal(&Explained { expected, rules, frames }, self, start, offset, found.as_ref())
    }

    /// A comment may be the last thing there is, with nothing to end it:
    /// `open` is how many modes the input ends inside, refused unless
    /// the last token is one no rule sees.
    fn closed(&self, tokens: &[Spanned], open: usize, end: usize) -> Result<(), SyntaxError> {
        let last_ignored = tokens.last().is_some_and(|token| self.built.ignored[token.kind]);
        if open > 1 || (open == 1 && !last_ignored) {
            return Err(ModedLexError::Unclosed { depth: open }.into_syntax(end));
        }
        Ok(())
    }

    /// What the grammar sees of what was lexed: `open` is how many
    /// modes the input ends inside.
    fn seen(&self, tokens: &[Spanned], open: usize, end: usize) -> Result<Scan, SyntaxError> {
        self.closed(tokens, open, end)?;
        Ok(self.kept(tokens))
    }

    /// The tokens no rule ignores, as the grammar sees them.
    fn kept(&self, tokens: &[Spanned]) -> Scan {
        let ignored = &self.built.ignored;
        let mut scan = Scan::default();
        for token in tokens.iter().filter(|token| !ignored[token.kind]) {
            scan.kinds.push(token.kind as u32);
            scan.spans.push((token.start as u32, (token.start + token.len) as u32));
        }
        scan
    }
}

const TOKEN: u32 = 1 << 31;

struct Node {
    /// Its first token index (`to` is `tape[node].end`, `rule` is `tape[node].rule`).
    from: u32,
    /// Inline child encoding: `LINK_EMPTY` (0), tag `0b00` (1 node), `0b01` (1 token),
    /// `0b10` (2 children at `kids[idx..idx+2]`), `0b11` (`len = kids[idx]`, children follow).
    link: u32,
}

/// A node of a [`Tree`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub u32);

/// A token of a [`Tree`], by its place in the tokens the grammar saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TokenId(pub u32);

/// A child of a node of a [`Tree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Child {
    Node(NodeId),
    Token(TokenId),
}

/// What a walk of a [`Tree`] meets, in the order of the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Enter(NodeId),
    Token(TokenId),
    Leave(NodeId),
}

/// A parse: the tokens the grammar saw and the productions over them.
///
/// A node is a production of a rule, and is known by the rule's name
/// and the production's label. A tier's productions are its rule's.
/// What `x?`, `x*`, `x+`, a group and `sep` hold are children of the
/// production they are written in, in order, with no node between. A
/// child is a node or a token that has a name; text a rule says,
/// `"+"`, is no child, and is in the node's span.
pub struct Tree<'h> {
    handle: &'h Handle,
    scan: Scan,
    end: u32,
    tape: Vec<Reduction>,
    nodes: Vec<Node>,
    kids: Vec<u32>,
    root: u32,
}

impl Tree<'_> {
    /// The node of the start rule.
    pub fn root(&self) -> NodeId {
        NodeId(self.root)
    }

    fn of(&self, NodeId(node): NodeId) -> &Rule {
        &self.handle.built.rules[self.tape[node as usize].rule.0 as usize]
    }

    /// The rule `node` is a production of.
    pub fn rule(&self, node: NodeId) -> &str {
        &self.of(node).name
    }

    /// The label of `node`'s production.
    pub fn label(&self, node: NodeId) -> &str {
        self.of(node).label.as_deref().unwrap_or("")
    }

    fn raw_push(&self, node: u32, todo: &mut Vec<u32>) {
        let link = self.nodes[node as usize].link;
        if link == LINK_EMPTY {
            return;
        }
        match link & LINK_TAG {
            LINK_TAG_NODE => todo.push(link),
            LINK_TAG_TOK => todo.push((link & LINK_PAYLOAD) | TOKEN),
            LINK_TAG_PAIR => {
                let idx = (link & LINK_PAYLOAD) as usize;
                todo.push(self.kids[idx + 1]);
                todo.push(self.kids[idx]);
            }
            _ => {
                let idx = (link & LINK_PAYLOAD) as usize;
                let len = self.kids[idx] as usize;
                todo.extend(self.kids[idx + 1..idx + 1 + len].iter().rev().copied());
            }
        }
    }

    /// The children of `node`, left to right.
    pub fn children(&self, NodeId(node): NodeId) -> Vec<Child> {
        let mut out = Vec::new();
        let mut todo = Vec::new();
        self.raw_push(node, &mut todo);
        while let Some(child) = todo.pop() {
            match child {
                token if token & TOKEN != 0 => out.push(Child::Token(TokenId(token & !TOKEN))),
                inner if self.of(NodeId(inner)).sugar => self.raw_push(inner, &mut todo),
                inner => out.push(Child::Node(NodeId(inner))),
            }
        }
        out
    }

    /// The bytes of `node`, from its first token to the end of its last.
    pub fn span(&self, NodeId(node): NodeId) -> (u32, u32) {
        let from = self.nodes[node as usize].from;
        let to = self.tape[node as usize].end;
        match from == to {
            // A production of nothing is where the next token starts.
            true => {
                let at = self.scan.spans.get(from as usize).map_or(self.end, |span| span.0);
                (at, at)
            }
            false => (self.scan.spans[from as usize].0, self.scan.spans[to as usize - 1].1),
        }
    }

    /// The name of a token's kind.
    pub fn kind(&self, TokenId(token): TokenId) -> &str {
        &self.handle.built.names[self.scan.kinds[token as usize] as usize]
    }

    /// The bytes of a token.
    pub fn token_span(&self, TokenId(token): TokenId) -> (u32, u32) {
        self.scan.spans[token as usize]
    }

    /// The tokens the grammar saw.
    pub fn tokens(&self) -> &Scan {
        &self.scan
    }

    /// The reductions, as the emitted `parse_kinds` writes them.
    pub fn tape(&self) -> &[Reduction] {
        &self.tape
    }

    /// The tree walked from its root: a node entered, its children, the
    /// node left.
    pub fn events(&self) -> Vec<Event> {
        let mut out = Vec::new();
        let mut todo = vec![Event::Enter(self.root())];
        while let Some(event) = todo.pop() {
            out.push(event);
            if let Event::Enter(node) = event {
                todo.push(Event::Leave(node));
                todo.extend(self.children(node).into_iter().rev().map(|child| match child {
                    Child::Token(token) => Event::Token(token),
                    Child::Node(inner) => Event::Enter(inner),
                }));
            }
        }
        out
    }

    /// The tree as S-expressions, `input` the bytes it was parsed of: a
    /// node `(rule:label …)`, or `(rule …)` where its production has no
    /// label, a token `(Kind "text")`, its text as a Rust string or, of
    /// bytes that are no UTF-8, `0x…`. A node of tokens alone is one
    /// line, and a node with nodes in it has each child on a line of its
    /// own, two spaces in. With `spans` each says its bytes, `@from..to`,
    /// after its name. Stable, for a snapshot.
    pub fn sexpr(&self, input: &[u8], spans: bool) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let events = self.events();
        // Of each node open, whether its children are all tokens: no
        // event before its leaving enters a node.
        let mut open: Vec<bool> = Vec::new();
        let line = |out: &mut String, depth: usize| {
            if !out.is_empty() {
                out.push('\n');
            }
            out.extend(std::iter::repeat_n("  ", depth));
        };
        for (at, &event) in events.iter().enumerate() {
            match event {
                Event::Enter(node) => {
                    line(&mut out, open.len());
                    out.push('(');
                    out.push_str(self.rule(node));
                    if !self.label(node).is_empty() {
                        write!(out, ":{}", self.label(node)).unwrap();
                    }
                    if spans {
                        let (from, to) = self.span(node);
                        write!(out, " @{from}..{to}").unwrap();
                    }
                    open.push(events[at + 1..].iter().take_while(|e| **e != Event::Leave(node)).all(|e| matches!(e, Event::Token(_))));
                }
                Event::Token(token) => {
                    match open.last() {
                        Some(true) => out.push(' '),
                        _ => line(&mut out, open.len()),
                    }
                    let (from, to) = self.token_span(token);
                    write!(out, "({}", self.kind(token)).unwrap();
                    if spans {
                        write!(out, " @{from}..{to}").unwrap();
                    }
                    let bytes = input.get(from as usize..to as usize).unwrap_or_default();
                    match std::str::from_utf8(bytes) {
                        Ok(text) => write!(out, " {text:?})").unwrap(),
                        Err(_) => {
                            out.push_str(" 0x");
                            for byte in bytes {
                                write!(out, "{byte:02x}").unwrap();
                            }
                            out.push(')');
                        }
                    }
                }
                Event::Leave(_) => {
                    open.pop();
                    out.push(')');
                }
            }
        }
        out.push('\n');
        out
    }
}

/// The tree without its input: each node its rule, its label after a
/// colon, its bytes and its children; each token its kind and its
/// bytes. `{:#?}` puts each on a line of its own.
impl std::fmt::Debug for Tree<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        At(self, Child::Node(self.root())).fmt(f)
    }
}

/// A child of a tree, as `Tree`'s `Debug` writes it.
struct At<'t, 'h>(&'t Tree<'h>, Child);

impl std::fmt::Debug for At<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let At(tree, child) = *self;
        match child {
            Child::Token(token) => {
                let (from, to) = tree.token_span(token);
                write!(f, "{} @{from}..{to}", tree.kind(token))
            }
            Child::Node(node) => {
                let (from, to) = tree.span(node);
                match tree.label(node) {
                    "" => write!(f, "{} @{from}..{to} ", tree.rule(node))?,
                    label => write!(f, "{}:{label} @{from}..{to} ", tree.rule(node))?,
                }
                f.debug_list().entries(tree.children(node).into_iter().map(|child| At(tree, child))).finish()
            }
        }
    }
}

/// A handle's grammar as its refusals say it.
impl parso_core::syntax::Names for Handle {
    fn node(&self, nt: usize) -> Cow<'static, str> {
        self.built.lr.plan().node(Nt(nt as u32)).clone().into()
    }
    fn label(&self, rule: usize) -> Option<Cow<'static, str>> {
        self.built.lr.plan().rule_prod(RuleId(rule as u16)).cloned().map(Into::into)
    }
    fn start(&self) -> Cow<'static, str> {
        let plan = self.built.lr.plan();
        plan.node(plan.start()).clone().into()
    }
    fn term(&self, col: usize) -> String {
        self.built.said[col].clone()
    }
    fn words(&self, rule: &str) -> Option<Cow<'static, str>> {
        self.built.words.iter().find(|(name, _)| name == rule).map(|(_, text)| text.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The interpreter's walk of a handle, and its refusals, held to the
    /// tables walked a token at a time: every run of kinds up to five
    /// long, kinds past the grammar's among them, and a long input with
    /// each token dropped, doubled or made a stranger. A compiled walk is
    /// held to the interpreter's (parso-jit-cranelift's tests).
    #[test]
    fn the_walk_is_the_tables() {
        let calc = r#"calc {
            ws = [' ']; Num = ['0'..='9']+; Id = ['a'..='z']+; start expr;
            rule expr {
                left { expr "+" expr = "add" }
                left { expr "*" expr = "mul" }
                Num = "num", Id = "id", "(" expr ")" = "paren", "[" list "]" = "list",
            }
            rule list { = "none", expr = "one", list "," expr = "more" }
        }"#;
        let handle = Handle::build(&text::parser(calc).unwrap()).unwrap();
        let same = |kinds: &[u32]| {
            let (mut walked, mut stepped) = (vec![Reduction { rule: RuleId(7), end: 7 }], vec![Reduction { rule: RuleId(7), end: 7 }]);
            let by_walk = handle.parse_kinds(kinds, &mut walked).map(|()| walked);
            let cols: Vec<u32> = kinds.iter().map(|kind| handle.col(*kind)).collect();
            assert_eq!(by_walk, handle.built.lr.parse_cols(&cols, &mut stepped).map(|()| stepped), "{kinds:?}");
            by_walk.is_ok()
        };
        let kinds = handle.kinds().len() as u32;
        let alphabet: Vec<u32> = (0..kinds).chain([kinds, kinds + 3]).collect();
        let mut taken = 0;
        for len in 0..=5 {
            for mut code in 0..alphabet.len().pow(len) {
                let input: Vec<u32> = (0..len)
                    .map(|_| {
                        let kind = alphabet[code % alphabet.len()];
                        code /= alphabet.len();
                        kind
                    })
                    .collect();
                taken += usize::from(same(&input));
            }
        }
        assert!(taken > 100, "{taken}");
        let input = format!("[{}]", (0..30).map(|i| format!("{}a + {i} * (b{})", "(".repeat(i % 7), ")".repeat(i % 7))).collect::<Vec<_>>().join(", "));
        let kinds = handle.lex(&input).unwrap().kinds;
        assert!(same(&kinds));
        for at in 0..kinds.len() {
            same(&[&kinds[..at], &kinds[at + 1..]].concat());
            same(&[&kinds[..=at], &kinds[at..]].concat());
            same(&[&kinds[..at], &[kinds.len() as u32 + 1], &kinds[at + 1..]].concat());
        }
    }
}
