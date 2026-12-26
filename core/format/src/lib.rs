//! What a value is read from and written to, said once for every format.
//!
//! A format on parso is a type that says three things, [`Format`]: the
//! cursor a value is read from, what it is written into, and its error.
//! `parso_json::Json`, `parso_msgpack::Msgpack` and the rest are such
//! types. A type is then read in that format by [`Read`] and written by
//! [`Write`], with the format as the trait's parameter:
//!
//! ```text
//! impl<'i> Read<'i, Msgpack> for Point { fn read(cur: &mut msgpack::Reader<'i>) -> Result<Point, msgpack::Error> }
//! impl Write<Msgpack> for Point        { fn write(&self, out: &mut Vec<u8>) -> Result<(), msgpack::Error> }
//! ```
//!
//! What a value is in a format, its `Option`, its `Vec`, its numbers, is
//! the format's crate's to say, so those impls are there. What is the
//! same in every format is here: a `Box` reads and writes as what it
//! holds, and a reference and a `Cow` write as what they point to.
//!
//! A format whose structs are records — MessagePack's, CBOR's, BSON's
//! and TOML's — has its reader say [`RecordReader`] too: the primitives
//! a tagged enum's read finds its tag by, which [`find_tag`] is the one
//! walk over, for the four.
//!
//! A format's derive, `#[derive(ReadMsgpack, WriteMsgpack)]`, writes
//! these impls; its crate's `read` and `write` are the way in. What a
//! format asks beyond this, DER's look at a value before it is read or
//! protobuf's merge of a message read twice, is a trait of that format's
//! crate beside these.

#![forbid(unsafe_code)]

pub mod adapt;
pub mod base64;
pub mod escape;
pub mod lang;
#[cfg(feature = "serde")]
pub mod serde;
pub mod time;
mod via;

pub use parso_core::{error, stream};

use crate::lang::{Lang, Message};
use std::borrow::Cow;

/// How a struct's fields stand in the input, as a record format's
/// reader finds them: by name, in a map, a table or a document, or by
/// place, in an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Map,
    Array,
}

/// A key of a map that a struct is read from, as a derived read
/// matches it against its fields' names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'i> {
    /// A text key, its bytes as they are, not held to UTF-8.
    Text(&'i [u8]),
    /// An integer key, as CBOR and MessagePack have them, which a field
    /// of `#[parso(key = n)]` is named by.
    Int(i64),
    /// A key of another kind, bytes or an integer past 64 bits, already
    /// taken: no field is named by one, so it is skipped with its value
    /// or, where unknown keys are refused, refused.
    Other,
}

impl<'i> Key<'i> {
    /// The key past `prefix`, where it is text that begins with it, and
    /// an integer key whatever the prefix: what a field flattened under
    /// a prefix is offered.
    #[inline]
    pub fn strip(self, prefix: &str) -> Option<Key<'i>> {
        match self {
            Key::Text(t) => t.strip_prefix(prefix.as_bytes()).map(Key::Text),
            // An integer key is written with no prefix, and read so.
            Key::Int(_) => Some(self),
            Key::Other => prefix.is_empty().then_some(self),
        }
    }

    /// The key as a message shows it.
    #[cold]
    pub fn shown(self) -> String {
        match self {
            Key::Text(t) => String::from_utf8_lossy(t).into_owned(),
            Key::Int(n) => n.to_string(),
            Key::Other => "a key that is neither text nor an integer".to_owned(),
        }
    }
}

/// What a record format's reader is to a tagged enum's read: the
/// primitives its tag is found by, which the record formats' readers —
/// MessagePack's, CBOR's, BSON's and TOML's — each have inherently and
/// say here once, for [`find_tag`] to be one function over any of them
/// instead of a scan the derive emits three times over. A reader of a
/// format of one's own has them too, to be one.
pub trait RecordReader<'i> {
    /// What is left of a container being read: a count, or what stands
    /// for one that says none. Read through by [`more`](Self::more).
    type Items;
    /// Where the next value stands in the input.
    fn pos(&self) -> usize;
    /// Takes the opening of a record — a map of its fields by name or
    /// an array of them by place — and says which, and gives its items.
    fn begin_record(&mut self) -> Result<(Record, Self::Items), parso_core::error::Error>;
    /// Whether the container `items` are of has one more item, whose
    /// place is then taken; `false` at its end, and from then on.
    fn more(&mut self, items: &mut Self::Items) -> Result<bool, parso_core::error::Error>;
    /// The map's next key, to be matched against names.
    fn key(&mut self) -> Result<Key<'i>, parso_core::error::Error>;
    /// Passes over one value.
    fn skip_value(&mut self) -> Result<(), parso_core::error::Error>;
}

/// The tag of a tagged enum, found in the record ahead of `cur`: the
/// record is walked to its end — every key that is not the tag's, a
/// text in `keys`, handed to `other` with where it stands, which skips
/// its value or refuses it — and where the tag stands its value is read
/// by `value`, once, told where it stands; a second tag is an error at
/// its key, `tag` naming it, and an array is refused, as no tag stands
/// in one. What is found is that value and where it stood, or nothing
/// where the record has no tag, for the caller to say what that is. The
/// cursor is at the record's end either way.
#[inline]
pub fn find_tag<'i, R, T>(
    cur: &mut R,
    keys: &[&'i [u8]],
    tag: &'static str,
    value: impl FnOnce(&mut R, usize) -> Result<T, parso_core::error::Error>,
    mut other: impl FnMut(&mut R, Key<'i>, usize) -> Result<(), parso_core::error::Error>,
) -> Result<Option<(T, usize)>, parso_core::error::Error>
where
    R: RecordReader<'i>,
{
    let at = cur.pos();
    let mut found = None;
    let mut value = Some(value);
    if let (Record::Map, mut items) = cur.begin_record()? {
        while cur.more(&mut items)? {
            let key_at = cur.pos();
            let key = cur.key()?;
            match key {
                Key::Text(text) if keys.contains(&text) => {
                    if found.is_some() {
                        return Err(parso_core::error::Error::duplicate(key_at, "field", tag));
                    }
                    let value_at = cur.pos();
                    let read = value.take().expect("the tag is read once");
                    found = Some((read(cur, value_at)?, value_at));
                }
                key => other(cur, key, key_at)?,
            }
        }
    } else {
        return Err(parso_core::error::Error::mismatch(at, format!("a map with the tag `{tag}`"), "an array"));
    }
    Ok(found)
}

/// The fields of a derived struct read one key at a time, by a struct
/// that has it `#[parso(flatten)]`: what its key loop offers each key
/// none of its own fields takes. Derived, never written by hand.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no fields to read beside others",
    label = "flattened, or the one value of a variant under a `tag`",
    note = "a struct derived with `#[derive(Read{F})]` has its fields read so"
)]
pub trait Fields<'i, F: Format>: Sized {
    /// Each field's value so far.
    type Slots;
    /// No field read yet.
    fn slots() -> Self::Slots;
    /// Reads the value at the cursor into the field `key` names, if one
    /// does, and says whether one did; the cursor is left alone where
    /// none did. A repeated key is an error, at `at`, where the key stands.
    fn offer(slots: &mut Self::Slots, key: Key<'_>, borrowed: Option<&'i [u8]>, at: usize, cur: &mut F::Reader<'i>) -> Result<bool, parso_core::error::Error>;
    /// The struct from its fields, at the end of the map: an absent
    /// field its default or an error at `at`, named after `prefix`.
    fn finish(slots: Self::Slots, cur: &mut F::Reader<'i>, at: usize, prefix: &str) -> Result<Self, parso_core::error::Error>;
    /// The names of the fields, after `prefix`: for "did you mean".
    fn names(prefix: &str, out: &mut Vec<String>);
    /// The keys it reads, by which the struct it is flattened into
    /// refuses at compile time a key two fields would read.
    const KEYS: Keys;
}

/// A flattened `Option` of a struct: `None` where none of its keys is
/// there, its fields read and the struct `Some` where any is (one of
/// them missing then an error), and nothing written for `None`.
impl<'i, F: Format, T: Fields<'i, F>> Fields<'i, F> for Option<T> {
    type Slots = (T::Slots, bool);
    fn slots() -> Self::Slots {
        (T::slots(), false)
    }
    fn offer(slots: &mut Self::Slots, key: Key<'_>, borrowed: Option<&'i [u8]>, at: usize, cur: &mut F::Reader<'i>) -> Result<bool, parso_core::error::Error> {
        let took = T::offer(&mut slots.0, key, borrowed, at, cur)?;
        slots.1 |= took;
        Ok(took)
    }
    fn finish(slots: Self::Slots, cur: &mut F::Reader<'i>, at: usize, prefix: &str) -> Result<Self, parso_core::error::Error> {
        match slots.1 {
            true => T::finish(slots.0, cur, at, prefix).map(Some),
            false => Ok(None),
        }
    }
    fn names(prefix: &str, out: &mut Vec<String>) {
        T::names(prefix, out)
    }
    const KEYS: Keys = T::KEYS;
}

impl<F: Format, T: WriteFields<F>> WriteFields<F> for Option<T> {
    const KEYS: Keys = T::KEYS;
    fn write_fields(&self, out: &mut F::Writer, prefix: &str) -> Result<(), F::WriteError> {
        match self {
            Some(fields) => fields.write_fields(out, prefix),
            None => Ok(()),
        }
    }
}

impl<F: Format, T: CountFields<F>> CountFields<F> for Option<T> {
    fn count(&self) -> usize {
        self.as_ref().map_or(0, T::count)
    }
}

/// The keys of a flattened map: every one offered.
const ALL: Keys = Keys { own: &[], flat: &[], rest: false, all: true };

/// A flattened map takes each key no field before it took, its value
/// read as `V`; an integer key is taken as its digits.
fn offer_to_map<'i, F: Format, K: FromTextKey<'i>, V: Read<'i, F>>(
    key: Key<'_>,
    borrowed: Option<&'i [u8]>,
    at: usize,
    cur: &mut F::Reader<'i>,
    mut insert: impl FnMut(K, V) -> bool,
) -> Result<bool, parso_core::error::Error> {
    let (text, raw_bytes, raw_int): (Cow<'i, str>, Option<&[u8]>, Option<i64>) = match key {
        Key::Text(bytes) => {
            if let Some(b) = borrowed {
                let s = std::str::from_utf8(b).map_err(|e| {
                    parso_core::error::Error::syntax(at + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8")
                })?;
                (Cow::Borrowed(s), Some(bytes), None)
            } else {
                let s = std::str::from_utf8(bytes).map_err(|e| {
                    parso_core::error::Error::syntax(at + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8")
                })?;
                (Cow::Owned(s.to_owned()), Some(bytes), None)
            }
        }
        Key::Int(n) => (Cow::Owned(n.to_string()), None, Some(n)),
        _ => return Ok(false),
    };
    let k = K::from_text(text).map_err(|e| parso_core::error::Error::custom(e).with_span(at..at))?;
    match insert(k, V::read(cur)?) {
        true => Ok(true),
        false => {
            let name = match (raw_bytes, raw_int) {
                (Some(b), _) => String::from_utf8_lossy(b).into_owned(),
                (_, Some(n)) => n.to_string(),
                _ => String::new(),
            };
            Err(parso_core::error::Error::duplicate(at, "key", name))
        }
    }
}

impl<'i, F: Format, K: FromTextKey<'i> + Ord, V: Read<'i, F>> Fields<'i, F> for std::collections::BTreeMap<K, V> {
    type Slots = Self;
    fn slots() -> Self {
        Self::new()
    }
    fn offer(slots: &mut Self, key: Key<'_>, borrowed: Option<&'i [u8]>, at: usize, cur: &mut F::Reader<'i>) -> Result<bool, parso_core::error::Error> {
        offer_to_map::<F, K, V>(key, borrowed, at, cur, |k, v| slots.insert(k, v).is_none())
    }
    fn finish(slots: Self, _: &mut F::Reader<'i>, _: usize, _: &str) -> Result<Self, parso_core::error::Error> {
        Ok(slots)
    }
    fn names(_: &str, _: &mut Vec<String>) {}
    const KEYS: Keys = ALL;
}

impl<'i, F, K, V, S> Fields<'i, F> for std::collections::HashMap<K, V, S>
where
    F: Format,
    K: FromTextKey<'i> + Eq + std::hash::Hash,
    V: Read<'i, F>,
    S: std::hash::BuildHasher + Default,
{
    type Slots = Self;
    fn slots() -> Self {
        Self::default()
    }
    fn offer(slots: &mut Self, key: Key<'_>, borrowed: Option<&'i [u8]>, at: usize, cur: &mut F::Reader<'i>) -> Result<bool, parso_core::error::Error> {
        offer_to_map::<F, K, V>(key, borrowed, at, cur, |k, v| slots.insert(k, v).is_none())
    }
    fn finish(slots: Self, _: &mut F::Reader<'i>, _: usize, _: &str) -> Result<Self, parso_core::error::Error> {
        Ok(slots)
    }
    fn names(_: &str, _: &mut Vec<String>) {}
    const KEYS: Keys = ALL;
}

/// A format's [`WriteFields`] for a flattened `BTreeMap` and `HashMap`:
/// each pair a key, after the prefix, as `$put(out, key)` writes it,
/// and the value; and their [`CountFields`], the count the length.
#[doc(hidden)]
#[macro_export]
macro_rules! write_fields_of_maps {
    ($fmt:ty, $put:path) => {
        impl<K: $crate::TextKey, V: $crate::Write<$fmt>> $crate::WriteFields<$fmt> for ::std::collections::BTreeMap<K, V> {
            const KEYS: $crate::Keys = $crate::Keys { own: &[], flat: &[], rest: false, all: true };
            fn write_fields(&self, out: &mut <$fmt as $crate::Format>::Writer, prefix: &str) -> ::core::result::Result<(), <$fmt as $crate::Format>::WriteError> {
                for (k, v) in self {
                    $put(out, &[prefix, &k.to_text()].concat())?;
                    v.write(out)?;
                }
                ::core::result::Result::Ok(())
            }
        }
        impl<K: $crate::TextKey, V: $crate::Write<$fmt>> $crate::CountFields<$fmt> for ::std::collections::BTreeMap<K, V> {
            fn count(&self) -> usize {
                self.len()
            }
        }
        impl<K: $crate::TextKey, V: $crate::Write<$fmt>, S> $crate::WriteFields<$fmt> for ::std::collections::HashMap<K, V, S> {
            const KEYS: $crate::Keys = $crate::Keys { own: &[], flat: &[], rest: false, all: true };
            fn write_fields(&self, out: &mut <$fmt as $crate::Format>::Writer, prefix: &str) -> ::core::result::Result<(), <$fmt as $crate::Format>::WriteError> {
                for (k, v) in self {
                    $put(out, &[prefix, &k.to_text()].concat())?;
                    v.write(out)?;
                }
                ::core::result::Result::Ok(())
            }
        }
        impl<K: $crate::TextKey, V: $crate::Write<$fmt>, S> $crate::CountFields<$fmt> for ::std::collections::HashMap<K, V, S> {
            fn count(&self) -> usize {
                self.len()
            }
        }
    };
}

/// The keys a derived struct's map is read by: its own fields' names and
/// aliases (an integer key as a NUL and its digits, which no prefix
/// goes before), each flattened field's after its prefix, and whether
/// it keeps a `rest`. A struct that flattens another checks, at compile
/// time, [`Keys::refused`] of each.
#[doc(hidden)]
pub struct Keys {
    pub own: &'static [&'static str],
    pub flat: &'static [(&'static str, &'static Keys)],
    pub rest: bool,
    /// It takes every key it is offered: a flattened map.
    pub all: bool,
}

/// A key as the pieces it is written in, prefixes first.
type Pieces = ([&'static str; 16], usize);

impl Keys {
    /// What is wrong with the flattened field `at`, if anything: a
    /// `rest` of its own, which would never see a key (the keys none
    /// takes are the outer struct's), or a key that one of the fields
    /// before it takes too — `written` saying the check is of the keys
    /// the fields write, where it writes one twice, and not of those
    /// it reads, where the writer writes it twice and the reader
    /// refuses it as given twice — the key named, as a message a
    /// const panic says.
    pub const fn refused(&self, at: usize, written: bool) -> Option<Message> {
        let (prefix, flat) = self.flat[at];
        if flat.rest {
            return Some(Message::new().text("a flattened struct keeps no `rest`: the keys no field takes are the outer struct's, so put `rest` there"));
        }
        let mut f = 0;
        while f < at {
            if self.flat[f].1.takes_all() {
                return Some(Message::new().text("a flattened map before this field takes every key it is offered: flatten the map last"));
            }
            f += 1;
        }
        if self.rest && flat.takes_all() {
            return Some(Message::new().text("a flattened map takes every key no field takes, so `rest` would keep none"));
        }
        let by = match written {
            true => " is written by ",
            false => " is read by ",
        };
        let mut i = 0;
        while i < flat.count() {
            let key = flat.key(i, push(([""; 16], 0), prefix));
            // The keys before it: the struct's own, then the flattened ones before `at`.
            let mut j = 0;
            while j < self.own.len() {
                if same(&key, &push(([""; 16], 0), self.own[j])) {
                    return Some(said(Message::new().text("the key `"), &key).text("`").text(by).text("another field too"));
                }
                j += 1;
            }
            let mut f = 0;
            while f < at {
                let (before_prefix, before) = self.flat[f];
                let mut k = 0;
                while k < before.count() {
                    if same(&key, &before.key(k, push(([""; 16], 0), before_prefix))) {
                        return Some(said(Message::new().text("the key `"), &key).text("`").text(by).text("another flattened field too"));
                    }
                    k += 1;
                }
                f += 1;
            }
            i += 1;
        }
        None
    }

    /// Whether a field of it reads `key`, its own or a flattened one's
    /// after its prefix: what a flattened enum takes before it knows
    /// its variant.
    pub fn has(&self, key: Key<'_>) -> bool {
        let own = match key {
            Key::Text(t) => self.own.iter().any(|o| o.as_bytes() == t),
            Key::Int(n) => self.own.iter().any(|o| o.strip_prefix('\0') == Some(n.to_string().as_str())),
            Key::Other => false,
        };
        self.all || own || self.flat.iter().any(|(prefix, flat)| key.strip(prefix).is_some_and(|k| flat.has(k)))
    }

    /// Whether a field of it reads the text key `key` — [`Keys::has`]
    /// of one, as a const fn: what a variant of one value under a
    /// `tag` asserts of that value, that the tag is none of the keys
    /// its flattened fields read.
    pub const fn has_text(&self, key: &str) -> bool {
        self.has_text_bytes(key.as_bytes())
    }

    const fn has_text_bytes(&self, key: &[u8]) -> bool {
        if self.all {
            return true;
        }
        let mut i = 0;
        while i < self.own.len() {
            if same_bytes(self.own[i].as_bytes(), key) {
                return true;
            }
            i += 1;
        }
        let mut f = 0;
        while f < self.flat.len() {
            let (prefix, flat) = self.flat[f];
            if let Some(rest) = strip_bytes(key, prefix.as_bytes()) {
                if flat.has_text_bytes(rest) {
                    return true;
                }
            }
            f += 1;
        }
        false
    }

    /// Whether it, or a field flattened into it, takes every key.
    const fn takes_all(&self) -> bool {
        let mut f = 0;
        while f < self.flat.len() {
            if self.flat[f].1.takes_all() {
                return true;
            }
            f += 1;
        }
        self.all
    }

    const fn count(&self) -> usize {
        let (mut n, mut f) = (self.own.len(), 0);
        while f < self.flat.len() {
            n += self.flat[f].1.count();
            f += 1;
        }
        n
    }

    /// The `i`th key, after the pieces `before`.
    const fn key(&self, mut i: usize, before: Pieces) -> Pieces {
        if i < self.own.len() {
            let own = self.own[i];
            return match own.as_bytes() {
                [0, ..] => push(([""; 16], 0), own),
                _ => push(before, own),
            };
        }
        i -= self.own.len();
        let mut f = 0;
        while f < self.flat.len() {
            let (prefix, flat) = self.flat[f];
            if i < flat.count() {
                return flat.key(i, push(before, prefix));
            }
            i -= flat.count();
            f += 1;
        }
        before
    }
}

const fn push(mut pieces: Pieces, piece: &'static str) -> Pieces {
    if !piece.is_empty() {
        assert!(pieces.1 < pieces.0.len(), "flattened key prefix exceeds 16 segments");
        pieces.0[pieces.1] = piece;
        pieces.1 += 1;
    }
    pieces
}

/// Whether two keys in pieces are the same text.
const fn same(a: &Pieces, b: &Pieces) -> bool {
    let (mut ap, mut ab, mut bp, mut bb) = (0, 0, 0, 0);
    loop {
        while ap < a.1 && ab == a.0[ap].len() {
            (ap, ab) = (ap + 1, 0);
        }
        while bp < b.1 && bb == b.0[bp].len() {
            (bp, bb) = (bp + 1, 0);
        }
        match (ap < a.1, bp < b.1) {
            (false, false) => return true,
            (true, true) if a.0[ap].as_bytes()[ab] == b.0[bp].as_bytes()[bb] => (ab, bb) = (ab + 1, bb + 1),
            _ => return false,
        }
    }
}

/// Whether two byte slices hold the same bytes.
const fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Drops `prefix` from the front of `key` if present.
const fn strip_bytes<'a>(key: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if key.len() < prefix.len() {
        return None;
    }
    let mut i = 0;
    while i < prefix.len() {
        if key[i] != prefix[i] {
            return None;
        }
        i += 1;
    }
    Some(key.split_at(prefix.len()).1)
}

/// The key in pieces on a message: an integer key's NUL-and-digits
/// spelling, which no prefix goes before, as its digits alone.
const fn said(mut m: Message, key: &Pieces) -> Message {
    let mut p = 0;
    while p < key.1 {
        let bytes = key.0[p].as_bytes();
        let from = (p == 0 && !bytes.is_empty() && bytes[0] == 0) as usize;
        m = m.text(match core::str::from_utf8(bytes.split_at(from).1) {
            Ok(text) => text,
            Err(_) => "",
        });
        p += 1;
    }
    m
}

/// The fields of a derived struct written into a map that is another
/// struct's, by a struct that has it `#[parso(flatten)]`.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no fields to write beside others",
    label = "flattened, or the one value of a variant under a `tag`",
    note = "a struct derived with `#[derive(Write{F})]` has its fields written so"
)]
pub trait WriteFields<F: Format> {
    /// The keys it writes, as [`Fields::KEYS`] is the keys it reads:
    /// what a struct that has it `flatten`ed checks, at compile time,
    /// that no field of its own writes too.
    const KEYS: Keys;
    /// Its keys and values, each key after `prefix`.
    fn write_fields(&self, out: &mut F::Writer, prefix: &str) -> Result<(), F::WriteError>;
}

/// A [`WriteFields`] that says how many pairs it writes: a format whose
/// maps carry their count, as MessagePack's and CBOR's do, is written a
/// map's header first, and a struct that flattens one of these counts
/// its own pairs through it. What the record derive emits for every
/// derived struct, and a flattened `Option` or map; JSON's text carries
/// no count, and its derive emits [`WriteFields`] alone.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no pairs to count beside others",
    label = "flattened into a map, whose count is written first",
    note = "a struct derived with `#[derive(WriteMsgpack)]`, `WriteCbor`, `WriteBson` or `WriteToml` counts its pairs; one derived for JSON does not"
)]
pub trait CountFields<F: Format>: WriteFields<F> {
    /// How many keys [`WriteFields::write_fields`] writes.
    fn count(&self) -> usize;
}

/// What a struct's `#[parso(rest)]` field keeps: the keys none of its
/// fields took, each with its pair's bytes as they stood in the input,
/// written back as they were. The bytes are the format's own: in JSON
/// `"key": value`, in MessagePack and CBOR the key and the value, in
/// BSON the element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rest<'i> {
    pairs: Vec<(&'i [u8], &'i [u8])>,
}

impl<'i> Rest<'i> {
    pub fn new() -> Self {
        Rest { pairs: Vec::new() }
    }

    /// Keeps a pair: its key as text and its bytes.
    #[inline]
    pub fn push(&mut self, key: &'i [u8], raw: &'i [u8]) {
        self.pairs.push((key, raw));
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// The bytes of the pair whose key is `key`.
    pub fn get(&self, key: &str) -> Option<&'i [u8]> {
        self.pairs.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, raw)| *raw)
    }

    /// The keys, as text where they are (a key that is not text is shown).
    pub fn keys(&self) -> impl Iterator<Item = &'i [u8]> + '_ {
        self.pairs.iter().map(|(k, _)| *k)
    }

    /// Each key with its pair's bytes.
    pub fn iter(&self) -> impl Iterator<Item = (&'i [u8], &'i [u8])> + '_ {
        self.pairs.iter().copied()
    }
}

/// A byte string a MessagePack extension's newtype holds, read from
/// its data: `Vec<u8>`, `[u8; N]`, `&[u8]`, `Cow<[u8]>`, `Box<[u8]>`.
/// Every other byte-string spelling is the format's own `Read` of it,
/// by its type.
#[doc(hidden)]
pub trait FromBytes<'i>: Sized {
    /// The value from the bytes, or `None` where they are of another
    /// length than the type's.
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self>;
    /// The length the type takes, for a message.
    fn wanted() -> &'static str {
        "bytes"
    }
}

/// A byte string a derived field is, written as the format's bytes:
/// `None` where it is null.
#[doc(hidden)]
pub trait ToBytes {
    fn to_bytes(&self) -> Option<&[u8]>;
}

impl<'i> FromBytes<'i> for Vec<u8> {
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self> {
        Some(bytes.into_owned())
    }
}
impl<'i> FromBytes<'i> for Box<[u8]> {
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self> {
        Some(bytes.into_owned().into_boxed_slice())
    }
}
impl<'i> FromBytes<'i> for Cow<'i, [u8]> {
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self> {
        Some(bytes)
    }
}
impl<'i> FromBytes<'i> for &'i [u8] {
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self> {
        match bytes {
            Cow::Borrowed(b) => Some(b),
            Cow::Owned(_) => None,
        }
    }
    fn wanted() -> &'static str {
        "bytes in one piece, which are borrowed"
    }
}
impl<'i, const N: usize> FromBytes<'i> for [u8; N] {
    fn from_bytes(bytes: Cow<'i, [u8]>) -> Option<Self> {
        (*bytes).try_into().ok()
    }
    fn wanted() -> &'static str {
        "bytes of the array's length"
    }
}
impl ToBytes for Vec<u8> {
    fn to_bytes(&self) -> Option<&[u8]> {
        Some(self)
    }
}
impl ToBytes for Box<[u8]> {
    fn to_bytes(&self) -> Option<&[u8]> {
        Some(self)
    }
}
impl ToBytes for Cow<'_, [u8]> {
    fn to_bytes(&self) -> Option<&[u8]> {
        Some(self)
    }
}
impl ToBytes for &[u8] {
    fn to_bytes(&self) -> Option<&[u8]> {
        Some(self)
    }
}
impl<const N: usize> ToBytes for [u8; N] {
    fn to_bytes(&self) -> Option<&[u8]> {
        Some(self)
    }
}
impl<T: ToBytes> ToBytes for Option<T> {
    fn to_bytes(&self) -> Option<&[u8]> {
        self.as_ref().and_then(T::to_bytes)
    }
}

/// A value's bytes as they stand in the input, read whole and not
/// looked into: read and written back as they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Raw<'i>(pub &'i [u8]);

impl<'i> Raw<'i> {
    pub fn as_bytes(&self) -> &'i [u8] {
        self.0
    }

    /// The bytes as text, where the format's are (JSON's, TOML's).
    pub fn as_str(&self) -> Option<&'i str> {
        std::str::from_utf8(self.0).ok()
    }
}

/// A value and where it stood in the input, its bytes' range.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Spanned<T> {
    pub value: T,
    pub span: std::ops::Range<usize>,
}

/// A value and its bytes as they stood in the input.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WithRaw<'i, T> {
    pub value: T,
    pub raw: Raw<'i>,
}

impl<T> std::ops::Deref for Spanned<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> std::ops::Deref for WithRaw<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// A `Spanned` and a `WithRaw` are written as the value they hold.
impl<F: Format, T: Write<F>> Write<F> for Spanned<T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        self.value.write(out)
    }
}

impl<F: Format, T: Write<F>> Write<F> for WithRaw<'_, T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        self.value.write(out)
    }
}

/// What a format's `write_into`, `write_to` and `encoded_len` are made
/// of: a write into bytes in memory, said once for every format.
///
/// A format's writer writes into a buffer and nowhere else: BSON, DER
/// and protobuf write a length before what it counts and fill it in
/// after, and TOML writes a table's plain values before its tables, so
/// none of them could write a byte into a sink before the value is
/// whole. What a sink is given is that buffer, and the buffer is the
/// caller's where they have one: `write_into` appends to it, and a
/// loop that writes many values into one buffer allocates no more
/// after the first.
pub mod sink {
    use parso_core::error::Error;
    use std::cell::Cell;
    use std::io;

    /// `write` appends to `out`; where it fails, `out` is left as it was.
    #[inline]
    pub fn append<B: Truncate, E>(out: &mut B, write: impl FnOnce(&mut B) -> Result<(), E>) -> Result<(), E> {
        let at = out.len();
        let written = write(out);
        if written.is_err() {
            out.truncate(at);
        }
        written
    }

    /// A buffer that [`append`] can put back as it was.
    pub trait Truncate {
        fn len(&self) -> usize;
        fn truncate(&mut self, len: usize);
    }

    impl Truncate for Vec<u8> {
        fn len(&self) -> usize {
            Vec::len(self)
        }
        fn truncate(&mut self, len: usize) {
            Vec::truncate(self, len)
        }
    }

    impl Truncate for String {
        fn len(&self) -> usize {
            String::len(self)
        }
        fn truncate(&mut self, len: usize) {
            String::truncate(self, len)
        }
    }

    // The buffer a thread writes into for a sink or a length, kept for
    // the next: a loop of writes allocates once. Only small ones.
    thread_local! {
        static SCRATCH: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
    }

    /// The most bytes a thread keeps a buffer of.
    const KEPT: usize = 1 << 20;

    /// `f` given a buffer, empty, that the thread keeps between calls.
    fn scratch<T>(f: impl FnOnce(&mut Vec<u8>) -> T) -> T {
        let mut buf = SCRATCH.with(Cell::take);
        buf.clear();
        let made = f(&mut buf);
        if buf.capacity() <= KEPT {
            let _ = SCRATCH.try_with(|kept| kept.set(buf));
        }
        made
    }

    /// The bytes `write` makes, written into `sink` whole: what a
    /// format's `write_to` is. An error of the sink is an
    /// [`ErrorKind::Io`](parso_core::error::ErrorKind::Io).
    pub fn to_io(sink: &mut impl io::Write, write: impl FnOnce(&mut Vec<u8>) -> Result<(), Error>) -> Result<(), Error> {
        scratch(|buf| {
            write(buf)?;
            sink.write_all(buf).map_err(Error::io)
        })
    }

    /// How many bytes `write` makes: what a format's `encoded_len` is.
    /// It writes them, into a buffer the thread keeps, so it costs what
    /// a write costs and allocates nothing after the first.
    pub fn measure<E>(write: impl FnOnce(&mut Vec<u8>) -> Result<(), E>) -> Result<usize, E> {
        scratch(|buf| write(buf).map(|()| buf.len()))
    }
}

/// Nesting on the write side: a write goes no deeper than the format's
/// reader reads, so a value built deeper by hand is an error and not the
/// stack's end. MessagePack's and CBOR's `Value` count down a level a
/// container, and a writer that keeps what it has open (TOML's, DER's,
/// XML's) counts there; a derived write of a type that holds itself
/// into a bare buffer (JSON's, MessagePack's, CBOR's) counts on the
/// thread, by [`nest::deeper`].
pub mod nest {
    use parso_core::error::{Error, ErrorKind};
    use std::cell::Cell;

    std::thread_local!(static DEPTH: Cell<usize> = const { Cell::new(0) });

    #[cfg(feature = "serde")]
    #[inline]
    pub(crate) fn depth() -> usize {
        DEPTH.get()
    }

    /// `write` a level deeper than the write it is in, refused where
    /// that is past `limit`: what a derived write of a type that holds
    /// itself goes through, its buffer counting nothing.
    #[inline]
    pub fn deeper<R>(limit: usize, write: impl FnOnce() -> Result<R, Error>) -> Result<R, Error> {
        let depth = DEPTH.get();
        if depth >= limit {
            return Err(too_deep(limit));
        }
        DEPTH.set(depth + 1);
        // Put back however `write` ends, a panic caught too.
        struct Back(usize);
        impl Drop for Back {
            #[inline]
            fn drop(&mut self) {
                DEPTH.set(self.0);
            }
        }
        let _back = Back(depth);
        write()
    }

    /// The error of a write past `limit`: an
    /// [`ErrorKind::Limit`] of `"nesting"`, at no byte.
    #[cold]
    pub fn too_deep(limit: usize) -> Error {
        Error::new(ErrorKind::Limit { what: "nesting", limit })
    }
}

/// What a read refuses past, as a value: a format's `read_with` takes
/// it, and its `read` is `read_with` of the format's own,
/// [`Format::LIMITS`]. Built from that by struct update:
/// `Limits { depth: 16, ..Msgpack::LIMITS }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How deep containers may nest: arrays and maps, documents,
    /// constructed values, messages in messages. One past it is an
    /// [`ErrorKind::Limit`](parso_core::error::ErrorKind::Limit) of
    /// `"nesting"` at the container that is one too deep.
    ///
    /// A value is read, written, cloned, compared, printed and dropped
    /// by recursion, a frame or a few a level: each format's default
    /// holds on a thread of 2 MiB in a debug build (its `tests/deep.rs`),
    /// and a depth raised past it wants a larger stack.
    pub depth: usize,
}

impl Limits {
    /// Containers nest 128 deep, as serde_json's do: the limits of a
    /// format that says none of its own.
    pub const DEFAULT: Limits = Limits { depth: 128 };

    /// Containers nest 512 deep, the counted lexer's default: the
    /// limits of the binary formats.
    pub const COUNTED: Limits = Limits { depth: parso_core::counted::CountedLexer::DEFAULT_MAX_DEPTH };

    /// The limits of a format whose containers nest as deep as `depth`.
    pub const fn depth(depth: usize) -> Limits {
        Limits { depth }
    }

    /// The depth as a `u32`, what a reader that counts in one holds;
    /// past it, as deep as a `u32` goes.
    pub const fn depth_u32(self) -> u32 {
        if self.depth > u32::MAX as usize { u32::MAX } else { self.depth as u32 }
    }

    /// The same, nesting as deep as `depth`.
    pub const fn with_depth(self, depth: usize) -> Limits {
        Limits { depth, ..self }
    }
}

/// A format: what its values are read from and written into.
pub trait Format {
    /// What a read refuses past unless told otherwise: what `read` reads
    /// under and `read_with` is given to change. Nesting as deep as 128
    /// unless the format says.
    const LIMITS: Limits = Limits::DEFAULT;
    /// The cursor a value is read from, over input that lives for `'i`.
    type Reader<'i>;
    /// What a value is written into.
    type Writer;
    /// What a write is refused with: the format's error, or
    /// [`std::convert::Infallible`] where every value can be written.
    type WriteError;
}

/// A type read in the format `F`: one value at the cursor, the cursor
/// left past it. `'i` is the input's lifetime, which a borrowing field,
/// `&'i str`, takes.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not read as {F}",
    label = "this type has no `Read<'_, {F}>`",
    note = "derive it, `#[derive(Read{F})]`, implement `Read<'_, {F}>` by hand, or read it as another type with `as = Serde` (any serde type) or `as = Parsed` (any `FromStr` and `Display`)"
)]
pub trait Read<'i, F: Format>: Sized {
    /// The kinds of value it is read from, [`kind`]'s bits: what an
    /// untagged enum goes by to try only the variants that may read the
    /// value ahead. Any kind unless the type says.
    const KINDS: u16 = kind::ANY;
    /// The kinds of value its write makes, [`kind`]'s bits: what an
    /// untagged enum's order check holds the later variant of a pair
    /// by — the kinds it writes against the kinds the earlier one
    /// reads. The kinds it reads, where the type says no less: what a
    /// type writes it can itself read.
    const WRITTEN: u16 = Self::KINDS;
    /// The language of text it reads, [`lang`]'s byte DFA: what the
    /// second stage of an untagged enum's order check tells a pair of
    /// variants apart by, where the text kind is all they share. Every
    /// text, a superset, unless the type says no less; a
    /// [`TextAdapter`]'s `LANG` — `lang;` in a
    /// `lexer!` or `parser!` — is how a real one is said, and
    /// [`Got<adapt::A, T>`](adapt::Got) forwards its adapter's.
    const TEXT: Lang = Lang::ANY;
    /// What a sequence of the type — a `Vec` of it, an array — is read
    /// as, where the format has byte strings (MessagePack, CBOR,
    /// BSON): `u8` sets it, a sequence of it the format's byte string
    /// by its type. `None` where a sequence of the type is an array,
    /// which every other type's is.
    const OF_BYTES: Option<fn(&[u8]) -> Vec<Self>> = None;

    fn read(cur: &mut F::Reader<'i>) -> Result<Self, parso_core::error::Error>;
}

/// The kinds of value a sequence of `T` — a `Vec`, an array, a set —
/// is read from and written as in `F`: [`kind::BYTES`] where `T` is
/// `u8` and the format has byte strings ([`Read::OF_BYTES`] set), the
/// kind it is read and written as by its type; [`kind::ARRAY`] where
/// not. What a `Vec<T>`'s [`Read::KINDS`] is.
pub const fn seq_kinds<'i, F: Format, T: Read<'i, F>>() -> u16 {
    if <T as Read<'i, F>>::OF_BYTES.is_some() { kind::BYTES } else { kind::ARRAY }
}

/// An `f64` as the `f32` nearest it, or an error where no finite `f32`
/// holds it: a finite number the cast would make an infinity, `1e300`
/// being past `f32::MAX`. What a format whose floats are all `f64`s,
/// TOML's and BSON's, reads an `f32` through, where before the cast
/// gave `inf` in silence. A `NaN` and an infinity are read as
/// themselves, and the loss of a digit is not refused here — the
/// format's `f32` is what it is; MessagePack and CBOR, whose `f32` is
/// a value of their own, refuse a rounding too, and JSON rounds once
/// from the text. The error stands at no byte: the read places it
/// where the number stood, [`with_span`](parso_core::error::Error::with_span).
pub fn narrow(x: f64) -> Result<f32, parso_core::error::Error> {
    let narrow = x as f32;
    if x.is_finite() && narrow.is_infinite() {
        return Err(too_wide(x));
    }
    Ok(narrow)
}

/// The error of [`narrow`]: [`ErrorKind::Range`](parso_core::error::ErrorKind::Range),
/// `1e300 does not fit an f32`, at no byte.
#[cold]
fn too_wide(x: f64) -> parso_core::error::Error {
    parso_core::error::Error::new(parso_core::error::ErrorKind::Range { value: x.to_string(), target: "an f32".into() })
}

/// The kinds of value a format's reader tells apart before it reads
/// one, a bit each: a type's [`Read::KINDS`] says the kinds it is read
/// from and its [`Read::WRITTEN`] the kinds its write makes, a reader
/// says of the value ahead the kind it is, and where nothing is ahead
/// it says [`ANY`](kind::ANY).
pub mod kind {
    pub const NULL: u16 = 1;
    pub const BOOL: u16 = 1 << 1;
    /// An integer: what an integer type reads and writes, and half of
    /// what any number is.
    pub const INT: u16 = 1 << 2;
    /// A float: what a float type writes, and the other half of what
    /// any number is — a float type reads both halves.
    pub const FLOAT: u16 = 1 << 8;
    /// An integer or a float: what a number is.
    pub const NUMBER: u16 = INT | FLOAT;
    pub const TEXT: u16 = 1 << 3;
    pub const BYTES: u16 = 1 << 4;
    pub const ARRAY: u16 = 1 << 5;
    pub const MAP: u16 = 1 << 6;
    /// What none of the above is: an extension, a tag, a date.
    pub const OTHER: u16 = 1 << 7;
    pub const ANY: u16 = 0x1FF;
}

/// A type written in the format `F`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not written as {F}",
    label = "this type has no `Write<{F}>`",
    note = "derive it, `#[derive(Write{F})]`, or implement `Write<{F}>` by hand"
)]
pub trait Write<F: Format> {
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError>;

    /// The bytes a sequence of the type — a slice of it, what a `Vec`
    /// writes — is, where the format has byte strings (MessagePack,
    /// CBOR, BSON): `u8` sets it, a sequence of it written as the
    /// format's byte string by its type. `None` where a sequence of
    /// the type is an array, which every other type's is.
    fn as_bytes(_: &[Self]) -> Option<&[u8]>
    where
        Self: Sized,
    {
        None
    }
}

impl<'i, F: Format, T: Read<'i, F>> Read<'i, F> for Box<T> {
    // Kinds and written stay `ANY`, not `T`'s: an untagged enum that
    // holds itself through a `Box` — `enum Loop { Again(Box<Loop>),
    // Byte(u8) }` — says its own kinds through the `Box`, and the
    // consts of that cycle do not evaluate (E0391). An `Option`, which
    // cannot hold the enum alone, passes its `T`'s through.
    #[inline]
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, parso_core::error::Error> {
        T::read(cur).map(Box::new)
    }
}

impl<F: Format, T: Write<F> + ?Sized> Write<F> for &T {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

impl<F: Format, T: Write<F> + ?Sized> Write<F> for Box<T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

impl<F: Format, T: Write<F> + ToOwned + ?Sized> Write<F> for Cow<'_, T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

/// A binary format's `read`, `read_with`, `read_prefix` and
/// `read_prefix_with`, over `$reader`, its [`Format::Reader`], which has
/// `new`, `with_limits`, `value`, `is_done`, `error_here`, `pos` and
/// `ran_out`.
#[doc(hidden)]
#[macro_export]
macro_rules! read_entry_points {
    ($fmt:ident, $reader:ident) => {
        /// Reads one value of `T` and requires the input to end there.
        pub fn read<'i, T: $crate::Read<'i, $fmt>>(input: &'i [u8]) -> Result<T, $crate::error::Error> {
            read_with(input, <$fmt as $crate::Format>::LIMITS)
        }

        #[doc = concat!("[`read`] under `limits` in place of [`", stringify!($fmt), "`]'s, [`Format::LIMITS`](crate::Format::LIMITS):")]
        #[doc = concat!("`read_with::<T>(bytes, Limits { depth: 16, ..", stringify!($fmt), "::LIMITS })`.")]
        pub fn read_with<'i, T: $crate::Read<'i, $fmt>>(
            input: &'i [u8],
            limits: $crate::Limits,
        ) -> Result<T, $crate::error::Error> {
            let mut cur = $reader::new(input).with_limits(limits);
            let value = cur.value::<T>()?;
            // Whatever is after it, a value or less than one: what is
            // refused is that the input goes on.
            if cur.is_done().ok() != Some(true) {
                return Err(cur.error_here("the end of the input", "more bytes"));
            }
            Ok(value)
        }

        /// Reads one value off the front of `input`, which may hold more after
        /// it or not yet all of it: the value and how many bytes it took, or
        /// [`Prefix::Needed`](crate::Prefix::Needed) where the input ends before the value does, at its
        /// end or inside a token, which more bytes may mend, with how many bytes
        /// the value needs at least: exactly as many where the header cut says
        /// a length. An error is of the bytes that are there. What a stream of
        /// values is read by, [`Buffered`](crate::Buffered).
        pub fn read_prefix<'i, T: $crate::Read<'i, $fmt>>(
            input: &'i [u8],
        ) -> Result<$crate::stream::Prefix<T>, $crate::error::Error> {
            read_prefix_with(input, <$fmt as $crate::Format>::LIMITS)
        }

        /// [`read_prefix`] under `limits`.
        pub fn read_prefix_with<'i, T: $crate::Read<'i, $fmt>>(
            input: &'i [u8],
            limits: $crate::Limits,
        ) -> Result<$crate::stream::Prefix<T>, $crate::error::Error> {
            let mut cur = $reader::new(input).with_limits(limits);
            let read = cur.value::<T>().map(|value| (value, cur.pos()));
            $crate::stream::Prefix::of_read(read, cur.ran_out(), input.len())
        }
    };
}

/// A binary format's `write`, `write_into`, `write_to` and
/// `encoded_len`, the attributes given the doc of `write`. Its
/// `write_into` writes into the `Vec<u8>` that is its
/// [`Format::Writer`], unless said `own`: then the crate's.
#[doc(hidden)]
#[macro_export]
macro_rules! write_entry_points {
    ($(#[$doc:meta])* own $fmt:ident) => {
        $(#[$doc])*
        pub fn write<T: $crate::Write<$fmt> + ?Sized>(value: &T) -> Result<Vec<u8>, $crate::error::Error> {
            let mut out = Vec::new();
            write_into(value, &mut out)?;
            Ok(out)
        }
        $crate::write_entry_points!(@sinks $fmt);
    };
    ($(#[$doc:meta])* $fmt:ident) => {
        $(#[$doc])*
        pub fn write<T: $crate::Write<$fmt> + ?Sized>(value: &T) -> Result<Vec<u8>, $crate::error::Error> {
            let mut out = Vec::new();
            value.write(&mut out)?;
            Ok(out)
        }

        /// [`write`] appended to `out`, a buffer kept for the next value: a
        /// loop of writes into one buffer allocates no more after the first.
        /// Where the write fails, `out` is as it was.
        pub fn write_into<T: $crate::Write<$fmt> + ?Sized>(
            value: &T,
            out: &mut Vec<u8>,
        ) -> Result<(), $crate::error::Error> {
            $crate::sink::append(out, |out| value.write(out))
        }
        $crate::write_entry_points!(@sinks $fmt);
    };
    (@sinks $fmt:ident) => {
        /// [`write`] into `sink`, an [`std::io::Write`]: the value is written
        /// into a buffer the thread keeps and the buffer into the sink, whole.
        /// A failure of the sink is an [`ErrorKind::Io`](crate::ErrorKind::Io).
        pub fn write_to<T: $crate::Write<$fmt> + ?Sized>(
            value: &T,
            mut sink: impl std::io::Write,
        ) -> Result<(), $crate::error::Error> {
            $crate::sink::to_io(&mut sink, |out| write_into(value, out))
        }

        /// How many bytes [`write`] makes of `value`: it writes them, into a
        /// buffer the thread keeps, and costs what a write costs.
        pub fn encoded_len<T: $crate::Write<$fmt> + ?Sized>(value: &T) -> Result<usize, $crate::error::Error> {
            $crate::sink::measure(|out| write_into(value, out))
        }
    };
}

/// `Write<$fmt>` for the std types, of a format whose
/// [`Format::Writer`] is a `Vec<u8>` and whose module `put` writes its
/// heads: `uint`, `int`, `f32`, `f64`, `bool`, `null`, `str`, `bytes`,
/// `array` and `map`.
#[doc(hidden)]
#[macro_export]
macro_rules! std_writes {
    ($fmt:ident) => {
        $crate::std_writes!(@each $fmt, u16 u32 u64 usize => |out, n| put::uint(out, n as u64));
        $crate::std_writes!(@each $fmt, i8 i16 i32 i64 isize => |out, n| put::int(out, n as i64));
        $crate::std_writes!(@each $fmt, f32 => put::f32);
        $crate::std_writes!(@each $fmt, f64 => put::f64);
        $crate::std_writes!(@each $fmt, bool => put::bool);
        $crate::std_writes!(@each $fmt, () => |out, ()| put::null(out));

        /// The byte: an integer, and a sequence of it the format's byte
        /// string, by its type.
        impl $crate::Write<$fmt> for u8 {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                put::uint(out, u64::from(*self));
                Ok(())
            }
            fn as_bytes(bytes: &[Self]) -> Option<&[u8]> {
                Some(bytes)
            }
        }

        impl $crate::Write<$fmt> for str {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                put::str(out, self)
            }
        }

        impl $crate::Write<$fmt> for String {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                put::str(out, self)
            }
        }

        /// A slice is an array of its items — a sequence of `u8` the
        /// format's byte string, `as_bytes` saying the bytes a sequence
        /// of it is — and a `Vec` is written by its slice, a `&[u8]`
        /// and a `Cow<[u8]>` by what is behind them.
        impl<T: $crate::Write<$fmt>> $crate::Write<$fmt> for [T] {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                match T::as_bytes(self) {
                    Some(bytes) => put::bytes(out, bytes),
                    None => {
                        put::array(out, self.len())?;
                        self.iter().try_for_each(|item| item.write(out))
                    }
                }
            }
        }

        impl<T: $crate::Write<$fmt>> $crate::Write<$fmt> for Option<T> {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                match self {
                    Some(value) => value.write(out),
                    None => {
                        put::null(out);
                        Ok(())
                    }
                }
            }
        }

        impl<T: $crate::Write<$fmt>> $crate::Write<$fmt> for Vec<T> {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                self[..].write(out)
            }
        }

        $crate::std_writes!(@map $fmt, std::collections::BTreeMap<K, V>);
        $crate::std_writes!(@map $fmt, std::collections::HashMap<K, V, S>, S);
        $crate::std_writes!(@tuple $fmt, 1: A 0);
        $crate::std_writes!(@tuple $fmt, 2: A 0, B 1);
        $crate::std_writes!(@tuple $fmt, 3: A 0, B 1, C 2);
        $crate::std_writes!(@tuple $fmt, 4: A 0, B 1, C 2, D 3);
        $crate::std_writes!(@tuple $fmt, 5: A 0, B 1, C 2, D 3, E 4);
        $crate::std_writes!(@tuple $fmt, 6: A 0, B 1, C 2, D 3, E 4, F 5);
        $crate::std_writes!(@tuple $fmt, 7: A 0, B 1, C 2, D 3, E 4, F 5, G 6);
        $crate::std_writes!(@tuple $fmt, 8: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
        $crate::std_writes!(@tuple $fmt, 9: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
        $crate::std_writes!(@tuple $fmt, 10: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
        $crate::std_writes!(@tuple $fmt, 11: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
        $crate::std_writes!(@tuple $fmt, 12: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);

        /// A value's bytes as they were read, written as they stood.
        impl $crate::Write<$fmt> for $crate::Raw<'_> {
            #[inline]
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                out.extend_from_slice(self.0);
                Ok(())
            }
        }
    };
    (@each $fmt:ident, $($t:ty)+ => $put:expr) => {$(
        impl $crate::Write<$fmt> for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                ($put)(out, *self);
                Ok(())
            }
        }
    )+};
    (@map $fmt:ident, $map:ty $(, $s:ident)?) => {
        impl<K: $crate::Write<$fmt>, V: $crate::Write<$fmt> $(, $s)?> $crate::Write<$fmt> for $map {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                put::map(out, self.len())?;
                self.iter().try_for_each(|(key, value)| {
                    key.write(out)?;
                    value.write(out)
                })
            }
        }
    };
    (@tuple $fmt:ident, $n:literal: $($t:ident $i:tt),+) => {
        impl<$($t: $crate::Write<$fmt>),+> $crate::Write<$fmt> for ($($t,)+) {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), $crate::error::Error> {
                put::array(out, $n)?;
                $(self.$i.write(out)?;)+
                Ok(())
            }
        }
    };
}

/// `Read<$fmt>` for the std types, of a format whose reader is
/// `$reader` and takes a value by `$next` — an integer, the `$word` of
/// the null — and whose arrays are opened by `begin_array`,
/// `begin_array_of` and `end_array_of` and driven by `more`, its
/// `lexer` sizing one by `room_for`. What each value is in the format
/// is the format's own, one closure or function a kind: `$integer` the
/// taken token's number, which `<$t>::try_from` then fits — the
/// function itself, or `(arms $unsigned, $negative, $integer)` where
/// the number is one of an enum's two ranges, each tried as it is;
/// `$number` an `f64`; `$narrow` an `f32`; `$boolean` a `bool`; `$text`
/// an `&'i str`, a function (a closure cannot return the lifetime of
/// what it is given); `$owned` a `String`; `$borrowed` a `Cow<'i,
/// str>`, a function too; `$is_null` whether the value ahead is the
/// null `$null`, which `$take_null` then takes; `$count` how the
/// array just opened is read, as its items were: `counted`, its count
/// driving a `for` over as many; `(cap $closure)`, how many it says it
/// holds at most, the room made for them; or `bare`, no room made; and
/// `$bytes` a byte string's bytes, borrowed where they stand in the
/// input in one piece and joined where they are in chunks — a function
/// too, which a `Vec<u8>` reads by its `OF_BYTES`, a sequence of `u8`
/// the format's byte string by its type. `$(#[$spare])*` is what the
/// unit and tuple reads take, which not every format's own had.
#[doc(hidden)]
#[macro_export]
macro_rules! std_reads {
    ($(#[$spare:meta])* $fmt:ident, $reader:ident, $next:ident, $integer:tt, $number:expr,
     $narrow:expr, $boolean:expr, $null:path, $word:literal, $text:expr, $owned:expr,
     $borrowed:expr, $is_null:expr, $take_null:expr, $count:tt, $bytes:expr $(,)?) => {
        /// One `Vec` of the bytes, what `u8`'s `OF_BYTES` holds: a
        /// sequence of it the format's byte string, by its type.
        fn u8_of_bytes(bytes: &[u8]) -> Vec<u8> {
            bytes.to_vec()
        }

        $crate::std_reads!(@int $fmt, $reader, $next, $integer, u8,
            ::core::option::Option::Some(u8_of_bytes));
        $crate::std_reads!(@ints $fmt, $reader, $next, $integer,
            u16 u32 u64 usize u128 i8 i16 i32 i64 isize i128);

        /// A float, or an integer as the float nearest it.
        impl<'i> $crate::Read<'i, $fmt> for f64 {
            const KINDS: u16 = $crate::kind::NUMBER;
            const WRITTEN: u16 = $crate::kind::FLOAT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($number)(cur)
            }
        }

        impl<'i> $crate::Read<'i, $fmt> for f32 {
            const KINDS: u16 = $crate::kind::NUMBER;
            const WRITTEN: u16 = $crate::kind::FLOAT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($narrow)(cur)
            }
        }

        impl<'i> $crate::Read<'i, $fmt> for bool {
            const KINDS: u16 = $crate::kind::BOOL;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($boolean)(cur)
            }
        }

        /// The format's null: nil, or null.
        impl<'i> $crate::Read<'i, $fmt> for () {
            const KINDS: u16 = $crate::kind::NULL;
            $(#[$spare])*
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                match cur.$next($word)? {
                    ($null, _) => Ok(()),
                    (_, token) => Err(cur.mismatch(token, $word)),
                }
            }
        }

        /// A string's text, borrowed.
        impl<'i> $crate::Read<'i, $fmt> for &'i str {
            const KINDS: u16 = $crate::kind::TEXT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($text)(cur)
            }
        }

        impl<'i> $crate::Read<'i, $fmt> for String {
            const KINDS: u16 = $crate::kind::TEXT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($owned)(cur)
            }
        }

        impl<'i> $crate::Read<'i, $fmt> for ::std::borrow::Cow<'i, str> {
            const KINDS: u16 = $crate::kind::TEXT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                ($borrowed)(cur)
            }
        }

        /// The format's null is `None`; anything else is `T`.
        impl<'i, T: $crate::Read<'i, $fmt>> $crate::Read<'i, $fmt> for Option<T> {
            const KINDS: u16 = $crate::kind::NULL | T::KINDS;
            const WRITTEN: u16 = $crate::kind::NULL | T::WRITTEN;
            const TEXT: $crate::lang::Lang = T::TEXT;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                if ($is_null)(cur) {
                    ($take_null)(cur)?;
                    return Ok(None);
                }
                T::read(cur).map(Some)
            }
        }

        $crate::std_reads!(@vec $fmt, $reader, $count, $bytes);
        $crate::std_reads!(@array $fmt, $reader, $count, $bytes);

        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 1: A 0);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 2: A 0, B 1);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 3: A 0, B 1, C 2);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 4: A 0, B 1, C 2, D 3);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 5: A 0, B 1, C 2, D 3, E 4);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 6: A 0, B 1, C 2, D 3, E 4, F 5);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 7: A 0, B 1, C 2, D 3, E 4, F 5, G 6);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 8: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 9: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 10: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 11: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
        $crate::std_reads!(@tuple $(#[$spare])* $fmt, $reader, 12: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);
    };
    (@ints $fmt:ident, $reader:ident, $next:ident, (arms $unsigned:path, $negative:path, $integer:ident), $($t:ty)+) => {$(
        $crate::std_reads!(@int $fmt, $reader, $next, (arms $unsigned, $negative, $integer), $t,
            ::core::option::Option::None);
    )+};
    (@ints $fmt:ident, $reader:ident, $next:ident, $integer:ident, $($t:ty)+) => {$(
        $crate::std_reads!(@int $fmt, $reader, $next, $integer, $t,
            ::core::option::Option::None);
    )+};
    (@int $fmt:ident, $reader:ident, $next:ident, (arms $unsigned:path, $negative:path, $integer:ident), $t:ty, $of_bytes:expr) => {
        impl<'i> $crate::Read<'i, $fmt> for $t {
            const KINDS: u16 = $crate::kind::INT;
            const OF_BYTES: ::core::option::Option<fn(&[u8]) -> Vec<Self>> = $of_bytes;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let (prod, token) = cur.$next("an integer")?;
                let Some(n) = $integer(cur, &prod, token) else {
                    return Err(cur.mismatch(token, "an integer"));
                };
                let fits = match n {
                    $unsigned(n) => <$t>::try_from(n).ok(),
                    $negative(n) => <$t>::try_from(n).ok(),
                };
                match fits {
                    Some(n) => Ok(n),
                    None => Err($crate::error::Error::range(token.start(), n, stringify!($t))),
                }
            }
        }
    };
    (@int $fmt:ident, $reader:ident, $next:ident, $integer:ident, $t:ty, $of_bytes:expr) => {
        impl<'i> $crate::Read<'i, $fmt> for $t {
            const KINDS: u16 = $crate::kind::INT;
            const OF_BYTES: ::core::option::Option<fn(&[u8]) -> Vec<Self>> = $of_bytes;
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let (prod, token) = cur.$next("an integer")?;
                let Some(n) = $integer(cur, &prod, token) else {
                    return Err(cur.mismatch(token, "an integer"));
                };
                match <$t>::try_from(n) {
                    Ok(n) => Ok(n),
                    Err(_) => Err($crate::error::Error::range(token.start(), n, stringify!($t))),
                }
            }
        }
    };
    (@vec $fmt:ident, $reader:ident, counted, $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>> $crate::Read<'i, $fmt> for Vec<T> {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    return ($bytes)(cur).map(|b| of_bytes(&b));
                }
                let len = cur.begin_array()?;
                let mut out = Vec::with_capacity(cur.lexer().room_for::<T>(len));
                for _ in 0..len {
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                Ok(out)
            }
        }
    };
    (@vec $fmt:ident, $reader:ident, (cap $count:expr), $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>> $crate::Read<'i, $fmt> for Vec<T> {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    return ($bytes)(cur).map(|b| of_bytes(&b));
                }
                let mut items = cur.begin_array()?;
                let mut out = Vec::with_capacity(cur.lexer().room_for::<T>(($count)(&items)));
                while cur.more(&mut items)? {
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                Ok(out)
            }
        }
    };
    (@vec $fmt:ident, $reader:ident, bare, $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>> $crate::Read<'i, $fmt> for Vec<T> {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    return ($bytes)(cur).map(|b| of_bytes(&b));
                }
                let mut items = cur.begin_array()?;
                let mut out = Vec::new();
                while cur.more(&mut items)? {
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                Ok(out)
            }
        }
    };
    (@array $fmt:ident, $reader:ident, counted, $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>, const N: usize> $crate::Read<'i, $fmt> for [T; N] {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let at = cur.pos();
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    let b = ($bytes)(cur)?;
                    let end = cur.pos();
                    if b.len() != N {
                        return Err($crate::error::Error::custom(format!("expected {N} items, found {}", b.len())).with_span(at..end));
                    }
                    let items = of_bytes(&b);
                    return items.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end));
                }
                let len = cur.begin_array()?;
                if len != N {
                    return Err($crate::error::Error::custom(format!("expected {N} items, found {len}")).with_span(at..cur.pos()));
                }
                let mut out = Vec::with_capacity(cur.lexer().room_for::<T>(N));
                for _ in 0..N {
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                let end = cur.pos();
                out.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end))
            }
        }
    };
    (@array $fmt:ident, $reader:ident, (cap $count:expr), $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>, const N: usize> $crate::Read<'i, $fmt> for [T; N] {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let at = cur.pos();
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    let b = ($bytes)(cur)?;
                    let end = cur.pos();
                    if b.len() != N {
                        return Err($crate::error::Error::custom(format!("expected {N} items, found {}", b.len())).with_span(at..end));
                    }
                    let items = of_bytes(&b);
                    return items.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end));
                }
                let mut items = cur.begin_array()?;
                let mut out = Vec::with_capacity(cur.lexer().room_for::<T>(N.min(($count)(&items))));
                while cur.more(&mut items)? {
                    if out.len() == N {
                        return Err($crate::error::Error::custom(format!("expected {N} items, found more")).with_span(at..cur.pos()));
                    }
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                let end = cur.pos();
                out.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end))
            }
        }
    };
    (@array $fmt:ident, $reader:ident, bare, $bytes:expr) => {
        impl<'i, T: $crate::Read<'i, $fmt>, const N: usize> $crate::Read<'i, $fmt> for [T; N] {
            const KINDS: u16 = $crate::seq_kinds::<'i, $fmt, T>();
            #[inline]
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                let at = cur.pos();
                if let Some(of_bytes) = <T as $crate::Read<'i, $fmt>>::OF_BYTES {
                    let b = ($bytes)(cur)?;
                    let end = cur.pos();
                    if b.len() != N {
                        return Err($crate::error::Error::custom(format!("expected {N} items, found {}", b.len())).with_span(at..end));
                    }
                    let items = of_bytes(&b);
                    return items.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end));
                }
                let mut items = cur.begin_array()?;
                let mut out = Vec::with_capacity(N.min(1024));
                while cur.more(&mut items)? {
                    if out.len() == N {
                        return Err($crate::error::Error::custom(format!("expected {N} items, found more")).with_span(at..cur.pos()));
                    }
                    match T::read(cur) {
                        Ok(item) => out.push(item),
                        Err(e) => return Err(e.in_index(out.len())),
                    }
                }
                let end = cur.pos();
                out.try_into().map_err(|items: Vec<T>| $crate::error::Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end))
            }
        }
    };
    (@tuple $(#[$spare:meta])* $fmt:ident, $reader:ident, $n:literal: $($t:ident $i:tt),+) => {
        /// A tuple is an array of exactly its length.
        impl<'i, $($t: $crate::Read<'i, $fmt>),+> $crate::Read<'i, $fmt> for ($($t,)+) {
            const KINDS: u16 = $crate::kind::ARRAY;
            $(#[$spare])*
            fn read(cur: &mut $reader<'i>) -> Result<Self, $crate::error::Error> {
                cur.begin_array_of($n)?;
                let read = ($($t::read(cur)?,)+);
                cur.end_array_of($n)?;
                Ok(read)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A format of decimal numbers, one to a line.
    struct Lines;

    impl Format for Lines {
        type Reader<'i> = std::str::Lines<'i>;
        type Writer = String;
        type WriteError = std::convert::Infallible;
    }

    impl<'i> Read<'i, Lines> for u32 {
        fn read(cur: &mut std::str::Lines<'i>) -> Result<u32, parso_core::error::Error> {
            let refused = || parso_core::error::Error::unexpected(0, ["a number".to_owned()], None);
            cur.next().ok_or_else(refused)?.parse().map_err(|_| refused())
        }
    }

    impl Write<Lines> for u32 {
        fn write(&self, out: &mut String) -> Result<(), std::convert::Infallible> {
            out.push_str(&self.to_string());
            out.push('\n');
            Ok(())
        }
    }

    #[test]
    fn a_box_reads_and_writes_as_what_it_holds_and_a_reference_and_a_cow_write_so() {
        let mut cur = "7\n9\nx".lines();
        assert_eq!(<Box<u32> as Read<'_, Lines>>::read(&mut cur), Ok(Box::new(7)));
        assert_eq!(<u32 as Read<'_, Lines>>::read(&mut cur), Ok(9));
        assert!(<u32 as Read<'_, Lines>>::read(&mut cur).is_err());
        let mut out = String::new();
        let n = 3u32;
        Write::<Lines>::write(&Box::new(1u32), &mut out).unwrap();
        Write::<Lines>::write(&&n, &mut out).unwrap();
        Write::<Lines>::write(&Cow::<u32>::Owned(5), &mut out).unwrap();
        assert_eq!(out, "1\n3\n5\n");
    }

    /// The keys of a struct with one field `x`, as the record derive
    /// writes them, and of one that flattens it.
    const INNER: Keys = Keys { own: &["x"], flat: &[], rest: false, all: false };
    const KEEPS: Keys = Keys { own: &["a"], flat: &[], rest: true, all: false };
    const ONE: Keys = Keys { own: &["\u{0}1"], flat: &[], rest: false, all: false };

    #[test]
    fn a_key_two_fields_read_is_refused_naming_the_key() {
        // The struct's own `a_x` and the flattened `x` after `a_`.
        const OWN_AND_PREFIXED: Keys = Keys { own: &["a_x"], flat: &[("a_", &INNER)], rest: false, all: false };
        assert_eq!(OWN_AND_PREFIXED.refused(0, false).unwrap().as_str(), "the key `a_x` is read by another field too");
        // Two flattened ones reading `x`.
        const TWICE: Keys = Keys { own: &[], flat: &[("", &INNER), ("", &INNER)], rest: false, all: false };
        assert_eq!(TWICE.refused(1, false).unwrap().as_str(), "the key `x` is read by another flattened field too");
        // The write's own words: the key written twice, not read twice.
        assert_eq!(OWN_AND_PREFIXED.refused(0, true).unwrap().as_str(), "the key `a_x` is written by another field too");
        assert_eq!(TWICE.refused(1, true).unwrap().as_str(), "the key `x` is written by another flattened field too");
        // An integer key is written with no prefix, its spelling a NUL
        // and its digits: the digits alone are said.
        const KEYED: Keys = Keys { own: &["\u{0}1"], flat: &[("p_", &ONE)], rest: false, all: false };
        assert_eq!(KEYED.refused(0, false).unwrap().as_str(), "the key `1` is read by another field too");
    }

    #[test]
    fn a_flattened_struct_that_keeps_a_rest_or_sits_after_a_map_is_refused() {
        const OUTER: Keys = Keys { own: &["b"], flat: &[("k_", &KEEPS)], rest: false, all: false };
        assert_eq!(OUTER.refused(0, false).unwrap().as_str(), "a flattened struct keeps no `rest`: the keys no field takes are the outer struct's, so put `rest` there");
        const AFTER_MAP: Keys = Keys { own: &[], flat: &[("", &ALL), ("", &INNER)], rest: false, all: false };
        assert_eq!(AFTER_MAP.refused(1, false).unwrap().as_str(), "a flattened map before this field takes every key it is offered: flatten the map last");
        const WITH_REST: Keys = Keys { own: &[], flat: &[("", &ALL)], rest: true, all: false };
        assert_eq!(WITH_REST.refused(0, false).unwrap().as_str(), "a flattened map takes every key no field takes, so `rest` would keep none");
    }

    /// The const text form of [`Keys::has`]: every key it takes, own
    /// and flattened after its prefix, against one text.
    #[test]
    fn a_key_the_fields_take_is_had_as_text() {
        assert!(INNER.has_text("x") && !INNER.has_text("y"));
        const PREFIXED: Keys = Keys { own: &["a"], flat: &[("k_", &INNER)], rest: false, all: false };
        assert!(PREFIXED.has_text("a") && PREFIXED.has_text("k_x") && !PREFIXED.has_text("x"));
        // An integer key's NUL-and-digits spelling is never a text's.
        assert!(!ONE.has_text("1") && ONE.has_text("\u{0}1"));
        assert!(ALL.has_text("anything") && ALL.has_text(""));
    }

    /// [`narrow`]: the `f32` nearest, a digit's loss not refused; the
    /// infinities and a `NaN` as themselves; a finite number no `f32`
    /// holds an error saying so, at no byte, for the read to place.
    #[test]
    fn a_float_is_narrowed_to_the_nearest_f32_and_refused_past_the_widest() {
        use parso_core::error::ErrorKind;
        assert_eq!(narrow(1.5), Ok(1.5));
        assert_eq!(narrow(0.1), Ok(0.1f32));
        assert_eq!(narrow(f64::from(f32::MAX)), Ok(f32::MAX));
        assert_eq!(narrow(f64::from(f32::MIN)), Ok(f32::MIN));
        assert_eq!((narrow(f64::INFINITY), narrow(f64::NEG_INFINITY)), (Ok(f32::INFINITY), Ok(f32::NEG_INFINITY)));
        assert!(narrow(f64::NAN).unwrap().is_nan());
        // Too small is the format's to lose too: zero is a value.
        assert_eq!(narrow(f64::MIN_POSITIVE * 2.0), Ok(0.0));
        for wide in [1e300, -1e300, f64::from(f32::MAX) * 2.0, f64::from(f32::MIN) * 2.0] {
            let e = narrow(wide).unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Range { target, .. } if target == "an f32") && e.offset().is_none(), "{e}");
            assert_eq!(e.to_string(), format!("{} does not fit an f32", wide), "{e}");
        }
    }

    /// A test format for [`std_reads`]: one byte, one value. `[` and a
    /// digit open an array of that many values, a digit is an integer,
    /// `-` is null, `t` and `f` are a boolean, `b` is a byte string of
    /// the digits after it, and any other byte is a string's one
    /// character.
    struct Bytes;

    impl Format for Bytes {
        type Reader<'i> = Cursor<'i>;
        type Writer = Vec<u8>;
        type WriteError = std::convert::Infallible;
    }

    /// What a byte of [`Bytes`] is.
    enum Prod {
        Array,
        Int,
        Null,
        Bool,
        Text,
        Bytes,
    }

    /// A value's byte, by its place: the token a reader of [`Bytes`]
    /// reads by.
    #[derive(Clone, Copy)]
    struct Tok(usize);

    impl Tok {
        fn start(&self) -> usize {
            self.0
        }
    }

    /// A cursor over [`Bytes`], with the inherent methods
    /// [`std_reads`] expands to: `next_value`, `mismatch`,
    /// `begin_array`, `more`, `begin_array_of`, `end_array_of`, and
    /// `lexer`'s `room_for`.
    struct Cursor<'i> {
        input: &'i [u8],
        at: usize,
    }

    impl<'i> Cursor<'i> {
        fn next_value(&mut self, what: &'static str) -> Result<(Prod, Tok), parso_core::error::Error> {
            let Some(&byte) = self.input.get(self.at) else {
                return Err(parso_core::error::Error::unexpected(self.at, [what.to_owned()], None));
            };
            self.at += 1;
            let prod = match byte {
                b'[' => Prod::Array,
                b'-' => Prod::Null,
                b't' | b'f' => Prod::Bool,
                b'0'..=b'9' => Prod::Int,
                b'b' => Prod::Bytes,
                _ => Prod::Text,
            };
            Ok((prod, Tok(self.at - 1)))
        }

        fn begin_array(&mut self) -> Result<usize, parso_core::error::Error> {
            match self.next_value("an array")? {
                (Prod::Array, _) => match self.next_value("a count")? {
                    (Prod::Int, token) => Ok(usize::from(self.input[token.start()] - b'0')),
                    (_, token) => Err(self.mismatch(token, "a count")),
                },
                (_, token) => Err(self.mismatch(token, "an array")),
            }
        }

        fn more(&mut self, left: &mut usize) -> Result<bool, parso_core::error::Error> {
            let more = *left > 0;
            *left -= usize::from(more);
            Ok(more)
        }

        fn begin_array_of(&mut self, len: usize) -> Result<(), parso_core::error::Error> {
            match self.begin_array()? {
                found if found == len => Ok(()),
                found => Err(parso_core::error::Error::mismatch(
                    self.at,
                    format!("an array of {len}"),
                    format!("one of {found}"),
                )),
            }
        }

        fn end_array_of(&mut self, _len: usize) -> Result<(), parso_core::error::Error> {
            Ok(())
        }

        fn mismatch(&self, token: Tok, what: &'static str) -> parso_core::error::Error {
            parso_core::error::Error::mismatch(token.start(), what, "another kind of value")
        }

        fn lexer(&self) -> &Self {
            self
        }

        fn room_for<T>(&self, count: usize) -> usize {
            count
        }

        fn pos(&self) -> usize {
            self.at
        }
    }

    /// The token's number: a digit's value.
    fn integer_of(cur: &Cursor<'_>, prod: &Prod, token: Tok) -> Option<i64> {
        match prod {
            Prod::Int => Some(i64::from(cur.input[token.start()] - b'0')),
            _ => None,
        }
    }

    /// A string's text, borrowed: the closure cannot return the
    /// lifetime of the cursor it is given, so what the macro reads a
    /// `&'i str` by is a function.
    fn text_of<'i>(cur: &mut Cursor<'i>) -> Result<&'i str, parso_core::error::Error> {
        match cur.next_value("a string")? {
            (Prod::Text, token) => std::str::from_utf8(&cur.input[token.start()..token.start() + 1]).map_err(
                |e| parso_core::error::Error::syntax(token.start() + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8"),
            ),
            (_, token) => Err(cur.mismatch(token, "a string")),
        }
    }

    fn borrowed<'i>(cur: &mut Cursor<'i>) -> Result<Cow<'i, str>, parso_core::error::Error> {
        text_of(cur).map(Cow::Borrowed)
    }

    /// A byte string's bytes: the digits after the `b`, each its value,
    /// which a `Vec<u8>` reads by its type.
    fn bytes_of<'i>(cur: &mut Cursor<'i>) -> Result<Cow<'i, [u8]>, parso_core::error::Error> {
        match cur.next_value("bytes")? {
            (Prod::Bytes, _) => {
                let mut out = Vec::new();
                while cur.input.get(cur.at).is_some_and(|b| b.is_ascii_digit()) {
                    out.push(cur.input[cur.at] - b'0');
                    cur.at += 1;
                }
                Ok(Cow::Owned(out))
            }
            (_, token) => Err(cur.mismatch(token, "bytes")),
        }
    }

    crate::std_reads! {
        #[inline]
        Bytes, Cursor, next_value,
        integer_of,
        |cur: &mut Cursor<'_>| match cur.next_value("a number")? {
            (Prod::Int, token) => Ok(f64::from(cur.input[token.start()] - b'0')),
            (_, token) => Err(cur.mismatch(token, "a number")),
        },
        |cur: &mut Cursor<'_>| f64::read(cur).map(|wide| wide as f32),
        |cur: &mut Cursor<'_>| match cur.next_value("a boolean")? {
            (Prod::Bool, token) => Ok(cur.input[token.start()] == b't'),
            (_, token) => Err(cur.mismatch(token, "a boolean")),
        },
        Prod::Null, "null",
        text_of,
        |cur: &mut Cursor<'_>| <&str>::read(cur).map(str::to_owned),
        borrowed,
        |cur: &mut Cursor<'_>| cur.input.get(cur.at) == Some(&b'-'),
        |cur: &mut Cursor<'_>| cur.next_value("null").map(|_| ()),
        (cap |count: &usize| *count),
        bytes_of,
    }

    /// One value of [`Bytes`] read as `T`.
    fn of<'i, T: Read<'i, Bytes>>(input: &'i str) -> Result<T, parso_core::error::Error> {
        let mut cur = Cursor { input: input.as_bytes(), at: 0 };
        T::read(&mut cur)
    }

    #[test]
    fn the_std_reads_macro_gives_the_std_types_their_reads() {
        assert_eq!(of::<u8>("7"), Ok(7));
        assert_eq!(of::<f64>("7"), Ok(7.0));
        assert_eq!(of::<f32>("7"), Ok(7.0));
        assert_eq!(of::<bool>("t"), Ok(true));
        assert_eq!(of::<()>("-"), Ok(()));
        assert_eq!(of::<Option<u8>>("-"), Ok(None));
        assert_eq!(of::<Option<u8>>("5"), Ok(Some(5)));
        assert_eq!(of::<String>("x"), Ok("x".to_owned()));
        assert_eq!(of::<Cow<str>>("x"), Ok(Cow::Borrowed("x")));
        assert_eq!(of::<Vec<u8>>("b123"), Ok(vec![1, 2, 3]));
        assert_eq!(of::<Vec<i8>>("[3123"), Ok(vec![1, 2, 3]));
        assert_eq!(of::<(u8, u8)>("[227"), Ok((2, 7)));
        assert_eq!(of::<(u8, Option<u8>, bool)>("[39-f"), Ok((9, None, false)));
        // A value of another kind is refused, and so is a tuple's
        // array of another length and an array whose input ends first.
        assert!(of::<u8>("x").is_err());
        assert!(of::<()>("5").is_err());
        assert!(of::<(u8, u8)>("[3123").is_err());
        assert!(of::<Vec<u8>>("[3").is_err());
    }

    /// A map's keys in order, each with its value one place after it:
    /// what [`find_tag`] walks as a format's reader does, `at` the places
    /// taken, a key's and its value's.
    #[derive(Clone)]
    struct Walk {
        keys: Vec<&'static [u8]>,
        record: Record,
        at: usize,
    }

    impl<'i> RecordReader<'i> for Walk {
        type Items = usize;
        fn pos(&self) -> usize {
            self.at
        }
        fn begin_record(&mut self) -> Result<(Record, Self::Items), parso_core::error::Error> {
            Ok((self.record, self.keys.len()))
        }
        fn more(&mut self, items: &mut Self::Items) -> Result<bool, parso_core::error::Error> {
            let more = *items > 0;
            *items -= usize::from(more);
            Ok(more)
        }
        fn key(&mut self) -> Result<Key<'i>, parso_core::error::Error> {
            let key = self.keys[self.at / 2];
            self.at += 1;
            Ok(Key::Text(key))
        }
        fn skip_value(&mut self) -> Result<(), parso_core::error::Error> {
            self.at += 1;
            Ok(())
        }
    }

    /// The tag is found by its key or an alias, its value read once where
    /// it stands and the map walked to its end after it — a second tag
    /// refused at its key — and every other key's value skipped; a map
    /// without it gives nothing, and an array is refused.
    #[test]
    fn a_tag_is_found_where_it_stands_and_read_once() {
        let walk = |keys: &[&'static [u8]], record| Walk { keys: keys.to_vec(), record, at: 0 };
        let tag = |cur: &mut Walk, keys: &[&[u8]]| {
            find_tag(
                cur,
                keys,
                "t",
                |cur, at| {
                    let pos = cur.pos();
                    cur.at += 1;
                    Ok((pos, at))
                },
                |cur, key, at| {
                    assert_eq!((key, at), (Key::Text(cur.keys[at / 2]), at));
                    cur.skip_value()
                },
            )
        };
        let mut w = walk(&[b"a", b"t", b"c"], Record::Map);
        assert_eq!(tag(&mut w, &[b"t"]), Ok(Some(((3, 3), 3))));
        assert_eq!(w.at, 6, "walked to the end past the tag");
        let mut w = walk(&[b"kind"], Record::Map);
        assert!(tag(&mut w, &[b"t", b"kind"]).unwrap().is_some(), "an alias is the tag");
        let mut w = walk(&[b"a", b"b"], Record::Map);
        assert_eq!(tag(&mut w, &[b"t"]), Ok(None));
        assert_eq!(w.at, 4);
        let mut w = walk(&[b"t", b"x", b"t"], Record::Map);
        let err = tag(&mut w, &[b"t"]).unwrap_err();
        assert!(matches!(err.kind(), parso_core::error::ErrorKind::Duplicate { what: "field", name, .. } if name == "t"));
        assert_eq!(err.offset(), Some(4), "at the second tag's key");
        assert!(tag(&mut walk(&[], Record::Array), &[b"t"]).is_err());
    }

    #[test]
    fn offer_to_map_rejects_invalid_utf8_keys() {
        let mut cur = Cursor { input: b"1", at: 0 };
        let err = offer_to_map::<Bytes, String, u8>(
            Key::Text(b"a\xffb"),
            None,
            10,
            &mut cur,
            |_, _| true,
        )
        .unwrap_err();
        assert!(matches!(err.kind(), parso_core::error::ErrorKind::Syntax { .. }), "{err}");
        assert_eq!(err.offset(), Some(11), "{err}");
    }
}

/// A text read out of a value with where it stood in the input:
/// [`TextAt`].
pub use crate::adapt::TextAt;

/// An adapter, what a field is read and written as in a format:
/// [`ReadAs`] and [`WriteAs`], [`Text`] of a [`TextAdapter`], and
/// [`Parsed`], the `FromStr` and `Display` of a type as its text.
pub use crate::adapt::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, WriteAs};

/// A map key written and read as text, where a format's keys are.
pub use crate::via::{FromTextKey, TextKey};
