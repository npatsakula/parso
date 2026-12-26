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

// A flattened map writes its pairs among the struct's own.
parso_core::write_fields_of_maps!(crate::Msgpack, crate::grammar::put::str);
