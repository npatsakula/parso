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
