//! [`Reader`]: a cursor over a document, by which a [`Read<'_, Toml>`](crate::Read) reads
//! itself.
//!
//! A document is put together before anything is read from it, its
//! tables being written in pieces a file apart. The cursor then reads
//! as one over tokens does: a value, and after it the next; a table's
//! keys in turn, each before its value.

use crate::document::{Node, Table, What};
use crate::{Error, Key, Read, Toml};
use parso_format::{kind, Record};
use std::borrow::Cow;


/// How many of a container's items are still to be read.
pub type Items = usize;

/// A cursor over a document's values. `'t` is the document's lifetime: a
/// `&'t str` read from it borrows the document, and so the input where
/// the string stands whole in it.
#[derive(Clone)]
pub struct Reader<'t> {
    /// The value to be read next, where it is not the next of the
    /// innermost array: the root, and a table's value after its key.
    next: Option<&'t Node<'t>>,
    /// The containers that have something left, innermost last.
    open: Vec<Open<'t>>,
    /// Where the last value read stands.
    at: usize,
    /// The input, where the reader was made from a document of one: a
    /// key borrowed from it is drawn where it stands.
    input: Option<&'t str>,
    /// What an untagged enum's tries have read again, kept across a rewind.
    rereads: parso_core::read::Rereads,
    /// The untagged enums being read, each a level of nesting.
    nest: usize,
    /// How deep containers and untagged enums may nest together.
    depth: usize,
}

#[derive(Clone)]
enum Open<'t> {
    Table(std::slice::Iter<'t, (Cow<'t, str>, Node<'t>)>),
    Array(std::slice::Iter<'t, Node<'t>>),
}

impl<'t> Reader<'t> {
    pub(crate) fn new(root: &'t Node<'t>) -> Reader<'t> {
        Reader { next: Some(root), open: Vec::new(), at: 0, input: None, rereads: Default::default(), nest: 0, depth: <crate::Toml as crate::Format>::LIMITS.depth }
    }

    /// A reader of `root`, a document of `input`.
    pub(crate) fn of(root: &'t Node<'t>, input: &'t str, depth: usize) -> Reader<'t> {
        Reader { input: Some(input), depth, ..Reader::new(root) }
    }

    /// Where `key`, read when its value stood at `at`, is drawn in an
    /// error about it: its bytes in the input where it is a piece of
    /// it, else the value's place. A key with an escape in it was
    /// made, and stands nowhere.
    #[cold]
    pub fn key_span(&self, at: usize, key: &Key<'_>) -> std::ops::Range<usize> {
        let (Some(input), Key::Text(key)) = (self.input, key) else { return at..at };
        let (base, start) = (input.as_ptr() as usize, key.as_ptr() as usize);
        match start.checked_sub(base) {
            Some(from) if from + key.len() <= input.len() => from..from + key.len(),
            _ => at..at,
        }
    }

    /// Where the next value stands in the input, or the last where
    /// there is no next.
    pub fn pos(&self) -> usize {
        match (self.next, self.open.last()) {
            (Some(node), _) => node.at(),
            (None, Some(Open::Array(items))) => items.as_slice().first().map_or(self.at, |node| node.at()),
            (None, Some(Open::Table(pairs))) => pairs.clone().next().map_or(self.at, |(_, node)| node.at()),
            (None, None) => self.at,
        }
    }

    /// Where the value last read stands.
    pub(crate) fn last(&self) -> usize {
        self.at
    }

    /// The input from `at` on, or nothing where the document is of none.
    pub(crate) fn input_from(&self, at: usize) -> &'t [u8] {
        self.input.and_then(|input| input.as_bytes().get(at..)).unwrap_or(&[])
    }

    /// The next value, taken.
    pub(crate) fn take(&mut self) -> Result<&'t Node<'t>, Error> {
        let node = match self.next.take() {
            Some(node) => node,
            None => match self.open.last_mut() {
                Some(Open::Array(items)) => {
                    let node = items.next().expect("an open array has an item left");
                    if items.len() == 0 {
                        self.open.pop();
                    }
                    node
                }
                _ => return Err(Error::custom("a value was read where the document has none").with_span(self.at..self.at)),
            },
        };
        self.at = node.at();
        Ok(node)
    }

    /// An error at `node` for a reader that wanted something else.
    #[cold]
    pub(crate) fn unexpected(node: &Node<'_>, expected: &str) -> Error {
        Error::mismatch(node.at(), expected.to_owned(), node.what.name())
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: Read<'t, Toml>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Passes over one value.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        self.take().map(drop)
    }

    fn enter_table(&mut self, table: &'t Table<'t>) -> Items {
        if !table.is_empty() {
            self.open.push(Open::Table(table.iter()));
        }
        table.len()
    }

    fn enter_array(&mut self, items: &'t [Node<'t>]) -> Items {
        if !items.is_empty() {
            self.open.push(Open::Array(items.iter()));
        }
        items.len()
    }

    /// Enters a table: how many keys it has. Each is read by
    /// [`Reader::key`] and then its value.
    pub fn begin_table(&mut self) -> Result<Items, Error> {
        let node = self.take()?;
        match &node.what {
            What::Table(table) => Ok(self.enter_table(table)),
            _ => Err(Self::unexpected(node, "a table")),
        }
    }

    /// Enters an array: how many items it has, each read as a value.
    pub fn begin_array(&mut self) -> Result<Items, Error> {
        let node = self.take()?;
        match &node.what {
            What::Array(items) => Ok(self.enter_array(items)),
            _ => Err(Self::unexpected(node, "an array")),
        }
    }

    /// Enters what a struct is read from, a table or an array.
    pub fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        let node = self.take()?;
        match &node.what {
            What::Table(table) => Ok((Record::Map, self.enter_table(table))),
            What::Array(items) => Ok((Record::Array, self.enter_array(items))),
            _ => Err(Self::unexpected(node, "a table")),
        }
    }

    /// Enters an array that is to have `len` items.
    pub fn begin_array_of(&mut self, len: usize) -> Result<(), Error> {
        let at = self.pos();
        match self.begin_array()? {
            found if found == len => Ok(()),
            found => Err(Error::mismatch(at, format!("an array of {len}"), format!("one of {found}"))),
        }
    }

    /// Takes one item's place in a container: whether there was one.
    #[inline]
    pub fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
        match *items {
            0 => Ok(false),
            _ => {
                *items -= 1;
                Ok(true)
            }
        }
    }

    /// The next key of the table entered, as text.
    pub fn key_str(&mut self) -> Result<&'t str, Error> {
        let Some(Open::Table(pairs)) = self.open.last_mut() else {
            return Err(Error::custom("a key was read where no table is open").with_span(self.at..self.at));
        };
        let (key, node) = pairs.next().expect("an open table has a key left");
        if pairs.len() == 0 {
            self.open.pop();
        }
        self.next = Some(node);
        Ok(key)
    }

    /// The next key of the table entered, as the derive compares it.
    #[inline]
    pub fn key(&mut self) -> Result<Key<'t>, Error> {
        self.key_str().map(|key| Key::Text(key.as_bytes()))
    }

    /// An enum's variant: its name, and whether it holds a value, which
    /// is then read next. A variant of no fields is its name, a string;
    /// any other a table of one key, its name.
    pub fn begin_variant(&mut self) -> Result<(Key<'t>, bool), Error> {
        let node = self.take()?;
        match &node.what {
            What::String(name) => Ok((Key::Text(name.as_bytes()), false)),
            What::Table(table) if table.len() == 1 => {
                self.enter_table(table);
                Ok((Key::Text(self.key_str()?.as_bytes()), true))
            }
            _ => Err(Self::unexpected(node, "a variant's name, or a table of one key, its name")),
        }
    }

    /// The kind of the value ahead, [`kind`]'s bits: what an untagged
    /// enum tries its variants by. Any where none is ahead. A number is
    /// the integer kind or the float kind, what writes it says.
    pub fn value_kind(&self) -> u16 {
        let node = match (self.next, self.open.last()) {
            (Some(node), _) => node,
            (None, Some(Open::Array(items))) => match items.as_slice().first() {
                Some(node) => node,
                None => return kind::ANY,
            },
            _ => return kind::ANY,
        };
        match node.what {
            What::String(_) => kind::TEXT,
            What::Integer(_) => kind::INT,
            What::Float(_) => kind::FLOAT,
            What::Boolean(_) => kind::BOOL,
            What::Datetime(_) => kind::OTHER,
            What::Array(_) => kind::ARRAY,
            What::Table(_) => kind::MAP,
        }
    }

    /// An untagged enum's read begins, a level of nesting as an array
    /// or a table is: a variant that holds the enum ends at the limit.
    pub fn enter_untagged(&mut self) -> Result<(), Error> {
        self.nest += 1;
        match self.open.len() + self.nest > self.depth {
            true => Err(Error::limit(self.pos(), "nesting", self.depth)),
            false => Ok(()),
        }
    }

    /// The level [`Reader::enter_untagged`] took, back after a variant read.
    pub fn exit_untagged(&mut self) {
        self.nest -= 1;
    }

    /// Rewinds to `mark` for a second pass, charging `Rereads`.
    #[cold]
    pub fn reread(&mut self, mark: &Self) -> Result<(), Error> {
        let mut rereads = self.rereads;
        rereads.charge(mark.pos().min(self.pos()), mark.pos().max(self.pos()))?;
        self.clone_from(mark);
        self.rereads = rereads;
        Ok(())
    }

    /// After an untagged enum's variant failed with `e`: back to `mark`
    /// for the next to try, but not past a limit, and what the tries
    /// read again charged ([`Rereads`](parso_core::read::Rereads)).
    #[cold]
    pub fn retry(&mut self, mark: &Self, e: Error) -> Result<(), Error> {
        if matches!(e.kind(), crate::ErrorKind::Limit { .. }) {
            return Err(e);
        }
        let mut rereads = self.rereads;
        rereads.charge(mark.pos().min(self.pos()), mark.pos().max(self.pos()))?;
        self.clone_from(mark);
        self.rereads = rereads;
        Ok(())
    }

    /// After the values of [`Reader::begin_array_of`]: nothing, the
    /// array's length having been held to there.
    #[inline(always)]
    pub fn end_array_of(&mut self, _len: usize) -> Result<(), Error> {
        Ok(())
    }

    /// After what a variant holds: nothing, its table having been held
    /// to one key where it was begun.
    #[inline(always)]
    pub fn end_variant(&mut self, _held: bool) -> Result<(), Error> {
        Ok(())
    }
}

/// The reader's words for `parso_format::find_tag`, which a tagged
/// enum's read finds its tag by: each the inherent one above.
impl<'t> parso_format::RecordReader<'t> for Reader<'t> {
    type Items = Items;
    #[inline]
    fn pos(&self) -> usize {
        self.pos()
    }
    #[inline]
    fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        self.begin_record()
    }
    #[inline]
    fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
        self.more(items)
    }
    #[inline]
    fn key(&mut self) -> Result<Key<'t>, Error> {
        self.key()
    }
    #[inline]
    fn skip_value(&mut self) -> Result<(), Error> {
        self.skip_value()
    }
}
