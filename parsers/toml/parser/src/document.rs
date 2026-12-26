//! A document put together: the grammar's tree of lines made into the
//! one table they say, by the rules no grammar holds. A table is defined
//! once; a header may pass through tables other headers made and may not
//! reopen one a dotted key or an inline table made; `[[name]]` adds a
//! table to an array only headers made.

use crate::datetime::Datetime;
use crate::grammar::toml::{grammar as toml_grammar, semantics::{self, Semantics}, token as tomllex};
use crate::{text, Error, ErrorKind, Expected, Found};
use parso_core::lr::ParseError;
use parso_core::modes::ModedLexError;
use parso_core::span::Span;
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

pub(crate) enum EntrySlot<'a, 'i> {
    Occupied(usize, &'a mut Node<'i>),
    Vacant(Vacant<'a, 'i>),
}

pub(crate) struct Vacant<'a, 'i> {
    table: &'a mut Table<'i>,
    name: Cow<'i, str>,
}

impl<'a, 'i> Vacant<'a, 'i> {
    pub fn insert_at(self, node: Node<'i>) -> usize {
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
        at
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

    pub fn entry_slot<'a>(&'a mut self, name: Cow<'i, str>) -> EntrySlot<'a, 'i> {
        match self.find(&name) {
            Some(k) => EntrySlot::Occupied(k, &mut self.pairs[k].1),
            None => EntrySlot::Vacant(Vacant { table: self, name }),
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

/// Reads `input` into its root table in a single verified `WalkIr`
/// semantic pass: no grammar tree is built, and syntax errors keep
/// priority over semantic findings.
pub(crate) fn parse(input: &str, depth: usize) -> Result<Node<'_>, Error> {
    let (scan, _) = tomllex::structural_open(input).map_err(|e| no_token(input, e))?;
    let mut builder = Builder::new(input, depth);
    // An input that ends in a mode ends in a comment, or the grammar refuses it.
    match toml_grammar::semantics::parse_tokens(input, &scan.spans, &scan.kinds, &mut builder) {
        Ok(()) => Ok(Node::new(0, How::Header, What::Table(builder.finish()))),
        Err(semantics::Error::Semantic(e)) => Err(e),
        Err(semantics::Error::Syntax(_)) => {
            toml_grammar::parse_kinds(&scan.kinds, &mut Vec::new()).map_err(|e| refused(input, &scan, &e))?;
            unreachable!("the same walk over the same tokens refused")
        }
    }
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

#[derive(Clone, Copy)]
enum PartKind {
    Bare,
    Quoted,
    Literal,
}

#[derive(Clone, Copy)]
enum PathStep {
    Key(usize),
    ArrayLast(usize),
}

enum Frame<'i> {
    Array { at: u32, items: Vec<Node<'i>>, date: Option<usize>, comma: bool },
    Inline { at: u32, table: Table<'i>, comma: bool, has_dotted: bool },
}

pub(crate) struct PendingPair {
    saved_level: usize,
    dotted_len: usize,
    slot: usize,
}

fn decode_part<'i>(kind: PartKind, token: &'i str, at: usize) -> Result<Cow<'i, str>, Error> {
    Ok(match kind {
        PartKind::Quoted => text::basic(token, at)?,
        PartKind::Literal => Cow::Borrowed(text::literal(token)),
        PartKind::Bare => Cow::Borrowed(token),
    })
}

fn current_table<'t, 'i>(root: &'t mut Table<'i>, path: &[PathStep]) -> &'t mut Table<'i> {
    let mut cur = root;
    for &step in path {
        cur = match step {
            PathStep::Key(slot) => match &mut cur.pairs[slot].1.what {
                What::Table(t) => t,
                _ => unreachable!("a path key holds a table"),
            },
            PathStep::ArrayLast(slot) => match &mut cur.pairs[slot].1.what {
                What::Array(items) => match items.last_mut() {
                    Some(Node { what: What::Table(t), .. }) => t,
                    _ => unreachable!("an array by headers holds tables, and one at least"),
                },
                _ => unreachable!("a path array holds an array"),
            },
        };
    }
    cur
}

#[inline]
fn active_table<'t, 'i>(active: &'t mut Table<'i>, open: &'t mut [Frame<'i>]) -> &'t mut Table<'i> {
    match open.last_mut() {
        Some(Frame::Inline { table, .. }) => table,
        _ => active,
    }
}

struct Builder<'i> {
    input: &'i str,
    max: usize,
    root: Table<'i>,
    active: Table<'i>,
    current_path: Vec<PathStep>,
    level: usize,
    open: Vec<Frame<'i>>,
    first_key: Option<(PartKind, &'i str, usize)>,
    key_rest: Vec<(PartKind, &'i str, usize)>,
    dotted_stack: Vec<usize>,
}

impl<'i> Builder<'i> {
    fn new(input: &'i str, max: usize) -> Self {
        Builder {
            input,
            max,
            root: Table::new(),
            active: Table::new(),
            current_path: Vec::new(),
            level: 0,
            open: Vec::new(),
            first_key: None,
            key_rest: Vec::new(),
            dotted_stack: Vec::new(),
        }
    }

    #[inline]
    fn flush_active(&mut self) {
        if self.current_path.is_empty() {
            self.root = std::mem::take(&mut self.active);
        } else {
            *current_table(&mut self.root, &self.current_path) = std::mem::take(&mut self.active);
        }
    }

    #[inline]
    fn finish(mut self) -> Table<'i> {
        if self.current_path.is_empty() {
            self.active
        } else {
            *current_table(&mut self.root, &self.current_path) = self.active;
            self.root
        }
    }

    #[inline]
    fn nest(&self, at: usize, level: usize, levels: usize) -> Result<usize, Error> {
        match level + levels {
            level if level > self.max => Err(too_deep(at, self.max)),
            level => Ok(level),
        }
    }

    #[inline]
    fn push_part(&mut self, kind: PartKind, span: Span, text: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        if self.first_key.is_none() {
            if let Some(Frame::Inline { comma: false, .. }) = self.open.last() {
                return Err(Error::syntax(at, "',' between an inline table's keys", word_at(self.input, at)));
            }
            self.first_key = Some((kind, text, at));
        } else {
            self.key_rest.push((kind, text, at));
        }
        Ok(())
    }

    fn header_impl(&mut self, at: usize, tables: bool) -> Result<(), Error> {
        self.flush_active();
        self.current_path.clear();
        let first = self.first_key.take().expect("a key part");
        let max = self.max;
        let mut depth_add = 1 + self.key_rest.len() + usize::from(tables);
        let mut within = &mut self.root;
        let last = if self.key_rest.is_empty() {
            first
        } else {
            let last_idx = self.key_rest.len() - 1;
            let intermediates = std::iter::once(first).chain(self.key_rest[..last_idx].iter().copied());
            for (kind, token, name_at) in intermediates {
                let name = decode_part(kind, token, name_at)?;
                let slot = match within.entry_slot(name) {
                    EntrySlot::Vacant(vacant) => vacant.insert_at(table(at, How::Passed)),
                    EntrySlot::Occupied(slot, _) => slot,
                };
                within = match &mut within.pairs[slot].1 {
                    Node { how: How::Passed | How::Header | How::Dotted, what: What::Table(table), .. } => {
                        self.current_path.push(PathStep::Key(slot));
                        table
                    }
                    Node { how: How::Header, what: What::Array(items), .. } => match items.last_mut() {
                        Some(Node { what: What::Table(table), .. }) => {
                            depth_add += 1;
                            self.current_path.push(PathStep::ArrayLast(slot));
                            table
                        }
                        _ => unreachable!("an array by headers holds tables, and one at least"),
                    },
                    node => {
                        return Err(Error::mismatch(name_at, format!("{} to be a table to add to", shown(self.input, name_at)), held(node)));
                    }
                };
            }
            self.key_rest[last_idx]
        };
        if depth_add > max {
            return Err(too_deep(at, max));
        }
        let level = depth_add;
        let (kind, token, name_at) = last;
        let name = decode_part(kind, token, name_at)?;
        let slot = match within.entry_slot(name) {
            EntrySlot::Vacant(vacant) => {
                let node = match tables {
                    false => table(at, How::Header),
                    true => Node::new(at, How::Header, What::Array(vec![table(at, How::Header)])),
                };
                vacant.insert_at(node)
            }
            EntrySlot::Occupied(slot, node) => {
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
                slot
            }
        };
        self.active = match &mut within.pairs[slot].1.what {
            What::Table(t) => {
                self.current_path.push(PathStep::Key(slot));
                std::mem::take(t)
            }
            What::Array(items) => {
                self.current_path.push(PathStep::ArrayLast(slot));
                match items.last_mut() {
                    Some(Node { what: What::Table(t), .. }) => std::mem::take(t),
                    _ => unreachable!("an array by headers holds tables, and one at least"),
                }
            }
            _ => unreachable!("a header makes a table or an array of them"),
        };
        self.level = level;
        self.key_rest.clear();
        Ok(())
    }

    #[inline]
    fn check_item_comma(&self, at: usize) -> Result<(), Error> {
        match self.open.last() {
            Some(Frame::Array { comma: true, .. }) => Ok(()),
            Some(Frame::Array { comma: false, .. }) => {
                Err(Error::syntax(at, "',' between an array's items", word_at(self.input, at)))
            }
            _ => unreachable!("an item stands inside an array"),
        }
    }

    #[inline]
    fn push_item(&mut self, node: Node<'i>, date: Option<usize>) {
        match self.open.last_mut() {
            Some(Frame::Array { items, date: last_date, comma, .. }) => {
                items.push(node);
                *last_date = date;
                *comma = false;
            }
            _ => unreachable!("an item stands inside an array"),
        }
    }

    #[inline]
    fn begin_value_array(&mut self, at: usize) -> Result<(), Error> {
        self.level = self.nest(at, self.level, 1)?;
        self.open.push(Frame::Array { at: at as u32, items: Vec::new(), date: None, comma: true });
        Ok(())
    }

    #[inline]
    fn begin_value_inline(&mut self, at: usize) -> Result<(), Error> {
        self.level = self.nest(at, self.level, 1)?;
        self.open.push(Frame::Inline { at: at as u32, table: Table::new(), comma: true, has_dotted: false });
        Ok(())
    }

    #[inline]
    fn begin_item_container(&mut self, at: usize, inline: bool) -> Result<(), Error> {
        self.check_item_comma(at)?;
        if let Some(Frame::Array { comma, date, .. }) = self.open.last_mut() {
            *comma = false;
            *date = None;
        }
        self.level = self.nest(at, self.level, 1)?;
        let frame = if inline {
            Frame::Inline { at: at as u32, table: Table::new(), comma: true, has_dotted: false }
        } else {
            Frame::Array { at: at as u32, items: Vec::new(), date: None, comma: true }
        };
        self.open.push(frame);
        Ok(())
    }

    #[inline]
    fn pop_array(&mut self) -> Node<'i> {
        self.level -= 1;
        match self.open.pop() {
            Some(Frame::Array { at, items, .. }) => Node::new(at as usize, How::Value, What::Array(items)),
            _ => unreachable!("an array frame was opened"),
        }
    }

    #[inline]
    fn pop_inline(&mut self) -> Node<'i> {
        self.level -= 1;
        match self.open.pop() {
            Some(Frame::Inline { at, mut table, has_dotted, .. }) => {
                if has_dotted {
                    close(&mut table);
                }
                Node::new(at as usize, How::Value, What::Table(table))
            }
            _ => unreachable!("an inline table frame was opened"),
        }
    }
}

impl<'i> Semantics<'i> for Builder<'i> {
    type Error = Error;
    type Document = ();
    type Header = ();
    type Tables = ();
    type Part = ();
    type Value = Node<'i>;
    type BeginArray = ();
    type BeginInline = ();
    type Item = ();
    type BeginNestedArray = ();
    type BeginNestedInline = ();
    type Sep = ();
    type Comma = ();
    type PairKey = PendingPair;
    type Pair = ();

    #[inline]
    fn document_document(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    #[inline]
    fn header(&mut self, span: Span) -> Result<(), Error> {
        self.header_impl(span.start as usize, false)
    }

    #[inline]
    fn tables(&mut self, span: Span) -> Result<(), Error> {
        self.header_impl(span.start as usize, true)
    }

    #[inline]
    fn part_bare(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.push_part(PartKind::Bare, span, text)
    }

    #[inline]
    fn part_quoted(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.push_part(PartKind::Quoted, span, text)
    }

    #[inline]
    fn part_literal(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.push_part(PartKind::Literal, span, text)
    }

    #[inline]
    fn pair_key(&mut self, _span: Span) -> Result<PendingPair, Error> {
        let saved_level = self.level;
        let first = self.first_key.take().expect("a key part");
        let dotted_len = self.key_rest.len();
        if let Some(Frame::Inline { comma, has_dotted, .. }) = self.open.last_mut() {
            *comma = false;
            if dotted_len > 0 {
                *has_dotted = true;
            }
        }
        let mut within = active_table(&mut self.active, &mut self.open);
        if dotted_len == 0 {
            let (kind, token, name_at) = first;
            let name = decode_part(kind, token, name_at)?;
            let slot = match within.entry_slot(name) {
                EntrySlot::Vacant(vacant) => vacant.insert_at(Node::new(0, How::Value, What::Boolean(false))),
                EntrySlot::Occupied(_, was) => return Err(twice(self.input, name_at, "key", was.at())),
            };
            return Ok(PendingPair { saved_level, dotted_len: 0, slot });
        }
        let mut level = self.level;
        let last_idx = dotted_len - 1;
        let intermediates = std::iter::once(first).chain(self.key_rest[..last_idx].iter().copied());
        for (kind, token, name_at) in intermediates {
            let name = decode_part(kind, token, name_at)?;
            level = match level + 1 {
                next if next > self.max => return Err(too_deep(name_at, self.max)),
                next => next,
            };
            let slot = match within.entry_slot(name) {
                EntrySlot::Vacant(vacant) => vacant.insert_at(table(name_at, How::Dotted)),
                EntrySlot::Occupied(slot, _) => slot,
            };
            within = match &mut within.pairs[slot].1 {
                Node { how: How::Dotted, what: What::Table(table), .. } => {
                    self.dotted_stack.push(slot);
                    table
                }
                Node { how: how @ How::Passed, what: What::Table(table), .. } => {
                    *how = How::Dotted;
                    self.dotted_stack.push(slot);
                    table
                }
                Node { what: What::Table(_), from, .. } => {
                    return Err(twice(self.input, name_at, "table", *from as usize));
                }
                node => {
                    return Err(Error::mismatch(name_at, format!("{} to be a table to add to", shown(self.input, name_at)), held(node)));
                }
            };
        }
        let (kind, token, name_at) = self.key_rest[last_idx];
        let name = decode_part(kind, token, name_at)?;
        let slot = match within.entry_slot(name) {
            EntrySlot::Vacant(vacant) => vacant.insert_at(Node::new(0, How::Value, What::Boolean(false))),
            EntrySlot::Occupied(_, was) => return Err(twice(self.input, name_at, "key", was.at())),
        };
        self.level = level;
        self.key_rest.clear();
        Ok(PendingPair { saved_level, dotted_len, slot })
    }

    #[inline]
    fn pair_pair(&mut self, _span: Span, pending: PendingPair, node: Node<'i>) -> Result<(), Error> {
        let mut within = active_table(&mut self.active, &mut self.open);
        if pending.dotted_len > 0 {
            let start = self.dotted_stack.len() - pending.dotted_len;
            for &slot in &self.dotted_stack[start..] {
                within = match &mut within.pairs[slot].1.what {
                    What::Table(t) => t,
                    _ => unreachable!("a dotted path holds tables"),
                };
            }
            self.dotted_stack.truncate(start);
        }
        within.pairs[pending.slot].1 = node;
        self.level = pending.saved_level;
        Ok(())
    }

    #[inline]
    fn value_string(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::String(text::basic(token, at)?)))
    }

    #[inline]
    fn value_lines(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::String(text::lines(token, at)?)))
    }

    #[inline]
    fn value_literal(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        Ok(Node::new(span.start as usize, How::Value, What::String(Cow::Borrowed(text::literal(token)))))
    }

    #[inline]
    fn value_raw_lines(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        Ok(Node::new(span.start as usize, How::Value, What::String(Cow::Borrowed(text::raw_lines(token)))))
    }

    #[inline]
    fn value_integer(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::Integer(text::integer(token, at)?)))
    }

    #[inline]
    fn value_float(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::Float(text::float(token, at)?)))
    }

    #[inline]
    fn value_boolean(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        Ok(Node::new(span.start as usize, How::Value, What::Boolean(token == "true")))
    }

    #[inline]
    fn value_date_time(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?)))
    }

    #[inline]
    fn value_date(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?)))
    }

    #[inline]
    fn value_time(&mut self, span: Span, token: &'i str) -> Result<Node<'i>, Error> {
        let at = span.start as usize;
        Ok(Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?)))
    }

    #[inline]
    fn begin_array(&mut self, span: Span) -> Result<(), Error> {
        self.begin_value_array(span.start as usize)
    }

    #[inline]
    fn value_array(&mut self, _span: Span, _begin: ()) -> Result<Node<'i>, Error> {
        Ok(self.pop_array())
    }

    #[inline]
    fn begin_inline(&mut self, span: Span) -> Result<(), Error> {
        self.begin_value_inline(span.start as usize)
    }

    #[inline]
    fn value_inline(&mut self, _span: Span, _begin: ()) -> Result<Node<'i>, Error> {
        Ok(self.pop_inline())
    }

    #[inline]
    fn sep(&mut self, _span: Span) -> Result<(), Error> {
        if let Some(Frame::Array { comma, date, .. }) = self.open.last_mut() {
            *comma = true;
            *date = None;
        }
        Ok(())
    }

    #[inline]
    fn comma(&mut self, _span: Span) -> Result<(), Error> {
        if let Some(Frame::Inline { comma, .. }) = self.open.last_mut() {
            *comma = true;
        }
        Ok(())
    }

    #[inline]
    fn item_string(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::String(text::basic(token, at)?));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_lines(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::String(text::lines(token, at)?));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_literal(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::String(Cow::Borrowed(text::literal(token))));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_raw_lines(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::String(Cow::Borrowed(text::raw_lines(token))));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_integer(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::Integer(text::integer(token, at)?));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_float(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::Float(text::float(token, at)?));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_boolean(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::Boolean(token == "true"));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_date_time(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?));
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn item_date(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let at = span.start as usize;
        self.check_item_comma(at)?;
        let node = Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?));
        self.push_item(node, Some(at));
        Ok(())
    }

    #[inline]
    fn item_time(&mut self, span: Span, token: &'i str) -> Result<(), Error> {
        let (at, end) = (span.start as usize, span.end as usize);
        let Some(Frame::Array { items, date, comma, .. }) = self.open.last_mut() else {
            unreachable!("an item stands inside an array");
        };
        if *comma {
            items.push(Node::new(at, How::Value, What::Datetime(Datetime::parse(token, at)?)));
            *date = None;
            *comma = false;
            return Ok(());
        }
        if let Some(from) = *date
            && from + 11 == at
            && self.input.as_bytes()[at - 1] == b' '
        {
            let node = items.last_mut().expect("the date is there");
            node.what = What::Datetime(Datetime::parse(&self.input[from..end], from)?);
            *date = None;
            *comma = false;
            return Ok(());
        }
        Err(Error::syntax(at, "',' between an array's items", word_at(self.input, at)))
    }

    #[inline]
    fn item_zoned(&mut self, span: Span, _token: &'i str) -> Result<(), Error> {
        let (at, end) = (span.start as usize, span.end as usize);
        let Some(Frame::Array { items, date, comma, .. }) = self.open.last_mut() else {
            unreachable!("an item stands inside an array");
        };
        if *comma {
            return Err(Error::syntax(at, "a date and a space before a time with an offset", "none"));
        }
        if let Some(from) = *date
            && from + 11 == at
            && self.input.as_bytes()[at - 1] == b' '
        {
            let node = items.last_mut().expect("the date is there");
            node.what = What::Datetime(Datetime::parse(&self.input[from..end], from)?);
            *date = None;
            *comma = false;
            return Ok(());
        }
        Err(Error::syntax(at, "',' between an array's items", word_at(self.input, at)))
    }

    #[inline]
    fn begin_nested_array(&mut self, span: Span) -> Result<(), Error> {
        self.begin_item_container(span.start as usize, false)
    }

    #[inline]
    fn item_array(&mut self, _span: Span, _begin: ()) -> Result<(), Error> {
        let node = self.pop_array();
        self.push_item(node, None);
        Ok(())
    }

    #[inline]
    fn begin_nested_inline(&mut self, span: Span) -> Result<(), Error> {
        self.begin_item_container(span.start as usize, true)
    }

    #[inline]
    fn item_inline(&mut self, _span: Span, _begin: ()) -> Result<(), Error> {
        let node = self.pop_inline();
        self.push_item(node, None);
        Ok(())
    }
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
    let bytes = rest.as_bytes();
    let end = match bytes.first() {
        None => 0,
        Some(&b'"') => {
            let mut i = 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            i.min(bytes.len())
        }
        Some(&b'\'') => rest[1..].find('\'').map_or(rest.len(), |i| i + 2),
        Some(_) => rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len()),
    };
    format!("`{}`", &rest[..end])
}
