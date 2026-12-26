//! How a grammar's refusal becomes an [`Error`]: what was expected, in
//! the grammar's own words or as the lexer's bytes, and what was found.

use crate::counted::{CountedError, HEADER_MOST};
use crate::error::{Error, Expected, Found as Shown};
use crate::lex::{self, LexError};
use crate::modes::ModedLexError;

/// A token the grammar refuses: `expected a, b or c, found `x``, `found`
/// being `None` at the end of input. The [`Error`] keeps every name;
/// its message shows six.
#[cold]
pub fn unexpected<T: Found + ?Sized>(offset: usize, expected: Vec<String>, found: Option<&T>) -> Error {
    Error::unexpected(offset, expected, found.map(Found::found))
}

/// [`unexpected`] where rules stand for some of what was expected:
/// `rules` by their names, a tier said as its rule and each once, or in
/// the words `words` gives a rule, its `label`, among the `tokens`, the
/// rest.
#[cold]
pub fn unexpected_rules<'r, T: Found + ?Sized>(
    offset: usize,
    rules: impl IntoIterator<Item = &'r str>,
    words: impl Fn(&str) -> Option<std::borrow::Cow<'static, str>>,
    tokens: Vec<String>,
    found: Option<&T>,
) -> Error {
    use std::borrow::Cow;
    let (mut names, mut said): (Vec<Cow<'static, str>>, Vec<Cow<'static, str>>) = (Vec::new(), Vec::new());
    for rule in rules {
        let rule = crate::lr::rule_of(rule);
        match words(rule) {
            Some(words) if !said.contains(&words) => said.push(words),
            Some(_) => {}
            None if !names.iter().any(|n| n == rule) => names.push(rule.to_string().into()),
            None => {}
        }
    }
    said.extend(tokens.into_iter().map(Cow::Owned));
    let expected = match names.is_empty() {
        true => Expected::Names(said),
        false => Expected::Rules { rules: names, tokens: said },
    };
    Error::syntax(offset, expected, found.map_or(Shown::End, Found::found))
}

/// What a refusal says a grammar's parts as: of a nonterminal its rule,
/// of a rule the label of its production, of a column the words for
/// it, and of a rule the words a `label` gives it.
pub trait Names {
    fn node(&self, nt: usize) -> std::borrow::Cow<'static, str>;
    /// The production's label, `None` where it has none to say.
    fn label(&self, rule: usize) -> Option<std::borrow::Cow<'static, str>>;
    /// The start rule's nonterminal, as [`Names::node`] says it.
    fn start(&self) -> std::borrow::Cow<'static, str>;
    fn term(&self, col: usize) -> String;
    fn words(&self, rule: &str) -> Option<std::borrow::Cow<'static, str>>;
}

/// The error of a parse refused where `explained` says, at `offset` of
/// the input with `found` there: what was expected, the rules said for
/// some of it, and the rules in progress, each from the byte `start`
/// gives of the token its frame is at. The one way an LR parse's
/// refusal is said, by an emitted parser and by a handle.
#[cold]
pub fn refusal<T: Found + ?Sized>(
    explained: &crate::lr::Explained,
    names: &impl Names,
    start: impl Fn(usize) -> usize,
    offset: usize,
    found: Option<&T>,
) -> Error {
    let crate::lr::Explained { expected, rules, frames } = explained;
    let last = frames.len().wrapping_sub(1);
    let begins = names.start();
    let contexts = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let name = names.node(f.nt);
            crate::error::Context {
                at: Some(start(f.pos)),
                production: crate::lr::said_rule(&name).then(|| names.label(f.rule)).flatten(),
                whole: i == last && crate::lr::whole(&name, f.pos, &begins),
                rule: name,
            }
        })
        .collect();
    let tokens: Vec<String> = expected.iter().filter(|c| !rules.iter().any(|(_, cs)| cs.contains(c))).map(|&c| names.term(c)).collect();
    let error = match rules.is_empty() {
        true => unexpected(offset, tokens, found),
        false => {
            let nodes: Vec<std::borrow::Cow<'static, str>> = rules.iter().map(|(nt, _)| names.node(*nt)).collect();
            unexpected_rules(offset, nodes.iter().map(|n| &**n), |rule| names.words(rule), tokens, found)
        }
    };
    error.with_contexts(contexts)
}

/// A token's text as an error shows it.
pub trait Found {
    fn found(&self) -> Shown;
}

impl Found for str {
    fn found(&self) -> Shown {
        Shown::Text(self.to_string())
    }
}

/// Bytes in hex, the first four of a longer token: `0xd9 0x05 0x68 0x65…`.
/// A token of no bytes is a container's end.
impl Found for [u8] {
    fn found(&self) -> Shown {
        if self.is_empty() {
            return Shown::Named("the end of a container".into());
        }
        let shown: Vec<String> = self.iter().take(4).map(|b| format!("{b:#04x}")).collect();
        Shown::Text(format!("{}{}", shown.join(" "), if self.len() > 4 { "…" } else { "" }))
    }
}

/// A lexer's error as an [`Error`]; `end` is the input's length, where
/// an error that has no offset of its own is.
pub trait Lexing {
    fn into_syntax(self, end: usize) -> Error;
}

/// The lexer's evidence kept: the set of bytes that could have gone on
/// and the byte that stopped it, or the end of input.
impl Lexing for LexError {
    #[cold]
    fn into_syntax(self, _end: usize) -> Error {
        let expected = match self.expected {
            lex::Expected::Bytes(set) => Expected::Bytes(set),
            lex::Expected::Unknown => Expected::Token,
        };
        Error::syntax(self.offset, expected, self.found.map_or(Shown::End, Shown::Byte))
    }
}

impl Lexing for CountedError {
    #[cold]
    fn into_syntax(self, end: usize) -> Error {
        let at = self.offset();
        match self {
            CountedError::Stuck(e) => e.into_syntax(end),
            CountedError::TruncatedBytes { missing, .. } => {
                Error::eof(at, Expected::More { count: usize::try_from(missing).unwrap_or(usize::MAX), unit: "byte", of: "this token's length" })
            }
            CountedError::TruncatedItems { missing, .. } => {
                Error::eof(at, Expected::More { count: usize::try_from(missing).unwrap_or(usize::MAX), unit: "item", of: "this container's count" })
            }
            CountedError::Unclosed { .. } => Error::unclosed(end, "this container", Some(at..at)),
            CountedError::StrayClose { .. } => Error::syntax(at, "a value", "a close of nothing open"),
            CountedError::Overrun { .. } => Error::syntax(at, "a value inside its container", "one past the container's end"),
            CountedError::TooShort { .. } => Error::syntax(at, "a length of its header's bytes at least", "a shorter one"),
            CountedError::TooDeep { limit, .. } => Error::limit(at, "nesting", limit),
            CountedError::HeaderTooLong { .. } => Error::limit(at, "bytes in a token's header", HEADER_MOST),
            CountedError::TooLong => Error::limit(0, "bytes of input", u32::MAX as usize),
        }
    }
}

impl Lexing for ModedLexError {
    #[cold]
    fn into_syntax(self, end: usize) -> Error {
        match self {
            ModedLexError::Stuck(e) => e.into_syntax(end),
            ModedLexError::PopAtBase { offset } => Error::syntax(offset, "a token", "a close of nothing open"),
            ModedLexError::Unclosed { depth } => {
                Error::unclosed(end, if depth == 1 { "1 mode".to_string() } else { format!("{depth} modes") }, None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    #[test]
    fn found_bytes_are_shown_in_hex() {
        let say = |found: &[u8]| unexpected(0, vec!["a value".to_string()], Some(found)).message();
        assert_eq!(say(&[0xc1]), "expected a value, found `0xc1`");
        assert_eq!(say(&[0xd9, 5, b'h', b'e', b'l']), "expected a value, found `0xd9 0x05 0x68 0x65…`");
        assert_eq!(say(&[]), "expected a value, found the end of a container");
        let cut = CountedError::TruncatedBytes { offset: 3, missing: 2 }.into_syntax(9);
        assert!(matches!(cut.kind(), ErrorKind::Eof { expected: Expected::More { count: 2, .. }, .. }));
        assert_eq!(cut.to_string(), "the input ends 2 bytes short of this token's length at byte 3");
    }

    #[test]
    fn lexer_errors_keep_their_offset_and_their_evidence() {
        assert_eq!(LexError::at(4).into_syntax(9).offset(), Some(4));
        let set = lex::ByteSet::range(b'0', b'9');
        let stuck = LexError { offset: 4, expected: lex::Expected::Bytes(set), found: Some(b'x') }.into_syntax(9);
        assert_eq!(stuck.kind(), &ErrorKind::Syntax { expected: Expected::Bytes(set), found: Shown::Byte(b'x'), contexts: vec![] });
        assert_eq!(stuck.to_string(), "syntax error at byte 4: expected '0'..='9', found `x`");
        assert_eq!(ModedLexError::PopAtBase { offset: 2 }.into_syntax(9).offset(), Some(2));
        let open = ModedLexError::Unclosed { depth: 2 }.into_syntax(9);
        assert_eq!((open.offset(), open.message().as_str()), (Some(9), "the input ends inside 2 modes"));
        assert!(matches!(open.kind(), ErrorKind::Eof { .. }));
    }
}
