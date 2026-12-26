//! [`read`], [`Document`], and `Read<'_, Toml>` for the std types.

use crate::document::{self, Node, What};
use crate::{Datetime, Error, Reader, Toml};
use parso_format::{kind, Read};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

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
    /// What it was read from, which a key of it may borrow.
    input: &'i str,
    /// How deep it may nest, which an untagged enum's read counts in too.
    depth: usize,
}

impl<'i> Document<'i> {
    /// Reads `input`, a whole file: every line of it, and every rule of
    /// what a table may be.
    pub fn parse(input: &'i str) -> Result<Document<'i>, Error> {
        Document::parse_with(input, <Toml as crate::Format>::LIMITS)
    }

    /// [`Document::parse`] under `limits`: arrays and inline tables
    /// nest as deep as `limits.depth`.
    pub fn parse_with(input: &'i str, limits: crate::Limits) -> Result<Document<'i>, Error> {
        document::parse(input, limits.depth).map(|root| Document { root, input, depth: limits.depth })
    }

    /// The document as a `T`.
    pub fn read<'t, T: Read<'t, Toml>>(&'t self) -> Result<T, Error> {
        Reader::of(&self.root, self.input, self.depth).value()
    }

    /// The value of a key of the root table as a `T`.
    pub fn get<'t, T: Read<'t, Toml>>(&'t self, key: &str) -> Result<T, Error> {
        let What::Table(table) = &self.root.what else {
            unreachable!("a document is a table");
        };
        match table.get(key) {
            Some(node) => Reader::of(node, self.input, self.depth).value(),
            None => Err(Error::missing(0, key.to_owned())),
        }
    }
}

/// Reads a document as a `T` that keeps nothing of it: a type with a
/// `&str` in it reads from a [`Document`].
pub fn read<T: for<'t> Read<'t, Toml>>(input: &str) -> Result<T, Error> {
    Document::parse(input)?.read()
}

/// [`read`] under `limits` in place of [`Toml`]'s:
/// `read_with::<T>(text, Limits { depth: 16, ..Toml::LIMITS })`.
pub fn read_with<T: for<'t> Read<'t, Toml>>(input: &str, limits: crate::Limits) -> Result<T, Error> {
    Document::parse_with(input, limits)?.read()
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'t> Read<'t, Toml> for $t {
            const KINDS: u16 = kind::INT;
            fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
                let node = cur.take()?;
                let What::Integer(n) = node.what else {
                    return Err(Reader::unexpected(node, "an integer"));
                };
                match <$t>::try_from(n) {
                    Ok(n) => Ok(n),
                    Err(_) => Err(Error::range(node.at(), n, stringify!($t))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

/// A float, or an integer as the float nearest it.
impl<'t> Read<'t, Toml> for f64 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Float(f) => Ok(f),
            What::Integer(n) => Ok(n as f64),
            _ => Err(Reader::unexpected(node, "a number")),
        }
    }
}

impl<'t> Read<'t, Toml> for f32 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        // The format's floats are `f64`s: one no finite `f32` holds is
        // an error where it stood, and not the `inf` the cast makes.
        let at = cur.pos();
        f64::read(cur).and_then(|wide| parso_format::narrow(wide).map_err(|e| e.with_span(at..at)))
    }
}

impl<'t> Read<'t, Toml> for bool {
    const KINDS: u16 = kind::BOOL;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Boolean(b) => Ok(b),
            _ => Err(Reader::unexpected(node, "a boolean")),
        }
    }
}

impl<'t> Read<'t, Toml> for Datetime {
    const KINDS: u16 = kind::OTHER;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match node.what {
            What::Datetime(datetime) => Ok(datetime),
            _ => Err(Reader::unexpected(node, "a date or time")),
        }
    }
}

/// A moment as an offset date-time; a local one, which says no moment,
/// is an error.
impl<'t> Read<'t, Toml> for std::time::SystemTime {
    const KINDS: u16 = kind::OTHER;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        let What::Datetime(Datetime::OffsetDateTime(d, t, o)) = node.what else {
            return Err(Reader::unexpected(node, "an offset date-time"));
        };
        let minutes = i64::from(o.as_minutes().unwrap_or(0));
        let days = parso_format::time::days_from_civil(i64::from(d.year()), u32::from(d.month()), u32::from(d.day()));
        let secs = days * 86_400 + i64::from(t.hour()) * 3600 + (i64::from(t.minute()) - minutes) * 60 + i64::from(t.second());
        parso_format::time::from_unix(secs, t.nanosecond()).ok_or_else(|| Reader::unexpected(node, "a moment a `SystemTime` holds"))
    }
}

impl<'t> Read<'t, Toml> for &'t str {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        match &node.what {
            What::String(text) => Ok(text),
            _ => Err(Reader::unexpected(node, "a string")),
        }
    }
}

impl<'t> Read<'t, Toml> for String {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'t> Read<'t, Toml> for Cow<'t, str> {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

/// A string and where it begins, with the input from there on: what an
/// error of its text is placed by, `text::escaped` where it has
/// escapes.
impl<'t> Read<'t, Toml> for parso_format::TextAt<'t> {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let text = <&str>::read(cur)?;
        let at = cur.last();
        Ok(parso_format::TextAt::new(Cow::Borrowed(text), at..at, cur.input_from(at), crate::text::escaped))
    }
}

/// A value and where it begins: a TOML document is read from its tree,
/// which keeps where each value starts, so the span is empty there.
impl<'t, T: Read<'t, Toml>> Read<'t, Toml> for parso_format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::Spanned { value, span: at..at })
    }
}

/// The format has no value for nothing: a field that is an `Option` is
/// `None` where its key is absent, and what is there is `Some`.
impl<'t, T: Read<'t, Toml>> Read<'t, Toml> for Option<T> {
    const KINDS: u16 = kind::NULL | T::KINDS;
    // TOML writes no null: a `None` is an absent key, not a value.
    const WRITTEN: u16 = T::WRITTEN;
    const TEXT: parso_format::lang::Lang = T::TEXT;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        T::read(cur).map(Some)
    }
}

/// `()` is a table of no keys, the format having no null: an empty
/// document, `{}` in a table. What a unit struct is read as, a record
/// of no fields; a table with a key in it is not nothing.
impl<'t> Read<'t, Toml> for () {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.begin_table()? {
            0 => Ok(()),
            keys => Err(Error::mismatch(at, "an empty table", format!("a table of {keys} key{}", if keys == 1 { "" } else { "s" }))),
        }
    }
}

impl<'t, T: Read<'t, Toml>> Read<'t, Toml> for Vec<T> {
    const KINDS: u16 = kind::ARRAY;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_array()?;
        let mut items = Vec::with_capacity(left);
        while cur.more(&mut left)? {
            let item = T::read(cur).map_err(|e| e.in_index(items.len()))?;
            items.push(item);
        }
        Ok(items)
    }
}

impl<'t, T: Read<'t, Toml>, const N: usize> Read<'t, Toml> for [T; N] {
    const KINDS: u16 = kind::ARRAY;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let at = cur.pos();
        let mut left = cur.begin_array()?;
        if left != N {
            return Err(Error::custom(format!("expected {N} items, found {left}")).with_span(at..cur.pos()));
        }
        let mut items = Vec::with_capacity(N.min(1024));
        while cur.more(&mut left)? {
            let item = T::read(cur).map_err(|e| e.in_index(items.len()))?;
            items.push(item);
        }
        let end = cur.pos();
        items.try_into().map_err(|items: Vec<T>| {
            Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end)
        })
    }
}

/// A table of any keys, each made of its text.
impl<'t, K: parso_format::FromTextKey<'t> + Ord, V: Read<'t, Toml>> Read<'t, Toml> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_table()?;
        let mut map = BTreeMap::new();
        while cur.more(&mut left)? {
            let at = cur.pos();
            let name = cur.key_str()?;
            let k = K::from_text(std::borrow::Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?;
            let value = V::read(cur).map_err(|e| e.in_field(name.to_owned()))?;
            if map.insert(k, value).is_some() {
                return Err(Error::duplicate(at, "key", name.to_owned()));
            }
        }
        Ok(map)
    }
}

impl<'t, K, V, S> Read<'t, Toml> for HashMap<K, V, S>
where
    K: parso_format::FromTextKey<'t> + Eq + Hash,
    V: Read<'t, Toml>,
    S: BuildHasher + Default,
{
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let mut left = cur.begin_table()?;
        let mut map = HashMap::with_capacity_and_hasher(left, S::default());
        while cur.more(&mut left)? {
            let at = cur.pos();
            let name = cur.key_str()?;
            let k = K::from_text(std::borrow::Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?;
            let value = V::read(cur).map_err(|e| e.in_field(name.to_owned()))?;
            if map.insert(k, value).is_some() {
                return Err(Error::duplicate(at, "key", name.to_owned()));
            }
        }
        Ok(map)
    }
}

/// A tuple from an array of as many items, up to twelve.
macro_rules! tuples {
    ($(($len:literal: $($t:ident),+))*) => {$(
        impl<'t, $($t: Read<'t, Toml>),+> Read<'t, Toml> for ($($t,)+) {
            const KINDS: u16 = kind::ARRAY;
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
    (5: A, B, C, D, E)
    (6: A, B, C, D, E, F)
    (7: A, B, C, D, E, F, G)
    (8: A, B, C, D, E, F, G, H)
    (9: A, B, C, D, E, F, G, H, I)
    (10: A, B, C, D, E, F, G, H, I, J)
    (11: A, B, C, D, E, F, G, H, I, J, K)
    (12: A, B, C, D, E, F, G, H, I, J, K, L)
}
