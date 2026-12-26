//! What a description costs to run, said from the description alone:
//! how each token is scanned, by the scanner a macro emits and by a
//! lexer built while a program runs, the automata and the tables and
//! their sizes, whether one token decides the grammar from the top,
//! and where it is not LR(1), the place the construction stops at.
//!
//! Nothing here is measured. It is what the planner in `parso-core`
//! decides, read back.

use std::fmt;

use parso_core::cfg::Sym;
use parso_core::facts::TokenFacts;
use parso_core::lr::{ExpectedTerm, Lr, Move, Refusal};
use parso_core::nu::Certificate;
use parso_core::re::Re;
use parso_core::shape::{self, BodyScan, Decline, StructuralArm};

use crate::grammar::{Grammar, NEXT_TIER};
use crate::parser::{Parser, Tokens, split};
use crate::{Error, bytes, lexer};

/// How the scanner a macro emits takes a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// Text compared.
    Literal,
    /// One class, as long as it lasts.
    Run,
    /// From its opening to its closing, the body searched for what ends it.
    Delimited,
    /// From its opening to its closing, the body walked by an automaton.
    DelimitedWalked,
    /// Runs and single characters one after another, a number.
    Staged,
    /// With the tokens that begin as it does, by the byte they part at.
    Family,
    /// By the automaton of all the tokens, a byte a step.
    Automaton,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenReport {
    pub name: String,
    pub emitted: Scan,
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
    /// Whether the emitted scanner has a shape for each token, or why not.
    pub shapes: Result<(), Decline>,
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
    /// Whether the scanner a macro emits is each mode's automaton printed
    /// as code, a state a block, as it is for a lexer with modes; else it
    /// is the shapes of `modes`.
    pub printed: bool,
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
    pub lexer: Option<LexerReport>,
    pub bytes: Option<BytesReport>,
    pub grammar: GrammarReport,
}

fn mode(name: &str, names: Vec<String>, regexes: &[Re<char>], ws: &[u8], facts: Option<TokenFacts>, exact: bool) -> ModeReport {
    let firsts: Vec<[bool; 128]> = match (&facts, exact) {
        (Some(facts), true) => facts.ascii_firsts(),
        _ => regexes.iter().map(shape::first_ascii).collect(),
    };
    let arms = shape::structural_arms_explained(regexes, ws, &firsts);
    let tokens = names
        .into_iter()
        .enumerate()
        .map(|(kind, name)| {
            let emitted = match &arms {
                Err(_) => Scan::Automaton,
                // A kind no byte leads to by itself is in a family.
                Ok((_, dispatch)) if !dispatch.contains(&(kind as u8 + 1)) => Scan::Family,
                Ok((arms, _)) => match &arms[kind] {
                    StructuralArm::Lit(_) => Scan::Literal,
                    StructuralArm::Run(_) => Scan::Run,
                    StructuralArm::Delimited(d) => match d.body {
                        BodyScan::Plain => Scan::Delimited,
                        BodyScan::Dfa(_) => Scan::DelimitedWalked,
                    },
                    StructuralArm::Staged(_) => Scan::Staged,
                    StructuralArm::Family(_) => Scan::Family,
                },
            };
            let run = facts.as_ref().map(|facts| facts.runs[kind].is_some());
            let states = facts.as_ref().map(|facts| facts.tokens[kind].accepting.len());
            TokenReport { name, emitted, run, states }
        })
        .collect();
    let merged = facts.as_ref().and_then(|facts| facts.merged_automaton_data()).map(|merged| merged.accepting.len());
    ModeReport { name: name.to_string(), shapes: arms.map(|_| ()), merged, tokens }
}

/// What a lexer over text costs; refused as the lexer is.
pub fn lexer(lexer: &lexer::Lexer) -> Result<LexerReport, Error> {
    let lowered = lexer.lower()?;
    let names = |mode: &lexer::LoweredMode| mode.tokens.iter().map(|token| token.name.clone()).collect::<Vec<_>>();
    let mut modes = Vec::new();
    if !lowered.is_moded() {
        let plain = lowered.plain()?;
        let ws: Vec<u8> = plain.ws_chars.iter().map(|c| *c as u32 as u8).collect();
        let facts = TokenFacts::analyze(&plain.checked);
        modes.push(mode("main", names(&lowered.modes[0]), &plain.regexes, &ws, facts, true));
    } else {
        lowered.moded()?;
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
            // Whitespace past ASCII is given as it is, to be declined for.
            let ws: Vec<u8> = chars.iter().map(|c| if c.is_ascii() { *c as u8 } else { 0x80 }).collect();
            modes.push(mode(&each.name, names(each), &regexes, &ws, facts, false));
        }
    }
    // A lexer with modes is scanned by its automata printed as code.
    let printed = lowered.is_moded();
    if printed {
        for token in modes.iter_mut().flat_map(|mode| &mut mode.tokens) {
            token.emitted = Scan::Automaton;
        }
    }
    let ir = lowered.ir()?.map(|ir| ir.census()).map_err(|e| e.to_string());
    Ok(LexerReport { name: lowered.name.clone(), modes, printed, ir })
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
    let plan = built.parse_plan(&start);
    let nonterminals = plan.nonterminals().len();
    let undecided: Vec<String> =
        plan.nonterminals().iter().enumerate().filter(|(nt, _)| !plan.predictive(*nt as u32)).map(|(_, name)| name.to_string()).collect();

    let tables = match Lr::diagnose(&built, &start) {
        None => {
            let canonical = Lr::try_compile_canonical(&built, &start).expect("no refusal").plan().states();
            let merged = Lr::try_compile(&built, &start).expect("no refusal");
            let (merged, columns) = (merged.plan().states(), merged.plan().cols());
            let walked = Lr::try_compile(&built, &start).expect("no refusal").without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
            let ir = parso_core::ir_walk::ParseIr::of(&walked).map(|ir| ir.census());
            let walked = walked.plan().states();
            Ok(Tables { canonical, merged, walked, columns, cells: walked * (columns + nonterminals), ir })
        }
        Some(Refusal::States(states)) => Err(format!("the canonical construction was stopped at {states} states")),
        Some(Refusal::Conflict(conflict)) => {
            let token = match &conflict.lookahead {
                ExpectedTerm::Exact(c) => exact(c),
                ExpectedTerm::Payload(name) => name.to_string(),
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
    };
    let certificate = built.certify(&start);
    let certificate = match (&certificate, lowered.refusal(&certificate, spelling)) {
        (_, Some(refusal)) => Err(refusal.message),
        (Certificate::Noncanonical { lookahead }, _) => {
            Ok(format!("unambiguous by the noncanonical test with {lookahead} of lookahead; parsed by the forest and not by tables"))
        }
        _ => Ok("unambiguous, being LR(1); parsed in one pass".to_string()),
    };
    Ok(GrammarReport { name: lowered.name.clone(), nonterminals, productions: lowered.rows.len(), tables, undecided, certificate })
}

/// What a parser costs, its lexer and its grammar.
pub fn parser(parser: &Parser) -> Result<Report, Error> {
    let halves = split(parser)?;
    let (lexer, bytes) = match &halves.tokens {
        Tokens::Text(tokens) => (Some(lexer(tokens)?), None),
        Tokens::Bytes(tokens) => (None, Some(self::bytes(tokens)?)),
    };
    Ok(Report { lexer, bytes, grammar: grammar(&halves.grammar, &halves.spelling)? })
}

impl fmt::Display for Scan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Scan::Literal => "literal",
            Scan::Run => "run",
            Scan::Delimited => "delimited",
            Scan::DelimitedWalked => "delimited, body walked",
            Scan::Staged => "staged",
            Scan::Family => "family",
            Scan::Automaton => "automaton",
        })
    }
}

fn decline(why: &Decline, tokens: &[TokenReport]) -> String {
    let name = |kind: &usize| format!("`{}`", tokens[*kind].name);
    let names = |kinds: &[usize]| kinds.iter().map(name).collect::<Vec<_>>().join(", ");
    match why {
        Decline::Tokens(n) => format!("{n} tokens are more than the 254 a byte of dispatch names"),
        Decline::Whitespace => "its whitespace is not ASCII".to_string(),
        Decline::Shape(kind) => format!("{} is no literal, run, delimited or staged shape", name(kind)),
        Decline::NotAscii(kind) => format!("the shape of {} has a character past ASCII", name(kind)),
        Decline::High(kinds) => format!("{} each go on over bytes past ASCII", names(kinds)),
        Decline::Shared { byte, kinds } => {
            format!("{} begin with {:?} and share no prefix a family is made of", names(kinds), *byte as char)
        }
    }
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
            match &mode.shapes {
                _ if self.printed => writeln!(f, "    emitted: the automaton as code, a state a block")?,
                Ok(()) => writeln!(f, "    emitted: a shape a token, by its first byte")?,
                Err(why) => writeln!(f, "    emitted: the automaton, since {}", decline(why, &mode.tokens))?,
            }
            let width = mode.tokens.iter().map(|token| token.name.chars().count()).max().unwrap_or(0);
            for token in &mode.tokens {
                let run = match token.run {
                    Some(true) => "a run passed over by words",
                    Some(false) => "a byte a step",
                    None => "not analysed",
                };
                let states = token.states.map_or(String::new(), |states| format!(", {states} states"));
                writeln!(f, "    {:width$}  {:22}  alone {run}{states}", token.name, token.emitted.to_string())?;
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
        if let Some(lexer) = &self.lexer {
            lexer.fmt(f)?;
        }
        if let Some(bytes) = &self.bytes {
            bytes.fmt(f)?;
        }
        self.grammar.fmt(f)
    }
}
