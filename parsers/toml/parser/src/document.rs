//! A document put together: the grammar's tree of lines made into the
//! one table they say, by the rules no grammar holds. A table is defined
//! once; a header may pass through tables other headers made and may not
//! reopen one a dotted key or an inline table made; `[[name]]` adds a
//! table to an array only headers made.

use crate::datetime::Datetime;
use crate::grammar::toml_grammar::ast::{Document, Fields, Item, Items, Key, Line, Pair, Part, Value};
use crate::grammar::{toml_grammar, tomllex};
use crate::{text, Error, ErrorKind, Expected, Found};
use parso_core::lr::ParseError;
use parso_core::modes::ModedLexError;
use parso_core::syntax::{unexpected, Lexing};
use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

/// A value and the byte it stands at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node<'i> {
    pub at: usize,
    /// What made it, which is what may still add to it.
    how: How,
    pub what: What<'i>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum What<'i> {
    String(Cow<'i, str>),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Datetime(Datetime),
    Array(Vec<Node<'i>>),
    Table(Table<'i>),
}

pub(crate) type Table<'i> = BTreeMap<Cow<'i, str>, Node<'i>>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    /// A value after `=`, an inline table and an array among them:
    /// whole where it stands.
    Value,
    /// A table on the way to a header's own, `a` of `[a.b]`: a header
    /// may still define it.
    Passed,
    /// A table by its header, or an array of them by `[[name]]`.
    Header,
    /// A table on the way to a dotted key's value, `a` of `a.b = 1`:
    /// dotted keys of the same table add to it.
    Dotted,
}

impl What<'_> {
    /// What a value is called in an error.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            What::String(_) => "a string",
            What::Integer(_) => "an integer",
            What::Float(_) => "a float",
            What::Boolean(_) => "a boolean",
            What::Datetime(_) => "a date or time",
            What::Array(_) => "an array",
            What::Table(_) => "a table",
        }
    }
}

/// What a node is, as a refusal to add to it says.
fn held(node: &Node<'_>) -> &'static str {
    match (&node.how, &node.what) {
        (How::Value, What::Table(_)) => "an inline table, closed where it stands",
        (_, what) => what.name(),
    }
}

fn table(at: usize, how: How) -> Node<'static> {
    Node { at, how, what: What::Table(Table::new()) }
}

/// Reads `input` into its root table.
pub(crate) fn parse(input: &str, depth: usize) -> Result<Node<'_>, Error> {
    let (scan, _) = tomllex::structural_open(input).map_err(|e| no_token(input, e))?;
    nesting(&scan, depth)?;
    // An input that ends in a mode ends in a comment, or the grammar refuses it.
    let Document::Document(first, rest) =
        toml_grammar::ast::parse_tokens(input, &scan.spans, &scan.kinds).map_err(|e| refused(input, &scan, &e))?;
    let build = Build { input, max: depth };
    let mut root = Table::new();
    let mut current = &mut root;
    // The tables the last header made, the level its lines are at.
    let mut level = 0;
    for line in std::iter::once(first).chain(rest.into_iter().map(|(_, line)| line)) {
        match line {
            Line::Blank => {}
            Line::Pair(pair) => build.pair(current, pair, level)?,
            Line::Table(open, key) => (current, level) = build.header(&mut root, open, key, false)?,
            Line::Tables(open, key) => (current, level) = build.header(&mut root, open, key, true)?,
        }
    }
    Ok(Node { at: 0, how: How::Header, what: What::Table(root) })
}

/// Refuses arrays and inline tables nested past `max`, 128 unless
/// said, before the grammar makes a tree that deep; the tables keys make
/// are counted as the document is built.
fn nesting(scan: &tomllex::Structural, max: usize) -> Result<(), Error> {
    let mut depth = 0usize;
    for (&kind, &(from, _)) in scan.kinds.iter().zip(&scan.spans) {
        match kind {
            tomllex::K_Array | tomllex::K_Nested | tomllex::K_Inline | tomllex::K_Table => {
                depth += 1;
                if depth > max {
                    return Err(Error::limit(from as usize, "nesting", max));
                }
            }
            tomllex::K_End | tomllex::K_EndInline => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// The grammar's refusal in words: where, what could have stood there by
/// the grammar's labels, each said once, and what did.
#[cold]
fn refused(input: &str, scan: &tomllex::Structural, e: &ParseError<char, &'static str>) -> Error {
    let (offset, found) = match scan.spans.get(e.pos) {
        Some(&(from, to)) => (from as usize, Some(&input[from as usize..to as usize])),
        None => (input.len(), None),
    };
    let mut expected: Vec<String> = Vec::new();
    for term in &e.expected {
        let said = toml_grammar::describe_expected(term);
        if !expected.contains(&said) {
            expected.push(said);
        }
    }
    unexpected(offset, expected, found)
}

/// The lexer's refusal, which is in bytes, in the format's words where
/// the bytes are no value after `=`: the commonest thing to get wrong.
#[cold]
fn no_token(input: &str, e: ModedLexError) -> Error {
    let ModedLexError::Stuck(stuck) = &e else {
        return e.into_syntax(input.len()).into();
    };
    let at = stuck.offset;
    let after_eq = input.get(..at).and_then(|before| tomllex::structural_open(before).ok()).is_some_and(|(scan, _)| {
        matches!(scan.kinds.last(), Some(&(tomllex::K_Eq | tomllex::K_Pad)))
    });
    let rest = &input[at.min(input.len())..];
    match rest.as_bytes().first() {
        _ if !after_eq => e.into_syntax(input.len()),
        // A string that began: the lexer knows what it wanted inside it.
        Some(b'"' | b'\'') => match stuck.found {
            None => Error::unclosed(input.len(), "this string", Some(at..at + 1)),
            Some(b'\n' | b'\r') => Error::syntax(at, "the string's closing quote", "the end of the line"),
            Some(_) => e.into_syntax(input.len()),
        },
        None => Error::unexpected(at, ["a value"], None),
        _ => Error::syntax(at, Expected::Names(vec!["a value".into()]), word_at(input, at)),
    }
}

struct Build<'i> {
    input: &'i str,
    /// The levels a document may nest: a table for each part of a header
    /// and of a dotted key but its last, an array and an inline table
    /// each. Each step down is given the level it is at.
    max: usize,
}

impl<'i> Build<'i> {
    /// Where a token's text stands in the input.
    fn at(&self, text: &str) -> usize {
        text.as_ptr() as usize - self.input.as_ptr() as usize
    }

    /// One part of a key: its name and where it stands.
    fn part(&self, part: Part<'i>) -> Result<(Cow<'i, str>, usize), Error> {
        Ok(match part {
            Part::Bare(name) => (Cow::Borrowed(name), self.at(name)),
            Part::Literal(token) => (Cow::Borrowed(text::literal(token)), self.at(token)),
            Part::Quoted(token) => (text::basic(token, self.at(token))?, self.at(token)),
        })
    }

    /// `[key]`, or `[[key]]` for `tables`: the table the lines after it add to.
    fn header<'t>(
        &self,
        root: &'t mut Table<'i>,
        open: &'i str,
        key: Key<'i>,
        tables: bool,
    ) -> Result<(&'t mut Table<'i>, usize), Error> {
        let at = self.at(open);
        let Key::Key(_, rest) = &key;
        let level = self.nest(at, 0, rest.len() + 1)?;
        let (parts, last) = split(key);
        let mut within = root;
        for part in parts {
            let (name, name_at) = self.part(part)?;
            let node = match within.entry(name) {
                Entry::Vacant(vacant) => vacant.insert(table(at, How::Passed)),
                Entry::Occupied(occupied) => occupied.into_mut(),
            };
            within = match node {
                Node { how: How::Passed | How::Header | How::Dotted, what: What::Table(table), .. } => table,
                // The table an array of them has last.
                Node { how: How::Header, what: What::Array(items), .. } => match items.last_mut() {
                    Some(Node { what: What::Table(table), .. }) => table,
                    _ => unreachable!("an array by headers holds tables, and one at least"),
                },
                node => {
                    return Err(Error::mismatch(name_at, format!("{} to be a table to add to", shown(self.input, name_at)), held(node)));
                }
            };
        }
        let (name, name_at) = self.part(last)?;
        let node = match within.entry(name) {
            Entry::Vacant(vacant) => match tables {
                false => vacant.insert(table(at, How::Header)),
                true => vacant.insert(Node { at, how: How::Header, what: What::Array(vec![table(at, How::Header)]) }),
            },
            Entry::Occupied(occupied) => {
                let node = occupied.into_mut();
                match (tables, &mut *node) {
                    (false, Node { how: how @ How::Passed, what: What::Table(_), at: was }) => (*how, *was) = (How::Header, at),
                    (true, Node { how: How::Header, what: What::Array(items), .. }) => items.push(table(at, How::Header)),
                    _ => {
                        let what = match (&node.what, node.how) {
                            (What::Table(_), How::Passed) if tables => "table, and no array of them,",
                            (What::Table(_), _) => "table",
                            (What::Array(_), How::Header) => "array of tables",
                            _ => "key",
                        };
                        return Err(twice(self.input, name_at, what, node.at));
                    }
                }
                node
            }
        };
        let table = match &mut node.what {
            What::Table(table) => table,
            What::Array(items) => match items.last_mut() {
                Some(Node { what: What::Table(table), .. }) => table,
                _ => unreachable!("a table was just put there"),
            },
            _ => unreachable!("a header makes a table or an array of them"),
        };
        Ok((table, level))
    }

    /// `key = value` in `within`: the key's parts before its last are
    /// tables of dotted keys, made here or by an earlier line.
    fn pair(&self, mut within: &mut Table<'i>, pair: Pair<'i>, mut level: usize) -> Result<(), Error> {
        let Pair::Pair(key, _, value) = pair;
        let (parts, last) = split(key);
        for part in parts {
            let (name, name_at) = self.part(part)?;
            level = self.nest(name_at, level, 1)?;
            let node = match within.entry(name) {
                Entry::Vacant(vacant) => vacant.insert(table(name_at, How::Dotted)),
                Entry::Occupied(occupied) => occupied.into_mut(),
            };
            within = match node {
                Node { how: How::Dotted | How::Passed, what: What::Table(table), .. } => table,
                Node { what: What::Table(_), .. } => {
                    return Err(twice(self.input, name_at, "table", node.at));
                }
                node => {
                    return Err(Error::mismatch(name_at, format!("{} to be a table to add to", shown(self.input, name_at)), held(node)));
                }
            };
        }
        let (name, name_at) = self.part(last)?;
        match within.entry(name) {
            Entry::Vacant(vacant) => {
                vacant.insert(self.value(value.into(), level)?);
                Ok(())
            }
            Entry::Occupied(was) => Err(twice(self.input, name_at, "key", was.get().at)),
        }
    }

    /// `levels` more open at `at` than `level`, refused past the limit.
    #[inline]
    fn nest(&self, at: usize, level: usize, levels: usize) -> Result<usize, Error> {
        match level + levels {
            level if level > self.max => Err(too_deep(at, self.max)),
            level => Ok(level),
        }
    }

    /// What stands after `=` or in an array.
    fn value(&self, item: Item<'i>, level: usize) -> Result<Node<'i>, Error> {
        let token = token_of(&item);
        let at = self.at(token);
        let what = match item {
            Item::String(token) => What::String(text::basic(token, at)?),
            Item::Lines(token) => What::String(text::lines(token, at)?),
            Item::Literal(token) => What::String(Cow::Borrowed(text::literal(token))),
            Item::RawLines(token) => What::String(Cow::Borrowed(text::raw_lines(token))),
            Item::Integer(token) => What::Integer(text::integer(token, at)?),
            Item::Float(token) => What::Float(text::float(token, at)?),
            Item::Boolean(token) => What::Boolean(token == "true"),
            Item::DateTime(token) | Item::Date(token) | Item::Time(token) => What::Datetime(Datetime::parse(token, at)?),
            Item::Zoned(_) => return Err(Error::syntax(at, "a date and a space before a time with an offset", "none")),
            Item::Array(_, items) => What::Array(self.items(items, level + 1)?),
            Item::Inline(_, fields) => What::Table(self.fields(fields, self.nest(at, level, 1)?)?),
        };
        Ok(Node { at, how: How::Value, what })
    }

    /// An array's items. The grammar says of each whether a comma is
    /// after it; here only the last may be without one, but for a date
    /// and the time a space after it, which are one value.
    fn items(&self, items: Items<'i>, level: usize) -> Result<Vec<Node<'i>>, Error> {
        let Items::Items(_, items) = items;
        let mut out: Vec<Node<'i>> = Vec::with_capacity(items.len());
        // The date before this item with no comma between, if that is what was there.
        let mut date: Option<&'i str> = None;
        let mut comma = true;
        for (item, _, after) in items {
            let token = token_of(&item);
            let at = self.at(token);
            match (comma, date, &item) {
                (true, _, _) => out.push(self.value(item, level)?),
                (false, Some(date), Item::Time(_) | Item::Zoned(_))
                    if self.input.as_bytes()[at - 1] == b' ' && self.at(date) + date.len() + 1 == at =>
                {
                    let from = self.at(date);
                    let node = out.last_mut().expect("the date is there");
                    node.what = What::Datetime(Datetime::parse(&self.input[from..at + token.len()], from)?);
                }
                (false, ..) => return Err(Error::syntax(at, "',' between an array's items", word_at(self.input, at))),
            }
            date = match item_date(self.input, at, token) {
                true => Some(token),
                false => None,
            };
            comma = after.is_some();
        }
        Ok(out)
    }

    /// An inline table's pairs, a comma after each but the last, which
    /// may have one.
    fn fields(&self, fields: Fields<'i>, level: usize) -> Result<Table<'i>, Error> {
        let Fields::Fields(_, pairs) = fields;
        let mut table = Table::new();
        let mut comma = true;
        for (pair, _, after) in pairs {
            if !comma {
                let Pair::Pair(Key::Key(first, _), ..) = &pair;
                let at = match *first {
                    Part::Bare(token) | Part::Literal(token) | Part::Quoted(token) => self.at(token),
                };
                return Err(Error::syntax(at, "',' between an inline table's keys", word_at(self.input, at)));
            }
            self.pair(&mut table, pair, level)?;
            comma = after.is_some();
        }
        // What dotted keys made in it is closed with it.
        close(&mut table);
        Ok(table)
    }
}

/// A key's parts before its last, and its last.
#[cold]
fn too_deep(at: usize, max: usize) -> Error {
    Error::limit(at, "nesting", max)
}

fn split(key: Key<'_>) -> (impl Iterator<Item = Part<'_>>, Part<'_>) {
    let Key::Key(first, mut rest) = key;
    let (first, last) = match rest.pop() {
        Some(last) => (Some(first), last),
        None => (None, first),
    };
    (first.into_iter().chain(rest), last)
}

/// Whether the token at `at` is a date alone, which a time may follow.
fn item_date(input: &str, at: usize, token: &str) -> bool {
    token.len() == 10 && input.as_bytes()[at + 4] == b'-'
}

/// An inline table is whole at its `}`: nothing adds to the tables its
/// dotted keys made.
fn close(table: &mut Table<'_>) {
    for node in table.values_mut() {
        if let Node { how: how @ How::Dotted, what: What::Table(inner), .. } = node {
            *how = How::Value;
            close(inner);
        }
    }
}

/// The key at `at` as the input has it, for an error.
/// A key defined a second time at `at`, its first `first`.
#[cold]
fn twice(input: &str, at: usize, what: &'static str, first: usize) -> Error {
    let name = shown(input, at);
    Error::at(at, ErrorKind::Duplicate { what, name: name[1..name.len() - 1].to_string(), first: Some(first..first) })
}

/// What stands at `at`, as an error shows it: a word, or the line's end.
fn word_at(input: &str, at: usize) -> Found {
    let rest = &input[at.min(input.len())..];
    match rest.as_bytes().first() {
        None => Found::End,
        Some(b'\n' | b'\r') => Found::Named("the end of the line".into()),
        Some(_) => {
            let word = rest.split([' ', '\t', '\r', '\n', ',', ']', '}', '#']).next().filter(|w| !w.is_empty()).unwrap_or(&rest[..rest.chars().next().map_or(0, char::len_utf8)]);
            Found::Text(word.chars().take(24).collect())
        }
    }
}

fn shown(input: &str, at: usize) -> String {
    let rest = &input[at..];
    let end = match rest.as_bytes()[0] {
        quote @ (b'"' | b'\'') => rest[1..].find(quote as char).map_or(rest.len(), |i| i + 2),
        _ => rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len()),
    };
    format!("`{}`", &rest[..end])
}

/// The token an item starts with.
fn token_of<'i>(item: &Item<'i>) -> &'i str {
    match *item {
        Item::String(token)
        | Item::Lines(token)
        | Item::Literal(token)
        | Item::RawLines(token)
        | Item::Integer(token)
        | Item::Float(token)
        | Item::Boolean(token)
        | Item::DateTime(token)
        | Item::Date(token)
        | Item::Time(token)
        | Item::Zoned(token)
        | Item::Array(token, _)
        | Item::Inline(token, _) => token,
    }
}

/// A value after `=` is an array's item in the other mode's tokens.
impl<'i> From<Value<'i>> for Item<'i> {
    fn from(value: Value<'i>) -> Item<'i> {
        match value {
            Value::String(token) => Item::String(token),
            Value::Lines(token) => Item::Lines(token),
            Value::Literal(token) => Item::Literal(token),
            Value::RawLines(token) => Item::RawLines(token),
            Value::Integer(token) => Item::Integer(token),
            Value::Float(token) => Item::Float(token),
            Value::Boolean(token) => Item::Boolean(token),
            Value::DateTime(token) => Item::DateTime(token),
            Value::Date(token) => Item::Date(token),
            Value::Time(token) => Item::Time(token),
            Value::Array(token, items) => Item::Array(token, items),
            Value::Inline(token, fields) => Item::Inline(token, fields),
        }
    }
}
