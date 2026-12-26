//! Diagnostics: an error as a person reads it, with its place in the
//! source drawn.
//!
//! [`Error`] is the cheap error of a read, a pointer wide, its evidence
//! data. A [`Diagnostic`] is what any error says to a person: a
//! [`Severity`], a stable code, a message, a primary [`Label`] on the
//! span it is about, secondary labels on the spans that explain it,
//! notes and a help. [`Error`] is one, and so are the errors of building
//! a lexer or a grammar; a tool's own checks can be too.
//!
//! [`render`] draws one over its source, in the layout of `ariadne`, with
//! no dependency:
//!
//! ```text
//! Error[parso::syntax]: expected ',' or '}', found `]`
//!    ╭─[config.json:3:12]
//!    │
//!  1 │ {
//!    │ ┬
//!    │ ╰── while parsing `object`
//!    ┆
//!  3 │   "port": 80]
//!    │             ┬
//!    │             ╰── expected ',' or '}'
//! ───╯
//! ```
//!
//! The `ariadne` and `miette` features turn any diagnostic into theirs.
//! [`lsp_range`] gives a span as an editor's protocol counts it.
//!
//! ```
//! use parso_core::diagnostic::{render, Config, Diagnostic};
//! use parso_core::error::Error;
//!
//! let src = "port = 70000\n";
//! let e = Error::range(7, 70000, "u16").with_span(7..12).in_field("port");
//! assert_eq!(e.code(), Some("parso::range"));
//! let shown = render(&e, src, "app.toml", &Config::ascii());
//! assert_eq!(shown, "\
//! Error[parso::range]: 70000 does not fit u16
//!    ,-[app.toml:1:8]
//!    |
//!  1 | port = 70000
//!    |        --^--
//!    |          `-- does not fit u16
//!    |
//!    | Note: in `port`
//! ---'
//! ");
//! ```

use crate::error::{line_col, Error, ErrorKind, Expected, Found};
use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::ops::Range;

/// How grave a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "Error",
            Severity::Warning => "Warning",
            Severity::Note => "Note",
        })
    }
}

/// A span of the source in bytes, and what to say under it; the message
/// may be empty, and then the span is only marked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub span: Range<usize>,
    pub message: Cow<'static, str>,
}

impl Label {
    pub fn new(span: Range<usize>, message: impl Into<Cow<'static, str>>) -> Label {
        Label { span, message: message.into() }
    }
}

/// What an error says to a person. Only [`Diagnostic::message`] must be
/// given; the rest has a default of nothing.
pub trait Diagnostic {
    fn severity(&self) -> Severity {
        Severity::Error
    }
    /// A stable name of the kind of diagnostic, `parso::syntax`, for a
    /// tool to match on and a person to look up.
    fn code(&self) -> Option<&str> {
        None
    }
    fn message(&self) -> Cow<'_, str>;
    /// The span the diagnostic is about, with what to say there.
    fn primary(&self) -> Option<Label> {
        None
    }
    /// Other spans that explain it: where what is unclosed opened, where
    /// a name was first given.
    fn labels(&self) -> Vec<Label> {
        Vec::new()
    }
    fn notes(&self) -> Vec<Cow<'_, str>> {
        Vec::new()
    }
    fn help(&self) -> Option<Cow<'_, str>> {
        None
    }
}

impl<D: Diagnostic + ?Sized> Diagnostic for &D {
    fn severity(&self) -> Severity {
        (**self).severity()
    }
    fn code(&self) -> Option<&str> {
        (**self).code()
    }
    fn message(&self) -> Cow<'_, str> {
        (**self).message()
    }
    fn primary(&self) -> Option<Label> {
        (**self).primary()
    }
    fn labels(&self) -> Vec<Label> {
        (**self).labels()
    }
    fn notes(&self) -> Vec<Cow<'_, str>> {
        (**self).notes()
    }
    fn help(&self) -> Option<Cow<'_, str>> {
        (**self).help()
    }
}

impl<D: Diagnostic + ?Sized> Diagnostic for Box<D> {
    fn severity(&self) -> Severity {
        (**self).severity()
    }
    fn code(&self) -> Option<&str> {
        (**self).code()
    }
    fn message(&self) -> Cow<'_, str> {
        (**self).message()
    }
    fn primary(&self) -> Option<Label> {
        (**self).primary()
    }
    fn labels(&self) -> Vec<Label> {
        (**self).labels()
    }
    fn notes(&self) -> Vec<Cow<'_, str>> {
        (**self).notes()
    }
    fn help(&self) -> Option<Cow<'_, str>> {
        (**self).help()
    }
}

impl Diagnostic for Error {
    fn code(&self) -> Option<&str> {
        Some(match self.kind() {
            ErrorKind::Syntax { .. } => "parso::syntax",
            ErrorKind::Eof { .. } => "parso::eof",
            ErrorKind::Type { .. } => "parso::type",
            ErrorKind::Range { .. } => "parso::range",
            ErrorKind::Missing { .. } => "parso::missing",
            ErrorKind::Unknown { .. } => "parso::unknown",
            ErrorKind::Duplicate { .. } => "parso::duplicate",
            ErrorKind::Limit { .. } => "parso::limit",
            ErrorKind::Io { .. } => "parso::io",
            _ => "parso::custom",
        })
    }

    /// The message without the rules it was in: those are a label and
    /// a note.
    fn message(&self) -> Cow<'_, str> {
        Cow::Owned(Error::message_alone(self))
    }

    fn primary(&self) -> Option<Label> {
        let span = self.span()?;
        let said: Cow<'static, str> = match self.kind() {
            ErrorKind::Syntax { expected: Expected::Token, found, .. } => format!("no token starts with {found}").into(),
            ErrorKind::Syntax { expected, .. } => format!("expected {expected}").into(),
            ErrorKind::Eof { expected: Expected::More { .. }, .. } => "the input ends here".into(),
            ErrorKind::Eof { expected: Expected::Names(names), .. } if names.is_empty() => "the input ends here".into(),
            ErrorKind::Eof { expected, .. } => format!("expected {expected}").into(),
            ErrorKind::Type { expected, .. } => format!("expected {expected}").into(),
            ErrorKind::Range { target, .. } => format!("does not fit {target}").into(),
            ErrorKind::Missing { field } => format!("no `{field}` in this").into(),
            ErrorKind::Unknown { what, .. } => format!("unknown {what}").into(),
            ErrorKind::Duplicate { .. } => "given again here".into(),
            ErrorKind::Limit { limit, .. } => format!("past the limit of {limit}").into(),
            _ => "".into(),
        };
        Some(Label { span, message: said })
    }

    fn labels(&self) -> Vec<Label> {
        match self.kind() {
            ErrorKind::Eof { open: Some(open), .. } => {
                open.at.clone().map(|at| Label::new(at, format!("{} opened here", open.what))).into_iter().collect()
            }
            ErrorKind::Duplicate { first: Some(first), .. } => vec![Label::new(first.clone(), "first given here")],
            // The innermost rule it was in, where it began, unless that is
            // the input as a whole or where the error is; the others are
            // the note's.
            ErrorKind::Syntax { contexts, .. } => contexts
                .iter()
                .find(|c| !c.whole)
                .and_then(|c| c.at.filter(|&at| Some(at) != self.offset()).map(|at| Label::new(at..at, format!("in this {}", c.named()))))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn notes(&self) -> Vec<Cow<'_, str>> {
        let mut notes = Vec::new();
        if let Some(said) = self.parsing(usize::MAX) {
            notes.push(Cow::Owned(said));
        }
        if let ErrorKind::Eof { open: Some(open), .. } = self.kind()
            && open.at.is_none()
        {
            notes.push(Cow::Owned(format!("{} is still open", open.what)));
        }
        let path = self.path_said();
        if !path.is_empty() {
            notes.push(Cow::Owned(format!("in `{path}`")));
        }
        notes
    }

    fn help(&self) -> Option<Cow<'_, str>> {
        if let Some(help) = self.help_text() {
            return Some(Cow::Borrowed(help));
        }
        match self.kind() {
            ErrorKind::Unknown { nearest: Some(near), .. } => Some(Cow::Owned(format!("did you mean `{near}`?"))),
            ErrorKind::Syntax { found: Found::End, .. } | ErrorKind::Eof { .. } => None,
            _ => None,
        }
    }
}

impl Diagnostic for crate::lex::LexCtorError {
    fn code(&self) -> Option<&str> {
        Some("parso::lexer")
    }
    fn message(&self) -> Cow<'_, str> {
        Cow::Owned(self.to_string())
    }
}

impl<Nt: fmt::Display, Pr: fmt::Display, Nd: fmt::Display> Diagnostic for crate::cfg::CfgError<Nt, Pr, Nd> {
    fn code(&self) -> Option<&str> {
        Some("parso::grammar")
    }
    fn message(&self) -> Cow<'_, str> {
        Cow::Owned(self.to_string())
    }
}

impl Diagnostic for crate::cfg::AmbiguityError {
    fn code(&self) -> Option<&str> {
        Some("parso::ambiguity")
    }
    fn message(&self) -> Cow<'_, str> {
        Cow::Owned(self.to_string())
    }
}

/// An ambiguity check's outcome: an ambiguous or empty language is an
/// error, a search cut short a warning, and a clean one a note.
impl<Ex: fmt::Debug, Pn: fmt::Debug> Diagnostic for crate::cfg::Ambiguity<Ex, Pn> {
    fn severity(&self) -> Severity {
        use crate::cfg::Ambiguity;
        match self {
            Ambiguity::EmptyLang | Ambiguity::Ambiguous(_) => Severity::Error,
            Ambiguity::Inconclusive { .. } => Severity::Warning,
            Ambiguity::SeemsUnambiguous => Severity::Note,
        }
    }
    fn code(&self) -> Option<&str> {
        Some("parso::ambiguity")
    }
    fn message(&self) -> Cow<'_, str> {
        use crate::cfg::Ambiguity;
        Cow::Owned(match self {
            Ambiguity::EmptyLang => "the start rule derives no string".to_string(),
            Ambiguity::Ambiguous(witness) => format!("{witness:?} parses two ways"),
            Ambiguity::SeemsUnambiguous => "no ambiguity up to the bound".to_string(),
            Ambiguity::Inconclusive { reached } => format!("no ambiguity up to {reached} tokens, and longer strings unchecked"),
        })
    }
}

impl<Nd: fmt::Display, Nt: fmt::Display, Pr: fmt::Display> Diagnostic for crate::cfg::PrintError<Nd, Nt, Pr> {
    fn code(&self) -> Option<&str> {
        Some("parso::print")
    }
    fn message(&self) -> Cow<'_, str> {
        Cow::Owned(self.to_string())
    }
}

/// Diagnostics in the order they were found, or sorted by where they are.
#[derive(Debug, Clone)]
pub struct Diagnostics<D = Error> {
    items: Vec<D>,
}

impl<D> Default for Diagnostics<D> {
    fn default() -> Self {
        Diagnostics { items: Vec::new() }
    }
}

impl<D: Diagnostic> Diagnostics<D> {
    pub fn new() -> Self {
        Diagnostics { items: Vec::new() }
    }
    pub fn push(&mut self, diagnostic: D) {
        self.items.push(diagnostic);
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, D> {
        self.items.iter()
    }
    /// Whether any is an [`Severity::Error`].
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|d| d.severity() == Severity::Error)
    }
    /// Sorted by the start of their primary spans, those at no byte
    /// last; the order found kept among equals.
    pub fn sort(&mut self) {
        self.items.sort_by_key(|d| d.primary().map_or(usize::MAX, |l| l.span.start));
    }
    /// Each rendered, one after another.
    pub fn render(&self, src: &str, name: &str, config: &Config) -> String {
        self.items.iter().map(|d| render(d, src, name, config)).collect::<Vec<_>>().join("\n")
    }
    pub fn into_vec(self) -> Vec<D> {
        self.items
    }
}

impl<D> From<Vec<D>> for Diagnostics<D> {
    fn from(items: Vec<D>) -> Self {
        Diagnostics { items }
    }
}

impl<D> FromIterator<D> for Diagnostics<D> {
    fn from_iter<I: IntoIterator<Item = D>>(iter: I) -> Self {
        Diagnostics { items: iter.into_iter().collect() }
    }
}

impl<D> Extend<D> for Diagnostics<D> {
    fn extend<I: IntoIterator<Item = D>>(&mut self, iter: I) {
        self.items.extend(iter);
    }
}

impl<D> IntoIterator for Diagnostics<D> {
    type Item = D;
    type IntoIter = std::vec::IntoIter<D>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a, D> IntoIterator for &'a Diagnostics<D> {
    type Item = &'a D;
    type IntoIter = std::slice::Iter<'a, D>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

/// A place as an editor's protocol counts it: the line from 0 and the
/// character in UTF-16 code units from 0, as LSP's `Position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// A span as LSP's `Range`: its start and its end, the end not in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LspRange {
    pub start: Position,
    pub end: Position,
}

/// `span` of `src` as LSP counts it, to fill an `lsp_types::Range`.
pub fn lsp_range(src: &[u8], span: Range<usize>) -> LspRange {
    let at = |offset| {
        let lc = line_col(src, offset);
        Position { line: (lc.line - 1) as u32, character: lc.utf16 as u32 }
    };
    LspRange { start: at(span.start), end: at(span.end.max(span.start)) }
}

/// How [`render`] draws: in box-drawing characters or in ASCII, and in
/// colour or not. The default is Unicode without colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub color: bool,
    pub unicode: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { color: false, unicode: true }
    }
}

impl Config {
    /// ASCII without colour, for a log or a terminal that has neither.
    pub fn ascii() -> Config {
        Config { color: false, unicode: false }
    }
}

/// The characters a drawing is made of.
struct Glyphs {
    hbar: char,
    vbar: char,
    vbreak: char,
    ltop: char,
    lbot: char,
    lmid: char,
    rarrow: char,
    under: char,
    anchor: char,
    close: char,
}

const UNICODE: Glyphs = Glyphs {
    hbar: '─',
    vbar: '│',
    vbreak: '┆',
    ltop: '╭',
    lbot: '╰',
    lmid: '├',
    rarrow: '▶',
    under: '─',
    anchor: '┬',
    close: '╯',
};

const ASCII: Glyphs = Glyphs {
    hbar: '-',
    vbar: '|',
    vbreak: ':',
    ltop: ',',
    lbot: '`',
    lmid: '|',
    rarrow: '>',
    under: '-',
    anchor: '^',
    close: '\'',
};

/// A tab is drawn four wide, so what is under it lines up.
const TAB: usize = 4;

/// A label placed in the source: its lines and columns.
struct Placed {
    message: String,
    primary: bool,
    /// Line index from 0, of its first byte and of its last.
    first: usize,
    last: usize,
    /// Columns on its first line, the end not in it, at least one wide;
    /// for a label of many lines, to the end of its first line.
    from: usize,
    to: usize,
}

impl Placed {
    fn multiline(&self) -> bool {
        self.last > self.first
    }
    fn anchor(&self) -> usize {
        self.from + (self.to - self.from - 1) / 2
    }
}

/// The source as lines: where each starts.
struct Lines<'a> {
    src: &'a [u8],
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(src: &'a [u8]) -> Self {
        let mut starts = vec![0];
        starts.extend(src.iter().enumerate().filter(|&(_, &b)| b == b'\n').map(|(i, _)| i + 1));
        Lines { src, starts }
    }
    /// The line a byte is on; a byte past the end is on the last.
    fn of(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset).saturating_sub(1)
    }
    /// A line's bytes, its end of line not among them.
    fn bytes(&self, line: usize) -> &'a [u8] {
        let start = self.starts[line];
        let end = self.starts.get(line + 1).map_or(self.src.len(), |&next| next - 1);
        let bytes = &self.src[start..end.max(start)];
        bytes.strip_suffix(b"\r").unwrap_or(bytes)
    }
    /// A line as it is drawn: tabs four wide, a byte not UTF-8 `�`.
    fn text(&self, line: usize) -> String {
        String::from_utf8_lossy(self.bytes(line)).replace('\t', &" ".repeat(TAB))
    }
    /// The column of byte `offset` of `line`, drawn: the characters
    /// wholly before it, or with `up` those begun before it.
    fn column(&self, line: usize, offset: usize, up: bool) -> usize {
        let bytes = self.bytes(line);
        let offset = offset.saturating_sub(self.starts[line]).min(bytes.len());
        let mut column = 0;
        let mut at = 0;
        for chunk in bytes.utf8_chunks() {
            for c in chunk.valid().chars() {
                let end = at + c.len_utf8();
                if end > offset && !(up && at < offset) {
                    return column;
                }
                column += if c == '\t' { TAB } else { 1 };
                at = end;
            }
            for _ in chunk.invalid() {
                if at >= offset {
                    return column;
                }
                column += 1;
                at += 1;
            }
        }
        column
    }
}

/// `diag` drawn over `src`, the text it is about, named `name` in its
/// header: the layout of `ariadne`, a numbered gutter, each label's
/// span underlined with its message on an arrow, a span of many lines
/// bracketed at the left, and the notes and help after.
pub fn render(diag: &(impl Diagnostic + ?Sized), src: &str, name: &str, config: &Config) -> String {
    render_bytes(diag, src.as_bytes(), name, config)
}

/// [`render`] of a source that need not be UTF-8.
pub fn render_bytes(diag: &(impl Diagnostic + ?Sized), src: &[u8], name: &str, config: &Config) -> String {
    let g = if config.unicode { &UNICODE } else { &ASCII };
    let paint = Paint(config.color);
    let lines = Lines::new(src);
    let mut out = String::new();

    let severity = diag.severity();
    let tone = match severity {
        Severity::Error => RED,
        Severity::Warning => YELLOW,
        Severity::Note => CYAN,
    };
    let head = match diag.code() {
        Some(code) => format!("{severity}[{code}]"),
        None => severity.to_string(),
    };
    let _ = writeln!(out, "{}: {}", paint.bold(tone, &head), diag.message());

    let placed: Vec<Placed> = all_labels(diag).into_iter().map(|(l, primary)| place(&lines, l, primary)).collect();

    let mut notes: Vec<(&str, String)> = diag.notes().into_iter().map(|n| ("Note", n.into_owned())).collect();
    if let Some(help) = diag.help() {
        notes.push(("Help", help.into_owned()));
    }

    if placed.is_empty() {
        for (word, note) in &notes {
            let _ = writeln!(out, "  {}: {}", paint.bold(BLUE, word), indent(note, word.len() + 4));
        }
        return out;
    }

    // Lines shown: every label's first and last, and those between a
    // label's of four lines or fewer; a gap of one line is shown too.
    let mut shown: Vec<usize> = Vec::new();
    for p in &placed {
        if p.last - p.first <= 4 {
            shown.extend(p.first..=p.last);
        } else {
            shown.extend([p.first, p.first + 1, p.last - 1, p.last]);
        }
    }
    shown.sort_unstable();
    shown.dedup();
    let mut filled = Vec::new();
    for (i, &line) in shown.iter().enumerate() {
        if i > 0 && line == shown[i - 1] + 2 {
            filled.push(line - 1);
        }
        filled.push(line);
    }
    let shown = filled;

    let width = (shown.last().copied().unwrap_or(0) + 1).to_string().len();
    let pad = " ".repeat(width + 2);
    let bar = paint.dim(&g.vbar.to_string());

    // Labels of many lines each take a slot of the margin.
    let multi: Vec<&Placed> = placed.iter().filter(|p| p.multiline()).collect();
    let margin = if multi.is_empty() { 0 } else { multi.len() + 3 };

    let first = placed.iter().find(|p| p.primary).unwrap_or(&placed[0]);
    let lc = {
        let start = lines.starts[first.first];
        let offset = start + byte_of_column(&lines, first.first, first.from);
        line_col(src, offset)
    };
    let _ = writeln!(
        out,
        "{}{}{}[{name}:{}:{}]",
        " ".repeat(width + 2),
        paint.dim(&g.ltop.to_string()),
        paint.dim(&g.hbar.to_string()),
        lc.line,
        lc.column
    );
    let _ = writeln!(out, "{pad}{bar}");

    let row = |out: &mut String, gutter: &str, body: String| {
        let line = format!("{gutter}{body}");
        let _ = writeln!(out, "{}", line.trim_end());
    };

    for (i, &line) in shown.iter().enumerate() {
        if i > 0 && line > shown[i - 1] + 1 {
            let _ = writeln!(out, "{pad}{}", paint.dim(&g.vbreak.to_string()));
        }
        // The line itself, with the margin's brackets.
        let mut m = String::new();
        if margin > 0 {
            let event = multi.iter().position(|p| p.first == line || p.last == line);
            for (s, p) in multi.iter().enumerate() {
                let c = match event {
                    Some(e) if s == e => {
                        if p.first == line {
                            g.ltop
                        } else {
                            g.lmid
                        }
                    }
                    Some(e) if s > e => g.hbar,
                    _ if p.first < line && line < p.last => g.vbar,
                    _ => ' ',
                };
                m.push(c);
            }
            m.push_str(&match event {
                Some(_) => format!("{}{} ", g.hbar, g.rarrow),
                None => "   ".to_string(),
            });
        }
        let gutter = format!(" {:>width$} {} ", line + 1, bar);
        let tinted: String = paint.tint_margin(&m, &multi, tone);
        row(&mut out, &gutter, format!("{tinted}{}", lines.text(line)));

        // Under it: the margin carried down past labels still open.
        let carried = |closing: Option<usize>, after: usize| -> String {
            let mut m = String::new();
            if margin == 0 {
                return m;
            }
            for (s, p) in multi.iter().enumerate() {
                let c = match closing {
                    Some(e) if s == e => g.lbot,
                    Some(e) if s > e => g.hbar,
                    _ if p.first <= line && line < p.last => g.vbar,
                    _ => ' ',
                };
                m.push(c);
            }
            m.push_str(&" ".repeat(after));
            m
        };
        let gutter = format!("{pad}{bar} ");

        let mut here: Vec<&Placed> = placed.iter().filter(|p| !p.multiline() && p.first == line).collect();
        here.sort_by_key(|p| (p.anchor(), !p.primary));
        if !here.is_empty() {
            let mut under: Vec<char> = Vec::new();
            for p in &here {
                if under.len() < p.to {
                    under.resize(p.to, ' ');
                }
                for c in &mut under[p.from..p.to] {
                    if *c == ' ' {
                        *c = g.under;
                    }
                }
            }
            let mut text = String::new();
            let mut col = 0;
            for p in &here {
                // Each label's underline in its own colour.
                if p.from >= col {
                    text.push_str(&" ".repeat(p.from - col));
                    let mut seg: String = under[p.from..p.to].iter().collect();
                    let a = p.anchor() - p.from;
                    seg = seg.chars().enumerate().map(|(i, c)| if i == a { g.anchor } else { c }).collect();
                    text.push_str(&paint.fg(label_tone(p, tone), &seg));
                    col = p.to;
                } else if p.anchor() >= col {
                    text.push_str(&" ".repeat(p.anchor() - col));
                    text.push_str(&paint.fg(label_tone(p, tone), &g.anchor.to_string()));
                    col = p.anchor() + 1;
                }
            }
            row(&mut out, &gutter, format!("{}{text}", carried(None, 3)));
            // Each message on its own row, the rightmost first, the
            // anchors to its left carried down.
            let said: Vec<&&Placed> = here.iter().filter(|p| !p.message.is_empty()).collect();
            for (k, p) in said.iter().enumerate().rev() {
                let mut text = String::new();
                let mut col = 0;
                for q in &said[..k] {
                    if q.anchor() >= col {
                        text.push_str(&" ".repeat(q.anchor() - col));
                        text.push_str(&paint.fg(label_tone(q, tone), &g.vbar.to_string()));
                        col = q.anchor() + 1;
                    }
                }
                text.push_str(&" ".repeat(p.anchor().saturating_sub(col)));
                let arrow = format!("{}{}{}", g.lbot, g.hbar, g.hbar);
                text.push_str(&paint.fg(label_tone(p, tone), &arrow));
                text.push(' ');
                text.push_str(&indent(&p.message, width + 6 + margin + p.anchor() + 4));
                row(&mut out, &gutter, format!("{}{text}", carried(None, 3)));
            }
        }
        // A label of many lines that ends here says its message now.
        for (s, p) in multi.iter().enumerate() {
            if p.last == line {
                let arrow: String = std::iter::repeat_n(g.hbar, 3).collect();
                let m = carried(Some(s), 0);
                let body = format!("{m}{arrow} {}", indent(&p.message, width + 4 + margin + 1));
                row(&mut out, &gutter, paint.tint_margin(&body, &multi, tone));
            }
        }
    }

    if !notes.is_empty() {
        let _ = writeln!(out, "{pad}{bar}");
        for (word, note) in &notes {
            let _ = writeln!(out, "{pad}{bar} {}: {}", paint.bold(BLUE, word), indent(note, width + 5 + word.len() + 2));
        }
    }
    let close: String = std::iter::repeat_n(g.hbar, width + 2).chain([g.close]).collect();
    let _ = writeln!(out, "{}", paint.dim(&close));
    out
}

/// The byte of `line` that column `column` starts at.
fn byte_of_column(lines: &Lines<'_>, line: usize, column: usize) -> usize {
    let bytes = lines.bytes(line);
    (0..=bytes.len()).find(|&b| lines.column(line, lines.starts[line] + b, false) >= column).unwrap_or(bytes.len())
}

fn place(lines: &Lines<'_>, label: Label, primary: bool) -> Placed {
    let len = lines.src.len();
    let start = label.span.start.min(len);
    let end = label.span.end.clamp(start, len);
    let first = lines.of(start);
    // The last byte in it; a span at no byte is at its start.
    let last = if end > start { lines.of(end - 1) } else { first };
    let from = lines.column(first, start, false);
    let to = if last > first {
        lines.column(first, usize::MAX, true).max(from + 1)
    } else {
        lines.column(first, end, true).max(from + 1)
    };
    Placed { message: label.message.into_owned(), primary, first, last, from, to }
}

/// A text of many lines, those after the first indented by `by`.
fn indent(text: &str, by: usize) -> String {
    text.replace('\n', &format!("\n{}", " ".repeat(by)))
}

fn label_tone(p: &Placed, tone: &'static str) -> &'static str {
    if p.primary { tone } else { BLUE }
}

const RED: &str = "\x1b[31m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";
const BLUE: &str = "\x1b[34m";
const RESET: &str = "\x1b[0m";

/// Colour where asked for, nothing where not.
#[derive(Clone, Copy)]
struct Paint(bool);

impl Paint {
    fn fg(self, tone: &str, text: &str) -> String {
        if self.0 && !text.trim().is_empty() { format!("{tone}{text}{RESET}") } else { text.to_string() }
    }
    fn bold(self, tone: &str, text: &str) -> String {
        if self.0 { format!("\x1b[1m{tone}{text}{RESET}") } else { text.to_string() }
    }
    fn dim(self, text: &str) -> String {
        if self.0 { format!("\x1b[2m{text}{RESET}") } else { text.to_string() }
    }
    /// The margin of labels of many lines in their colour.
    fn tint_margin(self, text: &str, multi: &[&Placed], tone: &'static str) -> String {
        match multi.first() {
            Some(p) if self.0 => {
                let n = multi.len() + 3;
                let cut = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
                format!("{}{}", self.fg(label_tone(p, tone), &text[..cut]), &text[cut..])
            }
            _ => text.to_string(),
        }
    }
}

/// All of a diagnostic's labels, the primary first, with which it is.
fn all_labels(diag: &(impl Diagnostic + ?Sized)) -> Vec<(Label, bool)> {
    let mut labels: Vec<(Label, bool)> = diag.primary().into_iter().map(|l| (l, true)).collect();
    labels.extend(diag.labels().into_iter().map(|l| (l, false)));
    labels
}

/// `diag` as an `ariadne::Report` over the source named `name`, its
/// spans in bytes; written with `report.write((name, Source::from(src)), out)`.
#[cfg(feature = "ariadne")]
pub fn to_ariadne<'a>(diag: &(impl Diagnostic + ?Sized), name: &'a str) -> ariadne::Report<'a, (&'a str, Range<usize>)> {
    let kind = match diag.severity() {
        Severity::Error => ariadne::ReportKind::Error,
        Severity::Warning => ariadne::ReportKind::Warning,
        Severity::Note => ariadne::ReportKind::Advice,
    };
    let at = diag.primary().map_or(0..0, |l| l.span);
    let mut report = ariadne::Report::build(kind, (name, at))
        .with_config(ariadne::Config::default().with_index_type(ariadne::IndexType::Byte))
        .with_message(diag.message());
    if let Some(code) = diag.code() {
        report = report.with_code(code);
    }
    for (label, primary) in all_labels(diag) {
        let mut l = ariadne::Label::new((name, label.span));
        if !label.message.is_empty() {
            l = l.with_message(label.message);
        }
        if primary {
            l = l.with_priority(1);
        }
        report = report.with_label(l);
    }
    for note in diag.notes() {
        report = report.with_note(note);
    }
    if let Some(help) = diag.help() {
        report = report.with_help(help);
    }
    report.finish()
}

/// A diagnostic as `miette` reports one: its words, labels and source
/// taken whole, so it outlives what it was made of.
#[cfg(feature = "miette")]
#[derive(Debug)]
pub struct MietteReport {
    message: String,
    code: Option<String>,
    severity: Severity,
    help: Option<String>,
    labels: Vec<miette::LabeledSpan>,
    source: miette::NamedSource<String>,
}

/// `diag` over `src`, named `name`, as a `miette::Diagnostic`; its notes
/// go before its help, `miette` having no notes of its own.
#[cfg(feature = "miette")]
pub fn to_miette(diag: &(impl Diagnostic + ?Sized), src: impl Into<String>, name: &str) -> MietteReport {
    let labels = all_labels(diag)
        .into_iter()
        .map(|(l, primary)| {
            let message = (!l.message.is_empty()).then(|| l.message.into_owned());
            match primary {
                true => miette::LabeledSpan::new_primary_with_span(message, l.span),
                false => miette::LabeledSpan::new_with_span(message, l.span),
            }
        })
        .collect();
    let mut help: Vec<String> = diag.notes().into_iter().map(|n| format!("note: {n}")).collect();
    help.extend(diag.help().map(Cow::into_owned));
    MietteReport {
        message: diag.message().into_owned(),
        code: diag.code().map(str::to_string),
        severity: diag.severity(),
        help: (!help.is_empty()).then(|| help.join("\n")),
        labels,
        source: miette::NamedSource::new(name, src.into()),
    }
}

#[cfg(feature = "miette")]
impl fmt::Display for MietteReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(feature = "miette")]
impl std::error::Error for MietteReport {}

#[cfg(feature = "miette")]
impl miette::Diagnostic for MietteReport {
    fn code<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.code.as_ref().map(|c| Box::new(c) as Box<dyn fmt::Display>)
    }
    fn severity(&self) -> Option<miette::Severity> {
        Some(match self.severity {
            Severity::Error => miette::Severity::Error,
            Severity::Warning => miette::Severity::Warning,
            Severity::Note => miette::Severity::Advice,
        })
    }
    fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.help.as_ref().map(|h| Box::new(h) as Box<dyn fmt::Display>)
    }
    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        Some(&self.source)
    }
    fn labels(&self) -> Option<Box<dyn Iterator<Item = miette::LabeledSpan> + '_>> {
        Some(Box::new(self.labels.iter().cloned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Context, Open};

    fn unicode(d: &impl Diagnostic, src: &str) -> String {
        render(d, src, "in.txt", &Config::default())
    }

    #[test]
    fn an_error_says_its_code_message_and_labels() {
        let e = Error::syntax(9, Expected::Names(vec!["')'".into()]), Found::Text(";".into())).with_span(9..10);
        assert_eq!(e.code(), Some("parso::syntax"));
        assert_eq!(Diagnostic::message(&e), "expected ')', found `;`");
        assert_eq!(e.primary(), Some(Label::new(9..10, "expected ')'")));
        let d = Error::duplicate(12, "key", "a");
        let ErrorKind::Duplicate { .. } = d.kind() else { unreachable!() };
        let mut d = d;
        if let ErrorKind::Duplicate { first, .. } = d.kind_mut() {
            *first = Some(1..2);
        }
        assert_eq!(d.labels(), [Label::new(1..2, "first given here")]);
        let u = Error::unknown_among(0, "field", "hots", &["host", "port"]);
        assert_eq!(u.help().as_deref(), Some("did you mean `host`?"));
        let open = Error::new(ErrorKind::Eof {
            expected: Expected::Names(vec![]),
            open: Some(Open { what: "element `a`".into(), at: Some(0..3) }),
        })
        .with_span(3..3);
        assert_eq!(open.labels(), [Label::new(0..3, "element `a` opened here")]);
    }

    #[test]
    fn one_label_on_one_line() {
        let src = "{\n  \"port\": 80]\n}\n";
        let at = src.find(']').unwrap();
        let e = Error::syntax(at, Expected::Names(vec!["','".into(), "'}'".into()]), Found::Text("]".into())).with_span(at..at + 1);
        assert_eq!(
            unicode(&e, src),
            "\
Error[parso::syntax]: expected ',' or '}', found `]`
   ╭─[in.txt:2:13]
   │
 2 │   \"port\": 80]
   │             ┬
   │             ╰── expected ',' or '}'
───╯
"
        );
    }

    #[test]
    fn labels_on_one_line_each_have_an_arrow() {
        let src = "a = 1, a = 2\n";
        let mut e = Error::duplicate(7, "key", "a").with_span(7..8);
        if let ErrorKind::Duplicate { first, .. } = e.kind_mut() {
            *first = Some(0..1);
        }
        assert_eq!(
            unicode(&e, src),
            "\
Error[parso::duplicate]: key `a` given twice
   ╭─[in.txt:1:8]
   │
 1 │ a = 1, a = 2
   │ ┬      ┬
   │ │      ╰── given again here
   │ ╰── first given here
───╯
"
        );
    }

    #[test]
    fn a_label_of_many_lines_is_bracketed() {
        let src = "let x = (\n  1 +\n  2\n;\n";
        let at = src.find(';').unwrap();
        let mut e = Error::syntax(at, Expected::Names(vec!["')'".into()]), Found::Text(";".into())).with_span(at..at + 1);
        if let ErrorKind::Syntax { contexts, .. } = e.kind_mut() {
            contexts.push(Context::new("call", None));
        }
        struct Spanning(Error);
        impl Diagnostic for Spanning {
            fn message(&self) -> Cow<'_, str> {
                Diagnostic::message(&self.0)
            }
            fn primary(&self) -> Option<Label> {
                self.0.primary()
            }
            fn labels(&self) -> Vec<Label> {
                vec![Label::new(8..19, "this group")]
            }
            fn notes(&self) -> Vec<Cow<'_, str>> {
                self.0.notes()
            }
        }
        assert_eq!(
            unicode(&Spanning(e), src),
            "\
Error: expected ')', found `;`
   ╭─[in.txt:4:1]
   │
 1 │ ╭─▶ let x = (
 2 │ │     1 +
 3 │ ├─▶   2
   │ ╰─── this group
 4 │     ;
   │     ┬
   │     ╰── expected ')'
   │
   │ Note: while parsing `call`
───╯
"
        );
    }

    #[test]
    fn columns_count_characters_and_tabs() {
        // `é` is two bytes and one column, `𝄞` four and one, a tab four.
        let src = "é𝄞\tx = 1\n";
        let at = src.find('x').unwrap();
        let e = Error::unknown(at, "key", "x").with_span(at..at + 1);
        assert_eq!(
            render(&e, src, "u.toml", &Config::ascii()),
            "\
Error[parso::unknown]: unknown key `x`
   ,-[u.toml:1:4]
   |
 1 | é𝄞    x = 1
   |       ^
   |       `-- unknown key
---'
"
        );
    }

    #[test]
    fn far_lines_are_cut_and_near_ones_kept() {
        let src = "a\nb\nc\nd\ne\nf\n";
        let mut e = Error::duplicate(10, "key", "f").with_span(10..11);
        if let ErrorKind::Duplicate { first, .. } = e.kind_mut() {
            *first = Some(0..1);
        }
        let shown = unicode(&e, src);
        assert!(shown.contains(" 1 │ a\n"), "{shown}");
        assert!(shown.contains("   ┆\n 6 │ f\n"), "{shown}");
        let mut near = Error::duplicate(4, "key", "c").with_span(4..5);
        if let ErrorKind::Duplicate { first, .. } = near.kind_mut() {
            *first = Some(0..1);
        }
        let shown = unicode(&near, src);
        assert!(shown.contains(" 1 │ a\n   │ ┬\n   │ ╰── first given here\n 2 │ b\n 3 │ c\n"), "{shown}");
    }

    #[test]
    fn colour_only_when_asked() {
        let e = Error::range(0, 300, "u8").with_span(0..3);
        let plain = render(&e, "300", "n", &Config::default());
        assert!(!plain.contains('\x1b'));
        let coloured = render(&e, "300", "n", &Config { color: true, unicode: true });
        assert!(coloured.contains("\x1b[31m"), "{coloured:?}");
        assert_eq!(strip(&coloured), plain);
    }

    fn strip(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c == '\x1b' {
                for c in it.by_ref() {
                    if c == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn no_span_no_drawing() {
        let e = Error::custom("the writer refused");
        assert_eq!(unicode(&e, ""), "Error[parso::custom]: the writer refused\n");
        let lex = crate::lex::LexCtorError::Nullable;
        assert_eq!(unicode(&lex, ""), "Error[parso::lexer]: whitespace or token regex is nullable\n");
    }

    #[test]
    fn an_lsp_range_counts_utf16() {
        let src = "a\n𝄞b = 1".as_bytes();
        let b = "a\n𝄞".len();
        assert_eq!(
            lsp_range(src, b..b + 1),
            LspRange { start: Position { line: 1, character: 2 }, end: Position { line: 1, character: 3 } }
        );
    }

    #[cfg(feature = "ariadne")]
    #[test]
    fn ariadne_draws_the_same_labels() {
        let src = "a = 1, a = 2\n";
        let mut e = Error::duplicate(7, "key", "a").with_span(7..8);
        if let ErrorKind::Duplicate { first, .. } = e.kind_mut() {
            *first = Some(0..1);
        }
        let mut out = Vec::new();
        to_ariadne(&e, "in.txt")
            .write(("in.txt", ariadne::Source::from(src)), &mut out)
            .unwrap();
        let out = strip(&String::from_utf8(out).unwrap());
        for part in ["[parso::duplicate] Error: key `a` given twice", "in.txt:1:8", "given again here", "first given here"] {
            assert!(out.contains(part), "{part}\n{out}");
        }
    }

    #[cfg(feature = "miette")]
    #[test]
    fn miette_has_the_code_labels_and_source() {
        use miette::Diagnostic as _;
        let e = Error::unknown_among(4, "field", "hots", &["host"]).with_span(4..8).in_field("server");
        let m = to_miette(&e, "x = hots", "in.toml");
        assert_eq!(m.to_string(), "unknown field `hots`, perhaps `host`");
        assert_eq!(m.code().unwrap().to_string(), "parso::unknown");
        assert_eq!(m.help().unwrap().to_string(), "note: in `server`\ndid you mean `host`?");
        let labels: Vec<_> = m.labels().unwrap().collect();
        assert_eq!((labels[0].offset(), labels[0].len(), labels[0].primary()), (4, 4, true));
        assert!(m.source_code().is_some());
    }

    #[test]
    fn diagnostics_sort_by_place() {
        let mut all = Diagnostics::new();
        all.push(Error::missing(9, "b"));
        all.push(Error::custom("anywhere"));
        all.push(Error::missing(2, "a"));
        all.sort();
        let order: Vec<String> = all.iter().map(|d| Error::message(d)).collect();
        assert_eq!(order, ["missing field `a`", "missing field `b`", "anywhere"]);
        assert!(all.has_errors());
    }
}
