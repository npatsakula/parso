//! JSON for serde types.

use crate::{Error, Json, Serde};
use serde::{Deserialize, Serialize};

mod ser;

#[cfg(test)]
mod tests;

impl Json {
    /// Deserializes any serde type from JSON, parso underneath: the
    /// document is read whole into a [`crate::Value`] tree first, every
    /// byte decision the native reader's and its errors at their byte,
    /// and the type is then deserialized through the shared bridge
    /// ([`Serde`]: the tree made a `Content`, the type read from it,
    /// both halves' errors at the value's bytes). A type that derives
    /// `ReadJson` is read with no tree at all, by [`crate::read`].
    pub fn parse<'de, T: Deserialize<'de>>(&self, input: &'de str) -> Result<T, Error> {
        self.parse_with(input, <Json as crate::Format>::LIMITS)
    }

    /// [`Json::parse`] under `limits`: containers nest as deep as
    /// `limits.depth`.
    pub fn parse_with<'de, T: Deserialize<'de>>(&self, input: &'de str, limits: crate::Limits) -> Result<T, Error> {
        // The native DOM first (the pinned read tier — every byte
        // decision there), then the pure halves of the bridge.
        crate::read_with::<Serde<T>>(input, limits).map(|s| s.0)
    }

    /// Serializes any serde type to JSON, streaming: tokens are
    /// appended as the `Serialize` walk proceeds, no intermediate tree
    /// (the AST/print path is kept as a test reference, pinned equal).
    ///
    /// The shared bridge ([`Serde`]) is the other candidate for this
    /// path — a `Content` of the type, the DOM of that, the DOM's own
    /// write — and is pinned byte-equal to this one by the tests on
    /// every shape but an `f32`, which the bridge widens to its `f64`
    /// spelling (`0.10000000149011612` for `0.1`, where serde_json and
    /// this path write `0.1`): until a `Content` keeps an `f32`'s own
    /// text, this is the path that holds the suite, and taking the
    /// bridge is one line — `crate::write(&Serde(value))`.
    pub fn to_string<T: ?Sized + Serialize>(&self, value: &T) -> Result<String, Error> {
        let mut out = String::new();
        value.serialize(ser::Ser {
            out: &mut out,
            depth: 0,
            max_depth: <Json as parso_format::Format>::LIMITS.depth,
        })?;
        Ok(out)
    }
}
