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

use parso_core::counted::CountedEngine;
use parso_core::ir::{CompiledScan, LexIr, NoIr};
use parso_core::ir_walk::{self, Backend, CompiledWalk, Interp, ParseIr};
use parso_core::lex::Spanned;
use parso_core::lr::{ExpectedTerm, Explained, Lr};
use parso_core::modes::ModedLexError;
// The input's error, beside the crate's own of a grammar.
use parso_core::error::Error as SyntaxError;
use parso_core::syntax::{Found, Lexing};
use parso_core::tape::{Child, Reduction, RuleSym};

use crate::grammar::{Grammar, Made, NEXT_TIER, Row};
use crate::parser::{Parser, Split, Tokens, split};
use crate::{Error, Pos, text};
use std::sync::Arc;

enum Scanner {
    /// A lexer of text, by its IR.
    Ir(LexIr),
    Counted(CountedEngine),
}

/// The tokens of an input: the kind of each, and where it starts and ends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub kinds: Vec<u32>,
    /// `(start, end)` in bytes.
    pub spans: Vec<(u32, u32)>,
}

#[derive(Clone)]
pub struct Handle {
    /// The description, where the handle is of one parser.
    parser: Option<Parser>,
    /// Its lexer, as the scanner was built of it.
    tokens: Tokens,
    names: Vec<String>,
    scanner: Arc<Scanner>,
    ignored: Vec<bool>,
    lr: Arc<Lr<char, String, String, String>>,
    /// Of each nonterminal what it begins with and its rank, as an
    /// error says rules ([`Lr::rule_facts`]).
    facts: Arc<(Vec<Vec<u16>>, Vec<u16>)>,
    /// The walk of the tables, by the back end the handle was built
    /// with or the interpreter where that declined.
    walk: Arc<dyn CompiledWalk>,
    /// The scan of a lexer of text, by the back end or the interpreter
    /// where that declined.
    scan: Option<Arc<dyn CompiledScan>>,
    backend: Arc<dyn Backend>,
    declined: Option<String>,
    /// A kind's column of the tables, `u32::MAX` for a token no rule names.
    cols: Vec<u32>,
    /// A column as an error says it, by the grammar's `label`s.
    said: Vec<String>,
    /// The grammar's `label`s of names, a rule's the words an error says
    /// it in.
    words: Arc<Vec<(String, String)>>,
    rules: Arc<Vec<Rule>>,
    nesting: Option<u32>,
}

/// What an extension of a handle is refused for, and whether it is said
/// of the extension's text, `at` a byte of it, or of the parser's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub in_extension: bool,
    pub at: Pos,
    pub message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.in_extension {
            true => write!(f, "the extension is refused: {}", self.message),
            false => write!(f, "the parser extended is refused: {}", self.message),
        }
    }
}

impl std::error::Error for Refused {}

/// A production as the tables number it.
struct Rule {
    /// The rule it is written in: a tier's is its rule's.
    name: String,
    label: Option<String>,
    syms: Vec<RuleSym>,
    /// Whether it is of `x?`, `x*`, `x+`, a group or `sep`, which is no
    /// node of its own.
    sugar: bool,
    /// Whether it is a level of the tree: a rule's production or a
    /// group's, a list or an option being in its holder's.
    level: bool,
}

/// A token, already as an error shows it.
struct Said(parso_core::error::Found);

impl Found for Said {
    fn found(&self) -> parso_core::error::Found {
        self.0.clone()
    }
}

/// The tokens' names, a kind's at its number, and the scanner of a
/// lexer: of text by `ir` where that is given, else by its IR built here.
fn scanner_of(tokens: &Tokens, ir: Option<&LexIr>) -> Result<(Vec<String>, Arc<Scanner>), Error> {
    let over_cap = |pos| Error::new(pos, "the lexer's automata are over their cap of states");
    match tokens {
        Tokens::Text(lexer) => {
            let lowered = lexer.lower()?;
            let names = lowered.modes.iter().flat_map(|mode| &mode.tokens).map(|token| token.name.clone()).collect();
            let scanner = match ir {
                Some(ir) => Scanner::Ir(ir.clone()),
                None => match lowered.ir()? {
                    Ok(ir) => Scanner::Ir(ir),
                    Err(NoIr::States) => return Err(over_cap(lexer.pos)),
                },
            };
            Ok((names, Arc::new(scanner)))
        }
        Tokens::Bytes(lexer) => {
            let lowered = lexer.lower()?;
            let mut names: Vec<String> = lowered.tokens.iter().map(|token| token.name.clone()).collect();
            names.extend(lowered.end.iter().map(|(name, _)| name.clone()));
            let engine = lowered.checked()?.compile().ok_or_else(|| over_cap(lexer.pos))?;
            Ok((names, Arc::new(Scanner::Counted(engine))))
        }
    }
}

/// The back end's walk of the tables, or the interpreter's and why
/// where it declines.
fn walk_of(ir: &ParseIr, cols: &[u32], backend: &dyn Backend) -> (Arc<dyn CompiledWalk>, Option<String>) {
    match backend.walk(ir, cols) {
        Ok(walk) => (walk, None),
        Err(why) => (Interp.walk(ir, cols).expect("the interpreter walks every IR"), Some(why.0)),
    }
}

/// The back end's scan of a lexer of text, or the interpreter's and why
/// where it declines; none of a lexer over bytes that counts.
fn scan_of(scanner: &Scanner, ignored: &[bool], backend: &dyn Backend) -> (Option<Arc<dyn CompiledScan>>, Option<String>) {
    let Scanner::Ir(ir) = scanner else { return (None, None) };
    match backend.scan(ir, ignored) {
        Ok(scan) => (Some(scan), None),
        Err(why) => (Interp.scan(ir, ignored).ok(), Some(why.0)),
    }
}

impl Handle {
    /// A parser's handle. Refused for what `parser!` refuses the
    /// description for, in the same words.
    pub fn build(parser: &Parser) -> Result<Handle, Error> {
        Handle::build_with(parser, Arc::new(Interp))
    }

    /// [`Handle::build`], the tables walked as `backend` has them: the
    /// interpreter, or a back end that compiles them. Where the back
    /// end declines the handle walks by the interpreter, and
    /// [`Handle::declined`] says why. A handle extended keeps its back
    /// end.
    pub fn build_with(parser: &Parser, backend: Arc<dyn Backend>) -> Result<Handle, Error> {
        let Split { tokens, grammar, spelling } = split(parser)?;
        let mut handle = Handle::of(&tokens, &grammar, &spelling, None, backend)?;
        handle.parser = Some(parser.clone());
        Ok(handle)
    }

    /// The handle of this parser with the statements of `more` added,
    /// [`text::extension`]'s: tokens, modes, rules, productions of a
    /// rule there is and of a tier said by its name. This handle is as
    /// it was. Where no token is added the lexer is this one's, and
    /// only the grammar is built.
    pub fn extend(&self, more: &str) -> Result<Handle, Refused> {
        let refused = |e: Error| match e.at.0 >= text::EXTENSION {
            true => Refused { in_extension: true, at: Pos(e.at.0 - text::EXTENSION), message: e.to_string() },
            false => Refused { in_extension: false, at: e.at, message: e.to_string() },
        };
        let Some(parser) = &self.parser else {
            return Err(Refused {
                in_extension: false,
                at: Pos(0),
                message: "a handle of a lexer and a grammar written apart is not extended".to_string(),
            });
        };
        let more = text::extension(more).map_err(refused)?;
        let parser = parser.extended(&more).map_err(refused)?;
        let Split { tokens, grammar, spelling } = split(&parser).map_err(refused)?;
        let mut handle = Handle::of(&tokens, &grammar, &spelling, Some(self), self.backend.clone()).map_err(refused)?;
        handle.parser = Some(parser);
        Ok(handle)
    }

    /// The handle of a lexer and a grammar written apart, as `lexer!`
    /// and `grammar!` take them.
    pub fn from_parts(tokens: &Tokens, grammar: &Grammar) -> Result<Handle, Error> {
        Handle::of(tokens, grammar, &[], None, Arc::new(Interp))
    }

    /// [`Handle::from_parts`] with a back end, as [`Handle::build_with`].
    pub fn from_parts_with(tokens: &Tokens, grammar: &Grammar, backend: Arc<dyn Backend>) -> Result<Handle, Error> {
        Handle::of(tokens, grammar, &[], None, backend)
    }

    /// This handle with its tables walked as `backend` has them:
    /// nothing is built again but the walk.
    pub fn with_backend(&self, backend: Arc<dyn Backend>) -> Handle {
        let ir = ParseIr::of(&self.lr).expect("a handle's tables have their IR");
        let (walk, declined) = walk_of(&ir, &self.cols, &*backend);
        let (scan, no_scan) = scan_of(&self.scanner, &self.ignored, &*backend);
        Handle { walk, scan, declined: declined.or(no_scan), backend, ..self.clone() }
    }

    /// Why the back end the handle was built with made no walk of its
    /// tables, the handle walking by the interpreter; `None` where it
    /// made one.
    pub fn declined(&self) -> Option<&str> {
        self.declined.as_deref()
    }

    /// `before` is a handle whose lexer is taken if it is this one.
    fn of(tokens: &Tokens, grammar: &Grammar, spelling: &[(char, String)], before: Option<&Handle>, backend: Arc<dyn Backend>) -> Result<Handle, Error> {
        let (names, scanner): (Vec<String>, Arc<Scanner>) = match tokens {
            _ if before.is_some_and(|before| before.tokens == *tokens) => {
                let before = before.expect("just seen");
                (before.names.clone(), before.scanner.clone())
            }
            _ => scanner_of(tokens, None)?,
        };
        // The grammar is held to what the macro holds it to: its names
        // first, at the name, and then its proof.
        let lowered = grammar.lower()?;
        if let Some(unknown) = grammar.unknown(&names) {
            return Err(unknown);
        }
        let built = lowered.built()?;
        // The tables, of the same rows in the same order as the macro's,
        // built once: the proof is that they are.
        let rows: Vec<Row> = lowered.rows.clone();
        let owned = parso_core::cfg::Grammar::from_prods(rows).expect("built once already");
        let lr = Lr::try_compile(&owned, &lowered.start);
        if let Some(refusal) = lowered.refusal(&built, &built.certify_given(&lowered.start.as_str(), lr.is_some()), spelling) {
            return Err(refusal);
        }
        let Some(lr) = lr else {
            return Err(Error::new(grammar.pos, "the grammar is not LR(1), and a handle parses by LR(1) tables"));
        };
        let lr = lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
        Handle::assemble(tokens, grammar, &lowered, names, scanner, lr, backend)
    }

    /// A parser's handle of what `parser!` baked: its description as
    /// text, its lexer's `IR` where it is a lexer of text, and its tables
    /// as [`crate::baked`] wrote them. Nothing is proved again, the macro
    /// having proved it, and no table is built: what `handle()` of a
    /// `parser!` module is made by. No API.
    #[doc(hidden)]
    pub fn from_baked(dsl: &str, ir: Option<&LexIr>, tables: &str) -> Handle {
        let parser = text::parser(dsl).expect("a parser's own text reads back");
        let Split { tokens, grammar, .. } = split(&parser).expect("a parser's own text splits");
        let (names, scanner) = scanner_of(&tokens, ir).expect("a parser's own lexer builds");
        let lowered = grammar.lower().expect("a parser's own grammar lowers");
        let lr = Lr::from_parts(crate::baked::decode(tables));
        let mut handle =
            Handle::assemble(&tokens, &grammar, &lowered, names, scanner, lr, Arc::new(Interp)).expect("a parser's own tables walk");
        handle.parser = Some(parser);
        handle
    }

    /// This handle's tables as [`crate::baked`] writes them, which
    /// [`Handle::from_baked`] reads. No API.
    #[doc(hidden)]
    pub fn baked_tables(&self) -> String {
        crate::baked::encode(&self.lr.to_parts())
    }

    /// The handle of a grammar held to its checks, and its tables.
    #[allow(clippy::too_many_arguments)]
    fn assemble(
        tokens: &Tokens,
        grammar: &Grammar,
        lowered: &crate::grammar::Lowered,
        names: Vec<String>,
        scanner: Arc<Scanner>,
        lr: Lr<char, String, String, String>,
        backend: Arc<dyn Backend>,
    ) -> Result<Handle, Error> {
        let mut ignored = vec![false; names.len()];
        for name in &grammar.ignores {
            if let Some(kind) = names.iter().position(|token| *token == name.name) {
                ignored[kind] = true;
            }
        }
        let plan = lr.plan();
        let said: Vec<String> = (0..plan.cols())
            .map(|col| match plan.term(col) {
                ExpectedTerm::Exact(c) => grammar.labels.iter().find(|(exact, _)| *exact == c).map_or_else(|| format!("'{c}'"), |(_, text)| text.clone()),
                ExpectedTerm::Payload(p) => grammar.token_labels.iter().find(|(token, _)| *token == p).map_or(p, |(_, text)| text.clone()),
                ExpectedTerm::Eof => "end of input".to_string(),
            })
            .collect();
        let cols: Vec<u32> = names
            .iter()
            .map(|name| {
                let term = match grammar.terminals.iter().find(|terminal| terminal.token.name == *name) {
                    Some(terminal) => ExpectedTerm::Exact(terminal.exact),
                    None => ExpectedTerm::Payload(name.clone()),
                };
                (0..plan.cols()).find(|col| plan.term(*col) == term).map_or(u32::MAX, |col| col as u32)
            })
            .collect();
        let rules = (0..plan.rules())
            .map(|rule| {
                let lhs = plan.rule_lhs(rule);
                // The augmented start is no nonterminal's, and is never reduced.
                let nt = if lhs < plan.nonterminals() { plan.node(lhs).as_str() } else { "" };
                let (of, made) = lowered.origin(nt);
                let (name, sugar) = match made {
                    Made::Tier => (of.to_string(), false),
                    Made::Rule => (nt.to_string(), false),
                    _ => (nt.to_string(), true),
                };
                let level = !sugar || matches!(made, Made::Group(_));
                Rule { name, label: plan.rule_prod(rule).cloned(), syms: plan.rule_syms(rule), sugar, level }
            })
            .collect();
        let Some(ir) = ParseIr::of(&lr) else {
            return Err(Error::new(grammar.pos, "the grammar's tables are past what a walk's cells hold"));
        };
        let (walk, declined) = walk_of(&ir, &cols, &*backend);
        let (scan, no_scan) = scan_of(&scanner, &ignored, &*backend);
        let declined = declined.or(no_scan);
        let facts = Arc::new(lr.rule_facts(|name| parso_core::lr::said_rule(name)));
        Ok(Handle { parser: None, tokens: tokens.clone(), names, scanner, ignored, lr: Arc::new(lr), facts, walk, scan, backend, declined, cols, said, words: Arc::new(grammar.token_labels.clone()), rules: Arc::new(rules), nesting: grammar.nesting })
    }

    /// The tokens' names, a kind's at its number.
    pub fn kinds(&self) -> &[String] {
        &self.names
    }

    /// The tokens of `input` the grammar sees.
    pub fn lex(&self, input: &str) -> Result<Scan, SyntaxError> {
        let end = input.len();
        let (tokens, open) = match &*self.scanner {
            Scanner::Ir(_) => {
                // The kinds and the spans straight from the scan, what
                // `ignore` names left out as it is read.
                let mut scan = Scan { kinds: Vec::with_capacity(end / 8 + 1), spans: Vec::with_capacity(end / 8 + 1) };
                let seen = self.scan.as_ref().expect("a lexer of text has a scan").scan(input, &mut scan.kinds, &mut scan.spans);
                let (open, last_ignored) = seen.map_err(|e| e.into_syntax(end))?;
                // A comment may be the last thing there is, with nothing to end it.
                if open > 1 || (open == 1 && !last_ignored) {
                    return Err(ModedLexError::Unclosed { depth: open }.into_syntax(end));
                }
                return Ok(scan);
            }
            Scanner::Counted(engine) => (engine.lex(input.as_bytes()).map_err(|e| e.into_syntax(end))?, 0),
        };
        self.seen(tokens, open, end)
    }

    /// [`Handle::lex`] of bytes; a lexer over text takes them as UTF-8.
    pub fn lex_bytes(&self, input: &[u8]) -> Result<Scan, SyntaxError> {
        match &*self.scanner {
            Scanner::Counted(engine) => {
                let tokens = engine.lex(input).map_err(|e| e.into_syntax(input.len()))?;
                self.seen(tokens, 0, input.len())
            }
            _ => match std::str::from_utf8(input) {
                Ok(text) => self.lex(text),
                Err(e) => Err(SyntaxError::syntax(e.valid_up_to(), "UTF-8", parso_core::error::Found::Byte(input[e.valid_up_to()]))),
            },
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
        if !matches!(*self.scanner, Scanner::Counted(_)) {
            return match std::str::from_utf8(input) {
                Ok(text) => self.parse(text),
                Err(e) => Err(SyntaxError::syntax(e.valid_up_to(), "UTF-8", parso_core::error::Found::Byte(input[e.valid_up_to()]))),
            };
        }
        let scan = self.lex_bytes(input)?;
        self.tree(scan, input.len(), |from, to| input[from..to].found())
    }

    /// The reductions of `kinds`, a lexer's kinds with the ignored ones
    /// taken out, as the emitted `parse_kinds` gives them.
    pub fn parse_kinds(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), parso_core::lr::ParseError<char, String>> {
        let from = tape.len();
        let cols = |kinds: &[u32]| -> Vec<u32> { kinds.iter().map(|kind| self.cols.get(*kind as usize).copied().unwrap_or(u32::MAX)).collect() };
        let walk = &self.walk;
        let pos = match walk.walk(kinds, tape) {
            Ok(()) => return Ok(()),
            Err(pos) => pos,
        };
        // Refused: what could have stood there is said from the stack
        // the walk has before it, the tokens before it walked again,
        // cold.
        tape.truncate(from);
        match kinds.get(..pos).and_then(|before| walk.stack(before)) {
            Some(stack) => Err(ir_walk::refused(&self.lr, &stack, pos.checked_sub(1).map(|at| cols(&kinds[at..=at])[0]), pos)),
            // Tables that are no grammar's: they say it in their way.
            None => self.lr.parse_cols(&cols(kinds), tape),
        }
    }

    /// [`Handle::parse_kinds`] by the tables a handle's walk is made
    /// of, step by step: what the walk is held to.
    #[doc(hidden)]
    pub fn parse_kinds_by_tables(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), parso_core::lr::ParseError<char, String>> {
        let cols: Vec<u32> = kinds.iter().map(|kind| self.cols.get(*kind as usize).copied().unwrap_or(u32::MAX)).collect();
        self.lr.parse_cols(&cols, tape)
    }

    /// `found` is a token's text as an error shows it, the token being
    /// at these bytes.
    fn tree(&self, scan: Scan, end: usize, found: impl Fn(usize, usize) -> parso_core::error::Found) -> Result<Tree<'_>, SyntaxError> {
        let at = |pos: usize| match scan.spans.get(pos) {
            Some(&(from, to)) => (from as usize, Some(Said(found(from as usize, to as usize)))),
            None => (end, None),
        };
        let mut tape = Vec::new();
        if let Err(pos) = self.walk.walk(&scan.kinds, &mut tape) {
            let plan = self.lr.plan();
            // What could have stood there, the rules that could, and the
            // rules in progress: the tokens before it walked again once,
            // on this cold path only.
            let before: Vec<u32> = scan.kinds[..pos].iter().map(|kind| self.cols.get(*kind as usize).copied().unwrap_or(u32::MAX)).collect();
            let (first, rank) = &*self.facts;
            let (pos, Explained { expected, rules, frames }) = match parso_core::lr::Walk::explain(&*self.lr, plan.cols(), pos, |i: usize| before[i] as usize, first, rank) {
                Some(explained) => (pos, explained),
                // Tables that are no grammar's: they say it in their way.
                None => {
                    let e = self.parse_kinds(&scan.kinds, &mut tape).expect_err("refused by the walk");
                    let col_of = |t: &ExpectedTerm<char, String>| (0..self.said.len()).find(|&c| plan.term(c) == *t).expect("a column of the tables");
                    (e.pos, Explained { expected: e.expected.iter().map(col_of).collect(), ..Explained::default() })
                }
            };
            let (offset, found) = at(pos);
            let covered: Vec<usize> = rules.iter().flat_map(|(_, cs)| cs.iter().copied()).collect();
            let tokens: Vec<String> = expected.iter().filter(|c| !covered.contains(c)).map(|&c| self.said[c].clone()).collect();
            let last = frames.len().wrapping_sub(1);
            let contexts = frames
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let name = plan.node(f.nt);
                    parso_core::error::Context {
                        rule: name.clone().into(),
                        at: Some(scan.spans.get(f.pos).map_or(end, |&(from, _)| from as usize)),
                        production: parso_core::lr::said_rule(name).then(|| plan.rule_prod(f.rule).cloned().map(Into::into)).flatten(),
                        whole: i == last && parso_core::lr::whole(name, f.pos, plan.node(plan.start())),
                    }
                })
                .collect();
            let error = match rules.is_empty() {
                true => parso_core::syntax::unexpected(offset, tokens, found.as_ref()),
                false => {
                    let words = |rule: &str| self.words.iter().find(|(name, _)| name == rule).map(|(_, text)| text.clone().into());
                    parso_core::syntax::unexpected_rules(offset, rules.iter().map(|(nt, _)| plan.node(*nt).as_str()), words, tokens, found.as_ref())
                }
            };
            return Err(error.with_contexts(contexts));
        }
        // The fold: a node a production, its children in `kids`; beside
        // each value where it starts and how deep it is.
        let (mut nodes, mut kids): (Vec<Node>, Vec<u32>) = (Vec::with_capacity(tape.len()), Vec::new());
        let mut stack: Vec<(u32, u32, u32)> = Vec::new();
        for r in &tape {
            let rule = &self.rules[r.rule as usize];
            let (first, mut cursor, mut deep) = (kids.len(), r.end, 0u32);
            for sym in rule.syms.iter().rev() {
                match sym {
                    RuleSym::Exact => cursor -= 1,
                    RuleSym::Payload => {
                        cursor -= 1;
                        kids.push(cursor | TOKEN);
                    }
                    RuleSym::Nt => {
                        let (child, start, depth) = stack.pop().expect("the tape is of these rules");
                        kids.push(child);
                        cursor = start;
                        deep = deep.max(depth);
                    }
                }
            }
            kids[first..].reverse();
            // A rule's production is a level of the tree; a list or an
            // option is in its holder's.
            let deep = deep + u32::from(rule.level);
            if self.nesting.is_some_and(|limit| deep > limit) {
                let (offset, _) = at((r.end as usize).saturating_sub(1));
                return Err(SyntaxError::limit(offset, "nesting", self.nesting.unwrap_or(0) as usize));
            }
            stack.push((nodes.len() as u32, cursor, deep));
            nodes.push(Node { rule: r.rule, kids: first as u32, from: cursor, to: r.end });
        }
        let (root, _, _) = stack.pop().expect("a parse reduces at least once");
        Ok(Tree { handle: self, scan, end: end as u32, tape, nodes, kids, root })
    }

    /// What the grammar sees of what was lexed: `open` is how many
    /// modes the input ends inside.
    fn seen(&self, tokens: Vec<Spanned>, open: usize, end: usize) -> Result<Scan, SyntaxError> {
        // A comment may be the last thing there is, with nothing to end it.
        let last_ignored = tokens.last().is_some_and(|token| self.ignored[token.kind]);
        if open > 1 || (open == 1 && !last_ignored) {
            return Err(ModedLexError::Unclosed { depth: open }.into_syntax(end));
        }
        let mut scan = Scan::default();
        for token in tokens.iter().filter(|token| !self.ignored[token.kind]) {
            scan.kinds.push(token.kind as u32);
            scan.spans.push((token.start as u32, (token.start + token.len) as u32));
        }
        Ok(scan)
    }
}

const TOKEN: u32 = 1 << 31;

struct Node {
    rule: u16,
    /// Where its children start in `kids`; they end where the next node's start.
    kids: u32,
    /// Its tokens, from one to before another.
    from: u32,
    to: u32,
}

/// What a walk of a [`Tree`] meets, in the order of the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Enter(u32),
    Token(u32),
    Leave(u32),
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
    pub fn root(&self) -> u32 {
        self.root
    }

    /// The rule `node` is a production of.
    pub fn rule(&self, node: u32) -> &str {
        &self.handle.rules[self.nodes[node as usize].rule as usize].name
    }

    /// The label of `node`'s production.
    pub fn label(&self, node: u32) -> &str {
        self.handle.rules[self.nodes[node as usize].rule as usize].label.as_deref().unwrap_or("")
    }

    fn raw(&self, node: u32) -> &[u32] {
        let at = node as usize;
        let end = self.nodes.get(at + 1).map_or(self.kids.len(), |next| next.kids as usize);
        &self.kids[self.nodes[at].kids as usize..end]
    }

    fn sugar(&self, node: u32) -> bool {
        self.handle.rules[self.nodes[node as usize].rule as usize].sugar
    }

    /// The children of `node`, left to right.
    pub fn children(&self, node: u32) -> Vec<Child> {
        let mut out = Vec::new();
        let mut todo: Vec<u32> = self.raw(node).iter().rev().copied().collect();
        while let Some(child) = todo.pop() {
            match child {
                token if token & TOKEN != 0 => out.push(Child::Token(token & !TOKEN)),
                inner if self.sugar(inner) => todo.extend(self.raw(inner).iter().rev()),
                inner => out.push(Child::Node(inner)),
            }
        }
        out
    }

    /// The bytes of `node`, from its first token to the end of its last.
    pub fn span(&self, node: u32) -> (u32, u32) {
        let Node { from, to, .. } = self.nodes[node as usize];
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
    pub fn kind(&self, token: u32) -> &str {
        &self.handle.names[self.scan.kinds[token as usize] as usize]
    }

    /// The bytes of a token.
    pub fn token_span(&self, token: u32) -> (u32, u32) {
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
        let mut todo = vec![Event::Enter(self.root)];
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
        // Of each node open, whether its children are all tokens.
        let mut open: Vec<bool> = Vec::new();
        let line = |out: &mut String, depth: usize| {
            if !out.is_empty() {
                out.push('\n');
            }
            out.extend(std::iter::repeat_n("  ", depth));
        };
        for event in self.events() {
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
                    open.push(self.children(node).iter().all(|child| matches!(child, Child::Token(_))));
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
