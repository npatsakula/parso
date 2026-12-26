//! A document edited where it stands: [`Editor`] changes a value, takes
//! a key or a table out, or puts one in, by writing over the bytes of
//! what changes and nothing else. What an edit does not touch, the order
//! of the keys, the comments, the blank lines and the spaces, is written
//! back byte for byte.
//!
//! ```
//! let mut doc = parso_toml::Editor::parse("\
//! ## where it listens
//! [server]
//! host = \"localhost\"  # or a name
//! port = 80
//! ")?;
//! doc.set("server.port", &8080)?;
//! doc.insert("server", "workers", &4)?;
//! doc.remove("server.host")?;
//! doc.set("log.level", "debug")?;
//! assert_eq!(doc.as_str(), "\
//! ## where it listens
//! [server]
//! port = 8080
//! workers = 4
//!
//! [log]
//! level = \"debug\"
//! ");
//! # Ok::<(), parso_toml::Error>(())
//! ```
//!
//! A path is a key as TOML writes one, its parts by dots, quoted where a
//! part is no bare key: `server.port`, `"a.b".c`. It names a key of a
//! table by a header, a dotted key's, or an inline table's; an array of
//! tables, `[[bin]]`, and what is in an array, are not named by a path.
//!
//! Each edit is read again whole before it is kept: one that would make
//! no document, a key a table defines later or a table a header defines
//! twice, is refused, and the text is as it was.
//!
//! The document is found from its tokens, the same scan [`crate::read`]
//! reads: a line is the bytes from the end of the line before to its own
//! newline, a value its first token to its last. A value set is written
//! as [`crate::write`] writes one on a line, a table inline.

use crate::grammar::tomllex as k;
use crate::{text, Error, Toml, Write};
use std::ops::Range;

/// A TOML document to edit: its text, kept as it is but where an edit
/// writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    text: String,
}

impl Editor {
    /// `text`, which must read as a document.
    pub fn parse(text: impl Into<String>) -> Result<Editor, Error> {
        let text = text.into();
        crate::Document::parse(&text)?;
        Ok(Editor { text })
    }

    /// The document as it now is.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn into_string(self) -> String {
        self.text
    }

    /// The document as a `T`.
    pub fn read<T: for<'t> crate::Read<'t, Toml>>(&self) -> Result<T, Error> {
        crate::read(&self.text)
    }

    /// Where the value at `path` stands in the text, its first byte to
    /// past its last; `None` where the document has no such key.
    pub fn span(&self, path: &str) -> Result<Option<Range<usize>>, Error> {
        let path = parse_path(path)?;
        let layout = Layout::of(&self.text);
        Ok(layout.entries.iter().find(|e| e.path == path).map(|e| e.value.clone()))
    }

    /// `path`'s value made `value`. A key that is there has its value
    /// written over and the rest of its line kept. A key that is not is
    /// put in the table its path names: after the table's last key, in
    /// the inline table before its `}`, or, where no table the path
    /// passes through has a header or a key of its own yet, under a new
    /// header at the end.
    pub fn set<T: Write<Toml> + ?Sized>(&mut self, path: &str, value: &T) -> Result<(), Error> {
        let path = parse_path(path)?;
        let value = crate::write::value_text(value)?;
        self.set_text(path, value)
    }

    /// [`Editor::set`] of a value already written.
    fn set_text(&mut self, path: Vec<String>, value: String) -> Result<(), Error> {
        let layout = Layout::of(&self.text);
        if let Some(entry) = layout.entries.iter().find(|e| e.path == path) {
            return self.keep(vec![(entry.value.clone(), value)]);
        }
        if let Some(header) = layout.headers.iter().find(|h| h.path == path) {
            return Err(Error::custom(format!(
                "`{}` is {} by its header, and no value to set; remove it first",
                crate::write::key_text(&path),
                if header.array { "an array of tables" } else { "a table" }
            )));
        }
        let within = |p: &Vec<String>| p.len() > path.len() && p[..path.len()] == path[..];
        if layout.entries.iter().any(|e| within(&e.path)) || layout.headers.iter().any(|h| within(&h.path)) {
            return Err(Error::custom(format!(
                "`{}` is a table its keys make, and no value to set; remove it first",
                crate::write::key_text(&path)
            )));
        }
        let patch = self.place(&layout, &path, &value)?;
        self.keep(vec![patch])
    }

    /// `key` with `value` put in the table at `table` (`""` the
    /// document's own): [`Editor::set`] of a key that is not there yet.
    pub fn insert<T: Write<Toml> + ?Sized>(&mut self, table: &str, key: &str, value: &T) -> Result<(), Error> {
        let mut path = match table.is_empty() {
            true => Vec::new(),
            false => parse_path(table)?,
        };
        path.push(key.to_string());
        let layout = Layout::of(&self.text);
        let taken = |p: &Vec<String>| p.len() >= path.len() && p[..path.len()] == path[..];
        if layout.entries.iter().any(|e| taken(&e.path)) || layout.headers.iter().any(|h| taken(&h.path)) {
            return Err(Error::custom(format!("`{}` is there already", crate::write::key_text(&path))));
        }
        let value = crate::write::value_text(value)?;
        let patch = self.place(&layout, &path, &value)?;
        self.keep(vec![patch])
    }

    /// Takes `path` out: a key's line, or the key and its comma in an
    /// inline table; a table with its header, its keys and the tables in
    /// it, wherever their headers stand. `false` where there is nothing
    /// at `path`.
    pub fn remove(&mut self, path: &str) -> Result<bool, Error> {
        let path = parse_path(path)?;
        let layout = Layout::of(&self.text);
        let under = |p: &[String]| p.len() >= path.len() && p[..path.len()] == path[..];
        let mut cuts: Vec<Range<usize>> = Vec::new();
        for header in layout.headers.iter().filter(|h| under(&h.path)) {
            cuts.push(header.section.clone());
        }
        for entry in layout.entries.iter().filter(|e| under(&e.path)) {
            cuts.push(entry.cut.clone());
        }
        if cuts.is_empty() {
            return Ok(false);
        }
        // What is in what else is cut goes with it.
        cuts.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
        let mut merged: Vec<Range<usize>> = Vec::new();
        for cut in cuts {
            match merged.last_mut() {
                Some(last) if cut.start < last.end => last.end = last.end.max(cut.end),
                _ => merged.push(cut),
            }
        }
        self.keep(merged.into_iter().map(|r| (r, String::new())).collect())?;
        Ok(true)
    }

    /// Where a key that is not there goes, and its text there.
    fn place(&self, layout: &Layout, path: &[String], value: &str) -> Result<(Range<usize>, String), Error> {
        let text = &self.text;
        for k in (0..path.len()).rev() {
            let (within, rest) = path.split_at(k);
            let line = format!("{} = {value}", crate::write::key_text(rest));
            if let Some(entry) = layout.entries.iter().find(|e| e.path == within) {
                let Some(inline) = &entry.inline else {
                    return Err(Error::custom(format!(
                        "`{}` is a value and no table to put `{}` in",
                        crate::write::key_text(within),
                        crate::write::key_text(rest)
                    )));
                };
                let open = entry.value.start + 1;
                return Ok(match inline.last {
                    // Inside the braces, what is between them kept.
                    None => match text[open..].starts_with([' ', '\t']) {
                        true => (open..open, format!(" {line}")),
                        false => (open..open, format!(" {line} ")),
                    },
                    Some(end) => (end..end, format!(", {line}")),
                });
            }
            if let Some(header) = layout.headers.iter().find(|h| h.path == within) {
                if header.array {
                    return Err(Error::custom(format!(
                        "`{}` is an array of tables, whose tables a path does not name",
                        crate::write::key_text(within)
                    )));
                }
                return Ok(line_after(text, header.last_pair.unwrap_or(header.line.end), &line));
            }
            if k == 0 {
                break;
            }
            // A table a dotted key at the top made, `a` of `a.b = 1`, takes
            // more dotted keys where that one stands.
            if k == 1 && layout.entries.iter().any(|e| e.root && e.path.len() > 1 && e.path[0] == within[0]) {
                let line = format!("{} = {value}", crate::write::key_text(path));
                return Ok(self.at_top(layout, &line));
            }
        }
        if path.len() == 1 {
            let line = format!("{} = {value}", crate::write::key_text(path));
            return Ok(self.at_top(layout, &line));
        }
        // A table no header and no key has made: a header of its own, at the end.
        let (table, key) = path.split_at(path.len() - 1);
        let mut add = String::new();
        if !text.is_empty() && !text.ends_with('\n') {
            add.push('\n');
        }
        if !text.trim().is_empty() {
            add.push('\n');
        }
        add.push_str(&format!("[{}]\n{} = {value}\n", crate::write::key_text(table), crate::write::key_text(key)));
        Ok((text.len()..text.len(), add))
    }

    /// A line put among the keys before the first header.
    fn at_top(&self, layout: &Layout, line: &str) -> (Range<usize>, String) {
        let text = &self.text;
        if let Some(end) = layout.top_last_pair {
            return line_after(text, end, line);
        }
        match layout.headers.first() {
            // Above the first header and the comment that is its own, a
            // blank line between.
            Some(first) => {
                let at = layout.attached(text, first.line.start);
                (at..at, format!("{line}\n\n"))
            }
            None => line_after(text, text.len(), line),
        }
    }

    /// The text with each range written over by its text, if what that
    /// makes reads as a document.
    fn keep(&mut self, mut patches: Vec<(Range<usize>, String)>) -> Result<(), Error> {
        // One pass over the text, the patches in its order; of two at
        // one place, the one said last is written first.
        patches.reverse();
        patches.sort_by_key(|(r, _)| r.start);
        let mut text = String::with_capacity(self.text.len());
        let mut from = 0;
        for (range, with) in patches {
            text.push_str(&self.text[from..range.start]);
            text.push_str(&with);
            from = range.end;
        }
        text.push_str(&self.text[from..]);
        if let Err(e) = crate::Document::parse(&text) {
            return Err(Error::custom(format!("the edit would make a document that does not read: {e}")));
        }
        self.text = text;
        Ok(())
    }
}

impl std::fmt::Display for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::str::FromStr for Editor {
    type Err = Error;
    fn from_str(text: &str) -> Result<Editor, Error> {
        Editor::parse(text)
    }
}

/// `line` on a line of its own after the byte `end`, a line's end: a
/// newline before it where the text before has none.
fn line_after(text: &str, end: usize, line: &str) -> (Range<usize>, String) {
    match end > 0 && !text[..end].ends_with('\n') {
        true => (end..end, format!("\n{line}")),
        false => (end..end, format!("{line}\n")),
    }
}

/// A path as TOML writes a key: parts by dots, each bare, `"basic"` or
/// `'literal'`.
pub(crate) fn parse_path(path: &str) -> Result<Vec<String>, Error> {
    let refused = || Error::custom(format!("`{path}` is no key: parts by dots, each bare or quoted"));
    let (scan, depth) = k::structural_open(path).map_err(|_| refused())?;
    if depth != 0 || scan.kinds.is_empty() {
        return Err(refused());
    }
    let mut parts = Vec::new();
    for (place, (&kind, &(from, to))) in scan.kinds.iter().zip(&scan.spans).enumerate() {
        let token = &path[from as usize..to as usize];
        match (place % 2, kind) {
            (0, k::K_Bare) => parts.push(token.to_string()),
            (0, k::K_Literal) => parts.push(text::literal(token).to_string()),
            (0, k::K_Quoted) => parts.push(text::basic(token, from as usize)?.into_owned()),
            (1, k::K_Dot) => {}
            _ => return Err(refused()),
        }
    }
    match scan.kinds.len() % 2 {
        1 => Ok(parts),
        _ => Err(refused()),
    }
}

/// A key and its value, where they stand.
#[derive(Debug)]
struct Entry {
    /// The whole path, the header's and the key's.
    path: Vec<String>,
    value: Range<usize>,
    /// What [`Editor::remove`] takes out: its line, or in an inline
    /// table the key, its value and a comma.
    cut: Range<usize>,
    /// Where the value is an inline table: where a key goes in it.
    inline: Option<Inline>,
    /// A line of the document's own table, before any header.
    root: bool,
}

#[derive(Debug)]
struct Inline {
    /// The end of its last value, `None` where it has none.
    last: Option<usize>,
}

/// A header and the lines under it.
#[derive(Debug)]
struct Header {
    path: Vec<String>,
    array: bool,
    /// Its own line.
    line: Range<usize>,
    /// Its line to where the next header's starts.
    section: Range<usize>,
    /// The end of its last key's line.
    last_pair: Option<usize>,
}

/// Where a document's keys and headers stand.
#[derive(Debug, Default)]
struct Layout {
    entries: Vec<Entry>,
    headers: Vec<Header>,
    /// The end of the last line of a key before the first header.
    top_last_pair: Option<usize>,
    /// Each line, by where it starts and ends, and whether it is
    /// a comment and nothing else.
    lines: Vec<(Range<usize>, bool)>,
}

/// The tokens of a document, read once it is known to be one.
struct Toks<'t> {
    text: &'t str,
    spans: Vec<(u32, u32)>,
    kinds: Vec<u8>,
}

impl Toks<'_> {
    fn kind(&self, at: usize) -> Option<u8> {
        self.kinds.get(at).copied()
    }
    fn start(&self, at: usize) -> usize {
        self.spans[at].0 as usize
    }
    fn end(&self, at: usize) -> usize {
        self.spans[at].1 as usize
    }
    fn token(&self, at: usize) -> &str {
        &self.text[self.start(at)..self.end(at)]
    }

    /// A key's parts from `at`, and the token after them.
    fn key(&self, mut at: usize) -> (Vec<String>, usize) {
        let mut parts = Vec::new();
        loop {
            let token = self.token(at);
            parts.push(match self.kinds[at] {
                k::K_Literal => text::literal(token).to_string(),
                k::K_Quoted => text::basic(token, self.start(at)).map(|c| c.into_owned()).unwrap_or_default(),
                _ => token.to_string(),
            });
            at += 1;
            if self.kind(at) != Some(k::K_Dot) {
                return (parts, at);
            }
            at += 1;
        }
    }

    /// Past what may stand between an inline table's keys.
    fn breaks(&self, mut at: usize) -> usize {
        while matches!(self.kind(at), Some(k::K_Newline | k::K_Hash | k::K_Text | k::K_EndNote)) {
            at += 1;
        }
        at
    }

    /// A value from `at`: the token after it, and its keys where it is
    /// an inline table, each under `path`.
    fn value(&self, at: usize, path: &[String], out: &mut Vec<Entry>) -> (usize, Option<Inline>) {
        match self.kinds[at] {
            k::K_Inline => {
                let (after, last) = self.fields(at + 1, path, out);
                (after, Some(Inline { last }))
            }
            k::K_Array => {
                let mut depth = 0usize;
                let mut at = at;
                loop {
                    match self.kinds[at] {
                        k::K_Array | k::K_Nested | k::K_Table | k::K_Inline => depth += 1,
                        k::K_End | k::K_EndInline => depth -= 1,
                        _ => {}
                    }
                    at += 1;
                    if depth == 0 {
                        return (at, None);
                    }
                }
            }
            _ => (at + 1, None),
        }
    }

    /// An inline table's keys from `at`, past its `{`: the token after
    /// its `}`, and the end of its last value.
    fn fields(&self, mut at: usize, path: &[String], out: &mut Vec<Entry>) -> (usize, Option<usize>) {
        let mut last = None;
        let mut before: Option<usize> = None;
        loop {
            at = self.breaks(at);
            if self.kinds[at] == k::K_EndInline {
                return (at + 1, last);
            }
            let key_start = self.start(at);
            let (parts, eq) = self.key(at);
            let mut v = eq + 1;
            if self.kind(v) == Some(k::K_Pad) {
                v += 1;
            }
            let full: Vec<String> = path.iter().cloned().chain(parts).collect();
            let place = out.len();
            out.push(Entry { path: full.clone(), value: 0..0, cut: 0..0, inline: None, root: false });
            let (after, inline) = self.value(v, &full, out);
            let value = self.start(v)..self.end(after - 1);
            at = self.breaks(after);
            let comma = self.kind(at) == Some(k::K_Comma);
            // A key and its value, and the comma after them where there is
            // one, up to the next key; the last of several, from the end of
            // the value before.
            let cut = match comma {
                true => {
                    let next = self.breaks(at + 1);
                    match self.kinds[next] {
                        k::K_EndInline => match before {
                            Some(end) => end..self.end(at),
                            None => key_start..self.end(at),
                        },
                        _ => key_start..self.start(next),
                    }
                }
                false => match before {
                    Some(end) => end..value.end,
                    None => key_start..value.end,
                },
            };
            out[place] = Entry { path: full, value: value.clone(), cut, inline, root: false };
            if comma {
                at += 1;
            }
            last = Some(value.end);
            before = Some(value.end);
        }
    }
}

impl Layout {
    fn of(text: &str) -> Layout {
        let (scan, _) = k::structural_open(text).expect("the text read as a document");
        let toks = Toks { text, spans: scan.spans, kinds: scan.kinds };
        let mut layout = Layout::default();
        let mut table: Vec<String> = Vec::new();
        let mut in_header: Option<usize> = None;
        let mut arrays: Vec<Vec<String>> = Vec::new();
        // Where the entries of a table in an array of them start, to be
        // taken out: no path names them.
        let mut hidden: Vec<Range<usize>> = Vec::new();
        let mut at = 0usize;
        let mut line_start = 0usize;
        let n = toks.kinds.len();
        while at <= n {
            // One line: what is on it, then its end.
            let mut pair: Option<usize> = None;
            let mut only_comment = false;
            match toks.kind(at) {
                Some(k::K_Header | k::K_Tables) => {
                    let (path, close) = toks.key(at + 1);
                    // A table of an array of them, or in one: no path names it.
                    let array = toks.kinds[at] == k::K_Tables
                        || arrays.iter().any(|a: &Vec<String>| path.len() > a.len() && path[..a.len()] == a[..]);
                    // Each array once, however many tables it holds.
                    if toks.kinds[at] == k::K_Tables && !arrays.contains(&path) {
                        arrays.push(path.clone());
                    }
                    table = path.clone();
                    at = close + 1;
                    let line_end = line_end(&toks, at);
                    if let Some(h) = in_header {
                        layout.headers[h].section.end = line_start;
                    }
                    in_header = Some(layout.headers.len());
                    layout.headers.push(Header {
                        path,
                        array,
                        line: line_start..line_end,
                        section: line_start..text.len(),
                        last_pair: None,
                    });
                }
                Some(k::K_Bare | k::K_Quoted | k::K_Literal) => {
                    let (parts, eq) = toks.key(at);
                    let mut v = eq + 1;
                    if toks.kind(v) == Some(k::K_Pad) {
                        v += 1;
                    }
                    let full: Vec<String> = table.iter().cloned().chain(parts).collect();
                    let place = layout.entries.len();
                    layout.entries.push(Entry { path: full.clone(), value: 0..0, cut: 0..0, inline: None, root: false });
                    let (after, inline) = toks.value(v, &full, &mut layout.entries);
                    if in_header.is_some_and(|h| layout.headers[h].array) {
                        hidden.push(place..layout.entries.len());
                    }
                    let value = toks.start(v)..toks.end(after - 1);
                    layout.entries[place] =
                        Entry { path: full, value, cut: 0..0, inline, root: in_header.is_none() };
                    pair = Some(place);
                    at = after;
                }
                Some(k::K_Hash) => only_comment = true,
                _ => {}
            }
            // A comment to the line's end, then the line's end.
            if toks.kind(at) == Some(k::K_Hash) {
                at += 1;
                if toks.kind(at) == Some(k::K_Text) {
                    at += 1;
                }
            }
            let end = match toks.kind(at) {
                Some(k::K_Newline | k::K_EndNote) => toks.end(at),
                _ => text.len(),
            };
            if let Some(place) = pair {
                layout.entries[place].cut = line_start..end;
                match in_header {
                    Some(h) => layout.headers[h].last_pair = Some(end),
                    None => layout.top_last_pair = Some(end),
                }
            }
            layout.lines.push((line_start..end, only_comment));
            line_start = end;
            at += 1;
            if end == text.len() {
                break;
            }
        }
        for range in hidden.into_iter().rev() {
            layout.entries.drain(range);
        }
        layout
    }

    /// Where the comment lines right above the line at `start` begin,
    /// with no blank line between: the comment that is that line's own.
    fn attached(&self, _text: &str, start: usize) -> usize {
        let mut at = start;
        for (line, comment) in self.lines.iter().rev() {
            if line.end <= start && line.end == at && *comment {
                at = line.start;
            } else if line.end <= start && line.end == at {
                break;
            }
        }
        at
    }
}

/// The end of a header's line: past its comment and newline.
fn line_end(toks: &Toks<'_>, mut at: usize) -> usize {
    if toks.kind(at) == Some(k::K_Hash) {
        at += 1;
        if toks.kind(at) == Some(k::K_Text) {
            at += 1;
        }
    }
    match toks.kind(at) {
        Some(k::K_Newline | k::K_EndNote) => toks.end(at),
        _ => toks.text.len(),
    }
}

/// Where a value of an [`Overlay`] came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The file: its value's bytes there, and the line and column (from
    /// 1, in characters) of its first.
    File { span: Range<usize>, line: usize, column: usize },
    /// The environment variable of this name.
    Env { var: String },
}

/// A document with environment variables over it: `APP_SERVER__PORT=8080`
/// is `server.port = 8080` for the prefix `APP_`, `__` between a path's
/// parts and each part lowercased (`APP_LOG_LEVEL` is `log_level`), and
/// each value says where it came from.
///
/// ```
/// use parso_toml::{Overlay, Source};
///
/// let file = "[server]\nhost = 'localhost'\nport = 80\n";
/// let env = [("APP_SERVER__PORT", "8080"), ("APP_SERVER__TAGS", "['a', 'b']"), ("PATH", "/bin"), ("APP_NAME", "edge one")];
/// let config = Overlay::new(file)?.env("APP_", env)?;
/// assert_eq!(config.source("server.port")?, Some(Source::Env { var: "APP_SERVER__PORT".into() }));
/// assert_eq!(config.source("server.host")?, Some(Source::File { span: 16..27, line: 2, column: 8 }));
/// assert_eq!(config.source("server.nope")?, None);
///
/// #[derive(parso_toml::ReadToml)]
/// struct Config { name: String, server: Server }
/// #[derive(parso_toml::ReadToml)]
/// struct Server { host: String, port: u16, tags: Vec<String> }
/// let c: Config = config.read()?;
/// assert_eq!((c.name.as_str(), c.server.port, c.server.tags.len()), ("edge one", 8080, 2));
/// # Ok::<(), parso_toml::Error>(())
/// ```
///
/// A variable's text is a TOML value where it reads as one (`8080`,
/// `true`, `[1, 2]`, `"quoted"`) and a string where it does not
/// (`edge one`). It is put in by [`Editor::set`], so a key the file has
/// is overridden where it stands and one it lacks is added, and a
/// variable that names a table, or a key inside a value that is no table,
/// is an error naming the variable.
#[derive(Clone, Debug)]
pub struct Overlay {
    /// The file as it was read.
    file: String,
    edited: Editor,
    /// The paths the environment set, and by which variable.
    env: Vec<(Vec<String>, String)>,
}

impl Overlay {
    /// The file under no variables yet.
    pub fn new(file: impl Into<String>) -> Result<Overlay, Error> {
        let edited = Editor::parse(file)?;
        Ok(Overlay { file: edited.text.clone(), edited, env: Vec::new() })
    }

    /// The variables of `vars` that start with `prefix` put over the
    /// document, in their order: a later one of the same path wins.
    pub fn env<K: AsRef<str>, V: AsRef<str>>(mut self, prefix: &str, vars: impl IntoIterator<Item = (K, V)>) -> Result<Overlay, Error> {
        for (name, text) in vars {
            let name = name.as_ref();
            let Some(rest) = name.strip_prefix(prefix) else { continue };
            if rest.is_empty() {
                continue;
            }
            let path: Vec<String> = rest.split("__").map(str::to_lowercase).collect();
            let value = env_value(text.as_ref())?;
            self.edited
                .set_text(path.clone(), value)
                .map_err(|e| Error::custom(format!("`{name}`: {e}")))?;
            self.env.retain(|(p, _)| *p != path);
            self.env.push((path, name.to_string()));
        }
        Ok(self)
    }

    /// [`Overlay::env`] of this process's environment.
    pub fn from_env(self, prefix: &str) -> Result<Overlay, Error> {
        self.env(prefix, std::env::vars())
    }

    /// Where the value at `path` came from; `None` where neither the file
    /// nor a variable has it. A table's path names no value.
    pub fn source(&self, path: &str) -> Result<Option<Source>, Error> {
        let path = parse_path(path)?;
        if let Some((_, var)) = self.env.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Source::Env { var: var.clone() }));
        }
        let layout = Layout::of(&self.file);
        Ok(layout.entries.iter().find(|e| e.path == path).map(|e| {
            let at = parso_core::error::line_col(self.file.as_bytes(), e.value.start);
            Source::File { span: e.value.clone(), line: at.line, column: at.column }
        }))
    }

    /// The document with the variables over it, as a `T`.
    pub fn read<T: for<'t> crate::Read<'t, Toml>>(&self) -> Result<T, Error> {
        self.edited.read()
    }

    /// The document with the variables over it, as text.
    pub fn as_str(&self) -> &str {
        self.edited.as_str()
    }
}

/// A variable's text as a value: TOML's where it reads as one value,
/// written again as the writer writes it, and a string where not.
fn env_value(text: &str) -> Result<String, Error> {
    let line = format!("v = {text}");
    if let Ok(doc) = crate::Document::parse(&line) {
        if let Ok(crate::Value::Table(table)) = doc.read::<crate::Value>() {
            if let [(key, value)] = &table[..] {
                debug_assert_eq!(key, "v");
                return crate::write::value_text(value);
            }
        }
    }
    crate::write::value_text(text)
}
