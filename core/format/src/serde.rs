//! The serde bridge: any serde type as a value or a field, in every
//! format whose DOM speaks for it. [`Serde`] is the value wrapper and
//! the field adapter (`as = Serde`), [`Content`] the one shape every
//! self-describing format's DOM is made into and made of, and
//! [`Dynamic`] what a format says of its DOM. A read is the DOM read
//! whole by the format's own reader — every byte decision the pinned
//! read tier's, its errors at their byte — and the type deserialized
//! from the [`Content`] after, an error of the deserialization said at
//! the bytes of the value it was read from; a write makes a
//! [`Content`] of the type, the DOM of that, and the DOM's own write.
//!
//! The externally-tagged enum contract is the read tier's: a bare
//! string names a unit variant, a one-entry map names the others.

use crate::error::{Error, Result};
use crate::{Format, Read, ReadAs, Write, WriteAs};
use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess,
    SeqAccess, VariantAccess, Visitor,
};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple, SerializeTupleStruct, SerializeTupleVariant};
use std::borrow::Cow;

/// A value as serde sees it: the shape every self-describing format
/// reads, which none of the rest of the crate holds. Numbers are an
/// integer as wide as one comes or a float, an `f32` its own width
/// ([`Content::F32`]); text and bytes borrow from the input where they
/// were read from; a map's keys are values, which a format of text
/// keys takes as the text or an integer's digits.
pub enum Content<'i> {
    Null,
    Bool(bool),
    Int(i128),
    /// An `f32` as its own width, from serde's `serialize_f32` or a DOM
    /// that keeps one (MessagePack's `F32`). A format that writes one
    /// narrowly — JSON's shortest text, MessagePack's `f32` — writes
    /// what its own `f32` write does; one whose float is an `f64`
    /// alone (CBOR, BSON, TOML) widens, as its own `f32` write does.
    F32(f32),
    Float(f64),
    Text(Cow<'i, str>),
    Bytes(Cow<'i, [u8]>),
    Seq(Vec<Content<'i>>),
    Map(Vec<(Content<'i>, Content<'i>)>),
}

impl Drop for Content<'_> {
    fn drop(&mut self) {
        fn take<'i>(v: &mut Content<'i>, stack: &mut Vec<Content<'i>>) {
            match v {
                Content::Seq(items) => stack.extend(std::mem::take(items)),
                Content::Map(entries) => {
                    for (k, val) in std::mem::take(entries) {
                        stack.push(k);
                        stack.push(val);
                    }
                }
                _ => {}
            }
        }
        let mut stack = Vec::new();
        take(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take(&mut v, &mut stack);
        }
    }
}

/// A format whose DOM speaks for serde: [`Content`] is made of its
/// [`Value`](Self::Value) and the DOM of [`Content`], which [`Serde`]
/// reads and writes any serde type through. The five formats that have
/// a DOM — JSON, MessagePack, CBOR, BSON and TOML — implement it under
/// their own `serde` features. A kind the format has and `Content`
/// does not — MessagePack ext, BSON's own kinds — is refused with
/// "… has no serde form", and so is a kind `Content` has that the
/// format does not write — null into TOML, bytes into JSON.
///
/// An impl spells the DOM as [`Self::Value`] in `content`'s argument —
/// the concrete type there is refused (E0195: the method's lifetime
/// elaborations mismatch, the trait's `'i` applied to the GAT).
pub trait Dynamic: Format<WriteError = Error> + Sized {
    /// The DOM, which reads as deep as the reader reads and writes as
    /// its own type does.
    type Value<'i>: Read<'i, Self> + Write<Self>;
    /// Where the reader stands, in bytes: before a value its first
    /// byte, after it the first byte past it.
    fn at(cur: &Self::Reader<'_>) -> usize;
    /// The DOM as [`Content`].
    fn content<'i>(v: Self::Value<'i>) -> Result<Content<'i>, Error>;
    /// [`Content`] as the DOM, borrowing from it.
    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error>;
}

/// Any serde type as a value — `read::<Serde<IpAddr>>` — or as a
/// field's adapter — `#[parso(as = Serde)]` on a field whose type is
/// another crate's, beyond every derive of the format's own. What it
/// holds is public: `Serde` is a wrapper, not a maker of values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Serde<T = ()>(pub T);

impl<'i, F: Dynamic, T: Deserialize<'i>> Read<'i, F> for Serde<T> {
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        <Serde as ReadAs<'i, F, T>>::read_as(cur).map(Serde)
    }
}

impl<F: Dynamic, T: Serialize> Write<F> for Serde<T> {
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        <Serde as WriteAs<F, T>>::write_as(&self.0, out)
    }
}

impl<'i, F: Dynamic, T: Deserialize<'i>> ReadAs<'i, F, T> for Serde {
    fn read_as(cur: &mut F::Reader<'i>) -> Result<T, Error> {
        let at = F::at(cur);
        let v = <F::Value<'i> as Read<'i, F>>::read(cur)?;
        let whole = at..F::at(cur);
        // Both halves are of the value's bytes: a kind the format has
        // that `Content` does not, and a type the serde walk refused.
        let c = F::content(v).map_err(|e| e.within(whole.clone(), |r| r))?;
        from_content(&c).map_err(|e| e.within(whole, |r| r))
    }
}

impl<F: Dynamic, T: Serialize + ?Sized> WriteAs<F, T> for Serde {
    fn write_as(v: &T, out: &mut F::Writer) -> Result<(), F::WriteError> {
        let c = to_content_with(v, F::LIMITS.depth)?;
        F::value(&c)?.write(out)
    }
}

/// Deserializes a `T` from a [`Content`]: the pure serde half of the
/// bridge, over no format at all. An error of the walk carries the
/// path it took — each field name, each index — and no byte, which
/// [`Serde`]'s read gives it where the value stood.
pub fn from_content<'i, T: Deserialize<'i>>(c: &Content<'i>) -> Result<T, Error> {
    T::deserialize(ContentDe(c))
}

/// Serializes a `T` into a [`Content`]: the pure serde half of the
/// bridge, over no format at all.
pub fn to_content<T: Serialize + ?Sized>(v: &T) -> Result<Content<'static>, Error> {
    to_content_with(v, crate::Limits::DEFAULT.depth)
}

pub(crate) fn to_content_with<T: Serialize + ?Sized>(v: &T, limit: usize) -> Result<Content<'static>, Error> {
    v.serialize(ToContent { limit })
}

// --- the deserializer ---------------------------------------------

/// The serde `Deserializer` over a materialized [`Content`] — pure
/// mechanism: it dispatches serde's visitor calls onto the DOM the
/// format's own reader built, and holds no format knowledge (no
/// tokens, no spans, no grammar). The errors it returns carry the path
/// the walk took, each field's name and each item's index.
struct ContentDe<'v, 'de>(&'v Content<'de>);

impl<'de> Deserializer<'de> for ContentDe<'_, 'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0 {
            Content::Null => visitor.visit_unit(),
            Content::Bool(b) => visitor.visit_bool(*b),
            Content::Int(n) => visit_int(*n, visitor),
            Content::F32(f) => visitor.visit_f32(*f),
            Content::Float(f) => visitor.visit_f64(*f),
            Content::Text(cow) => visit_str(cow, visitor),
            Content::Bytes(cow) => match cow {
                // the borrowed arm's bytes ARE 'de (the input); owned
                // content hands out the frame borrow — visit_bytes
                // clones what it keeps
                Cow::Borrowed(b) => visitor.visit_borrowed_bytes(b),
                Cow::Owned(o) => visitor.visit_bytes(o),
            },
            Content::Seq(items) => visitor.visit_seq(ContentSeqAccess { iter: items.iter(), at: 0 }),
            Content::Map(entries) => visitor.visit_map(ContentMapAccess {
                iter: entries.iter(),
                key: None,
                pending: None,
            }),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0 {
            Content::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0 {
            Content::Null => visitor.visit_unit(),
            _ => Err(Error::custom("expected null")),
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            // bare text = unit variants only (the read tier's contract)
            Content::Text(name) => visitor.visit_enum(ContentEnumAccess { name: name.clone(), value: None }),
            Content::Map(entries) => match entries.as_slice() {
                [(Content::Text(name), v)] => {
                    visitor.visit_enum(ContentEnumAccess { name: name.clone(), value: Some(v) })
                }
                [_] => Err(Error::custom("an enum's name is text")),
                _ => Err(Error::custom("expected a single-entry map for an enum")),
            },
            _ => Err(Error::custom("expected an enum")),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 i128 u128 char
        str string bytes byte_buf seq tuple tuple_struct map struct
        identifier
    }
}

/// The number ladder (serde_json's rule, widened): `u64` when it fits,
/// `i64` next, the full integer last — the visitor narrows.
fn visit_int<'de, V: Visitor<'de>>(n: i128, visitor: V) -> Result<V::Value> {
    if let Ok(u) = u64::try_from(n) {
        visitor.visit_u64(u)
    } else if let Ok(i) = i64::try_from(n) {
        visitor.visit_i64(i)
    } else {
        visitor.visit_i128(n)
    }
}

/// A text to a visitor: borrowed where the DOM borrowed it from the
/// input, which `visit_borrowed_str` keeps zero-copy.
fn visit_str<'de, V: Visitor<'de>>(cow: &Cow<'de, str>, visitor: V) -> Result<V::Value> {
    match cow {
        Cow::Borrowed(b) => visitor.visit_borrowed_str(b),
        Cow::Owned(o) => visitor.visit_str(o.as_str()),
    }
}

/// A map key as an error path says it: the text, an integer's digits,
/// nothing where the key is no scalar a path can name.
fn key_name(k: &Content<'_>) -> Option<String> {
    match k {
        Content::Text(t) => Some(t.to_string()),
        Content::Int(n) => Some(n.to_string()),
        _ => None,
    }
}

struct ContentSeqAccess<'v, 'de> {
    iter: std::slice::Iter<'v, Content<'de>>,
    at: usize,
}

impl<'de> SeqAccess<'de> for ContentSeqAccess<'_, 'de> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        let at = self.at;
        self.at += 1;
        match self.iter.next() {
            Some(v) => seed.deserialize(ContentDe(v)).map(Some).map_err(move |e| e.in_index(at)),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct ContentMapAccess<'v, 'de> {
    iter: std::slice::Iter<'v, (Content<'de>, Content<'de>)>,
    /// The key the value to come is of, for the error path's name.
    key: Option<&'v Content<'de>>,
    pending: Option<&'v Content<'de>>,
}

impl<'de> MapAccess<'de> for ContentMapAccess<'_, 'de> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>> {
        match self.iter.next() {
            Some((k, v)) => {
                self.key = Some(k);
                self.pending = Some(v);
                seed.deserialize(ContentDe(k)).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value> {
        let v = self
            .pending
            .take()
            .ok_or_else(|| Error::custom("a value seed without its key"))?;
        let name = self.key.take().and_then(key_name);
        seed.deserialize(ContentDe(v)).map_err(|e| match name {
            Some(name) => e.in_field(name),
            None => e,
        })
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

/// A variant's name as the deserializer of it: text, and an enum.
struct NameDe<'a, 'de>(&'a Cow<'de, str>);

impl<'de> Deserializer<'de> for NameDe<'_, 'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visit_str(self.0, visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visit_str(self.0, visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visit_str(self.0, visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_enum(ContentEnumAccess { name: self.0.clone(), value: None })
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char bytes
        byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

struct ContentEnumAccess<'v, 'de> {
    name: Cow<'de, str>,
    value: Option<&'v Content<'de>>,
}

impl<'v, 'de> EnumAccess<'de> for ContentEnumAccess<'v, 'de> {
    type Error = Error;
    type Variant = ContentVariantAccess<'v, 'de>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant)> {
        let field = seed.deserialize(NameDe(&self.name))?;
        let ContentEnumAccess { name, value } = self;
        Ok((field, ContentVariantAccess { _name: name, value }))
    }
}

struct ContentVariantAccess<'v, 'de> {
    _name: Cow<'de, str>,
    value: Option<&'v Content<'de>>,
}

impl<'v, 'de> VariantAccess<'de> for ContentVariantAccess<'v, 'de> {
    type Error = Error;

    fn unit_variant(self) -> Result<()> {
        match self.value {
            None => Ok(()),
            Some(_) => Err(Error::custom("expected a unit variant")),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value> {
        match self.value {
            Some(v) => seed.deserialize(ContentDe(v)),
            None => Err(Error::custom("expected a newtype variant")),
        }
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value> {
        match self.value {
            Some(Content::Seq(items)) => {
                visitor.visit_seq(ContentSeqAccess { iter: items.iter(), at: 0 })
            }
            _ => Err(Error::custom("expected a tuple variant (a sequence payload)")),
        }
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self.value {
            Some(Content::Map(entries)) => visitor.visit_map(ContentMapAccess {
                iter: entries.iter(),
                key: None,
                pending: None,
            }),
            _ => Err(Error::custom("expected a struct variant (a map payload)")),
        }
    }
}

impl<'de> IntoDeserializer<'de, Error> for ContentDe<'_, 'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

// --- the serializer ------------------------------------------------

/// The serde `Serializer` that makes a [`Content`] of any `Serialize`
/// type: no format knowledge — each call one value of the DOM. Enums
/// as serde_json writes them, a unit variant its name and the rest one
/// entry of it holding what the variant does.
struct ToContent {
    limit: usize,
}

impl ToContent {
    #[inline]
    fn check_depth(&self) -> Result<()> {
        if crate::nest::depth() >= self.limit {
            return Err(crate::nest::too_deep(self.limit));
        }
        Ok(())
    }
}

impl serde::Serializer for ToContent {
    type Ok = Content<'static>;
    type Error = Error;
    type SerializeSeq = SeqTo;
    type SerializeTuple = SeqTo;
    type SerializeTupleStruct = SeqTo;
    type SerializeTupleVariant = TupleVariantTo;
    type SerializeMap = MapTo;
    type SerializeStruct = MapTo;
    type SerializeStructVariant = StructVariantTo;

    fn serialize_bool(self, v: bool) -> Result<Content<'static>> {
        Ok(Content::Bool(v))
    }

    fn serialize_i8(self, v: i8) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_i16(self, v: i16) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_i32(self, v: i32) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_i64(self, v: i64) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_i128(self, v: i128) -> Result<Content<'static>> {
        Ok(Content::Int(v))
    }

    fn serialize_u8(self, v: u8) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_u16(self, v: u16) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_u32(self, v: u32) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_u64(self, v: u64) -> Result<Content<'static>> {
        self.serialize_i128(i128::from(v))
    }
    fn serialize_u128(self, v: u128) -> Result<Content<'static>> {
        i128::try_from(v)
            .map(Content::Int)
            .map_err(|_| Error::custom(format!("{v} is past what a `Content` integer holds")))
    }

    fn serialize_f32(self, v: f32) -> Result<Content<'static>> {
        Ok(Content::F32(v))
    }
    fn serialize_f64(self, v: f64) -> Result<Content<'static>> {
        Ok(Content::Float(v))
    }

    fn serialize_char(self, v: char) -> Result<Content<'static>> {
        self.serialize_str(&v.to_string())
    }

    fn serialize_str(self, v: &str) -> Result<Content<'static>> {
        Ok(Content::Text(Cow::Owned(v.to_owned())))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<Content<'static>> {
        Ok(Content::Bytes(Cow::Owned(v.to_vec())))
    }

    fn serialize_none(self) -> Result<Content<'static>> {
        Ok(Content::Null)
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Content<'static>> {
        crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))
    }

    fn serialize_unit(self) -> Result<Content<'static>> {
        Ok(Content::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Content<'static>> {
        Ok(Content::Null)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Content<'static>> {
        Ok(Content::Text(Cow::Borrowed(variant)))
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Content<'static>> {
        crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Content<'static>> {
        let held = crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))?;
        Ok(one(variant, held))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<SeqTo> {
        self.check_depth()?;
        Ok(SeqTo { items: Vec::with_capacity(len.unwrap_or(0)), limit: self.limit })
    }

    fn serialize_tuple(self, len: usize) -> Result<SeqTo> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqTo> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<TupleVariantTo> {
        self.check_depth()?;
        Ok(TupleVariantTo { name: variant, items: Vec::new(), limit: self.limit })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<MapTo> {
        self.check_depth()?;
        Ok(MapTo { entries: Vec::new(), key: None, limit: self.limit })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapTo> {
        self.serialize_map(None)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<StructVariantTo> {
        self.check_depth()?;
        Ok(StructVariantTo { name: variant, fields: Vec::new(), limit: self.limit })
    }
}

/// A map of one entry: `{"variant": what it holds}`.
fn one(name: &str, held: Content<'static>) -> Content<'static> {
    Content::Map(vec![(Content::Text(Cow::Owned(name.to_owned())), held)])
}

/// Sequences and tuples: `[a, b, c]`.
struct SeqTo {
    items: Vec<Content<'static>>,
    limit: usize,
}

impl SeqTo {
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let item = crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))?;
        self.items.push(item);
        Ok(())
    }
}

impl SerializeSeq for SeqTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(Content::Seq(self.items))
    }
}

impl SerializeTuple for SeqTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(Content::Seq(self.items))
    }
}

impl SerializeTupleStruct for SeqTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(Content::Seq(self.items))
    }
}

/// Tuple variants: `{"V": [a, b]}`.
struct TupleVariantTo {
    name: &'static str,
    items: Vec<Content<'static>>,
    limit: usize,
}

impl SerializeTupleVariant for TupleVariantTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let item = crate::nest::deeper(self.limit, || {
            crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))
        })?;
        self.items.push(item);
        Ok(())
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(one(self.name, Content::Seq(self.items)))
    }
}

/// Objects and structs: `{"k": v}`, the key any value serde serialized.
struct MapTo {
    entries: Vec<(Content<'static>, Content<'static>)>,
    key: Option<Content<'static>>,
    limit: usize,
}

impl SerializeMap for MapTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        self.key = Some(crate::nest::deeper(self.limit, || key.serialize(ToContent { limit: self.limit }))?);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| Error::custom("a map value without its key"))?;
        let val = crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))?;
        self.entries.push((key, val));
        Ok(())
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(Content::Map(self.entries))
    }
}

impl SerializeStruct for MapTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        let val = crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))?;
        self.entries.push((Content::Text(Cow::Borrowed(key)), val));
        Ok(())
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(Content::Map(self.entries))
    }
}

/// Struct variants: `{"V": {…}}`.
struct StructVariantTo {
    name: &'static str,
    fields: Vec<(Content<'static>, Content<'static>)>,
    limit: usize,
}

impl SerializeStructVariant for StructVariantTo {
    type Ok = Content<'static>;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        let val = crate::nest::deeper(self.limit, || {
            crate::nest::deeper(self.limit, || value.serialize(ToContent { limit: self.limit }))
        })?;
        self.fields.push((Content::Text(Cow::Borrowed(key)), val));
        Ok(())
    }

    fn end(self) -> Result<Content<'static>> {
        Ok(one(self.name, Content::Map(self.fields)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `f32` keeps its width through the bridge, where the parent
    /// widened one to its `f64` spelling: `to_content` makes an `F32`
    /// of it, the walk hands a visitor `visit_f32`, an `f64` of it is
    /// the exact widening, and an `f32` of an `f64` the narrowing
    /// serde's own visitor does.
    #[test]
    fn an_f32_keeps_its_width_through_the_bridge() {
        assert!(matches!(to_content(&0.1f32), Ok(Content::F32(f)) if f == 0.1f32));
        assert!(matches!(to_content(&0.1f64), Ok(Content::Float(f)) if f == 0.1f64));
        assert_eq!(from_content::<f32>(&Content::F32(0.1)), Ok(0.1f32));
        assert_eq!(from_content::<f64>(&Content::F32(0.1)), Ok(f64::from(0.1f32)));
        assert_eq!(from_content::<f32>(&Content::Float(0.1)), Ok(0.1f32));
    }

    struct Deep(usize);

    impl Serialize for Deep {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            match self.0 {
                0 => s.serialize_u8(1),
                n => s.serialize_some(&Deep(n - 1)).map_err(|e| e),
            }
        }
    }

    struct DeepSeq(usize);

    impl Serialize for DeepSeq {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            match self.0 {
                0 => s.serialize_u8(1),
                n => {
                    let mut seq = s.serialize_seq(Some(1))?;
                    seq.serialize_element(&DeepSeq(n - 1))?;
                    seq.end()
                }
            }
        }
    }

    #[test]
    fn to_content_enforces_nesting_limit() {
        let limit = crate::Limits::DEFAULT.depth;
        assert!(to_content(&DeepSeq(limit)).is_ok());
        for depth in [limit + 1, 10_000] {
            let e = to_content(&DeepSeq(depth)).err().expect("past depth limit");
            assert!(
                matches!(e.kind(), crate::error::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit),
                "{e}"
            );
        }
        // Check a single container fails cleanly when already at limit via Deep wrapper in a seq.
        assert!(to_content(&Deep(1)).is_ok());
    }
}
