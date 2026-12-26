//! [`Reader`]: the cursor a [`Read<'_, Bson>`](crate::Read) reads from.
//!
//! The cursor is the one `parser!` makes of the grammar: a token lexed
//! ahead, `next_element` and `peek_element` by the grammar's choice of
//! production, `skip_element` by its recognizer. What is here is BSON's
//! words over it, a document, an array, an element's name, a struct's
//! fields, an enum's variant, none of which knows a byte of the format.
//!
//! An element is its name and its value in one token, so a name is
//! read off the token ahead and the value's read takes the token.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::bson::token::{K_Doc, K_End, K_Stop};
use crate::grammar::{name, CLOSING};
use crate::Error;
use parso_format::{kind, Key, Record};

pub use parso_core::counted::Token;

/// A cursor over one BSON input.
///
/// A read by hand goes value by value: [`Reader::value`] for a type
/// that reads itself, or [`Reader::begin_document`] and
/// [`Reader::begin_array`], and then for as long as [`Reader::more`]
/// says so an element, its name by [`Reader::key`] before its value.
///
/// It derefs to the grammar's cursor, `next_element`, `peek_element`
/// and `skip_element` among what it has.
#[derive(Clone)]
pub struct Reader<'i> {
    cur: crate::grammar::bson::Reader<'i>,
    /// What a projection lets a read see, [`crate::project`]; `None`
    /// for every other read, which then costs a test of it where a
    /// container opens, and nothing per element: a container a
    /// projection opens says so in its [`Items`].
    filter: Option<Box<Filter>>,
}

impl<'i> std::ops::Deref for Reader<'i> {
    type Target = crate::grammar::bson::Reader<'i>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.cur
    }
}

impl std::ops::DerefMut for Reader<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.cur
    }
}


/// A document or an array being read: whether its end has been taken,
/// and whether a projection is choosing its elements. Read through by
/// [`Reader::more`]; neither says how many elements it has.
#[derive(Debug)]
pub struct Items(u8);

/// What [`Items`] holds: open, every element seen by the read; read to
/// its end; open, a projection's [`Filter`] letting elements through.
const OPEN: u8 = 0;
const DONE: u8 = 1;
const PROJECTED: u8 = 2;

impl<'i> Reader<'i> {
    /// A cursor at the start of `input`.
    pub fn new(input: &'i [u8]) -> Self {
        Reader { cur: crate::grammar::bson::Reader::new(input), filter: None }
    }

    /// A cursor at the start of `input` that lets a read see, of the
    /// document there, only the elements `paths` name: what
    /// [`crate::project`] reads through.
    pub(crate) fn projecting(input: &'i [u8], paths: &[&str]) -> Self {
        Reader { cur: crate::grammar::bson::Reader::new(input), filter: Some(Box::new(Filter::new(paths))) }
    }

    /// The same cursor under `limits`: containers nest as deep as
    /// `limits.depth`. Asked before the first read.
    pub fn with_limits(mut self, limits: parso_format::Limits) -> Self {
        self.lexer_mut().set_max_depth(limits.depth);
        self
    }

    /// Remaining nesting depth before the token currently ahead.
    #[doc(hidden)]
    #[inline]
    pub fn remaining_depth(&self) -> usize {
        self.lexer().max_depth().saturating_sub(self.lexer().depth_before())
    }

    /// Lightweight base snapshot holding the whole input with empty stacks.
    #[doc(hidden)]
    #[inline]
    pub fn base_snapshot(&self) -> Self {
        Reader {
            cur: crate::grammar::bson::Reader::from_ahead(self.lexer().base_snapshot()),
            filter: self.filter.clone(),
        }
    }

    /// Lightweight zero-frame reader over `input[start..end]` with `max_depth`.
    #[doc(hidden)]
    #[inline]
    pub fn slice_value(&self, start: usize, end: usize, max_depth: usize) -> Self {
        Reader {
            cur: crate::grammar::bson::Reader::from_ahead(self.lexer().slice_at(start, end, max_depth)),
            filter: self.filter.clone(),
        }
    }

    /// Marks the pending value ahead for replay.
    #[doc(hidden)]
    #[inline]
    pub fn save_pending(&self) -> usize {
        self.pos()
    }

    /// The input's bytes from `at` to the next token: what a value read
    /// since `at` stood on, as a kept field's raw bytes are taken.
    #[doc(hidden)]
    #[inline]
    pub fn raw_since(&self, at: usize) -> &'i [u8] {
        &self.lexer().input()[at..self.pos()]
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: crate::Read<'i, crate::Bson>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Whether a document stands here: the outermost one, or an
    /// element that is one.
    #[inline]
    pub fn at_document(&self) -> bool {
        self.peek_element() == Some(Prod::sub) || self.peek().is_some_and(|token| token.kind == K_Doc)
    }

    #[inline]
    pub(crate) fn at_top_document_unfiltered(&self) -> bool {
        self.filter.is_none() && self.peek().is_some_and(|token| token.kind == K_Doc)
    }

    /// Passes over one value, the outermost document or an element.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        if self.peek_element().is_some() {
            return self.skip_element();
        }
        let mut items = self.begin_document()?;
        while self.more(&mut items)? {
            self.skip_element()?;
        }
        Ok(())
    }

    /// The kind of the value ahead, [`kind`]'s bits: what an untagged
    /// enum tries its variants by. Any where nothing is ahead. A number
    /// is the integer kind or the float kind, what writes it says.
    pub fn value_kind(&self) -> u16 {
        if self.at_document() {
            return kind::MAP;
        }
        match self.peek_element() {
            Some(Prod::null | Prod::undefined) => kind::NULL,
            Some(Prod::bool) => kind::BOOL,
            Some(Prod::double | Prod::decimal) => kind::FLOAT,
            Some(Prod::int32 | Prod::int64) => kind::INT,
            Some(Prod::string) => kind::TEXT,
            Some(Prod::binary) => kind::BYTES,
            Some(Prod::array) => kind::ARRAY,
            Some(Prod::oid | Prod::date | Prod::regex | Prod::pointer | Prod::code | Prod::symbol | Prod::scoped | Prod::stamp | Prod::max_key | Prod::min_key) => kind::OTHER,
            _ => kind::ANY,
        }
    }

    /// Consumes a `null` element if one stands next.
    #[doc(hidden)]
    pub fn take_null(&mut self) -> Result<bool, Error> {
        if self.peek_element() == Some(Prod::null) {
            self.next("null")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Rewinds to `mark` for a second pass, charging `Rereads`.
    #[cold]
    pub fn reread(&mut self, mark: &Self) -> Result<(), Error> {
        self.cur.reread(&mark.cur)?;
        self.filter.clone_from(&mark.filter);
        Ok(())
    }

    /// After an untagged enum's variant failed with `e`: back to `mark`
    /// for the next to try, the grammar's cursor's
    /// `retry`, and what a projection lets through as it was there.
    #[cold]
    pub fn retry(&mut self, mark: &Self, e: Error) -> Result<(), Error> {
        self.cur.retry(&mark.cur, e)?;
        self.filter.clone_from(&mark.filter);
        Ok(())
    }

    /// Takes a document's opening; its elements are the caller's to
    /// read, for as long as [`Reader::more`] says there is one.
    #[inline]
    pub fn begin_document(&mut self) -> Result<Items, Error> {
        if !self.at_document() {
            return Err(self.mistyped("a document"));
        }
        if self.filter.is_some() {
            return self.opening("a document");
        }
        self.next("a document")?;
        Ok(Items(OPEN))
    }

    /// Takes an array's opening; its values are the caller's to read,
    /// for as long as [`Reader::more`] says there is one.
    #[inline]
    pub fn begin_array(&mut self) -> Result<Items, Error> {
        if self.peek_element() != Some(Prod::array) {
            return Err(self.mistyped("an array"));
        }
        if self.filter.is_some() {
            return self.opening("an array");
        }
        self.next("an array")?;
        Ok(Items(OPEN))
    }

    /// Whether the container `items` are of has one more element,
    /// which the caller then reads. `false` at the container's end,
    /// which is taken, and `false` from then on.
    #[inline]
    pub fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
        if items.0 != OPEN {
            return match items.0 {
                DONE => Ok(false),
                _ => self.more_projected(items),
            };
        }
        if self.peek_element().is_some() {
            return Ok(true);
        }
        self.close()?;
        items.0 = DONE;
        Ok(false)
    }

    /// Takes a container's end: the zero byte after its last element,
    /// and the end of the bytes its length counted.
    fn close(&mut self) -> Result<(), Error> {
        self.expect(K_Stop, "an element")?;
        self.expect(K_End, "the end of a document's bytes")?;
        Ok(())
    }

    /// [`Reader::close`] where a projection may have a frame for the
    /// container, which goes with it: a tuple's end, a variant's.
    fn close_any(&mut self) -> Result<(), Error> {
        self.close()?;
        if let Some(filter) = &mut self.filter {
            filter.frames.pop();
        }
        Ok(())
    }

    /// Where the key read at `at` is drawn in an error about it: the
    /// key's own bytes start there, and a point is enough.
    #[cold]
    pub fn key_span(&self, at: usize, _key: &Key<'_>) -> std::ops::Range<usize> {
        at..at
    }

    /// The name of the element that stands here, its bytes as they
    /// are, not held to UTF-8: to be matched against names that are.
    /// The element is not taken: its value's read takes it.
    #[inline]
    pub fn key(&mut self) -> Result<Key<'i>, Error> {
        self.name().map(Key::Text)
    }

    /// The element's name, as [`Reader::key`] gives it.
    #[inline]
    fn name(&mut self) -> Result<&'i [u8], Error> {
        match self.peek() {
            Some(token) if self.peek_element().is_some() => Ok(name(self.lexer().bytes(token))),
            _ => Err(self.mistyped("an element")),
        }
    }

    /// [`Reader::key`] as text, an error where it is not UTF-8.
    pub fn key_str(&mut self) -> Result<&'i str, Error> {
        let at = self.pos() + 1;
        let name = self.name()?;
        std::str::from_utf8(name).map_err(|e| Error::syntax(at + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8"))
    }

    /// Takes the opening of a struct's fields, a document of them by
    /// name or an array of them in order, and says which.
    #[inline]
    pub fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        match self.peek_element() {
            Some(Prod::array) => Ok((Record::Array, self.begin_array()?)),
            _ if self.at_document() => Ok((Record::Map, self.begin_document()?)),
            _ => Err(self.mistyped("a document or an array")),
        }
    }

    /// Takes the opening of an array that is to have exactly `len`
    /// values, a tuple; [`Reader::end_array_of`] after them.
    pub fn begin_array_of(&mut self, _len: usize) -> Result<(), Error> {
        self.begin_array().map(|_| ())
    }

    /// Takes the end of an array of `len` values, all read.
    pub fn end_array_of(&mut self, len: usize) -> Result<(), Error> {
        if self.filter.is_some() {
            let mut rest = Items(PROJECTED);
            if self.more(&mut rest)? {
                return Err(Error::mismatch(self.pos(), format!("an array of {len}"), "a longer one"));
            }
            return Ok(());
        }
        if self.peek_element().is_some() {
            return Err(Error::mismatch(self.pos(), format!("an array of {len}"), "a longer one"));
        }
        self.close_any()
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it, for the caller to read: a string alone is a variant
    /// that holds nothing, and a document of one element is a name and
    /// what the variant holds. [`Reader::end_variant`] after it.
    pub fn begin_variant(&mut self) -> Result<(Key<'i>, bool), Error> {
        if !self.at_document() {
            return Ok((Key::Text(self.value::<&'i str>()?.as_bytes()), false));
        }
        let at = self.pos();
        let mut items = self.begin_document()?;
        if !self.more(&mut items)? {
            return Err(Error::mismatch(at, "a document of one element, a variant", "one of none"));
        }
        Ok((Key::Text(self.key_str()?.as_bytes()), true))
    }

    /// Takes the end of a variant's document, what it holds read.
    pub fn end_variant(&mut self, held: bool) -> Result<(), Error> {
        if !held {
            return Ok(());
        }
        if self.filter.is_some() {
            let mut rest = Items(PROJECTED);
            if self.more(&mut rest)? {
                return Err(Error::mismatch(self.pos(), "a document of one element, a variant", "one of more"));
            }
            return Ok(());
        }
        if self.peek_element().is_some() {
            return Err(Error::mismatch(self.pos(), "a document of one element, a variant", "one of more"));
        }
        self.close_any()
    }
}

/// The reader's words for `parso_format::find_tag`, which a tagged
/// enum's read finds its tag by: each the inherent one above, `pos` the
/// grammar's cursor's.
impl<'i> parso_format::RecordReader<'i> for Reader<'i> {
    type Items = Items;
    #[inline]
    fn pos(&self) -> usize {
        self.cur.pos()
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
    fn key(&mut self) -> Result<Key<'i>, Error> {
        self.key()
    }
    #[inline]
    fn skip_value(&mut self) -> Result<(), Error> {
        self.skip_value()
    }
}

/// What a projection lets a read see: for each container open, which of
/// its elements, and for the next one entered, what it is to see of its.
///
/// The paths are a tree of names, `nodes[0]` the document's; each
/// container is read under a [`Frame`] of its own, pushed where it opens
/// and popped where it closes, so what the read sees is what the paths
/// name and nothing it is not asked for reaches it.
#[derive(Clone, Debug)]
struct Filter {
    nodes: Vec<Node>,
    frames: Vec<Frame>,
    /// What the container about to open is to see: set by
    /// [`Reader::more`] for the element it lets through, `None` for any
    /// container no element of a filtered one opens (inside one let
    /// through whole, or a value read in place, a tuple's).
    pending: Option<See>,
}

/// One name of a path, and the names under it.
#[derive(Clone, Debug)]
struct Node {
    name: Box<[u8]>,
    /// A path ends here: the element is let through whole.
    whole: bool,
    children: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
enum See {
    /// Everything, as an unprojected read.
    All,
    /// The elements under the names of `nodes[n]`'s children.
    Fields(usize),
    /// An array's documents, each seen as `Fields(n)`; what is no
    /// document left out.
    Docs(usize),
}

#[derive(Clone, Debug)]
struct Frame {
    see: See,
    /// How deep the container is, the lexer's depth once it opened:
    /// what passing over its rest names it by.
    depth: usize,
    /// Of each child name under `Fields`, whether an element of it has
    /// been let through: the first is, as a database takes it.
    found: Vec<bool>,
    /// How many have not, and when none, the rest is not looked at.
    left: usize,
}

impl Filter {
    fn new(paths: &[&str]) -> Filter {
        let mut nodes = vec![Node { name: Box::default(), whole: false, children: Vec::new() }];
        for path in paths {
            let mut at = 0;
            for name in path.split('.') {
                let found = nodes[at].children.iter().copied().find(|&c| *nodes[c].name == *name.as_bytes());
                at = found.unwrap_or_else(|| {
                    nodes.push(Node { name: name.as_bytes().into(), whole: false, children: Vec::new() });
                    let child = nodes.len() - 1;
                    nodes[at].children.push(child);
                    child
                });
            }
            nodes[at].whole = true;
        }
        Filter { nodes, frames: Vec::new(), pending: Some(See::Fields(0)) }
    }
}

/// A projection's side of the reader: taken only where it has a
/// [`Filter`], each out of line.
impl Reader<'_> {
    /// A container opens, its opening the token ahead (`what`), which
    /// is taken: its frame, what the element let through for it says, or
    /// everything.
    #[inline(never)]
    fn opening(&mut self, what: &str) -> Result<Items, Error> {
        let depth = self.lexer().depth();
        let filter = self.filter.as_mut().expect("asked where there is one");
        let see = filter.pending.take().unwrap_or(See::All);
        let wanted = match see {
            See::Fields(n) => filter.nodes[n].children.len(),
            _ => 0,
        };
        filter.frames.push(Frame { see, depth, found: vec![false; wanted], left: wanted });
        self.next(what)?;
        Ok(Items(PROJECTED))
    }

    /// [`Reader::more`] of a projection: the elements of this container
    /// its frame does not let through passed over, by their lengths, and
    /// where it has all it asked for, its rest.
    #[inline(never)]
    fn more_projected(&mut self, items: &mut Items) -> Result<bool, Error> {
        loop {
            let filter = self.filter.as_mut().expect("asked where there is one");
            filter.pending = None;
            let frame = filter.frames.last_mut().expect("a container is open");
            if let (See::Fields(_), 0) = (frame.see, frame.left) {
                // Everything asked for is here: the rest is not looked at,
                // what is ahead (lexed already, or failed) among it.
                let depth = frame.depth;
                self.lexer_mut().pass_rest(depth, CLOSING);
            }
            let Some(prod) = self.peek_element() else {
                self.close_any()?;
                items.0 = DONE;
                return Ok(false);
            };
            let token = self.peek().expect("an element is ahead");
            let element = name(self.lexer().bytes(token));
            let filter = self.filter.as_mut().expect("asked where there is one");
            let frame = filter.frames.last_mut().expect("a container is open");
            let next = match frame.see {
                See::All => return Ok(true),
                See::Docs(n) => (prod == Prod::sub).then_some(See::Fields(n)),
                See::Fields(n) => {
                    let nodes = &filter.nodes;
                    let place = nodes[n].children.iter().position(|&c| *nodes[c].name == *element);
                    match place {
                        Some(i) if !frame.found[i] => {
                            frame.found[i] = true;
                            frame.left -= 1;
                            let child = nodes[n].children[i];
                            match prod {
                                _ if nodes[child].whole => Some(See::All),
                                Prod::sub => Some(See::Fields(child)),
                                Prod::array => Some(See::Docs(child)),
                                // A path into what is neither: nothing there.
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                }
            };
            match next {
                Some(see) => {
                    filter.pending = Some(see);
                    return Ok(true);
                }
                None => self.pass_element(prod)?,
            }
        }
    }

    /// Passes over the element ahead, which a projection does not let
    /// through: a document's or an array's elements by its length, not
    /// lexed, and anything else as [`Reader::skip_element`] does.
    fn pass_element(&mut self, prod: Prod) -> Result<(), Error> {
        if !matches!(prod, Prod::sub | Prod::array) {
            return self.skip_element();
        }
        let depth = self.lexer().depth();
        self.bump();
        if !self.lexer_mut().pass_rest(depth, CLOSING) {
            // Its bytes end before its closing zero could: what is
            // there, element by element, to the error.
            while self.peek_element().is_some() {
                self.skip_element()?;
            }
        }
        self.expect(K_Stop, "an element")?;
        self.expect(K_End, "the end of a document's bytes")?;
        Ok(())
    }
}
