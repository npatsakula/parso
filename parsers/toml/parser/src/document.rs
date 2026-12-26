//! A document put together: the grammar's tree of lines made into the
//! one table they say, by the rules no grammar holds. A table is defined
//! once; a header may pass through tables other headers made and may not
//! reopen one a dotted key or an inline table made; `[[name]]` adds a
//! table to an array only headers made.

use crate::datetime::Datetime;
use crate::grammar::{toml_grammar, tomllex};
use crate::{text, Error, ErrorKind, Expected, Found};
use parso_core::lr::ParseError;
use parso_core::modes::ModedLexError;
use parso_core::syntax::{unexpected, Lexing};
use std::borrow::Cow;
use std::collections::HashMap;

/// A value and the byte it stands at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node<'i> {
    /// Where it stands: a byte of an input the lexer's spans, of `u32`,
    /// say is no longer than 4 GiB.
    from: u32,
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

/// A table's keys and values in the order the document has them: a
/// list, which a table of few keys is quickest to look in and costs
/// least (a `BTreeMap` of one key held some 800 bytes), with an index of
/// the keys once it holds more than [`FEW`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Table<'i> {
    pairs: Vec<(Cow<'i, str>, Node<'i>)>,
    index: Option<Box<HashMap<Cow<'i, str>, usize>>>,
}

/// How many keys a table is looked through for one, and not indexed.
const FEW: usize = 16;

pub(crate) enum Entry<'a, 'i> {
    Occupied(&'a mut Node<'i>),
    Vacant(Vacant<'a, 'i>),
}

pub(crate) struct Vacant<'a, 'i> {
    table: &'a mut Table<'i>,
    name: Cow<'i, str>,
}

impl<'a, 'i> Vacant<'a, 'i> {
    pub fn insert(self, node: Node<'i>) -> &'a mut Node<'i> {
        let Vacant { table, name } = self;
        let at = table.pairs.len();
        match &mut table.index {
            Some(index) => {
                index.insert(name.clone(), at);
            }
            None if at == FEW => {
                let index = table.pairs.iter().enumerate().map(|(k, (key, _))| (key.clone(), k));
                let mut index: HashMap<_, _> = index.collect();
                index.insert(name.clone(), at);
                table.index = Some(Box::new(index));
            }
            None => {}
        }
        table.pairs.push((name, node));
        &mut table.pairs[at].1
    }
}

impl<'i> Table<'i> {
    pub fn new() -> Self {
        Table::default()
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    fn find(&self, name: &str) -> Option<usize> {
        match &self.index {
            Some(index) => index.get(name).copied(),
            None => self.pairs.iter().position(|(key, _)| key == name),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Node<'i>> {
        self.find(name).map(|k| &self.pairs[k].1)
    }

    pub fn entry<'a>(&'a mut self, name: Cow<'i, str>) -> Entry<'a, 'i> {
        match self.find(&name) {
            Some(k) => Entry::Occupied(&mut self.pairs[k].1),
            None => Entry::Vacant(Vacant { table: self, name }),
        }
    }

    /// The keys and values, in the document's order.
    pub fn iter(&self) -> std::slice::Iter<'_, (Cow<'i, str>, Node<'i>)> {
        self.pairs.iter()
    }

    fn values_mut(&mut self) -> impl Iterator<Item = &mut Node<'i>> {
        self.pairs.iter_mut().map(|(_, node)| node)
    }
}

impl PartialEq for Table<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.pairs == other.pairs
    }
}

impl<'t, 'i> IntoIterator for &'t Table<'i> {
    type Item = &'t (Cow<'i, str>, Node<'i>);
    type IntoIter = std::slice::Iter<'t, (Cow<'i, str>, Node<'i>)>;
    fn into_iter(self) -> Self::IntoIter {
        self.pairs.iter()
    }
}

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

impl<'i> Node<'i> {
    fn new(at: usize, how: How, what: What<'i>) -> Self {
        Node { from: at as u32, how, what }
    }

    /// The byte it stands at.
    pub(crate) fn at(&self) -> usize {
        self.from as usize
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
    Node::new(at, how, What::Table(Table::new()))
}

/// Reads `input` into its root table. The grammar's tables say whether
/// the tokens are a document, and the document is then built from the
/// tokens: no tree of the grammar's is made, which held some 400 bytes
/// an array's item.
pub(crate) fn parse(input: &str, depth: usize) -> Result<Node<'_>, Error> {
    let (scan, _) = tomllex::structural_open(input).map_err(|e| no_token(input, e))?;
    nesting(&scan, depth)?;
    // An input that ends in a mode ends in a comment, or the grammar refuses it.
    toml_grammar::parse_kinds(&scan.kinds, &mut Vec::new()).map_err(|e| refused(input, &scan, &e))?;
    let build = Build { input, spans: &scan.spans, kinds: &scan.kinds, max: depth };
    let mut root = Table::new();
    let mut current = &mut root;
    // The tables the last header made, the level its lines are at.
    let mut level = 0;
    let mut i = 0;
    while let Some(&kind) = scan.kinds.get(i) {
        match kind {
            tomllex::K_Header | tomllex::K_Tables => {
                let key = i + 1;
                i = after_key(&scan.kinds, key) + 1;
                (current, level) = build.header(&mut root, key, kind == tomllex::K_Tables)?;
            }
            tomllex::K_Bare | tomllex::K_Quoted | tomllex::K_Literal => i = build.pair(current, i, level)?,
            // A line's end, a comment.
            _ => i += 1,
        }
    }
    Ok(Node::new(0, How::Header, What::Table(root)))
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

struct Build<'i, 's> {
    input: &'i str,
    spans: &'s [(u32, u32)],
    kinds: &'s [u8],
    /// The levels a document may nest: a table for each part of a header
    /// and of a dotted key but its last, an array and an inline table
    /// each. Each step down is given the level it is at.
    max: usize,
}

impl<'i> Build<'i, '_> {
    /// Where token `i` stands in the input.
    fn at(&self, i: usize) -> usize {
        self.spans[i].0 as usize
    }

    /// Token `i`'s text.
    fn text(&self, i: usize) -> &'i str {
        let (from, to) = self.spans[i];
        &self.input[from as usize..to as usize]
    }

    /// The key part at token `i`: its name and where it stands.
    fn part(&self, i: usize) -> Result<(Cow<'i, str>, usize), Error> {
        let (token, at) = (self.text(i), self.at(i));
        Ok(match self.kinds[i] {
            tomllex::K_Quoted => (text::basic(token, at)?, at),
            tomllex::K_Literal => (Cow::Borrowed(text::literal(token)), at),
            _ => (Cow::Borrowed(token), at),
        })
    }

    /// `[key]`, or `[[key]]` for `tables`, the key's first part at token
    /// `key`: the table the lines after it add to.
    fn header<'t>(&self, root: &'t mut Table<'i>, key: usize, tables: bool) -> Result<(&'t mut Table<'i>, usize), Error> {
        let at = self.at(key - 1);
        let last = after_key(self.kinds, key) - 1;
        let level = self.nest(at, 0, (last - key) / 2 + 1)?;
        let mut within = root;
        for part in (key..last).step_by(2) {
            let (name, name_at) = self.part(part)?;
            let node = match within.entry(name) {
                Entry::Vacant(vacant) => vacant.insert(table(at, How::Passed)),
                Entry::Occupied(node) => node,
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
                true => vacant.insert(Node::new(at, How::Header, What::Array(vec![table(at, How::Header)]))),
            },
            Entry::Occupied(node) => {
                match (tables, &mut *node) {
                    (false, Node { how: how @ How::Passed, what: What::Table(_), from }) => (*how, *from) = (How::Header, at as u32),
                    (true, Node { how: How::Header, what: What::Array(items), .. }) => items.push(table(at, How::Header)),
                    _ => {
                        let what = match (&node.what, node.how) {
                            (What::Table(_), How::Passed) if tables => "table, and no array of them,",
                            (What::Table(_), _) => "table",
                            (What::Array(_), How::Header) => "array of tables",
                            _ => "key",
                        };
                        return Err(twice(self.input, name_at, what, node.at()));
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

    /// `key = value` in `within`, the key at token `i`: the key's parts
    /// before its last are tables of dotted keys, made here or by an
    /// earlier line. The token after the value is where the walk goes on.
    fn pair(&self, mut within: &mut Table<'i>, i: usize, mut level: usize) -> Result<usize, Error> {
        let last = after_key(self.kinds, i) - 1;
        for part in (i..last).step_by(2) {
            let (name, name_at) = self.part(part)?;
            level = self.nest(name_at, level, 1)?;
            let node = match within.entry(name) {
                Entry::Vacant(vacant) => vacant.insert(table(name_at, How::Dotted)),
                Entry::Occupied(node) => node,
            };
            within = match node {
                Node { how: How::Dotted | How::Passed, what: What::Table(table), .. } => table,
                Node { what: What::Table(_), .. } => {
                    return Err(twice(self.input, name_at, "table", node.at()));
                }
                node => {
                    return Err(Error::mismatch(name_at, format!("{} to be a table to add to", shown(self.input, name_at)), held(node)));
                }
            };
        }
        let (name, name_at) = self.part(last)?;
        // `=`, and a space it may have after it.
        let mut at = last + 2;
        if self.kinds[at] == tomllex::K_Pad {
            at += 1;
        }
        match within.entry(name) {
            Entry::Vacant(vacant) => {
                let (node, next) = self.value(at, level)?;
                vacant.insert(node);
                Ok(next)
            }
            Entry::Occupied(was) => Err(twice(self.input, name_at, "key", was.at())),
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

    /// The value after `=` or in an array at token `i`, and the token
    /// after it.
    #[allow(non_upper_case_globals)]
    fn value(&self, i: usize, level: usize) -> Result<(Node<'i>, usize), Error> {
        use tomllex::*;
        let (token, at) = (self.text(i), self.at(i));
        let what = match self.kinds[i] {
            K_Str | K_AStr => What::String(text::basic(token, at)?),
            K_MlStr | K_AMlStr => What::String(text::lines(token, at)?),
            K_LitStr | K_ALitStr => What::String(Cow::Borrowed(text::literal(token))),
            K_MlLitStr | K_AMlLitStr => What::String(Cow::Borrowed(text::raw_lines(token))),
            K_Int | K_AInt => What::Integer(text::integer(token, at)?),
            K_Float | K_AFloat => What::Float(text::float(token, at)?),
            K_Bool | K_ABool => What::Boolean(token == "true"),
            K_AZoned => return Err(Error::syntax(at, "a date and a space before a time with an offset", "none")),
            K_Array | K_Nested => {
                let (items, next) = self.items(i + 1, level + 1)?;
                return Ok((Node::new(at, How::Value, What::Array(items)), next));
            }
            K_Inline | K_Table => {
                let (fields, next) = self.fields(i + 1, self.nest(at, level, 1)?)?;
                return Ok((Node::new(at, How::Value, What::Table(fields)), next));
            }
            // A date, a time, or both.
            _ => What::Datetime(Datetime::parse(token, at)?),
        };
        Ok((Node::new(at, How::Value, what), i + 1))
    }

    /// An array's items from token `i` to its `]`, and the token after
    /// that. The grammar lets a comma follow each item or not; here only
    /// the last may be without one, but for a date and the time a space
    /// after it, which are one value.
    fn items(&self, mut i: usize, level: usize) -> Result<(Vec<Node<'i>>, usize), Error> {
        let mut out: Vec<Node<'i>> = Vec::new();
        // The date before this item with no comma between, if that is what was there.
        let mut date: Option<usize> = None;
        let mut comma = true;
        loop {
            match self.kinds[i] {
                tomllex::K_End => return Ok((out, i + 1)),
                tomllex::K_Line | tomllex::K_Note => i += 1,
                tomllex::K_Sep => (comma, date, i) = (true, None, i + 1),
                kind => {
                    let (token, at) = (self.text(i), self.at(i));
                    match (comma, date, kind) {
                        (true, ..) => {
                            let (node, next) = self.value(i, level)?;
                            out.push(node);
                            date = (kind == tomllex::K_ADate).then_some(at);
                            i = next;
                        }
                        (false, Some(from), tomllex::K_ATime | tomllex::K_AZoned)
                            if from + 11 == at && self.input.as_bytes()[at - 1] == b' ' =>
                        {
                            let node = out.last_mut().expect("the date is there");
                            node.what = What::Datetime(Datetime::parse(&self.input[from..at + token.len()], from)?);
                            (date, i) = (None, i + 1);
                        }
                        (false, ..) => return Err(Error::syntax(at, "',' between an array's items", word_at(self.input, at))),
                    }
                    comma = false;
                }
            }
        }
    }

    /// An inline table's pairs from token `i` to its `}`, and the token
    /// after that: a comma after each but the last, which may have one.
    fn fields(&self, mut i: usize, level: usize) -> Result<(Table<'i>, usize), Error> {
        let mut table = Table::new();
        let mut comma = true;
        loop {
            match self.kinds[i] {
                tomllex::K_EndInline => break,
                tomllex::K_Comma => (comma, i) = (true, i + 1),
                tomllex::K_Bare | tomllex::K_Quoted | tomllex::K_Literal => {
                    if !comma {
                        return Err(Error::syntax(self.at(i), "',' between an inline table's keys", word_at(self.input, self.at(i))));
                    }
                    i = self.pair(&mut table, i, level)?;
                    comma = false;
                }
                // A line's end, a comment.
                _ => i += 1,
            }
        }
        // What dotted keys made in it is closed with it.
        close(&mut table);
        Ok((table, i + 1))
    }
}

/// The token after a key whose first part is token `i`: parts with a
/// dot between.
fn after_key(kinds: &[u8], mut i: usize) -> usize {
    while kinds.get(i + 1) == Some(&tomllex::K_Dot) {
        i += 2;
    }
    i + 1
}

#[cold]
fn too_deep(at: usize, max: usize) -> Error {
    Error::limit(at, "nesting", max)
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
