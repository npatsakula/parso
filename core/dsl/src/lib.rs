//! A lexer and a grammar as they are written, as values: what `lexer!`,
//! `grammar!` and `parser!` read out of their tokens, and what a program
//! may build or load from text while it runs.
//!
//! A description is at two levels. The model is what was written, names
//! kept and nothing worked out, and is what is printed. What it lowers
//! to is what the engine in `parso-core` is built from, and the macros
//! emit code from the same.
//!
//! [`text`] reads a description from text, [`handle::Handle`] builds a
//! parser of it and runs it (its module has an example), [`print`](mod@print),
//! [`ebnf`] and [`report`] say it back. `docs/runtime.md` is the guide.

#![forbid(unsafe_code)]
// A refusal is said once, on the way out, and carries its notes: its size
// costs nothing on the way that builds.
#![allow(clippy::result_large_err)]

#[doc(hidden)]
pub mod baked;
pub mod bytes;
pub mod ebnf;
pub mod grammar;
pub mod handle;
pub mod lang;
pub mod lexer;
pub mod parser;
pub mod print;
mod refusal;
pub mod report;
pub mod text;
#[doc(hidden)]
pub mod tree;

/// Where in its source something stands: a byte of it, and which
/// source the byte is of. What the byte means is its maker's: a byte of
/// the text for a description loaded from text, the place of a span in
/// a table for one a macro read. The source is the description's own
/// where it is 0, and the parser its `i`th `use` included where it is
/// `i`: what an included parser is refused for is known to be its and
/// not the includer's, as [`text::EXTENSION`] knows an extension's of
/// the parser extended. Two are equal where they are one place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Pos {
    /// The byte, as the source's maker counts them.
    pub at: u32,
    /// Which source: 0 the description's own, `i` the parser its `i`th
    /// `use` included.
    pub source: u32,
}

/// A [`Pos`] held by a part of a description, which is compared by what
/// it says and not by where it was said: any two are equal, so that two
/// descriptions alike but for their places are equal.
#[derive(Clone, Copy, Debug, Default)]
pub struct At {
    pub at: u32,
    pub source: u32,
}

impl PartialEq for At {
    fn eq(&self, _: &At) -> bool {
        true
    }
}

impl Eq for At {}

impl From<At> for Pos {
    fn from(at: At) -> Pos {
        Pos { at: at.at, source: at.source }
    }
}

/// Why a description is refused, and the part it is refused at: a
/// message, and where the refusal has more to say, what to say at `at`,
/// other places it is about, notes and a help, as
/// [`parso_core::diagnostic`] lays a diagnostic out ([`Error::render`]).
/// A macro says the same as plain lines, `note: …` and `help: …`, and
/// each other place as an error of its own there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub at: Pos,
    pub message: String,
    /// What to say at `at`; empty where the message says it.
    pub label: String,
    /// Other places the refusal is about, each with what to say there.
    pub labels: Vec<(Pos, String)>,
    pub notes: Vec<String>,
    pub help: Option<String>,
}

impl Error {
    pub fn new(at: impl Into<Pos>, message: impl Into<String>) -> Error {
        Error { at: at.into(), message: message.into(), label: String::new(), labels: Vec::new(), notes: Vec::new(), help: None }
    }

    /// The error over `src`, the text a description was loaded from,
    /// whose bytes its places are: each place marked whole, a name, a
    /// string or the character at it.
    pub fn diagnostic<'a>(&'a self, src: &'a str) -> Shown<'a> {
        Shown { error: self, src }
    }

    /// [`Error::diagnostic`] drawn by [`parso_core::diagnostic::render`].
    pub fn render(&self, src: &str, name: &str, config: &parso_core::diagnostic::Config) -> String {
        parso_core::diagnostic::render(&self.diagnostic(src), src, name, config)
    }
}

/// The message, then each note and the help on lines of their own.
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)?;
        for note in &self.notes {
            write!(f, "\nnote: {note}")?;
        }
        if let Some(help) = &self.help {
            write!(f, "\nhelp: {help}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// An [`Error`] over the text it was found in, a
/// [`Diagnostic`](parso_core::diagnostic::Diagnostic).
pub struct Shown<'a> {
    error: &'a Error,
    src: &'a str,
}

impl Shown<'_> {
    /// The bytes of what stands at `at`: a string literal to its closing
    /// quote, a name, or else one character.
    fn span(&self, at: Pos) -> std::ops::Range<usize> {
        let mut start = (at.at as usize).min(self.src.len());
        while !self.src.is_char_boundary(start) {
            start -= 1;
        }
        let rest = &self.src[start..];
        let len = match rest.chars().next() {
            None => 0,
            Some(quote @ ('"' | '\'')) => {
                let mut escaped = false;
                let end = rest.char_indices().skip(1).find(|&(_, c)| {
                    let closes = c == quote && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes
                });
                end.map_or(rest.len(), |(i, c)| i + c.len_utf8())
            }
            Some(c) if c.is_alphanumeric() || c == '_' => {
                rest.char_indices().find(|&(_, c)| !(c.is_alphanumeric() || c == '_')).map_or(rest.len(), |(i, _)| i)
            }
            Some(c) => c.len_utf8(),
        };
        start..start + len
    }
}

impl parso_core::diagnostic::Diagnostic for Shown<'_> {
    fn code(&self) -> Option<&str> {
        Some("parso::refused")
    }
    fn message(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(&self.error.message)
    }
    fn primary(&self) -> Option<parso_core::diagnostic::Label> {
        Some(parso_core::diagnostic::Label::new(self.span(self.error.at), self.error.label.clone()))
    }
    fn labels(&self) -> Vec<parso_core::diagnostic::Label> {
        self.error.labels.iter().map(|(at, said)| parso_core::diagnostic::Label::new(self.span(*at), said.clone())).collect()
    }
    fn notes(&self) -> Vec<std::borrow::Cow<'_, str>> {
        self.error.notes.iter().map(|note| std::borrow::Cow::Borrowed(note.as_str())).collect()
    }
    fn help(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.error.help.as_deref().map(std::borrow::Cow::Borrowed)
    }
}
