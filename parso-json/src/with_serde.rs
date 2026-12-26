//! JSON for serde types.

use crate::{Error, Reader, Value};
use serde::{Deserialize, Serialize};

mod de;
mod ser;

#[cfg(test)]
mod tests;

/// JSON through serde: [`Json::parse`] reads any `Deserialize` type and
/// [`Json::to_string`] writes any `Serialize` one; it is also the format
/// that [`Read`](crate::Read) and [`Write`](crate::Write) are of. For types of your own without
/// serde, derive [`ReadJson`](crate::ReadJson) and [`WriteJson`](crate::WriteJson)
/// and call [`read`](crate::read()) and [`write`](crate::write()).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Json;

impl Json {
    /// Deserializes any serde type from JSON, parso underneath: the
    /// document is read whole into a [`Value`] tree first, every byte
    /// decision the native reader's and its errors at their byte, and
    /// the type is then deserialized from the tree. A type that derives
    /// `ReadJson` is read with no tree at all, by [`crate::read`].
    pub fn parse<'de, T: Deserialize<'de>>(&self, input: &'de str) -> Result<T, Error> {
        self.parse_with(input, <Json as crate::Format>::LIMITS)
    }

    /// [`Json::parse`] under `limits`: containers nest as deep as
    /// `limits.depth`.
    pub fn parse_with<'de, T: Deserialize<'de>>(&self, input: &'de str, limits: crate::Limits) -> Result<T, Error> {
        // The native DOM first (the pinned read tier — every byte
        // decision there), then the pure adapter (no JSON knowledge).
        let mut cur = Reader::new(input)?.with_limits(limits);
        let dom = cur.value::<Value>()?;
        if !cur.peek_raw().is_end() {
            return Err(Error::syntax(cur.peek_raw().start as usize, "the end of the input", "more after the value"));
        }
        T::deserialize(de::ValueDe(&dom))
    }

    /// Serializes any serde type to JSON, streaming: tokens are
    /// appended as the `Serialize` walk proceeds, no intermediate tree
    /// (the AST/print path is kept as a test reference, pinned equal).
    pub fn to_string<T: ?Sized + Serialize>(&self, value: &T) -> Result<String, Error> {
        let mut out = String::new();
        value.serialize(ser::Ser { out: &mut out })?;
        Ok(out)
    }
}
