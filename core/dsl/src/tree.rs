//! A description as trees, the shape a macro is given its tokens in:
//! identifiers, punctuation, literals, and what stands between a pair of
//! brackets as one tree; made of text here, and of a macro's tokens by
//! the macros, whose places are spans of theirs. A cursor over them
//! reads as `syn` does, with its words for what it expected.

use std::cell::Cell;

use crate::{Error, At};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delim {
    Paren,
    Bracket,
    Brace,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lit {
    Str(String),
    Char(char),
    /// `"select"i` or `'s'i`: text in any case, what a lexer's token
    /// says of a string or a character with the suffix `i`.
    Folded(String),
    Byte(u8),
    ByteStr(Vec<u8>),
    /// The digits in base ten, a `-` before them where one was written.
    Int(String),
    Float,
    Bool,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Ident(String),
    /// The character, and whether punctuation follows it with nothing between.
    Punct(char, bool),
    Lit(Lit),
    /// The trees inside, and where the closing bracket is.
    Group(Delim, Vec<Tree>, At),
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub at: At,
    pub kind: Kind,
}

const PUNCT: &str = "~!@#$%^&*-=+|;:,<.>/?'";

/// The words Rust keeps, which are no name.
const KEYWORDS: [&str; 52] = [
    "_", "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn", "else", "enum",
    "extern", "false", "final", "fn", "for", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override",
    "priv", "pub", "ref", "return", "Self", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof", "unsafe",
    "unsized", "use", "virtual", "where", "while", "yield",
];

fn is_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// How deep brackets nest in a description: what is read from them is
/// read by recursion, and a description may come from anyone.
pub(crate) const MAX_DEPTH: usize = 128;

struct Lexer<'a> {
    src: &'a str,
    at: usize,
    /// What a byte of the text is counted from.
    origin: u32,
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.src[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn pos(&self) -> At {
        At { at: self.origin + self.at as u32, source: 0 }
    }

    fn refuse<T>(&self, at: usize, message: &str) -> Result<T, Error> {
        Err(Error::new(At { at: self.origin + at as u32, source: 0 }, message))
    }

    /// Past blanks and comments; a doc comment is the attribute it stands for.
    fn blank(&mut self, out: &mut Vec<Tree>) -> Result<(), Error> {
        loop {
            let rest = self.rest();
            if rest.starts_with(char::is_whitespace) {
                self.bump();
            } else if rest.starts_with("//") {
                let line = rest.lines().next().unwrap_or(rest);
                let at = self.pos();
                let doc = (line.starts_with("///") && !line.starts_with("////")) || line.starts_with("//!");
                if doc {
                    doc_attr(out, at, line.starts_with("//!"), line[3..].to_string());
                }
                self.at += line.len();
            } else if rest.starts_with("/*") {
                let (start, mut depth, mut end) = (self.at, 0usize, None);
                let bytes = rest.as_bytes();
                let mut i = 0;
                while i + 1 < bytes.len() {
                    if &bytes[i..i + 2] == b"/*" {
                        depth += 1;
                        i += 2;
                    } else if &bytes[i..i + 2] == b"*/" {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            end = Some(i);
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                let Some(end) = end else { return self.refuse(start, "a comment is not closed") };
                let text = &rest[..end];
                let doc = (text.starts_with("/**") && !text.starts_with("/***") && text.len() > 4) || text.starts_with("/*!");
                if doc {
                    doc_attr(out, At { at: self.origin + start as u32, source: 0 }, text.starts_with("/*!"), text[3..end - 2].to_string());
                }
                self.at += end;
            } else {
                return Ok(());
            }
        }
    }

    fn trees(&mut self, close: Option<char>, depth: usize) -> Result<Vec<Tree>, Error> {
        let mut out = Vec::new();
        loop {
            self.blank(&mut out)?;
            let (start, at) = (self.at, self.pos());
            let Some(c) = self.peek() else {
                return match close {
                    None => Ok(out),
                    Some(_) => self.refuse(start, "a bracket is not closed"),
                };
            };
            let delim = match c {
                '(' => Some((Delim::Paren, ')')),
                '[' => Some((Delim::Bracket, ']')),
                '{' => Some((Delim::Brace, '}')),
                _ => None,
            };
            if let Some((delim, closing)) = delim {
                if depth == MAX_DEPTH {
                    return self.refuse(start, &format!("brackets nest past the limit of {MAX_DEPTH}"));
                }
                self.bump();
                let inner = self.trees(Some(closing), depth + 1)?;
                let end = self.pos();
                self.bump();
                out.push(Tree { at, kind: Kind::Group(delim, inner, end) });
                continue;
            }
            if matches!(c, ')' | ']' | '}') {
                return match close {
                    Some(closing) if closing == c => Ok(out),
                    _ => self.refuse(start, "a bracket closes nothing"),
                };
            }
            let kind = self.leaf(c)?;
            out.push(Tree { at, kind });
        }
    }

    fn leaf(&mut self, c: char) -> Result<Kind, Error> {
        let start = self.at;
        let rest = self.rest();
        // A literal with a letter before its quote.
        for (prefix, byte) in [("br", true), ("b", true), ("r", false)] {
            let Some(after) = rest.strip_prefix(prefix) else { continue };
            let raw = prefix.ends_with('r');
            if raw && (after.starts_with('"') || (after.starts_with('#') && after.trim_start_matches('#').starts_with('"'))) {
                self.at += prefix.len();
                let text = self.raw_string()?;
                let suffix = self.suffix();
                return Ok(Kind::Lit(if byte {
                    Lit::ByteStr(text.into_bytes())
                } else if suffix == "i" {
                    Lit::Folded(text)
                } else {
                    Lit::Str(text)
                }));
            }
            if !raw && after.starts_with('"') {
                self.at += 1;
                let bytes = self.string(true)?;
                self.suffix();
                return Ok(Kind::Lit(Lit::ByteStr(bytes)));
            }
            if !raw && after.starts_with('\'') {
                self.at += 2;
                let b = self.one(true, '\'')?;
                if self.bump() != Some('\'') {
                    return self.refuse(start, "a byte literal is not closed");
                }
                self.suffix();
                return Ok(Kind::Lit(Lit::Byte(b as u8)));
            }
        }
        if is_start(c) {
            if let Some(after) = rest.strip_prefix("r#")
                && after.starts_with(is_start)
            {
                self.at += 2;
            }
            while self.peek().is_some_and(is_continue) {
                self.bump();
            }
            return Ok(Kind::Ident(self.src[start..self.at].to_string()));
        }
        if c.is_ascii_digit() {
            return self.number();
        }
        if c == '"' {
            let bytes = self.string(false)?;
            let text = String::from_utf8(bytes).expect("text of text");
            return Ok(Kind::Lit(match self.suffix() {
                "i" => Lit::Folded(text),
                _ => Lit::Str(text),
            }));
        }
        if c == '\'' {
            let mut ahead = rest[1..].chars();
            let (first, second) = (ahead.next(), ahead.next());
            // `'a'` and `'\n'` are characters; `'a` is a lifetime, a quote and a name.
            if first == Some('\\') || (first.is_some() && second == Some('\'')) {
                self.bump();
                let c = self.one(false, '\'')?;
                if self.bump() != Some('\'') {
                    return self.refuse(start, "a character literal is not closed");
                }
                let c = char::from_u32(c).expect("a character");
                return Ok(Kind::Lit(match self.suffix() {
                    "i" => Lit::Folded(c.to_string()),
                    _ => Lit::Char(c),
                }));
            }
            if !first.is_some_and(is_start) {
                return self.refuse(start, "a quote opens nothing");
            }
            self.bump();
            return Ok(Kind::Punct('\'', true));
        }
        if PUNCT.contains(c) {
            self.bump();
            let rest = self.rest();
            let joint = rest.starts_with(|c| PUNCT.contains(c)) && !rest.starts_with("//") && !rest.starts_with("/*");
            return Ok(Kind::Punct(c, joint));
        }
        self.refuse(start, "this is no token")
    }

    /// A literal's suffix, `1u8`, which says nothing here.
    fn suffix(&mut self) -> &str {
        let start = self.at;
        while self.peek().is_some_and(is_continue) {
            self.bump();
        }
        &self.src[start..self.at]
    }

    fn number(&mut self) -> Result<Kind, Error> {
        let start = self.at;
        let rest = self.rest();
        let radix = match rest.get(..2) {
            Some("0x") => 16,
            Some("0o") => 8,
            Some("0b") => 2,
            _ => 10,
        };
        if radix != 10 {
            self.at += 2;
        }
        let digits_at = self.at;
        while self.peek().is_some_and(|c| c == '_' || c.is_digit(radix)) {
            self.bump();
        }
        let digits: String = self.src[digits_at..self.at].chars().filter(|c| *c != '_').collect();
        if digits.is_empty() {
            return self.refuse(start, "a number has no digits");
        }
        let mut float = false;
        if radix == 10 {
            let rest = self.rest();
            let mut after = rest.chars().skip(1);
            if rest.starts_with('.') && !after.next().is_some_and(|c| c == '.' || is_start(c)) {
                float = true;
                self.bump();
                while self.peek().is_some_and(|c| c == '_' || c.is_ascii_digit()) {
                    self.bump();
                }
            }
            let rest = self.rest();
            let exponent = rest.strip_prefix(['e', 'E']).map(|rest| rest.trim_start_matches(['+', '-']));
            if exponent.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) {
                float = true;
                self.bump();
                if self.peek().is_some_and(|c| c == '+' || c == '-') {
                    self.bump();
                }
                while self.peek().is_some_and(|c| c == '_' || c.is_ascii_digit()) {
                    self.bump();
                }
            }
        }
        let suffix = self.suffix();
        if float || suffix == "f32" || suffix == "f64" {
            return Ok(Kind::Lit(Lit::Float));
        }
        // Past what any count or byte is: a number too large for all of them.
        let value = u128::from_str_radix(&digits, radix).map(|n| n.to_string());
        Ok(Kind::Lit(Lit::Int(value.unwrap_or_else(|_| "340282366920938463463374607431768211456".to_string()))))
    }

    /// One character or byte of a quoted literal, an escape read, at `self.at`.
    fn one(&mut self, byte: bool, quote: char) -> Result<u32, Error> {
        let start = self.at;
        let Some(c) = self.bump() else { return self.refuse(start, "a literal is not closed") };
        if c != '\\' {
            if c == quote && quote == '\'' {
                return self.refuse(start, "a literal is empty");
            }
            if byte && !c.is_ascii() {
                return self.refuse(start, "a byte literal is of ASCII");
            }
            return Ok(c as u32);
        }
        let Some(escape) = self.bump() else { return self.refuse(start, "a literal is not closed") };
        Ok(match escape {
            'n' => 10,
            'r' => 13,
            't' => 9,
            '0' => 0,
            '\\' | '\'' | '"' => escape as u32,
            'x' => {
                let hex = self
                    .rest()
                    .get(..2)
                    .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok());
                match hex {
                    Some(value) if byte || value < 0x80 => {
                        self.at += 2;
                        value
                    }
                    _ => return self.refuse(start, "an escape is no `\\xHH`"),
                }
            }
            'u' if !byte => {
                let rest = self.rest();
                let inner = rest.strip_prefix('{').and_then(|rest| rest.split_once('}')).map(|(inner, _)| inner);
                let value = inner
                    .map(|inner| inner.replace('_', ""))
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|s| u32::from_str_radix(&s, 16).ok())
                    .filter(|value| char::from_u32(*value).is_some());
                match (inner, value) {
                    (Some(inner), Some(value)) => {
                        self.at += inner.len() + 2;
                        value
                    }
                    _ => return self.refuse(start, "an escape is no `\\u{…}`"),
                }
            }
            _ => return self.refuse(start, "an escape is not known"),
        })
    }

    /// A string from its opening quote, as the bytes of its text.
    fn string(&mut self, byte: bool) -> Result<Vec<u8>, Error> {
        let start = self.at;
        self.bump();
        let mut out = Vec::new();
        loop {
            let rest = self.rest();
            if rest.starts_with('"') {
                self.bump();
                return Ok(out);
            }
            if rest.is_empty() {
                return self.refuse(start, "a string is not closed");
            }
            // A backslash at a line's end: the line goes on past the next one's blanks.
            if rest.starts_with("\\\n") || rest.starts_with("\\\r\n") {
                self.bump();
                while self.peek().is_some_and(char::is_whitespace) {
                    self.bump();
                }
                continue;
            }
            let c = self.one(byte, '"')?;
            match byte {
                true => out.push(c as u8),
                false => out.extend(char::from_u32(c).expect("a character").encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
    }

    /// `r"…"` and `r#"…"#` from past the `r`.
    fn raw_string(&mut self) -> Result<String, Error> {
        let start = self.at;
        let hashes = self.rest().len() - self.rest().trim_start_matches('#').len();
        self.at += hashes + 1;
        let close = format!("\"{}", "#".repeat(hashes));
        let Some(end) = self.rest().find(&close) else { return self.refuse(start, "a string is not closed") };
        let text = self.rest()[..end].to_string();
        self.at += end + close.len();
        Ok(text)
    }
}

/// `#[doc = "…"]`, which a doc comment is.
fn doc_attr(out: &mut Vec<Tree>, at: At, inner: bool, text: String) {
    out.push(Tree { at, kind: Kind::Punct('#', inner) });
    if inner {
        out.push(Tree { at, kind: Kind::Punct('!', false) });
    }
    let attr = vec![
        Tree { at, kind: Kind::Ident("doc".to_string()) },
        Tree { at, kind: Kind::Punct('=', false) },
        Tree { at, kind: Kind::Lit(Lit::Str(text)) },
    ];
    out.push(Tree { at, kind: Kind::Group(Delim::Bracket, attr, at) });
}

/// The trees of `src`, or where it is no text of tokens.
pub(crate) fn trees(src: &str) -> Result<Vec<Tree>, Error> {
    trees_from(src, 0)
}

/// [`trees`], a byte of the text being that many past `origin`.
pub(crate) fn trees_from(src: &str, origin: u32) -> Result<Vec<Tree>, Error> {
    Lexer { src, at: 0, origin }.trees(None, 0)
}

/// What was left unread, the first of it, and in which brackets.
pub(crate) type Unread = Cell<Option<(At, Option<Delim>)>>;

/// A place among trees. What is left unread when it is dropped is
/// remembered, the first such of a reading, and said if nothing else is.
pub(crate) struct Cursor<'a> {
    trees: &'a [Tree],
    at: usize,
    /// Where the trees end: the closing bracket, or the end of the text.
    end: At,
    delim: Option<Delim>,
    unread: &'a Unread,
}

impl Drop for Cursor<'_> {
    fn drop(&mut self) {
        if let Some(tree) = self.trees.get(self.at)
            && self.unread.get().is_none()
        {
            self.unread.set(Some((tree.at, self.delim)));
        }
    }
}

/// Reads `trees` to their end with `read`.
pub(crate) fn read<T>(trees: &[Tree], end: At, read: impl FnOnce(&mut Cursor<'_>) -> Result<T, Error>) -> Result<T, Error> {
    let unread = Cell::new(None);
    let mut cursor = Cursor { trees, at: 0, end, delim: None, unread: &unread };
    let out = read(&mut cursor);
    drop(cursor);
    let out = out?;
    match unread.get() {
        None => Ok(out),
        Some((at, delim)) => Err(Error::new(
            at,
            match delim {
                Some(Delim::Paren) => "unexpected token, expected `)`",
                Some(Delim::Brace) => "unexpected token, expected `}`",
                Some(Delim::Bracket) => "unexpected token, expected `]`",
                None => "unexpected token",
            },
        )),
    }
}

/// Reads `trees` without failing on unread tokens (used by recovering parsers).
pub(crate) fn read_partial<T>(trees: &[Tree], end: At, read: impl FnOnce(&mut Cursor<'_>) -> T) -> T {
    let unread = Cell::new(None);
    let mut cursor = Cursor { trees, at: 0, end, delim: None, unread: &unread };
    read(&mut cursor)
}

impl<'a> Cursor<'a> {
    pub fn save(&self) -> usize {
        self.at
    }

    /// Advances past the current statement for error recovery: stops after
    /// the next `;`, or after a `{ ... }` group when `braced` is true, always
    /// consuming at least one tree when non-empty. If the failing statement
    /// already consumed its terminating `;` or `{ ... }`, leaves `self.at`
    /// where it is.
    pub fn skip_statement(&mut self, start: usize, braced: bool) {
        if self.at > start
            && let Some(prev) = self.trees.get(self.at - 1)
        {
            match &prev.kind {
                Kind::Punct(';', _) => return,
                Kind::Group(Delim::Brace, ..) if braced => return,
                _ => {}
            }
        }
        if self.at <= start && self.at < self.trees.len() {
            self.at = start + 1;
        }
        while let Some(tree) = self.trees.get(self.at) {
            self.at += 1;
            match &tree.kind {
                Kind::Punct(';', _) => break,
                Kind::Group(Delim::Brace, ..) if braced => break,
                _ => {}
            }
        }
    }
    pub fn is_empty(&self) -> bool {
        self.at == self.trees.len()
    }

    fn kind(&self, ahead: usize) -> Option<&'a Kind> {
        self.trees.get(self.at + ahead).map(|tree| &tree.kind)
    }

    /// Where the next tree is, or where they end.
    pub fn pos(&self) -> At {
        self.trees.get(self.at).map_or(self.end, |tree| tree.at)
    }

    /// `message` at the next tree, or that the input ended.
    pub fn error(&self, message: &str) -> Error {
        match self.is_empty() {
            true => Error::new(self.end, format!("unexpected end of input, {message}")),
            false => Error::new(self.pos(), message),
        }
    }

    /// The next tree as a word, a keyword or not.
    pub fn word(&self, ahead: usize) -> Option<&'a str> {
        match self.kind(ahead)? {
            Kind::Ident(word) => Some(word),
            _ => None,
        }
    }

    /// The next tree as a name: a word Rust does not keep.
    pub fn name(&self, ahead: usize) -> Option<&'a str> {
        self.word(ahead).filter(|word| !KEYWORDS.contains(word))
    }

    pub fn skip(&mut self, trees: usize) {
        self.at += trees;
    }

    pub fn ident(&mut self) -> Result<(String, At), Error> {
        let at = self.pos();
        match self.word(0) {
            Some(word) if KEYWORDS.contains(&word) => Err(self.error(&format!("expected identifier, found keyword `{word}`"))),
            Some(word) => {
                self.at += 1;
                Ok((word.to_string(), at))
            }
            None => Err(self.error("expected identifier")),
        }
    }

    /// A word and a `:` alone after it: a symbol's name, `cond:expr`.
    pub fn peek_field(&self) -> bool {
        self.word(0).is_some() && matches!(self.kind(1), Some(Kind::Punct(':', false)))
    }

    /// Whether `punct` is next: its characters with nothing between them.
    pub fn peek(&self, punct: &str) -> bool {
        let last = punct.chars().count() - 1;
        punct.chars().enumerate().all(|(i, c)| matches!(self.kind(i), Some(Kind::Punct(p, joint)) if *p == c && (i == last || *joint)))
    }

    pub fn eat(&mut self, punct: &str) -> Option<At> {
        let at = self.pos();
        self.peek(punct).then(|| {
            self.at += punct.chars().count();
            at
        })
    }

    pub fn punct(&mut self, punct: &str) -> Result<At, Error> {
        // Said where the input ends as anywhere else, with no word of the end.
        self.eat(punct).ok_or_else(|| Error::new(self.pos(), format!("expected `{punct}`")))
    }

    /// What is inside the brackets `ahead`, if brackets of `delim` are there.
    pub fn inside(&self, ahead: usize, delim: Delim) -> Option<&'a [Tree]> {
        match self.kind(ahead)? {
            Kind::Group(d, inner, _) if *d == delim => Some(inner),
            _ => None,
        }
    }

    pub fn peek_group(&self, delim: Delim) -> bool {
        self.inside(0, delim).is_some()
    }

    /// Into the brackets that are next: the cursor inside, and where they open.
    pub fn group(&mut self, delim: Delim) -> Result<(Cursor<'a>, At), Error> {
        let at = self.pos();
        match self.kind(0) {
            Some(Kind::Group(d, inner, end)) if *d == delim => {
                self.at += 1;
                Ok((Cursor { trees: inner, at: 0, end: *end, delim: Some(delim), unread: self.unread }, at))
            }
            _ => Err(self.error(match delim {
                Delim::Paren => "expected parentheses",
                Delim::Bracket => "expected square brackets",
                Delim::Brace => "expected curly braces",
            })),
        }
    }

    /// The literal that is next and how many trees it is: `true`, `false`
    /// and a number with `-` before it are literals too.
    fn literal(&self) -> Option<(Lit, usize)> {
        match self.kind(0)? {
            Kind::Lit(lit) => Some((lit.clone(), 1)),
            Kind::Ident(word) if word == "true" || word == "false" => Some((Lit::Bool, 1)),
            Kind::Punct('-', _) => match self.kind(1)? {
                Kind::Lit(Lit::Int(digits)) => Some((Lit::Int(format!("-{digits}")), 2)),
                Kind::Lit(Lit::Float) => Some((Lit::Float, 2)),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn lit(&mut self) -> Result<(Lit, At), Error> {
        let at = self.pos();
        let (lit, trees) = self.literal().ok_or_else(|| self.error("expected literal"))?;
        self.at += trees;
        Ok((lit, at))
    }

    pub fn peek_str(&self) -> bool {
        matches!(self.literal(), Some((Lit::Str(_), _)))
    }

    pub fn peek_folded(&self) -> bool {
        matches!(self.literal(), Some((Lit::Folded(_), _)))
    }

    pub fn peek_char(&self) -> bool {
        matches!(self.literal(), Some((Lit::Char(_), _)))
    }

    pub fn peek_int(&self) -> bool {
        matches!(self.literal(), Some((Lit::Int(_), _)))
    }

    pub fn string(&mut self) -> Result<(String, At), Error> {
        match self.literal() {
            Some((Lit::Str(text), _)) => Ok((text, self.lit()?.1)),
            _ => Err(self.error("expected string literal")),
        }
    }

    pub fn char(&mut self) -> Result<(char, At), Error> {
        match self.literal() {
            Some((Lit::Char(c), _)) => Ok((c, self.lit()?.1)),
            _ => Err(self.error("expected character literal")),
        }
    }

    /// An integer, as its digits.
    pub fn int(&mut self) -> Result<(String, At), Error> {
        match self.literal() {
            Some((Lit::Int(digits), _)) => Ok((digits, self.lit()?.1)),
            _ => Err(self.error("expected integer literal")),
        }
    }
}

/// `digits` as a number of `T`, or what `T` says of them.
pub(crate) fn number<T: std::str::FromStr>(digits: &(String, At)) -> Result<T, Error>
where
    T::Err: std::fmt::Display,
{
    digits.0.parse().map_err(|e: T::Err| Error::new(digits.1, e.to_string()))
}
