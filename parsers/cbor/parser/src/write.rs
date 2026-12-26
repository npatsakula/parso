//! [`write`], and `Write<Cbor>` for the std types.

use crate::grammar::put;
use crate::{Cbor, Error};
use parso_core::format::Write;

parso_core::write_entry_points! {
    /// Writes one value. The only failures are a type's own: an integer
    /// of 128 bits outside what the format holds, a simple value it keeps
    /// for itself.
    Cbor
}

parso_core::std_writes!(Cbor);

impl Write<Cbor> for i128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::integer(out, *self)
    }
}

impl Write<Cbor> for u128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        // What does not fit `i128` is refused as what does and is too large is.
        put::integer(out, i128::try_from(*self).unwrap_or(i128::MAX))
    }
}
