//! What the spike compiles: a lexer's IR and a grammar's tables, as
//! plain values.
//!
//! A `LexIr` keeps its tables to itself, and this crate is no part of
//! `parso-core`, so the IR is read from the Rust it prints of itself,
//! `LexIr::bake`: the same tables, each state with its way. A back end
//! that is a crate of the library would be handed them.

use parso_core::cfg::Grammar as Cfg;
use parso_core::ir::LexIr;
use parso_core::lr::{Action, ExpectedTerm, Lr};
use parso_dsl::grammar::{Grammar, NEXT_TIER};
use parso_dsl::lexer::Lexer;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    Needles { needles: Vec<u8>, high: bool },
    Loop([bool; 256]),
    Range { lo: u8, hi: u8 },
}

/// One mode's automaton as the IR numbers it: 0 dead, plain states,
/// states with a way, final states.
#[derive(Clone, Debug)]
pub struct Automaton {
    pub trans: Vec<u16>,
    /// 0, or the kind in its mode and one.
    pub accept: Vec<u16>,
    pub start: usize,
    pub plain: usize,
    pub first_final: usize,
    pub ways: Vec<Way>,
}

impl Automaton {
    pub fn states(&self) -> usize {
        self.accept.len()
    }

    pub fn way(&self, state: usize) -> Option<&Way> {
        (state > self.plain && state < self.first_final).then(|| &self.ways[state - self.plain - 1])
    }
}

#[derive(Clone, Debug)]
pub struct Mode {
    pub ws: [bool; 256],
    pub gap: Option<Automaton>,
    pub first_kind: usize,
    pub kinds: usize,
    pub automaton: Automaton,
}

/// What a token does to the stack of modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Stay,
    Push(usize),
    Pop,
    Goto(usize),
}

#[derive(Clone, Debug)]
pub struct Lex {
    pub modes: Vec<Mode>,
    pub then: Vec<Then>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Word(String),
    Num(u64),
    Punct(char),
}

struct Reader {
    toks: Vec<Tok>,
    at: usize,
}

/// The words of a path, which say where a name is and not what it is.
const PATH: [&str; 9] = ["c", "ir", "baked", "lex", "modes", "Way", "ByteSet", "Transition", "ModeIr"];

impl Reader {
    fn new(text: &str) -> Reader {
        let mut toks = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            let run = |i: usize, is: fn(u8) -> bool| i + bytes[i..].iter().take_while(|b| is(**b)).count();
            if b.is_ascii_digit() {
                let end = run(i, |b| b.is_ascii_digit());
                toks.push(Tok::Num(text[i..end].parse().unwrap()));
                i = end;
            } else if b.is_ascii_alphabetic() || b == b'_' {
                let end = run(i, |b| b.is_ascii_alphanumeric() || b == b'_');
                if !PATH.contains(&&text[i..end]) {
                    toks.push(Tok::Word(text[i..end].to_string()));
                }
                i = end;
            } else {
                if !b.is_ascii_whitespace() && b != b':' && b != b'&' {
                    toks.push(Tok::Punct(b as char));
                }
                i += 1;
            }
        }
        Reader { toks, at: 0 }
    }

    fn next(&mut self) -> Tok {
        self.at += 1;
        self.toks[self.at - 1].clone()
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.at]
    }

    fn word(&mut self, want: &str) {
        let got = self.next();
        assert_eq!(got, Tok::Word(want.to_string()), "at token {}", self.at);
    }

    fn punct(&mut self, want: char) {
        let got = self.next();
        assert_eq!(got, Tok::Punct(want), "at token {}", self.at);
    }

    fn eat(&mut self, want: char) -> bool {
        let is = *self.peek() == Tok::Punct(want);
        self.at += usize::from(is);
        is
    }

    fn num(&mut self) -> u64 {
        match self.next() {
            Tok::Num(n) => n,
            other => panic!("a number, not {other:?}, at token {}", self.at),
        }
    }

    fn list(&mut self) -> Vec<u64> {
        self.punct('[');
        let mut out = Vec::new();
        while !self.eat(']') {
            out.push(self.num());
            self.eat(',');
        }
        out
    }

    fn set(&mut self) -> [bool; 256] {
        let mut set = [false; 256];
        self.word("empty");
        self.punct('(');
        self.punct(')');
        while self.eat('.') {
            self.word("union");
            self.punct('(');
            self.word("range");
            self.punct('(');
            let lo = self.num() as usize;
            self.punct(',');
            let hi = self.num() as usize;
            self.punct(')');
            self.punct(')');
            set[lo..=hi].fill(true);
        }
        set
    }

    fn field(&mut self, name: &str) {
        self.word(name);
    }

    fn automaton(&mut self) -> Automaton {
        self.word("automaton");
        self.punct('(');
        let trans = self.list().into_iter().map(|n| n as u16).collect();
        self.punct(',');
        let accept = self.list().into_iter().map(|n| n as u16).collect();
        self.punct(',');
        let start = self.num() as usize;
        self.punct(',');
        let plain = self.num() as usize;
        self.punct(',');
        let first_final = self.num() as usize;
        self.punct(',');
        self.punct('[');
        let mut ways = Vec::new();
        while !self.eat(']') {
            let way = match self.next() {
                Tok::Word(w) if w == "Needles" => {
                    self.punct('{');
                    self.field("needles");
                    let needles = self.list();
                    self.punct(',');
                    self.field("n");
                    let n = self.num() as usize;
                    self.punct(',');
                    self.field("high");
                    let high = self.next() == Tok::Word("true".to_string());
                    self.punct('}');
                    Way::Needles { needles: needles[..n].iter().map(|b| *b as u8).collect(), high }
                }
                Tok::Word(w) if w == "Loop" => {
                    self.punct('(');
                    let set = self.set();
                    self.punct(')');
                    Way::Loop(set)
                }
                Tok::Word(w) if w == "Range" => {
                    self.punct('{');
                    self.field("lo");
                    let lo = self.num() as u8;
                    self.punct(',');
                    self.field("hi");
                    let hi = self.num() as u8;
                    self.punct('}');
                    Way::Range { lo, hi }
                }
                other => panic!("a way, not {other:?}"),
            };
            ways.push(way);
            self.eat(',');
        }
        self.punct(')');
        Automaton { trans, accept, start, plain, first_final, ways }
    }
}

impl Lex {
    /// The IR, read from the Rust it prints of itself.
    pub fn of(ir: &LexIr) -> Lex {
        let mut r = Reader::new(&ir.bake("c"));
        r.punct('{');
        r.word("static");
        r.word("MODES");
        r.punct('[');
        r.punct(';');
        let count = r.num();
        r.punct(']');
        r.punct('=');
        r.punct('[');
        let mut modes = Vec::new();
        for _ in 0..count {
            r.word("mode");
            r.punct('(');
            match r.next() {
                Tok::Word(w) if w == "None" => {}
                _ => {
                    r.punct('(');
                    r.list();
                    r.punct(')');
                }
            }
            r.punct(',');
            let ws = r.set();
            r.punct(',');
            let gap = match r.next() {
                Tok::Word(w) if w == "None" => None,
                _ => {
                    r.punct('(');
                    let gap = r.automaton();
                    r.punct(')');
                    Some(gap)
                }
            };
            r.punct(',');
            let first_kind = r.num() as usize;
            r.punct(',');
            let kinds = r.num() as usize;
            r.punct(',');
            let automaton = r.automaton();
            r.punct(')');
            r.punct(',');
            modes.push(Mode { ws, gap, first_kind, kinds, automaton });
        }
        r.punct(']');
        r.punct(';');
        r.punct('(');
        r.word("Alphabet");
        r.next();
        r.punct(',');
        r.word("MODES");
        r.punct(',');
        r.punct('[');
        let mut then = Vec::new();
        while !r.eat(']') {
            let mut arg = |r: &mut Reader| {
                r.punct('(');
                let mode = r.num() as usize;
                r.punct(')');
                mode
            };
            then.push(match r.next() {
                Tok::Word(w) if w == "Stay" => Then::Stay,
                Tok::Word(w) if w == "Pop" => Then::Pop,
                Tok::Word(w) if w == "Push" => Then::Push(arg(&mut r)),
                Tok::Word(w) if w == "Goto" => Then::Goto(arg(&mut r)),
                other => panic!("a transition, not {other:?}"),
            });
            r.eat(',');
        }
        Lex { modes, then }
    }
}

/// A grammar's LR(1) tables as a walk is compiled from them.
pub struct Tables {
    pub states: usize,
    pub initial: usize,
    /// The columns, the last the end of input.
    pub cols: usize,
    pub nts: usize,
    /// `[state * cols + col]`.
    pub actions: Vec<Action>,
    /// `[state * nts + nt]`.
    pub gotos: Vec<Option<u32>>,
    /// A rule's length and its nonterminal.
    pub rules: Vec<(usize, usize)>,
    /// A kind's column, `u32::MAX` where no rule takes it.
    pub col_of: Vec<u32>,
    /// A handle's own tables, to hold a walk to.
    pub lr: Lr<char, String, String, String>,
}

impl Tables {
    /// The tables a handle of this lexer and grammar walks: the rows in
    /// the macro's order, a tier's step to the next taken out.
    pub fn of(lexer: &Lexer, grammar: &Grammar) -> Tables {
        let lowered_lexer = lexer.lower().unwrap();
        let names: Vec<String> = lowered_lexer.modes.iter().flat_map(|mode| &mode.tokens).map(|token| token.name.clone()).collect();
        let lowered = grammar.lower().unwrap();
        let owned = Cfg::from_prods(lowered.rows.clone()).unwrap();
        let lr = Lr::try_compile(&owned, &lowered.start).expect("LR(1)");
        let lr = lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
        let plan = lr.plan();
        let col_of = names
            .iter()
            .map(|name| {
                let term = match grammar.terminals.iter().find(|terminal| terminal.token.name == *name) {
                    Some(terminal) => ExpectedTerm::Exact(terminal.exact),
                    None => ExpectedTerm::Payload(name.clone()),
                };
                (0..plan.cols()).find(|col| plan.term(*col) == term).map_or(u32::MAX, |col| col as u32)
            })
            .collect();
        let (states, cols, nts) = (plan.states(), plan.cols(), plan.nonterminals());
        Tables {
            states,
            initial: plan.initial() as usize,
            cols,
            nts,
            actions: (0..states * cols).map(|at| plan.action(at / cols, at % cols)).collect(),
            gotos: (0..states * nts).map(|at| plan.goto(at / nts, at % nts)).collect(),
            rules: (0..plan.rules()).map(|rule| (plan.rule_len(rule), plan.rule_lhs(rule))).collect(),
            col_of,
            lr,
        }
    }

    pub fn action(&self, state: usize, col: usize) -> Action {
        self.actions[state * self.cols + col]
    }

    /// The rule a state is left by whatever comes next.
    pub fn alone(&self, state: usize) -> Option<usize> {
        let mut rules = (0..self.cols).filter_map(|col| match self.action(state, col) {
            Action::Error => None,
            Action::Reduce(rule) => Some(Some(rule as usize)),
            _ => Some(None),
        });
        let first = rules.next()??;
        rules.all(|rule| rule == Some(first)).then_some(first)
    }
}
