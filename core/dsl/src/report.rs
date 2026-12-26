//! What a description costs to run, said from the description alone:
//! how each token is scanned, by the scanner a macro emits and by a
//! lexer built while a program runs, the automata and the tables and
//! their sizes, whether one token decides the grammar from the top,
//! and where it is not LR(1), the place the construction stops at.
//!
//! Nothing here is measured. It is what `parso-core` makes of the
//! description, read back.

use std::fmt;

use parso_core::cfg::Sym;
use parso_core::facts::TokenFacts;
use parso_core::ir::LexIr;
use parso_core::lr::{ExpectedTerm, Lr, Move, Refusal, Term};
use parso_core::nu::Certificate;
use parso_core::re::Re;

use crate::grammar::{By, Grammar, NEXT_TIER};
use crate::parser::{Parser, Tokens, split};
use crate::{Error, bytes, lexer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenReport {
    pub name: String,
    /// At run time: whether its automaton has a state that goes round
    /// on all but a few bytes, which is passed over eight at a time.
    /// `None` where the automata were over their cap.
    pub run: Option<bool>,
    /// The states of the token's own automaton over bytes.
    pub states: Option<usize>,
}

/// The tokens of one mode; a lexer with no modes has one, `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeReport {
    pub name: String,
    /// Whether the scanner a macro emits is the mode's automaton as
    /// code, a state a block, or why the mode is lexed by the IR's
    /// tables and no scanner is emitted.
    pub emitted: Result<(), String>,
    /// The states of the one automaton of all the tokens, which a lexer
    /// built at run time walks; `None` where it is over its cap and the
    /// tokens are tried one at a time.
    pub merged: Option<usize>,
    pub tokens: Vec<TokenReport>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexerReport {
    pub name: String,
    pub modes: Vec<ModeReport>,
    /// What a lexer built at run time runs, its IR: the states of all
    /// the modes once those that lead to no token are out, and of them
    /// the ones passed by a way of their own and the final ones; or why
    /// there is no IR and the automata are walked a state a byte.
    pub ir: Result<[usize; 3], String>,
}

/// A lexer over bytes: its forms by what follows the header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BytesReport {
    pub name: String,
    pub tokens: usize,
    pub forms: usize,
    /// Forms that are their header alone.
    pub plain: usize,
    /// Forms with counted bytes after the header.
    pub counted: usize,
    /// Forms that open a container: of counted items, of a length in
    /// bytes, or up to the end token's own bytes.
    pub containers: usize,
}

/// The LR(1) tables of a grammar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tables {
    /// The states of the canonical construction, which decides.
    pub canonical: usize,
    /// The states once those of one core are one.
    pub merged: usize,
    /// The states walked: a tier's step to the next taken out.
    pub walked: usize,
    /// The terminals and the end of input.
    pub columns: usize,
    /// The cells of the walked tables, a state by a terminal or a nonterminal.
    pub cells: usize,
    /// What a parser built at run time walks, its IR: the shifts and
    /// gotos, and those of them that go on through a rule of one symbol
    /// with nothing read; `None` where a cell has no bits for the tables.
    pub ir: Option<(usize, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrammarReport {
    pub name: String,
    /// Nonterminals, each tier one.
    pub nonterminals: usize,
    pub productions: usize,
    /// The tables, or why there are none.
    pub tables: Result<Tables, String>,
    /// The nonterminals one token does not decide from the top; with
    /// none the grammar is LL(1) and its tree is built as it is read.
    pub undecided: Vec<String>,
    /// What is proven of the grammar, or what it is refused for.
    pub certificate: Result<String, String>,
}

/// A parser's two halves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub tokens: TokensReport,
    pub grammar: GrammarReport,
}

/// What a parser's lexer costs: one over text, or one over bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokensReport {
    Text(LexerReport),
    Bytes(BytesReport),
}

fn mode(name: &str, names: Vec<String>, facts: Option<TokenFacts>, ascii_ws: bool) -> ModeReport {
    let tokens = names
        .into_iter()
        .enumerate()
        .map(|(kind, name)| {
            let run = facts.as_ref().map(|facts| facts.runs[kind].is_some());
            let states = facts.as_ref().map(|facts| facts.tokens[kind].accepting.len());
            TokenReport { name, run, states }
        })
        .collect();
    let merged = facts.as_ref().and_then(|facts| facts.merged_automaton_data()).map(|merged| merged.accepting.len());
    let emitted = match merged {
        _ if !ascii_ws => Err("its whitespace is no set of ASCII bytes".to_string()),
        None => Err("its automaton is over the cap of states".to_string()),
        Some(_) => Ok(()),
    };
    ModeReport { name: name.to_string(), emitted, merged, tokens }
}

/// What a lexer over text costs; refused as the lexer is.
pub fn lexer(lexer: &lexer::Lexer) -> Result<LexerReport, Error> {
    let lowered = lexer.lower()?;
    let names = |mode: &lexer::LoweredMode| mode.tokens.iter().map(|token| token.name.clone()).collect::<Vec<_>>();
    let mut modes = Vec::new();
    // The lexer held to its checks once, and its IR of what they built.
    let ir = match lowered.build()? {
        lexer::Built::Plain(plain) => {
            let facts = TokenFacts::analyze(&plain.checked);
            modes.push(mode("main", names(&lowered.modes[0]), facts, plain.ws_chars.iter().all(char::is_ascii)));
            LexIr::of_text(&plain.checked)
        }
        lexer::Built::Moded(moded) => {
            for each in &lowered.modes {
                let regexes: Vec<Re<char>> = each.tokens.iter().map(|token| token.expr.re()).collect();
                let chars = match &each.ws {
                    Some(ws) => ws.ws_chars()?,
                    None => Vec::new(),
                };
                let facts = match &each.ws {
                    Some(ws) => TokenFacts::of_regexes(&ws.re(), &regexes),
                    None => TokenFacts::of_tokens(&regexes),
                };
                modes.push(mode(&each.name, names(each), facts, chars.iter().all(char::is_ascii)));
            }
            LexIr::of_modes(&moded.checked)
        }
    };
    // A lexer with modes has a scanner of all of them or of none.
    if let Some(why) = modes.iter().find_map(|mode| mode.emitted.clone().err()) {
        let lexed = Err(format!("a mode's scanner is not emitted: {why}"));
        modes.iter_mut().filter(|mode| mode.emitted.is_ok()).for_each(|mode| mode.emitted = lexed.clone());
    }
    let ir = ir.map(|ir| ir.census()).map_err(|e| e.to_string());
    Ok(LexerReport { name: lowered.name.clone(), modes, ir })
}

/// What a lexer over bytes is made of; refused as the lexer is.
pub fn bytes(lexer: &bytes::Lexer) -> Result<BytesReport, Error> {
    lexer.lower()?.checked()?;
    let forms: Vec<&bytes::Form> = lexer.tokens.iter().flat_map(|token| &token.forms).collect();
    let count = |of: &dyn Fn(&bytes::Action) -> bool| forms.iter().filter(|form| of(&form.action)).count();
    Ok(BytesReport {
        name: lexer.name.clone(),
        tokens: lexer.tokens.len() + usize::from(lexer.end.is_some()),
        forms: forms.len(),
        plain: count(&|action| matches!(action, bytes::Action::Plain)),
        counted: count(&|action| matches!(action, bytes::Action::Bytes(..))),
        containers: count(&|action| matches!(action, bytes::Action::Items(..) | bytes::Action::Extent(..) | bytes::Action::Open)),
    })
}

/// What a grammar costs; `spelling` is what a parser's exact terminals
/// stand for. Refused where the grammar cannot be built at all; one
/// that is built and not proven is reported, its certificate saying so.
pub fn grammar(grammar: &Grammar, spelling: &[(char, String)]) -> Result<GrammarReport, Error> {
    let lowered = grammar.lower()?;
    let built = lowered.built()?;
    let start = lowered.start.as_str();
    let checked = built.checked(&start).map_err(|e| Error::new(lowered.pos, format!("the grammar fails validation: {e}")))?;
    let exact = |c: &char| match spelling.iter().find(|(exact, _)| exact == c) {
        Some((_, shown)) => shown.clone(),
        None => format!("'{c}'"),
    };
    let shown = |syms: &[Sym<char, &str, &str>]| -> String {
        let words: Vec<String> = syms
            .iter()
            .map(|sym| match sym {
                Sym::Exact(c) => exact(c),
                Sym::Payload(name) | Sym::NonTerm(name) => name.to_string(),
            })
            .collect();
        words.join(" ")
    };
    let plan = checked.plan();
    let nonterminals = plan.nonterminals().len();
    let undecided: Vec<String> =
        plan.nonterminals().iter().enumerate().filter(|(nt, _)| !plan.predictive(*nt as u32)).map(|(_, name)| name.to_string()).collect();

    // The construction, the proof and the refusal, one call: the tables
    // compiled once, the certificate of what that leaves, and the
    // refusal saying where the construction stopped from that run and
    // not by diagnosing again.
    let tables_of = |lr: Option<Lr<char, &str, &str, &str>>, canonical: usize, stopped: Option<&Refusal<char, &str, &str>>| -> Result<Tables, String> {
        match lr {
            Some(merged) => {
                let (columns, merged_states) = (merged.plan().cols(), merged.plan().states());
                let walked = merged.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
                let ir = parso_core::ir_walk::ParseIr::of(&walked).map(|ir| ir.census());
                let walked = walked.plan().states();
                Ok(Tables { canonical, merged: merged_states, walked, columns, cells: walked * (columns + nonterminals), ir })
            }
            None => match stopped {
                Some(Refusal::States(states)) => Err(format!("the canonical construction was stopped at {states} states")),
                Some(Refusal::Conflict(conflict)) => {
                    let token = match &conflict.lookahead {
                        ExpectedTerm::Term(Term::Exact(c)) => exact(c),
                        ExpectedTerm::Term(Term::Payload(name)) => name.to_string(),
                        ExpectedTerm::Eof => "the end of input".to_string(),
                    };
                    let moves = conflict.moves.each_ref().map(|one| match one {
                        Move::Shift => "it is read".to_string(),
                        Move::Accept => "the input ends".to_string(),
                        Move::Reduce { lhs, rhs } if rhs.is_empty() => format!("an empty `{lhs}` ends"),
                        Move::Reduce { lhs, rhs } => format!("`{lhs} → {}` ends", shown(rhs)),
                    });
                    let after = match conflict.prefix.is_empty() {
                        true => "at the start".to_string(),
                        false => format!("after `{}`", shown(&conflict.prefix)),
                    };
                    Err(format!("{after}, {token} does not decide: {} or {}", moves[0], moves[1]))
                }
                // Only a grammar that did not build has neither; the
                // report refused it above.
                None => Err("the grammar did not build".to_string()),
            },
        }
    };
    let (certificate, tables) = match lowered.prove(spelling, By::Forest) {
        Ok(proven) => {
            let certificate = match &proven.certificate {
                Certificate::Noncanonical { lookahead } => Ok(format!(
                    "unambiguous by the noncanonical test with {lookahead} of lookahead; parsed by the forest and not by tables"
                )),
                _ => Ok("unambiguous, being LR(1); parsed in one pass".to_string()),
            };
            let stopped = proven.refused_at().cloned();
            let canonical = proven.canonical_states();
            (certificate, tables_of(proven.tables(), canonical, stopped.as_ref()))
        }
        Err(refused) => {
            let message = refused.error.message.clone();
            let stopped = refused.refused_at().cloned();
            let canonical = refused.canonical_states();
            (Err(message), tables_of(refused.tables(), canonical, stopped.as_ref()))
        }
    };
    Ok(GrammarReport { name: lowered.name.clone(), nonterminals, productions: lowered.rows.len(), tables, undecided, certificate })
}

/// What a parser costs, its lexer and its grammar. A refusal at a place
/// of a parser a `use` included is at the `use`, with a note of its
/// line there, as [`Handle::build`](crate::handle::Handle::build) says
/// it.
pub fn parser(parser: &Parser) -> Result<Report, Error> {
    let placed = |error: Error| parser.placed(error);
    let halves = split(parser).map_err(placed)?;
    let tokens = match &halves.tokens {
        Tokens::Text(tokens) => TokensReport::Text(lexer(tokens).map_err(placed)?),
        Tokens::Bytes(tokens) => TokensReport::Bytes(self::bytes(tokens).map_err(placed)?),
    };
    Ok(Report { tokens, grammar: grammar(&halves.grammar, &halves.spelling).map_err(placed)? })
}

impl fmt::Display for LexerReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "lexer {}", self.name)?;
        for mode in &self.modes {
            let merged = match mode.merged {
                Some(states) => format!("one automaton of {states} states"),
                None => "its automaton over the cap".to_string(),
            };
            writeln!(f, "  mode {}: {} tokens; {merged}", mode.name, mode.tokens.len())?;
            match &mode.emitted {
                Ok(()) => writeln!(f, "    emitted: the automaton as code, a state a block")?,
                Err(why) => writeln!(f, "    emitted: no scanner, the IR's tables walked: {why}")?,
            }
            let width = mode.tokens.iter().map(|token| token.name.chars().count()).max().unwrap_or(0);
            for token in &mode.tokens {
                let run = match token.run {
                    Some(true) => "a run passed over by words",
                    Some(false) => "a byte a step",
                    None => "not analysed",
                };
                let states = token.states.map_or(String::new(), |states| format!(", {states} states"));
                writeln!(f, "    {:width$}  alone {run}{states}", token.name)?;
            }
        }
        match &self.ir {
            Ok([states, passed, finals]) => writeln!(f, "  at run time, by the IR: {states} states, {passed} passed by a way of their own, {finals} final")?,
            Err(why) => writeln!(f, "  at run time: no IR, {why}; the automata are walked a state a byte")?,
        }
        Ok(())
    }
}

impl fmt::Display for BytesReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "byte lexer {}", self.name)?;
        writeln!(
            f,
            "  {} tokens in {} forms: {} a header alone, {} with counted bytes, {} containers",
            self.tokens, self.forms, self.plain, self.counted, self.containers
        )
    }
}

impl fmt::Display for GrammarReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "grammar {}", self.name)?;
        writeln!(f, "  {} nonterminals, {} productions", self.nonterminals, self.productions)?;
        match &self.tables {
            Ok(tables) => {
                writeln!(
                    f,
                    "  LR(1): {} states canonical, {} merged, {} walked; {} columns, {} cells",
                    tables.canonical, tables.merged, tables.walked, tables.columns, tables.cells
                )?;
                if let Some((steps, on)) = tables.ir {
                    writeln!(f, "  at run time, by the IR: {steps} shifts and gotos, {on} on through a rule with nothing read")?;
                }
            }
            Err(why) => writeln!(f, "  not LR(1): {why}")?,
        }
        match self.undecided.is_empty() {
            true => writeln!(f, "  one token decides from the top: the tree is built as the tokens are read")?,
            false => {
                // The first few by name: a tier each is one, and a grammar of tiers has many.
                let named = self.undecided.iter().take(4).map(String::as_str).collect::<Vec<_>>().join(", ");
                let more = match self.undecided.len() {
                    0..=4 => String::new(),
                    all => format!(" and {} more", all - 4),
                };
                writeln!(f, "  one token does not decide from the top, at {named}{more}: parsed by the tables")?
            }
        }
        match &self.certificate {
            Ok(proven) => writeln!(f, "  {proven}"),
            Err(refused) => writeln!(f, "  refused: {refused}"),
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.tokens {
            TokensReport::Text(lexer) => lexer.fmt(f)?,
            TokensReport::Bytes(bytes) => bytes.fmt(f)?,
        }
        self.grammar.fmt(f)
    }
}
