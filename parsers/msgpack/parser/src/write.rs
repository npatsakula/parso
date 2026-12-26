//! [`write`], and `Write<Msgpack>` for the std types.

use crate::grammar::put;
use crate::Msgpack;

parso_core::write_entry_points! {
    /// Writes one value. The only failure is a string, a byte string or a
    /// container longer than four gigabytes or items, which the format
    /// cannot say.
    Msgpack
}

parso_core::std_writes!(Msgpack);

/// A 128-bit integer where 64 bits hold it, which is all a MessagePack
/// integer has; past them an error.
impl parso_core::format::Write<Msgpack> for u128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), parso_core::error::Error> {
        match u64::try_from(*self) {
            Ok(n) => Ok(put::uint(out, n)),
            Err(_) => Err(parso_core::error::Error::custom(format!("{self} is outside what a MessagePack integer holds, -2^63 to 2^64 - 1"))),
        }
    }
}

impl parso_core::format::Write<Msgpack> for i128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), parso_core::error::Error> {
        match (u64::try_from(*self), i64::try_from(*self)) {
            (Ok(n), _) => Ok(put::uint(out, n)),
            (_, Ok(n)) => Ok(put::int(out, n)),
            _ => Err(parso_core::error::Error::custom(format!("{self} is outside what a MessagePack integer holds, -2^63 to 2^64 - 1"))),
        }
    }
}

// A flattened map writes its pairs among the struct's own.
parso_core::write_fields_of_maps!(crate::Msgpack, crate::grammar::put::str);
