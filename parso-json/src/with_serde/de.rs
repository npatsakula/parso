//! The serde adapter over the native [`Value`] — pure mechanism: it
//! dispatches serde's visitor calls onto an already-materialized DOM
//! and contains **no JSON knowledge** (no tokens, no spans, no
//! grammar — every byte decision was made by the pinned read tier
//! that built the `Value`). This is what retired the hand `Stream`
//! deserializer: the JSON structure lives once, in `Value`'s
//! `ReadJson` impl; the serde surface is a translation.
//!
//! The externally-tagged enum contract mirrors the read tier's: a
//! bare string names a unit variant; a one-entry object names the
//! others.

use crate::value::Value;
use std::borrow::Cow;
use crate::Error;

/// The crate alias (one error type).
use crate::Result;
use serde::de::{
    DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer,
    MapAccess, SeqAccess, VariantAccess, Visitor,
};

/// Deserializes from a materialized [`Value`].
pub(crate) struct ValueDe<'v, 'de>(pub &'v Value<'de>);

impl<'v, 'de> Deserializer<'de> for ValueDe<'v, 'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(*b),
            Value::Number(t) => visit_num(t, visitor),
            Value::String(cow) => match cow {
                // the borrowed arm's &str IS 'de (the input);
                // owned content hands out the frame borrow —
                // visit_str clones what it keeps
                Cow::Borrowed(b) => visitor.visit_borrowed_str(b),
                Cow::Owned(o) => visitor.visit_str(o.as_str()),
            },
            Value::Array(items) => {
                visitor.visit_seq(ValueSeqAccess { iter: items.iter() })
            }
            Value::Object(entries) => visitor
                .visit_map(ValueMapAccess {
                    iter: entries.iter(),
                    pending: None,
                }),
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Bool(b) => visitor.visit_bool(*b),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.num(v)
    }

    fn deserialize_char<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::String(s) => {
                let mut it = s.chars();
                match (it.next(), it.next()) {
                    (Some(c), None) => visitor.visit_char(c),
                    _ => Err(Error::custom("expected a single character")),
                }
            }
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::String(cow) => match cow {
                // the borrowed arm's &str IS 'de (the input);
                // owned content hands out the frame borrow —
                // visit_str clones what it keeps
                Cow::Borrowed(b) => visitor.visit_borrowed_str(b),
                Cow::Owned(o) => visitor.visit_str(o.as_str()),
            },
            _ => self.deserialize_any(visitor),
        }
    }
    fn deserialize_string<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(
        self,
        _visitor: V,
    ) -> Result<V::Value> {
        Err(Error::custom("bytes are not JSON"))
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(
        self,
        _visitor: V,
    ) -> Result<V::Value> {
        Err(Error::custom("bytes are not JSON"))
    }

    fn deserialize_option<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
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

    fn deserialize_seq<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Array(items) => {
                visitor.visit_seq(ValueSeqAccess { iter: items.iter() })
            }
            _ => self.deserialize_any(visitor),
        }
    }
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            Value::Object(entries) => visitor.visit_map(ValueMapAccess {
                iter: entries.iter(),
                pending: None,
            }),
            _ => self.deserialize_any(visitor),
        }
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self.0 {
            // bare string = unit variants only (the read tier's
            // contract)
            Value::String(name) => visitor.visit_enum(ValueEnumAccess {
                name: name.clone(),
                value: None,
            }),
            Value::Object(entries) => match entries.as_slice() {
                [(name, v)] => visitor.visit_enum(ValueEnumAccess {
                    name: name.clone(),
                    value: Some(v),
                }),
                _ => Err(Error::custom(
                    "expected a single-entry object for an enum",
                )),
            },
            _ => Err(Error::custom("expected an enum")),
        }
    }

    fn deserialize_identifier<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_str(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_unit()
    }
}

impl<'v, 'de> ValueDe<'v, 'de> {
    /// The number ladder (serde_json's rule): u64 when it parses,
    /// i64 next, f64 otherwise — the visitor narrows.
    fn num<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.0 {
            Value::Number(t) => visit_num(t, visitor),
            _ => self.deserialize_any(visitor),
        }
    }
}

fn visit_num<'de, V: Visitor<'de>>(
    t: &str,
    visitor: V,
) -> Result<V::Value> {
    if let Ok(x) = t.parse::<u64>() {
        visitor.visit_u64(x)
    } else if let Ok(x) = t.parse::<i64>() {
        // serde_json's rule: negative zero is a float (Number(-0.0))
        if x == 0 && t.starts_with('-') {
            visitor.visit_f64(-0.0)
        } else {
            visitor.visit_i64(x)
        }
    } else {
        match crate::number::parse_f64(t) {
            Some(x) => visitor.visit_f64(x),
            None => Err(Error::custom(format!("{t} is out of range of f64"))),
        }
    }
}

pub(crate) struct ValueSeqAccess<'v, 'de> {
    iter: std::slice::Iter<'v, Value<'de>>,
}

impl<'v, 'de> SeqAccess<'de> for ValueSeqAccess<'v, 'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        match self.iter.next() {
            Some(v) => seed.deserialize(ValueDe(v)).map(Some),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

pub(crate) struct ValueMapAccess<'v, 'de> {
    iter: std::slice::Iter<'v, (Cow<'de, str>, Value<'de>)>,
    pending: Option<&'v Value<'de>>,
}

impl<'v, 'de> MapAccess<'de> for ValueMapAccess<'v, 'de> {
    type Error = Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>> {
        match self.iter.next() {
            Some((k, v)) => {
                self.pending = Some(v);
                seed.deserialize(StrDe(k)).map(Some)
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
            .ok_or_else(|| Error::custom("value seed without key"))?;
        seed.deserialize(ValueDe(v))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct StrDe<'a>(&'a str);

impl<'de, 'a> Deserializer<'de> for StrDe<'a> {
    type Error = Error;
    fn deserialize_any<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_str(self.0)
    }
    fn deserialize_str<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_str(self.0)
    }
    fn deserialize_string<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_str(self.0)
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_enum(ValueEnumAccess {
            name: Cow::Owned(self.0.to_owned()),
            value: None,
        })
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char bytes
        byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

pub(crate) struct ValueEnumAccess<'v, 'de> {
    name: Cow<'de, str>,
    value: Option<&'v Value<'de>>,
}

impl<'v, 'de> EnumAccess<'de> for ValueEnumAccess<'v, 'de> {
    type Error = Error;
    type Variant = ValueVariantAccess<'v, 'de>;
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant)> {
        let field = seed.deserialize(StrDe(&self.name))?;
        let ValueEnumAccess { name, value } = self;
        Ok((field, ValueVariantAccess { name, value }))
    }
}

pub(crate) struct ValueVariantAccess<'v, 'de> {
    #[allow(dead_code)]
    name: Cow<'de, str>,
    value: Option<&'v Value<'de>>,
}

impl<'v, 'de> VariantAccess<'de> for ValueVariantAccess<'v, 'de> {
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
            Some(v) => seed.deserialize(ValueDe(v)),
            None => Err(Error::custom("expected a newtype variant")),
        }
    }
    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value> {
        match self.value {
            Some(Value::Array(items)) => visitor
                .visit_seq(ValueSeqAccess { iter: items.iter() }),
            _ => Err(Error::custom(
                "expected a tuple variant (an array payload)",
            )),
        }
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self.value {
            Some(Value::Object(entries)) => visitor.visit_map(
                ValueMapAccess { iter: entries.iter(), pending: None },
            ),
            _ => Err(Error::custom(
                "expected a struct variant (an object payload)",
            )),
        }
    }
}

impl<'v, 'de> IntoDeserializer<'de, Error> for ValueDe<'v, 'de> {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}
