//! The serde `Serializer` over the shared write helpers — the compat
//! tier's emission half (no JSON structure knowledge beyond the
//! shared escapers and the `.0` rule).

use crate::grammar::json::grammar::spelling as sp;
use serde::Serialize;

use crate::number::{write_f64, write_i64, write_u64};
use crate::string::{escape_into, write_json_string};
use crate::write::room_unknown;
use crate::{Error, Result};

pub(crate) struct Ser<'a> {
    pub(crate) out: &'a mut String,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl Ser<'_> {
    fn deeper(&self) -> Result<usize> {
        if self.depth >= self.max_depth {
            return Err(Error::limit(self.out.len(), "nesting", self.max_depth));
        }
        Ok(self.depth + 1)
    }
}

impl<'a> serde::Serializer for Ser<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'a>;
    type SerializeTuple = Compound<'a>;
    type SerializeTupleStruct = Compound<'a>;
    type SerializeTupleVariant = VariantTuple<'a>;
    type SerializeMap = MapCompound<'a>;
    type SerializeStruct = MapCompound<'a>;
    type SerializeStructVariant = VariantStruct<'a>;

    fn serialize_bool(self, v: bool) -> Result<()> {
        self.out.push_str(if v { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<()> {
        write_i64(self.out, v as i64);
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<()> {
        write_i64(self.out, v);
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<()> {
        write_u64(self.out, v as u64);
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<()> {
        write_u64(self.out, v);
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<()> {
        crate::number::write_f32(self.out, v)
    }
    fn serialize_f64(self, v: f64) -> Result<()> {
        write_f64(self.out, v)
    }

    fn serialize_char(self, v: char) -> Result<()> {
        self.serialize_str(&v.to_string())
    }

    fn serialize_str(self, v: &str) -> Result<()> {
        write_json_string(v, self.out);
        Ok(())
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<()> {
        Err(Error::custom("bytes are not JSON"))
    }

    fn serialize_none(self) -> Result<()> {
        crate::spell!(self.out, sp::Null);
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<()> {
        let depth = self.deeper()?;
        value.serialize(Ser { out: self.out, depth, max_depth: self.max_depth })
    }

    fn serialize_unit(self) -> Result<()> {
        crate::spell!(self.out, sp::Null);
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        crate::spell!(self.out, sp::Null);
        Ok(())
    }

    fn serialize_unit_variant(self, _name: &'static str, _index: u32, variant: &'static str) -> Result<()> {
        self.out.push('"');
        escape_into(variant, self.out);
        self.out.push('"');
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<()> {
        let depth = self.deeper()?;
        value.serialize(Ser { out: self.out, depth, max_depth: self.max_depth })
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<()> {
        let depth = self.deeper()?;
        crate::spell!(self.out, sp::LBrace);
        self.out.push('"');
        escape_into(variant, self.out);
        self.out.push('"');
        crate::spell!(self.out, sp::Colon);
        value.serialize(Ser { out: &mut *self.out, depth, max_depth: self.max_depth })?;
        crate::spell!(self.out, sp::RBrace);
        Ok(())
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Compound<'a>> {
        // Records serialize to ~100 bytes each; reserving by element
        // count avoids the doubling copies of growing a megabyte-scale
        // document (measured ~9% of typed to_string in growth plus
        // memcpy).
        let depth = self.deeper()?;
        if let Some(n) = len {
            self.out.reserve(room_unknown(n));
        }
        crate::spell!(self.out, sp::LBracket);
        Ok(Compound { out: self.out, first: true, depth, max_depth: self.max_depth })
    }

    fn serialize_tuple(self, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<VariantTuple<'a>> {
        let depth = self.deeper()?;
        if depth >= self.max_depth {
            return Err(Error::limit(self.out.len(), "nesting", self.max_depth));
        }
        crate::spell!(self.out, sp::LBrace);
        self.out.push('"');
        escape_into(variant, self.out);
        self.out.push('"');
        crate::spell!(self.out, sp::Colon);
        crate::spell!(self.out, sp::LBracket);
        Ok(VariantTuple { out: self.out, first: true, depth: depth + 1, max_depth: self.max_depth })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<MapCompound<'a>> {
        let depth = self.deeper()?;
        crate::spell!(self.out, sp::LBrace);
        Ok(MapCompound { out: self.out, first: true, depth, max_depth: self.max_depth })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapCompound<'a>> {
        self.serialize_map(None)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<VariantStruct<'a>> {
        let depth = self.deeper()?;
        if depth >= self.max_depth {
            return Err(Error::limit(self.out.len(), "nesting", self.max_depth));
        }
        crate::spell!(self.out, sp::LBrace);
        self.out.push('"');
        escape_into(variant, self.out);
        self.out.push('"');
        crate::spell!(self.out, sp::Colon);
        crate::spell!(self.out, sp::LBrace);
        Ok(VariantStruct { out: self.out, first: true, depth: depth + 1, max_depth: self.max_depth })
    }
}

/// Arrays and tuples: `[a, b, c]`.
pub(crate) struct Compound<'a> {
    pub(crate) out: &'a mut String,
    pub(crate) first: bool,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl Compound<'_> {
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        if !self.first {
            crate::spell!(self.out, sp::Comma);
        }
        self.first = false;
        value.serialize(Ser { out: &mut *self.out, depth: self.depth, max_depth: self.max_depth })
    }
}

impl serde::ser::SerializeSeq for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBracket);
        Ok(())
    }
}

impl serde::ser::SerializeTuple for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBracket);
        Ok(())
    }
}

impl serde::ser::SerializeTupleStruct for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBracket);
        Ok(())
    }
}

/// Tuple variants: `{"V": [a, b]}`.
pub(crate) struct VariantTuple<'a> {
    pub(crate) out: &'a mut String,
    pub(crate) first: bool,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl serde::ser::SerializeTupleVariant for VariantTuple<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        if !self.first {
            crate::spell!(self.out, sp::Comma);
        }
        self.first = false;
        value.serialize(Ser { out: &mut *self.out, depth: self.depth, max_depth: self.max_depth })
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBracket); crate::spell!(self.out, sp::RBrace);
        Ok(())
    }
}

/// Objects and structs: `{"k": v}`.
pub(crate) struct MapCompound<'a> {
    pub(crate) out: &'a mut String,
    pub(crate) first: bool,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl serde::ser::SerializeMap for MapCompound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        if !self.first {
            crate::spell!(self.out, sp::Comma);
        }
        self.first = false;
        key.serialize(KeySer { out: &mut *self.out })?;
        crate::spell!(self.out, sp::Colon);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(Ser { out: &mut *self.out, depth: self.depth, max_depth: self.max_depth })
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBrace);
        Ok(())
    }
}

impl serde::ser::SerializeStruct for MapCompound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !self.first {
            crate::spell!(self.out, sp::Comma);
        }
        self.first = false;
        self.out.push('"');
        escape_into(key, self.out);
        self.out.push('"');
        crate::spell!(self.out, sp::Colon);
        value.serialize(Ser { out: &mut *self.out, depth: self.depth, max_depth: self.max_depth })
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBrace);
        Ok(())
    }
}

/// Struct variants: `{"V": {…}}`.
pub(crate) struct VariantStruct<'a> {
    pub(crate) out: &'a mut String,
    pub(crate) first: bool,
    pub(crate) depth: usize,
    pub(crate) max_depth: usize,
}

impl serde::ser::SerializeStructVariant for VariantStruct<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if !self.first {
            crate::spell!(self.out, sp::Comma);
        }
        self.first = false;
        self.out.push('"');
        escape_into(key, self.out);
        self.out.push('"');
        crate::spell!(self.out, sp::Colon);
        value.serialize(Ser { out: &mut *self.out, depth: self.depth, max_depth: self.max_depth })
    }

    fn end(self) -> Result<()> {
        crate::spell!(self.out, sp::RBrace); crate::spell!(self.out, sp::RBrace);
        Ok(())
    }
}

/// Map keys: strings only.
struct KeySer<'a> {
    out: &'a mut String,
}

impl<'a> serde::Serializer for KeySer<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Never;
    type SerializeTuple = Never;
    type SerializeTupleStruct = Never;
    type SerializeTupleVariant = Never;
    type SerializeMap = Never;
    type SerializeStruct = Never;
    type SerializeStructVariant = Never;

    fn serialize_bool(self, _v: bool) -> Result<()> {
        key_reject()
    }
    fn serialize_i8(self, v: i8) -> Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i16(self, v: i16) -> Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i32(self, v: i32) -> Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i64(self, v: i64) -> Result<()> {
        use std::fmt::Write as _;
        let _ = write!(self.out, "\"{v}\"");
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u16(self, v: u16) -> Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u32(self, v: u32) -> Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u64(self, v: u64) -> Result<()> {
        use std::fmt::Write as _;
        let _ = write!(self.out, "\"{v}\"");
        Ok(())
    }
    fn serialize_i128(self, v: i128) -> Result<()> {
        use std::fmt::Write as _;
        let _ = write!(self.out, "\"{v}\"");
        Ok(())
    }
    fn serialize_u128(self, v: u128) -> Result<()> {
        use std::fmt::Write as _;
        let _ = write!(self.out, "\"{v}\"");
        Ok(())
    }
    fn serialize_f32(self, _v: f32) -> Result<()> {
        key_reject()
    }
    fn serialize_f64(self, _v: f64) -> Result<()> {
        key_reject()
    }
    fn serialize_char(self, v: char) -> Result<()> {
        let s = v.to_string();
        self.serialize_str(&s)
    }
    fn serialize_str(self, v: &str) -> Result<()> {
        self.out.push('"');
        escape_into(v, self.out);
        self.out.push('"');
        Ok(())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<()> {
        key_reject()
    }
    fn serialize_none(self) -> Result<()> {
        key_reject()
    }
    fn serialize_some<T: ?Sized + Serialize>(self, _value: &T) -> Result<()> {
        key_reject()
    }
    fn serialize_unit(self) -> Result<()> {
        key_reject()
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        key_reject()
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _value: &T,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<()> {
        key_reject()
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple(self, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Never> {
        key_reject()
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Never> {
        key_reject()
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Never> {
        key_reject()
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Never> {
        key_reject()
    }

}

fn key_reject<T>() -> Result<T> {
    Err(Error::custom("object keys must be strings"))
}

/// Placeholder for `KeySer`'s never-produced container types.
enum Never {}

impl serde::ser::SerializeSeq for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTuple for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTupleStruct for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeTupleVariant for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeMap for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, _key: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeStruct for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _key: &'static str, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
impl serde::ser::SerializeStructVariant for Never {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _key: &'static str, _value: &T) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
    fn end(self) -> Result<()> {
        Err(Error::custom("object keys must be strings"))
    }
}
