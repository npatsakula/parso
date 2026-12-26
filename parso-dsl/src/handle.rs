//! A parser built of a description while a program runs: what
//! `parser!` emits as code, as a value.
//!
//! A handle lexes as the emitted scanner does: the same kinds, numbered
//! as the tokens are declared and a mode's after those of the modes
//! before it, the same spans, and the same error at the same byte. The
//! tokens a grammar ignores are taken out, and an input that ends
//! inside one mode with such a token last, a comment nothing closes, is
//! whole.

use parso_core::counted::CountedEngine;
use parso_core::lex::{ByteLexer, Spanned};
use parso_core::modes::{ModedByteLexer, ModedLexError};
use parso_core::syntax::{Lexing, SyntaxError};

use crate::grammar::Grammar;
use crate::parser::{Parser, Split, Tokens, split};
use crate::Error;

enum Scanner {
    Plain(ByteLexer),
    Moded(ModedByteLexer),
    Counted(CountedEngine),
}

/// The tokens of an input: the kind of each, and where it starts and ends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub kinds: Vec<u32>,
    /// `(start, end)` in bytes.
    pub spans: Vec<(u32, u32)>,
}

pub struct Handle {
    names: Vec<String>,
    scanner: Scanner,
    ignored: Vec<bool>,
}

impl Handle {
    /// A parser's handle. Refused for what `parser!` refuses the
    /// description for, in the same words.
    pub fn build(parser: &Parser) -> Result<Handle, Error> {
        let Split { tokens, grammar, spelling } = split(parser)?;
        Handle::of(&tokens, &grammar, &spelling)
    }

    /// The handle of a lexer and a grammar written apart, as `lexer!`
    /// and `grammar!` take them.
    pub fn from_parts(tokens: &Tokens, grammar: &Grammar) -> Result<Handle, Error> {
        Handle::of(tokens, grammar, &[])
    }

    fn of(tokens: &Tokens, grammar: &Grammar, spelling: &[(char, String)]) -> Result<Handle, Error> {
        let over_cap = |pos| Error::new(pos, "the lexer's automata are over their cap of states");
        let (names, scanner): (Vec<String>, Scanner) = match tokens {
            Tokens::Text(lexer) => {
                let lowered = lexer.lower()?;
                let names = lowered.modes.iter().flat_map(|mode| &mode.tokens).map(|token| token.name.clone()).collect();
                let scanner = match lowered.is_moded() {
                    false => Scanner::Plain(lowered.plain()?.checked.compile_bytes().ok_or_else(|| over_cap(lexer.pos))?),
                    true => Scanner::Moded(lowered.moded()?.checked.compile_bytes().ok_or_else(|| over_cap(lexer.pos))?),
                };
                (names, scanner)
            }
            Tokens::Bytes(lexer) => {
                let lowered = lexer.lower()?;
                let mut names: Vec<String> = lowered.tokens.iter().map(|token| token.name.clone()).collect();
                names.extend(lowered.end.iter().map(|(name, _)| name.clone()));
                let engine = lowered.checked()?.compile().ok_or_else(|| over_cap(lexer.pos))?;
                (names, Scanner::Counted(engine))
            }
        };
        // The grammar is held to what the macro holds it to.
        let lowered = grammar.lower()?;
        let built = lowered.built()?;
        if let Some(refusal) = lowered.refusal(&built.certify(&lowered.start.as_str()), spelling) {
            return Err(refusal);
        }
        if let Some(name) = lowered.token_refs.iter().find(|name| !names.contains(name)) {
            return Err(Error::new(grammar.pos, format!("a rule names `{name}`, which is no rule and no token of the lexer")));
        }
        let mut ignored = vec![false; names.len()];
        for name in &grammar.ignores {
            match names.iter().position(|token| *token == name.name) {
                Some(kind) => ignored[kind] = true,
                None => return Err(Error::new(name.pos, format!("`{}` is no token of the lexer", name.name))),
            }
        }
        Ok(Handle { names, scanner, ignored })
    }

    /// The tokens' names, a kind's at its number.
    pub fn kinds(&self) -> &[String] {
        &self.names
    }

    /// The tokens of `input` the grammar sees.
    pub fn lex(&self, input: &str) -> Result<Scan, SyntaxError> {
        let end = input.len();
        let (tokens, open) = match &self.scanner {
            Scanner::Plain(lexer) => (lexer.lex_str(input).map_err(|e| e.into_syntax(end))?, 0),
            Scanner::Moded(lexer) => lexer.lex_str_open(input).map_err(|e| e.into_syntax(end))?,
            Scanner::Counted(engine) => (engine.lex(input.as_bytes()).map_err(|e| e.into_syntax(end))?, 0),
        };
        self.seen(tokens, open, end)
    }

    /// [`Handle::lex`] of bytes; a lexer over text takes them as UTF-8.
    pub fn lex_bytes(&self, input: &[u8]) -> Result<Scan, SyntaxError> {
        match &self.scanner {
            Scanner::Counted(engine) => {
                let tokens = engine.lex(input).map_err(|e| e.into_syntax(input.len()))?;
                self.seen(tokens, 0, input.len())
            }
            _ => match std::str::from_utf8(input) {
                Ok(text) => self.lex(text),
                Err(e) => Err(SyntaxError { offset: e.valid_up_to(), message: "the input is not UTF-8".to_string() }),
            },
        }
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
