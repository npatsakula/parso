//! JSON for serde types.

use crate::{Error, Reader, Value};
use serde::{Deserialize, Serialize};

mod de;
mod ser;

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

/// JSON through serde: [`Json::parse`] reads any `Deserialize` type and
/// [`Json::to_string`] writes any `Serialize` one. The handle is the
/// nesting limit and nothing else, so making one costs nothing and there
/// is nothing to share or build once. For types of your own without
/// serde, derive [`ReadJson`] and [`WriteJson`] and call [`read`] and
/// [`write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Json {
    /// Nesting limit: the reader recurses, so unbounded depth would
    /// overflow the stack — the same reason serde_json caps at 128.
    max_depth: u32,
}

/// The default nesting limit, matching serde_json.
pub const DEFAULT_MAX_DEPTH: u32 = 128;

impl Default for Json {
    fn default() -> Json {
        Json::new()
    }
}

impl Json {
    /// A handle with [`DEFAULT_MAX_DEPTH`] nesting.
    pub const fn new() -> Json {
        Json::with_max_depth(DEFAULT_MAX_DEPTH)
    }

    /// A handle with an explicit nesting limit.
    pub const fn with_max_depth(max_depth: u32) -> Json {
        Json { max_depth }
    }

    /// Deserializes any serde type from JSON, parso underneath: the
    /// document is read whole into a [`Value`] tree first, every byte
    /// decision the native reader's and its errors at their byte, and
    /// the type is then deserialized from the tree. A type that derives
    /// `ReadJson` is read with no tree at all, by [`crate::read`].
    pub fn parse<'de, T: Deserialize<'de>>(&self, input: &'de str) -> Result<T, Error> {
        // The native DOM first (the pinned read tier — every byte
        // decision there), then the pure adapter (no JSON knowledge).
        let mut cur = Reader::new(input)?.with_max_depth(self.max_depth);
        let dom = cur.value::<Value>()?;
        if !cur.peek_raw().is_end() {
            return Err(Error::syntax(
                cur.peek_raw().start as usize,
                "trailing characters",
            ));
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
