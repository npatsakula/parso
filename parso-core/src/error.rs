//! The one error type of every reader: what went wrong, of what kind,
//! where in the input, and in which field.
//!
//! An [`Error`] is a pointer wide, so that `Result<(), Error>` is one
//! word and `Result<u64, Error>` two, and a read that succeeds carries
//! nothing of it. Everything an error says is built where it is made,
//! on the error's own path: a derive names the field a value was read
//! into only when that read failed, by [`Error::in_field`] in a
//! `map_err`.
//!
//! ```
//! use parso_core::error::{Error, ErrorKind};
//!
//! let e = Error::at(ErrorKind::Range, 19, "70000 does not fit u16").in_field("port").in_index(2).in_field("servers");
//! assert_eq!(e.kind(), ErrorKind::Range);
//! assert_eq!(e.to_string(), "at `servers[2].port`: 70000 does not fit u16 (byte 19)");
//! let src = b"[[servers]]\nport = 70000\n";
//! assert_eq!(e.line_col(src).map(|at| (at.line, at.column)), Some((2, 8)));
//! ```

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

/// What kind of thing went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The input is not in the format: a token the grammar refuses, bytes
    /// no token is, a value malformed in its encoding.
    Syntax,
    /// The input ends inside a value: more of it might have read.
    Truncated,
    /// A value of another kind than the one asked for: a number where a
    /// string was to be.
    Type,
    /// A value of the right kind that does not fit: 300 into a `u8`.
    Range,
    /// A field a struct must have is absent.
    Missing,
    /// A field or variant of a name the type has none of, where unknown
    /// names are refused.
    Unknown,
    /// A field, key or attribute given twice.
    Duplicate,
    /// A limit of the reader's: nesting too deep, a value too long.
    Limit,
    /// What a hand-written read or write says, or a writer's refusal.
    Custom,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorKind::Syntax => "syntax error",
            ErrorKind::Truncated => "unexpected end of input",
            ErrorKind::Type => "wrong type",
            ErrorKind::Range => "out of range",
            ErrorKind::Missing => "missing field",
            ErrorKind::Unknown => "unknown name",
            ErrorKind::Duplicate => "given twice",
            ErrorKind::Limit => "over a limit",
            ErrorKind::Custom => "error",
        })
    }
}

/// One step of the path to a value: a field or key by name, or an item
/// of a sequence by its index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Segment {
    Field(Cow<'static, str>),
    Index(usize),
}

/// Why a read or a write failed. See the [module](self).
#[derive(Clone, PartialEq, Eq)]
pub struct Error(Box<Inner>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inner {
    kind: ErrorKind,
    span: Option<Range<usize>>,
    /// The message; empty where `expected` and `found` say it.
    what: String,
    expected: Vec<Cow<'static, str>>,
    found: Option<String>,
    /// Outermost first.
    path: Vec<Segment>,
}

/// `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// An error of `kind` at no byte of the input.
    #[cold]
    pub fn new(kind: ErrorKind, what: impl Into<String>) -> Error {
        Error(Box::new(Inner {
            kind,
            span: None,
            what: what.into(),
            expected: Vec::new(),
            found: None,
            path: Vec::new(),
        }))
    }

    /// An error of `kind` at the byte `offset`.
    #[cold]
    pub fn at(kind: ErrorKind, offset: usize, what: impl Into<String>) -> Error {
        Error::new(kind, what).with_span(offset..offset)
    }

    /// An error at no byte of the input, as a hand-written `Read`
    /// refuses a value it was given whole, or a writer what it was given.
    #[cold]
    pub fn custom(what: impl Into<String>) -> Error {
        Error::new(ErrorKind::Custom, what)
    }

    /// Input that is not in the format, at the byte `offset`.
    #[cold]
    pub fn syntax(offset: usize, what: impl Into<String>) -> Error {
        Error::at(ErrorKind::Syntax, offset, what)
    }

    /// A token the grammar refuses at `offset`, `found` being its text
    /// as shown, and `None` at the end of input, which is
    /// [`ErrorKind::Truncated`]: `expected a, b or c, found x`.
    #[cold]
    pub fn unexpected<S: Into<Cow<'static, str>>>(
        offset: usize,
        expected: impl IntoIterator<Item = S>,
        found: Option<String>,
    ) -> Error {
        let kind = if found.is_some() { ErrorKind::Syntax } else { ErrorKind::Truncated };
        let mut e = Error::at(kind, offset, String::new());
        e.0.expected = expected.into_iter().map(Into::into).collect();
        e.0.found = found;
        e
    }

    /// A value of another kind than `expected`, at `offset`:
    /// `expected a string, found a number`.
    #[cold]
    pub fn mismatch(offset: usize, expected: impl Into<Cow<'static, str>>, found: impl Into<String>) -> Error {
        let mut e = Error::at(ErrorKind::Type, offset, String::new());
        e.0.expected = vec![expected.into()];
        e.0.found = Some(found.into());
        e
    }

    /// A struct read without its field `name`: `missing field `name``.
    #[cold]
    pub fn missing(offset: usize, name: &str) -> Error {
        Error::at(ErrorKind::Missing, offset, format!("missing field `{name}`"))
    }

    /// The same error with `span` for where it is.
    #[cold]
    pub fn with_span(mut self, span: Range<usize>) -> Error {
        self.0.span = Some(span);
        self
    }

    /// The same error of another kind.
    #[cold]
    pub fn with_kind(mut self, kind: ErrorKind) -> Error {
        self.0.kind = kind;
        self
    }

    /// The same error inside the field or key `name`: what a derive says
    /// of the field it read when that read failed.
    #[cold]
    #[inline(never)]
    pub fn in_field(mut self, name: impl Into<Cow<'static, str>>) -> Error {
        self.0.path.insert(0, Segment::Field(name.into()));
        self
    }

    /// The same error inside the item `index` of a sequence.
    #[cold]
    #[inline(never)]
    pub fn in_index(mut self, index: usize) -> Error {
        self.0.path.insert(0, Segment::Index(index));
        self
    }

    /// The same error of a text `by` bytes further on, for an input that
    /// was read from past its start.
    #[cold]
    pub fn shifted(mut self, by: usize) -> Error {
        if let Some(span) = &mut self.0.span {
            *span = span.start + by..span.end + by;
        }
        self
    }

    /// What kind of thing went wrong.
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The bytes of the input the error is at, a point where `start ==
    /// end`; `None` for one of no byte.
    pub fn span(&self) -> Option<Range<usize>> {
        self.0.span.clone()
    }

    /// The byte the error is at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        self.0.span.as_ref().map(|span| span.start)
    }

    /// What could have stood where the error is, as the grammar or the
    /// reader names it; all of it, where the message shows six.
    pub fn expected(&self) -> &[Cow<'static, str>] {
        &self.0.expected
    }

    /// What stood there instead, as shown: `None` at the end of input
    /// and where the error does not say.
    pub fn found(&self) -> Option<&str> {
        self.0.found.as_deref()
    }

    /// The fields and indexes to the value the error is in, outermost
    /// first; empty where no reader said.
    pub fn path(&self) -> &[Segment] {
        &self.0.path
    }

    /// The path as written: `servers[2].port`.
    pub fn path_text(&self) -> String {
        let mut out = String::new();
        for segment in &self.0.path {
            match segment {
                Segment::Field(name) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(name);
                }
                Segment::Index(i) => {
                    use fmt::Write;
                    let _ = write!(out, "[{i}]");
                }
            }
        }
        out
    }

    /// What is wrong, without where: the message the error was made
    /// with, or `expected …, found …`.
    pub fn message(&self) -> Cow<'_, str> {
        if !self.0.what.is_empty() || self.0.expected.is_empty() {
            return Cow::Borrowed(&self.0.what);
        }
        let mut out = String::from("expected ");
        list(&mut out, &self.0.expected);
        out.push_str(", found ");
        out.push_str(self.0.found.as_deref().unwrap_or("end of input"));
        Cow::Owned(out)
    }

    /// The line and columns of the error's first byte in `src`, the input
    /// it was read from; `None` for an error at no byte.
    pub fn line_col(&self, src: &[u8]) -> Option<LineCol> {
        self.offset().map(|offset| line_col(src, offset))
    }

    /// The error with the line of `src` it is on and a caret under it:
    ///
    /// ```text
    /// at `port`: 70000 does not fit u16 (byte 19)
    ///  --> 2:8
    ///   |
    /// 2 | port = 70000
    ///   |        ^^^^^
    /// ```
    pub fn render<'a>(&'a self, src: &'a [u8]) -> impl fmt::Display + 'a {
        Rendered { error: self, src }
    }
}

/// `a, b or c`, cut at six: `a, b, c, d, e, f, ...`.
fn list(out: &mut String, items: &[Cow<'static, str>]) {
    let shown = &items[..items.len().min(6)];
    for (i, part) in shown.iter().enumerate() {
        let last = i + 1 == shown.len() && shown.len() == items.len();
        out.push_str(match i {
            0 => "",
            _ if last => " or ",
            _ => ", ",
        });
        out.push_str(part);
    }
    if shown.len() < items.len() {
        out.push_str(", ...");
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pathed = !self.0.path.is_empty();
        if pathed {
            write!(f, "at `{}`: ", self.path_text())?;
        }
        let message = self.message();
        match (self.0.kind, self.offset()) {
            (ErrorKind::Syntax, Some(at)) => write!(f, "syntax error at byte {at}: {message}"),
            (ErrorKind::Syntax, None) if message.is_empty() => f.write_str("syntax error"),
            (_, Some(at)) if pathed => write!(f, "{message} (byte {at})"),
            (_, Some(at)) => write!(f, "{message} at byte {at}"),
            (_, None) => f.write_str(&message),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("Error");
        d.field("kind", &self.0.kind).field("span", &self.0.span).field("message", &self.message());
        if !self.0.path.is_empty() {
            d.field("path", &self.path_text());
        }
        d.finish()
    }
}

impl std::error::Error for Error {}

/// Where a byte of a text is, for a person: its line from 1, its column
/// from 1 in characters, and from 0 in UTF-8 bytes and in UTF-16 code
/// units, as an editor's protocol counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
    /// In UTF-8 bytes from the line's start, from 0.
    pub utf8: usize,
    /// In UTF-16 code units from the line's start, from 0.
    pub utf16: usize,
}

/// Where the byte `offset` of `src` is. A line ends after `\n`; an
/// offset past the end is at the end. Bytes that are not UTF-8 count a
/// character each.
pub fn line_col(src: &[u8], offset: usize) -> LineCol {
    let offset = offset.min(src.len());
    let before = &src[..offset];
    let line_start = before.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let line = 1 + before.iter().filter(|&&b| b == b'\n').count();
    let (chars, utf16) = widths(&src[line_start..offset]);
    LineCol { line, column: chars + 1, utf8: offset - line_start, utf16 }
}

/// The characters and UTF-16 code units of `bytes`, a byte that is not
/// UTF-8 one of each.
fn widths(bytes: &[u8]) -> (usize, usize) {
    let (mut chars, mut utf16) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            chars += 1;
            utf16 += c.len_utf16();
        }
        chars += chunk.invalid().len();
        utf16 += chunk.invalid().len();
    }
    (chars, utf16)
}

struct Rendered<'a> {
    error: &'a Error,
    src: &'a [u8],
}

impl fmt::Display for Rendered<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)?;
        let Some(span) = self.error.span() else { return Ok(()) };
        let at = line_col(self.src, span.start);
        let start = span.start.min(self.src.len());
        let line_start = start - at.utf8;
        let line_end = self.src[line_start..].iter().position(|&b| b == b'\n').map_or(self.src.len(), |i| line_start + i);
        let line = String::from_utf8_lossy(&self.src[line_start..line_end]);
        let line = line.trim_end_matches('\r');
        let number = at.line.to_string();
        let pad = " ".repeat(number.len());
        // The caret runs under the span, to the line's end at most, and
        // is one wide for a point.
        let end = span.end.clamp(start, line_end);
        let wide = widths(&self.src[start..end]).0.max(1);
        // A tab before the caret stays one, so the caret lines up.
        let lead: String = String::from_utf8_lossy(&self.src[line_start..start]).chars().map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
        write!(f, "\n{pad}--> {}:{}\n{pad} |\n{number} | {line}\n{pad} | {lead}{}", at.line, at.column, "^".repeat(wide))
    }
}

#[cfg(feature = "serde")]
mod with_serde {
    use super::{Error, ErrorKind};
    use std::fmt::Display;

    impl serde::de::Error for Error {
        #[cold]
        fn custom<T: Display>(msg: T) -> Self {
            Error::custom(msg.to_string())
        }

        #[cold]
        fn invalid_type(unexp: serde::de::Unexpected<'_>, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Type, format!("expected {exp}, found {unexp}"))
        }

        #[cold]
        fn invalid_value(unexp: serde::de::Unexpected<'_>, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Range, format!("{unexp} is not {exp}"))
        }

        #[cold]
        fn invalid_length(len: usize, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Type, format!("expected {exp}, found {len} items"))
        }

        #[cold]
        fn unknown_variant(variant: &str, expected: &'static [&'static str]) -> Self {
            Error::new(ErrorKind::Unknown, format!("unknown variant `{variant}`, expected one of {expected:?}"))
        }

        #[cold]
        fn unknown_field(field: &str, expected: &'static [&'static str]) -> Self {
            Error::new(ErrorKind::Unknown, format!("unknown field `{field}`, expected one of {expected:?}"))
        }

        #[cold]
        fn missing_field(field: &'static str) -> Self {
            Error::new(ErrorKind::Missing, format!("missing field `{field}`"))
        }

        #[cold]
        fn duplicate_field(field: &'static str) -> Self {
            Error::new(ErrorKind::Duplicate, format!("duplicate field `{field}`"))
        }
    }

    impl serde::ser::Error for Error {
        #[cold]
        fn custom<T: Display>(msg: T) -> Self {
            Error::custom(msg.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_one_pointer_wide() {
        assert_eq!(std::mem::size_of::<Error>(), 8);
        assert_eq!(std::mem::size_of::<Result<()>>(), 8);
        assert_eq!(std::mem::size_of::<Result<u8>>(), 16);
        assert_eq!(std::mem::size_of::<Result<u64>>(), 16);
    }

    #[test]
    fn an_expected_list_reads_as_a_sentence() {
        let s = |n: usize| -> Vec<String> { (0..n).map(|i| format!("t{i}")).collect() };
        let say = |n: usize, found: Option<&str>| Error::unexpected(3, s(n), found.map(|f| format!("`{f}`"))).to_string();
        assert_eq!(say(1, Some("x")), "syntax error at byte 3: expected t0, found `x`");
        assert_eq!(say(2, None), "expected t0 or t1, found end of input at byte 3");
        assert_eq!(say(3, Some("x")), "syntax error at byte 3: expected t0, t1 or t2, found `x`");
        assert_eq!(say(6, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4 or t5, found `x`");
        assert_eq!(say(7, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4, t5, ..., found `x`");
        let seven = Error::unexpected(3, s(7), None);
        assert_eq!((seven.kind(), seven.expected().len(), seven.found()), (ErrorKind::Truncated, 7, None));
        assert_eq!(seven.expected()[6], "t6");
    }

    #[test]
    fn each_kind_says_itself_in_words() {
        assert_eq!(Error::mismatch(12, "a string", "a number").to_string(), "expected a string, found a number at byte 12");
        assert_eq!(Error::mismatch(12, "a string", "a number").kind(), ErrorKind::Type);
        assert_eq!(Error::missing(0, "host").to_string(), "missing field `host` at byte 0");
        assert_eq!(Error::new(ErrorKind::Range, "300 does not fit u8").to_string(), "300 does not fit u8");
        assert_eq!(Error::custom("boom").offset(), None);
        assert_eq!(Error::syntax(7, "expected ','").to_string(), "syntax error at byte 7: expected ','");
        assert_eq!(Error::syntax(7, "x").shifted(3).span(), Some(10..10));
    }

    #[test]
    fn a_path_is_outermost_first_and_printed_before() {
        let e = Error::at(ErrorKind::Range, 41, "70000 does not fit u16").in_field("port").in_index(2).in_field("servers");
        assert_eq!(e.path(), &[Segment::Field("servers".into()), Segment::Index(2), Segment::Field("port".into())]);
        assert_eq!(e.to_string(), "at `servers[2].port`: 70000 does not fit u16 (byte 41)");
        assert_eq!(Error::custom("x").in_index(0).to_string(), "at `[0]`: x");
    }

    #[test]
    fn lines_and_columns_count_characters_and_utf16_units() {
        let src = "a = 1\nnamé = \"𝄞\" x\n".as_bytes();
        let x = src.iter().position(|&b| b == b'x').unwrap();
        let at = line_col(src, x);
        // `namé = "𝄞" ` is 11 characters, 15 bytes, 12 UTF-16 units.
        assert_eq!(at, LineCol { line: 2, column: 12, utf8: 15, utf16: 12 });
        assert_eq!(line_col(src, 0), LineCol { line: 1, column: 1, utf8: 0, utf16: 0 });
        assert_eq!(line_col(src, 6), LineCol { line: 2, column: 1, utf8: 0, utf16: 0 });
        assert_eq!(line_col(src, 999).line, 3);
        assert_eq!(line_col(b"\xff\xfex", 2), LineCol { line: 1, column: 3, utf8: 2, utf16: 2 });
    }

    #[test]
    fn a_rendered_error_shows_its_line_and_a_caret() {
        let src = "[server]\nnamé = 70000\n".as_bytes();
        let start = src.windows(5).position(|w| w == b"70000").unwrap();
        let e = Error::at(ErrorKind::Range, start, "70000 does not fit u16").with_span(start..start + 5).in_field("port");
        let shown = e.render(src).to_string();
        assert_eq!(
            shown,
            "at `port`: 70000 does not fit u16 (byte 17)\n --> 2:8\n  |\n2 | namé = 70000\n  |        ^^^^^"
        );
        assert_eq!(Error::custom("x").render(src).to_string(), "x");
    }
}
