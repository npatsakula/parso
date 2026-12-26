//! [`ReadToml`], [`read`], [`Document`], and the trait for the std types.

use crate::document::{self, Node, What};
use crate::{Datetime, Error, Reader};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// A type that reads itself from one value. `'t` is the document's
/// lifetime: a `&'t str` field borrows from it.
pub trait ReadToml<'t>: Sized {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error>;
}

/// A document read and put together, to be read into types: more than
/// one, or one that borrows its strings.
///
/// ```
/// let doc = parso_toml::Document::parse("name = 'parso'\nport = 8080")?;
/// let name: &str = doc.get("name")?;
/// assert_eq!((name, doc.get::<u16>("port")?), ("parso", 8080));
/// # Ok::<(), parso_toml::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Document<'i> {
    root: Node<'i>,
}

impl<'i> Document<'i> {
    /// Reads `input`, a whole file: every line of it, and every rule of
    /// what a table may be.
    pub fn parse(input: &'i str) -> Result<Document<'i>, Error> {
        document::parse(input).map(|root| Document { root })
    }

    /// The document as a `T`.
    pub fn read<'t, T: ReadToml<'t>>(&'t self) -> Result<T, Error> {
        Reader::new(&self.root).value()
    }

    /// The value of a key of the root table as a `T`.
    pub fn get<'t, T: ReadToml<'t>>(&'t self, key: &str) -> Result<T, Error> {
        let What::Table(table) = &self.root.what else {
            unreachable!("a document is a table");
        };
        match table.get(key) {
            Some(node) => Reader::new(node).value(),
            None => Err(Error::at(0, format!("the document has no key `{key}`"))),
        }
    }
}

/// Reads a document as a `T` that keeps nothing of it: a type with a
/// `&str` in it reads from a [`Document`].
pub fn read<T: for<'t> ReadToml<'t>>(input: &str) -> Result<T, Error> {
    Document::parse(input)?.read()
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'t> ReadToml<'t> for $t {
            fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
                let node = cur.take()?;
                let What::Integer(n) = node.what else {
                    return Err(Reader::unexpected(node, "an integer"));
                };
                match <$t>::try_from(n) {
                    Ok(n) => Ok(n),
                    Err(_) => Err(Error::at(node.at, format!("{n} does not fit {}", stringify!($t)))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

/// A float, or an integer as the float nearest it.
impl<'t> ReadToml<'t> for f64 {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Float(f) => Ok(f),
            What::Integer(n) => Ok(n as f64),
            _ => Err(Reader::unexpected(node, "a number")),
        }
    }
}

impl<'t> ReadToml<'t> for f32 {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        f64::read(cur).map(|f| f as f32)
    }
}

impl<'t> ReadToml<'t> for bool {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Boolean(b) => Ok(b),
            _ => Err(Reader::unexpected(node, "a boolean")),
        }
    }
}

impl<'t> ReadToml<'t> for Datetime {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Datetime(datetime) => Ok(datetime),
            _ => Err(Reader::unexpected(node, "a date or time")),
        }
    }
}

impl<'t> ReadToml<'t> for &'t str {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match &node.what {
            What::String(text) => Ok(text),
            _ => Err(Reader::unexpected(node, "a string")),
        }
    }
}

impl<'t> ReadToml<'t> for String {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'t> ReadToml<'t> for Cow<'t, str> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

/// The format has no value for nothing: a field that is an `Option` is
/// `None` where its key is absent, and what is there is `Some`.
impl<'t, T: ReadToml<'t>> ReadToml<'t> for Option<T> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        T::read(cur).map(Some)
    }
}

impl<'t, T: ReadToml<'t>> ReadToml<'t> for Box<T> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        T::read(cur).map(Box::new)
    }
}

impl<'t, T: ReadToml<'t>> ReadToml<'t> for Vec<T> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_array()?;
        let mut items = Vec::with_capacity(left);
        while cur.more(&mut left)? {
            items.push(T::read(cur)?);
        }
        Ok(items)
    }
}

/// A table of any keys, each made of its text.
impl<'t, K: From<&'t str> + Ord, V: ReadToml<'t>> ReadToml<'t> for BTreeMap<K, V> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_table()?;
        let mut map = BTreeMap::new();
        while cur.more(&mut left)? {
            let key = K::from(cur.key_str()?);
            map.insert(key, V::read(cur)?);
        }
        Ok(map)
    }
}

impl<'t, K, V, S> ReadToml<'t> for HashMap<K, V, S>
where
    K: From<&'t str> + Eq + Hash,
    V: ReadToml<'t>,
    S: BuildHasher + Default,
{
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_table()?;
        let mut map = HashMap::with_capacity_and_hasher(left, S::default());
        while cur.more(&mut left)? {
            let key = K::from(cur.key_str()?);
            map.insert(key, V::read(cur)?);
        }
        Ok(map)
    }
}

/// A tuple from an array of as many items.
macro_rules! tuples {
    ($(($len:literal: $($t:ident),+))*) => {$(
        impl<'t, $($t: ReadToml<'t>),+> ReadToml<'t> for ($($t,)+) {
            fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
                cur.begin_array_of($len)?;
                Ok(($($t::read(cur)?,)+))
            }
        }
    )*};
}
tuples! {
    (1: A)
    (2: A, B)
    (3: A, B, C)
    (4: A, B, C, D)
}
